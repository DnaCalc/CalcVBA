//! Runtime composition for clients that depend only on calcvba-host-api.
use crate::{Module, OwnedSession};
use calcvba_com::{
    ComInterfaceIid, TypeLibMemberMetadata, TypeLibParamType as P, TypeLibWireType as W,
};
use calcvba_host_api as api;
use calcvba_symbol::{TypeLibResolver, manifest as sym};
use std::{rc::Rc, sync::Arc};

/// Linked runtime facade. Hosts can use
/// [`api::RuntimeProvider::select_backend`] or request VM3 or JIT explicitly.
/// The host supplies its services and owns native objects.
pub struct Provider {
    host: Arc<dyn calcvba_hal::HostServices>,
    resolver: Rc<dyn TypeLibResolver>,
    object_libraries: Vec<api::TypedObjectLibrary>,
    class_modules: Vec<String>,
    document_modules: Vec<(String, String)>,
    dictionary: Option<calcvba_symbol::DictionarySource>,
    portability_mode: Option<crate::portability::Mode>,
}
impl Default for Provider {
    fn default() -> Self {
        Self {
            host: calcvba_hal::adapters::builder::HostBuilder::new().build(),
            resolver: Rc::new(calcvba_symbol::CatalogTypeLibResolver),
            object_libraries: vec![],
            class_modules: vec![],
            document_modules: vec![],
            dictionary: None,
            portability_mode: None,
        }
    }
}
impl Provider {
    pub fn with_host(host: Arc<dyn calcvba_hal::HostServices>) -> Self {
        Self {
            host,
            ..Self::default()
        }
    }
    /// Where `Scripting.Dictionary` comes from (see
    /// [`calcvba_symbol::TypeLibResolver::dictionary_source`]); unset, the resolver decides.
    pub fn with_dictionary_source(mut self, source: calcvba_symbol::DictionarySource) -> Self {
        self.dictionary = Some(source);
        self
    }
    /// Explicit source module kinds, supplied by the host rather than inferred from text.
    pub fn with_class_modules(mut self, names: Vec<String>) -> Self {
        self.class_modules = names;
        self
    }
    /// Module name and declared host type, such as (Sheet1, Excel.Worksheet).
    pub fn with_document_modules(mut self, documents: Vec<(String, String)>) -> Self {
        self.document_modules = documents;
        self
    }
    pub fn with_type_libraries(mut self, resolver: Rc<dyn TypeLibResolver>) -> Self {
        self.resolver = resolver;
        self
    }

    /// Enforce an explicit portability mode on every project and graph load/reload.
    pub fn with_portability_mode(mut self, mode: crate::portability::Mode) -> Self {
        self.portability_mode = Some(mode);
        self
    }

    /// Inspect a single source project and its bound procedure effects without running
    /// code or loading native type libraries.
    pub fn check_portability(
        &self,
        project: &api::Project,
        host: crate::portability::Host,
    ) -> Result<crate::portability::Report, api::Error> {
        let (manifest, _) = self.build_project_manifest(project, true)?;
        calcvba_bind::portability::check_source_projects(&[manifest], host)
            .map_err(api::Error::Compile)
    }

    /// Inspect an ordered project graph and its bound procedure effects without running
    /// code or loading native type libraries.
    pub fn check_graph_portability(
        &self,
        graph: &api::ProjectGraph,
        host: crate::portability::Host,
    ) -> Result<crate::portability::Report, api::Error> {
        let manifests = self.build_graph_manifests(graph, true)?;
        calcvba_bind::portability::check_source_projects(&manifests, host)
            .map_err(api::Error::Compile)
    }

    fn build_graph_manifests(
        &self,
        graph: &api::ProjectGraph,
        host_injected_libraries: bool,
    ) -> Result<Vec<sym::SymbolProjectManifest>, api::Error> {
        if !self.class_modules.is_empty() || !self.document_modules.is_empty() {
            return Err(api::Error::UnsupportedSignature(
                "class module selection currently requires a single project".into(),
            ));
        }
        let mut manifests = crate::project_graph::manifests(graph)?;
        if graph
            .projects
            .iter()
            .any(|node| !node.project.libraries.is_empty())
        {
            return Err(api::Error::UnsupportedSignature(
                "source graph requires the explicit typed object-library catalogue".into(),
            ));
        }
        validate_typed_libraries(&self.object_libraries)?;
        for manifest in &mut manifests {
            for library in &self.object_libraries {
                if manifest.references.iter().any(|r| match r {
                    sym::ProjectReference::TypeLibrary { name, .. } => {
                        name.eq_ignore_ascii_case(&library.name)
                    }
                    sym::ProjectReference::Project {
                        referenced_project_name,
                    }
                    | sym::ProjectReference::HostInjected {
                        referenced_project_name,
                    } => referenced_project_name.eq_ignore_ascii_case(&library.name),
                    _ => false,
                }) {
                    return Err(api::Error::Compile(
                        "duplicate graph library reference".into(),
                    ));
                }
                manifest.references.push(if host_injected_libraries {
                    sym::ProjectReference::HostInjected {
                        referenced_project_name: library.name.clone(),
                    }
                } else {
                    sym::ProjectReference::TypeLibrary {
                        name: library.name.clone(),
                        guid: None,
                        version_major: Some(1),
                        version_minor: Some(0),
                        lcid: None,
                        import_lib: None,
                    }
                });
            }
        }
        Ok(manifests)
    }

