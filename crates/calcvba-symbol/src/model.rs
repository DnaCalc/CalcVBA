//! The uniform symbol core: interned names, the scope graph, and the symbol
//! table with a source-agnostic scope-chain resolver. Ported from the legacy
//! `frontend_symbols`, generalised so every symbol carries a `SymbolKind` and a
//! binder-facing `SymbolImpl` payload.

use std::collections::BTreeMap;

use calcvba_diagnostics::{Diagnostic, DiagnosticPhase};
use calcvba_syntax::ParseError;
use thiserror::Error;

use crate::providers::declare::DeclareSymbol;
use crate::signature::{SignatureId, VarTypeRef};
use crate::structural::StructuralIntrinsic;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InternedNameId(pub u32);

/// The resolution axis. Kept separate from [`SymbolKind`] so a name may exist in
/// several axes at once (e.g. a `Module` named the same as a `Library` const).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SymbolNamespace {
    Project,
    Module,
    Library,
    Type,
    Procedure,
    Member,
    Parameter,
    Local,
}

/// The concrete kind of a symbol (folds the legacy `SymbolNamespace` finer kinds
/// + `ProjectSymbolKind`). What the binder switches on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Project,
    Module,
    Class,
    Type,
    Enum,
    EnumMember,
    Procedure,
    Function,
    /// A property — one logical member with up to three accessors (see
    /// [`SymbolImpl::Property`]).
    Property,
    Event,
    Field,
    WithEventsField,
    Parameter,
    Local,
    /// A procedure-local declared `Static` (or any local of a `Static`
    /// procedure): default-initialized once and persisting across calls. Lowered
    /// to a bundle global with a mangled identity, not a frame slot.
    StaticLocal,
    Const,
    LibraryConst,
    LibraryProc,
    StructuralIntrinsic,
    PredeclaredObject,
    ComMember,
    ComEvent,
}

impl SymbolKind {
    /// Whether the name can stand where a type is written, alone (`As Widget`) or as a
    /// qualifier (`As Module1.Widget`).
    pub fn names_a_type(self) -> bool {
        matches!(
            self,
            Self::Class | Self::Module | Self::Type | Self::Enum | Self::Project
        )
    }
}

/// The declared visibility of a module-level member. `Public` participates in
/// project-level unqualified and module-qualified lookup; `Private` stays in the
/// declaring module's source scope; `Friend` is class/internal visibility and is
/// not exported across a project boundary. VBA's default differs by declaration
/// kind, so it is computed at scan time (see `scanner::decl_visibility`), not
/// assumed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Visibility {
    Public,
    Private,
    Friend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    Global,
    Library,
    Host,
    ComTypeLib,
    ReferencedProject,
    Project,
    Module,
    Procedure,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceSpan {
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceProvenance {
    pub module_name: Option<String>,
    pub span: Option<SourceSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternedName {
    pub first_spelling: String,
    pub folded: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub id: ScopeId,
    pub kind: ScopeKind,
    pub parent: Option<ScopeId>,
    pub name: Option<InternedNameId>,
}

/// The predeclared base-library objects. `Collection` is intentionally absent:
/// it resolves as a class of the built-in `VBA` library bundle (via the
/// cross-bundle coclass/member path), not as a predeclared object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredeclaredObjectId {
    Debug,
    Err,
}

/// A property's accessor set — one logical member with up to three accessors
/// (`Get`/`Let`/`Set`), resolved as one symbol per the contract.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PropertyGroup {
    pub get: Option<SignatureId>,
    pub let_: Option<SignatureId>,
    pub set: Option<SignatureId>,
}

/// The coclass-level payload of a COM class type symbol (member-level dispatch
/// data lives on the resolved [`crate::binding::DispatchRoute`], not here).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComClassSymbol {
    pub activation_prog_id: Option<String>,
    /// Which resolved typelib this class came from (its `identity.cache_key`),
    /// so member resolution targets the right provider.
    pub typelib_cache_key: String,
}

