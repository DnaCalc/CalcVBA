//! Signature help: the procedure being called at a position and the
//! parameter the caret is in.
//!
//! The call is read from the text before the caret, as completion reads its
//! receiver: a line being typed does not parse. The callee is then resolved
//! from the caret's scope through the compiler's resolution environment, as
//! completion resolves names: a source procedure, `Declare` or event shows its
//! declaration as written; a VBA library function its catalogued parameters;
//! a type library member its parameter names.

use calcvba_bundle::ProjectMemberKind;
use calcvba_com::{
    TypeLibMemberInvokeKind, TypeLibMemberMetadata, TypeLibParamType, TypeLibWireType,
};
use calcvba_symbol::ResolutionContext;
use calcvba_symbol::binding::{Binding, DispatchRoute};
use calcvba_symbol::catalog::intrinsic_entry;
use calcvba_symbol::model::SymbolImpl;
use calcvba_syntax::{SyntaxKind, SyntaxNode};

use crate::completion::{path_at, receiver_text};
use crate::resolve::{
    ModuleView, Receiver, Resolver, app_object_type, find_in_scope_any, walk_with_path,
};
use crate::syntax::{header_text, name_text};
use crate::text::TextRange;
use crate::workspace::{ModuleId, Solution};

/// The signature of the procedure being called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureHelp {
    /// The declaration as written (`Public Function Twice(ByVal x As Long) As
    /// Long`), or a library member as `Name(a, [b])`.
    pub label: String,
    pub parameters: Vec<SignatureParameter>,
    /// The parameter the caret is in: by position, or by the name before
    /// `:=`. `None` past the last parameter.
    pub active_parameter: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureParameter {
    pub name: String,
    /// The parameter as declared (`Optional ByVal b As Long = 1`), or its
    /// name for a library member.
    pub label: String,
    pub optional: bool,
    /// A `ParamArray`: every further argument is this parameter.
    pub param_array: bool,
}

impl Solution {
    /// The signature of the call the caret at `offset` is in, if any.
    pub fn signature_help(&self, module: ModuleId, offset: u32) -> Option<SignatureHelp> {
        let text = self.module_text(module)?;
        let call = call_at(text, offset as usize)?;
        let project = self.module_project(module)?;
        let analysis = self.analysis(project);
        let resolver = Resolver::new(self, &analysis)?;
        let view = resolver.view(module)?;
        let path = path_at(view.root, offset);
        let mut help = self.signature_of(&resolver, &view, &path, &call.callee)?;
        help.active_parameter = match &call.named {
            Some(name) => help
                .parameters
                .iter()
                .position(|p| p.name.eq_ignore_ascii_case(name)),
            None => match help.parameters.iter().position(|p| p.param_array) {
                Some(rest) if call.index >= rest => Some(rest),
                _ => (call.index < help.parameters.len()).then_some(call.index),
            },
        };
        Some(help)
    }