    /// Prepare compiler-owned metadata without publishing any callable address.
    pub fn compile_graph(&self, graph: &api::ProjectGraph) -> Result<Module, api::Error> {
        let _policy = self.host.enter_com_policy();
        let manifests = self.build_graph_manifests(graph, false)?;
        let mode = self.portability_mode.unwrap_or_else(|| {
            manifests
                .last()
                .map(crate::portability::Mode::for_project)
                .unwrap_or(crate::portability::Mode::Native)
        });
        if mode == crate::portability::Mode::Strict {
            let portability_manifests = self.build_graph_manifests(graph, true)?;
            mode.check(&portability_manifests, crate::portability::Host::current())
                .map_err(|diagnostic| api::Error::Compile(diagnostic.render_human()))?;
        }
        let resolver = Libraries(
            &self.object_libraries,
            &*self.resolver,
            self.dictionary,
            self.host.permits_com_activation(),
        );
        let mut module =
            Module::load_project_graph_unchecked(&manifests, &resolver, mode).map_err(error)?;
        // Reuse the normal compiler retention pass for every unit, including
        // untyped Object/Variant defaults absent from source declarations.
        for program in module
            .reference_programs
            .iter_mut()
            .chain(std::iter::once(&mut module.program))
        {
            retain_interfaces(program, &self.object_libraries, &resolver)?;
        }
        Ok(module.with_host(self.host.clone()))
    }

    fn build_project_manifest(
        &self,
        project: &api::Project,
        host_injected_libraries: bool,
    ) -> Result<(sym::SymbolProjectManifest, Vec<api::TypedObjectLibrary>), api::Error> {
        let mut classes = std::collections::HashSet::new();
        for name in &self.class_modules {
            if !classes.insert(name.to_ascii_lowercase())
                || !project
                    .modules
                    .iter()
                    .any(|m| m.name.eq_ignore_ascii_case(name))
            {
                return Err(api::Error::Compile(
                    "unknown or duplicate source class module".into(),
                ));
            }
        }
        for (name, host_type) in &self.document_modules {
            if host_type.trim().is_empty()
                || !classes.insert(name.to_ascii_lowercase())
                || !project
                    .modules
                    .iter()
                    .any(|m| m.name.eq_ignore_ascii_case(name))
            {
                return Err(api::Error::Compile(
                    "unknown or duplicate document module/host type".into(),
                ));
            }
        }
        validate_libraries(&project.libraries)?;
        let libraries: Vec<_> = project
            .libraries
            .iter()
            .map(legacy_library)
            .chain(self.object_libraries.iter().cloned())
            .collect();
        validate_typed_libraries(&libraries)?;
        let mut references = std::collections::HashSet::new();
        for name in project
            .references
            .iter()
            .map(|r| &r.name)
            .chain(libraries.iter().map(|l| &l.name))
        {
            if name.trim().is_empty() || !references.insert(name.to_ascii_lowercase()) {
                return Err(api::Error::UnsupportedSignature(
                    "empty or duplicate library reference".into(),
                ));
            }
        }
        let manifest = sym::SymbolProjectManifest {
            project_name: project.name.clone(),
            project_kind: sym::ProjectKind::Library,
            modules: project
                .modules
                .iter()
                .map(|m| {
                    let document = self
                        .document_modules
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case(&m.name));
                    let mut attributes = sym::ModuleAttributes::named(&m.name);
                    if let Some((_, host)) = document {
                        attributes.host_document_type = Some(host.clone());
                        attributes.vb_predeclared_id = true;
                    }
                    sym::ModuleUnit {
                        module_name: m.name.clone(),
                        module_kind: if document.is_some() {
                            sym::ModuleKind::Document
                        } else if classes.contains(&m.name.to_ascii_lowercase()) {
                            sym::ModuleKind::Class
                        } else {
                            sym::ModuleKind::Procedural
                        },
                        attributes,
                        source: m.source.clone(),
                    }
                })
                .collect(),
            references: project
                .references
                .iter()
                .map(|r| sym::ProjectReference::TypeLibrary {
                    name: r.name.clone(),
                    guid: r.libid.clone(),
                    version_major: r.major,
                    version_minor: r.minor,
                    lcid: r.lcid,
                    import_lib: r.import_library.clone(),
                })
                .chain(libraries.iter().map(|l| {
                    if host_injected_libraries {
                        sym::ProjectReference::HostInjected {
                            referenced_project_name: l.name.clone(),
                        }
                    } else {
                        sym::ProjectReference::TypeLibrary {
                            name: l.name.clone(),
                            guid: None,
                            version_major: Some(1),
                            version_minor: Some(0),
                            lcid: None,
                            import_lib: None,
                        }
                    }
                }))
                .collect(),
            reference_projects: vec![],
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        Ok((manifest, libraries))
    }

