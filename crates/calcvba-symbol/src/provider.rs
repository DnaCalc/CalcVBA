//! The `Provider` trait, the `ResolutionEnvironment`, and the wiring that stands
//! up the full scope chain. `resolve` is the single source-agnostic lookup site:
//! it walks the source scope chain, then the ordered providers — it never
//! branches on source kind.

use std::sync::Arc;

use calcvba_bundle::ProjectMemberKind;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use calcvba_syntax::{Parse, SyntaxKind, SyntaxNode};

use crate::binding::{Binding, DispatchRoute};
use crate::cond_comp;
use crate::const_eval::{
    ExternalConstProject, ExternalConstValue, ExternalConstants, FoldedOptionalDefaults,
};
use crate::manifest::{ModuleKind, ProjectReference, SymbolProjectManifest};
use crate::model::{
    ScopeId, ScopeKind, SymbolId, SymbolImpl, SymbolKind, SymbolModelError, SymbolNamespace,
    SymbolTable, Visibility, fold_identifier,
};
use crate::providers::com::{ComTypeLibProvider, SharedTypeLib};
use crate::providers::host::HostProvider;
use crate::providers::portable_library::{self, PortableLibraryProvider};
use crate::providers::project::ProjectProvider;
use crate::providers::surface_provider::SurfaceProvider;
use crate::providers::vba_library::{
    MacLibraryProvider, RegExpLibraryProvider, VBSCRIPT_REGEXP_LIBRARY, VbaLibraryProvider,
};
use crate::scanner::{self, ModuleScan};
use crate::signature::{SignatureTable, VarTypeRef};
use crate::surface::{
    ProjectExportSurface, SurfaceMember, synthesize_export_surface,
    synthesize_project_class_dispatch_members,
};

/// The context a resolution happens in: the innermost source scope and, for
/// member access, the receiver's static type.
#[derive(Debug, Clone)]
pub struct ResolutionContext {
    pub scope: ScopeId,
    pub receiver: Option<VarTypeRef>,
}

impl ResolutionContext {
    pub fn at(scope: ScopeId) -> Self {
        Self {
            scope,
            receiver: None,
        }
    }
}

/// A non-source scope filler. Each provider owns one link of the chain and is
/// queried by the environment; adding a source is adding one of these.
pub trait Provider: Send + Sync {
    fn source_event_metadata(
        &self,
        _recv: &VarTypeRef,
    ) -> Option<Vec<calcvba_com::TypeLibEventMetadata>> {
        None
    }
    /// Whether `type_name` is the class of an application object this provider owns.
    fn is_app_object_type(&self, type_name: &str) -> bool {
        let _ = type_name;
        false
    }
    /// Whether `type_name` is an extensible interface this provider owns: a member it does
    /// not declare binds late, by name.
    fn is_extensible_object_type(&self, type_name: &str) -> bool {
        let _ = type_name;
        false
    }
    /// Whether `type_name` is an interface this provider owns that declares a
    /// `DISPID_EVALUATE` (-5) member, which evaluates `x.[text]` (Excel's `Worksheet`).
    fn declares_evaluate_member(&self, type_name: &str) -> bool {
        let _ = type_name;
        false
    }
    /// The application object (`(type_name, class)`) that evaluates this provider's foreign
    /// names `[text]`: one whose interface has a `DISPID_EVALUATE` (-5) member.
    fn foreign_evaluator(&self) -> Option<(String, String)> {
        None
    }
    /// Whether `name` is the name of a type library this provider stands for (`Excel`), which
    /// qualifies the library's names (`Excel.Range`, `Excel.xlUp`).
    fn is_library_name(&self, name: &str) -> bool {
        let _ = name;
        false
    }
    /// Resolve a bare name in this provider's scope.
    fn resolve(&self, name: &str) -> Option<Binding> {
        let _ = name;
        None
    }
    /// True when this provider owns more than one equally viable bare-name
    /// candidate and lookup must stop with a VBA-style ambiguous-name diagnostic.
    fn has_ambiguous_unqualified_name(&self, name: &str) -> bool {
        let _ = name;
        false
    }
    /// Resolve `recv.name` against this provider (member access).
    fn resolve_member(
        &self,
        recv: &VarTypeRef,
        name: &str,
        want: Option<ProjectMemberKind>,
    ) -> Option<Binding> {
        let _ = (recv, name, want);
        None
    }
    /// Resolve a 1/2/3-part qualified name (`Module.Member`, `Project.Module.Member`).
    fn resolve_qualified(&self, parts: &[&str]) -> Option<Binding> {
        let _ = parts;
        None
    }
    /// The names of the members `recv`'s type declares, when this provider owns
    /// the type, in declaration order (each name once). For listing members to
    /// an editor; [`Provider::resolve_member`] stays the lookup.
    fn member_names(&self, recv: &VarTypeRef) -> Option<Vec<String>> {
        let _ = recv;
        None
    }
    /// Every name the library this provider stands for declares, as the library
    /// spells it: its own name, its types, members and constants. For an editor
    /// that spells a name as its library does (the VBE's case normalisation).
    fn library_spellings(&self) -> Vec<String> {
        Vec::new()
    }
    /// Resolve the default member of `recv`'s type, if this provider owns it.
    fn resolve_default_member(&self, recv: &VarTypeRef) -> Option<Binding> {
        let _ = recv;
        None
    }
    /// Resolve the default member of `recv`'s type for a specific call-site
    /// accessor. `None` is a read-context lookup and should not pick a write-only
    /// descriptor when a provider can distinguish accessors.
    fn resolve_default_member_kind(
        &self,
        recv: &VarTypeRef,
        want: Option<ProjectMemberKind>,
    ) -> Option<Binding> {
        let binding = self.resolve_default_member(recv)?;
        match (want, &binding.route) {
            (None, _) => Some(binding),
            (Some(kind), crate::binding::DispatchRoute::ProjectMember { kind: have })
            | (Some(kind), crate::binding::DispatchRoute::ExternMember { kind: have, .. })
            | (
                Some(kind),
                crate::binding::DispatchRoute::ComMember {
                    member_kind: have, ..
                },
            ) if kind == *have => Some(binding),
            _ => None,
        }
    }
    /// Enumerate the source events of `recv`'s type, if this provider owns it, as
    /// `(folded event name, event token/dispid)`. The token is the value the
    /// runtime keys subscriptions on (it is what `subscribe_event` is called with),
    /// so a `WithEvents` sink built from this list routes a delivered callback for
    /// that dispid to its `<field>_<EventName>` handler. Returns `None` when this
    /// provider does not own the type (so the chain can keep searching).
    fn source_events(&self, recv: &VarTypeRef) -> Option<Vec<(String, i32)>> {
        let _ = recv;
        None
    }
    /// If `name` is a creatable COM coclass this provider owns, return its
    /// activation ProgID (so `New <coclass>` can lower to `CreateObject`).
    fn resolve_coclass(&self, name: &str) -> Option<String> {
        let _ = name;
        None
    }
    /// True when `type_name` is a statically known object type owned by this
    /// provider. A missing member on such a type is an error surface, not an
    /// untyped late-bound dispatch fallback.
    fn is_known_object_type(&self, type_name: &str) -> bool {
        let _ = type_name;
        false
    }
    /// Retain the resolved nominal interface even when no member is called.
    fn object_interface(&self, type_name: &str) -> Option<calcvba_com::TypeLibInterfaceMetadata> {
        let _ = type_name;
        None
    }
    /// If `name` is a creatable coclass published by a *referenced project*, return
    /// its `(unit, class)` names so `New Lib.Widget` (or bare `New Widget`) lowers
    /// to a cross-bundle `NewExtern` against that project's bundle.
    fn resolve_extern_coclass(&self, name: &str) -> Option<(String, String)> {
        let _ = name;
        None
    }
    /// If `name` is a class (creatable or not) published by a *referenced project* or the
    /// built-in `VBA` library, return its canonical `(unit, class)` names (used to derive
    /// its COM interface IID for class-typed arrays).
    fn resolve_extern_class_identity(&self, name: &str) -> Option<(String, String)> {
        self.resolve_extern_coclass(name)
    }
    /// If `name` is a `VB_PredeclaredId` class published by a *referenced project*,
    /// return its `(unit, class)` names so a bare reference to the class name lowers
    /// to a cross-bundle `PredeclaredExtern` (the `ThisWorkbook` document-instance
    /// shape) against that project's bundle.
    fn resolve_extern_predeclared(&self, name: &str) -> Option<(String, String)> {
        let _ = name;
        None
    }
}

/// Which implementation serves `Scripting.Dictionary` (`CreateObject("Scripting.Dictionary")`,
/// `As Scripting.Dictionary`, and `As`/`New Dictionary` under a Scripting reference).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictionarySource {
    /// The platform's Scripting runtime through COM, as Excel uses it (Windows).
    Native,
    /// The engine's own VBA-source class, which touches nothing outside its memory: the fill
    /// library where there is no Scripting runtime, or where COM activation is not permitted.
    Engine,
}

impl DictionarySource {
    /// The platform's Scripting runtime on Windows, the engine class elsewhere.
    pub const fn platform_default() -> Self {
        if cfg!(windows) {
            Self::Native
        } else {
            Self::Engine
        }
    }
}

