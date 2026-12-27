use std::sync::Arc;

use crate::green::{Checkpoint, GreenNode, GreenNodeBuilder};
use crate::lexer;
use crate::syntax_kind::SyntaxKind;
use calcvba_diagnostics::{Diagnostic, DiagnosticPhase, DiagnosticSource, SourceSpan};

/// The result of parsing VBA source code.
pub struct Parse {
    green: Arc<GreenNode>,
    errors: Vec<ParseError>,
}

/// A parse error with a byte offset into the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub offset: u32,
    /// What the parser expected (`expected `)``), or the VBE's own text for a
    /// [`ParseErrorKind::Own`] error.
    pub message: String,
    pub kind: ParseErrorKind,
}

/// How the VBE reports a parse error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseErrorKind {
    /// The logical line does not parse. The VBE's Debug > Compile says
    /// "Syntax error" and selects the whole line, indent and comment included
    /// (Excel 16.0.20625.20174: `    result = (2 + 3` and, without its ` _`,
    /// `    result = (2 +`).
    Line,
    /// A line that parses but breaks a rule its message names (`Option Base 2`:
    /// "Expected: 0 or 1"), or a block that does not close (`expected `End If``).
    Own,
    /// An error whose selection covers more than one token.
    OwnSpan { end: u32 },
}

/// The VBE's message for a line that does not parse.
pub const SYNTAX_ERROR: &str = "Syntax error";

impl ParseError {
    /// The message Debug > Compile shows for this error.
    pub fn vbe_message(&self) -> &str {
        match self.kind {
            ParseErrorKind::Line => SYNTAX_ERROR,
            ParseErrorKind::Own | ParseErrorKind::OwnSpan { .. } => &self.message,
        }
    }

    /// The span the VBE selects in `source` for this error: the whole logical
    /// line holding it (from its first physical line's start to its last one's
    /// end, without the line break) for a line that does not parse. Errors
    /// with their own message carry a selection or a single offset.
    pub fn vbe_span(&self, source: &str) -> (u32, u32) {
        match self.kind {
            ParseErrorKind::Line => logical_line_span(source, self.offset),
            ParseErrorKind::Own => (self.offset, self.offset),
            ParseErrorKind::OwnSpan { end } => (self.offset, end),
        }
    }

    pub fn to_diagnostic(&self) -> Diagnostic {
        self.to_diagnostic_with_context(None, None)
    }

    pub fn to_diagnostic_with_context(
        &self,
        module: Option<&str>,
        source_text: Option<&str>,
    ) -> Diagnostic {
        let span = match (source_text, self.kind) {
            (Some(text), _) => self.vbe_span(text),
            (None, ParseErrorKind::OwnSpan { end }) => (self.offset, end),
            (None, _) => (self.offset, self.offset),
        };
        let mut source = DiagnosticSource::new().with_span(SourceSpan::new(span.0, span.1));
        if let Some(module) = module {
            source = source.with_module(module);
        }
        if let Some(source_text) = source_text {
            source = source.with_source_text(source_text);
        }
        let diagnostic = Diagnostic::error(
            "SYN-E-PARSE",
            DiagnosticPhase::Syntax,
            self.vbe_message().to_string(),
        )
        .with_source(source);
        match self.kind {
            ParseErrorKind::Line => diagnostic.with_help(self.message.clone()),
            ParseErrorKind::Own | ParseErrorKind::OwnSpan { .. } => diagnostic,
        }
    }
}

/// The logical line of `source` holding `offset`: physical lines joined by a
/// trailing ` _` count as one, and the span ends before the last one's line
/// break. Lines break at CRLF, CR or LF, as the lexer reads them.
pub fn logical_line_span(source: &str, offset: u32) -> (u32, u32) {
    use crate::lines::{line_end, line_start, next_line_start, previous_line_start};
    let text = source.as_bytes();
    let continued = |start: usize| {
        let line = &source[start..line_end(text, start)];
        let body = line.trim_end_matches([' ', '\t']);
        body.ends_with('_') && body[..body.len() - 1].ends_with([' ', '\t'])
    };
    let mut start = line_start(text, offset as usize);
    while let Some(previous) = previous_line_start(text, start) {
        if !continued(previous) {
            break;
        }
        start = previous;
    }
    let mut last = line_start(text, offset as usize);
    let mut end = line_end(text, last);
    while continued(last) {
        let next = next_line_start(text, end);
        if next >= source.len() {
            break;
        }
        last = next;
        end = line_end(text, last);
    }
    (start as u32, end as u32)
}

impl Parse {
    /// Get the root syntax node for red-tree traversal.
    pub fn syntax(&self) -> crate::red::SyntaxNode<'_> {
        crate::red::SyntaxNode::new(&self.green, 0)
    }

    /// Get the root green node (for cheap cloning).
    pub fn green(&self) -> &Arc<GreenNode> {
        &self.green
    }

    /// Parse errors (syntax remains lossless even with errors).
    pub fn errors(&self) -> &[ParseError] {
        &self.errors
    }
}

/// Parse VBA source into a lossless concrete syntax tree.
///
/// The returned `Parse` always contains a complete tree representing every
/// byte of the input, even when there are syntax errors.
pub fn parse(source: &str) -> Parse {
    let tokens = lexer::tokenize(source);
    let mut p = Parser::new(&tokens);
    p.parse_source_file();
    let (green, errors) = p.finish();
    Parse { green, errors }
}

/// Parse a single VBA expression (e.g. a `#If` conditional-compilation condition).
/// The returned `Parse`'s root (`SourceFile`) wraps the expression as its sole
/// non-trivia child; callers walk to the first expression child to evaluate it.
pub fn parse_expression(source: &str) -> Parse {
    let tokens = lexer::tokenize(source);
    let mut p = Parser::new(&tokens);
    p.start_node(SyntaxKind::SourceFile);
    p.eat_trivia();
    if !p.at_eof() {
        p.parse_expr();
    }
    p.eat_trivia();
    if p.at(SyntaxKind::Eof) {
        p.bump();
    }
    p.finish_node();
    let (green, errors) = p.finish();
    Parse { green, errors }
}

/// File-I/O statements whose leading word lexes as an identifier (not a keyword).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileIoIdent {
    Put,
    Seek,
    Width,
    Unlock,
    Reset,
}

// ─── Parser internals ───────────────────────────────────────────────────────

/// How deep expressions and blocks may nest, together. The parser, the binder and everything else
/// that walks a tree calls itself once a level, and a source from a workbook must not exhaust the
/// stack of the program that opens it. Each operator of an unbroken `a & b & c` is a level too.
const MAX_DEPTH: usize = 1000;