    pub fn compile(&self, project: &api::Project) -> Result<Module, api::Error> {
        let _policy = self.host.enter_com_policy();
        let (manifest, libraries) = self.build_project_manifest(project, false)?;
        let mode = self
            .portability_mode
            .unwrap_or_else(|| crate::portability::Mode::for_project(&manifest));
        if mode == crate::portability::Mode::Strict {
            let (portability_manifest, _) = self.build_project_manifest(project, true)?;
            mode.check(
                std::slice::from_ref(&portability_manifest),
                crate::portability::Host::current(),
            )
            .map_err(|diagnostic| api::Error::Compile(diagnostic.render_human()))?;
        }
        let resolver = Libraries(
            &libraries,
            &*self.resolver,
            self.dictionary,
            self.host.permits_com_activation(),
        );
        let mut module =
            Module::load_project_unchecked(&manifest, &resolver, mode, None).map_err(error)?;
        // An untyped Object/Variant can arrive from any explicitly supplied
        // host interface, even when no source declaration mentions that type.
        // Retain its authoritative default plan before publishing code/handles.
        retain_interfaces(&mut module.program, &libraries, &resolver)?;
        Ok(module.with_host(self.host.clone()))
    }
}
fn retain_interfaces(
    program: &mut calcvba_ir::CalcProgram,
    libraries: &[api::TypedObjectLibrary],
    resolver: &dyn TypeLibResolver,
) -> Result<(), api::Error> {
    for library in libraries {
        for interface in &library.interfaces {
            let iid = com_iid(interface.iid);
            if program.com_interfaces.iter().any(|i| {
                matches!(i,
                    calcvba_ir::ComInterface::Com(meta) if meta.iid == Some(iid))
            }) {
                continue;
            }
            let request = calcvba_com::TypeLibResolveRequest {
                reference_name: library.name.clone(),
                requested_coclass: Some(interface.name.clone()),
                importlib_hint: None,
                libid_hint: None,
                major_version_hint: Some(1),
                minor_version_hint: Some(0),
                lcid_hint: None,
            };
            let blob = resolver
                .resolve(&request)
                .ok_or_else(|| api::Error::Compile("host interface metadata unavailable".into()))?;
            program.com_interfaces.push(calcvba_ir::ComInterface::Com(
                calcvba_com::TypeLibInterfaceMetadata {
                    name: format!("{}.{}", library.name, interface.name),
                    iid: Some(iid),
                    members: blob.members,
                },
            ));
        }
    }
    Ok(())
}
impl api::RuntimeProvider for Provider {
    fn load_graph(
        &self,
        graph: &api::ProjectGraph,
        libraries: &[api::TypedObjectLibrary],
        backend: api::Backend,
        requested_abi: u32,
    ) -> Result<Box<dyn api::Session>, api::Error> {
        if requested_abi != api::HOST_API_ABI {
            return Err(api::Error::AbiMismatch {
                requested: requested_abi,
                provided: api::HOST_API_ABI,
            });
        }
        let provider = Self {
            host: self.host.clone(),
            resolver: self.resolver.clone(),
            class_modules: self.class_modules.clone(),
            document_modules: self.document_modules.clone(),
            dictionary: self.dictionary,
            portability_mode: self.portability_mode,
            object_libraries: self
                .object_libraries
                .iter()
                .chain(libraries)
                .cloned()
                .collect(),
        };
        let module = provider.compile_graph(graph)?;
        let session = module
            .into_session(match backend {
                api::Backend::Interpreter => crate::Backend::Interpreter,
                api::Backend::Jit => crate::Backend::Jit,
            })
            .map_err(error)?;
        let procedures = catalogue(&session, session.procedures());
        let document_procedures = catalogue(&session, session.document_procedures());
        Ok(Box::new(Session {
            session,
            procedures,
            document_procedures,
            provider,
            graph: Some(graph.clone()),
        }))
    }
    fn value_abi(&self) -> Option<u32> {
        Some(api::TYPED_VALUE_ABI)
    }
    fn load_with_object_libraries(
        &self,
        project: &api::Project,
        libraries: &[api::TypedObjectLibrary],
        backend: api::Backend,
        requested_abi: u32,
    ) -> Result<Box<dyn api::Session>, api::Error> {
        let provider = Self {
            host: self.host.clone(),
            resolver: self.resolver.clone(),
            class_modules: self.class_modules.clone(),
            document_modules: self.document_modules.clone(),
            dictionary: self.dictionary,
            portability_mode: self.portability_mode,
            object_libraries: self
                .object_libraries
                .iter()
                .chain(libraries)
                .cloned()
                .collect(),
        };
        provider.load(project, backend, requested_abi)
    }
    fn info(&self) -> api::ProviderInfo {
        api::ProviderInfo {
            host_api_abi: api::HOST_API_ABI,
            typed_entry_abi: api::TYPED_ENTRY_ABI,
            jit_available: crate::jit_available(),
            allocator: "linked Rust; each owner drops its own allocations",
        }
    }
    fn load(
        &self,
        project: &api::Project,
        backend: api::Backend,
        requested_abi: u32,
    ) -> Result<Box<dyn api::Session>, api::Error> {
        if requested_abi != api::HOST_API_ABI {
            return Err(api::Error::AbiMismatch {
                requested: requested_abi,
                provided: api::HOST_API_ABI,
            });
        }
        let module = self.compile(project)?;
        let session = module
            .into_session(match backend {
                api::Backend::Interpreter => crate::Backend::Interpreter,
                api::Backend::Jit => crate::Backend::Jit,
            })
            .map_err(error)?;
        let procedures = catalogue(&session, session.procedures());
        let document_procedures = catalogue(&session, session.document_procedures());
        Ok(Box::new(Session {
            session,
            procedures,
            document_procedures,
            graph: None,
            provider: Self {
                host: self.host.clone(),
                resolver: self.resolver.clone(),
                class_modules: self.class_modules.clone(),
                document_modules: self.document_modules.clone(),
                dictionary: self.dictionary,
                portability_mode: self.portability_mode,
                object_libraries: self.object_libraries.clone(),
            },
        }))
    }
}
struct Session {
    session: OwnedSession,
    graph: Option<api::ProjectGraph>,
    procedures: Vec<api::Procedure>,
    document_procedures: Vec<api::Procedure>,
    provider: Provider,
}
struct TypedBound(crate::BoundProcedure);
fn typed_bound(handle: &api::BoundProcedure) -> Result<&crate::BoundProcedure, api::Error> {
    let bound = handle
        .provider_payload::<TypedBound>()
        .ok_or(api::Error::StaleHandle)?;
    if handle.generation() != bound.0.generation() {
        return Err(api::Error::StaleHandle);
    }
    Ok(&bound.0)
}
fn dynamic_bound(handle: &api::BoundProcedure) -> Result<&crate::BoundProcedure, api::Error> {
    let bound = handle
        .provider_payload::<crate::BoundProcedure>()
        .ok_or(api::Error::StaleHandle)?;
    if handle.generation() != bound.generation() {
        return Err(api::Error::StaleHandle);
    }
    Ok(bound)
}
impl api::Session for Session {
    fn register_user_form(&self, module: &str, source: &api::HostObject) -> Result<(), api::Error> {
        self.session
            .register_user_form(module, source)
            .map_err(error)
    }
    fn user_form_closed(&self, module: &str, source: &api::HostObject) -> Result<(), api::Error> {
        self.session.user_form_closed(module, source).map_err(error)
    }
    fn attach_document(&self, module: &str, source: &api::HostObject) -> Result<(), api::Error> {
        self.session.attach_document(module, source).map_err(error)
    }
    fn reload_graph(&mut self, graph: &api::ProjectGraph) -> Result<(), api::Error> {
        let module = self.provider.compile_graph(graph)?;
        self.session.reload(module).map_err(error)?;
        self.procedures = catalogue(&self.session, self.session.procedures());
        self.document_procedures = catalogue(&self.session, self.session.document_procedures());
        self.graph = Some(graph.clone());
        Ok(())
    }
    fn bind_values(
        &self,
        module: &str,
        name: &str,
        arguments: &[api::ValueType],
        result: api::ValueType,
    ) -> Result<api::BoundProcedure, api::Error> {
        let kind = if result == api::ValueType::Void {
            crate::ProcedureKind::Sub
        } else {
            crate::ProcedureKind::Function
        };
        let handle = self.session.bind(module, name, kind).map_err(error)?;
        self.session
            .bind_values(&handle, arguments, result)
            .map_err(error)?;
        let generation = handle.generation();
        Ok(api::BoundProcedure::from_provider(
            TypedBound(handle),
            generation,
        ))
    }
    fn type_bound_values(
        &self,
        handle: &api::BoundProcedure,
        arguments: &[api::ValueType],
        result: api::ValueType,
    ) -> Result<api::BoundProcedure, api::Error> {
        let handle = dynamic_bound(handle)?;
        self.session
            .bind_values(handle, arguments, result)
            .map_err(error)?;
        Ok(api::BoundProcedure::from_provider(
            TypedBound(handle.clone()),
            handle.generation(),
        ))
    }
    fn call_values(
        &self,
        handle: &api::BoundProcedure,
        args: &[api::ValueSlot<'_>],
        context: &mut api::TypedContext,
    ) -> Result<api::Value, api::Error> {
        self.session
            .call_values(typed_bound(handle)?, args, context)
            .map_err(error)
    }
    fn call_values_with_writebacks(
        &self,
        handle: &api::BoundProcedure,
        args: &mut [api::Value],
        context: &mut api::TypedContext,
    ) -> Result<api::Value, api::Error> {
        self.session
            .call_values_with_writebacks(typed_bound(handle)?, args, context)
            .map_err(error)
    }
    fn call_values_by_ref(
        &self,
        handle: &api::BoundProcedure,
        args: &[api::ValueArg<'_>],
        context: &mut api::TypedContext,
    ) -> Result<api::Value, api::Error> {
        self.session
            .call_values_by_ref(typed_bound(handle)?, args, context)
            .map_err(error)
    }
    fn begin_values(
        &self,
        handle: &api::BoundProcedure,
        args: &[api::ValueSlot<'_>],
        frame: api::InvocationFrame,
        max_blocks: u64,
    ) -> Result<Box<dyn api::ValueInvocation>, api::Error> {
        self.session
            .begin_values(typed_bound(handle)?, args, frame, max_blocks)
            .map_err(error)
    }
    fn begin_invocation(
        &self,
        handle: &api::BoundProcedure,
        args: &[api::Slot<'_>],
        frame: api::InvocationFrame,
        max_blocks: u64,
    ) -> Result<Box<dyn api::Invocation>, api::Error> {
        let bound = typed_bound(handle)?;
        self.session
            .begin_invocation(bound, args, frame, max_blocks)
            .map_err(error)
    }
    fn procedures(&self) -> &[api::Procedure] {
        &self.procedures
    }
    fn document_procedures(&self) -> &[api::Procedure] {
        &self.document_procedures
    }
    fn bind(
        &self,
        module: &str,
        name: &str,
        kind: api::ProcedureKind,
    ) -> Result<api::BoundProcedure, api::Error> {
        let handle = self
            .session
            .bind(module, name, kind_to_engine(kind))
            .map_err(error)?;
        let generation = handle.generation();
        Ok(api::BoundProcedure::from_provider(handle, generation))
    }
    fn bind_private(
        &self,
        module: &str,
        name: &str,
        kind: api::ProcedureKind,
    ) -> Result<api::BoundProcedure, api::Error> {
        let kind = kind_to_engine(kind);
        let documents = self.session.document_procedures();
        let mut found = self.session.procedures().chain(documents).filter(|p| {
            p.visibility == crate::Visibility::Private
                && p.kind == kind
                && p.module.eq_ignore_ascii_case(module)
                && p.name.eq_ignore_ascii_case(name)
        });
        let (Some(procedure), None) = (found.next(), found.next()) else {
            return Err(api::Error::UnknownProcedure(format!("{module}.{name}")));
        };
        let handle = self.session.bind_procedure(procedure).map_err(error)?;
        let generation = handle.generation();
        Ok(api::BoundProcedure::from_provider(handle, generation))
    }
    fn call_bound(
        &self,
        handle: &api::BoundProcedure,
        args: &[api::Variant],
        max_steps: u64,
    ) -> Result<api::Variant, api::Error> {
        let handle = dynamic_bound(handle)?;
        self.session
            .call_bound(handle, args, max_steps)
            .map_err(error)
    }
    fn call_bound_waiting(
        &self,
        handle: &api::BoundProcedure,
        args: &[api::Variant],
        max_steps: u64,
    ) -> Result<api::CallProgress, api::Error> {
        let handle = dynamic_bound(handle)?;
        self.session
            .call_bound_waiting(handle, args, max_steps)
            .map_err(error)
    }
    fn resume_waiting(&self) -> Result<api::CallProgress, api::Error> {
        self.session.resume_waiting().map_err(error)
    }
    fn cancel_waiting(&self) {
        self.session.cancel_waiting();
    }
    fn call_bound_reentrant(
        &self,
        handle: &api::BoundProcedure,
        args: &[api::Variant],
    ) -> Result<api::Variant, api::Error> {
        let handle = dynamic_bound(handle)?;
        self.session
            .call_bound_reentrant(handle, args)
            .map_err(error)
    }
    fn bind_slots(
        &self,
        module: &str,
        name: &str,
        arguments: &[api::ScalarType],
        result: api::ScalarType,
    ) -> Result<api::BoundProcedure, api::Error> {
        let handle = self
            .session
            .bind(module, name, crate::ProcedureKind::Function)
            .map_err(error)?;
        self.session
            .bind_slots(&handle, arguments, result)
            .map_err(error)?;
        let generation = handle.generation();
        Ok(api::BoundProcedure::from_provider(
            TypedBound(handle),
            generation,
        ))
    }
    fn call_slots(
        &self,
        handle: &api::BoundProcedure,
        args: &[api::Slot<'_>],
        context: &mut api::TypedContext,
    ) -> Result<api::ScalarBits, api::Error> {
        let bound = handle
            .provider_payload::<TypedBound>()
            .ok_or(api::Error::StaleHandle)?;
        if handle.generation() != bound.0.generation() {
            return Err(api::Error::StaleHandle);
        }
        self.session
            .call_slots(&bound.0, args, context)
            .map_err(error)
    }
    fn type_bound_slots(
        &self,
        handle: &api::BoundProcedure,
        arguments: &[api::ScalarType],
        result: api::ScalarType,
    ) -> Result<api::BoundProcedure, api::Error> {
        let handle = dynamic_bound(handle)?;
        self.session
            .bind_slots(handle, arguments, result)
            .map_err(error)?;
        Ok(api::BoundProcedure::from_provider(
            TypedBound(handle.clone()),
            handle.generation(),
        ))
    }
    fn reset(&self) -> Result<(), api::Error> {
        self.session.reset().map_err(error)
    }
    fn reload(&mut self, project: &api::Project) -> Result<(), api::Error> {
        if let Some(mut graph) = self.graph.clone() {
            let root = graph
                .projects
                .iter_mut()
                .find(|n| n.project.name.eq_ignore_ascii_case(&graph.root))
                .ok_or_else(|| api::Error::Compile("missing graph root".into()))?;
            if !root.project.name.eq_ignore_ascii_case(&project.name) {
                return Err(api::Error::Compile(
                    "reload changes source graph root identity".into(),
                ));
            }
            root.project = project.clone();
            return api::Session::reload_graph(self, &graph);
        }
        let module = self.provider.compile(project)?;
        self.session.reload(module).map_err(error)?;
        self.procedures = catalogue(&self.session, self.session.procedures());
        self.document_procedures = catalogue(&self.session, self.session.document_procedures());
        Ok(())
    }
}
pub(crate) fn error(value: crate::Error) -> api::Error {
    match value {
        crate::Error::Compile(v) => api::Error::Compile(v),
        crate::Error::UnknownProcedure(v) => api::Error::UnknownProcedure(v),
        crate::Error::UnsupportedSignature(v) => api::Error::UnsupportedSignature(v),
        crate::Error::StaleHandle => api::Error::StaleHandle,
        crate::Error::ArgumentMismatch => api::Error::ArgumentMismatch,
        crate::Error::BudgetExceeded => api::Error::BudgetExceeded,
        crate::Error::Reentry => api::Error::Reentry,
        crate::Error::BackendUnavailable => api::Error::BackendUnavailable,
        crate::Error::UnsupportedBackend(v) => api::Error::UnsupportedBackend(v),
        crate::Error::Backend(v) => api::Error::Backend(v),
        crate::Error::Ended => api::Error::Ended,
        crate::Error::Runtime {
            number,
            description,
            vba_source,
        } => api::Error::Runtime {
            number,
            description,
            vba_source,
        },
    }
}
fn kind_to_engine(v: api::ProcedureKind) -> crate::ProcedureKind {
    match v {
        api::ProcedureKind::Sub => crate::ProcedureKind::Sub,
        api::ProcedureKind::Function => crate::ProcedureKind::Function,
        api::ProcedureKind::PropertyGet => crate::ProcedureKind::PropertyGet,
        api::ProcedureKind::PropertyLet => crate::ProcedureKind::PropertyLet,
        api::ProcedureKind::PropertySet => crate::ProcedureKind::PropertySet,
    }
}
fn catalogue<'a>(
    session: &OwnedSession,
    procedures: impl Iterator<Item = &'a crate::Procedure>,
) -> Vec<api::Procedure> {
    procedures
        .map(|p| api::Procedure {
            project: p.project.clone(),
            module: p.module.clone(),
            name: p.name.clone(),
            kind: match p.kind {
                crate::ProcedureKind::Sub => api::ProcedureKind::Sub,
                crate::ProcedureKind::Function => api::ProcedureKind::Function,
                crate::ProcedureKind::PropertyGet => api::ProcedureKind::PropertyGet,
                crate::ProcedureKind::PropertyLet => api::ProcedureKind::PropertyLet,
                crate::ProcedureKind::PropertySet => api::ProcedureKind::PropertySet,
            },
            visibility: match p.visibility {
                crate::Visibility::Public => api::Visibility::Public,
                crate::Visibility::Private => api::Visibility::Private,
                crate::Visibility::Friend => api::Visibility::Friend,
            },
            option_private_module: p.option_private_module,
            parameters: p
                .parameters
                .iter()
                .map(|p| api::Parameter {
                    name: p.name.clone(),
                    ty: ty(&p.ty, session),
                    by_ref: p.by_ref,
                    optional: p.optional,
                    param_array: p.param_array,
                    default: p.default.as_ref().map(default_value),
                    array_element: p.array_element.as_ref().map(array_element),
                })
                .collect(),
            return_type: p.return_type.as_ref().map(|t| ty(t, session)),
        })
        .collect()
}
fn ty(value: &calcvba_ir::CalcTy, session: &OwnedSession) -> api::Type {
    use {api::Type as T, calcvba_ir::CalcTy as O};
    match value {
        O::Variant => T::Variant,
        O::Bool => T::Boolean,
        O::Byte => T::Byte,
        O::Integer => T::Integer,
        O::Long => T::Long,
        O::LongLong => T::LongLong,
        O::Single => T::Single,
        O::Double => T::Double,
        O::Currency => T::Currency,
        O::Date => T::Date,
        O::Decimal => T::Decimal,
        O::Str => T::String,
        O::FixedStr(n) => T::FixedString(*n),
        O::ProcRef => T::Procedure,
        O::Object(calcvba_ir::ObjClass::ComIface(i) | calcvba_ir::ObjClass::Iface(i)) => {
            let interface = session.com_interfaces().get(i.0);
            T::Object {
                name: interface.map(|i| i.name().to_owned()),
                iid: interface.and_then(|i| match i {
                    calcvba_ir::ComInterface::Com(meta) => meta.iid.map(interface_id),
                    _ => None,
                }),
            }
        }
        O::Object(_) => T::Object {
            name: None,
            iid: None,
        },
        O::Record(id) => T::Record(format!("record#{}", id.0)),
        O::Array(element, shape) => T::Array {
            element: Box::new(ty(element, session)),
            rank: match shape {
                calcvba_ir::ArrayShape::Dynamic => None,
                calcvba_ir::ArrayShape::Fixed { rank } => Some(*rank as usize),
            },
        },
    }
}
fn array_element(value: &calcvba_bundle::ArrayElementType) -> api::ArrayElement {
    use {
        api::{ArrayElement as A, Type as T},
        calcvba_bundle::ArrayElementType as E,
    };
    let scalar = match value {
        E::Variant => T::Variant,
        E::Integer => T::Integer,
        E::Long => T::Long,
        E::LongLong => T::LongLong,
        E::Byte => T::Byte,
        E::Single => T::Single,
        E::Double => T::Double,
        E::Currency => T::Currency,
        E::Date => T::Date,
        E::String => T::String,
        E::FixedString(n) => T::FixedString(*n as u32),
        E::Boolean => T::Boolean,
        E::Object => T::Object {
            name: None,
            iid: None,
        },
        E::Interface(iid) => T::Object {
            name: None,
            iid: Some(*iid),
        },
        E::DynamicArray(element) => T::Array {
            element: Box::new(match array_element(element) {
                A::Scalar(ty) => ty,
                _ => T::Variant,
            }),
            rank: None,
        },
        E::Record(fields) => return A::Record(fields.iter().map(array_element).collect()),
        E::FixedArray { element, bounds } => {
            return A::FixedArray {
                element: Box::new(array_element(element)),
                bounds: bounds.iter().map(|b| (b.lower, b.len)).collect(),
            };
        }
    };
    A::Scalar(scalar)
}
pub(super) fn default_value(value: &calcvba_bundle::coreir::CoreConst) -> api::Variant {
    use {api::Variant as V, calcvba_bundle::coreir::CoreConst as C};
    match value {
        C::Empty => V::empty(),
        C::Null => V::null(),
        C::Nothing => V::nothing(),
        C::Bool(b) => V::from_bool(*b),
        C::I16(n) => V::from_i16(*n),
        C::I32(n) => V::from_i32(*n),
        C::I64(n) => V::from_i64(*n),
        C::F64(n) => V::from_f64(f64::from_bits(*n)),
        C::F32(n) => V::from_f32(f32::from_bits(*n)),
        C::Currency(n) => V::from_currency_scaled_i64(*n),
        C::Date(n) => V::from_date_f64(f64::from_bits(*n)),
        C::Str(s) => V::from_string(s.clone()),
        C::NullStr => V::null_string(),
        C::Missing => V::from_scode(0x8002_0004u32 as i32),
    }
}
pub(crate) fn interface_id(iid: ComInterfaceIid) -> api::InterfaceId {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&iid.data1.to_le_bytes());
    bytes[4..6].copy_from_slice(&iid.data2.to_le_bytes());
    bytes[6..8].copy_from_slice(&iid.data3.to_le_bytes());
    bytes[8..].copy_from_slice(&iid.data4);
    bytes
}
struct Libraries<'a>(
    &'a [api::TypedObjectLibrary],
    &'a dyn TypeLibResolver,
    Option<calcvba_symbol::DictionarySource>,
    /// Whether the host may activate native COM classes; a host that may not gets the engine's
    /// own Scripting.Dictionary.
    bool,
);
impl TypeLibResolver for Libraries<'_> {
    fn resolve_shared(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_symbol::SharedTypeLib> {
        let typed = self
            .0
            .iter()
            .any(|l| l.name.eq_ignore_ascii_case(&request.reference_name));
        if !typed {
            return self.1.resolve_shared(request);
        }
        let blob = self.resolve(request)?;
        let interface_iid = self.interface_iid(request, &blob);
        Some(calcvba_symbol::SharedTypeLib::new(blob, interface_iid))
    }
    fn dictionary_source(&self) -> calcvba_symbol::DictionarySource {
        if !self.3 {
            return calcvba_symbol::DictionarySource::Engine;
        }
        self.2.unwrap_or_else(|| self.1.dictionary_source())
    }
    fn interface_iid(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
        blob: &calcvba_com::TypeLibMetadataBlob,
    ) -> Option<ComInterfaceIid> {
        let Some(library) = self
            .0
            .iter()
            .find(|l| l.name.eq_ignore_ascii_case(&request.reference_name))
        else {
            return self.1.interface_iid(request, blob);
        };
        let interface = match &request.requested_coclass {
            Some(name) => library
                .interfaces
                .iter()
                .find(|i| i.name.eq_ignore_ascii_case(name))?,
            None => library.interfaces.first()?,
        };
        Some(ComInterfaceIid {
            data1: u32::from_le_bytes(interface.iid[..4].try_into().ok()?),
            data2: u16::from_le_bytes(interface.iid[4..6].try_into().ok()?),
            data3: u16::from_le_bytes(interface.iid[6..8].try_into().ok()?),
            data4: interface.iid[8..].try_into().ok()?,
        })
    }
    fn resolve(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        let Some(library) = self
            .0
            .iter()
            .find(|l| l.name.eq_ignore_ascii_case(&request.reference_name))
        else {
            return self.1.resolve(request);
        };
        let interface = match &request.requested_coclass {
            Some(name) => library
                .interfaces
                .iter()
                .find(|i| i.name.eq_ignore_ascii_case(name))?,
            None => library.interfaces.first()?,
        };
        let bound = interface
            .members
            .iter()
            .map(|m| m.slot + 1)
            .max()
            .unwrap_or(0) as u16;
        let iid = ComInterfaceIid {
            data1: u32::from_le_bytes(interface.iid[..4].try_into().ok()?),
            data2: u16::from_le_bytes(interface.iid[4..6].try_into().ok()?),
            data3: u16::from_le_bytes(interface.iid[6..8].try_into().ok()?),
            data4: interface.iid[8..].try_into().ok()?,
        };
        let members: Vec<_> = interface
            .members
            .iter()
            .map(|m| TypeLibMemberMetadata {
                name: m.name.clone(),
                token: m.slot as i32 + 1,
                vtable_slot: Some(m.slot as u16),
                requires_argument: !m.parameters.is_empty(),
                invoke_kind: match m.kind {
                    api::TypedMemberKind::Method => calcvba_com::TypeLibMemberInvokeKind::Method,
                    api::TypedMemberKind::PropertyGet => {
                        calcvba_com::TypeLibMemberInvokeKind::PropertyGet
                    }
                    api::TypedMemberKind::PropertyLet => {
                        calcvba_com::TypeLibMemberInvokeKind::PropertyPut
                    }
                    api::TypedMemberKind::PropertySet => {
                        calcvba_com::TypeLibMemberInvokeKind::PropertyPutRef
                    }
                },
                parameter_names: (0..m.parameters.len()).map(|i| format!("arg{i}")).collect(),
                parameter_optional: vec![false; m.parameters.len()],
                parameter_optional_defaults: vec![],
                is_default_member: m.is_default,
                parameter_types: m.parameters.iter().map(|p| param_type(*p)).collect(),
                parameter_wire_types: m.parameters.iter().map(|p| self.wire_type(*p)).collect(),
                parameter_iids: m
                    .parameters
                    .iter()
                    .map(|p| p.interface().map(com_iid))
                    .collect(),
                return_type: (m.result != api::ValueType::Void).then(|| param_type(m.result)),
                return_wire_type: (m.result != api::ValueType::Void)
                    .then(|| self.wire_type(m.result)),
                callconv_is_stdcall: false,
                is_dual: false,
                interface_iid: Some(iid),
                source_typekind: None,
                vtable_slot_bound: Some(bound),
            })
            .collect();
        Some(calcvba_com::TypeLibMetadataBlob {
            constants: Default::default(),
            identity: calcvba_com::TypeLibResolvedIdentity {
                reference_name: request.reference_name.clone(),
                requested_coclass: request.requested_coclass.clone(),
                importlib: "calcvba-host-slots-v1".into(),
                libid: None,
                major_version: 1,
                minor_version: 0,
                lcid: None,
                cache_key: format!("host-slots:{}:{}", library.name, interface.name),
            },
            activation_prog_id: None,
            member_name_to_token: members.iter().map(|m| (m.name.clone(), m.token)).collect(),
            members,
            events: vec![],
            coclass_names: library.interfaces.iter().map(|i| i.name.clone()).collect(),
            enum_type_names: Vec::new(),
            coclass_prog_ids: Vec::new(),
            app_objects: Vec::new(),
            extensible: false,
        })
    }
}
fn com_iid(iid: api::InterfaceId) -> ComInterfaceIid {
    ComInterfaceIid {
        data1: u32::from_le_bytes(iid[..4].try_into().expect("IID")),
        data2: u16::from_le_bytes(iid[4..6].try_into().expect("IID")),
        data3: u16::from_le_bytes(iid[6..8].try_into().expect("IID")),
        data4: iid[8..].try_into().expect("IID"),
    }
}
impl Libraries<'_> {
    fn wire_type(&self, ty: api::ValueType) -> W {
        if let api::ValueType::Interface(iid) = ty {
            for library in self.0 {
                if let Some(interface) = library.interfaces.iter().find(|i| i.iid == iid) {
                    return W::InterfacePointer {
                        name: format!("{}.{}", library.name, interface.name),
                    };
                }
            }
        }
        W::Automation(param_type(ty))
    }
}
fn param_type(t: api::ValueType) -> P {
    match t.carrier() {
        api::ValueType::Long => P::Long,
        api::ValueType::Double => P::Double,
        api::ValueType::Boolean => P::Boolean,
        api::ValueType::String => P::String,
        api::ValueType::Variant => P::Variant,
        api::ValueType::HostObject => P::Object,
        _ => P::Variant,
    }
}
fn legacy_library(library: &api::ObjectLibrary) -> api::TypedObjectLibrary {
    api::TypedObjectLibrary {
        name: library.name.clone(),
        interfaces: library
            .interfaces
            .iter()
            .map(|interface| api::TypedObjectInterface {
                name: interface.name.clone(),
                iid: interface.iid,
                members: interface
                    .members
                    .iter()
                    .map(|m| api::TypedObjectMember {
                        name: m.name.clone(),
                        slot: m.slot,
                        kind: match m.kind {
                            api::MemberKind::Method => api::TypedMemberKind::Method,
                            api::MemberKind::PropertyGet => api::TypedMemberKind::PropertyGet,
                        },
                        parameters: m.parameters.iter().copied().map(Into::into).collect(),
                        result: m.result.into(),
                        is_default: m.is_default,
                    })
                    .collect(),
            })
            .collect(),
    }
}
fn validate_typed_libraries(libraries: &[api::TypedObjectLibrary]) -> Result<(), api::Error> {
    let invalid = |why: &str| api::Error::UnsupportedSignature(why.into());
    let mut names = std::collections::HashSet::new();
    let mut iids = std::collections::HashSet::new();
    for library in libraries {
        if library.name.trim().is_empty() || !names.insert(library.name.to_ascii_lowercase()) {
            return Err(invalid("duplicate/empty typed host library"));
        }
        let mut interfaces = std::collections::HashSet::new();
        for interface in &library.interfaces {
            if interface.name.trim().is_empty()
                || !interfaces.insert(interface.name.to_ascii_lowercase())
                || interface.iid == [0; 16]
                || !iids.insert(interface.iid)
            {
                return Err(invalid("duplicate/empty typed host interface or IID"));
            }
            let mut slots = std::collections::HashSet::new();
            let mut members = std::collections::HashSet::new();
            let mut default = None;
            for member in &interface.members {
                let name = member.name.to_ascii_lowercase();
                if member.slot >= u16::MAX as usize
                    || !slots.insert(member.slot)
                    || name.trim().is_empty()
                    || !members.insert((name.clone(), member.kind as u8))
                    || api::value_slot_signature(&member.parameters, member.result).is_none()
                {
                    return Err(invalid("invalid typed host slot/signature"));
                }
                if member.is_default {
                    if default.as_ref().is_some_and(|old| *old != name) {
                        return Err(invalid("ambiguous typed default member"));
                    }
                    default = Some(name);
                }
            }
        }
    }
    for ty in libraries
        .iter()
        .flat_map(|l| &l.interfaces)
        .flat_map(|i| &i.members)
        .flat_map(|m| m.parameters.iter().chain(std::iter::once(&m.result)))
    {
        if let Some(iid) = ty.interface()
            && !iids.contains(&iid)
        {
            return Err(invalid(
                "typed member refers to an undeclared interface IID",
            ));
        }
    }
    Ok(())
}
fn validate_libraries(libraries: &[api::ObjectLibrary]) -> Result<(), api::Error> {
    let invalid = |why: &str| api::Error::UnsupportedSignature(why.into());
    let mut names = std::collections::HashSet::new();
    let mut iids = std::collections::HashSet::new();
    for library in libraries {
        if library.name.is_empty() || !names.insert(library.name.to_ascii_lowercase()) {
            return Err(invalid("duplicate/empty host library"));
        }
        let mut interfaces = std::collections::HashSet::new();
        for interface in &library.interfaces {
            if interface.name.is_empty()
                || !interfaces.insert(interface.name.to_ascii_lowercase())
                || interface.iid == [0; 16]
                || !iids.insert(interface.iid)
            {
                return Err(invalid("duplicate/empty host interface or IID"));
            }
            let mut slots = std::collections::HashSet::new();
            let mut members = std::collections::HashSet::new();
            let mut defaults = 0;
            for member in &interface.members {
                defaults += usize::from(member.is_default);
                if member.slot >= u16::MAX as usize
                    || !slots.insert(member.slot)
                    || member.name.trim().is_empty()
                    || !members.insert((member.name.to_ascii_lowercase(), member.kind as u8))
                    || defaults > 1
                    || !matches!(member.parameters.as_slice(), [] | [api::ScalarType::Long])
                    || member.result != api::ScalarType::Double
                {
                    return Err(invalid(
                        "host slots require a unique bounded slot, Double result and zero or one Long argument",
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers with the one it keeps; an answer made from `resolve` would be another.
    struct Keeps(calcvba_symbol::SharedTypeLib);

    impl TypeLibResolver for Keeps {
        fn resolve(
            &self,
            _: &calcvba_com::TypeLibResolveRequest,
        ) -> Option<calcvba_com::TypeLibMetadataBlob> {
            Some((**self.0.metadata()).clone())
        }
        fn resolve_shared(
            &self,
            _: &calcvba_com::TypeLibResolveRequest,
        ) -> Option<calcvba_symbol::SharedTypeLib> {
            Some(self.0.clone())
        }
    }

    fn excel_range() -> calcvba_com::TypeLibResolveRequest {
        calcvba_com::TypeLibResolveRequest {
            reference_name: "Excel".into(),
            requested_coclass: Some("Range".into()),
            importlib_hint: None,
            libid_hint: Some("{00020813-0000-0000-C000-000000000046}".into()),
            major_version_hint: None,
            minor_version_hint: None,
            lcid_hint: None,
        }
    }

    #[test]
    fn a_kept_type_library_is_passed_on_and_not_copied() {
        let request = excel_range();
        let kept = calcvba_symbol::provider::EmbeddedTypeLibResolver
            .resolve_shared(&request)
            .unwrap();
        let keeps = Keeps(kept.clone());
        let through = Libraries(&[], &keeps, None, true);
        assert!(Arc::ptr_eq(
            kept.metadata(),
            through.resolve_shared(&request).unwrap().metadata()
        ));
    }
}
