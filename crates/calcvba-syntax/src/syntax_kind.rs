/// Every kind of token and composite node in the VBA syntax tree.
///
/// Token kinds are leaf nodes (produced by the lexer).
/// Node kinds are interior nodes (produced by the parser).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum SyntaxKind {
    // ── Trivia ───────────────────────────────────────────────
    Whitespace,
    Newline,
    Comment,
    LineContinuation,

    // ── Literals ─────────────────────────────────────────────
    IntLiteral,
    FloatLiteral,
    HexLiteral,
    OctLiteral,
    StringLiteral,
    DateLiteral,

    // ── Identifiers ──────────────────────────────────────────
    Ident,
    BracketedIdent, // [Sheet1]
    TypeSuffix,     // %, &, !, #, @, $

    // ── Keywords ─────────────────────────────────────────────
    KwSub,
    KwFunction,
    KwEnd,
    KwIf,
    KwThen,
    KwElse,
    KwElseIf,
    KwFor,
    KwTo,
    KwStep,
    KwNext,
    KwDo,
    KwLoop,
    KwWhile,
    KwWend,
    KwUntil,
    KwSelect,
    KwCase,
    KwWith,
    KwDim,
    KwConst,
    KwPublic,
    KwPrivate,
    KwStatic,
    KwFriend,
    /// `Global` as a module-level modifier. The lexer keeps `Global` an identifier
    /// (`RegExp.Global`); the parser gives a modifier this kind.
    KwGlobal,
    KwSet,
    KwLet,
    KwLSet,
    KwRSet,
    KwAs,
    KwNew,
    KwNothing,
    KwByRef,
    KwByVal,
    KwOptional,
    KwParamArray,
    KwProperty,
    KwGet,
    KwDeclare,
    KwLib,
    KwAlias,
    KwType,
    KwEnum,
    KwEvent,
    KwRaiseEvent,
    KwWithEvents,
    KwImplements,
    KwGoTo,
    KwGoSub,
    KwReturn,
    KwCall,
    KwExit,
    KwOn,
    KwError,
    KwResume,
    KwErase,
    KwReDim,
    KwPreserve,
    KwOption,
    KwExplicit,
    KwBase,
    KwCompare,
    KwAttribute,
    KwMe,
    KwTrue,
    KwFalse,
    KwEmpty,
    KwNull,
    KwNot,
    KwAnd,
    KwOr,
    KwXor,
    KwMod,
    KwLike,
    KwIs,
    KwTypeOf,
    KwAddressOf,
    KwImp,
    KwEqv,
    KwDebug,
    KwStop,
    KwEach,
    KwIn,
    KwPrint,
    KwOpen,
    KwClose,
    KwInput,
    KwOutput,
    KwAppend,
    KwBinary,
    KwRandom,
    KwAccess,
    KwRead,
    KwWrite,
    KwLock,
    KwShared,
    KwLine,
    KwName,

    // ── Operators ────────────────────────────────────────────
    Plus,      // +
    Minus,     // -
    Star,      // *
    Slash,     // /
    Backslash, // \ (integer division)
    Caret,     // ^
    Ampersand, // &
    Eq,        // =
    Lt,        // <
    Gt,        // >
    LtEq,      // <=
    GtEq,      // >=
    LtGt,      // <>
    ColonEq,   // :=

    // ── Punctuation ──────────────────────────────────────────
    LParen,    // (
    RParen,    // )
    Comma,     // ,
    Dot,       // .
    Bang,      // !
    Colon,     // :
    Semicolon, // ;
    Hash,      // #

    // ── Composite nodes (parser-produced) ────────────────────
    SourceFile,
    SubDecl,
    FunctionDecl,
    PropertyDecl,
    DeclareStmt,
    DimStmt,
    ConstStmt,
    TypeBlock,
    EnumBlock,
    IfStmt,
    ElseIfClause,
    ElseClause,
    ForStmt,
    ForEachStmt,
    DoStmt,
    WhileStmt,
    SelectStmt,
    CaseClause,
    DefaultCaseClause,
    WithStmt,
    AssignStmt,
    SetStmt,
    LetStmt,
    LSetStmt,
    RSetStmt,
    CallStmt,
    LabelStmt,
    OnErrorStmt,
    OnComputedStmt, // `On <expr> GoTo/GoSub L1, L2, ...` (computed branch)
    ErrorStmt,      // the legacy `Error <n>` statement
    ResumeStmt,
    ReDimStmt,
    EraseStmt,
    EndStmt, // bare `End` statement: terminate execution
    ExitStmt,
    GoToStmt,
    GoSubStmt,
    ReturnStmt,
    RaiseEventStmt,
    OptionStmt,
    AttributeStmt,
    ImplementsStmt,
    EventDecl,
    ParamList,
    Param,
    TypeRef,
    ArgList,
    Block,
    BinaryExpr,
    UnaryExpr,
    CallExpr,
    MemberExpr,
    IndexExpr,
    NewExpr,
    AddressOfExpr,
    IdentExpr,
    LiteralExpr,
    ParenExpr,

    // ── Composite nodes (fully-structured statement/declaration detail) ──
    LabelRef,      // a label reference: GoTo/GoSub/On Error GoTo/Resume target
    ArrayBounds,   // ( bound, bound, … )
    Bound,         // [lower To] upper
    VarDeclarator, // one Dim/Const entry: name [bounds] [As [New] Type [* N]] [= expr]
    TypeField,     // one UDT field
    EnumMember,    // one Enum member
    ParamDefault,  // = expr on an Optional parameter
    LibClause,     // Lib "…"
    AliasClause,   // Alias "…"
    FileNumber,    // [#] channel
    PrintItemList, // Print/Write output list (items + , ; separators)
    PrintItem,     // one printable: expr or Spc(n)/Tab(n)
    OpenStmt,
    CloseStmt,
    PrintStmt,
    WriteStmt,
    InputStmt,
    LineInputStmt,
    GetStmt,
    PutStmt,
    SeekStmt,
    WidthStmt,
    NameStmt,
    LockStmt,

    // ── Sentinels ────────────────────────────────────────────
    ErrorNode,
    Eof,
}

