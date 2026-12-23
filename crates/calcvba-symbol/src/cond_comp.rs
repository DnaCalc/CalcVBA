//! VBA conditional compilation (`#If` / `#ElseIf` / `#Else` / `#End If` / `#Const`).
//!
//! This is a **pre-parse** pass: VBA evaluates `#If` at compile time against the
//! conditional-compilation constants and only the active branch is compiled — an
//! inactive branch is not even syntax-checked. So [`preprocess`] walks the source a
//! logical line at a time, evaluates the directives against the constant
//! environment, and blanks every directive line and inactive-branch line (replacing
//! content with spaces, preserving byte offsets + line numbers for diagnostics)
//! before the source reaches `calcvba_syntax::parse`.
//!
//! The constant environment layers, lowest first: the **predefined** target constants
//! ([`predefined_cc_constants_for_target`] — `VBA7` plus host/pointer-width facts
//! such as `Win64`, `Win32`, and `Mac`), the project `DefineConstants`, and
//! module-level `#Const`s accumulated top-to-bottom. `#If` conditions reuse the
//! constant-expression evaluator
//! ([`crate::const_eval`]) so their semantics match VBA `Const` semantics exactly.

use std::collections::{BTreeMap, HashMap, HashSet};

use calcvba_bundle::StringCompareMode;
use calcvba_bundle::coreir::{CoreConst, CoreLongPtrWidth};
use calcvba_syntax::SyntaxNode;

use crate::const_eval::{
    core_binop, fold_const_binary, fold_const_literal, negate_const, not_const,
};
use crate::model::fold_identifier;

/// Conditional-compilation constants, keyed by folded (case-insensitive) name.
pub type CcConstants = HashMap<String, CoreConst>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionalCompilationHost {
    /// Use Windows constants unless a runtime profile supplies the target.
    Unspecified,
    Windows,
    Mac,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionalCompilationPointerWidth {
    Bits32,
    Bits64,
    /// Native wasm32 has 32-bit addresses for #If Win64, but Win64 VBA storage.
    Wasm32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConditionalCompilationTarget {
    pub host: ConditionalCompilationHost,
    pub pointer_width: ConditionalCompilationPointerWidth,
    pub vba7: bool,
}

impl ConditionalCompilationTarget {
    pub fn long_ptr_width(self) -> CoreLongPtrWidth {
        match self.pointer_width {
            ConditionalCompilationPointerWidth::Bits32 => CoreLongPtrWidth::Bits32,
            ConditionalCompilationPointerWidth::Bits64
            | ConditionalCompilationPointerWidth::Wasm32 => CoreLongPtrWidth::Bits64,
        }
    }

    pub const fn windows_64_vba7() -> Self {
        Self {
            host: ConditionalCompilationHost::Windows,
            pointer_width: ConditionalCompilationPointerWidth::Bits64,
            vba7: true,
        }
    }

    pub const fn windows_32_vba7() -> Self {
        Self {
            host: ConditionalCompilationHost::Windows,
            pointer_width: ConditionalCompilationPointerWidth::Bits32,
            vba7: true,
        }
    }

    pub const fn mac_64_vba7() -> Self {
        Self {
            host: ConditionalCompilationHost::Mac,
            pointer_width: ConditionalCompilationPointerWidth::Bits64,
            vba7: true,
        }
    }
}

impl Default for ConditionalCompilationTarget {
    fn default() -> Self {
        Self {
            host: ConditionalCompilationHost::Unspecified,
            ..Self::windows_64_vba7()
        }
    }
}

/// The predefined conditional-compilation constants for the supplied VBA target.
/// `Win32` is true on both 32- and 64-bit Windows (it marks the Win32 API base),
/// while `Win64` is true only on 64-bit Windows. `Mac` is true only for Mac Office, where
/// `MAC_OFFICE_VERSION` is its version.
pub fn predefined_cc_constants_for_target(target: ConditionalCompilationTarget) -> CcConstants {
    let is_mac = target.host == ConditionalCompilationHost::Mac;
    let is_windows = !is_mac;
    let is_64 = target.pointer_width == ConditionalCompilationPointerWidth::Bits64;
    let mut constants: CcConstants = [
        ("vba7", target.vba7),
        ("win64", is_windows && is_64),
        ("win32", is_windows),
        ("vba6", target.vba7),
        ("win16", false),
        ("mac", is_mac),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), CoreConst::Bool(value)))
    .collect();
    if is_mac {
        constants.insert("mac_office_version".into(), CoreConst::I32(16));
    }
    constants
}