struct Parser<'a> {
    tokens: &'a [(SyntaxKind, &'a str)],
    pos: usize,
    builder: GreenNodeBuilder,
    errors: Vec<ParseError>,
    /// Running byte offset (for error reporting).
    offset: u32,
    /// Extra `Next` closures already consumed by a multi-variable `Next i, j`.
    pending_multinext_closures: usize,
    /// Active source-level `For` parser nesting.
    for_depth: usize,
    /// How many single-line `If`s hold the statement being read in their `Then` part.
    inline_ifs: usize,
    /// How deep the node being parsed lies below its procedure (see [`MAX_DEPTH`]).
    depth: usize,
    /// The nesting passed [`MAX_DEPTH`]: the rest of the source is one error node, and what the
    /// open constructs then miss is not reported.
    too_deep: bool,
    /// `Option` statements already seen (bit per kind), for "Duplicate Option statement".
    options_seen: u8,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [(SyntaxKind, &'a str)]) -> Self {
        Parser {
            tokens,
            pos: 0,
            builder: GreenNodeBuilder::new(),
            errors: Vec::new(),
            offset: 0,
            pending_multinext_closures: 0,
            for_depth: 0,
            inline_ifs: 0,
            depth: 0,
            too_deep: false,
            options_seen: 0,
        }
    }

    // ── Token access ────────────────────────────────────────

    fn current(&self) -> SyntaxKind {
        self.tokens
            .get(self.pos)
            .map(|(k, _)| *k)
            .unwrap_or(SyntaxKind::Eof)
    }

    fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }

    fn at_any(&self, kinds: &[SyntaxKind]) -> bool {
        kinds.contains(&self.current())
    }

    fn at_eof(&self) -> bool {
        self.current() == SyntaxKind::Eof
    }

    /// The next non-trivia token kind.
    fn current_non_trivia(&self) -> SyntaxKind {
        let mut j = self.pos;
        while j < self.tokens.len() {
            let k = self.tokens[j].0;
            if !k.is_trivia() {
                return k;
            }
            j += 1;
        }
        SyntaxKind::Eof
    }

    // ── Token consumption ───────────────────────────────────

    fn bump(&mut self) {
        if self.pos < self.tokens.len() {
            let (kind, text) = self.tokens[self.pos];
            self.builder.token(kind, text);
            self.offset += text.len() as u32;
            self.pos += 1;
        }
    }

    /// Consume the current token as `kind` (a contextual keyword the lexer leaves an
    /// identifier).
    fn bump_as(&mut self, kind: SyntaxKind) {
        if self.pos < self.tokens.len() {
            let (_, text) = self.tokens[self.pos];
            self.builder.token(kind, text);
            self.offset += text.len() as u32;
            self.pos += 1;
        }
    }

    fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: SyntaxKind) {
        if !self.eat(kind) {
            self.error(format!("expected {kind:?}"));
        }
    }

    fn eat_trivia(&mut self) {
        while self.current().is_trivia() {
            self.bump();
        }
    }

    fn eat_whitespace(&mut self) {
        while self.at(SyntaxKind::Whitespace) || self.at(SyntaxKind::LineContinuation) {
            self.bump();
        }
    }

    fn eat_to_eol(&mut self) {
        while !self.at_eof() && !self.at(SyntaxKind::Newline) {
            self.bump();
        }
    }

    /// Consume the rest of a loop header or `Next`/`Loop`/`Wend` clause, stopping at a `:` so that
    /// statements after it on the same physical line (`For i = 1 To 3: s = s + i: Next i`) still parse.
    fn eat_to_clause_end(&mut self) {
        while !self.at_eof() && !self.at(SyntaxKind::Newline) && !self.at(SyntaxKind::Colon) {
            self.bump();
        }
    }

    /// Enter a procedure body after its header (modifiers, keyword, name,
    /// params, return type). A single-line procedure puts its whole body and
    /// `End <kw>` after a `:` on the same physical line
    /// (`Property Get X() As Long: X = m_X: End Property`); consume that
    /// separator so the body block parses the inline statements (which stop at
    /// `End`). Otherwise consume the rest of the header line as usual.
    fn enter_proc_body(&mut self) {
        self.eat_whitespace();
        if self.at(SyntaxKind::Colon) {
            self.bump();
        } else {
            self.eat_to_eol();
        }
    }

    /// The end of an assignment or call statement: anything but white space before the next
    /// statement boundary (`s = "x" &hello` lexes `&he` as a hex literal, then `llo`) is a syntax
    /// error in Excel's compiler ("Expected: end of statement"); the rest of the statement is
    /// still consumed so parsing resumes at the boundary.
    fn expect_statement_end(&mut self) {
        self.eat_whitespace();
        if !self.at_eof()
            && !self.at(SyntaxKind::Newline)
            && !self.at(SyntaxKind::Comment)
            && !self.at(SyntaxKind::Colon)
            && !self.at(SyntaxKind::KwElse)
        {
            self.error("expected end of statement".into());
        }
        self.eat_to_statement_end();
    }

    fn eat_to_statement_end(&mut self) {
        while !self.at_eof()
            && !self.at(SyntaxKind::Newline)
            && !self.at(SyntaxKind::Comment)
            && !self.at(SyntaxKind::Colon)
            && !self.at(SyntaxKind::KwElse)
        {
            self.bump();
        }
    }

    // ── Error handling ──────────────────────────────────────

    /// The current logical line does not parse ("Syntax error").
    fn error(&mut self, message: String) {
        if self.too_deep {
            return;
        }
        self.errors.push(ParseError {
            offset: self.offset,
            message,
            kind: ParseErrorKind::Line,
        });
    }

    /// An error reported with its own message (see [`ParseErrorKind::Own`]).
    fn error_own(&mut self, message: &str) {
        if self.too_deep {
            return;
        }
        self.errors.push(ParseError {
            offset: self.offset,
            message: message.to_string(),
            kind: ParseErrorKind::Own,
        });
    }

    fn error_span(&mut self, message: &str, start: u32, end: u32) {
        self.errors.push(ParseError {
            offset: start,
            message: message.to_string(),
            kind: ParseErrorKind::OwnSpan { end },
        });
    }

    /// Wrap remaining tokens up to the next line boundary in an ErrorNode.
    fn error_recover(&mut self, message: &str) {
        self.error(message.to_string());
        self.builder.start_node(SyntaxKind::ErrorNode);
        self.eat_to_eol();
        self.builder.finish_node();
    }

    // ── Node construction ───────────────────────────────────

    fn start_node(&mut self, kind: SyntaxKind) {
        self.builder.start_node(kind);
    }

    fn finish_node(&mut self) {
        self.builder.finish_node();
    }

    fn checkpoint(&self) -> Checkpoint {
        self.builder.checkpoint()
    }

    fn start_node_at(&mut self, cp: Checkpoint, kind: SyntaxKind) {
        self.builder.start_node_at(cp, kind);
    }

    fn finish(self) -> (Arc<GreenNode>, Vec<ParseError>) {
        (self.builder.finish(), self.errors)
    }

    // ── Expression parsing (Pratt parser) ────────────────────

    /// Prefix binding power for unary operators.
    fn prefix_binding_power(kind: SyntaxKind) -> Option<u8> {
        match kind {
            SyntaxKind::KwNot => Some(12),
            SyntaxKind::Minus | SyntaxKind::Plus => Some(26),
            _ => None,
        }
    }

    /// Infix binding power: (left, right). Left < right for left-assoc.
    fn infix_binding_power(kind: SyntaxKind) -> Option<(u8, u8)> {
        match kind {
            SyntaxKind::KwImp => Some((2, 3)),
            SyntaxKind::KwEqv => Some((4, 5)),
            SyntaxKind::KwXor => Some((6, 7)),
            SyntaxKind::KwOr => Some((8, 9)),
            SyntaxKind::KwAnd => Some((10, 11)),
            SyntaxKind::Eq
            | SyntaxKind::LtGt
            | SyntaxKind::Lt
            | SyntaxKind::Gt
            | SyntaxKind::LtEq
            | SyntaxKind::GtEq
            | SyntaxKind::KwLike
            | SyntaxKind::KwIs => Some((14, 15)),
            SyntaxKind::Ampersand => Some((16, 17)),
            SyntaxKind::Plus | SyntaxKind::Minus => Some((18, 19)),
            SyntaxKind::KwMod => Some((20, 21)),
            SyntaxKind::Backslash => Some((22, 23)),
            SyntaxKind::Star | SyntaxKind::Slash => Some((24, 25)),
            SyntaxKind::Caret => Some((27, 28)),
            _ => None,
        }
    }

    fn is_expr_name_token(kind: SyntaxKind) -> bool {
        matches!(kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent)
            || kind.is_contextual_name_keyword()
    }

    /// True when the current parenthesized postfix indexes a receiver that
    /// immediately continues with member access (`obj(1).Foo arg`), so it still
    /// belongs to an implicit statement-call callee.
    fn paren_postfix_continues_member(&self) -> bool {
        debug_assert!(self.at(SyntaxKind::LParen));

        let mut j = self.pos;
        let mut depth: i32 = 0;
        while j < self.tokens.len() {
            match self.tokens[j].0 {
                SyntaxKind::LParen => depth += 1,
                SyntaxKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        j += 1;
                        while j < self.tokens.len()
                            && matches!(
                                self.tokens[j].0,
                                SyntaxKind::Whitespace | SyntaxKind::LineContinuation
                            )
                        {
                            j += 1;
                        }
                        return matches!(
                            self.tokens.get(j).map(|(kind, _)| *kind),
                            Some(SyntaxKind::Dot | SyntaxKind::Bang)
                        );
                    }
                }
                SyntaxKind::Eof | SyntaxKind::Newline | SyntaxKind::Comment | SyntaxKind::Colon => {
                    return false;
                }
                _ => {}
            }
            j += 1;
        }

        false
    }

    fn paren_postfix_is_attached(&self) -> bool {
        debug_assert!(self.at(SyntaxKind::LParen));
        self.pos > 0
            && !matches!(
                self.tokens[self.pos - 1].0,
                SyntaxKind::Whitespace | SyntaxKind::LineContinuation
            )
    }

    /// Expressions end at logical line boundaries. The lexer includes the
    /// physical newline in a LineContinuation token when VBA joins lines.
    fn is_expr_stop(kind: SyntaxKind) -> bool {
        matches!(
            kind,
            SyntaxKind::Eof
                | SyntaxKind::Newline
                | SyntaxKind::Comment
                | SyntaxKind::KwThen
                | SyntaxKind::KwElse
                | SyntaxKind::KwTo
                | SyntaxKind::Colon
        )
    }

    /// True if the current token can start a primary expression.
    fn is_expr_start(&self) -> bool {
        match self.current() {
            SyntaxKind::IntLiteral
            | SyntaxKind::FloatLiteral
            | SyntaxKind::HexLiteral
            | SyntaxKind::OctLiteral
            | SyntaxKind::StringLiteral
            | SyntaxKind::DateLiteral
            | SyntaxKind::KwTrue
            | SyntaxKind::KwFalse
            | SyntaxKind::KwEmpty
            | SyntaxKind::KwNull
            | SyntaxKind::KwNothing
            | SyntaxKind::KwMe
            | SyntaxKind::KwNew
            | SyntaxKind::KwTypeOf
            | SyntaxKind::KwAddressOf
            | SyntaxKind::LParen
            | SyntaxKind::Dot
            | SyntaxKind::Bang
            | SyntaxKind::Hash => true,
            k if Self::is_expr_name_token(k) => true,
            k if Self::prefix_binding_power(k).is_some() => true,
            _ => false,
        }
    }

    /// Parse an expression (public entry point for statements).
    fn parse_expr(&mut self) {
        self.eat_whitespace();
        self.parse_expr_bp(0);
    }

    fn parse_required_expr(&mut self, message: &str) -> bool {
        if self.is_expr_start() {
            self.parse_expr();
            true
        } else {
            self.start_node(SyntaxKind::ErrorNode);
            self.error(message.to_string());
            self.finish_node();
            false
        }
    }

    /// Parse an lvalue expression (only postfix ops — member, index).
    fn parse_lvalue_expr(&mut self) {
        self.eat_whitespace();
        self.parse_expr_bp(29);
    }

    /// Parse the callee of an implicit statement call. A following parenthesized
    /// expression belongs to the argument list (`Foo (x)`), not the callee.
    fn parse_statement_call_callee_expr(&mut self) {
        self.eat_whitespace();
        self.parse_expr_bp_with_options(29, false);
    }

    /// Pratt parser core.
    fn parse_expr_bp(&mut self, min_bp: u8) {
        self.parse_expr_bp_with_options(min_bp, true);
    }

    fn parse_expr_bp_with_options(&mut self, min_bp: u8, allow_index_postfix: bool) {
        let depth = self.depth;
        if self.enter_level() {
            self.parse_expr_levels(min_bp, allow_index_postfix);
        }
        self.depth = depth;
    }

    /// Goes one level deeper. Past [`MAX_DEPTH`] the rest of the source becomes one error node,
    /// and the constructs that are open end there.
    fn enter_level(&mut self) -> bool {
        self.depth += 1;
        if self.depth <= MAX_DEPTH {
            return true;
        }
        self.start_node(SyntaxKind::ErrorNode);
        self.error_own("too many nested expressions or blocks");
        self.too_deep = true;
        while self.pos < self.tokens.len() && !self.at_eof() {
            self.bump();
        }
        self.finish_node();
        false
    }

    fn parse_expr_levels(&mut self, min_bp: u8, allow_index_postfix: bool) {
        let before = self.pos;

        // ── Prefix / primary ───────────────────────────────
        let cp = self.checkpoint();

        if let Some(r_bp) = Self::prefix_binding_power(self.current()) {
            self.start_node(SyntaxKind::UnaryExpr);
            self.bump(); // operator
            self.eat_whitespace();
            self.parse_expr_bp(r_bp);
            self.finish_node();
        } else {
            self.parse_primary_expr();
        }

        // If primary made no progress, bail out to avoid infinite loop.
        if self.pos == before {
            return;
        }

        // ── Infix / postfix loop ───────────────────────────
        loop {
            let had_whitespace = matches!(
                self.current(),
                SyntaxKind::Whitespace | SyntaxKind::LineContinuation
            );
            // A line continuation in that white space keeps a following `.` a member access:
            // Excel's macro recorder writes `Sheets(Array(..)) _` / `.Select Replace:=False`.
            let mut j = self.pos;
            let mut had_continuation = false;
            while let Some((kind, _)) = self.tokens.get(j) {
                match kind {
                    SyntaxKind::Whitespace => {}
                    SyntaxKind::LineContinuation => had_continuation = true,
                    _ => break,
                }
                j += 1;
            }
            self.eat_whitespace();

            let kind = self.current();
            if Self::is_expr_stop(kind) {
                break;
            }

            // Postfix: `.`, `!`, `(`
            match kind {
                SyntaxKind::Dot | SyntaxKind::Bang => {
                    if min_bp > 30 {
                        break;
                    }
                    // A statement callee followed by white space and a leading `.` or `!`
                    // (`Zero .pass`, `Zero !pass` inside `With`) is a call whose first
                    // argument is the With member, not a member access on the callee.
                    if !allow_index_postfix && had_whitespace && !had_continuation {
                        break;
                    }
                    if !self.enter_level() {
                        break;
                    }
                    self.start_node_at(cp, SyntaxKind::MemberExpr);
                    self.bump(); // . or !
                    self.eat_whitespace();
                    if self.at(SyntaxKind::Ident)
                        || self.at(SyntaxKind::BracketedIdent)
                        || self.current().is_keyword()
                    {
                        self.bump();
                    }
                    // Type suffix after member name
                    if self.at(SyntaxKind::TypeSuffix) {
                        self.bump();
                    }
                    self.finish_node();
                    continue;
                }
                SyntaxKind::LParen => {
                    let allow_index_here = allow_index_postfix
                        || self.paren_postfix_is_attached()
                        || self.paren_postfix_continues_member();
                    if !allow_index_here || min_bp > 30 {
                        break;
                    }
                    if !self.enter_level() {
                        break;
                    }
                    self.start_node_at(cp, SyntaxKind::IndexExpr);
                    self.parse_arg_list();
                    self.finish_node();
                    continue;
                }
                _ => {}
            }

            // Infix
            if let Some((l_bp, r_bp)) = Self::infix_binding_power(kind) {
                if l_bp < min_bp {
                    break;
                }
                if !self.enter_level() {
                    break;
                }
                self.start_node_at(cp, SyntaxKind::BinaryExpr);
                self.bump(); // operator
                self.eat_whitespace();
                self.parse_expr_bp(r_bp);
                self.finish_node();
                continue;
            }

            // Not an operator we recognise — stop
            break;
        }
    }

    /// Parse a primary expression (atom).
    fn parse_primary_expr(&mut self) {
        match self.current() {
            // Literals
            SyntaxKind::IntLiteral
            | SyntaxKind::FloatLiteral
            | SyntaxKind::HexLiteral
            | SyntaxKind::OctLiteral
            | SyntaxKind::StringLiteral
            | SyntaxKind::DateLiteral => {
                self.start_node(SyntaxKind::LiteralExpr);
                self.bump();
                self.finish_node();
            }
            // Boolean / special values
            SyntaxKind::KwTrue
            | SyntaxKind::KwFalse
            | SyntaxKind::KwEmpty
            | SyntaxKind::KwNull
            | SyntaxKind::KwNothing => {
                self.start_node(SyntaxKind::LiteralExpr);
                self.bump();
                self.finish_node();
            }
            // Me
            SyntaxKind::KwMe => {
                self.start_node(SyntaxKind::IdentExpr);
                self.bump();
                self.finish_node();
            }
            // New expr
            SyntaxKind::KwNew => {
                self.start_node(SyntaxKind::NewExpr);
                self.bump(); // New
                self.eat_whitespace();
                // Type name (possibly qualified)
                if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
                    self.bump();
                    while self.at(SyntaxKind::Dot) {
                        self.bump();
                        if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
                            self.bump();
                        }
                    }
                }
                self.finish_node();
            }
            // TypeOf expr Is type-expr
            SyntaxKind::KwTypeOf => {
                self.start_node(SyntaxKind::BinaryExpr);
                self.bump(); // TypeOf
                self.eat_whitespace();
                self.parse_expr_bp(15);
                self.eat_whitespace();
                if self.at(SyntaxKind::KwIs) {
                    self.bump();
                    self.eat_whitespace();
                    self.parse_expr_bp(15);
                } else {
                    self.error("expected `Is` after `TypeOf` expression".into());
                }
                self.finish_node();
            }
            // AddressOf proc  (a procedure reference)
            SyntaxKind::KwAddressOf => {
                self.start_node(SyntaxKind::AddressOfExpr);
                self.bump(); // AddressOf
                self.eat_whitespace();
                // The operand is a procedure name (possibly `Module.Proc`); parse it
                // at a high binding power so no trailing operator is consumed.
                self.parse_expr_bp(15);
                self.finish_node();
            }
            // Identifier
            k if Self::is_expr_name_token(k) => {
                self.start_node(SyntaxKind::IdentExpr);
                self.bump();
                // Type suffix
                if self.at(SyntaxKind::TypeSuffix) {
                    self.bump();
                }
                self.finish_node();
            }
            // Dot-prefix (With-block member access: .Value, or the dictionary access !key)
            SyntaxKind::Dot | SyntaxKind::Bang => {
                self.start_node(SyntaxKind::MemberExpr);
                self.bump(); // . or !
                self.eat_whitespace();
                if self.at(SyntaxKind::Ident)
                    || self.at(SyntaxKind::BracketedIdent)
                    || self.current().is_keyword()
                {
                    self.bump();
                }
                if self.at(SyntaxKind::TypeSuffix) {
                    self.bump();
                }
                self.finish_node();
            }
            // Parenthesised expression
            SyntaxKind::LParen => {
                self.start_node(SyntaxKind::ParenExpr);
                self.bump();
                self.eat_whitespace();
                if !self.at(SyntaxKind::RParen) {
                    self.parse_expr_bp(0);
                }
                self.eat_whitespace();
                if self.at(SyntaxKind::RParen) {
                    self.bump();
                } else {
                    self.error("expected `)`".into());
                }
                self.finish_node();
            }
            // Hash (file number: #1)
            SyntaxKind::Hash => {
                self.start_node(SyntaxKind::LiteralExpr);
                self.bump(); // #
                if self.at(SyntaxKind::IntLiteral) {
                    self.bump();
                }
                self.finish_node();
            }
            _ => {
                // No valid primary — produce an error node
                self.start_node(SyntaxKind::ErrorNode);
                self.error("expected expression".into());
                self.finish_node();
            }
        }
    }

    /// Parse a parenthesised argument list: `(expr, expr, ...)`.
    fn parse_arg_list(&mut self) {
        let input_function = self.tokens[..self.pos]
            .iter()
            .rev()
            .find(|(kind, _)| !kind.is_trivia() && *kind != SyntaxKind::TypeSuffix)
            .is_some_and(|(_, text)| {
                text.eq_ignore_ascii_case("Input") || text.eq_ignore_ascii_case("InputB")
            });
        self.start_node(SyntaxKind::ArgList);
        if self.at(SyntaxKind::LParen) {
            self.bump();
        }

        self.eat_whitespace();
        if !self.at(SyntaxKind::RParen) && !self.at_eof() {
            // First argument
            if !self.at(SyntaxKind::Comma) {
                self.parse_function_arg(input_function, 0);
            }

            let mut argument = 0;
            while self.at(SyntaxKind::Comma) || {
                self.eat_whitespace();
                self.at(SyntaxKind::Comma)
            } {
                self.bump(); // ,
                argument += 1;
                self.eat_whitespace();
                // Support empty argument slots: f(a,,b)
                if self.at(SyntaxKind::RParen) {
                    self.error("expected argument after `,`".into());
                }
                if !self.at(SyntaxKind::Comma) && !self.at(SyntaxKind::RParen) && !self.at_eof() {
                    self.parse_function_arg(input_function, argument);
                }
                self.eat_whitespace();
            }
        }

        self.eat_whitespace();
        if self.at(SyntaxKind::RParen) {
            self.bump();
        } else {
            self.error("expected `)`".into());
        }

        self.finish_node(); // ArgList
    }

    /// Parse a bare argument list (no parens): `expr, expr, ...`
    /// Parse a bare (unparenthesised) argument list. `allow_semicolon` accepts
    /// `;` as an item separator in addition to `,` — VBA allows it only on the
    /// `Print`-family path (`Debug.Print a; b`), where `;` otherwise ended the
    /// list and silently dropped every following item.
    fn parse_bare_arg_list(&mut self, allow_semicolon: bool) {
        self.eat_whitespace();
        if Self::is_expr_stop(self.current()) && !self.at_named_arg() {
            return;
        }
        let is_separator =
            |p: &Self| p.at(SyntaxKind::Comma) || (allow_semicolon && p.at(SyntaxKind::Semicolon));

        self.start_node(SyntaxKind::ArgList);

        // Named arg: name:=expr — check for ColonEq. A LEADING omitted positional
        // (`Add , , 2` — the first one or two args omitted) starts the list with a
        // comma, so the first slot has no expression: only parse it when there is one,
        // mirroring the empty-slot guard in the loop below. (Without this, a leading
        // `,` fell into `parse_expr_bp` and raised "expected expression".)
        if !self.at(SyntaxKind::Comma) {
            self.parse_bare_arg();
        }

        loop {
            self.eat_whitespace();
            if !is_separator(self) {
                break;
            }
            self.bump(); // , or ;
            self.eat_whitespace();
            let named = self.at_named_arg();
            if !allow_semicolon && Self::is_expr_stop(self.current()) && !named {
                self.error("expected argument after `,`".into());
            }
            if (!Self::is_expr_stop(self.current()) || named) && !is_separator(self) {
                self.parse_bare_arg();
            }
        }

        self.finish_node(); // ArgList
    }

    /// Parse a single bare argument, handling name:=expr syntax.
    fn parse_bare_arg(&mut self) {
        self.parse_bare_arg_with_optional_to(false);
    }

    fn parse_bare_arg_with_optional_to(&mut self, allow_to: bool) {
        self.parse_argument(allow_to, false);
    }

    fn parse_function_arg(&mut self, input_function: bool, position: usize) {
        let named =
            (self.at(SyntaxKind::Ident) || self.current().is_keyword()) && self.peek_is_colon_eq();
        let file_number = input_function
            && if named {
                self.tokens[self.pos].1.eq_ignore_ascii_case("FileNumber")
            } else {
                position == 1
            };
        self.parse_argument(false, file_number);
    }

    fn parse_argument(&mut self, allow_to: bool, file_number: bool) {
        // Check for named argument: Ident := expr
        if (self.at(SyntaxKind::Ident) || self.current().is_keyword()) && self.peek_is_colon_eq() {
            self.bump(); // name
            self.eat_whitespace();
            self.bump(); // :=
            self.eat_whitespace();
        }
        // Call-site passing-mode override: `ByVal expr` / `ByRef expr` (the
        // CopyMemory/API idiom forcing a value or reference at the call). The
        // keyword is kept as a leading token of the argument segment; the
        // binder honoring it is tracked separately.
        if self.at(SyntaxKind::KwByVal) || self.at(SyntaxKind::KwByRef) {
            self.bump();
            self.eat_whitespace();
        }
        if file_number && self.at(SyntaxKind::Hash) {
            self.bump();
            self.eat_whitespace();
        }
        self.parse_expr_bp(0);
        self.eat_whitespace();
        if allow_to && self.at(SyntaxKind::KwTo) {
            self.bump(); // To
            self.eat_whitespace();
            if !Self::is_expr_stop(self.current()) && !self.at(SyntaxKind::Comma) {
                self.parse_expr_bp(0);
            }
        }
    }

    /// A named argument `Name:=` whose name is a keyword such as `To` or `Step`
    /// (`PrintOut From:=1, To:=2`) is an argument, not the end of the list.
    fn at_named_arg(&self) -> bool {
        (self.at(SyntaxKind::Ident) || self.current().is_keyword()) && self.peek_is_colon_eq()
    }

    /// Check if the next non-trivia token after current is ColonEq.
    fn peek_is_colon_eq(&self) -> bool {
        let mut j = self.pos + 1;
        while j < self.tokens.len() && self.tokens[j].0.is_trivia() {
            j += 1;
        }
        j < self.tokens.len() && self.tokens[j].0 == SyntaxKind::ColonEq
    }

    /// `name:` is a label only at the start of a line; after a `:` separator
    /// (`Case 21: Randomize: v = 1`) it is a statement, as in VBA.
    fn at_label_position(&self) -> bool {
        let mut i = self.pos;
        while i > 0 && self.tokens[i - 1].0 == SyntaxKind::Whitespace {
            i -= 1;
        }
        i == 0 || self.tokens[i - 1].0 == SyntaxKind::Newline
    }

    fn peek_is_label_colon(&self) -> bool {
        let mut j = self.pos + 1;
        while j < self.tokens.len() && self.tokens[j].0 == SyntaxKind::Whitespace {
            j += 1;
        }
        j < self.tokens.len() && self.tokens[j].0 == SyntaxKind::Colon
    }

    // ── Top-level parsing ───────────────────────────────────

    fn parse_source_file(&mut self) {
        self.start_node(SyntaxKind::SourceFile);

        // Consume leading trivia
        self.eat_trivia();

        while !self.at_eof() {
            let before = self.pos;
            self.parse_module_level_item();
            // Safety: if we didn't advance, consume one token to avoid infinite loop
            if self.pos == before {
                self.error_recover("unexpected token");
                if self.at(SyntaxKind::Newline) {
                    self.bump();
                }
            }
        }

        // Consume EOF token
        if self.at(SyntaxKind::Eof) {
            self.bump();
        }

        self.finish_node();
    }

    fn parse_module_level_item(&mut self) {
        self.eat_trivia();
        // `:` separates declarations on one line (`Public A As String: Public B As String`),
        // as it separates statements in a procedure body.
        while self.at(SyntaxKind::Colon) {
            self.bump();
            self.eat_trivia();
        }
        if self.at_eof() {
            return;
        }

        // Check for access modifiers
        let kind = self.current_non_trivia();

        match kind {
            SyntaxKind::KwOption => self.parse_option_stmt(),
            SyntaxKind::KwAttribute => self.parse_attribute_stmt(),
            SyntaxKind::KwImplements => self.parse_implements_stmt(),
            SyntaxKind::KwPublic | SyntaxKind::KwPrivate | SyntaxKind::KwFriend => {
                // Peek past the modifier to see what follows
                self.parse_modified_declaration()
            }
            SyntaxKind::Ident if self.at_global_modifier() => self.parse_modified_declaration(),
            SyntaxKind::KwStatic => self.parse_modified_declaration(),
            SyntaxKind::KwSub => self.parse_sub_decl(),
            SyntaxKind::KwFunction => self.parse_function_decl(),
            SyntaxKind::KwProperty => self.parse_property_decl(),
            SyntaxKind::KwDeclare => self.parse_declare_stmt(),
            SyntaxKind::KwDim => self.parse_dim_stmt(),
            SyntaxKind::KwConst => self.parse_const_stmt(),
            SyntaxKind::KwType => self.parse_type_block(),
            SyntaxKind::KwEnum => self.parse_enum_block(),
            SyntaxKind::KwEvent => self.parse_event_decl(),
            _ => self.parse_statement(),
        }
    }

    /// Whether the module-level item here starts with `Global` (it lexes as an identifier), the
    /// public modifier of a standard module's variables and constants ([MS-VBAL] 5.2.3.1
    /// global-variable-declaration, 5.2.3.2 public-const-declaration): `Global` then a name or
    /// `Const`. It may also lead a `Type`, `Enum`, `Sub`, `Function`, `Property` or `Declare`
    /// ([MS-VBAL] 5.2.3.3, 5.2.3.4, 5.3.1): Excel's VBE compiles those and drops the `Global`
    /// as the line is entered (dc-64fro), so they are the bare declarations.
    fn at_global_modifier(&self) -> bool {
        let mut j = self.pos;
        while j < self.tokens.len() && self.tokens[j].0.is_trivia() {
            j += 1;
        }
        if !self
            .tokens
            .get(j)
            .is_some_and(|(k, t)| *k == SyntaxKind::Ident && t.eq_ignore_ascii_case("global"))
        {
            return false;
        }
        j += 1;
        if self.tokens.get(j).map(|t| t.0) != Some(SyntaxKind::Whitespace) {
            return false;
        }
        while j < self.tokens.len()
            && matches!(
                self.tokens[j].0,
                SyntaxKind::Whitespace | SyntaxKind::LineContinuation
            )
        {
            j += 1;
        }
        self.tokens.get(j).is_some_and(|(k, _)| {
            matches!(
                k,
                SyntaxKind::Ident
                    | SyntaxKind::BracketedIdent
                    | SyntaxKind::KwConst
                    | SyntaxKind::KwType
                    | SyntaxKind::KwEnum
                    | SyntaxKind::KwSub
                    | SyntaxKind::KwFunction
                    | SyntaxKind::KwProperty
                    | SyntaxKind::KwDeclare
            ) || k.is_contextual_name_keyword()
        })
    }

    /// Take a leading `Global` modifier (see [`Self::at_global_modifier`]).
    fn eat_global_modifier(&mut self) {
        if self.at_global_modifier() {
            self.eat_trivia();
            self.bump_as(SyntaxKind::KwGlobal);
            self.eat_whitespace();
        }
    }

    /// Parse a declaration preceded by an access modifier (Public/Private/Friend/Static/Global).
    fn parse_modified_declaration(&mut self) {
        // We don't know yet what follows the modifier, so peek ahead
        let mut j = self.pos;
        // Skip trivia
        while j < self.tokens.len() && self.tokens[j].0.is_trivia() {
            j += 1;
        }
        // Skip the modifier keyword
        if j < self.tokens.len() {
            j += 1;
        }
        // Skip trivia after modifier
        while j < self.tokens.len() && self.tokens[j].0.is_trivia() {
            j += 1;
        }

        let after_modifier = if j < self.tokens.len() {
            self.tokens[j].0
        } else {
            SyntaxKind::Eof
        };

        match after_modifier {
            SyntaxKind::KwSub => self.parse_sub_decl(),
            SyntaxKind::KwFunction => self.parse_function_decl(),
            SyntaxKind::KwProperty => self.parse_property_decl(),
            SyntaxKind::KwDeclare => self.parse_declare_stmt(),
            SyntaxKind::KwConst => self.parse_const_stmt(),
            SyntaxKind::KwType => self.parse_type_block(),
            SyntaxKind::KwEnum => self.parse_enum_block(),
            SyntaxKind::KwEvent => self.parse_event_decl(),
            SyntaxKind::KwStatic => {
                // Public Static Sub ... — skip modifier then recurse
                self.parse_sub_or_function_after_modifier()
            }
            _ => self.parse_dim_stmt(), // Public x As Long
        }
    }

    fn parse_sub_or_function_after_modifier(&mut self) {
        // Already looking at some modifier. We'll wrap it all in the appropriate decl.
        // Peek far enough to find Sub/Function
        let mut j = self.pos;
        let mut found = SyntaxKind::Eof;
        while j < self.tokens.len() {
            let k = self.tokens[j].0;
            if k == SyntaxKind::KwSub {
                found = k;
                break;
            }
            if k == SyntaxKind::KwFunction {
                found = k;
                break;
            }
            if k == SyntaxKind::KwProperty {
                found = k;
                break;
            }
            if k == SyntaxKind::Newline || k == SyntaxKind::Eof {
                break;
            }
            j += 1;
        }
        match found {
            SyntaxKind::KwSub => self.parse_sub_decl(),
            SyntaxKind::KwFunction => self.parse_function_decl(),
            SyntaxKind::KwProperty => self.parse_property_decl(),
            _ => self.parse_dim_stmt(),
        }
    }

    // ── Option statement ────────────────────────────────────

    fn parse_option_stmt(&mut self) {
        self.start_node(SyntaxKind::OptionStmt);
        self.eat_trivia();
        self.bump(); // Option
        self.eat_whitespace();
        let kind = match self.current() {
            SyntaxKind::KwExplicit => Some(1),
            SyntaxKind::KwBase => Some(2),
            SyntaxKind::KwCompare => Some(4),
            SyntaxKind::KwPrivate => Some(8),
            _ => None,
        };
        if let Some(bit) = kind {
            if self.options_seen & bit != 0 {
                self.error_own("Duplicate Option statement");
            }
            self.options_seen |= bit;
        }
        if self.at(SyntaxKind::KwExplicit) {
            self.bump();
        } else if self.at(SyntaxKind::KwBase) {
            self.bump();
            self.eat_whitespace();
            if self.at(SyntaxKind::IntLiteral) {
                // `0`/`1`, with an integer type character allowed (`Option Base 1&`).
                let text = self.tokens[self.pos].1;
                if !matches!(text.trim_end_matches(['%', '&', '^']), "0" | "1") {
                    self.error_own("Expected: 0 or 1");
                }
                self.bump();
            } else {
                self.error_own("Expected: 0 or 1");
            }
        } else if self.at(SyntaxKind::KwCompare) {
            self.bump();
            self.eat_whitespace();
            // Binary (keyword) | Text (lexes as Ident) | Database (Ident)
            let text = self.tokens[self.pos].1;
            let known = self.at(SyntaxKind::KwBinary)
                || (self.at(SyntaxKind::Ident)
                    && (text.eq_ignore_ascii_case("text")
                        || text.eq_ignore_ascii_case("database")));
            if !known {
                self.error_own("Expected: Text or Binary");
            }
            if self.at(SyntaxKind::KwBinary) || self.at(SyntaxKind::Ident) {
                self.bump();
            }
        } else if self.at(SyntaxKind::KwPrivate) {
            self.bump(); // Option Private Module
            self.eat_whitespace();
            if self.at(SyntaxKind::Ident) {
                self.bump();
            }
        }
        self.finish_node();
    }

    // ── Attribute statement (exported module metadata) ──────

    fn parse_attribute_stmt(&mut self) {
        self.start_node(SyntaxKind::AttributeStmt);
        self.eat_trivia();
        self.bump(); // Attribute
        self.eat_whitespace();
        self.parse_name_path(); // VB_Name | Foo.VB_VarUserMemId
        self.eat_whitespace();
        if self.at(SyntaxKind::Eq) {
            self.bump(); // =
            self.eat_whitespace();
            self.parse_required_expr("expected attribute value");
            loop {
                self.eat_whitespace();
                if !self.eat(SyntaxKind::Comma) {
                    break;
                }
                self.eat_whitespace();
                self.parse_expr_bp(0);
            }
        }
        self.finish_node();
    }

    // ── Implements statement ────────────────────────────────

    fn parse_implements_stmt(&mut self) {
        self.start_node(SyntaxKind::ImplementsStmt);
        self.eat_trivia();
        self.bump(); // Implements
        self.eat_whitespace();
        self.parse_type_ref();
        self.finish_node();
    }

    // ── Sub declaration ─────────────────────────────────────

    fn parse_sub_decl(&mut self) {
        self.start_node(SyntaxKind::SubDecl);
        self.eat_trivia();
        let declaration_start = self.offset;
        self.eat_global_modifier();

        // Consume modifiers: Public/Private/Friend/Static
        while self.at_any(&[
            SyntaxKind::KwPublic,
            SyntaxKind::KwPrivate,
            SyntaxKind::KwFriend,
            SyntaxKind::KwStatic,
        ]) {
            self.bump();
            self.eat_whitespace();
        }

        self.expect(SyntaxKind::KwSub);
        self.eat_whitespace();

        // Name
        if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
            self.bump();
            if self.at(SyntaxKind::TypeSuffix) {
                self.bump();
            }
        }
        let declaration_name_end = self.offset;
        self.eat_whitespace();

        // Parameter list
        if self.at(SyntaxKind::LParen) {
            self.parse_param_list();
        }

        // Header → body (inline `: … : End Sub`, or the rest of the line)
        self.enter_proc_body();

        // Body
        let body_pos = self.pos;
        let mut body_start = self.offset;
        self.parse_block(&[SyntaxKind::KwEnd]);

        // End Sub
        self.eat_trivia();
        if self.at_eof() || self.at_procedure_header() {
            let first = self.tokens[body_pos..self.pos].iter().find(|(kind, text)| {
                if kind.is_trivia() || *kind == SyntaxKind::Colon {
                    body_start += text.len() as u32;
                    false
                } else {
                    true
                }
            });
            let (start, end) = first
                .map_or((declaration_start, declaration_name_end), |(_, text)| {
                    (body_start, body_start + text.len() as u32)
                });
            self.error_span("Expected End Sub", start, end);
            self.finish_node();
            return;
        }
        self.expect(SyntaxKind::KwEnd);
        self.eat_whitespace();
        self.expect(SyntaxKind::KwSub);
        self.eat_to_eol();

        self.finish_node();
    }

    // ── Function declaration ────────────────────────────────

    fn parse_function_decl(&mut self) {
        self.start_node(SyntaxKind::FunctionDecl);
        self.eat_trivia();
        self.eat_global_modifier();

        // Modifiers
        while self.at_any(&[
            SyntaxKind::KwPublic,
            SyntaxKind::KwPrivate,
            SyntaxKind::KwFriend,
            SyntaxKind::KwStatic,
        ]) {
            self.bump();
            self.eat_whitespace();
        }

        self.expect(SyntaxKind::KwFunction);
        self.eat_whitespace();

        // Name
        let mut has_name_type_suffix = false;
        if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
            self.bump();
            if self.at(SyntaxKind::TypeSuffix) {
                has_name_type_suffix = true;
                self.bump();
            }
        }
        self.eat_whitespace();

        // Parameter list
        if self.at(SyntaxKind::LParen) {
            self.parse_param_list();
        }
        self.eat_whitespace();

        // Return type: As Type, optionally an array return (`As Byte()`).
        if self.at(SyntaxKind::KwAs) {
            if has_name_type_suffix {
                self.error("expected end of statement".into());
            }
            self.bump();
            self.eat_whitespace();
            self.parse_type_ref();
            self.eat_whitespace();
            if self.at(SyntaxKind::LParen) {
                self.parse_array_bounds();
            }
        }

        // Header → body (inline `: … : End Function`, or the rest of the line)
        self.enter_proc_body();

        // Body
        self.parse_block(&[SyntaxKind::KwEnd]);

        // End Function
        self.eat_trivia();
        self.expect(SyntaxKind::KwEnd);
        self.eat_whitespace();
        self.expect(SyntaxKind::KwFunction);
        self.eat_to_eol();

        self.finish_node();
    }

    // ── Property declaration ────────────────────────────────

    fn parse_property_decl(&mut self) {
        self.start_node(SyntaxKind::PropertyDecl);
        self.eat_trivia();
        self.eat_global_modifier();

        // Modifiers
        while self.at_any(&[
            SyntaxKind::KwPublic,
            SyntaxKind::KwPrivate,
            SyntaxKind::KwFriend,
            SyntaxKind::KwStatic,
        ]) {
            self.bump();
            self.eat_whitespace();
        }

        self.expect(SyntaxKind::KwProperty);
        self.eat_whitespace();

        // Get/Let/Set
        if self.at_any(&[SyntaxKind::KwGet, SyntaxKind::KwLet, SyntaxKind::KwSet]) {
            self.bump();
        }
        self.eat_whitespace();

        // Name
        if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
            self.bump();
        }
        self.eat_whitespace();

        // Parameter list
        if self.at(SyntaxKind::LParen) {
            self.parse_param_list();
        }
        self.eat_whitespace();

        // Return type
        if self.at(SyntaxKind::KwAs) {
            self.bump();
            self.eat_whitespace();
            self.parse_type_ref();
        }

        // Header → body (inline `: … : End Property`, or the rest of the line)
        self.enter_proc_body();

        // Body
        self.parse_block(&[SyntaxKind::KwEnd]);

        // End Property
        self.eat_trivia();
        self.expect(SyntaxKind::KwEnd);
        self.eat_whitespace();
        self.expect(SyntaxKind::KwProperty);
        self.eat_to_eol();

        self.finish_node();
    }

    // ── Declare statement (external function) ───────────────

    fn parse_declare_stmt(&mut self) {
        self.start_node(SyntaxKind::DeclareStmt);
        self.eat_trivia();
        self.eat_global_modifier();

        // Modifiers
        while self.at_any(&[SyntaxKind::KwPublic, SyntaxKind::KwPrivate]) {
            self.bump();
            self.eat_whitespace();
        }

        self.expect(SyntaxKind::KwDeclare);
        self.eat_whitespace();
        // Optional `PtrSafe` (lexes as an identifier; the only ident here).
        if self.at(SyntaxKind::Ident) {
            self.bump();
            self.eat_whitespace();
        }
        // Sub | Function
        if self.at_any(&[SyntaxKind::KwSub, SyntaxKind::KwFunction]) {
            self.bump();
            self.eat_whitespace();
        }
        // Name
        if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
            self.bump();
            if self.at(SyntaxKind::TypeSuffix) {
                self.bump();
            }
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::KwLib) {
            self.parse_lib_clause();
            self.eat_whitespace();
        }
        if self.at(SyntaxKind::KwAlias) {
            self.parse_alias_clause();
            self.eat_whitespace();
        }
        if self.at(SyntaxKind::LParen) {
            self.parse_param_list();
            self.eat_whitespace();
        }
        if self.at(SyntaxKind::KwAs) {
            self.bump();
            self.eat_whitespace();
            self.parse_type_ref();
            self.eat_whitespace();
            // A library function that returns a SAFEARRAY: `As Byte()`.
            if self.at(SyntaxKind::LParen) {
                self.parse_array_bounds();
            }
        }
        self.finish_node();
    }

    fn parse_lib_clause(&mut self) {
        self.start_node(SyntaxKind::LibClause);
        self.bump(); // Lib
        self.eat_whitespace();
        if self.at(SyntaxKind::StringLiteral) {
            self.bump();
        }
        self.finish_node();
    }

    fn parse_alias_clause(&mut self) {
        self.start_node(SyntaxKind::AliasClause);
        self.bump(); // Alias
        self.eat_whitespace();
        if self.at(SyntaxKind::StringLiteral) {
            self.bump();
        }
        self.finish_node();
    }

    // ── Dim statement ───────────────────────────────────────

    fn parse_dim_stmt(&mut self) {
        self.start_node(SyntaxKind::DimStmt);
        self.eat_trivia();
        self.eat_global_modifier();
        while self.at_any(&[
            SyntaxKind::KwPublic,
            SyntaxKind::KwPrivate,
            SyntaxKind::KwStatic,
            SyntaxKind::KwDim,
        ]) {
            self.bump();
            self.eat_whitespace();
        }
        self.parse_declarator_list();
        self.finish_node();
    }

    // ── Const statement ─────────────────────────────────────

    fn parse_const_stmt(&mut self) {
        self.start_node(SyntaxKind::ConstStmt);
        self.eat_trivia();
        self.eat_global_modifier();
        while self.at_any(&[
            SyntaxKind::KwPublic,
            SyntaxKind::KwPrivate,
            SyntaxKind::KwConst,
        ]) {
            self.bump();
            self.eat_whitespace();
        }
        self.parse_declarator_list();
        self.finish_node();
    }

    /// Comma-separated `VarDeclarator`s for Dim/Const.
    fn parse_declarator_list(&mut self) {
        loop {
            let before = self.pos;
            self.parse_var_declarator();
            self.eat_trivia();
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            self.eat_whitespace();
            if self.pos == before {
                break; // safety
            }
        }
    }

    /// One declarator: `[WithEvents] name [(bounds)] [As [New] Type [* N]] [= expr]`.
    fn parse_var_declarator(&mut self) {
        self.start_node(SyntaxKind::VarDeclarator);
        self.eat_whitespace();
        if self.at(SyntaxKind::KwWithEvents) {
            self.bump();
            self.eat_whitespace();
        }
        if self.at(SyntaxKind::Ident)
            || self.at(SyntaxKind::BracketedIdent)
            || self.current().is_keyword()
        {
            self.bump(); // name
            if self.at(SyntaxKind::TypeSuffix) {
                self.bump();
            }
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::LParen) {
            self.parse_array_bounds();
            self.eat_whitespace();
        }
        if self.at(SyntaxKind::KwAs) {
            self.bump();
            self.eat_whitespace();
            self.parse_type_ref(); // handles `New` + qualified name
            self.eat_whitespace();
            if self.at(SyntaxKind::Star) {
                self.bump(); // fixed-length string: As String * N
                self.eat_whitespace();
                self.parse_expr_bp(0);
            }
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::Eq) {
            self.bump(); // Const initializer
            self.eat_whitespace();
            self.parse_required_expr("expected constant value");
        }
        self.finish_node();
    }

    // ── Type block ──────────────────────────────────────────

    fn parse_type_block(&mut self) {
        self.start_node(SyntaxKind::TypeBlock);
        self.eat_trivia();
        self.eat_global_modifier();

        // Modifiers
        while self.at_any(&[SyntaxKind::KwPublic, SyntaxKind::KwPrivate]) {
            self.bump();
            self.eat_whitespace();
        }

        self.expect(SyntaxKind::KwType);
        self.eat_whitespace();
        if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
            self.bump(); // type name
        }

        // UDT fields until `End Type`.
        loop {
            self.eat_trivia();
            if self.at_eof() || self.current_non_trivia() == SyntaxKind::KwEnd {
                break;
            }
            let before = self.pos;
            self.parse_type_field();
            if self.pos == before {
                self.bump(); // safety
            }
        }

        self.eat_trivia();
        if self.at(SyntaxKind::KwEnd) {
            self.bump();
            self.eat_whitespace();
            if self.at(SyntaxKind::KwType) {
                self.bump();
            }
        }

        self.finish_node();
    }

    /// One UDT field: `Name [(bounds)] As Type [* N]`.
    fn parse_type_field(&mut self) {
        self.start_node(SyntaxKind::TypeField);
        self.eat_trivia();
        if self.at(SyntaxKind::Ident)
            || self.at(SyntaxKind::BracketedIdent)
            || self.current().is_keyword()
        {
            self.bump();
            if self.at(SyntaxKind::TypeSuffix) {
                self.bump();
            }
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::LParen) {
            self.parse_array_bounds();
            self.eat_whitespace();
        }
        if self.at(SyntaxKind::KwAs) {
            self.bump();
            self.eat_whitespace();
            self.parse_type_ref();
            self.eat_whitespace();
            if self.at(SyntaxKind::Star) {
                self.bump(); // fixed-length string
                self.eat_whitespace();
                self.parse_expr_bp(0);
            }
        }
        self.finish_node();
    }

    // ── Enum block ──────────────────────────────────────────

    fn parse_enum_block(&mut self) {
        self.start_node(SyntaxKind::EnumBlock);
        self.eat_trivia();
        self.eat_global_modifier();

        // Modifiers
        while self.at_any(&[SyntaxKind::KwPublic, SyntaxKind::KwPrivate]) {
            self.bump();
            self.eat_whitespace();
        }

        self.expect(SyntaxKind::KwEnum);
        self.eat_whitespace();
        if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
            self.bump(); // enum name
        }

        // Members until `End Enum`.
        loop {
            self.eat_trivia();
            if self.at_eof() || self.current_non_trivia() == SyntaxKind::KwEnd {
                break;
            }
            let before = self.pos;
            self.parse_enum_member();
            if self.pos == before {
                self.bump(); // safety
            }
        }

        self.eat_trivia();
        if self.at(SyntaxKind::KwEnd) {
            self.bump();
            self.eat_whitespace();
            if self.at(SyntaxKind::KwEnum) {
                self.bump();
            }
        }

        self.finish_node();
    }

    /// One enum member: `Name [= expr]`.
    fn parse_enum_member(&mut self) {
        self.start_node(SyntaxKind::EnumMember);
        self.eat_trivia();
        if self.at(SyntaxKind::Ident)
            || self.at(SyntaxKind::BracketedIdent)
            || self.current().is_keyword()
        {
            self.bump();
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::Eq) {
            self.bump();
            self.eat_whitespace();
            self.parse_expr_bp(0);
        }
        self.finish_node();
    }

    // ── Event declaration ───────────────────────────────────

    fn parse_event_decl(&mut self) {
        self.start_node(SyntaxKind::EventDecl);
        self.eat_trivia();

        // Modifiers
        while self.at_any(&[SyntaxKind::KwPublic, SyntaxKind::KwPrivate]) {
            self.bump();
            self.eat_whitespace();
        }

        self.expect(SyntaxKind::KwEvent);
        self.eat_whitespace();
        if self.at(SyntaxKind::Ident)
            || self.at(SyntaxKind::BracketedIdent)
            || self.current().is_keyword()
        {
            self.bump(); // event name
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::LParen) {
            self.parse_param_list();
        }
        self.finish_node();
    }

    // ── Parameter list ──────────────────────────────────────

    fn parse_param_list(&mut self) {
        self.start_node(SyntaxKind::ParamList);
        self.expect(SyntaxKind::LParen);

        loop {
            self.eat_trivia();
            if self.at(SyntaxKind::RParen) || self.at_eof() {
                break;
            }

            self.start_node(SyntaxKind::Param);
            // Optional/ByRef/ByVal/ParamArray
            while self.at_any(&[
                SyntaxKind::KwOptional,
                SyntaxKind::KwByRef,
                SyntaxKind::KwByVal,
                SyntaxKind::KwParamArray,
            ]) {
                self.bump();
                self.eat_whitespace();
            }

            // Parameter name
            if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
                self.bump();
            }

            // Type suffix
            self.eat_whitespace();
            if self.at(SyntaxKind::TypeSuffix) {
                self.bump();
            }

            self.eat_whitespace();
            if self.at(SyntaxKind::LParen) {
                self.parse_array_bounds();
                self.eat_whitespace();
            }

            // As Type
            self.eat_whitespace();
            if self.at(SyntaxKind::KwAs) {
                self.bump();
                self.eat_whitespace();
                self.parse_type_ref();
            }

            // Default value: = expr
            self.eat_whitespace();
            if self.at(SyntaxKind::Eq) {
                self.start_node(SyntaxKind::ParamDefault);
                self.bump(); // =
                self.eat_whitespace();
                self.parse_expr_bp(0);
                self.finish_node();
            }

            self.finish_node(); // Param

            self.eat_whitespace();
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
        }

        self.eat_trivia();
        if self.at_eof() {
            self.expect(SyntaxKind::RParen);
        } else if !self.eat(SyntaxKind::RParen) {
            self.error_own("Expected: list separator or )");
        }
        self.finish_node(); // ParamList
    }

    // ── Type reference ──────────────────────────────────────

    fn parse_type_ref(&mut self) {
        self.start_node(SyntaxKind::TypeRef);
        // KwNew before type name
        if self.at(SyntaxKind::KwNew) {
            self.bump();
            self.eat_whitespace();
        }
        // Type name (possibly qualified: Module.Type)
        if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
            self.bump();
            while self.at(SyntaxKind::Dot) {
                self.bump();
                if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
                    self.bump();
                }
            }
        }
        self.finish_node();
    }

    // ── Shared structured sub-nodes ─────────────────────────

    /// A label *reference* (`GoTo X` / `On Error GoTo 0` / `On Error GoTo -1` /
    /// `Resume Label`). `-1` is the sole valid negative target (it clears the active
    /// error for `On Error GoTo -1`); it lexes as a `Minus` followed by an `IntLiteral`.
    fn parse_label_ref(&mut self) {
        self.eat_whitespace();
        if self.at(SyntaxKind::Minus) {
            self.start_node(SyntaxKind::LabelRef);
            self.bump(); // -
            self.eat_whitespace();
            self.eat(SyntaxKind::IntLiteral);
            self.finish_node();
        } else if self.at(SyntaxKind::Ident)
            || self.at(SyntaxKind::BracketedIdent)
            || self.at(SyntaxKind::IntLiteral)
            // `On Error GoTo Error`: a word that is no reserved name can be a label.
            || self.current().is_contextual_name_keyword()
        {
            self.start_node(SyntaxKind::LabelRef);
            self.bump();
            self.finish_node();
        }
    }

    /// `( bound, bound, … )` — array dimensions for Dim/Const/Type/ReDim.
    fn parse_array_bounds(&mut self) {
        self.start_node(SyntaxKind::ArrayBounds);
        if self.at(SyntaxKind::LParen) {
            self.bump();
        }
        self.eat_whitespace();
        if !self.at(SyntaxKind::RParen) && !self.at_eof() {
            if !self.at(SyntaxKind::Comma) {
                self.parse_bound();
            }
            loop {
                self.eat_whitespace();
                if !self.at(SyntaxKind::Comma) {
                    break;
                }
                self.bump(); // ,
                self.eat_whitespace();
                if !self.at(SyntaxKind::Comma) && !self.at(SyntaxKind::RParen) && !self.at_eof() {
                    self.parse_bound();
                }
            }
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::RParen) {
            self.bump();
        } else {
            self.error("expected `)`".into());
        }
        self.finish_node();
    }

    /// One dimension: `[lower To] upper`.
    fn parse_bound(&mut self) {
        self.start_node(SyntaxKind::Bound);
        self.eat_whitespace();
        self.parse_expr_bp(0);
        self.eat_whitespace();
        if self.at(SyntaxKind::KwTo) {
            self.bump(); // To
            self.eat_whitespace();
            self.parse_expr_bp(0);
        }
        self.finish_node();
    }

    // ── Block (procedure body or struct members) ────────────

    fn parse_block(&mut self, terminators: &[SyntaxKind]) {
        self.start_node(SyntaxKind::Block);

        loop {
            self.eat_trivia();
            while self.at(SyntaxKind::Colon) {
                self.bump();
                self.eat_whitespace();
            }
            if self.at_eof() {
                break;
            }

            // Check for terminators
            let kind = self.current_non_trivia();
            if self.pending_multinext_closures > 0 && terminators.contains(&SyntaxKind::KwNext) {
                break;
            }
            if self.is_block_terminator(kind, terminators) || self.at_procedure_header() {
                break;
            }

            let before = self.pos;
            self.parse_statement();

            if self.pos == before {
                // No progress — consume one token to avoid infinite loop
                self.bump();
            }
            self.eat_whitespace();
            if self.at(SyntaxKind::Colon) {
                self.bump();
            }
        }

        self.finish_node();
    }

    fn at_procedure_header(&self) -> bool {
        let mut tokens = self.tokens[self.pos..]
            .iter()
            .map(|(kind, _)| *kind)
            .filter(|kind| !matches!(kind, SyntaxKind::Whitespace | SyntaxKind::LineContinuation))
            .skip_while(|kind| {
                matches!(
                    kind,
                    SyntaxKind::KwPublic
                        | SyntaxKind::KwPrivate
                        | SyntaxKind::KwFriend
                        | SyntaxKind::KwStatic
                )
            });
        match tokens.next() {
            Some(SyntaxKind::KwSub | SyntaxKind::KwFunction) => tokens
                .next()
                .is_some_and(|kind| kind == SyntaxKind::Ident || kind.is_keyword()),
            Some(SyntaxKind::KwProperty) => matches!(
                tokens.next(),
                Some(SyntaxKind::KwGet | SyntaxKind::KwLet | SyntaxKind::KwSet)
            ),
            _ => false,
        }
    }

    fn is_block_terminator(&self, kind: SyntaxKind, terminators: &[SyntaxKind]) -> bool {
        if !terminators.contains(&kind) {
            return false;
        }
        if kind != SyntaxKind::KwEnd {
            return true;
        }
        matches!(
            self.peek_next_non_trivia_before_statement_end(),
            SyntaxKind::KwSub
                | SyntaxKind::KwFunction
                | SyntaxKind::KwProperty
                | SyntaxKind::KwIf
                | SyntaxKind::KwSelect
                | SyntaxKind::KwWith
                | SyntaxKind::KwType
                | SyntaxKind::KwEnum
        )
    }

    fn peek_next_non_trivia_before_statement_end(&self) -> SyntaxKind {
        let mut j = self.pos + 1;
        while j < self.tokens.len() {
            match self.tokens[j].0 {
                SyntaxKind::Whitespace | SyntaxKind::LineContinuation => j += 1,
                SyntaxKind::Newline | SyntaxKind::Comment | SyntaxKind::Colon => {
                    return SyntaxKind::Eof;
                }
                kind => return kind,
            }
        }
        SyntaxKind::Eof
    }

    // ── Statement parsing ───────────────────────────────────

    fn parse_statement(&mut self) {
        let depth = self.depth;
        if self.enter_level() {
            self.parse_statement_level();
        }
        self.depth = depth;
    }

    fn parse_statement_level(&mut self) {
        self.eat_trivia();
        if self.at_eof() {
            return;
        }

        // File-I/O statements whose leading word lexes as an identifier
        // (Put/Seek/Width/Unlock/Reset), routed by statement-position + shape.
        if self.current() == SyntaxKind::Ident
            && let Some(which) = self.ident_file_stmt_kind()
        {
            self.parse_ident_file_stmt(which);
            return;
        }

        let kind = self.current();
        match kind {
            // A VBE export keeps a member's metadata as a statement at the top of its body
            // (`Attribute Item.VB_UserMemId = 0`); it is not executable.
            SyntaxKind::KwAttribute => self.parse_attribute_stmt(),
            SyntaxKind::KwIf => self.parse_if_stmt(),
            SyntaxKind::KwFor => self.parse_for_stmt(),
            SyntaxKind::KwDo => self.parse_do_stmt(),
            SyntaxKind::KwWhile => self.parse_while_stmt(),
            SyntaxKind::KwSelect => self.parse_select_stmt(),
            SyntaxKind::KwWith => self.parse_with_stmt(),
            SyntaxKind::KwDim | SyntaxKind::KwStatic => self.parse_dim_stmt(),
            SyntaxKind::KwConst => self.parse_const_stmt(),
            SyntaxKind::KwReDim => self.parse_redim_stmt(),
            SyntaxKind::KwSet => self.parse_set_stmt(),
            SyntaxKind::KwLet => self.parse_let_stmt(),
            SyntaxKind::KwLSet => self.parse_lset_rset_stmt(SyntaxKind::LSetStmt),
            SyntaxKind::KwRSet => self.parse_lset_rset_stmt(SyntaxKind::RSetStmt),
            SyntaxKind::KwCall => self.parse_call_stmt(),
            SyntaxKind::KwOn if self.peek_next_non_trivia_is(SyntaxKind::KwError) => {
                self.parse_on_error_stmt()
            }
            SyntaxKind::KwOn if self.at_on_local_error() => self.parse_on_error_stmt(),
            SyntaxKind::KwOn => self.parse_on_computed_stmt(),
            SyntaxKind::KwError
                if !self.peek_next_non_trivia_is(SyntaxKind::Eq)
                    && !(self.peek_is_label_colon() && self.at_label_position()) =>
            {
                self.parse_error_stmt()
            }
            SyntaxKind::KwResume => self.parse_resume_stmt(),
            SyntaxKind::KwErase => self.parse_erase_stmt(),
            SyntaxKind::KwEnd => self.parse_end_stmt(),
            SyntaxKind::KwExit => self.parse_exit_stmt(),
            SyntaxKind::KwGoTo => self.parse_goto_stmt(),
            SyntaxKind::KwGoSub => self.parse_gosub_stmt(),
            SyntaxKind::KwReturn => self.parse_return_stmt(),
            SyntaxKind::KwRaiseEvent => self.parse_raise_event_stmt(),
            SyntaxKind::KwDebug => self.parse_call_stmt_generic(),
            SyntaxKind::KwStop => self.parse_call_stmt_generic(),
            // ── File-I/O statements led by a keyword ──
            // `Open (folder & name) For Output As f`: the path may begin with a parenthesis.
            SyntaxKind::KwOpen
                if !self.peek_keyword_used_as_name()
                    || self.peek_next_non_trivia_is(SyntaxKind::LParen)
                        && self.peek_top_level_before_stmt_end(SyntaxKind::KwFor) =>
            {
                self.parse_open_stmt()
            }
            SyntaxKind::KwClose if !self.peek_keyword_used_as_name() => self.parse_close_stmt(),
            SyntaxKind::KwWrite if !self.peek_keyword_used_as_name() => {
                self.parse_print_like_stmt(SyntaxKind::WriteStmt)
            }
            SyntaxKind::KwLock if !self.peek_keyword_used_as_name() => self.parse_lock_stmt(),
            SyntaxKind::KwGet if !self.peek_keyword_used_as_name() => {
                self.parse_get_put_stmt(SyntaxKind::GetStmt)
            }
            SyntaxKind::KwName
                if !self.peek_keyword_used_as_name()
                    && self.peek_top_level_before_stmt_end(SyntaxKind::KwAs) =>
            {
                self.parse_name_stmt()
            }
            SyntaxKind::KwLine if self.peek_next_non_trivia_is(SyntaxKind::KwInput) => {
                self.parse_line_input_stmt()
            }
            SyntaxKind::KwPrint if self.peek_next_non_trivia_is(SyntaxKind::Hash) => {
                self.parse_print_like_stmt(SyntaxKind::PrintStmt)
            }
            SyntaxKind::KwInput if self.peek_next_non_trivia_is(SyntaxKind::Hash) => {
                self.parse_input_stmt()
            }
            k if k.is_contextual_name_keyword()
                && self.peek_is_label_colon()
                && self.at_label_position() =>
            {
                self.parse_label_stmt()
            }
            SyntaxKind::Ident | SyntaxKind::BracketedIdent
                if self.peek_is_label_colon() && self.at_label_position() =>
            {
                self.parse_label_stmt()
            }
            SyntaxKind::IntLiteral => self.parse_line_number_label_stmt(),
            // `.name` and `!name` start at the `With` receiver.
            SyntaxKind::Ident
            | SyntaxKind::BracketedIdent
            | SyntaxKind::KwMe
            | SyntaxKind::Dot
            | SyntaxKind::Bang => self.parse_assign_or_call(),
            k if k.is_contextual_name_keyword() => self.parse_assign_or_call(),
            _ => {
                // Unrecognized — wrap in error node
                self.error_recover("unexpected statement");
            }
        }
    }

    // ── If statement ────────────────────────────────────────

    fn parse_if_stmt(&mut self) {
        self.start_node(SyntaxKind::IfStmt);
        self.eat_trivia();
        self.bump(); // If
        self.eat_whitespace();

        // Condition expression (stops at Then)
        if self.is_expr_start() {
            self.parse_expr();
        }
        self.eat_whitespace();

        if self.at(SyntaxKind::KwThen) {
            self.bump(); // Then
        }

        // Check if this is a single-line If
        self.eat_whitespace();
        if !self.at(SyntaxKind::Newline) && !self.at(SyntaxKind::Comment) && !self.at_eof() {
            self.inline_ifs += 1;
            self.parse_inline_statement_block(&[SyntaxKind::KwElse]);
            self.inline_ifs -= 1;
            self.eat_whitespace();
            if self.at(SyntaxKind::KwElse) {
                self.start_node(SyntaxKind::ElseClause);
                self.bump(); // Else
                // `If a Then If b Then x Else y Else z`: the second `Else` is that of the first `If`.
                let of_outer: &[SyntaxKind] = if self.inline_ifs > 0 {
                    &[SyntaxKind::KwElse]
                } else {
                    &[]
                };
                self.parse_inline_statement_block(of_outer);
                self.finish_node();
                self.eat_whitespace();
                if self.inline_ifs > 0 && self.at(SyntaxKind::KwElse) {
                    self.finish_node();
                    return;
                }
            }
            self.eat_to_eol();
            self.finish_node();
            return;
        }

        // Multi-line If: parse block until ElseIf/Else/End If
        self.eat_to_eol();
        self.parse_block(&[SyntaxKind::KwElseIf, SyntaxKind::KwElse, SyntaxKind::KwEnd]);

        // ElseIf clauses
        while self.current_non_trivia() == SyntaxKind::KwElseIf {
            self.start_node(SyntaxKind::ElseIfClause);
            self.eat_trivia();
            self.bump(); // ElseIf
            self.eat_whitespace();

            // Condition expression (stops at Then)
            if self.is_expr_start() {
                self.parse_expr();
            }
            self.eat_whitespace();
            if self.at(SyntaxKind::KwThen) {
                self.bump();
            }
            self.eat_whitespace();
            // `Else:` / `ElseIf c Then:` keep any statements on the same line in the
            // clause body, which continues on the following lines.
            if !self.at(SyntaxKind::Colon) {
                self.eat_to_eol();
            }

            self.parse_block(&[SyntaxKind::KwElseIf, SyntaxKind::KwElse, SyntaxKind::KwEnd]);
            self.finish_node();
        }

        // Else clause
        if self.current_non_trivia() == SyntaxKind::KwElse {
            self.start_node(SyntaxKind::ElseClause);
            self.eat_trivia();
            self.bump(); // Else
            self.eat_whitespace();
            // `Else:` / `ElseIf c Then:` keep any statements on the same line in the
            // clause body, which continues on the following lines.
            if !self.at(SyntaxKind::Colon) {
                self.eat_to_eol();
            }

            self.parse_block(&[SyntaxKind::KwEnd]);
            self.finish_node();
        }

        // End If
        self.eat_trivia();
        if self.at(SyntaxKind::KwEnd) {
            if matches!(
                self.peek_next_non_trivia_before_statement_end(),
                SyntaxKind::KwSub | SyntaxKind::KwFunction | SyntaxKind::KwProperty
            ) {
                let mut end = self.offset + self.tokens[self.pos].1.len() as u32;
                for (kind, text) in &self.tokens[self.pos + 1..] {
                    end += text.len() as u32;
                    if !kind.is_trivia() {
                        break;
                    }
                }
                self.error_span("Block If without End If", self.offset, end);
                self.finish_node();
                return;
            }
            self.bump();
            self.eat_whitespace();
            if self.at(SyntaxKind::KwIf) {
                self.bump();
            } else {
                self.error_own("expected `End If`");
            }
        } else {
            self.error_own("expected `End If`");
        }
        self.eat_to_eol();

        self.finish_node();
    }

    fn parse_inline_statement_block(&mut self, terminators: &[SyntaxKind]) {
        self.start_node(SyntaxKind::Block);
        loop {
            self.eat_whitespace();
            if self.at(SyntaxKind::Colon) {
                self.bump();
                continue;
            }
            let kind = self.current_non_trivia();
            if self.at_eof()
                || self.at(SyntaxKind::Newline)
                || self.at(SyntaxKind::Comment)
                || terminators.contains(&kind)
            {
                break;
            }

            let before = self.pos;
            self.parse_statement();
            if self.pos == before {
                self.bump();
            }
            self.eat_whitespace();
            if self.at(SyntaxKind::Colon) {
                self.bump();
            }
        }
        self.finish_node();
    }

    // ── For statement ───────────────────────────────────────

    fn parse_for_stmt(&mut self) {
        self.start_node(SyntaxKind::ForStmt);
        self.for_depth += 1;
        self.eat_trivia();
        self.bump(); // For
        self.eat_whitespace();

        // Check For Each
        if self.at(SyntaxKind::KwEach) {
            self.bump(); // Each
            self.eat_whitespace();
            // variable In collection
            if self.is_expr_start() {
                self.parse_expr();
            }
            self.eat_whitespace();
            if self.at(SyntaxKind::KwIn) {
                self.bump(); // In
                self.eat_whitespace();
                if self.is_expr_start() {
                    self.parse_expr();
                }
            }
        } else {
            // For i = start To end [Step step]
            if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
                self.bump(); // counter variable
                if self.at(SyntaxKind::TypeSuffix) {
                    self.bump();
                }
            }
            self.eat_whitespace();
            if self.at(SyntaxKind::Eq) {
                self.bump(); // =
                self.eat_whitespace();
                if self.is_expr_start() {
                    self.parse_expr(); // start (stops at To)
                }
            }
            self.eat_whitespace();
            if self.at(SyntaxKind::KwTo) {
                self.bump(); // To
                self.eat_whitespace();
                if self.is_expr_start() {
                    self.parse_expr(); // end (stops at Step)
                }
            }
            self.eat_whitespace();
            if self.at(SyntaxKind::KwStep) {
                self.bump(); // Step
                self.eat_whitespace();
                if self.is_expr_start() {
                    self.parse_expr(); // step
                }
            }
        }
        self.eat_to_clause_end();

        // Body
        self.parse_block(&[SyntaxKind::KwNext]);

        // Next
        self.eat_trivia();
        if self.pending_multinext_closures > 0 {
            self.pending_multinext_closures -= 1;
        } else if self.at(SyntaxKind::KwNext) {
            self.parse_next_clause();
        } else {
            self.error_own("expected `Next`");
        }

        self.for_depth -= 1;
        self.finish_node();
    }

    fn parse_next_clause(&mut self) {
        self.bump(); // Next
        self.eat_whitespace();

        let mut names = 0usize;
        loop {
            if self.at(SyntaxKind::Ident)
                || self.at(SyntaxKind::BracketedIdent)
                || self.current().is_keyword()
            {
                names += 1;
                self.bump();
                if self.at(SyntaxKind::TypeSuffix) {
                    self.bump();
                }
                self.eat_whitespace();
            }
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            self.eat_whitespace();
        }
        if names > 1 {
            let extra = names - 1;
            let available_enclosing = self.for_depth.saturating_sub(1);
            self.pending_multinext_closures += extra.min(available_enclosing);
            if extra > available_enclosing {
                self.error_own("`Next` without matching `For`");
            }
        }
        self.eat_to_clause_end();
    }

    // ── Do statement ────────────────────────────────────────

    fn parse_do_stmt(&mut self) {
        self.start_node(SyntaxKind::DoStmt);
        self.eat_trivia();
        self.bump(); // Do
        self.eat_whitespace();

        // Do [While|Until condition]
        if self.at(SyntaxKind::KwWhile) || self.at(SyntaxKind::KwUntil) {
            self.bump(); // While/Until
            self.eat_whitespace();
            if self.is_expr_start() {
                self.parse_expr();
            }
        }
        self.eat_to_clause_end();

        // Body
        self.parse_block(&[SyntaxKind::KwLoop]);

        // Loop [While|Until condition]
        self.eat_trivia();
        if self.at(SyntaxKind::KwLoop) {
            self.bump();
            self.eat_whitespace();
            if self.at(SyntaxKind::KwWhile) || self.at(SyntaxKind::KwUntil) {
                self.bump();
                self.eat_whitespace();
                if self.is_expr_start() {
                    self.parse_expr();
                }
            }
            self.eat_to_clause_end();
        } else {
            self.error_own("expected `Loop`");
        }

        self.finish_node();
    }

    // ── While statement ─────────────────────────────────────

    fn parse_while_stmt(&mut self) {
        self.start_node(SyntaxKind::WhileStmt);
        self.eat_trivia();
        self.bump(); // While
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_expr();
        }
        self.eat_to_clause_end();

        // Body
        self.parse_block(&[SyntaxKind::KwWend]);

        // Wend
        self.eat_trivia();
        if self.at(SyntaxKind::KwWend) {
            self.bump();
            self.eat_to_clause_end();
        }

        self.finish_node();
    }

    // ── Select Case ─────────────────────────────────────────

    fn parse_select_stmt(&mut self) {
        self.start_node(SyntaxKind::SelectStmt);
        self.eat_trivia();
        self.bump(); // Select
        self.eat_whitespace();
        if self.at(SyntaxKind::KwCase) {
            self.bump(); // Case
            self.eat_whitespace();
            if self.is_expr_start() {
                self.parse_expr();
            }
        }
        self.eat_to_clause_end();

        // Case clauses
        loop {
            self.eat_trivia();
            // `Select Case x: Case 1: ...: End Select` on one line.
            if self.at(SyntaxKind::Colon) {
                self.bump();
                self.eat_whitespace();
            }
            if self.at_eof() || self.at(SyntaxKind::KwEnd) {
                break;
            }

            if self.at(SyntaxKind::KwCase) {
                self.start_node(SyntaxKind::CaseClause);
                self.bump(); // Case
                self.eat_whitespace();
                if self.at(SyntaxKind::KwElse) {
                    self.bump();
                } else if self.is_expr_start() || self.at(SyntaxKind::KwIs) {
                    loop {
                        if self.at(SyntaxKind::KwIs) {
                            self.bump();
                            self.eat_whitespace();
                            if matches!(
                                self.current(),
                                SyntaxKind::Eq
                                    | SyntaxKind::LtGt
                                    | SyntaxKind::Lt
                                    | SyntaxKind::LtEq
                                    | SyntaxKind::Gt
                                    | SyntaxKind::GtEq
                            ) {
                                self.bump();
                                self.eat_whitespace();
                            }
                            if self.is_expr_start() {
                                self.parse_expr();
                            }
                            self.eat_whitespace();
                        } else {
                            self.parse_expr();
                            self.eat_whitespace();
                            if self.at(SyntaxKind::KwTo) {
                                self.bump();
                                self.eat_whitespace();
                                if self.is_expr_start() {
                                    self.parse_expr();
                                }
                                self.eat_whitespace();
                            }
                        }
                        if self.at(SyntaxKind::Comma) {
                            self.bump();
                            self.eat_whitespace();
                            if !self.is_expr_start() && !self.at(SyntaxKind::KwIs) {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
                self.eat_to_statement_end();
                self.parse_block(&[SyntaxKind::KwCase, SyntaxKind::KwEnd]);
                self.finish_node();
            } else {
                break;
            }
        }

        // End Select
        self.eat_trivia();
        if self.at(SyntaxKind::KwEnd) {
            self.bump();
            self.eat_whitespace();
            if self.at(SyntaxKind::KwSelect) {
                self.bump();
            }
        }
        self.eat_to_clause_end();

        self.finish_node();
    }

    // ── With statement ──────────────────────────────────────

    fn parse_with_stmt(&mut self) {
        self.start_node(SyntaxKind::WithStmt);
        self.eat_trivia();
        self.bump(); // With
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_expr();
        }
        // Stop at a `:` so `With x: .a = 0: End With` on one line still parses.
        self.eat_to_clause_end();

        self.parse_block(&[SyntaxKind::KwEnd]);

        self.eat_trivia();
        if self.at(SyntaxKind::KwEnd) {
            let start = self.offset;
            self.bump();
            self.eat_whitespace();
            if self.at(SyntaxKind::KwWith) {
                self.bump();
            } else if self.at(SyntaxKind::KwIf) {
                self.bump();
                self.errors.push(ParseError {
                    offset: start,
                    message: "End If without block If".into(),
                    kind: ParseErrorKind::OwnSpan { end: self.offset },
                });
            } else {
                self.error_own("Expected End With");
            }
        } else {
            self.error_own("Expected End With");
        }
        self.eat_to_clause_end();

        self.finish_node();
    }

    // ── Simple statement parsers ────────────────────────────

    fn parse_set_stmt(&mut self) {
        self.start_node(SyntaxKind::SetStmt);
        self.eat_trivia();
        self.bump(); // Set
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_lvalue_expr(); // target
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::Eq) {
            self.bump(); // =
            self.eat_whitespace();
            self.parse_required_expr("expected expression after `=`");
        }
        self.eat_to_statement_end();
        self.finish_node();
    }

    fn parse_let_stmt(&mut self) {
        self.start_node(SyntaxKind::LetStmt);
        self.eat_trivia();
        self.bump(); // Let
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_lvalue_expr(); // target
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::Eq) {
            self.bump(); // =
            self.eat_whitespace();
            self.parse_required_expr("expected expression after `=`");
        }
        self.eat_to_statement_end();
        self.finish_node();
    }

    fn parse_lset_rset_stmt(&mut self, node: SyntaxKind) {
        self.start_node(node);
        self.eat_trivia();
        self.bump(); // LSet/RSet
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_lvalue_expr(); // target
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::Eq) {
            self.bump(); // =
            self.eat_whitespace();
            self.parse_required_expr("expected expression after `=`");
        }
        self.eat_to_statement_end();
        self.finish_node();
    }

    fn parse_call_stmt(&mut self) {
        self.start_node(SyntaxKind::CallStmt);
        self.eat_trivia();
        self.bump(); // Call
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_expr();
        }
        self.eat_whitespace();
        if self.is_expr_start() || self.at(SyntaxKind::Comma) || self.at_named_arg() {
            self.parse_bare_arg_list(false);
        }
        self.eat_to_statement_end();
        self.finish_node();
    }

    /// Whether the statement starts `Debug.Print` (white space and line continuations
    /// allowed around the `.`).
    fn at_debug_print(&self) -> bool {
        let mut significant = self.tokens[self.pos..]
            .iter()
            .map(|(kind, _)| *kind)
            .filter(|kind| !matches!(kind, SyntaxKind::Whitespace | SyntaxKind::LineContinuation));
        significant.next() == Some(SyntaxKind::KwDebug)
            && significant.next() == Some(SyntaxKind::Dot)
            && significant.next() == Some(SyntaxKind::KwPrint)
    }

    fn parse_call_stmt_generic(&mut self) {
        self.start_node(SyntaxKind::CallStmt);
        self.eat_trivia();
        // `Debug.Print` takes an output list as `Print #` does (the Print method page:
        // items separated by `;`, `,` or a space, with `Spc(n)`/`Tab(n)`), so its items
        // are a `PrintItemList`, not call arguments: `Debug.Print "a" "b"` has two items
        // and `Debug.Print (1); 2` starts its list at `(1)`.
        if self.at_debug_print() {
            let cp = self.checkpoint();
            self.parse_primary_expr(); // Debug
            self.eat_whitespace();
            self.start_node_at(cp, SyntaxKind::MemberExpr);
            self.bump(); // .
            self.eat_whitespace();
            self.bump(); // Print
            self.finish_node();
            self.parse_print_item_list();
            self.eat_to_statement_end();
            self.finish_node();
            return;
        }
        // Debug.Print, Stop, etc. The callee ends where the bare argument list
        // starts, as in any call statement: `Debug.Print .Name` inside `With`
        // prints the With member.
        if self.is_expr_start() {
            self.parse_statement_call_callee_expr();
        }
        // Bare argument list (e.g. Debug.Print x, y). `;` is a valid item
        // separator here (Debug.Print a; b); it used to drop everything after it.
        self.eat_whitespace();
        if self.is_expr_start()
            || self.at(SyntaxKind::Comma)
            || self.at(SyntaxKind::Semicolon)
            || self.at_named_arg()
        {
            self.parse_bare_arg_list(true);
        }
        self.eat_to_statement_end();
        self.finish_node();
    }

    /// `On Local Error …`, which older Basics wrote, is `On Error …` in VBA.
    fn at_on_local_error(&self) -> bool {
        let mut words = self.tokens[self.pos + 1..]
            .iter()
            .filter(|(kind, _)| *kind != SyntaxKind::Whitespace);
        words.next().is_some_and(|(kind, text)| {
            *kind == SyntaxKind::Ident && text.eq_ignore_ascii_case("local")
        }) && words
            .next()
            .is_some_and(|(kind, _)| *kind == SyntaxKind::KwError)
    }

    fn parse_on_error_stmt(&mut self) {
        self.start_node(SyntaxKind::OnErrorStmt);
        self.eat_trivia();
        self.bump(); // On
        self.eat_whitespace();
        if !self.at(SyntaxKind::KwError) {
            self.bump(); // Local
            self.eat_whitespace();
        }
        self.eat(SyntaxKind::KwError);
        self.eat_whitespace();
        if self.at(SyntaxKind::KwResume) {
            self.bump();
            self.eat_whitespace();
            self.eat(SyntaxKind::KwNext);
        } else if self.at(SyntaxKind::KwGoTo) {
            self.bump();
            self.parse_label_ref(); // a label, or `0`
        }
        self.finish_node();
    }

    /// The legacy `Error <number>` statement (MS-VBAL §5.4.4.3) — raises the given
    /// run-time error. The number is a full expression.
    fn parse_error_stmt(&mut self) {
        self.start_node(SyntaxKind::ErrorStmt);
        self.eat_trivia();
        self.bump(); // Error
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_expr();
        }
        self.eat_to_statement_end();
        self.finish_node();
    }

    /// `On <expr> GoTo L1, L2, …` / `On <expr> GoSub S1, S2, …` — the computed branch
    /// (1-based; `0`/out-of-range falls through). Distinguished from `On Error …` by the
    /// caller (which checks for a following `Error` keyword).
    fn parse_on_computed_stmt(&mut self) {
        self.start_node(SyntaxKind::OnComputedStmt);
        self.eat_trivia();
        self.bump(); // On
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_expr(); // the selector (stops at GoTo / GoSub)
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::KwGoTo) || self.at(SyntaxKind::KwGoSub) {
            self.bump();
        }
        self.eat_whitespace();
        loop {
            self.parse_label_ref();
            self.eat_whitespace();
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            self.eat_whitespace();
        }
        self.eat_to_statement_end();
        self.finish_node();
    }

    fn parse_resume_stmt(&mut self) {
        self.start_node(SyntaxKind::ResumeStmt);
        self.eat_trivia();
        self.bump(); // Resume
        self.eat_whitespace();
        if self.at(SyntaxKind::KwNext) {
            self.bump();
        } else {
            self.parse_label_ref();
        }
        self.finish_node();
    }

    fn parse_end_stmt(&mut self) {
        self.start_node(SyntaxKind::EndStmt);
        self.eat_trivia();
        self.bump(); // End
        self.finish_node();
    }

    fn parse_redim_stmt(&mut self) {
        self.start_node(SyntaxKind::ReDimStmt);
        self.eat_trivia();
        self.bump(); // ReDim
        self.eat_whitespace();
        if self.at(SyntaxKind::KwPreserve) {
            self.bump();
            self.eat_whitespace();
        }
        loop {
            // Target name path (`a` / `obj.arr`); the bounds follow, so we stop at `(`.
            self.parse_name_path();
            self.eat_whitespace();
            if self.at(SyntaxKind::LParen) {
                self.parse_array_bounds();
            }
            self.eat_whitespace();
            if self.eat(SyntaxKind::KwAs) {
                self.eat_whitespace();
                self.parse_type_ref();
                self.eat_whitespace();
                if self.eat(SyntaxKind::Star) {
                    self.eat_whitespace(); // fixed-length string: As String * N
                    self.parse_expr_bp(0);
                    self.eat_whitespace();
                }
            }
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            self.eat_whitespace();
        }
        self.finish_node();
    }

    /// A dotted/banged name path with no trailing index — used by ReDim targets.
    fn parse_name_path(&mut self) {
        // `ReDim .field(...)` inside `With`: the path starts at the With receiver.
        if self.at(SyntaxKind::Dot) {
            self.bump();
            self.eat_whitespace();
        }
        if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
            self.bump();
            if self.at(SyntaxKind::TypeSuffix) {
                self.bump();
            }
            // `m(i).field`: an index group inside the path, before a further member.
            if self.at(SyntaxKind::LParen) && self.paren_group_then_member() {
                self.parse_arg_list();
            }
            while self.at(SyntaxKind::Dot) || self.at(SyntaxKind::Bang) {
                self.bump();
                self.eat_whitespace();
                if self.at(SyntaxKind::Ident) || self.current().is_keyword() {
                    self.bump();
                    if self.at(SyntaxKind::TypeSuffix) {
                        self.bump();
                    }
                    if self.at(SyntaxKind::LParen) && self.paren_group_then_member() {
                        self.parse_arg_list();
                    }
                } else {
                    break;
                }
            }
        }
    }

    /// At `(`: whether the balanced parenthesised group is followed by `.` or `!`.
    fn paren_group_then_member(&self) -> bool {
        let mut i = self.pos;
        let mut depth = 0usize;
        while let Some((kind, _)) = self.tokens.get(i) {
            match kind {
                SyntaxKind::LParen => depth += 1,
                SyntaxKind::RParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if depth != 0 {
            return false;
        }
        while self
            .tokens
            .get(i)
            .is_some_and(|(kind, _)| *kind == SyntaxKind::Whitespace)
        {
            i += 1;
        }
        self.tokens
            .get(i)
            .is_some_and(|(kind, _)| matches!(kind, SyntaxKind::Dot | SyntaxKind::Bang))
    }

    fn parse_erase_stmt(&mut self) {
        self.start_node(SyntaxKind::EraseStmt);
        self.eat_trivia();
        self.bump(); // Erase
        self.eat_whitespace();
        loop {
            if !self.is_expr_start() {
                break;
            }
            self.parse_lvalue_expr();
            self.eat_whitespace();
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
            self.eat_whitespace();
        }
        self.finish_node();
    }

    fn parse_exit_stmt(&mut self) {
        self.start_node(SyntaxKind::ExitStmt);
        self.eat_trivia();
        self.bump(); // Exit
        self.eat_whitespace();
        if self.at_any(&[
            SyntaxKind::KwSub,
            SyntaxKind::KwFunction,
            SyntaxKind::KwProperty,
            SyntaxKind::KwFor,
            SyntaxKind::KwDo,
        ]) {
            self.bump();
        }
        self.finish_node();
    }

    fn parse_goto_stmt(&mut self) {
        self.start_node(SyntaxKind::GoToStmt);
        self.eat_trivia();
        self.bump(); // GoTo
        self.parse_label_ref();
        self.finish_node();
    }

    fn parse_label_stmt(&mut self) {
        self.start_node(SyntaxKind::LabelStmt);
        self.eat_trivia();
        self.bump(); // label
        self.eat_whitespace();
        self.expect(SyntaxKind::Colon);
        self.finish_node();
    }

    fn parse_line_number_label_stmt(&mut self) {
        self.start_node(SyntaxKind::LabelStmt);
        self.eat_trivia();
        self.bump(); // line number
        self.eat_whitespace();
        self.eat(SyntaxKind::Colon);
        self.finish_node();
    }

    fn parse_gosub_stmt(&mut self) {
        self.start_node(SyntaxKind::GoSubStmt);
        self.eat_trivia();
        self.bump(); // GoSub
        self.parse_label_ref();
        self.finish_node();
    }

    fn parse_return_stmt(&mut self) {
        self.start_node(SyntaxKind::ReturnStmt);
        self.eat_trivia();
        self.bump(); // Return
        self.eat_to_statement_end();
        self.finish_node();
    }

    fn parse_raise_event_stmt(&mut self) {
        self.start_node(SyntaxKind::RaiseEventStmt);
        self.eat_trivia();
        self.bump(); // RaiseEvent
        self.eat_whitespace();
        if self.at(SyntaxKind::Ident)
            || self.at(SyntaxKind::BracketedIdent)
            || self.current().is_keyword()
        {
            self.bump();
            if self.at(SyntaxKind::TypeSuffix) {
                self.bump();
            }
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::LParen) {
            self.parse_arg_list();
        } else if self.is_expr_start() || self.at(SyntaxKind::Comma) || self.at_named_arg() {
            self.parse_bare_arg_list(false);
        }
        self.eat_to_statement_end();
        self.finish_node();
    }

    // ── File I/O statements ─────────────────────────────────

    /// `[#] channel` — the file number shared by every file statement.
    fn parse_file_number(&mut self) {
        self.start_node(SyntaxKind::FileNumber);
        self.eat_whitespace();
        if self.at(SyntaxKind::Hash) {
            self.bump();
        }
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_expr_bp(0);
        }
        self.finish_node();
    }

    fn parse_open_stmt(&mut self) {
        self.start_node(SyntaxKind::OpenStmt);
        self.eat_trivia();
        self.bump(); // Open
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_expr_bp(0); // path (stops at `For`)
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::KwFor) {
            self.bump();
            self.eat_whitespace();
            if self.at_any(&[
                SyntaxKind::KwInput,
                SyntaxKind::KwOutput,
                SyntaxKind::KwAppend,
                SyntaxKind::KwBinary,
                SyntaxKind::KwRandom,
            ]) {
                self.bump();
            }
            self.eat_whitespace();
        }
        if self.at(SyntaxKind::KwAccess) {
            self.bump();
            self.eat_whitespace();
            while self.at_any(&[SyntaxKind::KwRead, SyntaxKind::KwWrite]) {
                self.bump();
                self.eat_whitespace();
            }
        }
        if self.at(SyntaxKind::KwShared) {
            self.bump();
            self.eat_whitespace();
        } else if self.at(SyntaxKind::KwLock) {
            self.bump();
            self.eat_whitespace();
            while self.at_any(&[SyntaxKind::KwRead, SyntaxKind::KwWrite]) {
                self.bump();
                self.eat_whitespace();
            }
        }
        if self.at(SyntaxKind::KwAs) {
            self.bump();
            self.eat_whitespace();
            self.parse_file_number();
            self.eat_whitespace();
        }
        if self.at(SyntaxKind::Ident) {
            self.bump(); // Len
            self.eat_whitespace();
            if self.at(SyntaxKind::Eq) {
                self.bump();
                self.eat_whitespace();
                self.parse_expr_bp(0); // record length
            }
        }
        self.finish_node();
    }

    /// `Close [#n, …]` — also handles `Reset` (close all).
    fn parse_close_stmt(&mut self) {
        self.start_node(SyntaxKind::CloseStmt);
        self.eat_trivia();
        self.bump(); // Close | Reset
        self.eat_whitespace();
        if self.at(SyntaxKind::Hash) || self.is_expr_start() {
            loop {
                self.parse_file_number();
                self.eat_whitespace();
                if !self.eat(SyntaxKind::Comma) {
                    break;
                }
                self.eat_whitespace();
            }
        }
        self.finish_node();
    }

    fn parse_print_like_stmt(&mut self, node: SyntaxKind) {
        self.start_node(node);
        self.eat_trivia();
        self.bump(); // Print | Write
        self.eat_whitespace();
        self.parse_file_number();
        self.eat_whitespace();
        self.eat(SyntaxKind::Comma);
        self.parse_print_item_list();
        self.finish_node();
    }

    fn parse_print_item_list(&mut self) {
        self.start_node(SyntaxKind::PrintItemList);
        loop {
            self.eat_whitespace();
            let kind = self.current();
            if Self::is_expr_stop(kind) {
                break;
            }
            if kind == SyntaxKind::Comma || kind == SyntaxKind::Semicolon {
                self.bump();
            } else if self.is_expr_start() {
                self.start_node(SyntaxKind::PrintItem);
                self.parse_expr_bp(0); // expr, or Spc(n)/Tab(n) as a call
                self.finish_node();
            } else {
                break;
            }
        }
        self.finish_node();
    }

    fn parse_input_stmt(&mut self) {
        self.start_node(SyntaxKind::InputStmt);
        self.eat_trivia();
        self.bump(); // Input
        self.eat_whitespace();
        self.parse_file_number();
        self.eat_whitespace();
        self.eat(SyntaxKind::Comma);
        loop {
            self.eat_whitespace();
            if !self.is_expr_start() {
                break;
            }
            self.parse_lvalue_expr();
            self.eat_whitespace();
            if !self.eat(SyntaxKind::Comma) {
                break;
            }
        }
        self.finish_node();
    }

    fn parse_line_input_stmt(&mut self) {
        self.start_node(SyntaxKind::LineInputStmt);
        self.eat_trivia();
        self.bump(); // Line
        self.eat_whitespace();
        self.eat(SyntaxKind::KwInput);
        self.eat_whitespace();
        self.parse_file_number();
        self.eat_whitespace();
        self.eat(SyntaxKind::Comma);
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_lvalue_expr();
        }
        self.finish_node();
    }

    /// `Get [#]n, [rec], var` and `Put [#]n, [rec], expr` ([MS-VBAL] 5.4.5.11 and 5.4.5.12).
    fn parse_get_put_stmt(&mut self, node: SyntaxKind) {
        self.start_node(node);
        self.eat_trivia();
        self.bump(); // Get | Put
        self.eat_whitespace();
        self.parse_file_number();
        self.eat_whitespace();
        self.eat(SyntaxKind::Comma);
        self.eat_whitespace();
        if !self.at(SyntaxKind::Comma) && self.is_expr_start() {
            self.parse_expr_bp(0); // record number
            self.eat_whitespace();
        }
        self.eat(SyntaxKind::Comma);
        self.eat_whitespace();
        if self.is_expr_start() {
            if node == SyntaxKind::PutStmt {
                self.parse_expr_bp(0); // any value
            } else {
                self.parse_lvalue_expr(); // variable
            }
        }
        self.finish_node();
    }

    /// `Seek/Width [#]n, value`.
    fn parse_seek_width_stmt(&mut self, node: SyntaxKind) {
        self.start_node(node);
        self.eat_trivia();
        self.bump(); // Seek | Width
        self.eat_whitespace();
        self.parse_file_number();
        self.eat_whitespace();
        self.eat(SyntaxKind::Comma);
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_expr_bp(0);
        }
        self.finish_node();
    }

    fn parse_name_stmt(&mut self) {
        self.start_node(SyntaxKind::NameStmt);
        self.eat_trivia();
        self.bump(); // Name
        self.eat_whitespace();
        if self.is_expr_start() {
            self.parse_expr_bp(0); // old (stops at `As`)
        }
        self.eat_whitespace();
        if self.at(SyntaxKind::KwAs) {
            self.bump();
            self.eat_whitespace();
            if self.is_expr_start() {
                self.parse_expr_bp(0); // new
            }
        }
        self.finish_node();
    }

    /// `Lock/Unlock #n [, range [To range]]`.
    fn parse_lock_stmt(&mut self) {
        self.start_node(SyntaxKind::LockStmt);
        self.eat_trivia();
        self.bump(); // Lock | Unlock
        self.eat_whitespace();
        self.parse_file_number();
        self.eat_whitespace();
        if self.eat(SyntaxKind::Comma) {
            self.eat_whitespace();
            self.parse_expr_bp(0);
            self.eat_whitespace();
            if self.at(SyntaxKind::KwTo) {
                self.bump();
                self.eat_whitespace();
                self.parse_expr_bp(0);
            }
        }
        self.finish_node();
    }

    fn parse_ident_file_stmt(&mut self, which: FileIoIdent) {
        match which {
            FileIoIdent::Put => self.parse_get_put_stmt(SyntaxKind::PutStmt),
            FileIoIdent::Seek => self.parse_seek_width_stmt(SyntaxKind::SeekStmt),
            FileIoIdent::Width => self.parse_seek_width_stmt(SyntaxKind::WidthStmt),
            FileIoIdent::Unlock => self.parse_lock_stmt(),
            FileIoIdent::Reset => self.parse_close_stmt(),
        }
    }

    // ── File-I/O dispatch peek helpers ──────────────────────

    /// True if the current statement-leading contextual keyword is being used as
    /// an identifier (assignment / member / call), not a statement keyword.
    fn peek_keyword_used_as_name(&self) -> bool {
        // `Open .Path For Binary ...` inside `With`: a keyword, white space, then a leading `.`
        // or `!` starts the statement's operand. Only an attached one (`Open.Path`) is a member
        // access.
        if matches!(
            self.peek_next_non_trivia(),
            SyntaxKind::Dot | SyntaxKind::Bang
        ) && self
            .tokens
            .get(self.pos + 1)
            .is_some_and(|(k, _)| k.is_trivia())
        {
            return false;
        }
        matches!(
            self.peek_next_non_trivia(),
            SyntaxKind::Eq
                | SyntaxKind::Dot
                | SyntaxKind::Bang
                | SyntaxKind::LParen
                | SyntaxKind::Colon
                | SyntaxKind::TypeSuffix
        )
    }

    /// The next non-trivia token kind after the current one.
    fn peek_next_non_trivia(&self) -> SyntaxKind {
        let mut j = self.pos + 1;
        while j < self.tokens.len() && self.tokens[j].0.is_trivia() {
            j += 1;
        }
        self.tokens
            .get(j)
            .map(|(k, _)| *k)
            .unwrap_or(SyntaxKind::Eof)
    }

    fn peek_next_non_trivia_is(&self, target: SyntaxKind) -> bool {
        self.peek_next_non_trivia() == target
    }

    /// Scan the rest of the statement (top level), returning true if `target`
    /// appears at paren depth 0 before the statement ends.
    fn peek_top_level_before_stmt_end(&self, target: SyntaxKind) -> bool {
        let mut j = self.pos + 1;
        let mut depth: i32 = 0;
        while j < self.tokens.len() {
            let k = self.tokens[j].0;
            match k {
                SyntaxKind::Newline | SyntaxKind::Comment | SyntaxKind::Colon | SyntaxKind::Eof => {
                    return false;
                }
                SyntaxKind::LParen => depth += 1,
                SyntaxKind::RParen => depth -= 1,
                _ if k == target && depth == 0 => return true,
                _ => {}
            }
            j += 1;
        }
        false
    }

    /// Classify a leading identifier (`Put`/`Seek`/`Width`/`Unlock`/`Reset`) as a
    /// file statement when the shape matches (statement-position + shape guard).
    fn ident_file_stmt_kind(&self) -> Option<FileIoIdent> {
        let text = self.tokens.get(self.pos).map(|(_, t)| *t)?;
        let which = match text.to_ascii_lowercase().as_str() {
            "put" => FileIoIdent::Put,
            "seek" => FileIoIdent::Seek,
            "width" => FileIoIdent::Width,
            "unlock" => FileIoIdent::Unlock,
            "reset" => FileIoIdent::Reset,
            _ => return None,
        };
        // Reset has no operands: a following colon separates statements, as
        // in `Reset: Reset`, rather than declaring a label named Reset.
        if self.peek_keyword_used_as_name()
            && !(which == FileIoIdent::Reset && self.peek_is_label_colon())
        {
            return None;
        }
        match which {
            // `Reset` takes no operands.
            FileIoIdent::Reset => Some(which),
            _ => {
                if self.peek_top_level_before_stmt_end(SyntaxKind::Hash)
                    || self.peek_top_level_before_stmt_end(SyntaxKind::Comma)
                {
                    Some(which)
                } else {
                    None
                }
            }
        }
    }

    // ── Assignment or implicit call ─────────────────────────

    fn parse_assign_or_call(&mut self) {
        // Look ahead: if there's an `=` after the identifier chain, it's assignment.
        // Otherwise it's an implicit call.
        let is_assign = self.lookahead_is_assignment();

        if is_assign {
            self.start_node(SyntaxKind::AssignStmt);
            self.eat_trivia();
            self.parse_lvalue_expr(); // target
            self.eat_whitespace();
            if self.at(SyntaxKind::Eq) {
                self.bump(); // =
                self.eat_whitespace();
                self.parse_required_expr("expected expression after `=`");
            }
            self.expect_statement_end();
        } else {
            self.start_node(SyntaxKind::CallStmt);
            self.eat_trivia();
            if self.is_expr_start() {
                // Statement-position calls split the callable expression from the
                // following bare argument list. Parse only the attached
                // name/member/index callee here so `Proc -1, x` is a call with a
                // negative first argument, not a binary-expression callee
                // `Proc - 1`, and whitespace-separated `Proc (x)` keeps `(x)` as
                // a ByVal-forcing argument expression.
                self.parse_statement_call_callee_expr();
            }
            // Bare argument list. A leading call-site `ByVal`/`ByRef` modifier
            // (`Inc ByVal r`) also starts the argument list even though the
            // keyword itself is not an expression start.
            self.eat_whitespace();
            if self.at_bare_arg_list_start() {
                self.parse_bare_arg_list(false);
            }
            self.expect_statement_end();
        }

        self.finish_node();
    }

    /// True when a bare (no-paren) argument list begins here: an expression, an
    /// empty leading slot (`,`), or a call-site `ByVal`/`ByRef` passing modifier.
    fn at_bare_arg_list_start(&self) -> bool {
        self.is_expr_start()
            || self.at(SyntaxKind::Comma)
            || self.at(SyntaxKind::KwByVal)
            || self.at(SyntaxKind::KwByRef)
            // A keyword-named argument (`.ApplyDataLabels Type:=..`, `.Select Replace:=..`).
            || self.at_named_arg()
    }

    /// Peek ahead to determine if the current line is an assignment (`x = ...`)
    /// or an implicit call (`DoSomething arg1, arg2`).
    fn lookahead_is_assignment(&self) -> bool {
        let mut j = self.pos;
        let mut paren_depth: i32 = 0;
        // `Check Err.Number = 0, Message`: a name, white space, then another name or literal before the
        // first `=` is a call whose first argument holds the comparison, not an assignment.
        let mut previous = SyntaxKind::Whitespace;
        let mut after_whitespace = false;
        // A line continuation in that white space keeps a following `.` a member access of the
        // target (`Range("A1") _` / `.Font.Bold = True`), as `parse_expr_bp` reads it.
        let mut continued = false;

        while j < self.tokens.len() {
            let k = self.tokens[j].0;
            if paren_depth == 0 && after_whitespace {
                let value_start = matches!(
                    k,
                    SyntaxKind::Ident
                        | SyntaxKind::BracketedIdent
                        | SyntaxKind::KwMe
                        | SyntaxKind::IntLiteral
                        | SyntaxKind::FloatLiteral
                        | SyntaxKind::HexLiteral
                        | SyntaxKind::OctLiteral
                        | SyntaxKind::StringLiteral
                        | SyntaxKind::KwTrue
                        | SyntaxKind::KwFalse
                        | SyntaxKind::KwNot
                        | SyntaxKind::KwEmpty
                        | SyntaxKind::KwNull
                        | SyntaxKind::KwNothing
                        | SyntaxKind::KwByVal
                        | SyntaxKind::KwByRef
                        | SyntaxKind::DateLiteral
                ) || (matches!(k, SyntaxKind::Dot | SyntaxKind::Bang)
                    && !continued)
                    || (matches!(k, SyntaxKind::Minus | SyntaxKind::Plus)
                        && !matches!(
                            self.tokens.get(j + 1).map(|t| t.0),
                            Some(SyntaxKind::Whitespace | SyntaxKind::LineContinuation)
                        ));
                let value_end = matches!(
                    previous,
                    SyntaxKind::Ident
                        | SyntaxKind::BracketedIdent
                        | SyntaxKind::RParen
                        | SyntaxKind::TypeSuffix
                );
                if value_start && value_end {
                    return false;
                }
            }
            match k {
                // `If a Then Note Else b = 1`: the `=` belongs to the statement after `Else`.
                SyntaxKind::Newline | SyntaxKind::Eof | SyntaxKind::Comment | SyntaxKind::Colon => {
                    return false;
                }
                // After `!` or `.` it is a member's name: `!Else = 5`.
                SyntaxKind::KwElse
                    if after_whitespace
                        || !matches!(previous, SyntaxKind::Bang | SyntaxKind::Dot) =>
                {
                    return false;
                }
                SyntaxKind::LParen => paren_depth += 1,
                SyntaxKind::RParen => paren_depth -= 1,
                SyntaxKind::Eq if paren_depth == 0 => return true,
                _ => {}
            }
            if k == SyntaxKind::Whitespace || k == SyntaxKind::LineContinuation {
                after_whitespace = true;
                continued |= k == SyntaxKind::LineContinuation;
            } else {
                after_whitespace = false;
                continued = false;
                // A member may have a keyword's name: `book.Close changed = False`.
                previous =
                    if k.is_keyword() && matches!(previous, SyntaxKind::Dot | SyntaxKind::Bang) {
                        SyntaxKind::Ident
                    } else {
                        k
                    };
            }
            j += 1;
        }
        false
    }

    // ── Builder finish ──────────────────────────────────────

    // (finish is handled by self.finish() above)
}