impl SyntaxKind {
    /// True if this kind represents trivia (whitespace, comments, continuations).
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            SyntaxKind::Whitespace
                | SyntaxKind::Newline
                | SyntaxKind::Comment
                | SyntaxKind::LineContinuation
        )
    }

    /// True if this kind is a keyword.
    pub fn is_keyword(self) -> bool {
        (self as u16) >= (SyntaxKind::KwSub as u16) && (self as u16) <= (SyntaxKind::KwName as u16)
    }

    /// Whether a keyword token can also act as an ordinary name.
    pub fn is_contextual_name_keyword(self) -> bool {
        matches!(
            self,
            SyntaxKind::KwDebug
                | SyntaxKind::KwStop
                | SyntaxKind::KwPrint
                | SyntaxKind::KwOpen
                | SyntaxKind::KwClose
                | SyntaxKind::KwInput
                | SyntaxKind::KwOutput
                | SyntaxKind::KwAppend
                // `Base` is special in `Option Base`; in declarations and
                // expressions VBA still accepts it as an ordinary identifier.
                | SyntaxKind::KwBase
                // Step introduces a For clause and can also name a variable.
                | SyntaxKind::KwStep
                // `Compare` is special in `Option Compare`; `compare = StrComp(...)` is an ordinary variable.
                | SyntaxKind::KwCompare
                // `Explicit` is special in `Option Explicit`, but it is not in
                // VBA's reserved-identifier set and remains a legal name in
                // declarations, statements, and expressions.
                | SyntaxKind::KwExplicit
                | SyntaxKind::KwBinary
                | SyntaxKind::KwRandom
                | SyntaxKind::KwAccess
                | SyntaxKind::KwRead
                | SyntaxKind::KwWrite
                | SyntaxKind::KwLock
                | SyntaxKind::KwShared
                | SyntaxKind::KwLine
                | SyntaxKind::KwName
                | SyntaxKind::KwError
                // `Lib` is a keyword only inside `Declare … Lib "…"`; everywhere else
                // (e.g. a project named `Lib` in `Lib.Member` / `TypeOf x Is Lib.IFoo`)
                // it is an ordinary identifier.
                | SyntaxKind::KwLib
                // `Alias` likewise belongs to `Declare` alone (Excel 16.0.20625, dc-ji7oo).
                | SyntaxKind::KwAlias
                // `Property` begins a declaration only with `Get`, `Let` or `Set` after it;
                // `Property Get Property(...)` assigns its result with `Property = value`.
                | SyntaxKind::KwProperty
        )
    }

    /// True if this kind is an expression node (the value-producing subtrees the
    /// binder lowers). `MemberExpr`/`IndexExpr` are postfix forms; `ParenExpr`
    /// wraps a parenthesised inner expression.
    pub fn is_expr(self) -> bool {
        matches!(
            self,
            SyntaxKind::BinaryExpr
                | SyntaxKind::UnaryExpr
                | SyntaxKind::CallExpr
                | SyntaxKind::MemberExpr
                | SyntaxKind::IndexExpr
                | SyntaxKind::NewExpr
                | SyntaxKind::AddressOfExpr
                | SyntaxKind::IdentExpr
                | SyntaxKind::LiteralExpr
                | SyntaxKind::ParenExpr
        )
    }

    /// True if this kind represents a composite (interior) node.
    pub fn is_node(self) -> bool {
        (self as u16) >= (SyntaxKind::SourceFile as u16)
            && (self as u16) <= (SyntaxKind::LockStmt as u16)
    }

    /// True if this kind represents a token (leaf) — not a composite node.
    pub fn is_token(self) -> bool {
        !self.is_node()
    }
}