/// Default predefined constants for the active Windows/VBA7 x64 target.
pub fn predefined_cc_constants() -> CcConstants {
    predefined_cc_constants_for_target(ConditionalCompilationTarget::default())
}

/// The base conditional-compilation environment: predefined host constants plus the
/// project's `DefineConstants`. Module-level `#Const`s are layered on per module
/// inside [`preprocess`].
pub fn base_cc_constants(project: &BTreeMap<String, i32>) -> CcConstants {
    base_cc_constants_for_target(project, ConditionalCompilationTarget::default())
}

pub fn base_cc_constants_for_target(
    project: &BTreeMap<String, i32>,
    target: ConditionalCompilationTarget,
) -> CcConstants {
    let mut cc = predefined_cc_constants_for_target(target);
    for (name, value) in project {
        cc.insert(fold_identifier(name), CoreConst::I32(*value));
    }
    cc
}

/// Strip inactive `#If` branches and all directive lines from `source`, evaluating
/// the directives against `base` (+ any module `#Const`s). The result has the same
/// byte length as `source` (stripped content → spaces), so parse-error offsets stay
/// aligned with the original. Errors on unbalanced directives.
pub fn preprocess(source: &str, base: &CcConstants) -> Result<String, String> {
    let (out, errors) = preprocess_collecting(source, base);
    match errors.into_iter().next() {
        Some((message, _)) => Err(message),
        None => Ok(out),
    }
}

/// A directive error's message and the byte range of the directive.
pub type DirectiveError = (String, (u32, u32));

/// [`preprocess`], going on past each directive error: a misplaced or
/// duplicate directive is ignored, a condition that does not evaluate
/// selects no branch, and an `#If` left open runs to the end. Each error
/// comes, in text order, with the byte range of its directive (an open
/// `#If`: the `#If`).
pub fn preprocess_collecting(source: &str, base: &CcConstants) -> (String, Vec<DirectiveError>) {
    let lines: Vec<&str> = calcvba_syntax::lines::split_inclusive(source).collect();
    let mut cc = base.clone();
    let mut stack: Vec<Frame> = Vec::new();
    let mut defined: HashSet<String> = HashSet::new();
    let mut out = String::with_capacity(source.len());
    let mut errors = Vec::new();

    let mut i = 0;
    let mut offset = 0;
    while i < lines.len() {
        // Gather one logical line (joining `_` continuations) for directive parsing.
        let start = i;
        let start_offset = offset;
        let mut logical = String::new();
        loop {
            let line = lines[i];
            logical.push_str(line_body(line, continues(line)));
            offset += line.len();
            i += 1;
            if i >= lines.len() || !continues(lines[i - 1]) {
                break;
            }
            logical.push(' ');
        }
        let physical = &lines[start..i];
        let text = &source[start_offset..offset];
        let range = (
            (start_offset + text.len() - text.trim_start().len()) as u32,
            (start_offset + text.trim_end().len()) as u32,
        );

        let is_directive = match process_logical(
            logical.trim_start(),
            &mut stack,
            &mut cc,
            &mut defined,
            range,
        ) {
            Ok(is_directive) => is_directive,
            Err(message) => {
                errors.push((message, range));
                true
            }
        };
        let keep = !is_directive && emitting(&stack);
        for line in physical {
            if keep {
                out.push_str(line);
            } else {
                out.push_str(&blank_line(line));
            }
        }
    }

    if let Some(open) = stack.last() {
        errors.push((
            "conditional compilation: `#If` without a matching `#End If`".to_string(),
            open.opened_at,
        ));
    }
    (out, errors)
}