    fn signature_of(
        &self,
        resolver: &Resolver<'_>,
        view: &ModuleView<'_>,
        path: &[SyntaxNode<'_>],
        callee: &str,
    ) -> Option<SignatureHelp> {
        let scope = resolver.scope_of(view, path);
        let env = resolver.env;
        let parse = calcvba_syntax::parse_expression(callee);
        let expr = parse
            .syntax()
            .child_nodes()
            .into_iter()
            .find(|n| n.kind().is_expr())?;
        let binding: Binding = match expr.kind() {
            SyntaxKind::IdentExpr => {
                let token = expr.ident_name_token()?;
                let name = name_text(&token);
                let binding = env.resolve(&ResolutionContext::at(scope), name)?;
                resolver.app_object_member(scope, binding, name)
            }
            SyntaxKind::MemberExpr => {
                let token = expr.member_name_token()?;
                let name = name_text(&token);
                let receiver = match expr.member_receiver() {
                    Some(inner) => resolver.receiver_of(view, inner, path)?,
                    None => resolver.with_receiver(view, path)?,
                };
                match receiver {
                    Receiver::Module(module) => {
                        let module_scope = env.module_scope(&module)?;
                        let symbol = find_in_scope_any(env, module_scope, name)?;
                        return self.symbol_signature(resolver, symbol, name);
                    }
                    Receiver::Project(qualifier) | Receiver::Library(qualifier) => {
                        let binding = env.resolve_qualified(&[qualifier.as_str(), name])?;
                        resolver.app_object_member(scope, binding, name)
                    }
                    Receiver::Value(ty) => env.resolve_member_from_scope(scope, &ty, name, None)?,
                    Receiver::Enum(_) => return None,
                }
            }
            _ => return None,
        };
        let written = callee.rsplit('.').next().unwrap_or(callee);
        if let Some(symbol) = binding.symbol {
            return self.symbol_signature(resolver, symbol, written);
        }
        match &binding.route {
            DispatchRoute::Native(id) => {
                let entry = intrinsic_entry(*id);
                let name = entry
                    .names
                    .iter()
                    .find(|n| n.eq_ignore_ascii_case(written))
                    .or_else(|| entry.names.first())?;
                let required = entry.sig.min_args as usize;
                Some(library_signature(
                    name,
                    entry.param_names.iter().enumerate().map(|(i, p)| {
                        (
                            p.to_string(),
                            i >= required,
                            entry.sig.param_array && i + 1 == entry.param_names.len(),
                        )
                    }),
                ))
            }
            DispatchRoute::ExternMember {
                member,
                param_names,
                param_optional,
                variadic,
                ..
            } => Some(library_signature(
                member,
                param_names.iter().enumerate().map(|(i, p)| {
                    (
                        p.clone(),
                        param_optional.get(i).copied().unwrap_or(false),
                        *variadic && i + 1 == param_names.len(),
                    )
                }),
            )),
            DispatchRoute::ComMember {
                member_name,
                member,
                ..
            } => Some(library_signature(
                member_name,
                member.parameter_names.iter().enumerate().map(|(i, p)| {
                    (
                        p.clone(),
                        member.parameter_optional.get(i).copied().unwrap_or(false),
                        false,
                    )
                }),
            )),
            _ => None,
        }
    }

    /// The signature of a symbol of the symbol table: a source declaration's
    /// header and parameters as written, else its signature's parameters.
    fn symbol_signature(
        &self,
        resolver: &Resolver<'_>,
        symbol: calcvba_symbol::model::SymbolId,
        written: &str,
    ) -> Option<SignatureHelp> {
        let env = resolver.env;
        let found = env.symbols.symbol(symbol)?;
        if let (Some(module_name), Some(span)) =
            (&found.provenance.module_name, found.provenance.span)
            && let Some(module) = resolver.analysis.module_named(self, module_name)
            && let Some(help) = self.declared_signature(module, span.start)
        {
            return Some(help);
        }
        if let SymbolImpl::Native(id) = &found.imp {
            let entry = intrinsic_entry(*id);
            let required = entry.sig.min_args as usize;
            return Some(library_signature(
                written,
                entry
                    .param_names
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (p.to_string(), i >= required, false)),
            ));
        }
        let signature = match &found.imp {
            SymbolImpl::Signature(id) => env.signatures.get(*id)?,
            SymbolImpl::Property(group) => env.signatures.get(group.get?)?,
            _ => return None,
        };
        Some(library_signature(
            written,
            signature
                .params
                .iter()
                .map(|p| (p.name.clone(), p.optional, p.param_array)),
        ))
    }

    /// The declaration whose name starts at `start` in `module`: its header
    /// line and its parameters as written.
    fn declared_signature(&self, module: ModuleId, start: u32) -> Option<SignatureHelp> {
        let parse = self.module_parse(module)?;
        let mut declaration = None;
        walk_with_path(parse.parse.syntax(), &mut Vec::new(), &mut |token, path| {
            if declaration.is_none() && token.offset == start {
                declaration = path.iter().rev().copied().find(|n| {
                    crate::resolve::is_proc_decl(n.kind())
                        || matches!(n.kind(), SyntaxKind::DeclareStmt | SyntaxKind::EventDecl)
                });
            }
        });
        let declaration = declaration?;
        let parameters = declaration
            .param_list()
            .map(|list| list.params())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|param| {
                let tokens = param.child_tokens();
                let name = tokens
                    .iter()
                    .find(|t| matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent))?;
                Some(SignatureParameter {
                    name: name_text(name).to_string(),
                    label: header_text(param).trim().to_string(),
                    optional: tokens.iter().any(|t| t.kind == SyntaxKind::KwOptional),
                    param_array: tokens.iter().any(|t| t.kind == SyntaxKind::KwParamArray),
                })
            })
            .collect();
        Some(SignatureHelp {
            label: header_text(declaration).trim().to_string(),
            parameters,
            active_parameter: None,
        })
    }
}