/// Resolves a typelib reference to its metadata blob. The default impl uses the
/// `calcvba-com` catalog; tests pass a fixture impl for determinism.
pub trait TypeLibResolver {
    fn resolve(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob>;
    /// [`Self::resolve`] in the form the compiler uses, with [`Self::interface_iid`]'s answer. A
    /// resolver that keeps what it read overrides this to share it between analyses; one that
    /// asks another resolver has to pass this on too, or nothing is shared.
    fn resolve_shared(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<SharedTypeLib> {
        let blob = self.resolve(request)?;
        let interface_iid = self.interface_iid(request, &blob);
        Some(SharedTypeLib::new(blob, interface_iid))
    }
    /// Where `Scripting.Dictionary` comes from for code bound against this resolver: the
    /// Scripting runtime on Windows, as Excel uses it, and the engine class elsewhere
    /// ([`DictionarySource::platform_default`]). A host that may not activate COM classes (Safe
    /// policy) keeps the engine class.
    fn dictionary_source(&self) -> DictionarySource {
        DictionarySource::platform_default()
    }
    /// Nominal identity from the same resolved metadata snapshot. Providers
    /// with an explicit type descriptor can retain even a memberless interface.
    fn interface_iid(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
        blob: &calcvba_com::TypeLibMetadataBlob,
    ) -> Option<calcvba_com::ComInterfaceIid> {
        if blob.members.is_empty() && !blob.events.is_empty() {
            let name = request.requested_coclass.as_deref()?;
            return calcvba_com::resolve_typelib_interface_metadata_from_identity(
                &blob.identity,
                name,
            )?
            .iid;
        }
        member_iid(blob)
    }
}

fn member_iid(blob: &calcvba_com::TypeLibMetadataBlob) -> Option<calcvba_com::ComInterfaceIid> {
    let iid = blob.members.first()?.interface_iid?;
    blob.members
        .iter()
        .all(|member| member.interface_iid == Some(iid))
        .then_some(iid)
}

/// Resolve from the shipped descriptors alone, including for interface IIDs.
/// This resolver needs no ambient native COM permissions.
pub struct EmbeddedTypeLibResolver;

impl TypeLibResolver for EmbeddedTypeLibResolver {
    fn resolve(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        calcvba_com::embedded_typelib_metadata(request)
    }

    fn interface_iid(
        &self,
        _: &calcvba_com::TypeLibResolveRequest,
        blob: &calcvba_com::TypeLibMetadataBlob,
    ) -> Option<calcvba_com::ComInterfaceIid> {
        member_iid(blob)
    }

    fn dictionary_source(&self) -> DictionarySource {
        DictionarySource::Engine
    }
}

/// The default resolver: drive the real `calcvba-com` typelib catalog.
pub struct CatalogTypeLibResolver;

impl TypeLibResolver for CatalogTypeLibResolver {
    fn resolve(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        let identity = calcvba_com::resolve_known_typelib_identity(request)?;
        Some(calcvba_com::build_typelib_metadata(&identity))
    }
}

const NAMESPACE_PRIORITY: &[SymbolNamespace] = &[
    SymbolNamespace::Local,
    SymbolNamespace::Parameter,
    SymbolNamespace::Procedure,
    SymbolNamespace::Member,
    SymbolNamespace::Type,
    SymbolNamespace::Module,
    SymbolNamespace::Project,
    SymbolNamespace::Library,
];

/// One module's parsed CST, retained on the environment so the binder lowers the
/// **same** tree the scanner resolved against — parsed once. Both active and
/// referenced-project modules are retained: the binder lowers every project's
/// bodies into the single bundle (cross-project references are devirtualized into
/// one image), so it needs every CST, tagged with its origin.
pub struct ModuleCst {
    pub project_name: String,
    /// The name the module was scanned under (a source `Attribute VB_Name` overrides the
    /// manifest's).
    pub module_name: String,
    /// The module's index in its project's manifest `modules`: its own name and text.
    pub source_index: usize,
    pub module_scope: ScopeId,
    pub parse: Parse,
    /// `true` for the active project; `false` for a referenced project.
    pub is_active: bool,
    pub module_kind: ModuleKind,
    pub is_exposed: bool,
}

/// A borrowed view of a retained module CST (the `parse.syntax()` red root).
pub struct ModuleCstRef<'a> {
    /// The project the module belongs to: the active project or a referenced one.
    pub project_name: &'a str,
    pub module_name: &'a str,
    /// The module's index in its project's manifest `modules`.
    pub source_index: usize,
    pub module_scope: ScopeId,
    pub syntax: SyntaxNode<'a>,
    pub is_active: bool,
    pub module_kind: ModuleKind,
    pub is_exposed: bool,
}

pub struct ResolutionEnvironment {
    pub symbols: SymbolTable,
    pub signatures: SignatureTable,
    providers: Vec<Arc<dyn Provider>>,
    /// Module CSTs (parsed once during build): active project first (manifest
    /// order), then each referenced project (reference order). `modules()` yields
    /// the active ones; `all_modules()` yields every module.
    module_csts: Vec<ModuleCst>,
    /// Synthesized export surfaces — the active project's, then each referenced
    /// project's (same order as `manifest.reference_projects`). The binder reads
    /// these to build per-class dispid→method dispatch maps (WS-H).
    surfaces: Vec<ProjectExportSurface>,
    /// Dual-interface dispatch members (DISPIDs and vtable slots) for every active
    /// class/document module, keyed by folded class name — exposed or not (dc-yqq0.21).
    active_class_members: HashMap<String, Vec<SurfaceMember>>,
    /// Folded compile-time `Const`/`Enum`-member values for the whole closure
    /// (active + referenced), keyed by `SymbolId`. Const-folding is a published
    /// type-system property, computed once here and read uniformly by the binder.
    const_values: std::collections::HashMap<SymbolId, calcvba_bundle::coreir::CoreConst>,
    /// Folded `Optional` parameter defaults. Symbol-keyed defaults feed same-project
    /// omitted arguments; signature-keyed defaults feed export-surface publication
    /// for methods and individual property accessors.
    optional_defaults: FoldedOptionalDefaults,
    /// User-defined `Type` (UDT) field tables: folded type name → ordered
    /// `(folded field name, field type)`. The binder reads field index + type for
    /// `p.X` access and the field count for record allocation.
    udt_fields: HashMap<String, Vec<(String, crate::signature::VarTypeRef)>>,
    /// Folded UDT alias → canonical folded `project.module.type` name.
    canonical_udts: HashMap<String, String>,
    /// Folded UDT alias/canonical name → declared source-case UDT type name (e.g. `SlotPair`).
    udt_display_names: HashMap<String, String>,
    /// Folded declared enum type names, including module/project-qualified aliases.
    enum_types: HashSet<String>,
    /// Folded unqualified type names that have multiple public type-space owners,
    /// keyed by folded project name.
    ambiguous_type_names: HashMap<String, HashSet<String>>,
    /// Folded project names contributed by compiled reference surfaces. These
    /// references have no source scope, but still need to act as namespace
    /// qualifiers for `Lib.Widget` / `Lib.Module.Member`.
    external_project_names: HashSet<String>,
    unavailable_type_libraries: Vec<String>,
}

impl ResolutionEnvironment {
    /// The single source-agnostic lookup site: source scope chain, then providers
    /// in chain order (first hit wins → positional shadowing).
    pub fn resolve(&self, ctx: &ResolutionContext, name: &str) -> Option<Binding> {
        self.resolve_source(ctx, name, |_| true).or_else(|| {
            if self.has_ambiguous_source_enum_member(ctx.scope, name) {
                return None;
            }
            self.resolve_in_libraries(name)
        })
    }

    pub fn has_ambiguous_source_enum_member(&self, scope: ScopeId, name: &str) -> bool {
        let Some(name) = self.symbols.lookup_name(name) else {
            return false;
        };
        let mut current = Some(scope);
        while let Some(scope) = current {
            if self
                .symbols
                .enum_members_named(scope, name)
                .nth(1)
                .is_some()
            {
                return true;
            }
            current = self.symbols.scope(scope).ok().and_then(|s| s.parent);
        }
        false
    }

    pub fn resolve_enum_member_in_scope(
        &self,
        scope: ScopeId,
        owner: &str,
        name: &str,
    ) -> Option<Binding> {
        let symbol = self.symbols.enum_member_in_scope(scope, owner, name)?;
        Some(self.binding_for_symbol(symbol))
    }

    /// `name` resolved where a type is written (`As name`, `New name`): a variable or
    /// procedure of the same name is passed over.
    pub fn resolve_type_name(&self, ctx: &ResolutionContext, name: &str) -> Option<Binding> {
        self.resolve_source(ctx, name, SymbolKind::names_a_type)
            .or_else(|| self.resolve_in_libraries(name))
    }

    fn resolve_source(
        &self,
        ctx: &ResolutionContext,
        name: &str,
        accepts: impl Fn(SymbolKind) -> bool,
    ) -> Option<Binding> {
        // The innermost scope that declares `name` wins (a parameter shadows a module-level
        // `Const` of the same name); within one scope, the namespace priority decides.
        let name = self.symbols.lookup_name(name)?;
        let mut scope = Some(ctx.scope);
        while let Some(scope_id) = scope {
            for ns in NAMESPACE_PRIORITY {
                if let Some(symbol) = self.symbols.find_interned_in_scope(scope_id, *ns, name)
                    && self.symbols.symbol(symbol).is_some_and(|s| accepts(s.kind))
                {
                    return Some(self.binding_for_symbol(symbol));
                }
            }
            scope = self.symbols.scope(scope_id).ok().and_then(|s| s.parent);
        }
        None
    }

    /// `name` resolved against the providers only (the referenced libraries), skipping the
    /// source scope chain: the lower tiers searched when a project match is discarded (the
    /// MS-VBAL §5.6.10 `Left` exception).
    pub fn resolve_in_libraries(&self, name: &str) -> Option<Binding> {
        for provider in &self.providers {
            if provider.has_ambiguous_unqualified_name(name) {
                return None;
            }
            if let Some(binding) = provider.resolve(name) {
                return Some(binding);
            }
        }
        None
    }

    /// True when an ordered provider would reject `name` as ambiguous after the
    /// source scope chain fails to resolve it.
    pub fn has_ambiguous_unqualified_name(&self, name: &str) -> bool {
        self.providers
            .iter()
            .any(|provider| provider.has_ambiguous_unqualified_name(name))
    }

    /// The activation ProgID for a creatable COM coclass name (for `New <coclass>`).
    pub fn resolve_coclass(&self, name: &str) -> Option<String> {
        self.providers
            .iter()
            .find_map(|provider| provider.resolve_coclass(name))
    }

    pub fn is_known_object_type(&self, type_name: &str) -> bool {
        self.providers
            .iter()
            .any(|provider| provider.is_known_object_type(type_name))
    }

    pub fn has_unavailable_type_libraries(&self) -> bool {
        !self.unavailable_type_libraries.is_empty()
    }

    /// Referenced libraries whose metadata is unavailable to this environment.
    pub fn unavailable_type_libraries(&self) -> &[String] {
        &self.unavailable_type_libraries
    }

    /// A declared type or activation target that failed to resolve with an
    /// unavailable reference. An unqualified name cannot identify its owner.
    pub fn unavailable_type_library_for(&self, ty: &VarTypeRef) -> Option<String> {
        let name = match ty {
            VarTypeRef::Array(element) | VarTypeRef::FixedArray { element, .. } => {
                return self.unavailable_type_library_for(element);
            }
            VarTypeRef::Object(name) => name,
            _ => return None,
        };
        if self.unavailable_type_libraries.is_empty()
            || ["object", "iunknown", "idispatch", "any"]
                .iter()
                .any(|builtin| name.eq_ignore_ascii_case(builtin))
            || self.is_known_object_type(name)
            || self.resolve_extern_class_identity(name).is_some()
            || self.is_udt(name)
            || self.is_enum_type(name)
        {
            return None;
        }
        let local_name = match name.split_once('.') {
            Some((project, class)) if self.is_project_name(project) => Some(class),
            Some(_) => None,
            None => Some(name.as_str()),
        };
        if local_name.is_some_and(|local_name| {
            self.modules().any(|module| {
                matches!(
                    module.module_kind,
                    ModuleKind::Class | ModuleKind::Document | ModuleKind::Form
                ) && module.module_name.eq_ignore_ascii_case(local_name)
            })
        }) {
            return None;
        }
        match name.split_once('.') {
            Some((library, _)) => self
                .unavailable_type_libraries
                .iter()
                .find(|missing| missing.eq_ignore_ascii_case(library))
                .map(|missing| format!("Type library {missing} is unavailable")),
            None => Some(format!(
                "Type {name} cannot be resolved with these type libraries unavailable: {}",
                self.unavailable_type_libraries.join(", ")
            )),
        }
    }
    /// The application object that evaluates an unqualified foreign name `[text]`: the first,
    /// in reference order, whose interface has a `DISPID_EVALUATE` member (Excel's `Global`).
    pub fn foreign_evaluator(&self) -> Option<(String, String)> {
        self.providers
            .iter()
            .find_map(|provider| provider.foreign_evaluator())
    }
    /// Whether `type_name` is the class of a library's application object.
    pub fn is_app_object_type(&self, type_name: &str) -> bool {
        self.providers
            .iter()
            .any(|provider| provider.is_app_object_type(type_name))
    }
    /// Whether `type_name` is an extensible COM interface (`Excel.Application`): a member
    /// it does not declare binds late, by name, as VBA does.
    pub fn is_extensible_object_type(&self, type_name: &str) -> bool {
        self.providers
            .iter()
            .any(|provider| provider.is_extensible_object_type(type_name))
    }
    /// Whether `type_name`'s interface declares a `DISPID_EVALUATE` member, which evaluates
    /// `x.[text]` even when the interface is not extensible (Excel's `Worksheet`).
    pub fn declares_evaluate_member(&self, type_name: &str) -> bool {
        self.providers
            .iter()
            .any(|provider| provider.declares_evaluate_member(type_name))
    }
    /// Every name the referenced libraries declare, as each spells it, in
    /// provider order (see [`Provider::library_spellings`]).
    pub fn library_spellings(&self) -> Vec<String> {
        self.providers
            .iter()
            .flat_map(|provider| provider.library_spellings())
            .collect()
    }
    /// The member names the first provider owning `recv`'s type declares.
    pub fn member_names(&self, recv: &VarTypeRef) -> Option<Vec<String>> {
        self.providers
            .iter()
            .find_map(|provider| provider.member_names(recv))
    }
    pub fn object_interface(
        &self,
        type_name: &str,
    ) -> Option<calcvba_com::TypeLibInterfaceMetadata> {
        self.providers
            .iter()
            .find_map(|provider| provider.object_interface(type_name))
    }