#[cfg(test)]
mod tests {
    #[test]
    fn procedure_terminators_are_required_and_matched() {
        for (source, what) in [
            (
                "Sub S()
  x = 1
",
                "missing End Sub",
            ),
            (
                "Function F()
  F = 1
",
                "missing End Function",
            ),
            (
                "Property Get P()
  P = 1
",
                "missing End Property",
            ),
            (
                "Sub S()
End Function
",
                "End Function closing a Sub",
            ),
            (
                "Function F()
End Sub
",
                "End Sub closing a Function",
            ),
            (
                "Property Get P()
End
",
                "End without Property",
            ),
        ] {
            let parsed = parse(source);
            assert!(!parsed.errors().is_empty(), "{what}: no parse error");
            assert_eq!(parsed.syntax().text(), source, "{what}: text not lossless");
        }
        for source in [
            "Sub S()
End Sub
",
            "Function F()
  F = 1
End Function
",
            "Property Get P()
  P = 1
End Property
",
            "Property Let P(v)
End Property
",
        ] {
            assert!(parse(source).errors().is_empty(), "{source}");
        }
    }

    use super::*;
    use std::sync::Arc;

    #[test]
    fn parse_empty_source() {
        let p = parse("");
        assert_eq!(p.syntax().kind(), SyntaxKind::SourceFile);
        assert_eq!(p.syntax().text(), "");
        assert!(p.errors().is_empty());
    }