impl Solution {
    /// The type-library member named at `offset` (`w.Count`, `w.Caption = x`,
    /// `.Move 1`, or `Range` of the application object): the name's range and
    /// the member's declaration from the library's descriptor. The target of an
    /// assignment is the member's `Let` (or its `Set`, in a `Set` statement).
    pub(crate) fn library_member_at(
        &self,
        module: ModuleId,
        offset: u32,
    ) -> Option<(TextRange, String)> {
        let text = self.module_text(module)?;
        let (start, end) = name_bounds(text, offset as usize)?;
        let project = self.module_project(module)?;
        let analysis = self.analysis(project);
        let resolver = Resolver::new(self, &analysis)?;
        let view = resolver.view(module)?;
        let path = path_at(view.root, start as u32);
        let scope = resolver.scope_of(&view, &path);
        let name = &text[start..end];
        let ty = if text[..start].ends_with('.') {
            let parse = calcvba_syntax::parse_expression(&receiver_text(&text[..end]));
            let expr = parse
                .syntax()
                .child_nodes()
                .into_iter()
                .find(|n| n.kind() == SyntaxKind::MemberExpr)?;
            let receiver = match expr.member_receiver() {
                Some(inner) => resolver.receiver_of(&view, inner, &path)?,
                None => resolver.with_receiver(&view, &path)?,
            };
            match receiver {
                Receiver::Value(ty) => ty,
                Receiver::Library(library) => {
                    let binding = resolver.env.resolve_qualified(&[library.as_str(), name])?;
                    app_object_type(&binding)?
                }
                _ => return None,
            }
        } else {
            if path.last()?.kind() != SyntaxKind::IdentExpr {
                return None;
            }
            let binding = resolver.env.resolve(&ResolutionContext::at(scope), name)?;
            app_object_type(&binding)?
        };
        let (read, write) = (None, Some(ProjectMemberKind::PropertyLet));
        let set = Some(ProjectMemberKind::PropertySet);
        let wants = match assignment_of(&path, text, start, end) {
            Some(SyntaxKind::SetStmt) => [set, write, read],
            Some(_) => [write, set, read],
            None => [read, write, set],
        };
        let binding = wants.into_iter().find_map(|want| {
            resolver
                .env
                .resolve_member_from_scope(scope, &ty, name, want)
        })?;
        let DispatchRoute::ComMember {
            member_name,
            member,
            ..
        } = &binding.route
        else {
            return None;
        };
        Some((
            TextRange::new(start as u32, end as u32),
            descriptor_declaration(member_name, member),
        ))
    }
}

/// The identifier around `offset`, as byte bounds.
fn name_bounds(text: &str, offset: usize) -> Option<(usize, usize)> {
    if !text.is_char_boundary(offset) {
        return None;
    }
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let start = text[..offset]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_name(*c))
        .last()
        .map_or(offset, |(i, _)| i);
    let end = text[offset..]
        .char_indices()
        .find(|(_, c)| !is_name(*c))
        .map_or(text.len(), |(i, _)| offset + i);
    (start < end).then_some((start, end))
}