    /// The `(unit, class)` of a creatable coclass published by a referenced project
    /// (for `New Lib.Widget` / bare `New Widget` → a cross-bundle `NewExtern`).
    pub fn resolve_extern_coclass(&self, name: &str) -> Option<(String, String)> {
        self.providers
            .iter()
            .find_map(|provider| provider.resolve_extern_coclass(name))
    }

    /// The canonical `(unit, class)` of any class published by a referenced project or
    /// the built-in `VBA` library (creatable or not).
    pub fn resolve_extern_class_identity(&self, name: &str) -> Option<(String, String)> {
        self.providers
            .iter()
            .find_map(|provider| provider.resolve_extern_class_identity(name))
    }

    /// The `(unit, class)` of a `VB_PredeclaredId` class published by a referenced
    /// project (for a bare class-name reference → a cross-bundle `PredeclaredExtern`).
    pub fn resolve_extern_predeclared(&self, name: &str) -> Option<(String, String)> {
        self.providers
            .iter()
            .find_map(|provider| provider.resolve_extern_predeclared(name))
    }

    /// Resolve `recv.name` (member access) against the providers.
    pub fn resolve_member(
        &self,
        recv: &VarTypeRef,
        name: &str,
        want: Option<ProjectMemberKind>,
    ) -> Option<Binding> {
        self.providers.iter().find_map(|provider| {
            provider
                .resolve_member(recv, name, want)
                .filter(|binding| self.binding_visible_without_source_context(binding))
        })
    }

    /// Resolve `recv.name` from a source scope, applying source-project
    /// visibility rules to project members returned by providers.
    pub fn resolve_member_from_scope(
        &self,
        scope: ScopeId,
        recv: &VarTypeRef,
        name: &str,
        want: Option<ProjectMemberKind>,
    ) -> Option<Binding> {
        self.providers.iter().find_map(|provider| {
            provider
                .resolve_member(recv, name, want)
                .filter(|binding| self.binding_visible_from_scope(scope, binding))
        })
    }

    /// Resolve a qualified name (`Module.Member` / `Project.Module.Member`).
    pub fn resolve_qualified(&self, parts: &[&str]) -> Option<Binding> {
        self.providers
            .iter()
            .find_map(|provider| provider.resolve_qualified(parts))
    }

    /// Resolve the default member of `recv`'s type (for `obj` used in value
    /// context). COM: the `[id(0)]` member; project: the `VB_UserMemId = 0` member.
    pub fn resolve_default_member(&self, recv: &VarTypeRef) -> Option<Binding> {
        self.providers.iter().find_map(|provider| {
            provider
                .resolve_default_member(recv)
                .filter(|binding| self.binding_visible_without_source_context(binding))
        })
    }

    pub fn resolve_default_member_from_scope(
        &self,
        scope: ScopeId,
        recv: &VarTypeRef,
    ) -> Option<Binding> {
        self.providers.iter().find_map(|provider| {
            provider
                .resolve_default_member(recv)
                .filter(|binding| self.binding_visible_from_scope(scope, binding))
        })
    }

    /// Resolve the default member for a specific accessor. `None` is read context.
    pub fn resolve_default_member_kind(
        &self,
        recv: &VarTypeRef,
        want: Option<ProjectMemberKind>,
    ) -> Option<Binding> {
        self.providers.iter().find_map(|provider| {
            provider
                .resolve_default_member_kind(recv, want)
                .filter(|binding| self.binding_visible_without_source_context(binding))
        })
    }

    pub fn resolve_default_member_kind_from_scope(
        &self,
        scope: ScopeId,
        recv: &VarTypeRef,
        want: Option<ProjectMemberKind>,
    ) -> Option<Binding> {
        self.providers.iter().find_map(|provider| {
            provider
                .resolve_default_member_kind(recv, want)
                .filter(|binding| self.binding_visible_from_scope(scope, binding))
        })
    }

    /// Enumerate the source events of a COM coclass named `source_name` (the
    /// declared type of a `WithEvents` field), as `(folded event name, event
    /// token/dispid)`. Used by the binder to build `EventRoute`s for a COM-source
    /// `WithEvents` sink. Returns `None` when no provider owns the type (e.g. it is
    /// an active/referenced project class, handled by the binder's own branches).
    pub fn com_source_events(&self, source_name: &str) -> Option<Vec<(String, i32)>> {
        let recv = VarTypeRef::Object(source_name.to_string());
        let mut saw_owner = false;
        for provider in &self.providers {
            let Some(events) = provider.source_events(&recv) else {
                continue;
            };
            saw_owner = true;
            if !events.is_empty() {
                return Some(events);
            }
        }
        saw_owner.then(Vec::new)
    }
    pub fn com_source_event_metadata(
        &self,
        source_name: &str,
    ) -> Option<Vec<calcvba_com::TypeLibEventMetadata>> {
        let recv = VarTypeRef::Object(source_name.into());
        self.providers
            .iter()
            .filter_map(|provider| provider.source_event_metadata(&recv))
            .find(|events| !events.is_empty())
    }

    pub fn push_provider(&mut self, provider: Box<dyn Provider>) {
        self.providers.push(provider.into());
    }

    /// The active-project module CSTs, parsed once during build. The binder walks
    /// these (no re-parse) to lower each module against the resolution it shares.
    pub fn modules(&self) -> impl Iterator<Item = ModuleCstRef<'_>> {
        self.all_modules().filter(|m| m.is_active)
    }