    #[test]
    fn parse_error_diagnostic_carries_source_location() {
        let error = ParseError {
            offset: 13,
            message: "expected Identifier".to_string(),
            kind: ParseErrorKind::Line,
        };
        let diagnostic =
            error.to_diagnostic_with_context(Some("Main"), Some("Sub Main()\n  Dim\nEnd Sub\n"));
        assert_eq!(diagnostic.code.as_str(), "SYN-E-PARSE");
        let source = diagnostic
            .source
            .as_ref()
            .expect("parse diagnostic should carry source");
        assert_eq!(source.module.as_deref(), Some("Main"));
        // The VBE says "Syntax error" and selects the whole line; the help keeps
        // what the parser expected.
        assert_eq!(diagnostic.message, SYNTAX_ERROR);
        assert_eq!(source.span, Some(SourceSpan::new(11, 16)));
        assert_eq!(source.line, Some(2));
        assert_eq!(source.column, Some(1));
        assert_eq!(diagnostic.help.as_deref(), Some("expected Identifier"));
    }

    /// The whole line the VBE selects for a line that does not parse is found
    /// with every line break the lexer reads (CR, LF, CRLF), on a single
    /// physical line and across a ` _` continuation (cvr1 12:19 finding 10).
    #[test]
    fn whole_line_span_follows_cr_lf_and_crlf_line_breaks() {
        for eol in ["\n", "\r\n", "\r"] {
            let cases = [
                (
                    ["Sub Main()", "    x = (2 + 3", "End Sub", ""].join(eol),
                    "    x = (2 + 3".to_string(),
                ),
                (
                    ["Sub Main()", "    x = (2 + _", "        3", "End Sub", ""].join(eol),
                    format!("    x = (2 + _{eol}        3"),
                ),
                (
                    [
                        "Sub Main()",
                        "    x = 1 + _",
                        "        (2 + _",
                        "        3",
                        "End Sub",
                        "",
                    ]
                    .join(eol),
                    format!("    x = 1 + _{eol}        (2 + _{eol}        3"),
                ),
            ];
            for (source, line) in cases {
                let errors: Vec<_> = parse(&source)
                    .errors()
                    .iter()
                    .filter(|e| e.kind == ParseErrorKind::Line)
                    .map(|e| {
                        let (start, end) = e.vbe_span(&source);
                        source[start as usize..end as usize].to_string()
                    })
                    .collect();
                assert!(!errors.is_empty(), "{source:?}");
                assert!(
                    errors.iter().all(|text| *text == line),
                    "{source:?}: {errors:?}"
                );
            }
        }
    }