/// The kind of assignment statement whose target ends with the name at
/// `start..end`, if any.
fn assignment_of(
    path: &[SyntaxNode<'_>],
    text: &str,
    start: usize,
    end: usize,
) -> Option<SyntaxKind> {
    let statement = path.iter().rev().find(|n| {
        matches!(
            n.kind(),
            SyntaxKind::AssignStmt | SyntaxKind::LetStmt | SyntaxKind::SetStmt
        )
    })?;
    let (target_start, target_end) = statement.assign_target()?.text_range();
    let (target_start, target_end) = (target_start as usize, target_end as usize);
    (target_start <= start && end <= target_end && text.get(end..target_end)?.trim().is_empty())
        .then_some(statement.kind())
}

/// A type-library member as a VBA declaration: `Property Get Count() As
/// Long`, `Sub Move(Left As Single, Optional Top As Variant)`.
fn descriptor_declaration(name: &str, member: &TypeLibMemberMetadata) -> String {
    let parameters: Vec<String> = member
        .parameter_names
        .iter()
        .enumerate()
        .map(|(i, parameter)| {
            let mut declared = String::new();
            if member.parameter_optional.get(i).copied().unwrap_or(false) {
                declared.push_str("Optional ");
            }
            let wire = member.parameter_wire_types.get(i);
            let ty = member.parameter_types.get(i);
            let by_ref = matches!(
                wire,
                Some(
                    TypeLibWireType::ByRefSafeArray { .. }
                        | TypeLibWireType::ByRefSafeArrayVariant
                        | TypeLibWireType::ByRefRecord { .. }
                )
            ) || ty.is_some_and(|ty| type_name(*ty).1);
            if by_ref {
                declared.push_str("ByRef ");
            }
            declared.push_str(parameter);
            if let Some(ty) = wire_type_name(wire, ty) {
                declared.push_str(" As ");
                declared.push_str(&ty);
            }
            declared
        })
        .collect();
    let returns = wire_type_name(
        member.return_wire_type.as_ref(),
        member.return_type.as_ref(),
    );
    let head = match member.invoke_kind {
        TypeLibMemberInvokeKind::PropertyGet => "Property Get",
        TypeLibMemberInvokeKind::PropertyPut => "Property Let",
        TypeLibMemberInvokeKind::PropertyPutRef => "Property Set",
        TypeLibMemberInvokeKind::Method if returns.is_some() => "Function",
        TypeLibMemberInvokeKind::Method => "Sub",
    };
    let mut declaration = format!("{head} {name}({})", parameters.join(", "));
    if let Some(returns) = returns
        && !matches!(
            member.invoke_kind,
            TypeLibMemberInvokeKind::PropertyPut | TypeLibMemberInvokeKind::PropertyPutRef
        )
    {
        declaration.push_str(" As ");
        declaration.push_str(&returns);
    }
    declaration
}

/// The VBA name of a descriptor type: the interface or record named by the
/// wire type, an array of its element, else the Automation type.
fn wire_type_name(wire: Option<&TypeLibWireType>, ty: Option<&TypeLibParamType>) -> Option<String> {
    match wire {
        Some(
            TypeLibWireType::InterfacePointer { name }
            | TypeLibWireType::Record { name, .. }
            | TypeLibWireType::ByRefRecord { name, .. },
        ) => Some(name.clone()),
        Some(
            TypeLibWireType::SafeArray { element_vt, .. }
            | TypeLibWireType::ByRefSafeArray { element_vt, .. },
        ) => vt_name(*element_vt).map(|element| format!("{element}()")),
        Some(TypeLibWireType::SafeArrayVariant | TypeLibWireType::ByRefSafeArrayVariant) => {
            Some("Variant()".into())
        }
        Some(TypeLibWireType::Automation(ty)) => Some(type_name(*ty).0)
            .filter(|n| !n.is_empty())
            .map(str::to_string),
        None => ty
            .map(|ty| type_name(*ty).0)
            .filter(|n| !n.is_empty())
            .map(str::to_string),
    }
}

/// An Automation type's VBA name, and whether it is passed by reference. A
/// record without its name has none.
fn type_name(ty: TypeLibParamType) -> (&'static str, bool) {
    use TypeLibParamType as T;
    match ty {
        T::Variant => ("Variant", false),
        T::Long => ("Long", false),
        T::Integer => ("Integer", false),
        T::String => ("String", false),
        T::Boolean => ("Boolean", false),
        T::Double => ("Double", false),
        T::Single => ("Single", false),
        T::Currency => ("Currency", false),
        T::Date => ("Date", false),
        T::Decimal => ("Variant", false),
        T::Object => ("Object", false),
        T::Byte => ("Byte", false),
        T::LongLong => ("LongLong", false),
        T::LongPtr => ("LongPtr", false),
        T::Record => ("", false),
        T::ByRefVariant => ("Variant", true),
        T::ByRefLong => ("Long", true),
        T::ByRefInteger => ("Integer", true),
        T::ByRefString => ("String", true),
        T::ByRefDouble => ("Double", true),
        T::ByRefSingle => ("Single", true),
        T::ByRefCurrency => ("Currency", true),
        T::ByRefDate => ("Date", true),
        T::ByRefDecimal => ("Variant", true),
        T::ByRefObject => ("Object", true),
        T::ByRefByte => ("Byte", true),
        T::ByRefBoolean => ("Boolean", true),
        T::ByRefLongLong => ("LongLong", true),
        T::ByRefLongPtr => ("LongPtr", true),
        T::ByRefRecord => ("", true),
    }
}

/// A safe array element's VBA type, by its `VARTYPE`.
fn vt_name(vt: u16) -> Option<&'static str> {
    Some(match vt {
        2 => "Integer",
        3 => "Long",
        4 => "Single",
        5 => "Double",
        6 => "Currency",
        7 => "Date",
        8 => "String",
        9 | 13 => "Object",
        11 => "Boolean",
        12 => "Variant",
        17 => "Byte",
        20 => "LongLong",
        _ => return None,
    })
}