/// One `#If` block frame. `parent_active` is whether the enclosing context emitted
/// when this `#If` opened; `taken` records whether any branch has matched yet;
/// `branch_active` is whether the *current* branch emits.
struct Frame {
    parent_active: bool,
    taken: bool,
    branch_active: bool,
    seen_else: bool,
    /// The range of the `#If` directive.
    opened_at: (u32, u32),
}

/// Whether the current point emits code (all enclosing branches active).
fn emitting(stack: &[Frame]) -> bool {
    stack.last().is_none_or(|f| f.branch_active)
}

/// Process a logical line's leading text. Returns `Ok(true)` if it was a CC
/// directive (the line should be blanked), `Ok(false)` for ordinary code.
fn process_logical(
    text: &str,
    stack: &mut Vec<Frame>,
    cc: &mut CcConstants,
    defined: &mut HashSet<String>,
    range: (u32, u32),
) -> Result<bool, String> {
    let lower = text.to_ascii_lowercase();

    if directive_at(&lower, "#const") {
        if let Some((name, expr)) = split_const(&text["#const".len()..]) {
            // A name may be defined once per module, whichever `#If` arm it sits in.
            let name = fold_identifier(name.trim_end_matches(['%', '&', '^', '!', '#', '@', '$']));
            if !defined.insert(name.clone()) {
                return Err(format!(
                    "Duplicate definition: conditional compilation constant `{name}`"
                ));
            }
            if emitting(stack) {
                let value = evaluate(expr, cc);
                cc.insert(name, value);
            }
        }
        return Ok(true);
    }
    // `#ElseIf` must be tested before `#Else` (it has the `#else` prefix).
    if directive_at(&lower, "#elseif") {
        let condition = directive_condition(&text["#elseif".len()..]);
        match stack.last_mut() {
            Some(frame) if frame.seen_else => {
                return Err("conditional compilation: `#ElseIf` after `#Else`".to_string());
            }
            Some(frame) => {
                // A condition that does not evaluate selects no branch.
                let truth = if frame.parent_active && !frame.taken {
                    truthy(&evaluate(condition, cc))
                } else {
                    Ok(false)
                };
                let active = truth.as_ref().is_ok_and(|truth| *truth);
                frame.branch_active = active;
                frame.taken |= active;
                truth?;
            }
            None => return Err("conditional compilation: `#ElseIf` without `#If`".to_string()),
        }
        return Ok(true);
    }
    if directive_at(&lower, "#else") {
        match stack.last_mut() {
            Some(frame) if frame.seen_else => {
                return Err("conditional compilation: duplicate `#Else`".to_string());
            }
            Some(frame) => {
                frame.branch_active = frame.parent_active && !frame.taken;
                frame.taken = true;
                frame.seen_else = true;
            }
            None => return Err("conditional compilation: `#Else` without `#If`".to_string()),
        }
        return Ok(true);
    }
    if (directive_at(&lower, "#end") && is_end_if_tail(lower["#end".len()..].trim_start()))
        || directive_at(&lower, "#endif")
    {
        if stack.pop().is_none() {
            return Err("conditional compilation: `#End If` without `#If`".to_string());
        }
        return Ok(true);
    }
    if directive_at(&lower, "#if") {
        let condition = directive_condition(&text["#if".len()..]);
        let parent_active = emitting(stack);
        // A condition that does not evaluate opens a block with no branch
        // taken yet.
        let truth = if parent_active {
            truthy(&evaluate(condition, cc))
        } else {
            Ok(false)
        };
        let active = truth.as_ref().is_ok_and(|truth| *truth);
        stack.push(Frame {
            parent_active,
            taken: active,
            branch_active: active,
            seen_else: false,
            opened_at: range,
        });
        truth?;
        return Ok(true);
    }
    Ok(false)
}