    #[test]
    fn vmr05_array_shape_offsets() {
        let fixture = include_str!(
            "../../../conformance/vm_package/identity_seed/vmr05_array_shape_bounds.bas"
        );

        for eol in ["\n", "\r\n"] {
            let source = fixture.replace('\n', eol);
            let parsed = parse(&source);
            assert_eq!(parsed.syntax().text(), source);
            assert!(
                parsed.errors().is_empty(),
                "VMR05 must accept `explicit` as an ordinary identifier ({eol:?}): {:?}",
                parsed.errors()
            );

            // Keep `Option Explicit` contextual while proving that the same token
            // remains legal as a parameter and assignment target.
            let contextual = [
                "Option Explicit",
                "Sub Contextual(ByRef explicit As Long)",
                "    explicit = 1",
                "End Sub",
                "",
            ]
            .join(eol);
            let parsed_contextual = parse(&contextual);
            assert!(
                parsed_contextual.errors().is_empty(),
                "contextual `Explicit` parsing failed ({eol:?}): {:?}",
                parsed_contextual.errors()
            );

            // A multi-byte prefix distinguishes UTF-8 byte offsets from scalar
            // character counts. The retained diagnostic must point at the exact
            // unexpected `)` in the supplied LF or CRLF module text.
            let malformed = source.replacen("explicit(0) = 11", "explicit(0) = )", 1);
            let malformed = format!("' café{eol}{malformed}");
            let marker = "explicit(0) = )";
            let expected_offset = malformed.find(marker).expect("malformed marker")
                + marker.rfind(')').expect("unexpected token");
            let error = parse(&malformed)
                .errors()
                .iter()
                .find(|error| error.message == "expected expression after `=`")
                .cloned()
                .expect("expected expression diagnostic");

            assert_eq!(error.offset as usize, expected_offset, "EOL={eol:?}");
            assert_eq!(malformed.as_bytes()[error.offset as usize], b')');
        }
    }