    /// Every retained module CST — active project first, then each referenced
    /// project (reference order). The binder lowers all of them into the single
    /// bundle (referenced bodies are devirtualization targets).
    pub fn all_modules(&self) -> impl Iterator<Item = ModuleCstRef<'_>> {
        self.module_csts.iter().map(|m| ModuleCstRef {
            project_name: &m.project_name,
            module_name: &m.module_name,
            source_index: m.source_index,
            module_scope: m.module_scope,
            syntax: m.parse.syntax(),
            is_active: m.is_active,
            module_kind: m.module_kind,
            is_exposed: m.is_exposed,
        })
    }

    /// The synthesized export surfaces (active first, then referenced projects).
    pub fn export_surfaces(&self) -> &[ProjectExportSurface] {
        &self.surfaces
    }

    /// Dual-interface dispatch members (DISPIDs and vtable slots) for an active
    /// class or document module, whether or not it is COM-exposed.
    pub fn class_dispatch_members(&self, class_name: &str) -> Option<&[SurfaceMember]> {
        self.active_class_members
            .get(&crate::model::fold_identifier(class_name))
            .map(Vec::as_slice)
    }

    /// The folded compile-time value of a `Const` / `Enum` member symbol (anywhere
    /// in the closure), if it folded to a constant.
    pub fn const_value(&self, sym: SymbolId) -> Option<&calcvba_bundle::coreir::CoreConst> {
        self.const_values.get(&sym)
    }

    /// The folded default of optional parameter `index` of procedure `proc`, if it
    /// has an explicit (foldable) default expression.
    pub fn optional_default(
        &self,
        proc: SymbolId,
        index: usize,
    ) -> Option<&calcvba_bundle::coreir::CoreConst> {
        self.optional_defaults.by_proc.get(&(proc, index))
    }

    /// Like [`Self::optional_default`] for a Property Let/Set accessor call.
    pub fn optional_default_for_put(
        &self,
        proc: SymbolId,
        index: usize,
    ) -> Option<&calcvba_bundle::coreir::CoreConst> {
        self.optional_defaults.by_put_proc.get(&(proc, index))
    }

    /// Is `name` (any case) a user-defined `Type`?
    pub fn is_udt(&self, name: &str) -> bool {
        self.udt_fields
            .contains_key(&crate::model::fold_identifier(name))
    }

    /// The canonical folded name of UDT `name` (`project.module.type`), if it is one.
    pub fn canonical_udt_name(&self, name: &str) -> Option<&str> {
        self.canonical_udts
            .get(&crate::model::fold_identifier(name))
            .map(String::as_str)
    }

    /// The declared source-case name of UDT `name` (e.g. `SlotPair`), if it is one.
    pub fn udt_display_name(&self, name: &str) -> Option<&str> {
        self.udt_display_names
            .get(&crate::model::fold_identifier(name))
            .map(String::as_str)
    }

    /// Is `name` (any case) a declared enum type?
    pub fn is_enum_type(&self, name: &str) -> bool {
        let folded = crate::model::fold_identifier(name);
        self.enum_types.contains(&folded)
            || (!self.udt_fields.contains_key(&folded)
                && !self.enum_types.contains(&folded)
                && crate::providers::vba_library::is_library_enum_type(&folded))
    }

    /// Is an unqualified type reference ambiguous across public type-space owners?
    pub fn has_ambiguous_type_name(&self, name: &str) -> bool {
        let folded = crate::model::fold_identifier(name);
        self.ambiguous_type_names
            .values()
            .any(|names| names.contains(&folded))
    }

    /// Is `name` (any case) an active or referenced VBA project name?
    /// Whether `name` is a referenced type library's name (`Excel`): a qualifier of its names.
    pub fn is_library_name(&self, name: &str) -> bool {
        self.providers
            .iter()
            .any(|provider| provider.is_library_name(name))
    }

    pub fn is_project_name(&self, name: &str) -> bool {
        let target = crate::model::fold_identifier(name);
        if self.external_project_names.contains(&target) {
            return true;
        }
        self.symbols.scopes().iter().any(|scope| {
            matches!(
                scope.kind,
                ScopeKind::Project | ScopeKind::ReferencedProject
            ) && scope
                .name
                .and_then(|id| self.symbols.name(id))
                .is_some_and(|scope_name| scope_name.folded == target)
        })
    }

    /// The field count of UDT `name` (for record allocation).
    pub fn udt_field_count(&self, name: &str) -> Option<usize> {
        self.udt_fields
            .get(&crate::model::fold_identifier(name))
            .map(Vec::len)
    }

    /// All fields of UDT `name` in declaration order, as (folded name, type) —
    /// for recursively default-initializing nested-UDT fields as records.
    pub fn udt_field_list(&self, name: &str) -> Option<&[(String, crate::signature::VarTypeRef)]> {
        self.udt_fields
            .get(&crate::model::fold_identifier(name))
            .map(Vec::as_slice)
    }

    /// The (index, type) of field `field` in UDT `name`, for `p.<field>` access.
    pub fn udt_field(
        &self,
        name: &str,
        field: &str,
    ) -> Option<(usize, &crate::signature::VarTypeRef)> {
        let fields = self.udt_fields.get(&crate::model::fold_identifier(name))?;
        let folded = crate::model::fold_identifier(field);
        fields
            .iter()
            .enumerate()
            .find_map(|(i, (f, ty))| (*f == folded).then_some((i, ty)))
    }

    /// Find a module scope by (case-insensitive) name — convenience for callers
    /// that resolve names as seen from inside a given module.
    pub fn module_scope(&self, name: &str) -> Option<ScopeId> {
        let target = crate::model::fold_identifier(name);
        self.symbols.scopes().iter().find_map(|scope| {
            if scope.kind != ScopeKind::Module {
                return None;
            }
            let scope_name = scope.name.and_then(|id| self.symbols.name(id))?;
            (scope_name.folded == target).then_some(scope.id)
        })
    }

    fn binding_for_symbol(&self, id: SymbolId) -> Binding {
        let Some(symbol) = self.symbols.symbol(id) else {
            return Binding::new(Some(id), DispatchRoute::Unresolved);
        };
        let route = match &symbol.imp {
            SymbolImpl::Native(native) => DispatchRoute::Native(*native),
            SymbolImpl::Structural(structural) => DispatchRoute::Structural(*structural),
            SymbolImpl::Declare(declare) => DispatchRoute::Declare {
                descriptor_id: declare.descriptor_id,
            },
            // A property resolves (by default, read context) to its Get accessor;
            // the binder selects Let/Set for assignment from the symbol's group.
            SymbolImpl::Property(_) => DispatchRoute::ProjectMember {
                kind: ProjectMemberKind::PropertyGet,
            },
            SymbolImpl::Signature(_)
            | SymbolImpl::DeclaredType(_)
            | SymbolImpl::None
            | SymbolImpl::ComClass(_)
            | SymbolImpl::Predeclared(_) => match symbol.kind {
                SymbolKind::Procedure | SymbolKind::Function | SymbolKind::Event => {
                    DispatchRoute::ProjectMember {
                        kind: ProjectMemberKind::Method,
                    }
                }
                _ => DispatchRoute::Value,
            },
        };
        Binding::new(Some(id), route)
    }

    fn binding_visible_from_scope(&self, caller_scope: ScopeId, binding: &Binding) -> bool {
        let Some(symbol) = binding.symbol.and_then(|id| self.symbols.symbol(id)) else {
            return true;
        };
        if symbol.visibility != Some(Visibility::Private) {
            return true;
        }
        let Some(caller_module) = self.enclosing_module_scope(caller_scope) else {
            return false;
        };
        let Some(member_module) = self.enclosing_module_scope(symbol.scope) else {
            return false;
        };
        // A form's code reaches its Private members by their bare names only: through
        // `Me.` (a reference typed as the form) it sees the form's public interface
        // (Excel 16.0.20625.20174, VBE Debug > Compile: `Me.total` on `Private total`
        // is "Method or data member not found"; on `Public total` it compiles).
        caller_module == member_module && !self.is_form_module_scope(member_module)
    }

    fn is_form_module_scope(&self, scope: ScopeId) -> bool {
        self.module_csts
            .iter()
            .any(|m| m.module_scope == scope && m.module_kind == ModuleKind::Form)
    }

    fn binding_visible_without_source_context(&self, binding: &Binding) -> bool {
        binding
            .symbol
            .and_then(|id| self.symbols.symbol(id))
            .is_none_or(|symbol| symbol.visibility != Some(Visibility::Private))
    }

    fn enclosing_module_scope(&self, scope: ScopeId) -> Option<ScopeId> {
        let mut current = Some(scope);
        while let Some(scope_id) = current {
            let scope = self.symbols.scope(scope_id).ok()?;
            if scope.kind == ScopeKind::Module {
                return Some(scope_id);
            }
            current = scope.parent;
        }
        None
    }
}

/// What to look up for the type library `reference` names; none for another kind of reference.
pub fn type_library_request(
    reference: &ProjectReference,
) -> Option<calcvba_com::TypeLibResolveRequest> {
    match reference {
        ProjectReference::TypeLibrary {
            name,
            guid,
            version_major,
            version_minor,
            lcid,
            import_lib,
        } => Some(calcvba_com::TypeLibResolveRequest {
            reference_name: name.clone(),
            requested_coclass: None,
            importlib_hint: import_lib.clone(),
            // A reference given by name alone (`Scripting`) is the library of that name.
            libid_hint: guid.clone().or_else(|| {
                import_lib
                    .is_none()
                    .then(|| portable_library::find(name, None, *version_major)?.first_id())?
            }),
            major_version_hint: *version_major,
            minor_version_hint: *version_minor,
            lcid_hint: *lcid,
        }),
        _ => None,
    }
}

struct ImportedLibraries {
    providers: Vec<Arc<dyn Provider>>,
    enum_types: Vec<String>,
    unavailable: Vec<String>,
}

fn imported_libraries(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    used_type_names: &HashSet<String>,
) -> ImportedLibraries {
    let mut library_requests: HashMap<String, calcvba_com::TypeLibResolveRequest> = HashMap::new();
    let mut type_library_roots = Vec::new();
    let mut host_roots = Vec::new();
    for reference in &manifest.references {
        if let Some(request) = type_library_request(reference) {
            library_requests
                .entry(fold_identifier(&request.reference_name))
                .or_insert_with(|| request.clone());
            type_library_roots.push(request);
        }
        if let ProjectReference::HostInjected {
            referenced_project_name,
        } = reference
        {
            // A host-injected reference that names a registered typelib contributes
            // the host object model (Application/ThisWorkbook) via the same path.
            let (reference_name, requested_coclass) = referenced_project_name
                .rsplit_once('.')
                .map(|(library, coclass)| (library.to_string(), Some(coclass.to_string())))
                .unwrap_or_else(|| (referenced_project_name.clone(), None));
            host_roots.push(calcvba_com::TypeLibResolveRequest {
                reference_name,
                requested_coclass,
                importlib_hint: None,
                libid_hint: None,
                major_version_hint: None,
                minor_version_hint: None,
                lcid_hint: None,
            });
        }
    }
    let (com_providers, mut unavailable_type_libraries) = resolve_typelib_provider_closures(
        typelibs,
        type_library_roots,
        &library_requests,
        used_type_names,
    );
    // VBScript_RegExp_55 and the libraries of the portable classes, with no registered type
    // library and where the engine serves the classes, are the engine's. MSForms comes with Office,
    // so the engine serves its class on a Windows PC without that too.
    let mut regexp_libraries = Vec::new();
    let mut portable_libraries = Vec::new();
    let engine_serves = typelibs.dictionary_source() == DictionarySource::Engine;
    for reference in &manifest.references {
        let ProjectReference::TypeLibrary {
            name,
            guid,
            version_major,
            ..
        } = reference
        else {
            continue;
        };
        if !unavailable_type_libraries
            .iter()
            .any(|missing| missing.eq_ignore_ascii_case(name))
        {
            continue;
        }
        let guid = guid.as_deref();
        if engine_serves
            && guid.map_or_else(
                || name.eq_ignore_ascii_case("VBScript_RegExp_55"),
                |guid| {
                    guid.trim()
                        .trim_matches(['{', '}'])
                        .eq_ignore_ascii_case(VBSCRIPT_REGEXP_LIBRARY)
                },
            )
        {
            regexp_libraries.push(name.clone());
        } else if let Some(library) = portable_library::find(name, guid, *version_major)
            && (engine_serves || library.comes_with_office())
        {
            portable_libraries.push((library, name.clone()));
        }
    }
    // A library the engine serves part of is still unavailable to code that names the rest.
    unavailable_type_libraries.retain(|missing| {
        !regexp_libraries
            .iter()
            .chain(
                portable_libraries
                    .iter()
                    .filter(|(library, _)| library.is_complete())
                    .map(|(_, name)| name),
            )
            .any(|name| name.eq_ignore_ascii_case(missing))
    });
    let (host_blobs, _) =
        resolve_typelib_provider_closures(typelibs, host_roots, &library_requests, used_type_names);

    let enum_types = portable_libraries
        .iter()
        .flat_map(|(library, name)| library.enum_type_aliases(name))
        .chain(com_providers.iter().flat_map(|com| com.enum_type_aliases()))
        .collect();
    let mut providers: Vec<Arc<dyn Provider>> = Vec::new();
    for library in regexp_libraries {
        providers.push(Arc::new(RegExpLibraryProvider::new(library)));
    }
    for (library, name) in portable_libraries {
        providers.push(Arc::new(PortableLibraryProvider::new(library, name)));
    }
    providers.push(Arc::new(HostProvider::from_providers(host_blobs)));
    for com in com_providers {
        providers.push(com);
    }
    ImportedLibraries {
        providers,
        enum_types,
        unavailable: unavailable_type_libraries,
    }
}