/// Map a case-insensitive keyword string to its `SyntaxKind`.
/// Returns `None` if the word is not a VBA keyword.
pub fn keyword_kind(word: &str) -> Option<SyntaxKind> {
    // Caller must provide a lowered string.
    match word {
        "sub" => Some(SyntaxKind::KwSub),
        "function" => Some(SyntaxKind::KwFunction),
        "end" => Some(SyntaxKind::KwEnd),
        "if" => Some(SyntaxKind::KwIf),
        "then" => Some(SyntaxKind::KwThen),
        "else" => Some(SyntaxKind::KwElse),
        "elseif" => Some(SyntaxKind::KwElseIf),
        "for" => Some(SyntaxKind::KwFor),
        "to" => Some(SyntaxKind::KwTo),
        "step" => Some(SyntaxKind::KwStep),
        "next" => Some(SyntaxKind::KwNext),
        "do" => Some(SyntaxKind::KwDo),
        "loop" => Some(SyntaxKind::KwLoop),
        "while" => Some(SyntaxKind::KwWhile),
        "wend" => Some(SyntaxKind::KwWend),
        "until" => Some(SyntaxKind::KwUntil),
        "select" => Some(SyntaxKind::KwSelect),
        "case" => Some(SyntaxKind::KwCase),
        "with" => Some(SyntaxKind::KwWith),
        "dim" => Some(SyntaxKind::KwDim),
        "const" => Some(SyntaxKind::KwConst),
        "public" => Some(SyntaxKind::KwPublic),
        "private" => Some(SyntaxKind::KwPrivate),
        "static" => Some(SyntaxKind::KwStatic),
        "friend" => Some(SyntaxKind::KwFriend),
        "set" => Some(SyntaxKind::KwSet),
        "let" => Some(SyntaxKind::KwLet),
        "lset" => Some(SyntaxKind::KwLSet),
        "rset" => Some(SyntaxKind::KwRSet),
        "as" => Some(SyntaxKind::KwAs),
        "new" => Some(SyntaxKind::KwNew),
        "nothing" => Some(SyntaxKind::KwNothing),
        "byref" => Some(SyntaxKind::KwByRef),
        "byval" => Some(SyntaxKind::KwByVal),
        "optional" => Some(SyntaxKind::KwOptional),
        "paramarray" => Some(SyntaxKind::KwParamArray),
        "property" => Some(SyntaxKind::KwProperty),
        "get" => Some(SyntaxKind::KwGet),
        "declare" => Some(SyntaxKind::KwDeclare),
        "lib" => Some(SyntaxKind::KwLib),
        "alias" => Some(SyntaxKind::KwAlias),
        "type" => Some(SyntaxKind::KwType),
        "enum" => Some(SyntaxKind::KwEnum),
        "event" => Some(SyntaxKind::KwEvent),
        "raiseevent" => Some(SyntaxKind::KwRaiseEvent),
        "withevents" => Some(SyntaxKind::KwWithEvents),
        "implements" => Some(SyntaxKind::KwImplements),
        "goto" => Some(SyntaxKind::KwGoTo),
        "gosub" => Some(SyntaxKind::KwGoSub),
        "return" => Some(SyntaxKind::KwReturn),
        "call" => Some(SyntaxKind::KwCall),
        "exit" => Some(SyntaxKind::KwExit),
        "on" => Some(SyntaxKind::KwOn),
        "error" => Some(SyntaxKind::KwError),
        "resume" => Some(SyntaxKind::KwResume),
        "erase" => Some(SyntaxKind::KwErase),
        "redim" => Some(SyntaxKind::KwReDim),
        "preserve" => Some(SyntaxKind::KwPreserve),
        "option" => Some(SyntaxKind::KwOption),
        "explicit" => Some(SyntaxKind::KwExplicit),
        "base" => Some(SyntaxKind::KwBase),
        "compare" => Some(SyntaxKind::KwCompare),
        "attribute" => Some(SyntaxKind::KwAttribute),
        "me" => Some(SyntaxKind::KwMe),
        "true" => Some(SyntaxKind::KwTrue),
        "false" => Some(SyntaxKind::KwFalse),
        "empty" => Some(SyntaxKind::KwEmpty),
        "null" => Some(SyntaxKind::KwNull),
        "not" => Some(SyntaxKind::KwNot),
        "and" => Some(SyntaxKind::KwAnd),
        "or" => Some(SyntaxKind::KwOr),
        "xor" => Some(SyntaxKind::KwXor),
        "mod" => Some(SyntaxKind::KwMod),
        "like" => Some(SyntaxKind::KwLike),
        "is" => Some(SyntaxKind::KwIs),
        "typeof" => Some(SyntaxKind::KwTypeOf),
        "addressof" => Some(SyntaxKind::KwAddressOf),
        "imp" => Some(SyntaxKind::KwImp),
        "eqv" => Some(SyntaxKind::KwEqv),
        "debug" => Some(SyntaxKind::KwDebug),
        "stop" => Some(SyntaxKind::KwStop),
        "each" => Some(SyntaxKind::KwEach),
        "in" => Some(SyntaxKind::KwIn),
        "print" => Some(SyntaxKind::KwPrint),
        "open" => Some(SyntaxKind::KwOpen),
        "close" => Some(SyntaxKind::KwClose),
        "input" => Some(SyntaxKind::KwInput),
        "output" => Some(SyntaxKind::KwOutput),
        "append" => Some(SyntaxKind::KwAppend),
        "binary" => Some(SyntaxKind::KwBinary),
        "random" => Some(SyntaxKind::KwRandom),
        "access" => Some(SyntaxKind::KwAccess),
        "read" => Some(SyntaxKind::KwRead),
        "write" => Some(SyntaxKind::KwWrite),
        "lock" => Some(SyntaxKind::KwLock),
        "shared" => Some(SyntaxKind::KwShared),
        "line" => Some(SyntaxKind::KwLine),
        "name" => Some(SyntaxKind::KwName),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_lookup() {
        assert_eq!(keyword_kind("sub"), Some(SyntaxKind::KwSub));
        assert_eq!(keyword_kind("function"), Some(SyntaxKind::KwFunction));
        assert_eq!(keyword_kind("notakeyword"), None);
    }

    #[test]
    fn kind_classification() {
        assert!(SyntaxKind::Whitespace.is_trivia());
        assert!(SyntaxKind::Comment.is_trivia());
        assert!(!SyntaxKind::Ident.is_trivia());
        assert!(SyntaxKind::KwSub.is_keyword());
        assert!(SyntaxKind::KwName.is_keyword());
        assert!(!SyntaxKind::Ident.is_keyword());
        assert!(SyntaxKind::SourceFile.is_node());
        assert!(!SyntaxKind::Ident.is_node());
        assert!(SyntaxKind::Ident.is_token());
    }
}