/// A library member's signature, `Name(a, [b])`.
fn library_signature(
    name: &str,
    parameters: impl Iterator<Item = (String, bool, bool)>,
) -> SignatureHelp {
    let parameters: Vec<SignatureParameter> = parameters
        .map(|(name, optional, param_array)| SignatureParameter {
            label: name.clone(),
            name,
            optional,
            param_array,
        })
        .collect();
    let shown: Vec<String> = parameters
        .iter()
        .map(|p| {
            if p.optional {
                format!("[{}]", p.name)
            } else {
                p.name.clone()
            }
        })
        .collect();
    SignatureHelp {
        label: format!("{name}({})", shown.join(", ")),
        parameters,
        active_parameter: None,
    }
}

/// The call the caret is in, read from the text before it.
#[derive(Debug, PartialEq, Eq)]
struct CallAt {
    /// The callee as written (`Twice`, `c.Bump`, `.Item`).
    callee: String,
    /// The argument the caret is in, by position.
    index: usize,
    /// The name before `:=` when the caret's argument is named.
    named: Option<String>,
}

/// The call around `offset`: the innermost unclosed `(` that follows a name,
/// else a statement-style call (`Name arg, arg`). `None` in a string or a
/// comment.
fn call_at(text: &str, offset: usize) -> Option<CallAt> {
    if !text.is_char_boundary(offset) {
        return None;
    }
    let line = logical_line_before(text, offset);
    // Open parentheses (byte positions in `line`), outside strings.
    let mut opens: Vec<usize> = Vec::new();
    let mut in_string = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => in_string = !in_string,
            _ if in_string => {}
            '\'' => return None,
            '(' => opens.push(i),
            ')' => {
                opens.pop();
            }
            _ => {}
        }
    }
    if in_string {
        return None;
    }
    for &open in opens.iter().rev() {
        let callee = receiver_text(line[..open].trim_end());
        if callee
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '.' || c == '[')
        {
            let (index, named) = argument_at(&line[open + 1..]);
            return Some(CallAt {
                callee,
                index,
                named,
            });
        }
    }
    if !opens.is_empty() {
        return None;
    }
    // A statement call: `[Call] Name arg, arg` at the start of the statement.
    let statement = line.rsplit(':').next().unwrap_or(&line).trim_start();
    let statement = statement
        .strip_prefix("Call ")
        .or_else(|| statement.strip_prefix("call "))
        .unwrap_or(statement);
    let end = statement
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '!' | '[' | ']')))
        .map_or(statement.len(), |(i, _)| i);
    let (callee, rest) = statement.split_at(end);
    if callee.is_empty() || !rest.starts_with([' ', '\t']) {
        return None;
    }
    let rest = rest.trim_start();
    if rest.starts_with('=') {
        return None;
    }
    let (index, named) = argument_at(rest);
    Some(CallAt {
        callee: callee.to_string(),
        index,
        named,
    })
}

/// The argument position at the end of `args` (the text after a call's `(`
/// or name): top-level commas before it, and its name when it is `name:=`.
fn argument_at(args: &str) -> (usize, Option<String>) {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut index = 0;
    let mut current = 0;
    for (i, ch) in args.char_indices() {
        match ch {
            '"' => in_string = !in_string,
            _ if in_string => {}
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                index += 1;
                current = i + 1;
            }
            _ => {}
        }
    }
    let segment = args[current..].trim_start();
    let named = segment.find(":=").and_then(|at| {
        let name = segment[..at].trim();
        (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .then(|| name.to_string())
    });
    (index, named)
}

/// The text of the logical line before `offset`: its physical lines joined
/// where they end in a line continuation (` _`).
fn logical_line_before(text: &str, offset: usize) -> String {
    use calcvba_syntax::lines::{line_end, line_start, previous_line_start};
    let bytes = text.as_bytes();
    let mut start = line_start(bytes, offset);
    let mut parts = vec![&text[start..offset]];
    while let Some(previous_start) = previous_line_start(bytes, start) {
        let previous = &text[previous_start..line_end(bytes, previous_start)];
        match previous.trim_end().strip_suffix(" _") {
            Some(body) => {
                parts.push(body);
                start = previous_start;
            }
            None => break,
        }
    }
    parts.reverse();
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_call_before_the_caret() {
        let at = |line: &str| call_at(line, line.len());
        assert_eq!(
            at("x = Add(1, "),
            Some(CallAt {
                callee: "Add".into(),
                index: 1,
                named: None
            })
        );
        assert_eq!(at("x = Add(b:=").unwrap().named.as_deref(), Some("b"));
        assert_eq!(at("    c.Bump 1, ").unwrap().callee, "c.Bump");
        assert_eq!(at("x = a.b(1).Item(\"k\", ").unwrap().callee, "a.b(1).Item");
        assert_eq!(at("x = \"(\""), None);
        assert_eq!(at("x = 1"), None);
    }
}