fn resolve_typelib_provider_closures(
    typelibs: &dyn TypeLibResolver,
    requests: Vec<calcvba_com::TypeLibResolveRequest>,
    library_requests: &HashMap<String, calcvba_com::TypeLibResolveRequest>,
    used_type_names: &HashSet<String>,
) -> (Vec<Arc<ComTypeLibProvider>>, Vec<String>) {
    // VBA sees a referenced typelib's returned interfaces as part of the same
    // referenced library, or of another referenced type library when qualified
    // (`OtherLib.Iface`). Follow named object-return descriptors across the
    // project's referenced type libraries so chains like `a.B.C` bind early.
    let mut blobs = Vec::new();
    let mut unavailable = Vec::new();
    let mut queue = VecDeque::from(requests);
    let mut seen: HashSet<(String, Option<String>)> = HashSet::new();

    while let Some(request) = queue.pop_front() {
        let key = (
            fold_identifier(&request.reference_name),
            request
                .requested_coclass
                .as_ref()
                .map(|name| fold_identifier(name)),
        );
        if !seen.insert(key) {
            continue;
        }

        let Some(shared) = typelibs.resolve_shared(&request) else {
            if request.requested_coclass.is_none() {
                unavailable.push(request.reference_name);
            }
            continue;
        };

        let blob = shared.metadata();
        let reference_name = blob.identity.reference_name.clone();
        let importlib_hint = request.importlib_hint.clone();
        let libid_hint = request.libid_hint.clone();
        let major_version_hint = request.major_version_hint;
        let minor_version_hint = request.minor_version_hint;
        let lcid_hint = request.lcid_hint;
        let mut followups: Vec<(String, String)> = Vec::new();
        let mut followup_seen: HashSet<(String, String)> = HashSet::new();
        if request.requested_coclass.is_some() {
            for interface_name in returned_interface_names(blob) {
                push_typelib_followup(
                    &reference_name,
                    interface_name,
                    library_requests,
                    &mut followups,
                    &mut followup_seen,
                );
            }
        }
        // A library's application objects are always in scope: their members are names
        // (`Range`, `ThisWorkbook`), so each appobject coclass's own blob is loaded.
        if request.requested_coclass.is_none() {
            for app_object in &blob.app_objects {
                push_typelib_followup(
                    &reference_name,
                    app_object.coclass.clone(),
                    library_requests,
                    &mut followups,
                    &mut followup_seen,
                );
            }
        }
        for coclass_name in used_coclass_names(blob, used_type_names) {
            push_typelib_followup(
                &reference_name,
                coclass_name,
                library_requests,
                &mut followups,
                &mut followup_seen,
            );
        }
        // Explicit interface declarations need nominal IIDs even when no
        // procedure body uses a member and the type is not a coclass.
        let mut declared_interfaces = used_type_names
            .iter()
            .filter_map(|name| {
                let (library, interface) = name.split_once('.')?;
                library
                    .eq_ignore_ascii_case(&reference_name)
                    .then(|| interface.to_string())
            })
            .collect::<Vec<_>>();
        declared_interfaces.sort();
        for interface in declared_interfaces {
            push_typelib_followup(
                &reference_name,
                interface,
                library_requests,
                &mut followups,
                &mut followup_seen,
            );
        }
        for (target_lib, interface_name) in followups {
            if target_lib.eq_ignore_ascii_case(&reference_name) {
                queue.push_back(calcvba_com::TypeLibResolveRequest {
                    reference_name: reference_name.clone(),
                    requested_coclass: Some(interface_name),
                    importlib_hint: importlib_hint.clone(),
                    libid_hint: libid_hint.clone(),
                    major_version_hint,
                    minor_version_hint,
                    lcid_hint,
                });
            } else if let Some(base) = library_requests.get(&fold_identifier(&target_lib)) {
                queue.push_back(calcvba_com::TypeLibResolveRequest {
                    requested_coclass: Some(interface_name),
                    ..base.clone()
                });
            }
        }

        blobs.push(shared.provider());
    }

    (blobs, unavailable)
}

fn push_typelib_followup(
    reference_name: &str,
    name: String,
    library_requests: &HashMap<String, calcvba_com::TypeLibResolveRequest>,
    followups: &mut Vec<(String, String)>,
    seen: &mut HashSet<(String, String)>,
) {
    let Some((target_lib, normalized)) =
        normalize_typelib_followup_target(reference_name, &name, library_requests)
    else {
        return;
    };
    let folded_name = fold_identifier(&normalized);
    if matches!(folded_name.as_str(), "idispatch" | "iunknown") {
        return;
    }
    let key = (fold_identifier(&target_lib), folded_name);
    if seen.insert(key) {
        followups.push((target_lib, normalized));
    }
}

fn normalize_typelib_followup_target(
    reference_name: &str,
    name: &str,
    library_requests: &HashMap<String, calcvba_com::TypeLibResolveRequest>,
) -> Option<(String, String)> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((prefix, suffix)) = trimmed.split_once('.') {
        let prefix = prefix.trim();
        let suffix = suffix.trim();
        if suffix.is_empty() {
            return None;
        }
        if prefix.eq_ignore_ascii_case(reference_name) {
            return Some((reference_name.to_string(), suffix.to_string()));
        }
        if let Some(target) = library_requests.get(&fold_identifier(prefix)) {
            return Some((target.reference_name.clone(), suffix.to_string()));
        }
        return None;
    }
    Some((reference_name.to_string(), trimmed.to_string()))
}

fn returned_interface_names(blob: &calcvba_com::TypeLibMetadataBlob) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for member in &blob.members {
        if let Some(calcvba_com::TypeLibWireType::InterfacePointer { name }) =
            &member.return_wire_type
        {
            let trimmed = name.trim();
            if !trimmed.is_empty() && seen.insert(fold_identifier(trimmed)) {
                names.push(trimmed.to_string());
            }
        }
    }
    names
}

fn used_coclass_names(
    blob: &calcvba_com::TypeLibMetadataBlob,
    used_type_names: &HashSet<String>,
) -> Vec<String> {
    let reference = fold_identifier(&blob.identity.reference_name);
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for coclass in &blob.coclass_names {
        let folded = fold_identifier(coclass);
        if (used_type_names.contains(&folded)
            || used_type_names.contains(&format!("{reference}.{folded}")))
            && seen.insert(folded)
        {
            names.push(coclass.clone());
        }
    }
    names
}

#[derive(Default)]
struct TypeNameIndex {
    udt_fields: HashMap<String, Vec<(String, VarTypeRef)>>,
    /// Folded UDT alias (`ty`, `module.ty`, `project.module.ty`) → its declaration's
    /// canonical `project.module.ty`, so every spelling of one type is one type.
    canonical_udts: HashMap<String, String>,
    /// Folded UDT alias/canonical name → declared source-case type name.
    udt_display_names: HashMap<String, String>,
    public_bare_udts: HashSet<String>,
    enum_types: HashSet<String>,
    public_candidates: BTreeMap<String, BTreeMap<String, Vec<TypeNameCandidate>>>,
}

#[derive(Clone, Copy)]
struct TypeNameCandidate {
    owner: SymbolId,
}

impl TypeNameIndex {
    fn add_module(
        &mut self,
        symbols: &SymbolTable,
        project_name: &str,
        module_name: &str,
        scan: &ModuleScan,
        syntax: SyntaxNode<'_>,
    ) {
        let module_udts = scanner::with_module_type_scope(module_name, syntax, || {
            scanner::collect_udt_fields(&[syntax])
        });
        let module_folded = crate::model::fold_identifier(module_name);
        let project_folded = crate::model::fold_identifier(project_name);
        for member in &scan.members {
            if !matches!(member.kind, SymbolKind::Type | SymbolKind::Enum) {
                continue;
            }
            let name = member.name_folded.clone();
            let display_name = symbols
                .symbol(member.symbol)
                .and_then(|sym| symbols.name(sym.name))
                .map(|interned| interned.first_spelling.clone())
                .unwrap_or_else(|| name.clone());
            let aliases = [
                name.clone(),
                format!("{module_folded}.{name}"),
                format!("{project_folded}.{module_folded}.{name}"),
            ];
            match member.kind {
                SymbolKind::Type => {
                    if let Some(fields) = module_udts.get(&name) {
                        let canonical = aliases[2].clone();
                        // A bare name prefers the first Public type over a Private one:
                        // another module's unqualified reference cannot see the latter.
                        let public = member.visibility == Visibility::Public;
                        let replace_bare = public && self.public_bare_udts.insert(name.clone());
                        for (index, alias) in aliases.into_iter().enumerate() {
                            if index == 0 && replace_bare {
                                self.udt_fields.insert(alias.clone(), fields.clone());
                                self.canonical_udts.insert(alias.clone(), canonical.clone());
                                self.udt_display_names.insert(alias, display_name.clone());
                                continue;
                            }
                            self.udt_fields
                                .entry(alias.clone())
                                .or_insert_with(|| fields.clone());
                            self.canonical_udts
                                .entry(alias.clone())
                                .or_insert_with(|| canonical.clone());
                            self.udt_display_names
                                .entry(alias)
                                .or_insert_with(|| display_name.clone());
                        }
                    }
                }
                SymbolKind::Enum => {
                    for alias in aliases {
                        self.enum_types.insert(alias);
                    }
                }
                _ => {}
            }
            if member.visibility == Visibility::Public {
                self.public_candidates
                    .entry(project_folded.clone())
                    .or_default()
                    .entry(name)
                    .or_default()
                    .push(TypeNameCandidate {
                        owner: scan.module_symbol,
                    });
            }
        }
    }

    /// Decode the fields of a module's types again, now that the constants in their sizes have
    /// values.
    fn resolve_named_sizes(&mut self, module: &ModuleCst, sizes: scanner::NamedSizes) {
        let syntax = module.parse.syntax();
        let udts = scanner::with_named_sizes(sizes, || {
            scanner::with_module_type_scope(&module.module_name, syntax, || {
                scanner::collect_udt_fields(&[syntax])
            })
        });
        for (name, fields) in udts {
            let canonical = format!(
                "{}.{}.{name}",
                crate::model::fold_identifier(&module.project_name),
                crate::model::fold_identifier(&module.module_name),
            );
            for (alias, declared) in &self.canonical_udts {
                if *declared == canonical {
                    self.udt_fields.insert(alias.clone(), fields.clone());
                }
            }
        }
    }

    fn ambiguous_type_names(&self) -> HashMap<String, HashSet<String>> {
        self.public_candidates
            .iter()
            .filter_map(|(project_name, candidates_by_name)| {
                let names: HashSet<String> = candidates_by_name
                    .iter()
                    .filter(|(_, candidates)| has_competing_type_owners(candidates))
                    .map(|(name, _)| name.clone())
                    .collect();
                (!names.is_empty()).then(|| (project_name.clone(), names))
            })
            .collect()
    }
}

fn has_competing_type_owners(candidates: &[TypeNameCandidate]) -> bool {
    let Some(first) = candidates.first() else {
        return false;
    };
    candidates
        .iter()
        .skip(1)
        .any(|candidate| candidate.owner != first.owner)
}

/// Run `check` over each module in turn: with `collect`, its rejections go
/// to `errors` with the module's name; without, the first stops the build.
fn each_module<'m>(
    modules: impl IntoIterator<Item = &'m ModuleCst>,
    collect: bool,
    errors: &mut Vec<LocatedSymbolError>,
    mut check: impl FnMut(&'m ModuleCst, &mut scanner::ScanErrors) -> Result<(), SymbolModelError>,
) -> Result<(), Box<LocatedSymbolError>> {
    for module in modules {
        let mut found = scanner::ScanErrors {
            collect,
            ..scanner::ScanErrors::default()
        };
        check(module, &mut found).map_err(|error| {
            Box::new(LocatedSymbolError {
                error,
                module: Some(module.module_name.clone()),
                span: found.failed_at,
            })
        })?;
        errors.extend(
            found
                .errors
                .into_iter()
                .map(|(error, span)| LocatedSymbolError {
                    error,
                    module: Some(module.module_name.clone()),
                    span,
                }),
        );
    }
    Ok(())
}

/// The range of a procedure's (or other signature's) name, else the whole
/// declaration.
fn declared_name_range(node: SyntaxNode<'_>) -> Option<(u32, u32)> {
    node.proc_name_token()
        .map(|token| token.range())
        .or_else(|| node.significant_range())
}

fn validate_type_refs(
    modules: &[ModuleCst],
    ambiguous_type_names: &HashMap<String, HashSet<String>>,
    collect: bool,
    errors: &mut Vec<LocatedSymbolError>,
) -> Result<(), Box<LocatedSymbolError>> {
    each_module(modules, collect, errors, |module, found| {
        let project_name = crate::model::fold_identifier(&module.project_name);
        if let Some(names) = ambiguous_type_names.get(&project_name) {
            // A module's own Type/Enum shadows public types of other modules.
            let local = scanner::module_type_space_names(module.parse.syntax());
            let names: HashSet<String> = names.difference(&local).cloned().collect();
            if !names.is_empty() {
                validate_type_refs_in(module.parse.syntax(), &names, found)?;
            }
        }
        Ok(())
    })
}