/// True if `lower` (already lowercased + left-trimmed) starts the directive `kw`
/// followed by a boundary (whitespace, `(`, `=`, or end) — so `#ifx`/`#consts`
/// don't match.
/// The text after `#End` is exactly `If`, optionally followed by whitespace or a comment.
fn is_end_if_tail(rest: &str) -> bool {
    rest.strip_prefix("if").is_some_and(|tail| {
        tail.is_empty() || tail.starts_with(|c: char| c.is_whitespace() || c == '\'')
    })
}

fn directive_at(lower: &str, kw: &str) -> bool {
    lower.strip_prefix(kw).is_some_and(|rest| {
        rest.is_empty()
            || rest
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace() || c == '(' || c == '=')
    })
}

/// Evaluate a `#If`/`#ElseIf` condition (the text between the directive and `Then`)
/// or a `#Const` initializer against the constant environment. Reuses the real VBA
/// expression grammar + the constant-expression folder; an undefined constant or an
/// unevaluable expression is `Empty` (false).
fn evaluate(expr_text: &str, cc: &CcConstants) -> CoreConst {
    let parse = calcvba_syntax::parse_expression(expr_text);
    match parse
        .syntax()
        .child_nodes()
        .into_iter()
        .find(|n| n.kind().is_expr())
    {
        Some(expr) => eval_cc(expr, cc),
        None => CoreConst::Empty,
    }
}

/// Fold a conditional-compilation expression CST node to a constant. Mirrors
/// `const_eval::eval_inner` but resolves identifiers against the CC constant map
/// (undefined → `Empty`) instead of the symbol table.
fn eval_cc(node: SyntaxNode<'_>, cc: &CcConstants) -> CoreConst {
    use calcvba_syntax::SyntaxKind;
    match node.kind() {
        SyntaxKind::LiteralExpr => fold_const_literal(node).unwrap_or(CoreConst::Empty),
        SyntaxKind::ParenExpr => node
            .paren_inner()
            .map_or(CoreConst::Empty, |inner| eval_cc(inner, cc)),
        SyntaxKind::IdentExpr => node
            .ident_name_token()
            .and_then(|tok| cc.get(&fold_identifier(tok.text)).cloned())
            .unwrap_or(CoreConst::Empty),
        SyntaxKind::UnaryExpr => {
            let Some(operand) = node.unary_operand() else {
                return CoreConst::Empty;
            };
            let inner = eval_cc(operand, cc);
            match node.unary_op_token().map(|t| t.kind) {
                Some(SyntaxKind::Plus) => inner,
                Some(SyntaxKind::Minus) => negate_const(inner).unwrap_or(CoreConst::Empty),
                Some(SyntaxKind::KwNot) => not_const(inner).unwrap_or(CoreConst::Empty),
                _ => CoreConst::Empty,
            }
        }
        SyntaxKind::BinaryExpr => {
            let (Some(op), Some(lhs), Some(rhs)) =
                (node.binary_op_token(), node.binary_lhs(), node.binary_rhs())
            else {
                return CoreConst::Empty;
            };
            let Some(binop) = core_binop(op.kind) else {
                return CoreConst::Empty;
            };
            let lv = eval_cc(lhs, cc);
            let rv = eval_cc(rhs, cc);
            // CC expressions are not under an `Option Compare`; use Binary.
            fold_const_binary(binop, &lv, &rv, StringCompareMode::Binary)
                .unwrap_or(CoreConst::Empty)
        }
        _ => CoreConst::Empty,
    }
}

/// VBA truthiness of a `#If` condition value: a non-zero number / `True`; an
/// undefined constant (`Empty`) and `Null`/`Nothing`/empty string are false.
fn truthy(value: &CoreConst) -> Result<bool, String> {
    if matches!(value, CoreConst::Str(_) | CoreConst::NullStr) {
        return Err("Type mismatch: conditional compilation condition is a string".to_string());
    }
    Ok(match value {
        CoreConst::Bool(b) => *b,
        CoreConst::I16(n) => *n != 0,
        CoreConst::I32(n) => *n != 0,
        CoreConst::I64(n) | CoreConst::Currency(n) => *n != 0,
        CoreConst::F64(bits) | CoreConst::Date(bits) => f64::from_bits(*bits) != 0.0,
        CoreConst::F32(bits) => f32::from_bits(*bits) != 0.0,
        CoreConst::Str(_) => unreachable!("rejected above"),
        CoreConst::NullStr
        | CoreConst::Empty
        | CoreConst::Null
        | CoreConst::Nothing
        | CoreConst::Missing => false,
    })
}

