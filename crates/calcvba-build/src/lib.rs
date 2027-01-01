//! Clean build target orchestration for OxVBA wrapper outputs.
//!
//! `WrappedComServer` builds are intentionally package-first: the compiler emits
//! the canonical OxImage (`.oxi`), derives COM descriptors from the symbol export
//! surface, then wrapper-specific tooling consumes those artifacts.

mod com_descriptor;
mod compile;
mod identity;
mod idl;
mod native;
mod native_com;
mod native_link;
mod place;
pub use native::{
    NativeExecutableBuildOptions, NativeExecutableBuildOutput, NativeLibraryBuildOptions,
    NativeLibraryBuildOutput, build_native_com_executable, build_native_com_library,
    build_native_executable, build_native_library, check_native_image, check_native_program,
    write_native_template,
};
pub use place::error_place;
#[cfg(target_os = "windows")]
mod oleaut_typelib;

use std::fs;
use std::path::{Path, PathBuf};

pub use com_descriptor::{
    ComClassDescriptor, ComEventDescriptor, ComImplementedInterfaceDescriptor,
    ComImplementedInterfaceMethodDescriptor, ComInvokeKind, ComMemberDescriptor,
    ComNativeInterfaceRequirement, ComParamType, ComServerDescriptor, ComWireType,
};
pub use compile::{
    ShimCompileError, compile_shim_dll, compile_typelib, copy_prebuilt_comhost_dll,
    find_prebuilt_comhost_dll,
};
pub use identity::deterministic_uuid;
pub use idl::{generate_idl, generate_native_idl};
#[cfg(target_os = "windows")]
pub use oleaut_typelib::emit_typelib_with_oleaut;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedComServerBuildOptions {
    pub project_path: PathBuf,
    pub out_dir: PathBuf,
    pub compile_dll: bool,
    pub comhost_dll_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedComServerBuildOutput {
    /// The vm3 runtime artifact (`OxImage`) — the typed `.oxi` the in-process COM server links
    /// and runs. This is the sole runtime carrier (vm3 is the only runtime).
    pub oxi_path: PathBuf,
    pub descriptor_path: PathBuf,
    pub idl_path: PathBuf,
    pub dll_target_path: PathBuf,
    pub comhost_source_path: Option<PathBuf>,
    pub tlb_target_path: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("native export: {0}")]
    NativeExport(String),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Project(#[from] calcvba_project::BasProjError),
    #[error("{0}")]
    Bind(#[from] calcvba_bind::BindError),
    #[error("OxIR elaboration failed (vm3 cannot run this project): {0}")]
    Elaborate(String),
    #[error("{0}")]
    Symbol(#[from] calcvba_symbol::SymbolModelError),
    #[error("WrappedComServer requires OutputType=ComServer, found {found:?}")]
    InvalidOutputType { found: calcvba_project::OutputType },
    #[error("WrappedComServer requires BuildTarget=WrappedComServer, found {found:?}")]
    InvalidBuildTarget { found: calcvba_project::BuildTarget },
    #[error("project closure was empty for {path}")]
    EmptyProjectClosure { path: String },
    #[error("ComServer project {project_name} has no exposed class surface")]
    NoComClasses { project_name: String },
    #[error("ComServer project {project_name} has no creatable classes")]
    NoCreatableClasses { project_name: String },
    #[error("class `{class_name}` implements `{interface}` but does not implement `{method_name}`")]
    MissingImplementedInterfaceMember {
        class_name: String,
        interface: String,
        method_name: String,
    },
    #[error(
        "class `{class_name}` implements `{interface}` but `{method_name}` has {found_params} parameter(s); expected {expected_params}"
    )]
    InvalidImplementedInterfaceMemberArity {
        class_name: String,
        interface: String,
        method_name: String,
        expected_params: usize,
        found_params: usize,
    },
    #[error("failed to serialize COM server descriptor: {0}")]
    DescriptorSerialize(serde_json::Error),
    #[error("{0}")]
    ShimCompile(#[from] ShimCompileError),
}

pub fn build_wrapped_com_server(
    options: &WrappedComServerBuildOptions,
) -> Result<WrappedComServerBuildOutput, BuildError> {
    let loaded = load_single_project(&options.project_path)?;
    validate_wrapped_com_server_project(&loaded)?;

    fs::create_dir_all(&options.out_dir).map_err(|source| BuildError::Io {
        path: options.out_dir.display().to_string(),
        source,
    })?;

    let closure = calcvba_project::load_project_closure(&options.project_path)?;
    let root_manifest = closure
        .last()
        .ok_or_else(|| BuildError::EmptyProjectClosure {
            path: options.project_path.display().to_string(),
        })?;
    let project_name = root_manifest.project_name.clone();
    let artifact_stem = artifact_stem(&project_name);

    let ox_image = build_artifacts(
        &closure,
        calcvba_symbol::DictionarySource::platform_default(),
        &calcvba_ir::elaborate::ElaborateOptions::default(),
    )?;
    let oxi_path = options.out_dir.join(format!("{artifact_stem}.oxi"));
    write_bytes(
        &oxi_path,
        &ox_image
            .to_bytes()
            .map_err(|err| BuildError::Elaborate(err.to_string()))?,
    )?;

    let mut descriptor = build_com_descriptor(root_manifest)?;
    descriptor.jit = loaded.runtime_flavor == calcvba_project::RuntimeFlavor::Jit;
    if descriptor.classes.is_empty() {
        return Err(BuildError::NoComClasses { project_name });
    }
    if descriptor.creatable_classes().next().is_none() {
        return Err(BuildError::NoCreatableClasses { project_name });
    }

    let descriptor_path = options
        .out_dir
        .join(format!("{artifact_stem}.comserver.json"));
    let descriptor_bytes =
        serde_json::to_vec_pretty(&descriptor).map_err(BuildError::DescriptorSerialize)?;
    write_bytes(&descriptor_path, &descriptor_bytes)?;

    let idl_path = options.out_dir.join(format!("{artifact_stem}.idl"));
    write_text(&idl_path, &generate_idl(&descriptor))?;
    let tlb_target_path = options.out_dir.join(format!("{artifact_stem}.tlb"));

    let dll_target_path = options.out_dir.join(format!("{artifact_stem}.dll"));
    let mut comhost_source_path = options.comhost_dll_path.clone();
    if options.compile_dll {
        compile_typelib(&idl_path, &tlb_target_path)?;
        let copied_from =
            copy_prebuilt_comhost_dll(options.comhost_dll_path.as_deref(), &dll_target_path)?;
        comhost_source_path = Some(copied_from);
    }

    Ok(WrappedComServerBuildOutput {
        oxi_path,
        descriptor_path,
        idl_path,
        dll_target_path,
        comhost_source_path,
        tlb_target_path,
    })
}

/// Package a project closure as the current typed executable artifact. This
/// target emits no wrapper and makes no native DLL/EXE claim.
pub fn build_oximage(project_path: &Path, out_dir: &Path) -> Result<PathBuf, BuildError> {
    let closure = calcvba_project::load_project_closure(project_path)?;
    let root = closure
        .last()
        .ok_or_else(|| BuildError::EmptyProjectClosure {
            path: project_path.display().to_string(),
        })?;
    let image = build_artifacts(
        &closure,
        calcvba_symbol::DictionarySource::platform_default(),
        &calcvba_ir::elaborate::ElaborateOptions::default(),
    )?;
    let bytes = image
        .to_bytes()
        .map_err(|err| BuildError::Elaborate(err.to_string()))?;
    fs::create_dir_all(out_dir).map_err(|source| BuildError::Io {
        path: out_dir.display().to_string(),
        source,
    })?;
    let path = out_dir.join(format!("{}.oxi", artifact_stem(&root.project_name)));
    write_bytes(&path, &bytes)?;
    Ok(path)
}

fn load_single_project(path: &Path) -> Result<calcvba_project::LoadedProject, BuildError> {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("vbp"))
    {
        Ok(calcvba_project::load_vbp(path)?)
    } else {
        Ok(calcvba_project::load_basproj(path)?)
    }
}

fn validate_wrapped_com_server_project(
    loaded: &calcvba_project::LoadedProject,
) -> Result<(), BuildError> {
    if loaded.output_type != calcvba_project::OutputType::ComServer {
        return Err(BuildError::InvalidOutputType {
            found: loaded.output_type,
        });
    }
    if loaded.build_target != calcvba_project::BuildTarget::WrappedComServer {
        return Err(BuildError::InvalidBuildTarget {
            found: loaded.build_target,
        });
    }
    Ok(())
}

/// Bind the closure once, then elaborate the shared typed OxImage artifact.
/// VM3 and JIT execute this artifact; backend-specific admission happens when run.
fn build_artifacts(
    closure: &[calcvba_symbol::manifest::SymbolProjectManifest],
    dictionary: calcvba_symbol::DictionarySource,
    options: &calcvba_ir::elaborate::ElaborateOptions,
) -> Result<calcvba_ir::CalcImage, BuildError> {
    let typelibs = BuildTypes(dictionary);
    let programs = calcvba_bind::bind_projects(closure, &typelibs)?;
    let mut ox_programs: Vec<calcvba_ir::CalcProgram> = programs
        .iter()
        .map(|program| calcvba_ir::elaborate::elaborate_with(program, options))
        .collect::<Result<_, _>>()
        .map_err(|err| BuildError::Elaborate(err.to_string()))?;
    // The image runs without its project files: it keeps the settings that change how it runs.
    for (program, manifest) in ox_programs.iter_mut().zip(closure) {
        program.codepage = manifest.codepage;
        program.mac_dialect = calcvba_symbol::portability::is_mac_dialect(manifest);
    }
    Ok(calcvba_ir::CalcImage::new(ox_programs))
}

fn build_com_descriptor(
    root_manifest: &calcvba_symbol::manifest::SymbolProjectManifest,
) -> Result<ComServerDescriptor, BuildError> {
    let typelibs = calcvba_symbol::CatalogTypeLibResolver;
    let env = calcvba_symbol::build_resolution_environment(root_manifest, &typelibs)?;
    let surface = env
        .export_surfaces()
        .first()
        .expect("resolution environment always includes active export surface");
    let descriptor =
        ComServerDescriptor::from_surface_with_references(surface, &root_manifest.references);
    validate_implemented_interfaces(&descriptor, &env)?;
    Ok(descriptor)
}

fn validate_implemented_interfaces(
    descriptor: &ComServerDescriptor,
    env: &calcvba_symbol::provider::ResolutionEnvironment,
) -> Result<(), BuildError> {
    use calcvba_symbol::model::{SymbolImpl, SymbolNamespace};

    for class in &descriptor.classes {
        let Some(class_scope) = env.module_scope(&class.class_name) else {
            continue;
        };
        for interface in &class.implemented_interfaces {
            for method in &interface.methods {
                let symbol = match env.symbols.find_in_scope(
                    class_scope,
                    SymbolNamespace::Procedure,
                    &method.vba_name,
                ) {
                    Ok(Some(symbol)) => symbol,
                    _ => {
                        return Err(BuildError::MissingImplementedInterfaceMember {
                            class_name: class.class_name.clone(),
                            interface: interface.name.clone(),
                            method_name: method.vba_name.clone(),
                        });
                    }
                };
                let found_params =
                    env.symbols
                        .symbol(symbol)
                        .and_then(|symbol| match &symbol.imp {
                            SymbolImpl::Signature(signature_id) => env
                                .signatures
                                .get(*signature_id)
                                .map(|signature| signature.params.len()),
                            SymbolImpl::Property(group) => {
                                let signature_id = match method.invoke_kind {
                                    ComInvokeKind::PropertyGet => group.get,
                                    ComInvokeKind::PropertyPut => group.let_,
                                    ComInvokeKind::PropertyPutRef => group.set,
                                    ComInvokeKind::Method => None,
                                }?;
                                env.signatures
                                    .get(signature_id)
                                    .map(|signature| signature.params.len())
                            }
                            _ => None,
                        });
                let Some(found_params) = found_params else {
                    return Err(BuildError::MissingImplementedInterfaceMember {
                        class_name: class.class_name.clone(),
                        interface: interface.name.clone(),
                        method_name: method.vba_name.clone(),
                    });
                };
                if found_params != method.parameter_types.len() {
                    return Err(BuildError::InvalidImplementedInterfaceMemberArity {
                        class_name: class.class_name.clone(),
                        interface: interface.name.clone(),
                        method_name: method.vba_name.clone(),
                        expected_params: method.parameter_types.len(),
                        found_params,
                    });
                }
            }
        }
    }
    Ok(())
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), BuildError> {
    fs::write(path, bytes).map_err(|source| BuildError::Io {
        path: path.display().to_string(),
        source,
    })
}

fn write_text(path: &Path, text: &str) -> Result<(), BuildError> {
    write_bytes(path, text.as_bytes())
}

fn artifact_stem(project_name: &str) -> String {
    let mut out = String::new();
    for ch in project_name.chars() {
        if ch == '_' || ch == '-' || ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "OxVbaComServer".to_string()
    } else {
        out
    }
}

/// The catalog resolver, with the build lane's choice of `Scripting.Dictionary`.
struct BuildTypes(calcvba_symbol::DictionarySource);

impl calcvba_symbol::TypeLibResolver for BuildTypes {
    fn resolve(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        calcvba_symbol::CatalogTypeLibResolver.resolve(request)
    }
    fn resolve_shared(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_symbol::SharedTypeLib> {
        calcvba_symbol::CatalogTypeLibResolver.resolve_shared(request)
    }
    fn interface_iid(
        &self,
        request: &calcvba_com::TypeLibResolveRequest,
        blob: &calcvba_com::TypeLibMetadataBlob,
    ) -> Option<calcvba_com::ComInterfaceIid> {
        calcvba_symbol::CatalogTypeLibResolver.interface_iid(request, blob)
    }
    fn dictionary_source(&self) -> calcvba_symbol::DictionarySource {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn com_server_source_instancing_reaches_descriptor_and_typelib() {
        let temp = TestDir::new("com_server_source_instancing");
        for (name, source) in [
            (
                "Calculator",
                include_str!("../../../examples/comserver/Calculator.cls"),
            ),
            (
                "Counter",
                include_str!("../../../examples/comserver/Counter.cls"),
            ),
            (
                "PublicItem",
                include_str!("../../../examples/comserver/PublicItem.cls"),
            ),
            (
                "PrivateItem",
                include_str!("../../../examples/comserver/PrivateItem.cls"),
            ),
            (
                "Globals",
                include_str!("../../../examples/comserver/Globals.cls"),
            ),
        ] {
            write(&temp.path.join(format!("{name}.cls")), source);
        }
        let project_path = temp.path.join("ComServer.basproj");
        write(
            &project_path,
            include_str!("../../../examples/comserver/ComServer.basproj"),
        );
        let output = build_wrapped_com_server(&WrappedComServerBuildOptions {
            project_path,
            out_dir: temp.path.join("out"),
            compile_dll: false,
            comhost_dll_path: None,
        })
        .unwrap();
        let descriptor: ComServerDescriptor =
            serde_json::from_slice(&fs::read(output.descriptor_path).unwrap()).unwrap();
        assert_eq!(descriptor.classes.len(), 4);
        assert!(
            !descriptor
                .classes
                .iter()
                .any(|class| class.class_name == "PrivateItem")
        );
        let class = |name: &str| {
            descriptor
                .classes
                .iter()
                .find(|class| class.class_name == name)
                .unwrap()
        };
        assert!(class("Calculator").creatable);
        assert!(!class("PublicItem").creatable);
        assert!(class("Globals").global_namespace);
        assert!(!class("Calculator").global_namespace);
        let idl = fs::read_to_string(output.idl_path).unwrap();
        assert!(idl.contains("noncreatable\n    ]\n    coclass PublicItem"));
        assert!(idl.contains("[in, optional] VARIANT value"));
        assert!(idl.contains("appobject\n    ]\n    coclass Globals"));
        let project_path = temp.path.join("ComServer.basproj");
        let source = fs::read_to_string(&project_path).unwrap().replace(
            "</PropertyGroup>",
            "<RuntimeFlavor>Jit</RuntimeFlavor></PropertyGroup>",
        );
        write(&project_path, &source);
        // RuntimeFlavor=Jit builds, and the descriptor tells the server to run the JIT.
        let jit = build_wrapped_com_server(&WrappedComServerBuildOptions {
            project_path,
            out_dir: temp.path.join("jit"),
            compile_dll: false,
            comhost_dll_path: None,
        })
        .expect("RuntimeFlavor=Jit builds");
        let jit: ComServerDescriptor =
            serde_json::from_str(&fs::read_to_string(jit.descriptor_path).unwrap()).unwrap();
        assert!(jit.jit);
        assert!(!descriptor.jit);
    }

    #[test]
    fn wrapped_com_server_build_emits_package_descriptor_and_idl() {
        let temp = TestDir::new("wrapped_com_server_build_emits_package_descriptor_and_idl");
        let project_path = temp.path.join("Demo.basproj");
        let class_path = temp.path.join("Calculator.cls");
        let pinger_path = temp.path.join("Pinger.cls");
        let counter_path = temp.path.join("Counter.cls");
        let returner_path = temp.path.join("Returner.cls");
        let object_relay_path = temp.path.join("ObjectRelay.cls");
        let addin_path = temp.path.join("OfficeAddin.cls");
        let ribbon_path = temp.path.join("RibbonAddin.cls");
        let rtd_path = temp.path.join("RtdTicker.cls");
        let rtd_timer_path = temp.path.join("RtdTimer.bas");
        let out_dir = temp.path.join("out");

        write(
            &class_path,
            r#"
Public Event Changed(ByVal value As Long)

Public Function Add(ByVal a As Long, ByVal b As Long) As Long
    Add = a + b
End Function

Public Sub Fire(ByVal value As Long)
    RaiseEvent Changed(value)
End Sub
"#,
        );
        write(
            &pinger_path,
            r#"
Public Function Ping() As Long
    Ping = 42
End Function

Public Function AddPair(ByVal a As Long, ByVal b As Long) As Long
    AddPair = a + b
End Function

Public Function Average(ByVal a As Double, ByVal b As Double) As Double
    Average = (a + b) / 2#
End Function
"#,
        );
        write(
            &counter_path,
            r#"
Private mValue As Long

Public Property Get Value() As Long
    Value = mValue
End Property

Public Property Let Value(ByVal newValue As Long)
    mValue = newValue
End Property
"#,
        );
        write(
            &returner_path,
            r#"
Public Function ReturnSelf() As Object
    Set ReturnSelf = Me
End Function

Public Function Ping() As Long
    Ping = 42
End Function
"#,
        );
        write(
            &object_relay_path,
            r#"
Public Function Ping() As Long
    Ping = 42
End Function

Public Function EchoPing(ByVal other As Object) As Long
    EchoPing = other.Ping()
End Function
"#,
        );
        write(
            &addin_path,
            r#"
Implements AddInDesignerObjects.IDTExtensibility2

Private Sub IDTExtensibility2_OnConnection(ByVal Application As Variant, ByVal ConnectMode As Long, ByVal AddInInst As Variant, ByVal custom As Variant)
End Sub

Private Sub IDTExtensibility2_OnDisconnection(ByVal RemoveMode As Long, ByVal custom As Variant)
End Sub

Private Sub IDTExtensibility2_OnAddInsUpdate(ByVal custom As Variant)
End Sub

Private Sub IDTExtensibility2_OnStartupComplete(ByVal custom As Variant)
End Sub

Private Sub IDTExtensibility2_OnBeginShutdown(ByVal custom As Variant)
End Sub
"#,
        );
        write(
            &ribbon_path,
            r#"
Implements Office.IRibbonExtensibility

Private Function IRibbonExtensibility_GetCustomUI(ByVal RibbonID As String) As String
    IRibbonExtensibility_GetCustomUI = "<customUI xmlns=""http://schemas.microsoft.com/office/2009/07/customui""></customUI>"
End Function
"#,
        );
        write(
            &rtd_path,
            r#"
Implements Excel.IRtdServer

Private Function IRtdServer_ServerStart(ByVal CallbackObject As Variant) As Long
    IRtdServer_ServerStart = StartRtdTimer(CallbackObject)
End Function

Private Function IRtdServer_ConnectData(ByVal TopicID As Long, ByVal Strings As Variant, ByVal GetNewValues As Boolean) As Variant
    AddRtdTopic TopicID
    IRtdServer_ConnectData = TopicID + 100
End Function

Private Function IRtdServer_RefreshData(ByVal TopicCount As Long) As Variant
    Dim count As Long
    count = GetRtdTopicCount()
    If count < 1 Then
        count = 1
    End If
    Dim data As Variant
    ReDim data(0 To 1, 0 To count - 1)
    FillRtdData data
    TopicCount = GetRtdTopicCount()
    IRtdServer_RefreshData = data
End Function

Private Sub IRtdServer_DisconnectData(ByVal TopicID As Long)
    RemoveRtdTopic TopicID
End Sub

Private Function IRtdServer_Heartbeat() As Long
    IRtdServer_Heartbeat = 1
End Function

Private Sub IRtdServer_ServerTerminate()
    StopRtdTimer
End Sub
"#,
        );
        write(
            &rtd_timer_path,
            r#"
Private Declare PtrSafe Function SetTimer Lib "user32" (ByVal hwnd As LongPtr, ByVal nIDEvent As LongPtr, ByVal uElapse As Long, ByVal lpTimerFunc As LongPtr) As LongPtr
Private Declare PtrSafe Function KillTimer Lib "user32" (ByVal hwnd As LongPtr, ByVal nIDEvent As LongPtr) As Long
Private Declare PtrSafe Function GetCurrentThreadId Lib "kernel32" () As Long

Private gCallback As Object
Private gTimerId As LongPtr
Private gTick As Long
Private gTopicCount As Long
Private gTopicIds(1 To 32) As Long
Private gMainThreadId As Long
Private gTimerThreadMismatch As Long

Public Function StartRtdTimer(ByVal CallbackObject As Variant) As Long
    Set gCallback = CallbackObject
    gMainThreadId = GetCurrentThreadId()
    gTimerId = SetTimer(0, 0, 1000, AddressOf TimerProc)
    If gTimerId <> 0 Then
        StartRtdTimer = 1
    Else
        StartRtdTimer = 0
    End If
End Function

Public Sub StopRtdTimer()
    If gTimerId <> 0 Then
        KillTimer 0, gTimerId
        gTimerId = 0
    End If
    Set gCallback = Nothing
End Sub

Public Sub AddRtdTopic(ByVal TopicID As Long)
    Dim i As Long
    For i = 1 To gTopicCount
        If gTopicIds(i) = TopicID Then
            Exit Sub
        End If
    Next i
    If gTopicCount < 32 Then
        gTopicCount = gTopicCount + 1
        gTopicIds(gTopicCount) = TopicID
    End If
End Sub

Public Sub RemoveRtdTopic(ByVal TopicID As Long)
    Dim i As Long
    Dim j As Long
    For i = 1 To gTopicCount
        If gTopicIds(i) = TopicID Then
            For j = i To gTopicCount - 1
                gTopicIds(j) = gTopicIds(j + 1)
            Next j
            gTopicIds(gTopicCount) = 0
            gTopicCount = gTopicCount - 1
            Exit Sub
        End If
    Next i
End Sub

Public Function GetRtdTopicCount() As Long
    GetRtdTopicCount = gTopicCount
End Function

Public Function GetRtdTick() As Long
    GetRtdTick = gTick
End Function

Public Sub FillRtdData(ByRef data As Variant)
    Dim i As Long
    For i = 1 To gTopicCount
        data(0, i - 1) = gTopicIds(i)
        data(1, i - 1) = gTick
    Next i
End Sub

Public Sub TimerProc(ByVal hwnd As LongPtr, ByVal uMsg As Long, ByVal idEvent As LongPtr, ByVal dwTime As Long)
    If GetCurrentThreadId() <> gMainThreadId Then
        gTimerThreadMismatch = 1
    End If
    gTick = gTick + 1
    If Not gCallback Is Nothing Then
        gCallback.UpdateNotify
    End If
End Sub

Public Function TimerThreadMatchesMain() As Long
    If gTick <> 0 And gTimerThreadMismatch = 0 Then
        TimerThreadMatchesMain = 1
    Else
        TimerThreadMatchesMain = 0
    End If
End Function
"#,
        );
        write(
            &project_path,
            r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
  <PropertyGroup>
    <OutputType>ComServer</OutputType>
    <BuildTarget>WrappedComServer</BuildTarget>
    <ProjectName>DemoServer</ProjectName>
  </PropertyGroup>
  <ItemGroup>
    <COMReference Include="Excel">
      <Guid>{00020813-0000-0000-C000-000000000046}</Guid>
      <VersionMajor>1</VersionMajor>
      <VersionMinor>9</VersionMinor>
      <Lcid>0</Lcid>
    </COMReference>
    <COMReference Include="AddInDesignerObjects">
      <Guid>{AC0714F2-3D04-11D1-AE7D-00A0C90F26F4}</Guid>
      <VersionMajor>1</VersionMajor>
      <VersionMinor>0</VersionMinor>
      <Lcid>0</Lcid>
    </COMReference>
    <COMReference Include="Office">
      <Guid>{2DF8D04C-5BFA-101B-BDE5-00AA0044DE52}</Guid>
      <VersionMajor>2</VersionMajor>
      <VersionMinor>8</VersionMinor>
      <Lcid>0</Lcid>
    </COMReference>
    <ClassModule Include="Calculator.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.Calculator</ProgId>

    </ClassModule>
    <ClassModule Include="Pinger.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.Pinger</ProgId>

    </ClassModule>
    <ClassModule Include="Counter.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.Counter</ProgId>

    </ClassModule>
    <ClassModule Include="Returner.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.Returner</ProgId>

    </ClassModule>
    <ClassModule Include="ObjectRelay.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.ObjectRelay</ProgId>

    </ClassModule>
    <ClassModule Include="OfficeAddin.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.OfficeAddin</ProgId>

    </ClassModule>
    <ClassModule Include="RibbonAddin.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.RibbonAddin</ProgId>

    </ClassModule>
    <ClassModule Include="RtdTicker.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.RtdTicker</ProgId>

    </ClassModule>
    <Module Include="RtdTimer.bas" />
  </ItemGroup>
</Project>
"#,
        );

        let output = build_wrapped_com_server(&WrappedComServerBuildOptions {
            project_path,
            out_dir,
            compile_dll: false,
            comhost_dll_path: None,
        })
        .expect("WrappedComServer build should emit artifacts");

        let image_bytes = std::fs::read(&output.oxi_path).expect("oxi should exist");
        let image = calcvba_ir::CalcImage::from_bytes(&image_bytes).expect("oxi should parse");
        assert_eq!(image.programs.len(), 1);
        assert_eq!(image.entry, 0);

        let descriptor_text =
            std::fs::read_to_string(&output.descriptor_path).expect("descriptor should exist");
        let descriptor: ComServerDescriptor =
            serde_json::from_str(&descriptor_text).expect("descriptor should parse");
        assert_eq!(descriptor.project_name, "DemoServer");
        let class = descriptor
            .classes
            .iter()
            .find(|class| class.class_name == "Calculator")
            .expect("Calculator descriptor");
        assert!(class.creatable);
        assert_eq!(class.prog_id, "DemoServer.Calculator");
        assert_eq!(class.description.as_deref(), Some("Calculator class"));
        assert!(class.members.iter().any(|member| member.name == "Add"));
        assert!(class.events.iter().any(|event| event.name == "Changed"));
        let pinger = descriptor
            .classes
            .iter()
            .find(|class| class.class_name == "Pinger")
            .expect("Pinger descriptor");
        assert_eq!(pinger.members.len(), 3);
        assert_eq!(pinger.members[0].vtable_slot, Some(7));
        assert_eq!(pinger.members[1].vtable_slot, Some(8));
        assert_eq!(pinger.members[2].vtable_slot, Some(9));

        let idl = std::fs::read_to_string(&output.idl_path).expect("idl should exist");
        assert!(idl.contains("library DemoServerLib"));
        assert!(idl.contains("dispinterface ICalculator"));
        assert!(idl.contains("dispinterface _CalculatorEvents"));
        assert!(idl.contains("long Add([in] long a, [in] long b);"));
        assert!(idl.contains("void Fire([in] long value);"));
        assert!(idl.contains("void Changed"));
        assert!(idl.contains("interface IPinger : IDispatch"));
        assert!(idl.contains("HRESULT Ping([out, retval] long* result);"));
        assert!(
            idl.contains("HRESULT AddPair([in] long a, [in] long b, [out, retval] long* result);")
        );
        assert!(idl.contains(
            "HRESULT Average([in] double a, [in] double b, [out, retval] double* result);"
        ));
        assert!(idl.contains("[default] interface IPinger;"));
        let counter = descriptor
            .classes
            .iter()
            .find(|class| class.class_name == "Counter")
            .expect("Counter descriptor");
        assert_eq!(counter.members.len(), 2);
        assert_eq!(counter.members[0].vtable_slot, Some(7));
        assert_eq!(counter.members[0].invoke_kind, ComInvokeKind::PropertyGet);
        assert_eq!(counter.members[1].vtable_slot, Some(8));
        assert_eq!(counter.members[1].invoke_kind, ComInvokeKind::PropertyPut);
        assert!(idl.contains("interface ICounter : IDispatch"));
        assert!(idl.contains("HRESULT value([out, retval] long* result);"));
        assert!(idl.contains("HRESULT value([in] long newValue);"));
        let returner = descriptor
            .classes
            .iter()
            .find(|class| class.class_name == "Returner")
            .expect("Returner descriptor");
        assert_eq!(returner.members.len(), 2);
        assert_eq!(returner.members[0].vtable_slot, Some(7));
        assert_eq!(returner.members[0].return_type, Some(ComParamType::Object));
        assert_eq!(returner.members[1].vtable_slot, Some(8));
        assert_eq!(returner.members[1].return_type, Some(ComParamType::Long));
        assert!(idl.contains("interface IReturner : IDispatch"));
        assert!(idl.contains("HRESULT ReturnSelf([out, retval] IDispatch** result);"));
        assert!(idl.contains("HRESULT Ping([out, retval] long* result);"));
        let object_relay = descriptor
            .classes
            .iter()
            .find(|class| class.class_name == "ObjectRelay")
            .expect("ObjectRelay descriptor");
        assert_eq!(object_relay.members.len(), 2);
        assert_eq!(object_relay.members[0].vtable_slot, Some(7));
        assert_eq!(
            object_relay.members[0].return_type,
            Some(ComParamType::Long)
        );
        assert_eq!(object_relay.members[1].vtable_slot, Some(8));
        assert_eq!(
            object_relay.members[1].return_type,
            Some(ComParamType::Long)
        );
        assert_eq!(
            object_relay.members[1].parameter_types.as_slice(),
            [ComParamType::Object]
        );
        assert!(idl.contains("interface IObjectRelay : IDispatch"));
        assert!(
            idl.contains("HRESULT EchoPing([in] IDispatch* other, [out, retval] long* result);")
        );
        #[cfg(windows)]
        if std::process::Command::new("reg")
            .args([
                "query",
                r"HKCR\TypeLib\{2DF8D04C-5BFA-101B-BDE5-00AA0044DE52}",
            ])
            .output()
            .is_ok_and(|said| said.status.success())
        {
            assert_office_profile_descriptor(&descriptor, &idl);
        } else {
            eprintln!("the add-ins' part did not run: Office is not installed here");
        }

        assert!(!output.dll_target_path.exists());
        assert!(!output.tlb_target_path.exists());
    }

    /// Native-only: Office interface metadata is resolved from registered Windows typelibs.
    #[cfg(windows)]
    fn assert_office_profile_descriptor(descriptor: &ComServerDescriptor, idl: &str) {
        let addin = descriptor
            .classes
            .iter()
            .find(|class| class.class_name == "OfficeAddin")
            .expect("OfficeAddin descriptor");
        assert_eq!(addin.implemented_interfaces.len(), 1);
        assert_eq!(addin.implemented_interfaces[0].name, "IDTExtensibility2");
        assert_eq!(addin.implemented_interfaces[0].methods.len(), 5);
        let on_connection = addin.implemented_interfaces[0]
            .methods
            .iter()
            .find(|method| method.name == "OnConnection")
            .expect("IDTExtensibility2.OnConnection metadata");
        assert_eq!(
            on_connection.parameter_wire_types[3],
            ComWireType::SafeArrayVariant
        );
        // ext_ConnectMode is a typelib enum (LONG), not an interface pointer.
        // Reading unused Win64 HREFTYPE upper bytes previously hid this scalar.
        assert_eq!(on_connection.parameter_types[1], ComParamType::Long);
        assert_eq!(
            on_connection.parameter_wire_types[1],
            ComWireType::Automation(ComParamType::Long)
        );
        assert_eq!(
            addin.implemented_interfaces[0].native_requirements(),
            vec![
                ComNativeInterfaceRequirement::AutomationValue,
                ComNativeInterfaceRequirement::TypedInterfacePointer,
                ComNativeInterfaceRequirement::SafeArrayVariant,
            ]
        );
        let ribbon = descriptor
            .classes
            .iter()
            .find(|class| class.class_name == "RibbonAddin")
            .expect("RibbonAddin descriptor");
        assert_eq!(ribbon.implemented_interfaces.len(), 1);
        assert_eq!(
            ribbon.implemented_interfaces[0].name,
            "IRibbonExtensibility"
        );
        assert_eq!(ribbon.implemented_interfaces[0].methods.len(), 1);
        let get_custom_ui = ribbon.implemented_interfaces[0]
            .methods
            .iter()
            .find(|method| method.name == "GetCustomUI")
            .expect("IRibbonExtensibility.GetCustomUI metadata");
        assert_eq!(get_custom_ui.vtable_slot, Some(7));
        assert_eq!(
            get_custom_ui.parameter_wire_types.as_slice(),
            [ComWireType::Automation(ComParamType::String)]
        );
        assert_eq!(
            get_custom_ui.return_wire_type,
            Some(ComWireType::Automation(ComParamType::String))
        );
        assert_eq!(
            ribbon.implemented_interfaces[0].native_requirements(),
            vec![ComNativeInterfaceRequirement::AutomationValue]
        );
        let rtd = descriptor
            .classes
            .iter()
            .find(|class| class.class_name == "RtdTicker")
            .expect("RtdTicker descriptor");
        assert_eq!(rtd.implemented_interfaces.len(), 1);
        assert_eq!(rtd.implemented_interfaces[0].name, "IRtdServer");
        assert_eq!(rtd.implemented_interfaces[0].methods.len(), 6);
        let server_start = rtd.implemented_interfaces[0]
            .methods
            .iter()
            .find(|method| method.name == "ServerStart")
            .expect("IRtdServer.ServerStart metadata");
        assert!(matches!(
            &server_start.parameter_wire_types[0],
            ComWireType::InterfacePointer { iid, .. } if !iid.trim().is_empty()
        ));
        let connect_data = rtd.implemented_interfaces[0]
            .methods
            .iter()
            .find(|method| method.name == "ConnectData")
            .expect("IRtdServer.ConnectData metadata");
        assert_eq!(
            connect_data.parameter_wire_types.as_slice(),
            [
                ComWireType::Automation(ComParamType::Long),
                ComWireType::SafeArrayVariant,
                ComWireType::Automation(ComParamType::ByRefBoolean),
            ]
        );
        let refresh_data = rtd.implemented_interfaces[0]
            .methods
            .iter()
            .find(|method| method.name == "RefreshData")
            .expect("IRtdServer.RefreshData metadata");
        assert_eq!(
            refresh_data.return_wire_type,
            Some(ComWireType::SafeArrayVariant)
        );
        assert_eq!(
            rtd.implemented_interfaces[0].native_requirements(),
            vec![
                ComNativeInterfaceRequirement::AutomationValue,
                ComNativeInterfaceRequirement::ScalarByRefWriteback,
                ComNativeInterfaceRequirement::TypedInterfacePointer,
                ComNativeInterfaceRequirement::SafeArrayVariant,
            ]
        );
        assert!(idl.contains("interface IDTExtensibility2 : IDispatch"));
        assert!(idl.contains("interface IRibbonExtensibility : IDispatch"));
        assert!(idl.contains("interface IRtdServer : IDispatch"));
        assert!(idl.contains("interface IDTExtensibility2;"));
        assert!(idl.contains("interface IRibbonExtensibility;"));
        assert!(idl.contains("interface IRtdServer;"));
    }

    /// Native-only: validation requires registered Windows Office interface metadata.
    #[cfg(windows)]
    #[test]
    fn wrapped_com_server_rejects_incomplete_office_profile_implementation() {
        let temp =
            TestDir::new("wrapped_com_server_rejects_incomplete_office_profile_implementation");
        let project_path = temp.path.join("Demo.basproj");
        let class_path = temp.path.join("OfficeAddin.cls");

        write(
            &class_path,
            r#"
Implements AddInDesignerObjects.IDTExtensibility2

Private Sub IDTExtensibility2_OnConnection(ByVal Application As Variant, ByVal ConnectMode As Long, ByVal AddInInst As Variant, ByVal custom As Variant)
End Sub
"#,
        );
        write(
            &project_path,
            r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
  <PropertyGroup>
    <OutputType>ComServer</OutputType>
    <BuildTarget>WrappedComServer</BuildTarget>
    <ProjectName>DemoServer</ProjectName>
  </PropertyGroup>
  <ItemGroup>
    <COMReference Include="AddInDesignerObjects">
      <Guid>{AC0714F2-3D04-11D1-AE7D-00A0C90F26F4}</Guid>
      <VersionMajor>1</VersionMajor>
      <VersionMinor>0</VersionMinor>
      <Lcid>0</Lcid>
    </COMReference>
    <ClassModule Include="OfficeAddin.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.OfficeAddin</ProgId>
    </ClassModule>
  </ItemGroup>
</Project>
"#,
        );

        let err = build_wrapped_com_server(&WrappedComServerBuildOptions {
            project_path,
            out_dir: temp.path.join("out"),
            compile_dll: false,
            comhost_dll_path: None,
        })
        .expect_err("incomplete IDTExtensibility2 implementation should be rejected");
        match err {
            BuildError::MissingImplementedInterfaceMember {
                class_name,
                interface,
                method_name,
            } => {
                assert_eq!(class_name, "OfficeAddin");
                assert_eq!(interface, "IDTExtensibility2");
                assert_eq!(method_name, "IDTExtensibility2_OnDisconnection");
            }
            other => panic!("expected missing implemented-interface member, got {other:?}"),
        }
    }

    /// Native-only: validation requires registered Windows Office interface metadata.
    #[cfg(windows)]
    #[test]
    fn wrapped_com_server_rejects_wrong_office_profile_method_arity() {
        let temp = TestDir::new("wrapped_com_server_rejects_wrong_office_profile_method_arity");
        let project_path = temp.path.join("Demo.basproj");
        let class_path = temp.path.join("OfficeAddin.cls");

        write(
            &class_path,
            r#"
Implements AddInDesignerObjects.IDTExtensibility2

Private Sub IDTExtensibility2_OnConnection(ByVal Application As Variant, ByVal ConnectMode As Long, ByVal AddInInst As Variant, ByVal custom As Variant)
End Sub

Private Sub IDTExtensibility2_OnDisconnection(ByVal RemoveMode As Long, ByVal custom As Variant)
End Sub

Private Sub IDTExtensibility2_OnAddInsUpdate()
End Sub

Private Sub IDTExtensibility2_OnStartupComplete(ByVal custom As Variant)
End Sub

Private Sub IDTExtensibility2_OnBeginShutdown(ByVal custom As Variant)
End Sub
"#,
        );
        write(
            &project_path,
            r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
  <PropertyGroup>
    <OutputType>ComServer</OutputType>
    <BuildTarget>WrappedComServer</BuildTarget>
    <ProjectName>DemoServer</ProjectName>
  </PropertyGroup>
  <ItemGroup>
    <COMReference Include="AddInDesignerObjects">
      <Guid>{AC0714F2-3D04-11D1-AE7D-00A0C90F26F4}</Guid>
      <VersionMajor>1</VersionMajor>
      <VersionMinor>0</VersionMinor>
      <Lcid>0</Lcid>
    </COMReference>
    <ClassModule Include="OfficeAddin.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.OfficeAddin</ProgId>
    </ClassModule>
  </ItemGroup>
</Project>
"#,
        );

        let err = build_wrapped_com_server(&WrappedComServerBuildOptions {
            project_path,
            out_dir: temp.path.join("out"),
            compile_dll: false,
            comhost_dll_path: None,
        })
        .expect_err("wrong IDTExtensibility2 method arity should be rejected");
        match err {
            BuildError::InvalidImplementedInterfaceMemberArity {
                class_name,
                interface,
                method_name,
                expected_params,
                found_params,
            } => {
                assert_eq!(class_name, "OfficeAddin");
                assert_eq!(interface, "IDTExtensibility2");
                assert_eq!(method_name, "IDTExtensibility2_OnAddInsUpdate");
                assert_eq!(expected_params, 1);
                assert_eq!(found_params, 0);
            }
            other => panic!("expected invalid implemented-interface arity, got {other:?}"),
        }
    }

    #[test]
    #[ignore = "requires the registered Excel type library"]
    fn wrapped_com_server_resolves_imported_com_interface_from_typelib() {
        let temp = TestDir::new("wrapped_com_server_resolves_imported_com_interface_from_typelib");
        let project_path = temp.path.join("Demo.basproj");
        let class_path = temp.path.join("UpdateEventSink.cls");

        write(
            &class_path,
            r#"
Implements IRTDUpdateEvent

Private Sub IRTDUpdateEvent_UpdateNotify()
End Sub

Private Property Get IRTDUpdateEvent_HeartbeatInterval() As Long
    IRTDUpdateEvent_HeartbeatInterval = 1000
End Property

Private Property Let IRTDUpdateEvent_HeartbeatInterval(ByVal value As Long)
End Property

Private Sub IRTDUpdateEvent_Disconnect()
End Sub
"#,
        );
        write(
            &project_path,
            r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
  <PropertyGroup>
    <OutputType>ComServer</OutputType>
    <BuildTarget>WrappedComServer</BuildTarget>
    <ProjectName>DemoServer</ProjectName>
  </PropertyGroup>
  <ItemGroup>
    <COMReference Include="Excel">
      <Guid>{00020813-0000-0000-C000-000000000046}</Guid>
      <VersionMajor>1</VersionMajor>
      <VersionMinor>9</VersionMinor>
      <Lcid>0</Lcid>
    </COMReference>
    <ClassModule Include="UpdateEventSink.cls">
      <Instancing>MultiUse</Instancing>
      <ProgId>DemoServer.UpdateEventSink</ProgId>
    </ClassModule>
  </ItemGroup>
</Project>
"#,
        );

        let output = build_wrapped_com_server(&WrappedComServerBuildOptions {
            project_path,
            out_dir: temp.path.join("out"),
            compile_dll: false,
            comhost_dll_path: None,
        })
        .expect("WrappedComServer build should resolve imported COM interface");
        let descriptor_text =
            std::fs::read_to_string(&output.descriptor_path).expect("descriptor should exist");
        let descriptor: ComServerDescriptor =
            serde_json::from_str(&descriptor_text).expect("descriptor should parse");
        let sink = descriptor
            .classes
            .iter()
            .find(|class| class.class_name == "UpdateEventSink")
            .expect("UpdateEventSink descriptor");
        assert_eq!(sink.implemented_interfaces.len(), 1);
        let interface = &sink.implemented_interfaces[0];
        assert_eq!(interface.name, "IRTDUpdateEvent");
        assert_eq!(interface.iid, "A43788C1-D91B-11D3-8F39-00C04F3651B8");
        assert!(interface.methods.iter().any(|method| {
            method.name == "HeartbeatInterval"
                && method.invoke_kind == ComInvokeKind::PropertyGet
                && method.vba_name == "IRTDUpdateEvent_HeartbeatInterval"
        }));
        assert!(interface.methods.iter().any(|method| {
            method.name == "HeartbeatInterval"
                && method.invoke_kind == ComInvokeKind::PropertyPut
                && method.vba_name == "IRTDUpdateEvent_HeartbeatInterval"
        }));
        assert_eq!(
            interface
                .methods
                .iter()
                .filter(|method| method.vtable_slot.is_some())
                .count(),
            3
        );
    }

    #[test]
    fn wrapped_com_server_rejects_non_comserver_output_type() {
        let temp = TestDir::new("wrapped_com_server_rejects_non_comserver_output_type");
        let project_path = temp.path.join("Demo.basproj");
        let class_path = temp.path.join("Calculator.cls");

        write(&class_path, "Public Sub Ping()\nEnd Sub\n");
        write(
            &project_path,
            r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
  <PropertyGroup>
    <OutputType>Library</OutputType>
    <BuildTarget>WrappedComServer</BuildTarget>
    <ProjectName>DemoServer</ProjectName>
  </PropertyGroup>
  <ItemGroup>
    <ClassModule Include="Calculator.cls">
    </ClassModule>
  </ItemGroup>
</Project>
"#,
        );

        let err = build_wrapped_com_server(&WrappedComServerBuildOptions {
            project_path,
            out_dir: temp.path.join("out"),
            compile_dll: false,
            comhost_dll_path: None,
        })
        .expect_err("invalid OutputType should be rejected");
        assert!(matches!(err, BuildError::InvalidOutputType { .. }));
    }

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(name: &str) -> Self {
            let unique = format!(
                "calcvba_build_{name}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("system time should be after unix epoch")
                    .as_nanos()
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&path).expect("create test dir");
            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write(path: &Path, text: &str) {
        // VBE exports carry class attributes in source, not in .basproj XML.
        let text = if path.extension().is_some_and(|ext| ext == "cls")
            && !text.contains("Attribute VB_Name")
            && path
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    matches!(
                        name,
                        "Calculator"
                            | "Counter"
                            | "ObjectRelay"
                            | "OfficeAddin"
                            | "Pinger"
                            | "Returner"
                            | "RibbonAddin"
                            | "RtdTicker"
                            | "UpdateEventSink"
                    )
                }) {
            {
                let description: Option<&str> = match path.file_stem().unwrap().to_str().unwrap() {
                    "Calculator" => Some("Calculator class"),
                    "Counter" => Some("Counter class"),
                    "ObjectRelay" => Some("ObjectRelay class"),
                    "OfficeAddin" => Some("Office add-in class"),
                    "Pinger" => Some("Pinger class"),
                    "Returner" => Some("Returner class"),
                    "RibbonAddin" => Some("Ribbon add-in class"),
                    "RtdTicker" => Some("RTD ticker class"),
                    _ => None,
                };
                let header = description
                    .map(|d| format!("Attribute VB_Description = \"{d}\"\n"))
                    .unwrap_or_default();
                format!(
                    "Attribute VB_Name = \"{}\"\nAttribute VB_Exposed = True\nAttribute VB_Creatable = True\n{header}{}",
                    path.file_stem().unwrap().to_string_lossy(),
                    text
                )
            }
        } else {
            text.to_owned()
        };

        std::fs::write(path, text).expect("write test fixture");
    }
}