fn validate_property_set_reference_types(
    modules: &[ModuleCst],
    udt_fields: &HashMap<String, Vec<(String, VarTypeRef)>>,
    collect: bool,
    errors: &mut Vec<LocatedSymbolError>,
) -> Result<(), Box<LocatedSymbolError>> {
    each_module(modules, collect, errors, |module, found| {
        validate_property_set_reference_types_in(module, module.parse.syntax(), udt_fields, found)
    })
}

fn validate_optional_udt_parameter_types(
    modules: &[ModuleCst],
    udt_fields: &HashMap<String, Vec<(String, VarTypeRef)>>,
    collect: bool,
    errors: &mut Vec<LocatedSymbolError>,
) -> Result<(), Box<LocatedSymbolError>> {
    each_module(modules, collect, errors, |module, found| {
        validate_optional_udt_parameter_types_in(module, module.parse.syntax(), udt_fields, found)
    })
}

fn validate_public_object_module_data_member_types(
    modules: &[ModuleCst],
    collect: bool,
    errors: &mut Vec<LocatedSymbolError>,
) -> Result<(), Box<LocatedSymbolError>> {
    let object_modules = object_module_type_visibility(modules);
    let exposed = modules
        .iter()
        .filter(|module| module.module_kind != ModuleKind::Procedural && module.is_exposed);
    each_module(exposed, collect, errors, |module, found| {
        validate_public_object_module_data_member_types_in(
            module,
            module.parse.syntax(),
            &object_modules,
            found,
        )
    })
}

fn validate_public_object_module_signature_member_types(
    modules: &[ModuleCst],
    collect: bool,
    errors: &mut Vec<LocatedSymbolError>,
) -> Result<(), Box<LocatedSymbolError>> {
    let object_modules = object_module_type_visibility(modules);
    let exposed = modules
        .iter()
        .filter(|module| module.module_kind != ModuleKind::Procedural && module.is_exposed);
    each_module(exposed, collect, errors, |module, found| {
        validate_public_object_module_signature_member_types_in(
            module,
            module.parse.syntax(),
            &object_modules,
            found,
        )
    })
}

fn validate_public_object_module_signature_member_types_in(
    module: &ModuleCst,
    node: SyntaxNode<'_>,
    object_modules: &HashMap<String, ObjectModuleTypeInfo>,
    found: &mut scanner::ScanErrors,
) -> Result<(), SymbolModelError> {
    if is_signature_declaration(node.kind()) {
        if let Err(error) =
            validate_public_object_module_signature_member_type(module, node, object_modules)
        {
            found.reject(error, declared_name_range(node))?;
        }
        return Ok(());
    }
    for child in node.child_nodes() {
        validate_public_object_module_signature_member_types_in(
            module,
            child,
            object_modules,
            found,
        )?;
    }
    Ok(())
}

fn validate_public_object_module_signature_member_type(
    module: &ModuleCst,
    node: SyntaxNode<'_>,
    object_modules: &HashMap<String, ObjectModuleTypeInfo>,
) -> Result<(), SymbolModelError> {
    if scanner::decl_visibility(node, Visibility::Public) != Visibility::Public {
        return Ok(());
    }
    let member = signature_member_name(node);
    if let Some(return_type) = node.return_type() {
        validate_public_object_module_member_type_ref(
            module,
            &member,
            return_type,
            object_modules,
        )?;
    }
    if let Some(param_list) = node.param_list() {
        for param in param_list.params() {
            let Some(type_ref) = param.declared_type() else {
                continue;
            };
            validate_public_object_module_member_type_ref(
                module,
                &member,
                type_ref,
                object_modules,
            )?;
        }
    }
    Ok(())
}

fn signature_member_name(node: SyntaxNode<'_>) -> String {
    if let Some(token) = node.proc_name_token() {
        return normalize_source_name(token.text);
    }
    if node.kind() == SyntaxKind::EventDecl {
        let mut saw_event = false;
        for token in node.child_tokens() {
            if token.kind == SyntaxKind::KwEvent {
                saw_event = true;
                continue;
            }
            if saw_event
                && (token.kind == SyntaxKind::Ident
                    || token.kind == SyntaxKind::BracketedIdent
                    || token.kind.is_keyword())
            {
                return normalize_source_name(token.text);
            }
        }
    }
    "member".to_string()
}

fn validate_public_object_module_data_member_types_in(
    module: &ModuleCst,
    node: SyntaxNode<'_>,
    object_modules: &HashMap<String, ObjectModuleTypeInfo>,
    found: &mut scanner::ScanErrors,
) -> Result<(), SymbolModelError> {
    match node.kind() {
        SyntaxKind::SubDecl
        | SyntaxKind::FunctionDecl
        | SyntaxKind::PropertyDecl
        | SyntaxKind::EventDecl
        | SyntaxKind::DeclareStmt
        | SyntaxKind::TypeBlock
        | SyntaxKind::EnumBlock => return Ok(()),
        SyntaxKind::DimStmt
            if scanner::decl_visibility(node, Visibility::Private) == Visibility::Public =>
        {
            for declarator in node.declarators() {
                if let Err(error) = validate_public_object_module_data_member_type(
                    module,
                    declarator,
                    object_modules,
                ) {
                    found.reject(error, declarator.significant_range())?;
                }
            }
        }
        _ => {}
    }
    for child in node.child_nodes() {
        validate_public_object_module_data_member_types_in(module, child, object_modules, found)?;
    }
    Ok(())
}

fn validate_public_object_module_data_member_type(
    module: &ModuleCst,
    declarator: SyntaxNode<'_>,
    object_modules: &HashMap<String, ObjectModuleTypeInfo>,
) -> Result<(), SymbolModelError> {
    let Some(type_ref) = declarator.declared_type() else {
        return Ok(());
    };
    let type_name = type_ref_name(type_ref);
    if type_name.is_empty()
        || !type_ref_is_private_object_module(module, &type_name, object_modules)
    {
        return Ok(());
    }
    let name = declarator
        .declarator_name()
        .map(|token| normalize_source_name(token.text))
        .unwrap_or_else(|| "member".to_string());
    private_object_module_member_type_error(name, type_name)
}

fn validate_public_object_module_member_type_ref(
    module: &ModuleCst,
    member: &str,
    type_ref: SyntaxNode<'_>,
    object_modules: &HashMap<String, ObjectModuleTypeInfo>,
) -> Result<(), SymbolModelError> {
    let type_name = type_ref_name(type_ref);
    if type_name.is_empty()
        || !type_ref_is_private_object_module(module, &type_name, object_modules)
    {
        return Ok(());
    }
    private_object_module_member_type_error(member.to_string(), type_name)
}

fn private_object_module_member_type_error(
    name: String,
    type_name: String,
) -> Result<(), SymbolModelError> {
    Err(SymbolModelError::PrivateObjectModuleTypeNotValidInPublicObjectMember { name, type_name })
}

#[derive(Clone, Copy)]
struct ObjectModuleTypeInfo {
    is_private: bool,
}

fn object_module_type_visibility(modules: &[ModuleCst]) -> HashMap<String, ObjectModuleTypeInfo> {
    let mut out = HashMap::new();
    for module in modules {
        if module.module_kind == ModuleKind::Procedural {
            continue;
        }
        out.insert(
            format!(
                "{}.{}",
                fold_identifier(&module.project_name),
                fold_identifier(&module.module_name)
            ),
            ObjectModuleTypeInfo {
                is_private: !module.is_exposed,
            },
        );
    }
    out
}

fn type_ref_is_private_object_module(
    module: &ModuleCst,
    name: &str,
    object_modules: &HashMap<String, ObjectModuleTypeInfo>,
) -> bool {
    let folded = fold_identifier(name);
    let key = if name.contains('.') {
        folded
    } else {
        format!("{}.{}", fold_identifier(&module.project_name), folded)
    };
    object_modules.get(&key).is_some_and(|info| info.is_private)
}

fn validate_optional_udt_parameter_types_in(
    module: &ModuleCst,
    node: SyntaxNode<'_>,
    udt_fields: &HashMap<String, Vec<(String, VarTypeRef)>>,
    found: &mut scanner::ScanErrors,
) -> Result<(), SymbolModelError> {
    if is_signature_declaration(node.kind())
        && let Err(error) = validate_optional_udt_parameters(module, node, udt_fields)
    {
        found.reject(error, declared_name_range(node))?;
    }
    for child in node.child_nodes_with(&SIGNATURE_DECLARATIONS) {
        validate_optional_udt_parameter_types_in(module, child, udt_fields, found)?;
    }
    Ok(())
}

fn validate_optional_udt_parameters(
    module: &ModuleCst,
    node: SyntaxNode<'_>,
    udt_fields: &HashMap<String, Vec<(String, VarTypeRef)>>,
) -> Result<(), SymbolModelError> {
    let Some(param_list) = node.param_list() else {
        return Ok(());
    };
    let params = param_list.params();
    for (index, param) in params.iter().enumerate() {
        if !scanner::parameter_has_modifier(*param, SyntaxKind::KwOptional) {
            continue;
        }
        let Some(type_ref) = param
            .child_nodes()
            .into_iter()
            .find(|child| child.kind() == SyntaxKind::TypeRef)
        else {
            continue;
        };
        let name = type_ref_name(type_ref);
        if name.is_empty() || !type_ref_is_udt(module, &name, udt_fields) {
            continue;
        }
        let procedure = node
            .proc_name_token()
            .map(|token| normalize_source_name(token.text))
            .unwrap_or_else(|| "Procedure".to_string());
        let parameter = scanner::parameter_name_token(*param)
            .map(|token| normalize_source_name(token.text))
            .unwrap_or_else(|| format!("arg{}", index + 1));
        return Err(SymbolModelError::InvalidOptionalParameterDeclaration {
            procedure,
            parameter,
            reason: "Optional parameters cannot be user-defined types",
        });
    }
    Ok(())
}

const SIGNATURE_DECLARATIONS: [SyntaxKind; 5] = [
    SyntaxKind::SubDecl,
    SyntaxKind::FunctionDecl,
    SyntaxKind::PropertyDecl,
    SyntaxKind::DeclareStmt,
    SyntaxKind::EventDecl,
];

fn is_signature_declaration(kind: SyntaxKind) -> bool {
    SIGNATURE_DECLARATIONS.contains(&kind)
}

fn validate_property_set_reference_types_in(
    module: &ModuleCst,
    node: SyntaxNode<'_>,
    udt_fields: &HashMap<String, Vec<(String, VarTypeRef)>>,
    found: &mut scanner::ScanErrors,
) -> Result<(), SymbolModelError> {
    if node.kind() == SyntaxKind::PropertyDecl
        && property_decl_is_set(node)
        && let Err(error) = validate_property_set_reference_type(module, node, udt_fields)
    {
        found.reject(error, declared_name_range(node))?;
    }
    for child in node.child_nodes_with(&[SyntaxKind::PropertyDecl]) {
        validate_property_set_reference_types_in(module, child, udt_fields, found)?;
    }
    Ok(())
}