/// The condition text of `#If`/`#ElseIf <cond> Then`: the text after the directive
/// keyword, with a trailing line comment and the trailing `Then` removed.
fn directive_condition(rest: &str) -> &str {
    let s = strip_trailing_comment(rest).trim();
    let bytes = s.as_bytes();
    if s.len() >= 4 && s[s.len() - 4..].eq_ignore_ascii_case("then") {
        let boundary_ok = s.len() == 4 || matches!(bytes[s.len() - 5], b' ' | b'\t' | b')');
        if boundary_ok {
            return s[..s.len() - 4].trim_end();
        }
    }
    s
}

/// Split a `#Const` body `name = expr` into its name and initializer (comment
/// stripped); `None` if there is no `=`.
fn split_const(rest: &str) -> Option<(&str, &str)> {
    let body = strip_trailing_comment(rest);
    let (name, expr) = body.split_once('=')?;
    Some((name.trim(), expr.trim()))
}

/// Drop a trailing `'…` line comment, respecting `"…"` string literals.
fn strip_trailing_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut in_string = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => in_string = !in_string,
            b'\'' if !in_string => return &s[..i],
            _ => {}
        }
        i += 1;
    }
    s
}

/// Whether a physical line ends with a VBA line continuation (` _` before the EOL).
fn continues(line: &str) -> bool {
    let body = line.trim_end_matches(['\r', '\n']);
    // whitespace then `_` at the end, trailing whitespace allowed
    body.trim_end()
        .strip_suffix('_')
        .is_some_and(|before| before.ends_with([' ', '\t']))
}

/// A physical line's content for logical-line joining: without its EOL, and without
/// a trailing ` _` continuation marker when `is_continuation`.
fn line_body(line: &str, is_continuation: bool) -> &str {
    let body = line.trim_end_matches(['\r', '\n']);
    if is_continuation {
        body.trim_end().trim_end_matches('_')
    } else {
        body
    }
}