/// The binder-facing payload of a resolved symbol — "how its body/value is reached".
#[derive(Debug, Clone, PartialEq)]
pub enum SymbolImpl {
    /// A pure namespace placeholder (project/module/type marker).
    None,
    /// A procedure/event with a parsed signature.
    Signature(SignatureId),
    /// A property's accessor set (Get/Let/Set), merged across declarations.
    Property(PropertyGroup),
    /// A field/local/parameter's declared type.
    DeclaredType(VarTypeRef),
    /// A base-library intrinsic body.
    Native(calcvba_bundle::NativeImplId),
    /// A compiler-internal structural intrinsic.
    Structural(StructuralIntrinsic),
    /// A `Declare Lib` external procedure.
    Declare(DeclareSymbol),
    /// A COM coclass type.
    ComClass(ComClassSymbol),
    /// A predeclared base-library object (`Debug`/`Err`/`Collection`).
    Predeclared(PredeclaredObjectId),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    pub id: SymbolId,
    pub name: InternedNameId,
    pub kind: SymbolKind,
    pub namespace: SymbolNamespace,
    pub scope: ScopeId,
    pub visibility: Option<Visibility>,
    pub provenance: SourceProvenance,
    pub imp: SymbolImpl,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SymbolModelError {
    #[error("syntax parse failed: {0}")]
    Syntax(String),
    #[error("syntax parse failed in module {module}: {errors:?}")]
    Parse {
        module: String,
        source_text: String,
        errors: Vec<ParseError>,
    },
    #[error("duplicate symbol `{name}` in {namespace:?} namespace")]
    DuplicateSymbol {
        name: String,
        namespace: SymbolNamespace,
    },
    #[error("duplicate DefType letter `{letter}`")]
    DuplicateDefTypeLetter { letter: char },
    #[error("unsupported DefDec directive")]
    UnsupportedDefDec,
    #[error("unsupported declared Decimal storage")]
    UnsupportedDeclaredDecimal,
    #[error("unsupported Option Compare Database directive")]
    UnsupportedOptionCompareDatabase,
    #[error("invalid ParamArray declaration for `{procedure}` parameter `{parameter}`: {reason}")]
    InvalidParamArrayDeclaration {
        procedure: String,
        parameter: String,
        reason: &'static str,
    },
    #[error(
        "invalid Optional parameter declaration for `{procedure}` parameter `{parameter}`: {reason}"
    )]
    InvalidOptionalParameterDeclaration {
        procedure: String,
        parameter: String,
        reason: &'static str,
    },
    #[error("missing Property {accessor} writer parameter for `{procedure}`")]
    MissingPropertyWriterParameter {
        procedure: String,
        accessor: &'static str,
    },
    #[error("duplicate Property {accessor} accessor for `{property}`")]
    DuplicatePropertyAccessor {
        property: String,
        accessor: &'static str,
    },
    #[error("incompatible Property {accessor} accessor for `{property}`: {reason}")]
    IncompatiblePropertyAccessor {
        property: String,
        accessor: &'static str,
        reason: &'static str,
    },
    #[error("invalid Property Set reference parameter for `{procedure}` parameter `{parameter}`")]
    InvalidPropertySetReferenceParameter {
        procedure: String,
        parameter: String,
    },
    #[error("As New is not valid for {context} `{name}`")]
    InvalidAsNewDeclaration { name: String, context: &'static str },
    #[error("duplicate field `{field}` in Type `{type_name}`")]
    DuplicateTypeField { type_name: String, field: String },
    #[error("public Type `{name}` is not valid in object modules")]
    PublicTypeNotValidInObjectModule { name: String },
    #[error("public Declare `{name}` is not valid in object modules")]
    PublicDeclareNotValidInObjectModule { name: String },
    #[error("Invalid ordinal `{alias}` in Declare `{name}`")]
    InvalidDeclareOrdinal {
        name: String,
        alias: String,
        provenance: SourceProvenance,
    },
    #[error("public {member} `{name}` is not valid in object modules")]
    PublicObjectModuleDataMemberNotValid { name: String, member: &'static str },
    /// `Global` declares a variable or constant in an object module: Excel's VBE compile error.
    #[error(
        "Constants, fixed-length strings, arrays, user-defined types and Declare statements not allowed as Public members of object modules"
    )]
    GlobalNotValidInObjectModule,
    #[error("invalid fixed-length string length for `{name}`: {length}")]
    InvalidFixedStringLength { name: String, length: String },
    #[error(
        "public member `{name}` of a public object module cannot use private object module type `{type_name}`"
    )]
    PrivateObjectModuleTypeNotValidInPublicObjectMember { name: String, type_name: String },
    #[error("invalid optional default for `{procedure}` parameter `{parameter}`")]
    InvalidOptionalDefault {
        procedure: String,
        parameter: String,
    },
    /// A statement, or text that is none, between a module's procedures (Excel 16.0.20625,
    /// VBE Debug > Compile: `begin`, the first word selected).
    #[error("Invalid outside procedure")]
    InvalidOutsideProcedure,
    #[error("invalid constant value for `{name}`")]
    InvalidConstValue { name: String },
    #[error("Friend is only valid in object modules: `{name}`")]
    FriendNotValidInStandardModule { name: String },
    #[error("Event is only valid in object modules: `{name}`")]
    EventNotValidInStandardModule { name: String },
    #[error("Implements is only valid in object modules: `{name}`")]
    ImplementsNotValidInStandardModule { name: String },
    #[error("WithEvents is only valid in object modules: `{name}`")]
    WithEventsNotValidInStandardModule { name: String },
    #[error("WithEvents is only valid at module level: `{name}`")]
    WithEventsNotValidInLocalScope { name: String },
    #[error("invalid WithEvents field type for `{name}`")]
    InvalidWithEventsFieldType { name: String },
    #[error("WithEvents field `{name}` cannot use As New")]
    InvalidWithEventsAutoInstantiation { name: String },
    #[error("WithEvents cannot be used in a Const declaration: `{name}`")]
    InvalidWithEventsConstDeclaration { name: String },
    #[error("ambiguous name detected: {name}")]
    AmbiguousName { name: String },
    #[error("unknown scope {0:?}")]
    UnknownScope(ScopeId),
}