fn validate_property_set_reference_type(
    module: &ModuleCst,
    node: SyntaxNode<'_>,
    udt_fields: &HashMap<String, Vec<(String, VarTypeRef)>>,
) -> Result<(), SymbolModelError> {
    let Some(param_list) = node.param_list() else {
        return Ok(());
    };
    let params = param_list.params();
    let Some(reference_param) = params.last() else {
        return Ok(());
    };
    let Some(type_ref) = reference_param
        .child_nodes()
        .into_iter()
        .find(|child| child.kind() == SyntaxKind::TypeRef)
    else {
        return Ok(());
    };
    let name = type_ref_name(type_ref);
    if name.is_empty() || !type_ref_is_udt(module, &name, udt_fields) {
        return Ok(());
    }
    let procedure = node
        .proc_name_token()
        .map(|token| normalize_source_name(token.text))
        .unwrap_or_else(|| "Property".to_string());
    let parameter = scanner::parameter_name_token(*reference_param)
        .map(|token| normalize_source_name(token.text))
        .unwrap_or_else(|| format!("arg{}", params.len()));
    Err(SymbolModelError::InvalidPropertySetReferenceParameter {
        procedure,
        parameter,
    })
}

fn property_decl_is_set(node: SyntaxNode<'_>) -> bool {
    node.child_tokens()
        .iter()
        .any(|token| token.kind == SyntaxKind::KwSet)
}

fn type_ref_is_udt(
    module: &ModuleCst,
    name: &str,
    udt_fields: &HashMap<String, Vec<(String, VarTypeRef)>>,
) -> bool {
    let folded = fold_identifier(name);
    if name.contains('.') {
        return udt_fields.contains_key(&folded);
    }
    let project = fold_identifier(&module.project_name);
    let module_name = fold_identifier(&module.module_name);
    udt_fields.contains_key(&format!("{project}.{module_name}.{folded}"))
        || udt_fields.contains_key(&folded)
}

fn normalize_source_name(name: &str) -> String {
    name.trim_matches(|c| c == '[' || c == ']').to_string()
}

fn collect_type_ref_names(modules: &[ModuleCst]) -> HashSet<String> {
    let mut names = HashSet::new();
    for module in modules {
        collect_type_ref_names_in(module.parse.syntax(), &mut names);
    }
    names
}

fn collect_type_ref_names_in(node: SyntaxNode<'_>, names: &mut HashSet<String>) {
    if node.kind() == SyntaxKind::TypeRef {
        let name = type_ref_name(node);
        if !name.is_empty() {
            names.insert(fold_identifier(&name));
        }
    }
    for child in node.child_nodes_with(&[SyntaxKind::TypeRef]) {
        collect_type_ref_names_in(child, names);
    }
}

fn validate_type_refs_in(
    node: SyntaxNode<'_>,
    ambiguous_type_names: &HashSet<String>,
    found: &mut scanner::ScanErrors,
) -> Result<(), SymbolModelError> {
    if node.kind() == SyntaxKind::TypeRef {
        let name = type_ref_name(node);
        if !name.contains('.')
            && ambiguous_type_names.contains(&crate::model::fold_identifier(&name))
        {
            found.reject(
                SymbolModelError::AmbiguousName { name },
                node.significant_range(),
            )?;
        }
    }
    for child in node.child_nodes_with(&[SyntaxKind::TypeRef]) {
        validate_type_refs_in(child, ambiguous_type_names, found)?;
    }
    Ok(())
}

fn type_ref_name(node: SyntaxNode<'_>) -> String {
    let text = node.text();
    let s = text.trim_start();
    let name = if s
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("new"))
        && s.get(3..)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    {
        s.get(3..).unwrap_or("").trim_start()
    } else {
        s
    };
    name.split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c| c == '[' || c == ']')
        .to_string()
}

/// Stand up the full resolution environment: scan the active project's modules
/// and referenced projects into the table, build the project / VBA-library /
/// host / COM providers in chain order, resolving each COM reference's typelib
/// via `typelibs` (so COM resolution is owned here, driven by the manifest's own
/// reference detail).
pub fn build_resolution_environment(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
) -> Result<ResolutionEnvironment, SymbolModelError> {
    build_resolution_environment_with_project_surfaces(manifest, typelibs, &[])
}

/// A symbol-model error and where it was found: the module (as the manifest
/// names it) and the byte range of the declaration or text it rejects, when
/// it has them. A parse error's range is its first error's offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatedSymbolError {
    pub error: SymbolModelError,
    pub module: Option<String>,
    pub span: Option<(u32, u32)>,
}

impl From<SymbolModelError> for Box<LocatedSymbolError> {
    fn from(error: SymbolModelError) -> Self {
        Box::new(LocatedSymbolError {
            error,
            module: None,
            span: None,
        })
    }
}

/// [`build_resolution_environment`], saying where each error is.
///
/// Without `collect` the build stops at the first error, as the compiler
/// does, and returns it alone. With `collect` a module that does not parse
/// is scanned as far as its tree recovered, and a declaration the scanner
/// rejects is left out, so every such error is listed in the order the
/// compiler meets them; an error the build cannot get past ends the list
/// and returns no environment.
pub fn build_resolution_environment_located(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    collect: bool,
) -> (Option<ResolutionEnvironment>, Vec<LocatedSymbolError>) {
    let mut errors = Vec::new();
    match build_environment(manifest, typelibs, &[], collect, &mut errors) {
        Ok(env) => (Some(env), errors),
        Err(error) => {
            errors.push(*error);
            (None, errors)
        }
    }
}

/// Stand up the full resolution environment, plus already-compiled referenced
/// project surfaces. This is the source-less reference path: the active project
/// still binds from source, while each supplied surface contributes the same
/// contract a source-backed referenced project would publish.
pub fn build_resolution_environment_with_project_surfaces(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    external_project_surfaces: &[ProjectExportSurface],
) -> Result<ResolutionEnvironment, SymbolModelError> {
    build_environment(
        manifest,
        typelibs,
        external_project_surfaces,
        false,
        &mut Vec::new(),
    )
    .map_err(|located| located.error)
}

/// `source` with its directives applied; with `collect`, each directive
/// error is recorded with its range and preprocessing goes on.
fn preprocess_located(
    source: &str,
    cc: &cond_comp::CcConstants,
    module: &crate::manifest::ModuleUnit,
    collect: bool,
    errors: &mut Vec<LocatedSymbolError>,
) -> Result<String, Box<LocatedSymbolError>> {
    let (text, found) = cond_comp::preprocess_collecting(source, cc);
    for (message, range) in found {
        let error = LocatedSymbolError {
            error: SymbolModelError::Syntax(message),
            module: Some(module.module_name.clone()),
            span: Some(range),
        };
        if !collect {
            return Err(Box::new(error));
        }
        errors.push(error);
    }
    Ok(text)
}

/// A constant's error, at the constant's name.
fn invalid_const(
    symbols: &SymbolTable,
    error: SymbolModelError,
    sym: Option<&SymbolId>,
) -> Box<LocatedSymbolError> {
    let provenance = sym
        .and_then(|sym| symbols.symbol(*sym))
        .map(|symbol| &symbol.provenance);
    Box::new(LocatedSymbolError {
        error,
        module: provenance.and_then(|p| p.module_name.clone()),
        span: provenance
            .and_then(|p| p.span)
            .map(|span| (span.start, span.end)),
    })
}

/// A module's parse error, placed at its first error.
fn parse_error(module: &str, source: String, parse: &Parse) -> LocatedSymbolError {
    let errors = parse.errors().to_vec();
    let span = errors.first().map(|first| (first.offset, first.offset));
    LocatedSymbolError {
        error: SymbolModelError::Parse {
            module: module.to_string(),
            source_text: source,
            errors,
        },
        module: Some(module.to_string()),
        span,
    }
}

/// Scan one module; with `collect`, its rejected declarations go to `errors`.
#[allow(clippy::too_many_arguments)]
fn scan_located(
    symbols: &mut SymbolTable,
    signatures: &mut SignatureTable,
    next_descriptor_id: &mut u32,
    module: &crate::manifest::ModuleUnit,
    syntax: SyntaxNode<'_>,
    scope: ScopeId,
    target: cond_comp::ConditionalCompilationTarget,
    collect: bool,
    errors: &mut Vec<LocatedSymbolError>,
) -> Result<ModuleScan, Box<LocatedSymbolError>> {
    let mut found = scanner::ScanErrors {
        collect,
        ..scanner::ScanErrors::default()
    };
    let scan = scanner::scan_module_with(
        symbols,
        signatures,
        next_descriptor_id,
        module,
        syntax,
        scope,
        target,
        &mut found,
    )
    .map_err(|error| {
        Box::new(LocatedSymbolError {
            error,
            module: Some(module.module_name.clone()),
            span: found.failed_at,
        })
    })?;
    errors.extend(
        found
            .errors
            .into_iter()
            .map(|(error, span)| LocatedSymbolError {
                error,
                module: Some(module.module_name.clone()),
                span,
            }),
    );
    Ok(scan)
}