/// Replace a line's content with spaces (preserving its EOL and byte length) so that
/// stripped directive/inactive lines keep parse offsets aligned with the original.
fn blank_line(line: &str) -> String {
    let eol_len = line.len() - line.trim_end_matches(['\r', '\n']).len();
    let content_len = line.len() - eol_len;
    let mut blanked = " ".repeat(content_len);
    blanked.push_str(&line[content_len..]);
    blanked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc() -> CcConstants {
        base_cc_constants(&BTreeMap::new())
    }

    /// Active lines survive; directive + inactive lines become blank, same length.
    fn run(src: &str) -> String {
        preprocess(src, &cc()).expect("preprocess")
    }

    #[test]
    fn win64_branch_is_kept_else_dropped() {
        let out =
            run("#If Win64 Then\r\nDim p As LongLong\r\n#Else\r\nDim p As Long\r\n#End If\r\n");
        assert!(out.contains("LongLong"), "{out:?}");
        assert!(
            !out.contains("As Long\r"),
            "Win32 branch should be stripped: {out:?}"
        );
        assert_eq!(
            out.len(),
            "#If Win64 Then\r\nDim p As LongLong\r\n#Else\r\nDim p As Long\r\n#End If\r\n".len()
        );
    }

    #[test]
    fn else_branches_after_else_and_end_ifx_are_errors() {
        // Review row 29.
        for src in [
            "#If True Then\n#Else\n#ElseIf True Then\n#End If\n",
            "#If True Then\n#Else\n#Else\n#End If\n",
            "#If True Then\n#End Ifx\n",
        ] {
            assert!(preprocess(src, &cc()).is_err(), "{src:?}");
        }
        assert!(preprocess("#If True Then\n#End If ' done\n", &cc()).is_ok());
    }

    #[test]
    fn false_if_keeps_else() {
        let out = run("#If Win16 Then\nDim a\n#Else\nDim b\n#End If\n");
        assert!(!out.contains("Dim a"), "{out:?}");
        assert!(out.contains("Dim b"), "{out:?}");
    }

    #[test]
    fn undefined_constant_compares_equal_to_zero() {
        // An undefined `#If` constant is Empty; `Empty = 0` is True in VBA, so the
        // True branch is kept. (Previously the comparison folded to None and the
        // wrong branch was taken.)
        let out = run("#If NOT_DEFINED = 0 Then\nkept\n#Else\ndropped\n#End If\n");
        assert!(out.contains("kept"), "{out:?}");
        assert!(!out.contains("dropped"), "{out:?}");
    }

    #[test]
    fn bare_undefined_constant_is_still_falsy() {
        // A bare `#If Undefined` (no comparison) is Empty -> falsy -> Else branch;
        // the Empty->0 coercion is only for numeric operators, not truthiness.
        let out = run("#If NOT_DEFINED Then\nkept\n#Else\nelse_branch\n#End If\n");
        assert!(!out.contains("kept"), "{out:?}");
        assert!(out.contains("else_branch"), "{out:?}");
    }

    #[test]
    fn elseif_chain_picks_first_true() {
        let out = run(
            "#If Mac Then\nx1\n#ElseIf Win64 Then\nx2\n#ElseIf VBA7 Then\nx3\n#Else\nx4\n#End If\n",
        );
        assert!(
            out.contains("x2") && !out.contains("x1") && !out.contains("x3") && !out.contains("x4"),
            "{out:?}"
        );
    }

    #[test]
    fn nested_if_in_inactive_branch_stays_inactive() {
        let out = run("#If Mac Then\n#If Win64 Then\ninner\n#End If\n#Else\nouter\n#End If\n");
        assert!(!out.contains("inner"), "{out:?}");
        assert!(out.contains("outer"), "{out:?}");
    }

    #[test]
    fn module_const_drives_if() {
        let out = run("#Const DEBUGMODE = 1\n#If DEBUGMODE Then\nlogit\n#Else\nquiet\n#End If\n");
        assert!(out.contains("logit") && !out.contains("quiet"), "{out:?}");
    }

    #[test]
    fn project_constant_visible() {
        let mut project = BTreeMap::new();
        project.insert("FEATURE".to_string(), 1);
        let out = preprocess(
            "#If FEATURE Then\non\n#Else\noff\n#End If\n",
            &base_cc_constants(&project),
        )
        .expect("preprocess");
        assert!(out.contains("on") && !out.contains("off"), "{out:?}");
    }

    #[test]
    fn target_constants_select_windows_32_branch() {
        let out = preprocess(
            "#If Win64 Then\nx64\n#ElseIf Win32 Then\nx86\n#Else\nother\n#End If\n",
            &base_cc_constants_for_target(
                &BTreeMap::new(),
                ConditionalCompilationTarget::windows_32_vba7(),
            ),
        )
        .expect("preprocess");
        assert!(
            out.contains("x86") && !out.contains("x64") && !out.contains("other"),
            "{out:?}"
        );
    }

    #[test]
    fn target_constants_select_mac_branch() {
        let out = preprocess(
            "#If Mac Then\nmac\n#ElseIf Win64 Then\nwin64\n#Else\nother\n#End If\n",
            &base_cc_constants_for_target(
                &BTreeMap::new(),
                ConditionalCompilationTarget::mac_64_vba7(),
            ),
        )
        .expect("preprocess");
        assert!(
            out.contains("mac") && !out.contains("win64") && !out.contains("other"),
            "{out:?}"
        );
    }

    #[test]
    fn undefined_constant_is_false() {
        let out = run("#If NotDefined Then\nyes\n#Else\nno\n#End If\n");
        assert!(out.contains("no") && !out.contains("yes"), "{out:?}");
    }

    #[test]
    fn boolean_expression_and_or_not() {
        let out = run("#If Win64 And Not Mac Then\nok\n#Else\nbad\n#End If\n");
        assert!(out.contains("ok") && !out.contains("bad"), "{out:?}");
    }

    #[test]
    fn directive_with_trailing_comment() {
        let out = run("#If Win64 Then ' 64-bit only\nok\n#End If\n");
        assert!(out.contains("ok"), "{out:?}");
    }

    #[test]
    fn unbalanced_if_errors() {
        assert!(preprocess("#If Win64 Then\nx\n", &cc()).is_err());
        assert!(preprocess("x\n#End If\n", &cc()).is_err());
    }

    #[test]
    fn non_directive_hash_untouched() {
        // A date literal mid-expression is not a directive and must survive.
        let out = run("d = #1/2/2020#\n");
        assert!(out.contains("#1/2/2020#"), "{out:?}");
    }

    #[test]
    fn vmr05_array_shape_offsets() {
        let fixture = include_str!(
            "../../../conformance/vm_package/identity_seed/vmr05_array_shape_bounds.bas"
        );

        for eol in ["\n", "\r\n", "\r"] {
            let prefix = [
                "#If Mac Then",
                "' 非active branch must be blanked",
                "#Else",
                "' café active branch",
                "#End If",
                "",
            ]
            .join(eol);
            let fixture = fixture.replace('\n', eol);
            let malformed = fixture.replacen("explicit(0) = 11", "explicit(0) = )", 1);
            let source = format!("{prefix}{malformed}");
            let active = preprocess(&source, &cc()).expect("conditional preprocessing");

            assert_eq!(active.len(), source.len(), "EOL={eol:?}");
            assert!(!active.contains("非active"), "inactive branch survived");
            assert!(active.contains("café active"), "active branch was blanked");

            let marker = "explicit(0) = )";
            let expected_offset = source.find(marker).expect("source marker")
                + marker.rfind(')').expect("unexpected token");
            assert_eq!(
                active.find(marker).expect("active marker")
                    + marker.rfind(')').expect("unexpected token"),
                expected_offset,
                "preprocessing changed the active token's source-byte offset ({eol:?})"
            );

            let error = calcvba_syntax::parse(&active)
                .errors()
                .iter()
                .find(|error| error.message == "expected expression after `=`")
                .cloned()
                .expect("expected expression diagnostic");
            assert_eq!(error.offset as usize, expected_offset, "EOL={eol:?}");
            assert_eq!(source.as_bytes()[error.offset as usize], b')');
        }
    }

    #[test]
    fn duplicate_const_and_string_condition_are_errors() {
        assert!(
            preprocess(
                "#If Win64 Then\n#Const P = 8\n#Else\n#Const P = 4\n#End If\n",
                &cc()
            )
            .is_err()
        );
        assert!(preprocess("#Const S = \"x\"\n#If S Then\n#End If\n", &cc()).is_err());
    }

    #[test]
    fn continuation_endif_suffix_and_vba6() {
        let out = run("#Const A = 1 _\n + 1\n#If A = 2 _\n Then\nyes\n#EndIf\n");
        assert!(out.contains("yes"), "{out:?}");
        let out = run(
            "#Const X% = 1\n#If X Then\nyes\n#End If\n#If VBA6 And Not Win16 Then\nsix\n#End If\n",
        );
        assert!(out.contains("yes") && out.contains("six"), "{out:?}");
    }

    #[test]
    fn exponentiation_chains_are_left_associative_in_cond_comp() {
        let out = run("#Const P = 2 ^ 3 ^ 2\n\
             #If P = 64 And 2 ^ 3 ^ 2 ^ 2 = 4096 And 2 ^ 2 ^ 10 = 1048576 And (-4) ^ 2 ^ 0.5 = 4 And -2 ^ 3 ^ 2 = -64 And 2 ^ (3 ^ 2) = 512 Then\n\
             left_assoc\n\
             #Else\n\
             wrong_assoc\n\
             #End If\n");
        assert!(
            out.contains("left_assoc") && !out.contains("wrong_assoc"),
            "{out:?}"
        );
    }
}