impl SymbolModelError {
    pub fn to_diagnostic(&self) -> Diagnostic {
        match self {
            SymbolModelError::Syntax(message) => Diagnostic::error(
                "SYM-E-SYNTAX",
                DiagnosticPhase::Symbol,
                format!("syntax preprocessing failed: {message}"),
            ),
            SymbolModelError::Parse {
                module,
                source_text,
                errors,
            } => {
                let Some(first) = errors.first() else {
                    return Diagnostic::error(
                        "SYN-E-PARSE",
                        DiagnosticPhase::Syntax,
                        format!("parse failed in module {module}"),
                    );
                };
                let mut diagnostic =
                    first.to_diagnostic_with_context(Some(module), Some(source_text.as_str()));
                if errors.len() > 1 {
                    diagnostic = diagnostic
                        .with_note(format!("{} additional parse error(s)", errors.len() - 1));
                }
                diagnostic
            }
            SymbolModelError::DuplicateSymbol { name, namespace } => Diagnostic::error(
                "SYM-E-DUPLICATE-SYMBOL",
                DiagnosticPhase::Symbol,
                "Duplicate declaration in current scope",
            )
            .with_help(format!("Rename `{name}` or move it to a different scope than the existing {namespace:?} declaration.")),
            SymbolModelError::InvalidOutsideProcedure => Diagnostic::error(
                "SYM-E-INVALID-OUTSIDE-PROCEDURE",
                DiagnosticPhase::Symbol,
                "Invalid outside procedure",
            )
            .with_help("Move the statement into a Sub, Function or Property."),
            SymbolModelError::DuplicateDefTypeLetter { letter } => Diagnostic::error(
                "SYM-E-DUPLICATE-DEFTYPE-RANGE",
                DiagnosticPhase::Symbol,
                format!("DefType letter `{letter}` is already covered by an earlier DefType range"),
            )
            .with_help("Remove the overlapping DefType range or use an explicit As clause."),
            SymbolModelError::UnsupportedDefDec => Diagnostic::error(
                "SYM-E-UNSUPPORTED-DEFDEC",
                DiagnosticPhase::Symbol,
                "DefDec would require declared Decimal storage, but Decimal is only supported as a Variant subtype",
            )
            .with_help("Use Variant storage with CDec(...) or an explicit supported declared type."),
            SymbolModelError::UnsupportedDeclaredDecimal => Diagnostic::error(
                "SYM-E-UNSUPPORTED-DECLARED-DECIMAL",
                DiagnosticPhase::Symbol,
                "Decimal is only supported as a Variant subtype, not as ordinary declared storage",
            )
            .with_help("Use Variant storage with CDec(...) or an explicit supported declared type."),
            SymbolModelError::UnsupportedOptionCompareDatabase => Diagnostic::error(
                "SYM-E-UNSUPPORTED-OPTION-COMPARE-DATABASE",
                DiagnosticPhase::Symbol,
                "Option Compare Database requires Microsoft Access database collation, which this target does not implement",
            )
            .with_help("Use Option Compare Binary or Option Compare Text, or compile with an Access collation implementation."),
            SymbolModelError::InvalidParamArrayDeclaration {
                procedure,
                parameter,
                reason,
            } => {
                let help = if reason.starts_with("Property ") {
                    "Use a non-Optional, non-ParamArray final value/reference parameter for Property Let/Set."
                } else {
                    "Declare ParamArray as the final parameter without Optional, ByVal, or ByRef."
                };
                Diagnostic::error(
                    "SYM-E-INVALID-PARAMARRAY-DECLARATION",
                    DiagnosticPhase::Symbol,
                    format!(
                        "invalid ParamArray declaration for `{procedure}` parameter `{parameter}`: {reason}"
                    ),
                )
                .with_help(help)
            }
            SymbolModelError::InvalidOptionalParameterDeclaration {
                procedure,
                parameter,
                reason,
            } => Diagnostic::error(
                "SYM-E-INVALID-OPTIONAL-PARAMETER-DECLARATION",
                DiagnosticPhase::Symbol,
                format!(
                    "invalid Optional parameter declaration for `{procedure}` parameter `{parameter}`: {reason}"
                ),
            )
            .with_help(if reason.starts_with("Event arguments") {
                "Declare Event arguments as required ByVal/ByRef parameters without Optional/defaults."
            } else if reason.contains("user-defined") {
                "Use a required user-defined type parameter, or change the Optional parameter to Variant/Object-compatible data."
            } else if reason.contains("default") {
                "Use default values only on Optional parameters."
            } else {
                "Declare every parameter after an Optional parameter as Optional."
            }),
            SymbolModelError::MissingPropertyWriterParameter {
                procedure,
                accessor,
            } => {
                let slot = if *accessor == "Let" {
                    "value"
                } else {
                    "reference"
                };
                Diagnostic::error(
                    "SYM-E-MISSING-PROPERTY-WRITER-PARAMETER",
                    DiagnosticPhase::Symbol,
                    format!("Property {accessor} `{procedure}` must declare a final {slot} parameter"),
                )
                .with_help("Declare at least one final value/reference parameter for Property Let/Set.")
            }
            SymbolModelError::DuplicatePropertyAccessor { property, accessor } => Diagnostic::error(
                "SYM-E-DUPLICATE-PROPERTY-ACCESSOR",
                DiagnosticPhase::Symbol,
                format!("duplicate Property {accessor} accessor for `{property}`"),
            )
            .with_help("Keep at most one Get, one Let, and one Set accessor in a property group."),
            SymbolModelError::IncompatiblePropertyAccessor {
                property,
                accessor,
                reason,
            } => Diagnostic::error(
                "SYM-E-INCOMPATIBLE-PROPERTY-ACCESSOR",
                DiagnosticPhase::Symbol,
                format!("incompatible Property {accessor} accessor for `{property}`: {reason}"),
            )
            .with_help("Match property index counts, names, and types across paired accessors, and keep final writer parameters VBA-compatible."),
            SymbolModelError::InvalidPropertySetReferenceParameter {
                procedure,
                parameter,
            } => Diagnostic::error(
                "SYM-E-INVALID-PROPERTY-SET-REFERENCE",
                DiagnosticPhase::Symbol,
                format!(
                    "Property Set `{procedure}` parameter `{parameter}` must accept an object reference"
                ),
            )
            .with_help("Declare the final Property Set parameter As Object, As Variant, or as a class/object type."),
            SymbolModelError::InvalidAsNewDeclaration { name, context } => Diagnostic::error(
                "SYM-E-INVALID-AS-NEW-DECLARATION",
                DiagnosticPhase::Symbol,
                format!("`As New` is not valid for {context} `{name}`"),
            )
            .with_help("Use `As New` only on variable declarations; use `As <type>` in signatures and instantiate with `New` in executable code."),
            SymbolModelError::DuplicateTypeField { type_name, field } => Diagnostic::error(
                "SYM-E-DUPLICATE-TYPE-FIELD",
                DiagnosticPhase::Symbol,
                format!("duplicate field `{field}` in Type `{type_name}`"),
            )
            .with_help("Declare each field name at most once within a user-defined Type."),
            SymbolModelError::PublicTypeNotValidInObjectModule { name } => Diagnostic::error(
                "SYM-E-PUBLIC-TYPE-NOT-VALID-IN-OBJECT-MODULE",
                DiagnosticPhase::Symbol,
                format!("public Type `{name}` is not valid in object modules"),
            )
            .with_help("Declare Type blocks in class, document, form, and extension modules as Private."),
            SymbolModelError::PublicDeclareNotValidInObjectModule { name } => Diagnostic::error(
                "SYM-E-PUBLIC-DECLARE-NOT-VALID-IN-OBJECT-MODULE",
                DiagnosticPhase::Symbol,
                format!("public Declare `{name}` is not valid in object modules"),
            )
            .with_help("Declare external procedures in class, document, form, and extension modules as Private."),
            SymbolModelError::InvalidDeclareOrdinal { name, alias, provenance } => Diagnostic::error(
                "SYM-E-INVALID-DECLARE-ORDINAL",
                DiagnosticPhase::Symbol,
                format!("Invalid ordinal `{alias}` in Declare `{name}`"),
            )
            .with_source(calcvba_diagnostics::DiagnosticSource {
                module: provenance.module_name.clone(),
                span: provenance.span.map(|span| calcvba_diagnostics::SourceSpan::new(span.start, span.end)),
                ..calcvba_diagnostics::DiagnosticSource::new()
            })
            .with_help("Use an ordinal integer literal with a value from 0 through 32,767; signs, type suffixes and floating-point forms are not valid."),
            SymbolModelError::PublicObjectModuleDataMemberNotValid { name, member } => {
                Diagnostic::error(
                    "SYM-E-PUBLIC-OBJECT-MODULE-DATA-NOT-VALID",
                    DiagnosticPhase::Symbol,
                    format!("public {member} `{name}` is not valid in object modules"),
                )
                .with_help("Use Private storage or expose the value through Property procedures.")
            }
            SymbolModelError::GlobalNotValidInObjectModule => Diagnostic::error(
                "SYM-E-GLOBAL-NOT-VALID-IN-OBJECT-MODULE",
                DiagnosticPhase::Symbol,
                self.to_string(),
            )
            .with_help(
                "In an object module declare a variable Public and a constant Private, or move the declaration to a standard module.",
            ),
            SymbolModelError::InvalidFixedStringLength { name, length } => Diagnostic::error(
                "SYM-E-INVALID-FIXED-STRING-LENGTH",
                DiagnosticPhase::Symbol,
                format!("invalid fixed-length string length `{length}` for `{name}`"),
            )
            .with_help("Fixed-length String declarations must use a length from 1 through 65,526."),
            SymbolModelError::PrivateObjectModuleTypeNotValidInPublicObjectMember {
                name,
                type_name,
            } => Diagnostic::error(
                "SYM-E-PRIVATE-OBJECT-MODULE-TYPE-NOT-VALID-IN-PUBLIC-MEMBER",
                DiagnosticPhase::Symbol,
                format!(
                    "public member `{name}` cannot use private object module type `{type_name}`"
                ),
            )
            .with_help("Use a public object module type, make the member Private, or expose the value through Property procedures with a compatible public type."),
            SymbolModelError::InvalidOptionalDefault {
                procedure,
                parameter,
            } => Diagnostic::error(
                "SYM-E-INVALID-OPTIONAL-DEFAULT",
                DiagnosticPhase::Symbol,
                format!(
                    "invalid optional default for `{procedure}` parameter `{parameter}`"
                ),
            )
            .with_help(
                "Use a constant expression that VBA can coerce to the declared parameter type.",
            ),
            SymbolModelError::InvalidConstValue { name } => Diagnostic::error(
                "SYM-E-INVALID-CONST-VALUE",
                DiagnosticPhase::Symbol,
                format!("invalid constant value for `{name}`"),
            )
            .with_help("Use a constant expression that VBA can coerce to the declared Const type."),
            SymbolModelError::FriendNotValidInStandardModule { name } => Diagnostic::error(
                "SYM-E-FRIEND-ONLY-VALID-IN-OBJECT-MODULE",
                DiagnosticPhase::Symbol,
                format!("Friend is only valid in object modules: {name}"),
            )
            .with_help("Use Public or Private in a standard module, or move the Friend member to a class/object module."),
            SymbolModelError::EventNotValidInStandardModule { name } => Diagnostic::error(
                "SYM-E-EVENT-ONLY-VALID-IN-OBJECT-MODULE",
                DiagnosticPhase::Symbol,
                format!("Event is only valid in object modules: {name}"),
            )
            .with_help("Move the Event declaration to a class/object module."),
            SymbolModelError::ImplementsNotValidInStandardModule { name } => Diagnostic::error(
                "SYM-E-IMPLEMENTS-ONLY-VALID-IN-OBJECT-MODULE",
                DiagnosticPhase::Symbol,
                format!("Implements is only valid in object modules: {name}"),
            )
            .with_help("Move the Implements directive to a class/object module."),
            SymbolModelError::WithEventsNotValidInStandardModule { name } => Diagnostic::error(
                "SYM-E-WITHEVENTS-ONLY-VALID-IN-OBJECT-MODULE",
                DiagnosticPhase::Symbol,
                format!("WithEvents is only valid in object modules: {name}"),
            )
            .with_help("Move the WithEvents member to a class/object module."),
            SymbolModelError::WithEventsNotValidInLocalScope { name } => Diagnostic::error(
                "SYM-E-WITHEVENTS-ONLY-VALID-AT-MODULE-LEVEL",
                DiagnosticPhase::Symbol,
                format!("WithEvents is only valid at module level: {name}"),
            )
            .with_help("Move the WithEvents declaration to the declarations section of a class/object module."),
            SymbolModelError::InvalidWithEventsFieldType { name } => Diagnostic::error(
                "SYM-E-INVALID-WITHEVENTS-FIELD-TYPE",
                DiagnosticPhase::Symbol,
                format!("WithEvents field `{name}` must be declared as an object type"),
            )
            .with_help("Declare the WithEvents field with a class/object or COM event source type."),
            SymbolModelError::InvalidWithEventsAutoInstantiation { name } => Diagnostic::error(
                "SYM-E-INVALID-WITHEVENTS-AUTO-INSTANTIATION",
                DiagnosticPhase::Symbol,
                format!("WithEvents field `{name}` cannot be declared As New"),
            )
            .with_help("Declare the WithEvents field without `As New` and assign an event source explicitly."),
            SymbolModelError::InvalidWithEventsConstDeclaration { name } => Diagnostic::error(
                "SYM-E-INVALID-WITHEVENTS-CONST-DECLARATION",
                DiagnosticPhase::Symbol,
                format!("WithEvents cannot be used in Const declaration `{name}`"),
            )
            .with_help("Declare WithEvents as an object variable in a class/object module, not as a Const."),
            SymbolModelError::AmbiguousName { name } => Diagnostic::error(
                "SYM-E-AMBIGUOUS-NAME",
                DiagnosticPhase::Symbol,
                format!("Ambiguous name detected: {name}"),
            )
            .with_help("Qualify the type name with its module name, or rename one of the public declarations."),
            SymbolModelError::UnknownScope(scope) => Diagnostic::error(
                "SYM-E-UNKNOWN-SCOPE",
                DiagnosticPhase::Symbol,
                format!("internal symbol table referenced unknown scope {scope:?}"),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct SymbolKey {
    scope: ScopeId,
    name: InternedNameId,
    namespace: SymbolNamespace,
}

#[derive(Debug, Clone)]
pub struct SymbolTable {
    names: Vec<InternedName>,
    names_by_folded: BTreeMap<String, InternedNameId>,
    scopes: Vec<Scope>,
    symbols: Vec<Symbol>,
    symbols_by_key: BTreeMap<SymbolKey, SymbolId>,
    // Enum members share the module's value namespace. Keep their enum name
    // in the key so both qualified and bare lookup can use the same index.
    enum_members: BTreeMap<(ScopeId, InternedNameId, InternedNameId), SymbolId>,
    symbols_by_scope: Vec<Vec<SymbolId>>,
}

impl Default for SymbolTable {
    fn default() -> Self {
        let mut table = Self {
            names: Vec::new(),
            names_by_folded: BTreeMap::new(),
            scopes: Vec::new(),
            symbols: Vec::new(),
            symbols_by_key: BTreeMap::new(),
            enum_members: BTreeMap::new(),
            symbols_by_scope: vec![Vec::new()],
        };
        table.scopes.push(Scope {
            id: ScopeId(0),
            kind: ScopeKind::Global,
            parent: None,
            name: None,
        });
        table
    }
}

impl SymbolTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn global_scope(&self) -> ScopeId {
        ScopeId(0)
    }

    pub fn intern_name(&mut self, name: &str) -> InternedNameId {
        let folded = fold_identifier(name);
        if let Some(id) = self.names_by_folded.get(&folded) {
            return *id;
        }
        let id = InternedNameId(self.names.len() as u32);
        self.names.push(InternedName {
            first_spelling: name.to_string(),
            folded: folded.clone(),
        });
        self.names_by_folded.insert(folded, id);
        id
    }

    pub fn name(&self, id: InternedNameId) -> Option<&InternedName> {
        self.names.get(id.0 as usize)
    }

    pub fn lookup_name(&self, name: &str) -> Option<InternedNameId> {
        self.names_by_folded.get(&fold_identifier(name)).copied()
    }

    pub fn add_scope(
        &mut self,
        kind: ScopeKind,
        parent: ScopeId,
        name: Option<&str>,
    ) -> Result<ScopeId, SymbolModelError> {
        self.scope(parent)?;
        let name = name.map(|name| self.intern_name(name));
        let id = ScopeId(self.scopes.len() as u32);
        self.scopes.push(Scope {
            id,
            kind,
            parent: Some(parent),
            name,
        });
        self.symbols_by_scope.push(Vec::new());
        Ok(id)
    }

    pub fn scope(&self, id: ScopeId) -> Result<&Scope, SymbolModelError> {
        self.scopes
            .get(id.0 as usize)
            .ok_or(SymbolModelError::UnknownScope(id))
    }

    pub fn declare_symbol(
        &mut self,
        scope: ScopeId,
        namespace: SymbolNamespace,
        kind: SymbolKind,
        name: &str,
        provenance: SourceProvenance,
        imp: SymbolImpl,
    ) -> Result<SymbolId, SymbolModelError> {
        self.scope(scope)?;
        let name_id = self.intern_name(name);
        let key = SymbolKey {
            scope,
            name: name_id,
            namespace,
        };
        if self.symbols_by_key.contains_key(&key)
            || (namespace == SymbolNamespace::Local
                && self.enum_members_named(scope, name_id).next().is_some())
        {
            let interned = self.name(name_id).expect("name was just interned");
            return Err(SymbolModelError::DuplicateSymbol {
                name: interned.first_spelling.clone(),
                namespace,
            });
        }
        let id = self.insert_symbol(scope, namespace, kind, name_id, provenance, imp);
        self.symbols_by_key.insert(key, id);
        Ok(id)
    }

    pub(crate) fn declare_enum_member(
        &mut self,
        scope: ScopeId,
        enum_name: &str,
        name: &str,
        provenance: SourceProvenance,
    ) -> Result<SymbolId, SymbolModelError> {
        self.scope(scope)?;
        let enum_name = self.intern_name(enum_name);
        let name_id = self.intern_name(name);
        let namespace = SymbolNamespace::Local;
        if self.symbols_by_key.contains_key(&SymbolKey {
            scope,
            name: name_id,
            namespace,
        }) {
            return Err(SymbolModelError::DuplicateSymbol {
                name: name.into(),
                namespace,
            });
        }
        let key = (scope, name_id, enum_name);
        if self.enum_members.contains_key(&key) {
            return Err(SymbolModelError::AmbiguousName { name: name.into() });
        }
        let id = self.insert_symbol(
            scope,
            namespace,
            SymbolKind::EnumMember,
            name_id,
            provenance,
            SymbolImpl::None,
        );
        self.enum_members.insert(key, id);
        Ok(id)
    }

    fn insert_symbol(
        &mut self,
        scope: ScopeId,
        namespace: SymbolNamespace,
        kind: SymbolKind,
        name: InternedNameId,
        provenance: SourceProvenance,
        imp: SymbolImpl,
    ) -> SymbolId {
        let id = SymbolId(self.symbols.len() as u32);
        self.symbols.push(Symbol {
            id,
            name,
            kind,
            namespace,
            scope,
            visibility: None,
            provenance,
            imp,
        });
        self.symbols_by_scope[scope.0 as usize].push(id);
        id
    }

    pub fn symbol(&self, id: SymbolId) -> Option<&Symbol> {
        self.symbols.get(id.0 as usize)
    }

    /// Replace a symbol's payload — used to merge property accessors into one
    /// logical member as each `Property Get/Let/Set` is scanned.
    pub fn update_impl(&mut self, id: SymbolId, imp: SymbolImpl) {
        if let Some(symbol) = self.symbols.get_mut(id.0 as usize) {
            symbol.imp = imp;
        }
    }

    pub fn update_visibility(&mut self, id: SymbolId, visibility: Option<Visibility>) {
        if let Some(symbol) = self.symbols.get_mut(id.0 as usize) {
            symbol.visibility = visibility;
        }
    }

    pub fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    pub fn scopes(&self) -> &[Scope] {
        &self.scopes
    }

    /// Symbols declared directly in this scope, in declaration order.
    pub fn symbols_in_scope(&self, scope: ScopeId) -> Result<Vec<SymbolId>, SymbolModelError> {
        self.symbols_by_scope
            .get(scope.0 as usize)
            .cloned()
            .ok_or(SymbolModelError::UnknownScope(scope))
    }

    pub fn find_in_scope(
        &self,
        scope: ScopeId,
        namespace: SymbolNamespace,
        name: &str,
    ) -> Result<Option<SymbolId>, SymbolModelError> {
        self.scope(scope)?;
        let Some(name) = self.lookup_name(name) else {
            return Ok(None);
        };
        Ok(self.find_interned_in_scope(scope, namespace, name))
    }

    pub(crate) fn find_interned_in_scope(
        &self,
        scope: ScopeId,
        namespace: SymbolNamespace,
        name: InternedNameId,
    ) -> Option<SymbolId> {
        self.symbols_by_key
            .get(&SymbolKey {
                scope,
                name,
                namespace,
            })
            .copied()
            .or_else(|| {
                if namespace != SymbolNamespace::Local {
                    return None;
                }
                let mut members = self.enum_members_named(scope, name);
                let first = members.next()?;
                members.next().is_none().then_some(first)
            })
    }

    pub(crate) fn enum_member_in_scope(
        &self,
        scope: ScopeId,
        owner: &str,
        name: &str,
    ) -> Option<SymbolId> {
        let key = (scope, self.lookup_name(name)?, self.lookup_name(owner)?);
        self.enum_members.get(&key).copied()
    }

    pub(crate) fn enum_members_named(
        &self,
        scope: ScopeId,
        name: InternedNameId,
    ) -> impl Iterator<Item = SymbolId> + '_ {
        self.enum_members
            .range((scope, name, InternedNameId(0))..=(scope, name, InternedNameId(u32::MAX)))
            .map(|(_, symbol)| *symbol)
    }

    /// Walk the parent chain from `scope` upward, returning the nearest match.
    pub fn resolve_in_scope_chain(
        &self,
        scope: ScopeId,
        namespace: SymbolNamespace,
        name: &str,
    ) -> Result<Option<SymbolId>, SymbolModelError> {
        let Some(name) = self.lookup_name(name) else {
            return Ok(None);
        };
        let mut current = Some(scope);
        while let Some(scope_id) = current {
            let scope = self.scope(scope_id)?;
            if let Some(symbol) = self.find_interned_in_scope(scope_id, namespace, name) {
                return Ok(Some(symbol));
            }
            current = scope.parent;
        }
        Ok(None)
    }
}

pub fn fold_identifier(name: &str) -> String {
    name.to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn looking_up_many_procedure_scopes_does_not_scan_unrelated_symbols() {
        let mut table = SymbolTable::new();
        let module = table
            .add_scope(ScopeKind::Module, table.global_scope(), Some("Module1"))
            .unwrap();
        let procedures: Vec<_> = (0..32_768)
            .map(|_| {
                let procedure = table.add_scope(ScopeKind::Procedure, module, None).unwrap();
                let declare = |table: &mut SymbolTable, name| {
                    table
                        .declare_symbol(
                            procedure,
                            SymbolNamespace::Local,
                            SymbolKind::Local,
                            name,
                            SourceProvenance::default(),
                            SymbolImpl::None,
                        )
                        .unwrap()
                };
                let first = declare(&mut table, "first");
                let second = declare(&mut table, "second");
                (procedure, [first, second])
            })
            .collect();

        let start = Instant::now();
        for (procedure, symbols) in procedures {
            assert_eq!(table.symbols_in_scope(procedure).unwrap(), symbols);
        }
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    }
}