fn build_environment(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    external_project_surfaces: &[ProjectExportSurface],
    collect: bool,
    errors: &mut Vec<LocatedSymbolError>,
) -> Result<ResolutionEnvironment, Box<LocatedSymbolError>> {
    let solver_surface = (manifest.references.contains(&ProjectReference::ExcelSolver)
        && !manifest
            .reference_projects
            .iter()
            .any(|project| project.project_name.eq_ignore_ascii_case("Solver"))
        && !external_project_surfaces
            .iter()
            .any(|surface| surface.project_name.eq_ignore_ascii_case("Solver")))
    .then(crate::solver_surface::export_surface);
    let external_surfaces = external_project_surfaces
        .iter()
        .chain(solver_surface.iter());
    let mut symbols = SymbolTable::new();
    let mut signatures = SignatureTable::new();

    let project_scope = symbols.add_scope(
        ScopeKind::Project,
        symbols.global_scope(),
        Some(&manifest.project_name),
    )?;

    let mut next_descriptor_id: u32 = 0;
    let mut active_scans: Vec<ModuleScan> = Vec::new();
    // Conditional-compilation environment for the active project: predefined target
    // constants + the project's `DefineConstants`. Each module's `#If`/`#Const`
    // directives are evaluated here and inactive branches stripped before parse.
    let active_target = manifest.conditional_compilation_target;
    let active_cc =
        cond_comp::base_cc_constants_for_target(&manifest.conditional_constants, active_target);
    // Active-project modules: parse once, scan against the parsed CST, and retain
    // the `Parse` so the binder lowers the same tree (no second parse).
    let mut module_csts: Vec<ModuleCst> = Vec::new();
    let mut type_index = TypeNameIndex::default();
    for (source_index, module) in manifest.modules.iter().enumerate() {
        let source = preprocess_located(&module.source, &active_cc, module, collect, errors)?;
        let parse = calcvba_syntax::parse(&source);
        if !parse.errors().is_empty() {
            let error = parse_error(&module.module_name, source, &parse);
            if !collect {
                return Err(Box::new(error));
            }
            errors.push(error);
        }
        let scan = scan_located(
            &mut symbols,
            &mut signatures,
            &mut next_descriptor_id,
            module,
            parse.syntax(),
            project_scope,
            active_target,
            collect,
            errors,
        )?;
        type_index.add_module(
            &symbols,
            &manifest.project_name,
            &scan.module_name,
            &scan,
            parse.syntax(),
        );
        let is_exposed = scan
            .source_attributes
            .vb_exposed
            .unwrap_or(module.attributes.vb_exposed);
        module_csts.push(ModuleCst {
            project_name: manifest.project_name.clone(),
            module_name: scan.module_name.clone(),
            source_index,
            module_scope: scan.module_scope,
            parse,
            is_active: true,
            module_kind: module.module_kind,
            is_exposed,
        });
        active_scans.push(scan);
    }

    // Referenced projects: scan their modules into a ReferencedProject scope AND
    // retain the CSTs — the binder lowers their bodies into the same bundle
    // (cross-project references are devirtualized in-image). The scans are kept so
    // each project's public surface is synthesized *after* the whole closure's
    // consts are folded (the surface publishes folded literal values).
    let mut referenced_scans: Vec<Vec<ModuleScan>> = Vec::new();
    for referenced in &manifest.reference_projects {
        let scope = symbols.add_scope(
            ScopeKind::ReferencedProject,
            symbols.global_scope(),
            Some(&referenced.project_name),
        )?;
        let referenced_target = referenced
            .conditional_compilation_target
            .unwrap_or(active_target);
        let referenced_cc = cond_comp::base_cc_constants_for_target(
            &referenced.conditional_constants,
            referenced_target,
        );
        let mut scans: Vec<ModuleScan> = Vec::new();
        for (source_index, module) in referenced.modules.iter().enumerate() {
            let source =
                preprocess_located(&module.source, &referenced_cc, module, collect, errors)?;
            let parse = calcvba_syntax::parse(&source);
            if !parse.errors().is_empty() {
                let error = parse_error(&module.module_name, source, &parse);
                if !collect {
                    return Err(Box::new(error));
                }
                errors.push(error);
            }
            let scan = scan_located(
                &mut symbols,
                &mut signatures,
                &mut next_descriptor_id,
                module,
                parse.syntax(),
                scope,
                referenced_target,
                collect,
                errors,
            )?;
            type_index.add_module(
                &symbols,
                &referenced.project_name,
                &scan.module_name,
                &scan,
                parse.syntax(),
            );
            let is_exposed = scan
                .source_attributes
                .vb_exposed
                .unwrap_or(module.attributes.vb_exposed);
            module_csts.push(ModuleCst {
                project_name: referenced.project_name.clone(),
                module_name: scan.module_name.clone(),
                source_index,
                module_scope: scan.module_scope,
                parse,
                is_active: false,
                module_kind: module.module_kind,
                is_exposed,
            });
            scans.push(scan);
        }
        referenced_scans.push(scans);
    }

    // Fold once without cross-project surface constants to publish referenced
    // surfaces, then fold again for the active project with only those exported
    // constants visible. This keeps the const-fold target aligned with VBA's
    // reference boundary: no raw referenced module internals, and no Option Private
    // leakage.
    let roots: Vec<(ScopeId, SyntaxNode<'_>)> = module_csts
        .iter()
        .map(|m| (m.module_scope, m.parse.syntax()))
        .collect();
    // An analysis notes a constant that cannot be coerced in the final fold.
    let mut preliminary_invalid = crate::const_eval::InvalidConsts {
        collect,
        ..Default::default()
    };
    let preliminary_const_values = crate::const_eval::fold_const_values_deferring_enum_diagnostics(
        &symbols,
        &roots,
        active_target,
        ExternalConstants::default(),
        &mut preliminary_invalid,
    )
    .map_err(|error| invalid_const(&symbols, error, preliminary_invalid.found.last()))?;
    let preliminary_referenced_surfaces: Vec<ProjectExportSurface> = manifest
        .reference_projects
        .iter()
        .zip(referenced_scans.iter())
        .map(|(referenced, scans)| {
            synthesize_export_surface(
                &referenced.project_name,
                &referenced.modules,
                scans,
                &symbols,
                &signatures,
                &preliminary_const_values,
                None,
            )
        })
        .collect();
    let external_const_projects: Vec<ExternalConstProject> = preliminary_referenced_surfaces
        .iter()
        .chain(external_surfaces.clone())
        .map(|surface| ExternalConstProject {
            visible_from_project: project_scope,
            project_name: surface.project_name.clone(),
            consts: surface
                .consts
                .iter()
                .map(|constant| ExternalConstValue {
                    name: constant.name.clone(),
                    enum_name: constant.enum_name.clone(),
                    value: constant.value.clone(),
                })
                .collect(),
        })
        .collect();
    let mut used_type_names = collect_type_ref_names(&module_csts);
    for module in &manifest.modules {
        if let Some(host) = &module.attributes.host_document_type {
            used_type_names.insert(fold_identifier(host));
        }
    }

    let libraries = imported_libraries(manifest, typelibs, &used_type_names);
    let external_constants = ExternalConstants {
        projects: &external_const_projects,
        libraries: &libraries.providers,
        library_enums: &libraries.enum_types,
        library_scope: Some(project_scope),
    };
    let mut invalid = crate::const_eval::InvalidConsts {
        collect,
        ..Default::default()
    };
    let const_values = crate::const_eval::fold_const_values_noting(
        &symbols,
        &roots,
        active_target,
        external_constants,
        &mut invalid,
    )
    .map_err(|error| invalid_const(&symbols, error, invalid.found.last()))?;
    for sym in &invalid.found {
        let error = SymbolModelError::InvalidConstValue {
            name: crate::const_eval::const_symbol_name(&symbols, *sym),
        };
        errors.push(*invalid_const(&symbols, error, Some(sym)));
    }
    // Sizes that name constants: `As String * MAX_PATH`, and the bounds in a `Type`.
    let mut lengths = Vec::new();
    for module in &module_csts {
        let (scope, syntax) = (module.module_scope, module.parse.syntax());
        let sizes = crate::const_eval::named_type_sizes(
            &symbols,
            scope,
            syntax,
            &const_values,
            external_constants,
        );
        if !sizes.is_empty() {
            type_index.resolve_named_sizes(module, sizes);
        }
        crate::const_eval::named_string_lengths(
            &symbols,
            scope,
            syntax,
            &const_values,
            external_constants,
            &mut lengths,
        );
    }
    for (symbol, length, size) in lengths {
        if let Err(error) = scanner::set_string_length(&mut symbols, symbol, &length, size) {
            let error = *invalid_const(&symbols, error, Some(&symbol));
            if !collect {
                return Err(Box::new(error));
            }
            errors.push(error);
        }
    }
    // Optional-parameter defaults fold against the closure's const values plus the
    // referenced-project constants visible through the active project's export surfaces.
    let in_module = |(index, error, span): crate::const_eval::RootError| LocatedSymbolError {
        error,
        module: module_csts.get(index).map(|m| m.module_name.clone()),
        span,
    };
    let mut default_errors = Vec::new();
    let optional_defaults = crate::const_eval::fold_optional_defaults_located(
        &symbols,
        &roots,
        &const_values,
        external_constants,
        active_target,
        collect,
        &mut default_errors,
    )
    .map_err(|error| Box::new(in_module(error)))?;
    errors.extend(default_errors.into_iter().map(in_module));
    drop(roots);
    let ambiguous_type_names = type_index.ambiguous_type_names();
    validate_type_refs(&module_csts, &ambiguous_type_names, collect, errors)?;
    validate_property_set_reference_types(&module_csts, &type_index.udt_fields, collect, errors)?;
    validate_optional_udt_parameter_types(&module_csts, &type_index.udt_fields, collect, errors)?;
    validate_public_object_module_data_member_types(&module_csts, collect, errors)?;
    validate_public_object_module_signature_member_types(&module_csts, collect, errors)?;
    // Each referenced project's public surface — a referencing call binds through
    // the same COM contract a compiled component would present.
    let referenced_surfaces: Vec<ProjectExportSurface> = manifest
        .reference_projects
        .iter()
        .zip(referenced_scans.iter())
        .map(|(referenced, scans)| {
            synthesize_export_surface(
                &referenced.project_name,
                &referenced.modules,
                scans,
                &symbols,
                &signatures,
                &const_values,
                Some(&optional_defaults),
            )
        })
        .collect();

    // The active project's own surface (consumed by the binder for per-class
    // dispid→method dispatch maps, and by a future COM-server emit).
    let active_surface = synthesize_export_surface(
        &manifest.project_name,
        &manifest.modules,
        &active_scans,
        &symbols,
        &signatures,
        &const_values,
        Some(&optional_defaults),
    );
    let active_class_members = synthesize_project_class_dispatch_members(
        &manifest.modules,
        &active_scans,
        &symbols,
        &signatures,
        Some(&optional_defaults),
    );
    // VBA searches directly referenced projects in their References order, wherever each
    // surface comes from (source, an open project or the captured Solver contract).
    let mut project_surfaces: Vec<&ProjectExportSurface> = referenced_surfaces
        .iter()
        .chain(external_surfaces.clone())
        .collect();
    project_surfaces.sort_by_key(|surface| {
        manifest
            .references
            .iter()
            .position(|reference| match reference {
                ProjectReference::Project {
                    referenced_project_name,
                } => referenced_project_name.eq_ignore_ascii_case(&surface.project_name),
                ProjectReference::ExcelSolver => {
                    surface.project_name.eq_ignore_ascii_case("Solver")
                }
                _ => false,
            })
            .unwrap_or(usize::MAX)
    });
    let mut surfaces = vec![active_surface];
    surfaces.extend(project_surfaces.iter().copied().cloned());

    // The cross-module index is the ACTIVE project only — a referenced project is
    // reached through its export-surface provider, not by flattening its modules
    // into the active name index.
    let project_provider =
        ProjectProvider::build(&manifest.project_name, &symbols, &active_scans, &[]);

    // Chain order: active project → referenced-project surfaces (References order) → VBA library →
    // host → COM typelibs. Active names shadow referenced ones (active-wins on a
    // collision); a referenced project's surface is consulted before the library.
    let mut providers: Vec<Arc<dyn Provider>> = Vec::new();
    providers.push(Arc::new(project_provider));
    for surface in &project_surfaces {
        providers.push(Arc::new(SurfaceProvider::new((*surface).clone())));
    }
    providers.push(Arc::new(VbaLibraryProvider));
    if crate::portability::is_mac_dialect(manifest) {
        providers.push(Arc::new(MacLibraryProvider));
    }
    providers.extend(libraries.providers);

    let external_project_names = external_surfaces
        .map(|surface| fold_identifier(&surface.project_name))
        .collect();
    let mut enum_types = type_index.enum_types;
    enum_types.extend(libraries.enum_types);

    Ok(ResolutionEnvironment {
        symbols,
        signatures,
        providers,
        module_csts,
        surfaces,
        active_class_members,
        const_values,
        optional_defaults,
        udt_fields: type_index.udt_fields,
        canonical_udts: type_index.canonical_udts,
        udt_display_names: type_index.udt_display_names,
        enum_types,
        ambiguous_type_names,
        external_project_names,
        unavailable_type_libraries: libraries.unavailable,
    })
}

#[cfg(test)]
mod thread_safety {
    fn assert_send_sync<T: Send + Sync>() {}

    /// Editor services share one environment between threads.
    #[test]
    fn resolution_environment_is_send_and_sync() {
        assert_send_sync::<super::ResolutionEnvironment>();
    }
}