    #[test]
    fn round_trip_simple_sub() {
        let src = "Sub Main()\r\n    Dim x As Long\r\nEnd Sub\r\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn round_trip_with_comments() {
        let src = "' Module comment\nSub Foo() ' inline\n    x = 1\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn round_trip_function_with_return_type() {
        let src =
            "Public Function GetValue(x As Long) As Double\n    GetValue = x * 1.5\nEnd Function\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn function_type_suffix_rejects_explicit_return_type() {
        let src = "Function alpha%() As Object\nalpha = Nothing\nEnd Function\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert_eq!(p.errors().len(), 1);
        assert_eq!(p.errors()[0].message, "expected end of statement");
        let func = p
            .syntax()
            .child_nodes()
            .into_iter()
            .find(|n| n.kind() == SyntaxKind::FunctionDecl)
            .expect("expected FunctionDecl");
        assert!(func.return_type().is_some(), "expected return type");
    }

    #[test]
    fn round_trip_if_block() {
        let src = "Sub Test()\nIf x > 0 Then\n    y = 1\nElseIf x < 0 Then\n    y = -1\nElse\n    y = 0\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn round_trip_for_loop() {
        let src = "Sub Test()\nFor i = 1 To 10\n    x = x + i\nNext i\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn round_trip_select_case() {
        let src = "Sub Test()\nSelect Case x\nCase 1\n    y = 1\nCase 2\n    y = 2\nCase Else\n    y = 0\nEnd Select\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn round_trip_do_loop() {
        let src = "Sub Test()\nDo While x > 0\n    x = x - 1\nLoop\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn round_trip_option_explicit() {
        let src = "Option Explicit\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    // ── Fully-structured CST: declarations & statements ─────

    /// Parse, assert lossless round-trip + no errors, return the tree's root text.
    fn parse_ok(src: &str) -> Parse {
        let p = parse(src);
        assert_eq!(p.syntax().text(), src, "round-trip");
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        p
    }

    fn in_sub(body: &str) -> String {
        format!("Sub T()\n{body}\nEnd Sub\n")
    }

    #[test]
    fn structures_dim_declarators() {
        let p = parse_ok(&in_sub(
            "Dim a As Long, b(1 To 10) As String, c As New Widget",
        ));
        assert_eq!(
            collect_nodes(&p.syntax(), SyntaxKind::VarDeclarator).len(),
            3
        );
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ArrayBounds));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::Bound));
    }

    #[test]
    fn structures_withevents_and_fixed_string_dim() {
        let p = parse_ok(&in_sub(
            "Dim WithEvents src As Widget\nDim buf As String * 20",
        ));
        assert_eq!(
            collect_nodes(&p.syntax(), SyntaxKind::VarDeclarator).len(),
            2
        );
    }

    #[test]
    fn structures_const_declarators() {
        let p = parse_ok("Public Const PI As Double = 3.14, N = 5\n");
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ConstStmt));
        assert_eq!(
            collect_nodes(&p.syntax(), SyntaxKind::VarDeclarator).len(),
            2
        );
    }

    #[test]
    fn structures_const_contextual_keyword_name() {
        let p = parse_ok("Const BASE = 5\nSub Main()\n    Dim x\n    x = BASE + 2\nEnd Sub\n");
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ConstStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::AssignStmt));
    }

    #[test]
    fn structures_declare() {
        let src = "Private Declare PtrSafe Function MB Lib \"user32\" Alias \"MessageBoxA\" (ByVal h As LongPtr) As Long\n";
        let p = parse_ok(src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::DeclareStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::LibClause));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::AliasClause));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ParamList));
    }

    #[test]
    fn structures_declare_function_type_suffix() {
        let src = "Private Declare PtrSafe Function Tick& Lib \"kernel32\" ()\n";
        let p = parse_ok(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::DeclareStmt));
    }

    #[test]
    fn a_declare_may_return_an_array() {
        let src = "Declare PtrSafe Function V Lib \"oleaut32\" Alias \"SafeArrayCreateVector\" (ByVal t As Long) As Byte()\nDeclare Sub Beep Lib \"kernel32\" ()\n";
        let p = parse_ok(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ArrayBounds));
    }

    #[test]
    fn a_procedure_may_be_named_property() {
        // `Property` starts a declaration only before Get, Let or Set.
        let src = "Public Property Get Property(ByVal n As Long) As Variant\n    Property = n\nEnd Property\nFunction F() As Long\n    F = Property(2)\nEnd Function\n";
        let p = parse_ok(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::AssignStmt));
    }

    #[test]
    fn structures_declare_continued_parameter_list_after_alias() {
        let src = "Private Declare PtrSafe Sub CopyMemory Lib \"kernel32\" Alias \"RtlMoveMemory\" _\n    (ByVal dest As LongPtr, ByVal src As LongPtr, ByVal size As Long)\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::DeclareStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ParamList));
    }

    #[test]
    fn structures_sub_continued_parameter_list_after_open_paren() {
        let src = "Public Sub RegisterConverter( _\n    Name As String, MediaType As String, Optional Instance As Object)\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::Param).len(), 3);
    }

    #[test]
    fn structures_keyword_identifiers_in_declaration_name_contexts() {
        let src = concat!(
            "Public Property Get Name() As String\n",
            "    Name = \"ok\"\n",
            "End Property\n",
            "Public Sub UseKeywords(Name As String, Print As Long)\n",
            "End Sub\n",
            "Type Rec\n",
            "    Name As String * 32\n",
            "    Print As Long\n",
            "End Type\n",
            "Public Enum Options\n",
            "    Name = 1\n",
            "    Print = 2\n",
            "End Enum\n",
        );
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::PropertyDecl));
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::Param).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::TypeField).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::EnumMember).len(), 2);
    }

    #[test]
    fn structures_type_block_fields() {
        let src = "Type Rec\n    Id As Long\n    Name As String * 32\n    Tags(1 To 3) As Integer\nEnd Type\n";
        let p = parse_ok(src);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::TypeField).len(), 3);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ArrayBounds));
    }

    #[test]
    fn structures_enum_members() {
        let src = "Public Enum Color\n    Red\n    Green = 5\n    Blue\nEnd Enum\n";
        let p = parse_ok(src);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::EnumMember).len(), 3);
    }

    #[test]
    fn structures_event_decl() {
        let p = parse_ok("Public Event Changed(ByVal n As Long)\n");
        assert!(has_node_kind(&p.syntax(), SyntaxKind::EventDecl));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ParamList));

        let p = parse_ok("Public Event [Exit]()\n");
        assert!(has_node_kind(&p.syntax(), SyntaxKind::EventDecl));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ParamList));
    }

    #[test]
    fn structures_option_and_attribute_and_implements() {
        assert!(has_node_kind(
            &parse_ok("Option Base 1\n").syntax(),
            SyntaxKind::OptionStmt
        ));
        assert!(has_node_kind(
            &parse_ok("Option Compare Text\n").syntax(),
            SyntaxKind::OptionStmt
        ));
        let attr = parse_ok("Attribute VB_Name = \"Mod1\"\n");
        assert!(has_node_kind(&attr.syntax(), SyntaxKind::AttributeStmt));
        assert!(has_node_kind(&attr.syntax(), SyntaxKind::LiteralExpr));
        let impl_ = parse_ok("Implements IShape\n");
        assert!(has_node_kind(&impl_.syntax(), SyntaxKind::ImplementsStmt));
        assert!(has_node_kind(&impl_.syntax(), SyntaxKind::TypeRef));
    }

    #[test]
    fn structures_error_control_and_jumps() {
        let p = parse_ok(&in_sub(
            "On Error GoTo Handler\nResume Next\nExit Sub\nHandler:\nResume\nGoTo Done\nDone:",
        ));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::OnErrorStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ResumeStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ExitStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::GoToStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::LabelRef));
        // On Error GoTo 0 keeps the `0` as a LabelRef too.
        let z = parse_ok(&in_sub("On Error GoTo 0"));
        assert!(has_node_kind(&z.syntax(), SyntaxKind::LabelRef));
    }

    #[test]
    fn error_keyword_can_be_function_expression() {
        let p = parse_ok(&in_sub(
            "s = Error(11)\nt = \"[\" & Error$() & \"]\"\nError 5",
        ));
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::AssignStmt).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::IndexExpr).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::ErrorStmt).len(), 1);
    }

    #[test]
    fn structures_erase_and_param_default() {
        let e = parse_ok(&in_sub("Erase a, b"));
        assert!(has_node_kind(&e.syntax(), SyntaxKind::EraseStmt));
        let d = parse_ok("Sub S(Optional x As Long = 5)\nEnd Sub\n");
        assert!(has_node_kind(&d.syntax(), SyntaxKind::ParamDefault));
        assert!(has_node_kind(&d.syntax(), SyntaxKind::LiteralExpr));
    }

    #[test]
    fn structures_file_open_close() {
        let p = parse_ok(&in_sub(
            "Open \"data.txt\" For Input As #1\nClose #1\nReset",
        ));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::OpenStmt));
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::CloseStmt).len(), 2); // Close + Reset
        assert!(has_node_kind(&p.syntax(), SyntaxKind::FileNumber));
    }

    #[test]
    fn a_name_and_colon_after_a_separator_is_a_statement_not_a_label() {
        let p = parse_ok(&in_sub(
            "Select Case 1\nCase 1: Randomize: x = 1\nCase 2: Randomize: x = 2\nEnd Select\nBeep: x = 3",
        ));
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::LabelStmt).len(), 1);
    }

    #[test]
    fn reset_before_a_colon_is_a_close_statement() {
        let p = parse_ok(&in_sub("Reset: Reset: x = 1"));
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::CloseStmt).len(), 2);
        assert!(!has_node_kind(&p.syntax(), SyntaxKind::LabelStmt));
        let label = parse_ok(&in_sub("Seek: x = 1\nGoTo Seek"));
        assert_eq!(
            collect_nodes(&label.syntax(), SyntaxKind::LabelStmt).len(),
            1
        );
    }

    #[test]
    fn structures_print_and_write() {
        let p = parse_ok(&in_sub("Print #1, x; y\nWrite #2, a, b"));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::PrintStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::WriteStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::PrintItemList));
        assert!(collect_nodes(&p.syntax(), SyntaxKind::PrintItem).len() >= 4);
        // `Print x` (no #) stays a console call statement.
        let console = parse_ok(&in_sub("Print x"));
        assert!(!has_node_kind(&console.syntax(), SyntaxKind::PrintStmt));
        assert!(has_node_kind(&console.syntax(), SyntaxKind::CallStmt));
    }

    #[test]
    fn structures_input_get_put_seek_width_name_lock() {
        let p = parse_ok(&in_sub(
            "Input #1, x, y\nLine Input #1, s\nGet #1, , rec\nPut #1, 5, rec\nSeek #1, 10\nWidth #1, 80\nName \"a\" As \"b\"\nLock #1, 1 To 5\nUnlock #1",
        ));
        for kind in [
            SyntaxKind::InputStmt,
            SyntaxKind::LineInputStmt,
            SyntaxKind::GetStmt,
            SyntaxKind::PutStmt,
            SyntaxKind::SeekStmt,
            SyntaxKind::WidthStmt,
            SyntaxKind::NameStmt,
        ] {
            assert!(has_node_kind(&p.syntax(), kind), "expected {kind:?}");
        }
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::LockStmt).len(), 2); // Lock + Unlock
    }

    #[test]
    fn file_io_contextual_keywords_disambiguate() {
        // Statement form → file statement.
        assert!(has_node_kind(
            &parse_ok(&in_sub("Put #1, , d")).syntax(),
            SyntaxKind::PutStmt
        ));
        assert!(has_node_kind(
            &parse_ok(&in_sub("Width #1, 80")).syntax(),
            SyntaxKind::WidthStmt
        ));
        // Identifier form → assignment / expression, NOT a file statement.
        let assign = parse_ok(&in_sub("Width = 80"));
        assert!(!has_node_kind(&assign.syntax(), SyntaxKind::WidthStmt));
        assert!(has_node_kind(&assign.syntax(), SyntaxKind::AssignStmt));
        let call = parse_ok(&in_sub("x = Seek(f)"));
        assert!(!has_node_kind(&call.syntax(), SyntaxKind::SeekStmt));
        assert!(has_node_kind(&call.syntax(), SyntaxKind::AssignStmt));
    }

    #[test]
    fn call_before_colon_does_not_consume_following_assignment() {
        let source = in_sub("Err.Clear: result = Empty");
        let parsed = parse_ok(&source);
        assert!(has_node_kind(&parsed.syntax(), SyntaxKind::CallStmt));
        assert!(has_node_kind(&parsed.syntax(), SyntaxKind::AssignStmt));
        assert_eq!(parsed.syntax().text(), source);
    }

    #[test]
    fn round_trip_property() {
        let src = "Public Property Get Value() As Long\n    Value = mValue\nEnd Property\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn round_trip_exported_attribute_lines() {
        let src = "Attribute VB_Name = \"Module1\"\nAttribute VB_Description = \"demo\"\nSub T()\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        let attrs = collect_nodes(&p.syntax(), SyntaxKind::AttributeStmt);
        assert_eq!(
            attrs.len(),
            2,
            "expected exported attributes, got {:?}",
            attrs
        );
    }

    #[test]
    fn error_recovery_produces_tree() {
        let src = ")\n";
        let p = parse(src);
        // Tree is still lossless even with errors
        assert_eq!(p.syntax().text(), src);
        assert!(!p.errors().is_empty(), "expected parse errors");
        assert!(
            has_node_kind(&p.syntax(), SyntaxKind::ErrorNode),
            "expected explicit ErrorNode in recovered tree"
        );
    }

    #[test]
    fn parenthesized_expression_stops_at_a_logical_line_end() {
        let source = "Sub Example()\r\n    result = (2 + 3\r\nEnd Sub\r\n";
        let parsed = parse(source);
        assert_eq!(parsed.syntax().text(), source);
        assert_eq!(parsed.errors().len(), 1, "{:?}", parsed.errors());
        assert_eq!(
            parsed.errors()[0].offset,
            source.find("\r\nEnd Sub").unwrap() as u32
        );
        assert_eq!(parsed.errors()[0].message, "expected `)`");

        parse_ok("Sub Example()\r\n    result = (2 + _\r\n        3)\r\nEnd Sub\r\n");
        let uncontinued = parse("Sub Example()\r\n    result = (2 +\r\n        3)\r\nEnd Sub\r\n");
        assert!(!uncontinued.errors().is_empty());
    }

    #[test]
    fn incomplete_assignment_reports_error_node_without_losing_text() {
        let src = "Sub T()\n    x = \nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert_eq!(p.errors().len(), 1);
        assert_eq!(p.errors()[0].message, "expected expression after `=`");
        assert!(
            has_node_kind(&p.syntax(), SyntaxKind::ErrorNode),
            "expected zero-width ErrorNode for missing RHS"
        );
    }

    #[test]
    fn incomplete_set_assignment_reports_error_node_without_losing_text() {
        let src = "Sub T()\n    Set x = \nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert_eq!(p.errors().len(), 1);
        assert_eq!(p.errors()[0].message, "expected expression after `=`");
        assert!(
            has_node_kind(&p.syntax(), SyntaxKind::ErrorNode),
            "expected zero-width ErrorNode for missing Set RHS"
        );
    }

    #[test]
    fn lset_rset_statements_are_structured_assignments() {
        let p = parse_ok(&in_sub("LSet s = \"ab\": RSet t = \"cd\""));
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::LSetStmt).len(), 1);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::RSetStmt).len(), 1);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::AssignStmt).len(), 0);
    }

    #[test]
    fn step_can_name_a_variable_with_a_for_step_clause() {
        let parse = parse_ok(&in_sub(
            "Dim Step As Long\n    Step = 2\n    For i = 1 To 3 Step Step\n        Debug.Print Step\n    Next",
        ));
        let root = parse.syntax();
        assert_eq!(collect_nodes(&root, SyntaxKind::AssignStmt).len(), 1);
        let body = root
            .child_node(SyntaxKind::SubDecl)
            .unwrap()
            .body_block()
            .unwrap();
        let for_stmt = body.child_node(SyntaxKind::ForStmt).unwrap();
        assert_eq!(for_stmt.for_step().unwrap().text().trim(), "Step");
    }

    #[test]
    fn incomplete_block_edits_report_stable_recovery_diagnostics() {
        let cases = [
            (
                "if",
                "Sub T()\nIf x Then\n    y = 1\nEnd Sub\n",
                "Block If without End If",
            ),
            (
                "for",
                "Sub T()\nFor i = 1 To 3\n    y = i\nEnd Sub\n",
                "expected `Next`",
            ),
            (
                "do",
                "Sub T()\nDo While x\n    x = x - 1\nEnd Sub\n",
                "expected `Loop`",
            ),
            (
                "with",
                "Sub T()\nWith obj\n    .Value = 1\nEnd Sub\n",
                "Expected End With",
            ),
        ];

        for (label, src, expected) in cases {
            let p = parse(src);
            assert_eq!(
                p.syntax().text(),
                src,
                "{label}: source must remain lossless"
            );
            assert!(
                p.errors().iter().any(|error| error.message == expected),
                "{label}: expected diagnostic {expected:?}, got {:?}",
                p.errors()
            );
        }
    }

    #[test]
    fn node_kinds_correct() {
        let src = "Sub Foo()\nEnd Sub\n";
        let p = parse(src);
        let root = p.syntax();
        assert_eq!(root.kind(), SyntaxKind::SourceFile);

        let nodes = root.child_nodes();
        assert!(
            nodes.iter().any(|n| n.kind() == SyntaxKind::SubDecl),
            "expected SubDecl node, got: {:?}",
            nodes.iter().map(|n| n.kind()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn function_node_has_param_list() {
        let src = "Function Add(a As Long, b As Long) As Long\n    Add = a + b\nEnd Function\n";
        let p = parse(src);
        let root = p.syntax();
        let func = root
            .child_nodes()
            .into_iter()
            .find(|n| n.kind() == SyntaxKind::FunctionDecl)
            .expect("expected FunctionDecl");

        let has_params = func
            .child_nodes()
            .iter()
            .any(|n| n.kind() == SyntaxKind::ParamList);
        assert!(has_params, "expected ParamList in FunctionDecl");
    }

    #[test]
    fn parameter_list_requires_its_closing_parenthesis() {
        for source in ["Function Broken(\n", "Sub Broken(value As Long\nEnd Sub\n"] {
            assert!(
                !parse(source).errors().is_empty(),
                "accepted malformed declaration: {source}"
            );
        }
    }

    #[test]
    fn green_root_clone_preserves_shared_identity() {
        let src = "Sub T()\n    x = 1\nEnd Sub\n";
        let p = parse(src);
        let cloned = Arc::clone(p.green());
        assert!(Arc::ptr_eq(p.green(), &cloned));
        assert_eq!(cloned.width(), src.len() as u32);
    }

    #[test]
    fn red_tree_nested_token_offsets_cover_source_ranges() {
        let src = "Sub T()\n    x = a + b\nEnd Sub\n";
        let p = parse(src);
        let mut tokens = Vec::new();
        collect_tokens_recursive(&p.syntax(), &mut tokens);

        assert_eq!(p.syntax().text_range(), (0, src.len() as u32));
        assert_eq!(p.syntax().width(), src.len() as u32);
        assert!(
            tokens
                .iter()
                .any(|t| t.text == "a" && t.offset == src.find('a').unwrap() as u32),
            "expected token `a` at its source byte offset: {:?}",
            tokens
        );
        assert!(
            tokens.iter().any(|t| t.kind == SyntaxKind::Newline),
            "expected newline trivia token to be traversable"
        );
    }

    #[test]
    fn round_trip_all_statement_kinds() {
        let src = concat!(
            "Option Explicit\n",
            "Dim x As Long\n",
            "Const C = 42\n",
            "Sub Test()\n",
            "    Set obj = Nothing\n",
            "    Let y = 1\n",
            "    Call DoStuff\n",
            "    On Error GoTo ErrHandler\n",
            "    Resume Next\n",
            "    ReDim arr(10)\n",
            "    Erase arr\n",
            "    Exit Sub\n",
            "    GoTo Label1\n",
            "    GoSub Label2\n",
            "    Return\n",
            "    RaiseEvent MyEvent\n",
            "End Sub\n",
        );
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn round_trip_inline_statement_separators() {
        let src = "Sub T()\n    x = 1: y = 2: RaiseEvent Tick\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        let assigns = collect_nodes(&p.syntax(), SyntaxKind::AssignStmt);
        assert_eq!(
            assigns.len(),
            2,
            "expected two assignments, got {:?}",
            assigns
        );
        assert!(has_node_kind(&p.syntax(), SyntaxKind::RaiseEventStmt));
    }

    #[test]
    fn round_trip_inline_statement_separators_allow_empty_segments() {
        let src = "Sub T()\n    : x = 1:: Set cache = New Dictionary: Exit Sub:\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::AssignStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::SetStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ExitStmt));
    }

    #[test]
    fn round_trip_inline_on_error_and_resume() {
        let src = "Sub T()\n    On Error Resume Next: Resume Next\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::OnErrorStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ResumeStmt));
    }

    #[test]
    fn parses_identifier_and_numeric_labels() {
        let src = "Sub T()\nGoTo done\ndone:\nGoTo 100\n100:\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::LabelStmt).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::GoToStmt).len(), 2);
    }

    #[test]
    fn parses_colonless_line_number_labels_with_statement_body() {
        let src = "Sub T()\nGoTo 200\n100 x = 1\n200 x = 5\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::LabelStmt).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::AssignStmt).len(), 2);
    }

    #[test]
    fn parses_contextual_keyword_labels() {
        let src = "Sub T()\nGoTo Name\nName:\nGoTo Print\nPrint:\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::LabelStmt).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::GoToStmt).len(), 2);
    }

    #[test]
    fn parses_error_as_a_label_and_on_local_error() {
        let src = "Sub T()\nOn Error GoTo error:\nOn Local Error GoTo Error\nOn Local Error Resume Next\nError 5\nerror:\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::LabelStmt).len(), 1);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::LabelRef).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::OnErrorStmt).len(), 3);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::ErrorStmt).len(), 1);
    }

    #[test]
    fn parses_input_function_file_markers_only_in_file_number_arguments() {
        for expression in [
            "Input(2, #f)",
            "Input$(2, #f)",
            "Input(FileNumber:=#f, Number:=2)",
            "InputB(2, #f)",
            "InputB$(2, #f)",
            "InputB(FileNumber:=#f, Number:=2)",
        ] {
            let src = format!("Sub T()\nx = {expression}\nEnd Sub\n");
            let p = parse(&src);
            assert!(p.errors().is_empty(), "{expression}: {:?}", p.errors());
            assert_eq!(p.syntax().text(), src);
        }
        let p = parse("Sub T()\nx = Other(2, #f)\nEnd Sub\n");
        assert!(!p.errors().is_empty());
    }

    #[test]
    fn parses_keyword_named_arguments() {
        let src = "Sub T()\n    Configure Name:=\"api\", Print:=1\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ArgList));
    }

    /// dc-utbqp: macro-recorder lines Excel compiles; `Type:=` (and `Replace:=`) after a member
    /// call without parentheses (corpus 27c3e1cd, 5be7af24, 08b6e7a5, 8839057408891300,
    /// a4ea638a and others).
    #[test]
    fn parses_type_named_argument_after_a_bare_member_call() {
        for line in [
            "ActiveChart.ApplyDataLabels Type:=xlDataLabelsShowNone, LegendKey:=False",
            "fill_range.DataSeries Type:=xlAutoFill",
            "wb.ExportAsFixedFormat Type:=xlTypePDF, Filename:=\"a.pdf\"",
            "Selection.FormatConditions.Add Type:=xlCellValue, Operator:=xlEqual, _\n        Formula1:=\"=1\"",
            "cell.Offset(0, 1).Validation.Add Type:=xlValidateList, Formula1:=\"a,b\"",
            "With x\n    .ApplyDataLabels Type:=xlDataLabelsShowNone\n    .Add Type:=1, AlertStyle:=2\nEnd With",
            "ws.Range(\"A1\").Select Replace:=False",
            "Sheets(\"a\").Select Replace:=False",
            "PrintOut Type:=1",
        ] {
            let src = format!("Sub T()\n    {line}\nEnd Sub\n");
            let p = parse(&src);
            assert_eq!(p.syntax().text(), src.as_str());
            assert!(p.errors().is_empty(), "{line}: {:?}", p.errors());
        }
    }

    /// dc-jdsp6: an assignment whose target continues across ` _` onto `.Member` is an
    /// assignment (corpus 27c3e1cddb462c8a: `wksCur.Range(..) _` / `.Font.Strikethrough = True`),
    /// as the continued member already is in a call statement and in an expression.
    #[test]
    fn a_continued_member_target_is_an_assignment() {
        for line in [
            "Range(\"A1\") _\n        .Font.Bold = True",
            "Range(\"A1\") _\n        .Value = 1",
            "wksCur.Range(wksCur.Cells(rowCur, colID), _\n            wksCur.Cells(rowCur, colName)) _\n            .Font.Strikethrough = True",
            "With Range(\"A1\")\n        .Font _\n            .Bold = True\n    End With",
        ] {
            let src = format!("Sub T()\n    {line}\nEnd Sub\n");
            let p = parse(&src);
            assert_eq!(p.syntax().text(), src.as_str());
            assert!(p.errors().is_empty(), "{line}: {:?}", p.errors());
            let assigns = collect_nodes(&p.syntax(), SyntaxKind::AssignStmt);
            assert_eq!(assigns.len(), 1, "{line}");
            assert!(
                collect_nodes(&p.syntax(), SyntaxKind::CallStmt).is_empty(),
                "{line}"
            );
        }
        // A call statement keeps its continued member, and a value its own.
        for (line, kind) in [
            ("Range(\"A1\") _\n        .Select", SyntaxKind::CallStmt),
            ("x = Range(\"A1\") _\n        .Row", SyntaxKind::AssignStmt),
        ] {
            let src = format!("Sub T()\n    {line}\nEnd Sub\n");
            let p = parse(&src);
            assert!(p.errors().is_empty(), "{line}: {:?}", p.errors());
            assert_eq!(collect_nodes(&p.syntax(), kind).len(), 1, "{line}");
        }
    }

    /// dc-jdsp6: `Global` declares module-level public variables and constants in a
    /// standard module ([MS-VBAL] 5.2.3.1 global-variable-declaration, 5.2.3.2
    /// public-const-declaration); corpus 075ab7f7845fe242 `Global CAMPO(1 To 82) As Object`.
    #[test]
    fn global_declares_module_variables_and_constants() {
        let src = "Global CAMPO(1 To 82) As Object\nGlobal USUARIO As String\nglobal a, b As Long\nGlobal Const K = 1\n\nSub T()\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "{:?}", p.errors());
        let dims = collect_nodes(&p.syntax(), SyntaxKind::DimStmt);
        assert_eq!(dims.len(), 3);
        assert_eq!(
            collect_nodes(&p.syntax(), SyntaxKind::VarDeclarator).len(),
            5
        );
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::ConstStmt).len(), 1);
        assert!(collect_nodes(&p.syntax(), SyntaxKind::CallStmt).is_empty());
    }

    /// dc-64fro: `Global` before `Type`, `Enum`, `Sub`, `Function`, `Property` and `Declare`
    /// ([MS-VBAL] 5.2.3.3, 5.2.3.4, 5.3.1). Excel's VBE (vbe2, 16.0.20625) compiles each and
    /// drops the `Global` when the line is entered, so the declaration is the bare one: its
    /// name is the name after the keyword, and `Global` is a modifier token, not a name.
    #[test]
    fn global_leads_types_enums_procedures_and_declares() {
        for (src, kind, name) in [
            (
                "Global Type GT\n    a As Long\nEnd Type\n",
                SyntaxKind::TypeBlock,
                "GT",
            ),
            (
                "Global Enum GE\n    ge1\nEnd Enum\n",
                SyntaxKind::EnumBlock,
                "GE",
            ),
            ("Global Sub GS()\nEnd Sub\n", SyntaxKind::SubDecl, "GS"),
            (
                "Global Function GF() As Long\nEnd Function\n",
                SyntaxKind::FunctionDecl,
                "GF",
            ),
            (
                "Global Property Get GP() As Long\nEnd Property\n",
                SyntaxKind::PropertyDecl,
                "GP",
            ),
            (
                "Global Declare PtrSafe Function GetTickCount Lib \"kernel32\" () As Long\n",
                SyntaxKind::DeclareStmt,
                "GetTickCount",
            ),
        ] {
            let p = parse(src);
            assert_eq!(p.syntax().text(), src);
            assert!(p.errors().is_empty(), "{src}: {:?}", p.errors());
            assert_eq!(collect_nodes(&p.syntax(), kind).len(), 1, "{src}");
            let root = p.syntax();
            let node = root
                .child_nodes()
                .into_iter()
                .find(|n| n.kind() == kind)
                .expect("a module-level declaration");
            let tokens = node.child_tokens();
            assert_eq!(tokens[0].kind, SyntaxKind::KwGlobal, "{src}");
            assert_eq!(
                tokens
                    .iter()
                    .filter(|t| t.kind == SyntaxKind::Ident)
                    .map(|t| t.text)
                    .find(|t| *t != "PtrSafe"),
                Some(name),
                "{src}"
            );
        }
        // `Global` stays a name elsewhere: `RegExp.Global`, a variable called Global.
        let src = "Sub T()\n    re.Global = True\n    Global = 1\nEnd Sub\n";
        let p = parse(src);
        assert!(p.errors().is_empty(), "{:?}", p.errors());
        fn has_global(node: &crate::red::SyntaxNode<'_>) -> bool {
            node.child_tokens()
                .iter()
                .any(|t| t.kind == SyntaxKind::KwGlobal)
                || node.child_nodes().iter().any(has_global)
        }
        assert!(!has_global(&p.syntax()));
    }

    /// dc-f9ua5: the macro recorder splits `Sheets(..) _` / `.Select Replace:=False`; the
    /// continuation keeps `.Select` a member of the callee, not a With-member argument.
    #[test]
    fn a_line_continuation_before_a_member_keeps_it_a_member_access() {
        fn arg_lists(node: &crate::red::SyntaxNode<'_>, out: &mut Vec<String>) {
            if node.kind() == SyntaxKind::ArgList {
                out.push(node.text().trim().to_string());
            }
            for child in node.child_nodes().iter() {
                arg_lists(child, out);
            }
        }
        for (line, args) in [
            (
                "Sheets(Array(\"a\", \"b\")) _\n        .Select Replace:=False",
                "Replace:=False",
            ),
            (
                "ActiveSheet _\n        .Select Replace:=False",
                "Replace:=False",
            ),
            (
                "Range(\"A1\") _\n        .Copy Destination:=Range(\"B1\")",
                "Destination:=Range(\"B1\")",
            ),
        ] {
            let src = format!("Sub T()\n    {line}\nEnd Sub\n");
            let p = parse(&src);
            assert_eq!(p.syntax().text(), src.as_str());
            assert!(p.errors().is_empty(), "{line}: {:?}", p.errors());
            let mut lists = Vec::new();
            arg_lists(&p.syntax(), &mut lists);
            assert!(lists.iter().any(|l| l == args), "{line}: {lists:?}");
            assert!(
                !lists.iter().any(|l| l.starts_with('.')),
                "{line}: {lists:?}"
            );
        }
        // Without a continuation, white space before `.` still passes a With member.
        let src = "Sub T()\n    With x\n        Zero .pass\n    End With\nEnd Sub\n";
        let p = parse(src);
        assert!(p.errors().is_empty(), "{:?}", p.errors());
        let mut lists = Vec::new();
        arg_lists(&p.syntax(), &mut lists);
        assert_eq!(lists, [".pass"]);
        // `Debug.Print` too: its output list items are the With members (dc-kp82z).
        let src = "Sub T()\n    With x\n        Debug.Print .Name; .Age\n    End With\nEnd Sub\n";
        let p = parse(src);
        assert!(p.errors().is_empty(), "{:?}", p.errors());
        fn print_items(node: &crate::red::SyntaxNode<'_>, out: &mut Vec<String>) {
            if node.kind() == SyntaxKind::PrintItem {
                out.push(node.text().trim().to_string());
            }
            for child in node.child_nodes().iter() {
                print_items(child, out);
            }
        }
        let mut items = Vec::new();
        print_items(&p.syntax(), &mut items);
        assert_eq!(items, [".Name", ".Age"]);
    }

    /// dc-f9ua5: declarations joined by `:` in the declarations section (corpus 3fbf7778).
    #[test]
    fn module_level_declarations_joined_by_colons_parse() {
        let src = "Public A As String: Public B As String: Public C As String\nPublic D As String: Public E As String\nDim F As Long: Private Const G = 1\n\nSub T()\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "{:?}", p.errors());
    }

    #[test]
    fn parses_raise_event_arguments() {
        let src = "Sub Main()\nRaiseEvent Tick(1)\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::RaiseEventStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ArgList));
    }

    #[test]
    fn parses_redim_runtime_bound_expression() {
        let src = "Sub Main()\nReDim Preserve buf(length - 1)\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ReDimStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ArrayBounds));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::Bound));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::BinaryExpr));
    }

    #[test]
    fn parses_redim_explicit_lower_bound_expression() {
        let src = "Sub Main()\nReDim buf(1 To length - 1, 0 To cols - 1)\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ReDimStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ArrayBounds));
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::Bound).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr).len(), 2);
    }

    #[test]
    fn parses_redim_member_target_bounds() {
        let src = "Sub Main()\nReDim r.Scores(2)\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        let redim = collect_nodes(&p.syntax(), SyntaxKind::ReDimStmt);
        assert_eq!(redim.len(), 1);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ArrayBounds));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::LiteralExpr));
    }

    #[test]
    fn round_trip_with_stmt() {
        let src = "Sub Test()\nWith obj\n    .Value = 1\nEnd With\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn parses_type_block_field_declaration_shapes_losslessly() {
        let src = "Type Inner\nX As Long\nEnd Type\nType Record\nName As String * 5\nScores(1 To 2) As Long\nInner As Inner\nEnd Type\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::TypeBlock).len(), 2);
    }

    // ── Expression parser tests ─────────────────────────────

    /// Collect all descendant nodes of the given kind.
    fn collect_nodes(node: &crate::red::SyntaxNode<'_>, kind: SyntaxKind) -> Vec<String> {
        let mut result = Vec::new();
        collect_nodes_recursive(node, kind, &mut result);
        result
    }

    fn collect_nodes_recursive(
        node: &crate::red::SyntaxNode<'_>,
        kind: SyntaxKind,
        result: &mut Vec<String>,
    ) {
        if node.kind() == kind {
            result.push(node.text());
        }
        for child in node.child_nodes() {
            collect_nodes_recursive(&child, kind, result);
        }
    }

    fn collect_tokens_recursive<'a>(
        node: &crate::red::SyntaxNode<'a>,
        result: &mut Vec<crate::red::SyntaxToken<'a>>,
    ) {
        result.extend(node.child_tokens());
        for child in node.child_nodes() {
            collect_tokens_recursive(&child, result);
        }
    }

    /// Check that a specific node kind exists in the tree.
    fn has_node_kind(node: &crate::red::SyntaxNode<'_>, kind: SyntaxKind) -> bool {
        if node.kind() == kind {
            return true;
        }
        node.child_nodes().iter().any(|c| has_node_kind(c, kind))
    }

    #[test]
    fn expr_operator_precedence() {
        // a + b * c → BinaryExpr(a, +, BinaryExpr(b, *, c))
        let src = "Sub T()\n    x = a + b * c\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);

        let binaries = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr);
        assert!(
            binaries.len() >= 2,
            "expected nested BinaryExpr, got {:?}",
            binaries
        );
        // The outer binary should be addition
        assert!(
            binaries.iter().any(|s| s.contains('+')),
            "expected + binary: {:?}",
            binaries
        );
        assert!(
            binaries.iter().any(|s| s.contains('*')),
            "expected * binary: {:?}",
            binaries
        );
    }

    #[test]
    fn expr_left_assoc_power() {
        // Excel VBA: 2 ^ 3 ^ 4 → BinaryExpr(BinaryExpr(2, ^, 3), ^, 4)
        let src = "Sub T()\n    x = 2 ^ 3 ^ 4\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);

        let binaries = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr);
        assert!(
            binaries.len() >= 2,
            "expected nested ^ exprs, got {:?}",
            binaries
        );
        assert!(
            binaries.iter().any(|s| s.trim() == "2 ^ 3"),
            "expected left-associative power LHS, got {:?}",
            binaries
        );
    }

    #[test]
    fn expr_left_assoc_power_chains_and_unary() {
        // 4-term chain: (((2 ^ 3) ^ 2) ^ 2)
        let src = "Sub T()\n    x = 2 ^ 3 ^ 2 ^ 2\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let binaries: Vec<String> = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr)
            .into_iter()
            .map(|s| s.trim().to_string())
            .collect();
        assert_eq!(binaries, vec!["2 ^ 3 ^ 2 ^ 2", "2 ^ 3 ^ 2", "2 ^ 3"]);

        // Leading unary minus applies after the full left-associative chain: -((2 ^ 3) ^ 2)
        let src = "Sub T()\n    x = -2 ^ 3 ^ 2\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let unaries: Vec<String> = collect_nodes(&p.syntax(), SyntaxKind::UnaryExpr)
            .into_iter()
            .map(|s| s.trim().to_string())
            .collect();
        let binaries: Vec<String> = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr)
            .into_iter()
            .map(|s| s.trim().to_string())
            .collect();
        assert_eq!(unaries, vec!["-2 ^ 3 ^ 2"]);
        assert_eq!(binaries, vec!["2 ^ 3 ^ 2", "2 ^ 3"]);

        // Trailing unary minus binds to the final exponent: (2 ^ 3) ^ (-2)
        let src = "Sub T()\n    x = 2 ^ 3 ^ -2\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let unaries: Vec<String> = collect_nodes(&p.syntax(), SyntaxKind::UnaryExpr)
            .into_iter()
            .map(|s| s.trim().to_string())
            .collect();
        let binaries: Vec<String> = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr)
            .into_iter()
            .map(|s| s.trim().to_string())
            .collect();
        assert_eq!(unaries, vec!["-2"]);
        assert_eq!(binaries, vec!["2 ^ 3 ^ -2", "2 ^ 3"]);

        // Parentheses override left-associativity: 2 ^ (3 ^ 2)
        let src = "Sub T()\n    x = 2 ^ (3 ^ 2)\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let binaries: Vec<String> = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr)
            .into_iter()
            .map(|s| s.trim().to_string())
            .collect();
        assert_eq!(binaries, vec!["2 ^ (3 ^ 2)", "3 ^ 2"]);

        // Identifier chain without spaces: ((y ^ z) ^ w)
        let src = "Sub T()\n    x = y^z^w\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let binaries: Vec<String> = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr)
            .into_iter()
            .map(|s| s.trim().to_string())
            .collect();
        assert_eq!(binaries, vec!["y^z^w", "y^z"]);
    }

    #[test]
    fn expr_unary_not() {
        let src = "Sub T()\nIf Not x And y Then\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(
            has_node_kind(&p.syntax(), SyntaxKind::UnaryExpr),
            "expected UnaryExpr for Not"
        );
        assert!(
            has_node_kind(&p.syntax(), SyntaxKind::BinaryExpr),
            "expected BinaryExpr for And"
        );
    }

    #[test]
    fn expr_member_chaining() {
        let src = "Sub T()\n    x = a.b.c\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let members = collect_nodes(&p.syntax(), SyntaxKind::MemberExpr);
        assert!(
            members.len() >= 2,
            "expected chained MemberExpr, got {:?}",
            members
        );
    }

    #[test]
    fn expr_call_index() {
        let src = "Sub T()\n    x = f(a, b)\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(
            has_node_kind(&p.syntax(), SyntaxKind::IndexExpr),
            "expected IndexExpr for f(a,b)"
        );
        assert!(
            has_node_kind(&p.syntax(), SyntaxKind::ArgList),
            "expected ArgList"
        );
    }

    #[test]
    fn expr_mixed_postfix() {
        let src = "Sub T()\n    x = obj.Method(a).Prop\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::MemberExpr));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::IndexExpr));
    }

    #[test]
    fn expr_bang_index_and_member_postfix_chain() {
        let src = "Sub T()\n    x = obj!Field(0).Value\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        let members = collect_nodes(&p.syntax(), SyntaxKind::MemberExpr);
        assert!(
            members.iter().any(|s| s.contains("obj!Field")),
            "expected bang member, got {:?}",
            members
        );
        assert!(has_node_kind(&p.syntax(), SyntaxKind::IndexExpr));
    }

    #[test]
    fn expr_dot_bracketed_member_name() {
        let src = "Sub T()\n    Set x = items.[_NewEnum]\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        let members = collect_nodes(&p.syntax(), SyntaxKind::MemberExpr);
        assert!(
            members.iter().any(|s| s.contains("items.[_NewEnum]")),
            "expected bracketed member, got {:?}",
            members
        );
    }

    #[test]
    fn expr_keyword_colliding_callee_with_type_suffix() {
        let src = "Sub T()\n    Name$ 1\n    x = Name$(1).Value\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::CallStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::IndexExpr));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::MemberExpr));
    }

    #[test]
    fn expr_explicit_and_implicit_statement_call_forms() {
        let src = "Sub T()\n    Call obj.Method(1, 2)\n    obj.Method 1, 2\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        let calls = collect_nodes(&p.syntax(), SyntaxKind::CallStmt);
        assert!(
            calls.len() >= 2,
            "expected both call forms, got {:?}",
            calls
        );
        assert!(has_node_kind(&p.syntax(), SyntaxKind::MemberExpr));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ArgList));
    }

    #[test]
    fn expr_parens() {
        let src = "Sub T()\n    x = (a + b) * c\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ParenExpr));
    }

    #[test]
    fn expr_new() {
        let src = "Sub T()\n    Set x = New Collection\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::NewExpr));
    }

    #[test]
    fn expr_with_dot_assign() {
        let src = "Sub T()\nWith obj\n    .Value = 1\nEnd With\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::MemberExpr));
    }

    #[test]
    fn expr_stop_at_then() {
        let src = "Sub T()\nIf x + 1 Then\n    y = 1\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::BinaryExpr));
    }

    #[test]
    fn single_line_if_accepts_colon_after_then() {
        let src = "Sub T()\nIf Len(s) > 0 Then: s = s & \"&\"\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::IfStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::AssignStmt));
    }

    #[test]
    fn single_line_if_calls_before_an_else_that_assigns() {
        for call in ["Note", "Err.Clear", "a = 1: Err.Clear", "Note 1, b"] {
            let src = format!("Sub T()\nIf ready Then {call} Else b = 2\nEnd Sub\n");
            let p = parse(&src);
            assert_eq!(p.syntax().text(), src);
            assert!(p.errors().is_empty(), "{call}: {:?}", p.errors());
            let calls = collect_nodes(&p.syntax(), SyntaxKind::CallStmt).len();
            assert_eq!(calls, 1, "{call}");
        }
    }

    #[test]
    fn a_member_named_else_is_assigned() {
        for line in ["!Else = 6", "If ready Then !Else = 5 Else !Then = 6"] {
            let src = format!("Sub T()\nWith bag\n{line}\nEnd With\nEnd Sub\n");
            let p = parse(&src);
            assert!(p.errors().is_empty(), "{line}: {:?}", p.errors());
        }
    }

    #[test]
    fn single_line_if_accepts_same_line_else_and_empty_segments() {
        let src = "Sub T()\nIf ready Then:: On Error Resume Next: Set cache = New Dictionary Else: Exit Sub\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::IfStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ElseClause));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::OnErrorStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::SetStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ExitStmt));
    }

    #[test]
    fn nested_single_line_if_with_else_stays_inside_multiline_branch() {
        let src = "Sub T()\nIf outer Then\n    If inner Then: a = 1 Else: a = 2\nElse\n    a = 3\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::IfStmt).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::ElseClause).len(), 2);
    }

    #[test]
    fn multiline_if_accepts_inline_statements_after_elseif_and_else_colons() {
        let src = "Sub T()\nIf a Then\n    x = 1\nElseIf b Then: x = 2: y = 3\nElse: x = 4\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ElseIfClause));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ElseClause));
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::AssignStmt).len(), 4);
    }

    #[test]
    fn multiline_if_accepts_call_condition_with_else() {
        let src = "Sub T()\nIf InStr(parts(1), \"Z\") Then\n    value = 1\nElse\n    value = 2\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::IfStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ElseClause));
    }

    #[test]
    fn multiline_if_branch_accepts_nested_call_assignment_before_else() {
        let src = "Sub T()\nIf InStr(parts(1), \"Z\") Then\n    timeParts = Split(Replace(parts(1), \"Z\", \"\"), \":\")\nElse\n    value = 2\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::IfStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ElseClause));
    }

    #[test]
    fn multiline_if_branch_accepts_qualified_nested_call_assignment_before_else() {
        let src = "Sub T()\nIf VBA.InStr(parts(1), \"Z\") Then\n    timeParts = VBA.Split(VBA.Replace(parts(1), \"Z\", \"\"), \":\")\nElse\n    value = 2\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::IfStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ElseClause));
    }

    #[test]
    fn an_if_within_an_if_on_one_line_has_its_own_else() {
        for (line, clauses) in [
            ("If a Then If b Then c = 1 Else c = 2 Else c = 3", 2),
            (
                "If a Then If b Then If q Then c = 1 Else c = 2 Else c = 3 Else c = 4: d = 1",
                3,
            ),
            ("If a Then If b Then c = 1 Else c = 2", 1),
        ] {
            let source = format!("Sub T()\n{line}\nEnd Sub\n");
            let p = parse(&source);
            assert_eq!(p.syntax().text(), source);
            assert!(p.errors().is_empty(), "{line}: {:?}", p.errors());
            assert_eq!(
                collect_nodes(&p.syntax(), SyntaxKind::ElseClause).len(),
                clauses,
                "{line}"
            );
        }
        assert!(
            !parse("Sub T()\nIf a Then c = 1 Else c = 2 Else c = 3\nEnd Sub\n")
                .errors()
                .is_empty()
        );
    }

    #[test]
    fn a_path_in_parentheses_and_a_member_named_close_with_a_comparison() {
        let source = "Sub T()\nOpen (a & b) For Output As f\nbook.Close changed = False\nbook.Close = 1\nOpen(1) = 2\nEnd Sub\n";
        let p = parse(source);
        assert!(p.errors().is_empty(), "{:?}", p.errors());
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::OpenStmt).len(), 1);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::CallStmt).len(), 1);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::AssignStmt).len(), 2);
    }

    #[test]
    fn single_line_if_before_enclosing_else_does_not_steal_else() {
        let src = "Sub T()\nIf offsetIndex > 0 Then\n    Select Case UBound(offsetParts)\n    Case 1\n        offsetValue = TimeSerial(CInt(offsetParts(0)), CInt(offsetParts(1)), 0)\n    Case 2\n        offsetValue = TimeSerial(CInt(offsetParts(0)), CInt(offsetParts(1)), Int(Val(offsetParts(2))))\n    End Select\n\n    If negativeOffset Then: offsetValue = -offsetValue\nElse\n    timeParts = Split(parts(1), \":\")\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert!(has_node_kind(&p.syntax(), SyntaxKind::SelectStmt));
        assert!(has_node_kind(&p.syntax(), SyntaxKind::ElseClause));
    }

    #[test]
    fn expr_stop_at_to() {
        let src = "Sub T()\nFor i = 1 To 10\n    x = i\nNext i\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn expr_line_continuation() {
        let src = "Sub T()\n    x = a + _\n        b\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::BinaryExpr));
    }

    #[test]
    fn expr_keyword_operators() {
        // Test And, Or, Xor, Mod, Like, Is, Imp, Eqv
        let src = "Sub T()\n    x = a And b\n    y = a Or b\n    z = a Xor b\n    w = a Mod b\n    p = a Like b\n    q = a Is b\n    r = a Imp b\n    s = a Eqv b\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let binaries = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr);
        assert!(
            binaries.len() >= 8,
            "expected 8 BinaryExpr nodes, got {}",
            binaries.len()
        );
    }

    #[test]
    fn expr_typeof_is() {
        let src = "Sub T()\nIf TypeOf obj Is Class1 Then\n    x = 1\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        let binaries = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr);
        assert!(
            binaries.iter().any(|s| s.contains("TypeOf obj Is Class1")),
            "expected TypeOf ... Is binary expression, got {:?}",
            binaries
        );
    }

    #[test]
    fn expr_typeof_is_project_qualified_type() {
        // A project-qualified type after `Is` — `Lib` is a keyword only inside
        // `Declare … Lib "…"`, so it must parse as an ordinary identifier here.
        let src = "Sub T()\nIf TypeOf obj Is Lib.IShape Then\n    x = 1\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        let binaries = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr);
        assert!(
            binaries
                .iter()
                .any(|s| s.contains("TypeOf obj Is Lib.IShape")),
            "expected a TypeOf … Is with a dotted type, got {:?}",
            binaries
        );
    }

    #[test]
    fn expr_error_recovery_missing_operand() {
        let src = "Sub T()\n    x = a +\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        // Should still have a BinaryExpr even with missing RHS
        assert!(has_node_kind(&p.syntax(), SyntaxKind::BinaryExpr));
    }

    #[test]
    fn expr_error_recovery_unclosed_paren() {
        let src = "Sub T()\n    x = (a + b\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(
            !p.errors().is_empty(),
            "expected parse errors for unclosed paren"
        );
    }

    #[test]
    fn expr_string_concat() {
        let src = "Sub T()\n    x = a & b & c\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let binaries = collect_nodes(&p.syntax(), SyntaxKind::BinaryExpr);
        assert!(binaries.len() >= 2, "expected chained & exprs");
    }

    #[test]
    fn expr_comparison_operators() {
        let src = "Sub T()\nIf x >= 0 And x <= 10 Then\n    y = 1\nEnd If\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn expr_unary_minus() {
        let src = "Sub T()\n    x = -a + b\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::UnaryExpr));
    }

    #[test]
    fn expr_implicit_call_with_args() {
        let src = "Sub T()\n    DoSomething x, y\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(has_node_kind(&p.syntax(), SyntaxKind::CallStmt));
    }

    #[test]
    fn expr_for_step() {
        let src = "Sub T()\nFor i = 1 To 10 Step 2\n    x = i\nNext i\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
    }

    #[test]
    fn parses_multivariable_next_as_nested_loop_closures() {
        let src = "Sub T()\nFor i = 1 To 2\nFor j = 1 To 3\nx = x + 1\nNext j, i\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(p.errors().is_empty(), "unexpected errors: {:?}", p.errors());
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::ForStmt).len(), 2);
        assert_eq!(collect_nodes(&p.syntax(), SyntaxKind::AssignStmt).len(), 1);
    }

    #[test]
    fn multivariable_next_rejects_more_names_than_open_loops() {
        let src = "Sub T()\nFor i = 1 To 2\nFor j = 1 To 3\nNext j, i, k\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        assert!(
            p.errors()
                .iter()
                .any(|err| err.message.contains("without matching `For`")),
            "unexpected errors: {:?}",
            p.errors()
        );
    }

    #[test]
    fn expr_literals() {
        let src = "Sub T()\n    x = 42\n    y = 3.14\n    z = \"hello\"\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let lits = collect_nodes(&p.syntax(), SyntaxKind::LiteralExpr);
        assert!(lits.len() >= 3, "expected 3 literals, got {:?}", lits);
    }

    #[test]
    fn expr_boolean_literals() {
        let src = "Sub T()\n    x = True\n    y = False\n    z = Empty\n    w = Null\n    Set o = Nothing\nEnd Sub\n";
        let p = parse(src);
        assert_eq!(p.syntax().text(), src);
        let lits = collect_nodes(&p.syntax(), SyntaxKind::LiteralExpr);
        assert!(lits.len() >= 5, "expected special literals, got {:?}", lits);
    }

    #[test]
    fn procedure_terminators_are_required_without_losing_source() {
        for source in [
            "Function Broken()\n",
            "Function Broken()\nBroken = 42\n",
            "Function Broken(): Broken = 42: End Sub\n",
            "Sub Broken()\n",
            "Sub Broken(): End Function\n",
        ] {
            let parsed = parse(source);
            assert_eq!(parsed.syntax().text(), source);
            assert!(!parsed.errors().is_empty(), "admitted {source:?}");
        }
        for source in [
            "Function Answer(): Answer = 42: End Function\n",
            "Sub Main()\nEnd Sub\n",
        ] {
            assert!(parse(source).errors().is_empty(), "rejected {source:?}");
        }
    }
}
