//! Host-neutral early binding over service-backed portable host objects and
//! cross-library type-library references (both VM3 and JIT).
use calcvba_com::{
    ComInterfaceIid, OptionalParamDefault as D, SourceTypeKind, TypeLibAppObject,
    TypeLibEventDispatchPath, TypeLibEventMetadata, TypeLibMemberInvokeKind as K,
    TypeLibMemberMetadata, TypeLibMetadataBlob, TypeLibParamType as P, TypeLibResolveRequest,
    TypeLibResolvedIdentity, TypeLibWireType as W,
};
use calcvba_hal::{
    HostServices,
    adapters::builder::HostBuilder,
    error::HalResult,
    model::{CapabilityId, HalDescriptor, HalProfileId, HostPolicy},
    traits::*,
};
use calcvba_host::{Backend, ProcedureKind, provider::Provider};
use calcvba_host_api::{
    self as api,
    object::{
        DynamicMemberKind, EarlyMemberCall, EventCallback, EventDescriptor, EventSubscription,
        HostEnumerator, HostObject, HostObjectServices, InterfaceId,
    },
};
use calcvba_runtime::{ObjectRef, Variant};
use calcvba_symbol::TypeLibResolver;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
};

const IID_ROOT: InterfaceId = [0x10; 16];
const IID_SHEET: InterfaceId = [0x11; 16];
pub(crate) const IID_SHEET_EVENTS: InterfaceId = [0x12; 16];
const IID_ITEM: InterfaceId = [0x13; 16];
const IID_PANEL: InterfaceId = [0x21; 16];
const IID_CONTENT: InterfaceId = [0x22; 16];

const ROOT_CLSID: &str = "{10101010-1010-1010-1010-101010101010}";
const SHEET_EVENTS_TEXT: &str = "{12121212-1212-1212-1212-121212121212}";

fn com_iid(bytes: InterfaceId) -> ComInterfaceIid {
    ComInterfaceIid {
        data1: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
        data2: u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
        data3: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
        data4: bytes[8..].try_into().unwrap(),
    }
}

fn disp_member(
    iid: InterfaceId,
    name: &str,
    token: i32,
    kind: K,
    params: &[(&str, P, bool, D)],
    ret: Option<(P, W)>,
    is_default: bool,
) -> TypeLibMemberMetadata {
    TypeLibMemberMetadata {
        name: name.into(),
        token,
        vtable_slot: None,
        requires_argument: params.iter().any(|(_, _, opt, _)| !opt),
        invoke_kind: kind,
        parameter_names: params.iter().map(|(n, _, _, _)| (*n).into()).collect(),
        parameter_optional: params.iter().map(|(_, _, opt, _)| *opt).collect(),
        parameter_optional_defaults: params.iter().map(|(_, _, _, d)| d.clone()).collect(),
        is_default_member: is_default,
        parameter_wire_types: params
            .iter()
            .map(|(_, t, _, _)| W::Automation(*t))
            .collect(),
        parameter_iids: vec![None; params.len()],
        parameter_types: params.iter().map(|(_, t, _, _)| *t).collect(),
        return_type: ret.as_ref().map(|(t, _)| *t),
        return_wire_type: ret.map(|(_, w)| w),
        callconv_is_stdcall: true,
        is_dual: false,
        interface_iid: Some(com_iid(iid)),
        source_typekind: Some(SourceTypeKind::Dispatch),
        vtable_slot_bound: Some(7),
    }
}

#[allow(clippy::too_many_arguments)]
fn dual_member(
    iid: InterfaceId,
    slot: u16,
    bound: u16,
    name: &str,
    token: i32,
    kind: K,
    params: &[(&str, P, bool, D)],
    ret: Option<(P, W)>,
) -> TypeLibMemberMetadata {
    let mut m = disp_member(iid, name, token, kind, params, ret, false);
    m.vtable_slot = Some(slot);
    m.is_dual = true;
    m.source_typekind = Some(SourceTypeKind::Interface);
    m.vtable_slot_bound = Some(bound);
    m
}

/// The stand-in libraries `AlphaLib` (with the document type `SheetDoc` and its `Changed` event)
/// and `BetaLib`; debugging.rs uses them too.
pub(crate) struct TwoLibResolver;
impl TypeLibResolver for TwoLibResolver {
    fn interface_iid(
        &self,
        request: &TypeLibResolveRequest,
        _: &TypeLibMetadataBlob,
    ) -> Option<ComInterfaceIid> {
        let name = request.requested_coclass.as_deref()?;
        if request.reference_name.eq_ignore_ascii_case("AlphaLib") {
            match name.to_ascii_lowercase().as_str() {
                "root" => Some(com_iid(IID_ROOT)),
                "sheetdoc" => Some(com_iid(IID_SHEET)),
                "item" => Some(com_iid(IID_ITEM)),
                _ => None,
            }
        } else if request.reference_name.eq_ignore_ascii_case("BetaLib") {
            match name.to_ascii_lowercase().as_str() {
                "panel" => Some(com_iid(IID_PANEL)),
                "content" => Some(com_iid(IID_CONTENT)),
                _ => None,
            }
        } else {
            None
        }
    }

    fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
        let id = |lib: &str, coclass: Option<&str>| TypeLibResolvedIdentity {
            reference_name: lib.into(),
            requested_coclass: coclass.map(str::to_owned),
            importlib: format!("test:{lib}"),
            libid: None,
            major_version: 1,
            minor_version: 0,
            lcid: Some(0),
            cache_key: format!("test:{lib}:{}", coclass.unwrap_or("*")),
        };
        if request.reference_name.eq_ignore_ascii_case("AlphaLib") {
            let app_objects = vec![TypeLibAppObject {
                coclass: "Root".into(),
                clsid: ROOT_CLSID.into(),
                creatable: false,
            }];
            let coclasses = vec!["Root".into(), "SheetDoc".into(), "Item".into()];
            let Some(coclass) = request.requested_coclass.as_deref() else {
                return Some(TypeLibMetadataBlob {
                    constants: Default::default(),
                    identity: id("AlphaLib", None),
                    activation_prog_id: None,
                    member_name_to_token: vec![],
                    members: vec![],
                    events: vec![],
                    coclass_names: coclasses,
                    enum_type_names: Vec::new(),
                    coclass_prog_ids: vec![],
                    app_objects,
                    extensible: false,
                });
            };
            let (members, events) = match coclass.to_ascii_lowercase().as_str() {
                "root" => (
                    vec![
                        disp_member(
                            IID_ROOT,
                            "Lookup",
                            10,
                            K::PropertyGet,
                            &[("Key", P::String, false, D::Required)],
                            Some((
                                P::Object,
                                W::InterfacePointer {
                                    name: "AlphaLib.Item".into(),
                                },
                            )),
                            false,
                        ),
                        disp_member(
                            IID_ROOT,
                            "Run",
                            11,
                            K::Method,
                            &[("Macro", P::String, false, D::Required)],
                            Some((P::Variant, W::Automation(P::Variant))),
                            false,
                        ),
                    ],
                    vec![],
                ),
                "sheetdoc" => (
                    vec![
                        dual_member(
                            IID_SHEET,
                            197,
                            300,
                            "Name",
                            110,
                            K::PropertyGet,
                            &[],
                            Some((P::String, W::Automation(P::String))),
                        ),
                        dual_member(
                            IID_SHEET,
                            210,
                            300,
                            "Lookup",
                            197,
                            K::PropertyGet,
                            &[("Key", P::String, false, D::Required)],
                            Some((
                                P::Object,
                                W::InterfacePointer {
                                    name: "AlphaLib.Item".into(),
                                },
                            )),
                        ),
                    ],
                    vec![TypeLibEventMetadata {
                        name: "Changed".into(),
                        token: 1545,
                        callback_arity: 1,
                        parameter_types: vec![P::Object],
                        parameter_iids: vec![Some(com_iid(IID_ITEM))],
                        dispatch_path: TypeLibEventDispatchPath::Dispatch,
                        connection_point_iid: Some(SHEET_EVENTS_TEXT.into()),
                        dispatch_member_id: Some(1545),
                        coclass: Some("SheetDoc".into()),
                    }],
                ),
                "item" => (
                    vec![
                        disp_member(
                            IID_ITEM,
                            "Value",
                            0,
                            K::PropertyGet,
                            &[],
                            Some((P::Variant, W::Automation(P::Variant))),
                            true,
                        ),
                        disp_member(
                            IID_ITEM,
                            "Value",
                            0,
                            K::PropertyPut,
                            &[
                                ("Mode", P::Variant, true, D::OptionalVariant),
                                ("RHS", P::Variant, false, D::Required),
                            ],
                            None,
                            true,
                        ),
                        disp_member(
                            IID_ITEM,
                            "Panel",
                            50,
                            K::PropertyGet,
                            &[],
                            Some((
                                P::Object,
                                W::InterfacePointer {
                                    name: "BetaLib.Panel".into(),
                                },
                            )),
                            false,
                        ),
                        disp_member(
                            IID_ITEM,
                            "Combine5",
                            51,
                            K::Method,
                            &[
                                ("A", P::Long, false, D::Required),
                                ("B", P::Long, false, D::Required),
                                ("C", P::Long, false, D::Required),
                                ("D", P::Long, false, D::Required),
                                ("E", P::Long, false, D::Required),
                            ],
                            Some((P::Long, W::Automation(P::Long))),
                            false,
                        ),
                        disp_member(
                            IID_ITEM,
                            "Format",
                            52,
                            K::PropertyGet,
                            &[
                                ("First", P::Variant, true, D::OptionalVariant),
                                ("Second", P::Variant, true, D::OptionalVariant),
                                ("Third", P::Variant, true, D::OptionalVariant),
                                ("Fourth", P::Variant, true, D::OptionalVariant),
                                ("Fifth", P::Variant, true, D::OptionalVariant),
                            ],
                            Some((P::String, W::Automation(P::String))),
                            false,
                        ),
                        disp_member(
                            IID_ITEM,
                            "Bump",
                            53,
                            K::Method,
                            &[("N", P::ByRefLong, false, D::Required)],
                            Some((P::Long, W::Automation(P::Long))),
                            false,
                        ),
                        disp_member(
                            IID_ITEM,
                            "NamedMix",
                            54,
                            K::Method,
                            &[
                                ("Id", P::Long, false, D::Required),
                                ("Label", P::String, true, D::OptionalVariant),
                                ("Flag", P::Boolean, true, D::OptionalVariant),
                                ("OutN", P::ByRefLong, true, D::OptionalVariant),
                            ],
                            Some((P::String, W::Automation(P::String))),
                            false,
                        ),
                        disp_member(
                            IID_ITEM,
                            "DynamicView",
                            55,
                            K::PropertyGet,
                            &[],
                            Some((P::Object, W::Automation(P::Object))),
                            false,
                        ),
                        disp_member(
                            IID_ITEM,
                            "Place",
                            56,
                            K::Method,
                            &[
                                ("Left", P::Single, false, D::Required),
                                ("Top", P::Single, false, D::Required),
                            ],
                            Some((P::Single, W::Automation(P::Single))),
                            false,
                        ),
                    ],
                    vec![],
                ),
                _ => return None,
            };
            return Some(TypeLibMetadataBlob {
                constants: Default::default(),
                identity: id("AlphaLib", Some(coclass)),
                activation_prog_id: None,
                member_name_to_token: members.iter().map(|m| (m.name.clone(), m.token)).collect(),
                members,
                events,
                coclass_names: coclasses,
                enum_type_names: Vec::new(),
                coclass_prog_ids: vec![],
                app_objects,
                extensible: false,
            });
        }
        if request.reference_name.eq_ignore_ascii_case("BetaLib") {
            let coclasses = vec!["Panel".into(), "Content".into()];
            let Some(coclass) = request.requested_coclass.as_deref() else {
                return Some(TypeLibMetadataBlob {
                    constants: Default::default(),
                    identity: id("BetaLib", None),
                    activation_prog_id: None,
                    member_name_to_token: vec![],
                    members: vec![],
                    events: vec![],
                    coclass_names: coclasses,
                    enum_type_names: Vec::new(),
                    coclass_prog_ids: vec![],
                    app_objects: vec![],
                    extensible: false,
                });
            };
            let members = match coclass.to_ascii_lowercase().as_str() {
                "panel" => vec![dual_member(
                    IID_PANEL,
                    36,
                    42,
                    "Content",
                    114,
                    K::PropertyGet,
                    &[],
                    Some((
                        P::Object,
                        W::InterfacePointer {
                            name: "BetaLib.Content".into(),
                        },
                    )),
                )],
                "content" => vec![
                    dual_member(
                        IID_CONTENT,
                        18,
                        51,
                        "Text",
                        0,
                        K::PropertyGet,
                        &[],
                        Some((P::String, W::Automation(P::String))),
                    ),
                    dual_member(
                        IID_CONTENT,
                        19,
                        51,
                        "Text",
                        0,
                        K::PropertyPut,
                        &[("RHS", P::String, false, D::Required)],
                        None,
                    ),
                ],
                _ => return None,
            };
            return Some(TypeLibMetadataBlob {
                constants: Default::default(),
                identity: id("BetaLib", Some(coclass)),
                activation_prog_id: None,
                member_name_to_token: members.iter().map(|m| (m.name.clone(), m.token)).collect(),
                members,
                events: vec![],
                coclass_names: coclasses,
                enum_type_names: Vec::new(),
                coclass_prog_ids: vec![],
                app_objects: vec![],
                extensible: false,
            });
        }
        None
    }
}

#[derive(Default)]
pub(crate) struct World {
    pub(crate) cells: RefCell<BTreeMap<String, Variant>>,
    panel_text: RefCell<String>,
    pub(crate) callbacks: RefCell<Vec<EventCallback>>,
    /// What `Lookup` was asked for, and of which object.
    looked_up: std::cell::RefCell<Vec<String>>,
    early_calls: Cell<usize>,
    /// The objects are another program's: the host is asked for their members.
    outside: Cell<bool>,
    /// A write of an item's value raises the sheet's `Changed` for that item (hosting.rs).
    pub(crate) raise_on_write: Cell<bool>,
}

struct Node {
    world: Rc<World>,
    kind: NodeKind,
}
#[derive(Clone)]
pub(crate) enum NodeKind {
    Root,
    Sheet(String),
    Item(String),
    Panel,
    Content,
}

pub(crate) fn make_object(world: Rc<World>, kind: NodeKind) -> HostObject {
    let iid = match &kind {
        NodeKind::Root => IID_ROOT,
        NodeKind::Sheet(_) => IID_SHEET,
        NodeKind::Item(_) => IID_ITEM,
        NodeKind::Panel => IID_PANEL,
        NodeKind::Content => IID_CONTENT,
    };
    let node = Rc::new(Node { world, kind });
    let identity = Rc::as_ptr(&node).cast();
    // SAFETY: `node` is retained by both payload and services for the object's lifetime.
    unsafe { HostObject::new_with_services(iid, vec![], node.clone(), identity, node) }
}

impl HostObjectServices for Node {
    fn type_name(&self) -> Option<String> {
        let name = match self.kind {
            NodeKind::Root => "Root",
            NodeKind::Sheet(_) => "SheetDoc",
            NodeKind::Item(_) => "Item",
            NodeKind::Panel => "Panel",
            NodeKind::Content => "Content",
        };
        Some(name.into())
    }

    fn answers_members(&self) -> bool {
        !self.world.outside.get()
    }

    /// A sheet is one object however often it is handed out; an item is made anew each time.
    fn is_same_object(&self, other: &HostObject) -> bool {
        let other = other
            .payload()
            .and_then(|payload| payload.downcast_ref::<Node>());
        matches!((&self.kind, other.map(|other| &other.kind)),
            (NodeKind::Sheet(mine), Some(NodeKind::Sheet(its))) if mine == its)
    }

    fn default_value(&self, _: &mut api::TypedContext) -> Option<Result<Variant, api::TypedFault>> {
        let NodeKind::Item(key) = &self.kind else {
            return None;
        };
        let value = self.world.cells.borrow().get(key).cloned();
        Some(Ok(value.unwrap_or_else(Variant::empty)))
    }

    fn subscribe_event(
        &self,
        descriptor: &EventDescriptor,
        callback: EventCallback,
    ) -> Result<EventSubscription, i32> {
        if descriptor.interface == IID_SHEET_EVENTS && descriptor.dispatch_id == 1545 {
            self.world.callbacks.borrow_mut().push(callback);
            return Ok(EventSubscription::new(()));
        }
        Err(438)
    }

    fn enumerator(&self, _: &mut api::TypedContext) -> Result<HostEnumerator, i32> {
        let mut items = vec![
            api::Value::Long(10),
            api::Value::Long(20),
            api::Value::Long(30),
        ]
        .into_iter();
        Ok(HostEnumerator::new(move |_| Ok(items.next())))
    }

    fn invoke_dynamic(
        &self,
        call: &api::object::DynamicMemberCall,
        args: &mut [Variant],
        _: &mut api::TypedContext,
    ) -> Result<Variant, api::TypedFault> {
        match (&self.kind, call.name.as_deref()) {
            (NodeKind::Item(_), Some("Bump")) => {
                assert!(call.arguments[0].by_ref);
                let n = args[0].as_i32().unwrap();
                args[0] = Variant::from_i32(n + 5);
                return Ok(Variant::from_i32(n * 2));
            }
            (NodeKind::Item(_), Some("Rename")) => {
                // The old text goes first: the new one may take its place in memory.
                args[0] = Variant::empty();
                args[0] = Variant::from_string("new");
                return Ok(Variant::empty());
            }
            (NodeKind::Item(_), Some("Refuse")) => {
                return Err(api::TypedFault {
                    number: 1004,
                    description: "The item refuses.".into(),
                    source: Some("AlphaLib".into()),
                    help_file: None,
                    help_context: None,
                });
            }
            (NodeKind::Sheet(name), Some("Name"))
                if matches!(call.kind, DynamicMemberKind::Get) =>
            {
                return Ok(Variant::from_string(name.clone()));
            }
            (NodeKind::Sheet(_), Some("Title")) => {
                let mut cells = self.world.cells.borrow_mut();
                if matches!(call.kind, DynamicMemberKind::Let) {
                    cells.insert("title".into(), args[0].clone());
                    return Ok(Variant::empty());
                }
                return Ok(cells.get("title").cloned().unwrap_or_else(Variant::empty));
            }
            _ => {}
        }
        // A form the host shows loads and unloads itself (frm1); the test records it.
        if let NodeKind::Sheet(name) = &self.kind
            && let Some(member @ ("Load" | "Unload")) = call.name.as_deref()
            && matches!(call.kind, DynamicMemberKind::Method)
        {
            let mut cells = self.world.cells.borrow_mut();
            let trace = cells
                .get("lifecycle")
                .and_then(|value| value.as_bstr().map(|text| text.to_string()))
                .unwrap_or_default();
            cells.insert(
                "lifecycle".into(),
                Variant::from_string(format!("{trace}{member} {name};").as_str()),
            );
            return Ok(Variant::empty());
        }
        if let NodeKind::Item(key) = &self.kind
            && call.name.is_none()
            && matches!(call.kind, DynamicMemberKind::Get)
        {
            return Ok(self
                .world
                .cells
                .borrow()
                .get(key)
                .cloned()
                .unwrap_or_else(Variant::empty));
        }
        Err(api::TypedFault {
            number: 438,
            description: format!("unexpected dynamic {:?}", call.name),
            source: None,
            help_file: None,
            help_context: None,
        })
    }

    fn invoke_early(
        &self,
        call: &EarlyMemberCall<'_>,
        args: &mut [Variant],
        context: &mut api::TypedContext,
    ) -> Result<Variant, api::TypedFault> {
        self.world.early_calls.set(self.world.early_calls.get() + 1);
        match (&self.kind, call.member_id, call.kind) {
            (NodeKind::Root, 10, DynamicMemberKind::Get)
            | (NodeKind::Sheet(_), 197, DynamicMemberKind::Get) => {
                let key = args[0].as_bstr().unwrap().as_str().to_owned();
                let on = if matches!(self.kind, NodeKind::Root) {
                    "application"
                } else {
                    "sheet"
                };
                self.world
                    .looked_up
                    .borrow_mut()
                    .push(format!("{key} {on}"));
                let item = make_object(self.world.clone(), NodeKind::Item(key));
                Ok(Variant::from_object_ref(item.object_ref()))
            }
            (NodeKind::Sheet(name), 110, DynamicMemberKind::Get) => {
                assert_eq!(call.vtable_slot, Some(197));
                Ok(Variant::from_string(name.clone()))
            }
            (NodeKind::Item(key), 0, DynamicMemberKind::Get) => Ok(self
                .world
                .cells
                .borrow()
                .get(key)
                .cloned()
                .unwrap_or_else(Variant::empty)),
            (NodeKind::Item(key), 0, DynamicMemberKind::Let) => {
                self.world
                    .cells
                    .borrow_mut()
                    .insert(key.clone(), args.last().unwrap().clone());
                let callback = self.world.callbacks.borrow().last().cloned();
                if let Some(callback) = callback.filter(|_| self.world.raise_on_write.get()) {
                    let item = make_object(self.world.clone(), NodeKind::Item(key.clone()));
                    // As a document's source, the writer does not see the handler's outcome.
                    let _ = api::with_native_call(context, || {
                        callback(&mut [api::Value::Object(Some(item))])
                    });
                }
                Ok(Variant::empty())
            }
            (NodeKind::Item(_), 50, DynamicMemberKind::Get) => {
                let panel = make_object(self.world.clone(), NodeKind::Panel);
                Ok(Variant::from_object_ref(panel.object_ref()))
            }
            (NodeKind::Item(_), 51, DynamicMemberKind::Method) => {
                let sum: i32 = args.iter().map(|v| v.as_i32().unwrap()).sum();
                Ok(Variant::from_i32(sum))
            }
            (NodeKind::Item(key), 52, DynamicMemberKind::Get) => {
                let fourth = args.get(3).and_then(Variant::as_bool).unwrap_or(false);
                Ok(Variant::from_string(if fourth {
                    format!("[EXT]{key}")
                } else {
                    key.clone()
                }))
            }
            (NodeKind::Item(_), 53, DynamicMemberKind::Method) => {
                let n = args[0].as_i32().unwrap();
                args[0] = Variant::from_i32(n + 5);
                Ok(Variant::from_i32(n * 2))
            }
            (NodeKind::Item(_), 54, DynamicMemberKind::Method) => {
                // Early-bound named arguments are lowered into declared positional slots.
                let id = args[0].as_i32().unwrap();
                let flag = args[2].as_bool().unwrap();
                let cur = args[3].as_i32().unwrap();
                args[3] = Variant::from_i32(cur + 10);
                Ok(Variant::from_string(format!("{id}:{flag}")))
            }
            (NodeKind::Item(key), 55, DynamicMemberKind::Get) => {
                let clone = make_object(self.world.clone(), NodeKind::Item(key.clone()));
                Ok(Variant::from_object_ref(clone.object_ref()))
            }
            (NodeKind::Item(_), 56, DynamicMemberKind::Method) => {
                let left = args[0].as_f32().expect("Single Left param");
                let top = args[1].as_f32().expect("Single Top param");
                Ok(Variant::from_f32(left + top))
            }
            (NodeKind::Panel, 114, DynamicMemberKind::Get) => {
                assert_eq!(call.vtable_slot, Some(36));
                let content = make_object(self.world.clone(), NodeKind::Content);
                Ok(Variant::from_object_ref(content.object_ref()))
            }
            (NodeKind::Content, 0, DynamicMemberKind::Get) => {
                assert_eq!(call.vtable_slot, Some(18));
                Ok(Variant::from_string(self.world.panel_text.borrow().clone()))
            }
            (NodeKind::Content, 0, DynamicMemberKind::Let) => {
                assert_eq!(call.vtable_slot, Some(19));
                *self.world.panel_text.borrow_mut() =
                    args[0].as_bstr().unwrap().as_str().to_owned();
                Ok(Variant::empty())
            }
            _ => Err(api::TypedFault {
                number: 438,
                description: format!("unexpected member {} ({:?})", call.member_id, call.kind),
                source: None,
                help_file: None,
                help_context: None,
            }),
        }
    }
}

pub(crate) struct TestHost {
    pub(crate) base: Arc<dyn HostServices>,
    pub(crate) root: std::sync::Mutex<Option<Variant>>,
}
// SAFETY: test runs strictly on one thread.
unsafe impl Send for TestHost {}
// SAFETY: test runs strictly on one thread.
unsafe impl Sync for TestHost {}

impl HostServices for TestHost {
    fn profile(&self) -> HalProfileId {
        self.base.profile()
    }
    fn descriptor(&self) -> HalDescriptor {
        self.base.descriptor()
    }
    fn policy(&self) -> &HostPolicy {
        self.base.policy()
    }
    fn console(&self) -> &dyn ConsoleHal {
        self.base.console()
    }
    fn ui(&self) -> &dyn UiInteractionHal {
        self.base.ui()
    }
    fn events(&self) -> &dyn EventPumpHal {
        self
    }
    fn fs(&self) -> &dyn FileSystemHal {
        self.base.fs()
    }
    fn process(&self) -> &dyn ProcessEnvHal {
        self.base.process()
    }
    fn com(&self) -> &dyn ComHal {
        self
    }
    fn time_locale(&self) -> &dyn TimeLocaleHal {
        self.base.time_locale()
    }
    fn dynlink(&self) -> &dyn DynamicLinkHal {
        self.base.dynlink()
    }
    fn diag(&self) -> &dyn DiagnosticsHal {
        self.base.diag()
    }
    fn project_catalog(&self) -> Option<&dyn ProjectCatalogHal> {
        self.base.project_catalog()
    }
    fn project_references(&self) -> Option<&dyn ProjectReferenceHal> {
        self.base.project_references()
    }
    fn project_mutation(&self) -> Option<&dyn ProjectMutationHal> {
        self.base.project_mutation()
    }
}

impl EventPumpHal for TestHost {
    fn do_events_variant(&self) -> HalResult<Variant> {
        let root = self.root.lock().unwrap().clone();
        if let Some(object) = root
            .and_then(|v| v.as_object_ref())
            .and_then(|o| HostObject::from_object_ref(&o))
            && let Some(form) = object
                .payload()
                .and_then(|p| p.downcast_ref::<FormWindow>())
        {
            let copies = form.copies.borrow().clone();
            for copy in copies {
                if copy.pending.replace(false) {
                    copy.fire("Activate", &mut []);
                }
            }
            if form.pending.replace(false) {
                form.fire("Activate", &mut []);
            }
            return Ok(Variant::from_i16(0));
        }
        self.base.events().do_events_variant()
    }
}

impl ComHal for TestHost {
    fn describe_object(&self, _: ObjectRef) -> HalResult<Option<calcvba_com::ComObjectDescriptor>> {
        Ok(None)
    }
    fn app_object_variant(&self, class: Variant) -> HalResult<Variant> {
        if class
            .as_bstr()
            .is_some_and(|s| s.as_str().eq_ignore_ascii_case(ROOT_CLSID))
            && let Some(root) = self.root.lock().unwrap().clone()
        {
            return Ok(root);
        }
        Err(calcvba_hal::error::HalError::adapter_fault(
            HalProfileId::Null,
            CapabilityId::ComActivationDispatch,
            "app_object_variant",
            "unknown app object",
        )
        .with_host_error_code(429))
    }
    fn subscribe_event(
        &self,
        _: ObjectRef,
        _: calcvba_com::ComMemberToken,
    ) -> HalResult<calcvba_com::ComSubscriptionToken> {
        unreachable!()
    }
    fn poll_event_callback(&self) -> HalResult<Option<calcvba_com::ComCallbackPayload>> {
        Ok(None)
    }
    fn event_callback_subscription(
        &self,
        _: calcvba_com::ComCallbackToken,
    ) -> HalResult<calcvba_com::ComSubscriptionToken> {
        unreachable!()
    }
    fn event_callback_arity(&self, _: calcvba_com::ComCallbackToken) -> HalResult<usize> {
        unreachable!()
    }
    fn resolve_typelib_reference(
        &self,
        _: &TypeLibResolveRequest,
    ) -> HalResult<TypeLibResolvedIdentity> {
        unreachable!()
    }
    fn load_typelib_metadata(&self, _: &TypeLibResolvedIdentity) -> HalResult<TypeLibMetadataBlob> {
        unreachable!()
    }
    fn invalidate_typelib_cache(
        &self,
        _: calcvba_com::TypeLibCacheScope,
        _: Option<&str>,
    ) -> HalResult<Variant> {
        Ok(Variant::empty())
    }
}

#[test]
fn service_backed_early_binding_handles_high_slots_five_args_named_byref_cross_lib_and_events() {
    let mut project = api::Project::module(
        "Api",
        r#"
Public Summary As String
Public Function ReadSummary() As String
    ReadSummary = Summary
End Function
"#,
    );
    project.modules.push(api::SourceModule {
        name: "Doc1".into(),
        source: r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    Dim n As Long
    Dim bumped As Long
    Dim total As Long
    Dim totalDyn As Long
    Dim eachVal As Variant
    Dim direct As Variant
    Dim dynObj As Variant
    Dim dynVal As Variant
    Dim mixed As String
    Dim outVal As Long
    n = 4
    outVal = 3
    bumped = Target.Bump(n)
    mixed = Target.NamedMix(Flag:=True, OutN:=outVal, Id:=7)
    Target.Panel.Content.Text = Me.Name & ":" & Target.Format(Fourth:=True)
    Me.Lookup("C1").Value = Target.Combine5(1, 2, 3, 4, 5)
    Lookup("D1").Value = Target.Value
    direct = Target
    Set dynObj = Target.DynamicView
    dynVal = dynObj
    For Each eachVal In Target
        total = total + CLng(eachVal)
    Next eachVal
    For Each eachVal In dynObj
        totalDyn = totalDyn + CLng(eachVal)
    Next eachVal
    If Target.Place(1, 2) <> 3 Or Target.Value <> 42 Then
        Summary = "BAD"
        Exit Sub
    End If
    If Not (TypeOf Me Is AlphaLib.SheetDoc) Or (TypeOf Me Is AlphaLib.Item) Or Not (TypeOf Target.Panel Is BetaLib.Panel) Then
        Summary = "BAD_TYPEOF"
        Exit Sub
    End If
    Summary = Target.Panel.Content.Text & "|" & CStr(Me.Lookup("C1").Value) & "|" & CStr(Lookup("D1").Value) & "|" & CStr(direct) & "|" & CStr(bumped) & ":" & CStr(n) & "|" & CStr(total) & "|" & mixed & ":" & CStr(outVal) & "|" & CStr(totalDyn) & "|" & CStr(dynVal) & "|" & CStr(Target.Place(10, 20.5))
End Sub
"#
        .into(),
    });
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];

    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let world = Rc::new(World::default());
        world
            .cells
            .borrow_mut()
            .insert("A1".into(), Variant::from_i32(42));
        let root_obj = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root_obj.object_ref()))),
        });
        let module = Provider::with_host(host)
            .with_type_libraries(Rc::new(TwoLibResolver))
            .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
            .compile(&project)
            .unwrap();
        let session = module.into_session(backend).unwrap();
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Doc1", &sheet).unwrap();
        assert_eq!(world.callbacks.borrow().len(), 1);

        let target = make_object(world.clone(), NodeKind::Item("A1".into()));
        let mut budget = api::TypedContext {
            remaining_blocks: 100_000,
        };
        let cb = world.callbacks.borrow()[0].clone();
        api::with_native_call(&mut budget, || cb(&mut [api::Value::Object(Some(target))])).unwrap();

        let read = session
            .bind("Api", "ReadSummary", ProcedureKind::Function)
            .unwrap();
        let summary = session.call_values(&read, &[], &mut budget).unwrap();
        let api::Value::String(text) = summary else {
            panic!("expected String, got {summary:?}");
        };
        assert_eq!(
            text.as_str(),
            "Main:[EXT]A1|15|42|42|8:9|60|7:true:13|60|42|30.5",
            "{backend:?}"
        );
        assert!(world.early_calls.get() >= 10, "{backend:?}");
    }
}

#[test]
fn a_macro_write_delivers_change_synchronously_on_the_owning_run() {
    // mac1 (dc-zz1mw): the B2 write raises Change, and H1 is already set
    // when the write returns. AlphaLib supplies the two worksheet cells.
    let mut project = api::Project::module(
        "Api",
        r#"
Public Function Go() As String
    Sheet1.Lookup("B2").Value = "macro entry"
    Go = Sheet1.Lookup("H1").Value
End Function
"#,
    );
    project.modules.push(api::SourceModule {
        name: "Sheet1".into(),
        source: r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    If Target.Format(Fourth:=True) = "[EXT]B2" Then
        Me.Lookup("H1").Value = Target.Value
    End If
End Sub
"#
        .into(),
    });
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];
    let host = Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: Default::default(),
    });
    let module = Provider::with_host(host)
        .with_type_libraries(Rc::new(TwoLibResolver))
        .with_document_modules(vec![("Sheet1".into(), "AlphaLib.SheetDoc".into())])
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        let session = module.clone().into_session(backend).unwrap();
        let world = Rc::new(World::default());
        world.raise_on_write.set(true);
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Sheet1", &sheet).unwrap();
        let go = session.bind("Api", "Go", ProcedureKind::Function).unwrap();

        let result = session
            .call_bound(&go, &[], 100_000)
            .unwrap_or_else(|error| panic!("{backend:?}: {error:?}"));
        assert_eq!(
            result.as_bstr().unwrap().as_str(),
            "macro entry",
            "{backend:?}"
        );
        assert!(session.take_event_error().is_none(), "{backend:?}");
    }
}

#[test]
fn owning_document_handler_calls_dialog_and_clock_services() {
    use calcvba_hal::{
        callbacks::HostCallbacks,
        model::{HalRuntimeClass, UiVirtualizationMode},
    };
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        thread::{self, ThreadId},
    };

    struct Callbacks {
        owner: ThreadId,
        prompts: AtomicUsize,
    }
    impl HostCallbacks for Callbacks {
        fn on_msg_box(&self, prompt: &str, _style: i32) -> i32 {
            assert_eq!(thread::current().id(), self.owner);
            assert_eq!(prompt, "lane probe");
            self.prompts.fetch_add(1, Ordering::Relaxed);
            1
        }

        fn on_local_time_serial(&self) -> Option<f64> {
            assert_eq!(thread::current().id(), self.owner);
            Some(45_000.5)
        }

        fn on_input_box(&self, _prompt: &str, default: &str) -> String {
            default.into()
        }

        fn on_status_bar(&self, _text: &str) {}
        fn on_debug_print(&self, _text: &str) {}
    }

    let mut project = api::Project::module(
        "Api",
        "Public Checked As Boolean\nPublic Function ReadChecked() As Boolean\n    ReadChecked = Checked\nEnd Function\n",
    );
    project.modules.push(api::SourceModule {
        name: "Doc1".into(),
        source: r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    MsgBox "lane probe"
    Checked = CDbl(Date) = 45000 And CDbl(Now) = 45000.5 And CLng(Timer) = 43200
End Sub
"#
        .into(),
    });
    project.references = vec![api::TypeLibraryReference::named("AlphaLib")];

    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let callbacks = Arc::new(Callbacks {
            owner: thread::current().id(),
            prompts: AtomicUsize::new(0),
        });
        let base = HostBuilder::new()
            .profile(HalProfileId::Wasm)
            .runtime_class(HalRuntimeClass::WasmBrowserSandbox)
            .policy(HostPolicy {
                allow_interaction: true,
                ui_virtualization: UiVirtualizationMode::HostCallback,
                ..HostPolicy::default()
            })
            .callbacks(callbacks.clone())
            .build();
        let host = Arc::new(TestHost {
            base,
            root: Default::default(),
        });
        let module = Provider::with_host(host)
            .with_type_libraries(Rc::new(TwoLibResolver))
            .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
            .compile(&project)
            .unwrap();
        let session = module.into_session(backend).unwrap();
        let world = Rc::new(World::default());
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Doc1", &sheet).unwrap();
        let callback = world.callbacks.borrow()[0].clone();
        let target = make_object(world.clone(), NodeKind::Item("A1".into()));
        let mut budget = api::TypedContext {
            remaining_blocks: 100_000,
        };
        api::with_native_call(&mut budget, || {
            callback(&mut [api::Value::Object(Some(target))])
        })
        .unwrap();
        let bound = session
            .bind("Api", "ReadChecked", ProcedureKind::Function)
            .unwrap();
        assert!(matches!(
            session.call_values(&bound, &[], &mut budget).unwrap(),
            api::Value::Boolean(true)
        ));
        assert_eq!(callbacks.prompts.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn owning_document_handler_keeps_declared_scalar_fields_between_events() {
    let mut project = api::Project::module(
        "Api",
        "Public Checked As Boolean\nPublic Function ReadChecked() As Boolean\n    ReadChecked = Checked\nEnd Function\n",
    );
    project.modules.push(api::SourceModule {
        name: "Doc1".into(),
        source: r#"
Private visits As Integer
Private marker As Byte
Private amount As Currency
Private ratio As Single
Private stamp As Date

Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    Checked = VarType(visits) = vbInteger And VarType(marker) = vbByte And VarType(amount) = vbCurrency And VarType(ratio) = vbSingle And VarType(stamp) = vbDate
    If visits = 0 Then
        Checked = Checked And marker = 0 And CDbl(amount) = 0 And CDbl(ratio) = 0 And CDbl(stamp) = 0
    Else
        Checked = Checked And visits = 1 And marker = 219 And CDbl(amount) = 12.125 And CDbl(ratio) = 1.25 And CDbl(stamp) = 45000
    End If
    visits = visits + 1
    marker = 219
    amount = CCur(12.125)
    ratio = CSng(1.25)
    stamp = CDate(45000#)
End Sub
"#
        .into(),
    });
    project.references = vec![api::TypeLibraryReference::named("AlphaLib")];

    let module = Provider::default()
        .with_type_libraries(Rc::new(TwoLibResolver))
        .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let session = module.clone().into_session(backend).unwrap();
        let world = Rc::new(World::default());
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Doc1", &sheet).unwrap();
        let callback = world.callbacks.borrow()[0].clone();
        let mut budget = api::TypedContext {
            remaining_blocks: 100_000,
        };
        let bound = session
            .bind("Api", "ReadChecked", ProcedureKind::Function)
            .unwrap();
        for event in 1..=2 {
            api::with_native_call(&mut budget, || callback(&mut [api::Value::Object(None)]))
                .unwrap();
            assert!(
                matches!(
                    session.call_values(&bound, &[], &mut budget).unwrap(),
                    api::Value::Boolean(true)
                ),
                "{backend:?} event {event}"
            );
        }
    }
}

#[test]
fn owning_document_handler_updates_an_integer_global() {
    check_owning_document_global(
        "Public ProbeState As Integer\n",
        "ProbeState",
        "vbInteger",
        "ProbeState = ProbeState + 1",
    );
}

#[test]
fn owning_document_handler_preserves_an_integer_global_passed_to_byref_variant() {
    check_owning_document_global(
        "Public ProbeState As Integer\n\
         Public Sub Increment(ByRef state As Variant)\n\
             state = CStr(CLng(state) + 1)\n\
         End Sub\n",
        "ProbeState",
        "vbInteger",
        "Increment ProbeState",
    );
}

#[test]
fn owning_document_handler_can_access_globals_beyond_the_frame_slot_limit() {
    use std::fmt::Write as _;

    let mut declarations = String::new();
    for index in 1..=1025 {
        writeln!(declarations, "Public ProbeState{index} As Long").unwrap();
    }
    check_owning_document_global(
        &declarations,
        "ProbeState1025",
        "vbLong",
        "ProbeState1025 = ProbeState1025 + 1",
    );
}

fn check_owning_document_global(declarations: &str, name: &str, subtype: &str, statement: &str) {
    let mut project = api::Project::module(
        "Api",
        format!(
            "{declarations}\nPublic Function ReadProbeState() As Long\n    \
             If VarType({name}) = {subtype} Then ReadProbeState = CLng({name}) Else ReadProbeState = -1\n\
             End Function\n"
        ),
    );
    project.modules.push(api::SourceModule {
        name: "Doc1".into(),
        source: format!(
            "Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n    \
             {statement}\nEnd Sub\n"
        ),
    });
    project.references = vec![api::TypeLibraryReference::named("AlphaLib")];

    let module = Provider::default()
        .with_type_libraries(Rc::new(TwoLibResolver))
        .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let session = module.clone().into_session(backend).unwrap();
        let world = Rc::new(World::default());
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Doc1", &sheet).unwrap();
        let callback = world.callbacks.borrow()[0].clone();
        let mut budget = api::TypedContext {
            remaining_blocks: 100_000,
        };
        let bound = session
            .bind("Api", "ReadProbeState", ProcedureKind::Function)
            .unwrap();
        for expected in 1..=2 {
            api::with_native_call(&mut budget, || callback(&mut [api::Value::Object(None)]))
                .unwrap();
            let value = session.call_values(&bound, &[], &mut budget).unwrap();
            assert!(
                matches!(value, api::Value::Long(actual) if actual == expected),
                "{backend:?}: {value:?}"
            );
        }
    }
}

#[test]
fn returned_com_object_uses_its_default_property_let() {
    let source = r#"
Public Function WriteReturnedItem() As Long
    Lookup("B2") = 50
    WriteReturnedItem = CLng(Lookup("B2").Value)
End Function
"#;
    let mut project = api::Project::module("Mod1", source);
    project.references = vec![api::TypeLibraryReference::named("AlphaLib")];

    let mut outcomes = Vec::new();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let world = Rc::new(World::default());
        let root = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root.object_ref()))),
        });
        let module = Provider::with_host(host)
            .with_type_libraries(Rc::new(TwoLibResolver))
            .compile(&project)
            .unwrap();
        let session = module.into_session(backend).unwrap();
        let procedure = session
            .bind("Mod1", "WriteReturnedItem", ProcedureKind::Function)
            .unwrap();
        let mut budget = api::TypedContext {
            remaining_blocks: 100_000,
        };
        let result = session.call_values(&procedure, &[], &mut budget);
        outcomes.push((backend, result, world.early_calls.get()));
    }
    assert!(
        outcomes
            .iter()
            .all(|(_, result, calls)| matches!(result, Ok(api::Value::Long(50))) && *calls == 4),
        "{outcomes:?}"
    );
}

#[test]
fn typed_procedure_with_more_than_128_slots_runs_on_interpreter_and_jit() {
    let mut body = String::from("Public Function SumMany() As Long\n    Dim total As Long\n");
    for i in 1..=35 {
        body.push_str(&format!(
            "    total = total + CLng(Lookup(\"K{i}\").Bump({i}))\n"
        ));
    }
    body.push_str("    SumMany = total\nEnd Function\n");

    let mut project = api::Project::module("Mod1", &body);
    project.references = vec![api::TypeLibraryReference::named("AlphaLib")];

    let expected: i32 = (1..=35).map(|i| i * 2).sum();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let world = Rc::new(World::default());
        let root_obj = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root_obj.object_ref()))),
        });
        let module = Provider::with_host(host)
            .with_type_libraries(Rc::new(TwoLibResolver))
            .compile(&project)
            .unwrap();
        let session = module.into_session(backend).unwrap();
        let proc = session
            .bind("Mod1", "SumMany", ProcedureKind::Function)
            .unwrap();
        let mut budget = api::TypedContext {
            remaining_blocks: 100_000,
        };
        let value = session.call_values(&proc, &[], &mut budget).unwrap();
        assert!(
            matches!(value, api::Value::Long(got) if got == expected),
            "{backend:?}: expected {expected}, got {value:?}"
        );
    }
}

#[test]
fn for_each_variant_array_and_collection_plus_1d_long_indexed_collection_work_on_interpreter_and_jit()
 {
    let source = r#"
Private Function SumVariant(ByVal v As Variant) As Long
    Dim elem As Variant
    Dim total As Long
    For Each elem In v
        total = total + CLng(elem)
    Next elem
    SumVariant = total
End Function

Private Function IndexVariant(ByVal v As Variant) As Long
    Dim i As Long
    Dim total As Long
    For i = 1 To v.Count
        total = total + CLng(v(i))
    Next i
    IndexVariant = total
End Function

Private Function IndexByRefVariant(ByRef v As Variant) As Long
    Dim i As Long
    Dim total As Long
    For i = 1 To v.Count
        total = total + CLng(v(i))
    Next i
    IndexByRefVariant = total
End Function

Public Function RunCheck() As String
    Dim arr As Variant
    arr = Array(3, 5, 7)
    Dim col As Collection
    Set col = New Collection
    col.Add 10
    col.Add 20
    col.Add 30
    Dim colVar As Variant
    Set colVar = col
    RunCheck = CStr(SumVariant(arr)) & "|" & CStr(SumVariant(colVar)) & "|" & CStr(IndexVariant(colVar))
End Function

Public Function RunByRefCheck() As Long
    Dim col As Collection
    Set col = New Collection
    col.Add 10
    col.Add 20
    col.Add 30
    RunByRefCheck = IndexByRefVariant(col)
End Function
"#;
    let project = api::Project::module("Mod1", source);
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let module = Provider::with_host(HostBuilder::new().build())
            .compile(&project)
            .unwrap();
        let session = module.into_session(backend).unwrap();
        let proc = session
            .bind("Mod1", "RunCheck", ProcedureKind::Function)
            .unwrap();
        let mut budget = api::TypedContext {
            remaining_blocks: 100_000,
        };
        let value = session.call_values(&proc, &[], &mut budget).unwrap();
        let api::Value::String(text) = value else {
            panic!("{backend:?}: expected String, got {value:?}");
        };
        assert_eq!(text.as_str(), "15|60|60", "{backend:?}");
        // Also exercise the dynamic call_bound route (JIT 1D i32 & VT_BYREF paths).
        let dyn_val = session.call_bound(&proc, &[], 100_000).unwrap();
        assert_eq!(
            dyn_val.as_bstr().map(|s| s.as_str().to_owned()).as_deref(),
            Some("15|60|60"),
            "{backend:?} dynamic"
        );
        let byref_proc = session
            .bind("Mod1", "RunByRefCheck", ProcedureKind::Function)
            .unwrap();
        let byref_val = session.call_bound(&byref_proc, &[], 100_000).unwrap();
        assert_eq!(byref_val.as_i32(), Some(60), "{backend:?} byref");
    }
}

#[test]
fn typed_interface_slot_accepts_a_document_module() {
    // Excel allows `Dim ws As Excel.Worksheet: Set ws = Sheet1` (a document module is the
    // worksheet's own coclass), and the typed host entry must not raise Type mismatch for it.
    let mut project = api::Project::module(
        "Api",
        "Public Function DocName() As String\n    Dim d As AlphaLib.SheetDoc\n    Set d = Doc1\n    DocName = d.Name\nEnd Function\nPublic Function Pick() As Object\n    Set Pick = Doc1\nEnd Function\nPublic Function ViaObject() As String\n    Dim d As AlphaLib.SheetDoc\n    Set d = Pick()\n    ViaObject = d.Name\nEnd Function\nPublic Function ViaParam(ByVal d As AlphaLib.SheetDoc) As String\n    ViaParam = d.Name\nEnd Function\nPublic Function ViaVariant() As String\n    Dim v As Variant\n    Dim d As AlphaLib.SheetDoc\n    Set v = Doc1\n    Set d = v\n    ViaVariant = d.Name\nEnd Function\n",
    );
    project.modules.push(api::SourceModule {
        name: "Doc1".into(),
        source: "Public Marker As Long\n".into(),
    });
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let world = Rc::new(World::default());
        let root_obj = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root_obj.object_ref()))),
        });
        let module = Provider::with_host(host)
            .with_type_libraries(Rc::new(TwoLibResolver))
            .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
            .compile(&project)
            .unwrap();
        let session = module.into_session(backend).unwrap();
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Doc1", &sheet).unwrap();
        for name in ["DocName", "ViaObject", "ViaVariant"] {
            let proc = session.bind("Api", name, ProcedureKind::Function).unwrap();
            let mut budget = api::TypedContext {
                remaining_blocks: 100_000,
            };
            let value = session
                .call_values(&proc, &[], &mut budget)
                .unwrap_or_else(|e| panic!("{backend:?} {name}: {e:?}"));
            let api::Value::String(text) = value else {
                panic!("{backend:?} {name}: expected String, got {value:?}");
            };
            assert_eq!(text.as_str(), "Main", "{backend:?} {name}");
        }
    }
}

/// `Range("A1")` in a sheet's own code is on that sheet, and in a standard module on the active one: the
/// document's members come before the application's global ones, and the project's names before both.
#[test]
fn dc_jiaqa_a_bare_name_in_a_document_module_is_the_documents_own_member() {
    let source = "Public Function Go() As String\n    Go = \"\" & Lookup(\"A1\")\nEnd Function\n";
    let mut project = api::Project::module(
        "Api",
        format!(
            "{source}Public Function OnDoc1() As String\n    OnDoc1 = Doc1.Go()\nEnd Function\nPublic Function OnDoc2() As String\n    OnDoc2 = Doc2.Go()\nEnd Function\n"
        ),
    );
    for (name, source) in [
        ("Doc1", source.to_string()),
        (
            "Doc2",
            format!(
                "{source}Private Function Lookup(ByVal key As String) As String\n    Lookup = key\nEnd Function\n"
            ),
        ),
    ] {
        project.modules.push(api::SourceModule {
            name: name.into(),
            source,
        });
    }
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let world = Rc::new(World::default());
        let root_obj = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root_obj.object_ref()))),
        });
        let session = Provider::with_host(host)
            .with_type_libraries(Rc::new(TwoLibResolver))
            .with_document_modules(vec![
                ("Doc1".into(), "AlphaLib.SheetDoc".into()),
                ("Doc2".into(), "AlphaLib.SheetDoc".into()),
            ])
            .compile(&project)
            .unwrap()
            .into_session(backend)
            .unwrap();
        for doc in ["Doc1", "Doc2"] {
            session
                .attach_document(
                    doc,
                    &make_object(world.clone(), NodeKind::Sheet(doc.into())),
                )
                .unwrap();
        }
        for name in ["Go", "OnDoc1", "OnDoc2"] {
            let proc = session.bind("Api", name, ProcedureKind::Function).unwrap();
            let mut budget = api::TypedContext {
                remaining_blocks: 100_000,
            };
            session
                .call_values(&proc, &[], &mut budget)
                .unwrap_or_else(|e| panic!("{backend:?} {name}: {e:?}"));
        }
        assert_eq!(
            *world.looked_up.borrow(),
            ["A1 application", "A1 sheet"],
            "{backend:?}"
        );
    }
}

/// A document module's instance in an `Object` variable has the module's own members and those of
/// the host's object (Excel, dc-so7zp: a form passed `As Object` answers StartUpPosition, Left and
/// Width, read and written). What neither has is error 438.
#[test]
fn a_document_held_as_object_answers_for_its_host_object() {
    let mut project = api::Project::module(
        "Api",
        "Private Function Read(ByVal o As Object) As String\n    Dim r As String, i As Long\n    \
         On Error Resume Next\n    For i = 1 To 2\n        \
         r = r & o.Name & \" \"\n        o.Title = \"T\" & i\n        r = r & o.Title & \" \"\n        \
         o.Marker = i\n        r = r & o.Marker & \" \" & o.Own() & \" \"\n        \
         r = r & CallByName(o, \"Name\", VbGet) & \" \"\n        \
         r = r & Err.Number & \" \"\n        o.Absent\n        r = r & Err.Number & \"|\"\n        \
         Err.Clear\n    Next\n    Read = r\nEnd Function\n\
         Public Function Late() As String\n    Late = Read(Doc1)\nEnd Function\n\
         Public Function LateMe() As String\n    LateMe = Doc1.Myself().Name\nEnd Function\n",
    );
    project.modules.push(api::SourceModule {
        name: "Doc1".into(),
        source: "Public Marker As Long\nPublic Function Own() As String\n    Own = \"own\"\nEnd Function\n\
                 Public Function Myself() As Object\n    Set Myself = Me\nEnd Function\n"
            .into(),
    });
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let world = Rc::new(World::default());
        let root_obj = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root_obj.object_ref()))),
        });
        let module = Provider::with_host(host)
            .with_type_libraries(Rc::new(TwoLibResolver))
            .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
            .compile(&project)
            .unwrap();
        let session = module.into_session(backend).unwrap();
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Doc1", &sheet).unwrap();
        for (name, expected) in [
            ("Late", "Main T1 1 own Main 0 438|Main T2 2 own Main 0 438|"),
            ("LateMe", "Main"),
        ] {
            let proc = session.bind("Api", name, ProcedureKind::Function).unwrap();
            let mut budget = api::TypedContext {
                remaining_blocks: 100_000,
            };
            let value = session
                .call_values(&proc, &[], &mut budget)
                .unwrap_or_else(|e| panic!("{backend:?} {name}: {e:?}"));
            let api::Value::String(text) = value else {
                panic!("{backend:?} {name}: expected String, got {value:?}");
            };
            assert_eq!(text.as_str(), expected, "{backend:?} {name}");
        }
    }
}

#[test]
fn qualified_document_command_uses_the_attached_me_for_host_and_reentrant_calls() {
    // mac1's authored Sheet1.Go is run by a shape and by Application.Run.
    // AlphaLib's worksheet and cells give the command an observable receiver on Linux.
    use api::RuntimeProvider;

    struct RunTarget {
        session: Rc<dyn api::Session>,
        target: api::BoundProcedure,
    }
    impl HostObjectServices for RunTarget {
        fn invoke_early(
            &self,
            call: &EarlyMemberCall<'_>,
            args: &mut [Variant],
            _: &mut api::TypedContext,
        ) -> Result<Variant, api::TypedFault> {
            assert_eq!(call.name, "Run");
            assert_eq!(args[0].as_bstr().unwrap().as_str(), "Sheet1.Go");
            Ok(self
                .session
                .call_bound_reentrant(&self.target, &[])
                .unwrap())
        }
    }

    let mut project = api::Project::module(
        "Api",
        r#"
Public Trace As String
Public Function ReadTrace() As String
    ReadTrace = Trace
End Function
Public Sub Probe(ByVal app As AlphaLib.Root)
    app.Run "Sheet1.Go"
    Trace = Trace & Err.Number
End Sub
"#,
    );
    project.modules.push(api::SourceModule {
        name: "Sheet1".into(),
        source:
            "Public Sub Go()\n    Me.Lookup(\"A1\").Value = 17\n    Trace = Trace & Me.Name\n    \
            On Error Resume Next\n    Err.Raise 5\nEnd Sub\n\
            Private Sub Hidden()\nEnd Sub\n"
                .into(),
    });
    project
        .references
        .push(api::TypeLibraryReference::named("AlphaLib"));
    let host = Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: std::sync::Mutex::new(None),
    });
    let provider = Provider::with_host(host)
        .with_type_libraries(Rc::new(TwoLibResolver))
        .with_document_modules(vec![("Sheet1".into(), "AlphaLib.SheetDoc".into())]);
    for backend in [api::Backend::Interpreter, api::Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != api::Backend::Jit || cfg!(feature = "jit"))
    {
        let session: Rc<dyn api::Session> =
            Rc::from(provider.load(&project, backend, api::HOST_API_ABI).unwrap());
        let go = session
            .bind("Sheet1", "Go", api::ProcedureKind::Sub)
            .unwrap();
        assert!(session.bind("Api", "Go", api::ProcedureKind::Sub).is_err());
        assert!(
            session
                .bind("Sheet1", "Hidden", api::ProcedureKind::Sub)
                .is_err()
        );
        assert!(session.procedures().iter().all(|p| p.module == "Api"));
        let commands = session.document_procedures();
        let [command] = &*commands
            .iter()
            .filter(|p| p.visibility == api::Visibility::Public)
            .collect::<Vec<_>>()
        else {
            panic!("expected one public worksheet command");
        };
        // Excel runs a Private one by its sheet's name too.
        assert!(commands.iter().any(|p| &*p.name == "Hidden"));
        let hidden = session
            .bind_private("Sheet1", "Hidden", api::ProcedureKind::Sub)
            .unwrap();
        assert_eq!((&*command.module, &*command.name), ("Sheet1", "Go"));
        assert!(command.parameters.is_empty());
        assert!(matches!(
            session.call_bound(&go, &[], 10_000),
            Err(api::Error::Runtime { number: 91, .. })
        ));
        let world = Rc::new(World::default());
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Sheet1", &sheet).unwrap();
        session.call_bound(&hidden, &[], 10_000).unwrap();
        session.call_bound(&go, &[], 10_000).unwrap();
        assert_eq!(world.cells.borrow()["A1"].as_i16(), Some(17));

        let callback = Rc::new(RunTarget {
            session: Rc::clone(&session),
            target: go.clone(),
        });
        // SAFETY: payload and services retain this same owned Rc identity.
        let app = unsafe {
            HostObject::new_with_services(
                IID_ROOT,
                vec![],
                callback.clone(),
                Rc::as_ptr(&callback).cast(),
                callback.clone(),
            )
        };
        let probe = session
            .bind("Api", "Probe", api::ProcedureKind::Sub)
            .unwrap();
        session
            .call_bound(
                &probe,
                &[Variant::from_object_ref(app.object_ref())],
                10_000,
            )
            .unwrap();
        let read = session
            .bind("Api", "ReadTrace", api::ProcedureKind::Function)
            .unwrap();
        let trace = session.call_bound(&read, &[], 10_000).unwrap();
        assert_eq!(trace.as_bstr().unwrap().as_str(), "MainMain5");
        session.reset().unwrap();
        session.call_bound(&go, &[], 10_000).unwrap();
        let trace = session.call_bound(&read, &[], 10_000).unwrap();
        assert_eq!(trace.as_bstr().unwrap().as_str(), "Main");
    }
}

struct NumericEventResolver;
impl TypeLibResolver for NumericEventResolver {
    fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
        let mut blob = TwoLibResolver.resolve(request)?;
        for event in &mut blob.events {
            if event.name == "Changed" {
                event.callback_arity = 4;
                event.parameter_types =
                    vec![P::ByRefInteger, P::Integer, P::Single, P::ByRefInteger];
                event.parameter_iids.clear();
            }
        }
        Some(blob)
    }

    fn interface_iid(
        &self,
        request: &TypeLibResolveRequest,
        blob: &TypeLibMetadataBlob,
    ) -> Option<ComInterfaceIid> {
        TwoLibResolver.interface_iid(request, blob)
    }
}

#[test]
fn automatic_events_keep_numeric_types_and_write_back_integer_arguments() {
    let mut project = api::Project::module(
        "ClosingSheet",
        "
Private Sub SheetDoc_Changed(ByRef Cancel As Integer, ByVal Reason As Integer, ByVal Position As Single, ByRef Mode As Integer)
    If Reason = 2 And Mode = 1 And Position = 2.5 Then Cancel = 17
    Mode = -3
    Reason = 9
End Sub
",
    );
    project.references = vec![api::TypeLibraryReference::named("AlphaLib")];
    let module = Provider::default()
        .with_type_libraries(Rc::new(NumericEventResolver))
        .with_document_modules(vec![("ClosingSheet".into(), "AlphaLib.SheetDoc".into())])
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        let session = module.clone().into_session(backend).unwrap();
        let world = Rc::new(World::default());
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("ClosingSheet", &sheet).unwrap();
        let callback = world.callbacks.borrow()[0].clone();
        let mut args = [
            api::Value::Variant(Variant::from_i16(0)),
            api::Value::Variant(Variant::from_i16(2)),
            api::Value::Variant(Variant::from_f32(2.5)),
            api::Value::Variant(Variant::from_i16(1)),
        ];
        callback(&mut args).unwrap();
        assert!(matches!(&args[0], api::Value::Variant(value) if value.as_i16() == Some(17)));
        assert!(matches!(&args[1], api::Value::Variant(value) if value.as_i16() == Some(2)));
        assert!(matches!(&args[3], api::Value::Variant(value) if value.as_i16() == Some(-3)));
    }
}

#[test]
fn reentrant_document_command_with_a_compile_error_returns_it_on_both_engines() {
    // A command run through Application.Run whose body fails to bind reports the compile
    // diagnostic to the host at once, and the outer run ends with the same compile error.
    use api::RuntimeProvider;

    struct RunTarget {
        session: Rc<dyn api::Session>,
        target: api::BoundProcedure,
        result: RefCell<Option<Result<Variant, api::Error>>>,
    }
    impl HostObjectServices for RunTarget {
        fn invoke_early(
            &self,
            call: &EarlyMemberCall<'_>,
            _: &mut [Variant],
            _: &mut api::TypedContext,
        ) -> Result<Variant, api::TypedFault> {
            assert_eq!(call.name, "Run");
            let result = self.session.call_bound_reentrant(&self.target, &[]);
            *self.result.borrow_mut() = Some(result);
            Ok(Variant::empty())
        }
    }

    let mut project = api::Project::module(
        "Api",
        "Public Sub Probe(ByVal app As AlphaLib.Root)\n    app.Run \"Sheet1.Go\"\nEnd Sub\n",
    );
    project.modules.push(api::SourceModule {
        name: "Sheet1".into(),
        source: "Option Explicit\nPublic Sub Go()\n    Smo1Undefined = 1\nEnd Sub\n".into(),
    });
    project
        .references
        .push(api::TypeLibraryReference::named("AlphaLib"));
    let host = Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: std::sync::Mutex::new(None),
    });
    let provider = Provider::with_host(host)
        .with_type_libraries(Rc::new(TwoLibResolver))
        .with_document_modules(vec![("Sheet1".into(), "AlphaLib.SheetDoc".into())])
        .with_portability_mode(calcvba_host::portability::Mode::WindowsFaithful);
    for backend in [api::Backend::Interpreter, api::Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != api::Backend::Jit || cfg!(feature = "jit"))
    {
        let session: Rc<dyn api::Session> =
            Rc::from(provider.load(&project, backend, api::HOST_API_ABI).unwrap());
        let go = session
            .bind("Sheet1", "Go", api::ProcedureKind::Sub)
            .unwrap();
        let world = Rc::new(World::default());
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Sheet1", &sheet).unwrap();
        let callback = Rc::new(RunTarget {
            session: Rc::clone(&session),
            target: go,
            result: RefCell::new(None),
        });
        // SAFETY: payload and services retain this same owned Rc identity.
        let app = unsafe {
            HostObject::new_with_services(
                IID_ROOT,
                vec![],
                callback.clone(),
                Rc::as_ptr(&callback).cast(),
                callback.clone(),
            )
        };
        let probe = session
            .bind("Api", "Probe", api::ProcedureKind::Sub)
            .unwrap();
        let outer = session.call_bound(
            &probe,
            &[Variant::from_object_ref(app.object_ref())],
            10_000,
        );
        let inner = callback.result.borrow_mut().take();
        let Some(Err(api::Error::Compile(message))) = inner else {
            panic!("{backend:?}: reentrant result {inner:?}");
        };
        assert!(
            message.contains("Variable not defined"),
            "{backend:?}: {message}"
        );
        let Err(api::Error::Compile(outer)) = outer else {
            panic!("{backend:?}: outer result {outer:?}");
        };
        assert_eq!(outer, message, "{backend:?}");
    }
}

#[test]
fn unload_and_load_reach_the_host_form_and_refuse_other_objects() {
    // frm1: Unload and Load of a host-shown form call that form's own Load and Unload, on
    // both engines and both routes; any other object keeps error 361.
    use api::RuntimeProvider;
    let mut project = api::Project::module(
        "Api",
        "Public Sub CloseDoc()\n    Unload Doc1\n    Load Doc1\nEnd Sub\n\
         Public Function CloseOther() As Long\n    Dim c As New Collection\n    On Error Resume Next\n    Unload c\n    CloseOther = Err.Number\nEnd Function\n",
    );
    project.modules.push(api::SourceModule {
        name: "Doc1".into(),
        source: "Public Marker As Long\n".into(),
    });
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];
    let host = Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: std::sync::Mutex::new(None),
    });
    let provider = Provider::with_host(host)
        .with_type_libraries(Rc::new(TwoLibResolver))
        .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())]);
    for backend in [api::Backend::Interpreter, api::Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != api::Backend::Jit || cfg!(feature = "jit"))
    {
        let session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        let world = Rc::new(World::default());
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Doc1", &sheet).unwrap();
        let close = session
            .bind("Api", "CloseDoc", api::ProcedureKind::Sub)
            .unwrap();
        session
            .call_bound(&close, &[], 10_000)
            .unwrap_or_else(|error| panic!("{backend:?} dynamic: {error:?}"));
        let close = session
            .bind_values("Api", "CloseDoc", &[], api::ValueType::Void)
            .unwrap();
        let mut context = api::TypedContext {
            remaining_blocks: 10_000,
        };
        session
            .call_values(&close, &[], &mut context)
            .unwrap_or_else(|error| panic!("{backend:?} owning: {error:?}"));
        assert_eq!(
            world.cells.borrow()["lifecycle"]
                .as_bstr()
                .unwrap()
                .as_str(),
            "Unload Main;Load Main;Unload Main;Load Main;",
            "{backend:?}"
        );
        let other = session
            .bind("Api", "CloseOther", api::ProcedureKind::Function)
            .unwrap();
        assert_eq!(
            session.call_bound(&other, &[], 10_000).unwrap().as_i32(),
            Some(361),
            "{backend:?}"
        );
    }
}

/// `MSForms` with a `UserForm` document type, standing in for the host's forms library: the
/// AlphaLib `SheetDoc` shape under the forms name (frm1, dc-v5vv1).
struct FormsResolver;
impl FormsResolver {
    fn alpha(request: &TypeLibResolveRequest) -> Option<TypeLibResolveRequest> {
        request
            .reference_name
            .eq_ignore_ascii_case("MSForms")
            .then(|| TypeLibResolveRequest {
                reference_name: "AlphaLib".into(),
                requested_coclass: request.requested_coclass.as_ref().map(|name| {
                    if name.eq_ignore_ascii_case("UserForm") {
                        "SheetDoc".into()
                    } else {
                        name.clone()
                    }
                }),
                importlib_hint: None,
                libid_hint: None,
                major_version_hint: None,
                minor_version_hint: None,
                lcid_hint: None,
            })
    }
}
impl TypeLibResolver for FormsResolver {
    fn interface_iid(
        &self,
        request: &TypeLibResolveRequest,
        blob: &TypeLibMetadataBlob,
    ) -> Option<ComInterfaceIid> {
        match Self::alpha(request) {
            Some(alpha) => TwoLibResolver.interface_iid(&alpha, blob),
            None => TwoLibResolver.interface_iid(request, blob),
        }
    }
    fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
        let Some(alpha) = Self::alpha(request) else {
            return TwoLibResolver.resolve(request);
        };
        let mut blob = TwoLibResolver.resolve(&alpha)?;
        blob.identity.reference_name = "MSForms".into();
        blob.identity.requested_coclass = request.requested_coclass.clone();
        blob.identity.importlib = "test:MSForms".into();
        blob.identity.cache_key = format!(
            "test:MSForms:{}",
            request.requested_coclass.as_deref().unwrap_or("*")
        );
        for name in &mut blob.coclass_names {
            if name == "SheetDoc" {
                *name = "UserForm".into();
            }
        }
        if let Some(event) = blob.events.first().cloned() {
            blob.events = [
                "Initialize",
                "Activate",
                "Deactivate",
                "Resize",
                "QueryClose",
                "Terminate",
            ]
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                let token = 1600 + index as i32;
                let types = if name == "QueryClose" {
                    vec![P::ByRefInteger; 2]
                } else {
                    vec![]
                };
                TypeLibEventMetadata {
                    name: name.into(),
                    token,
                    callback_arity: types.len() as _,
                    parameter_types: types,
                    parameter_iids: vec![],
                    dispatch_member_id: Some(token),
                    coclass: Some("UserForm".into()),
                    ..event.clone()
                }
            })
            .collect();
            for member in [
                disp_member(
                    IID_SHEET,
                    "Show",
                    200,
                    K::Method,
                    &[("Modal", P::Variant, false, D::Required)],
                    None,
                    false,
                ),
                disp_member(
                    IID_SHEET,
                    "Width",
                    201,
                    K::PropertyPut,
                    &[("Value", P::Single, false, D::Required)],
                    None,
                    false,
                ),
            ] {
                blob.member_name_to_token
                    .push((member.name.clone(), member.token));
                blob.members.push(member);
            }
        }
        Some(blob)
    }
}

#[test]
fn user_forms_lists_the_forms_the_host_has_loaded() {
    // frm1 Windows answers (dc-v5vv1): Load makes UserForms.Count 1, Unload makes it 0, and
    // UserForms(0) is the first form made. The host loads a form by attaching it.
    let mut project = api::Project::module(
        "Api",
        "Public Function Forms() As String\n    Dim all As Object, f As Object, names As String\n    Set all = UserForms\n    For Each f In all\n        names = names & IIf(f Is Form1, \"Form1\", \"Form2\") & \",\"\n    Next\n    Forms = all.Count & \":\" & names\n    If all.Count > 0 Then Forms = Forms & IIf(all(0) Is Form1, \"Form1\", \"Form2\")\nEnd Function\n",
    );
    for name in ["Form1", "Form2"] {
        project.modules.push(api::SourceModule {
            name: name.into(),
            source: "Public Marker As Long\n".into(),
        });
    }
    project.references = vec![
        api::TypeLibraryReference::named("MSForms"),
        api::TypeLibraryReference::named("AlphaLib"),
    ];
    let host = Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: std::sync::Mutex::new(None),
    });
    let module = Provider::with_host(host)
        .with_type_libraries(Rc::new(FormsResolver))
        .with_document_modules(vec![
            ("Form1".into(), "MSForms.UserForm".into()),
            ("Form2".into(), "MSForms.UserForm".into()),
        ])
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        let session = module.clone().into_session(backend).unwrap();
        let forms = session
            .bind("Api", "Forms", ProcedureKind::Function)
            .unwrap();
        let read = |session: &calcvba_host::OwnedSession| {
            session
                .call_bound(&forms, &[], 10_000)
                .unwrap_or_else(|error| panic!("{backend:?}: {error:?}"))
                .as_bstr()
                .unwrap()
                .to_string()
        };
        assert_eq!(read(&session), "0:", "{backend:?}");
        let world = Rc::new(World::default());
        let second = make_object(world.clone(), NodeKind::Sheet("Second".into()));
        let first = make_object(world.clone(), NodeKind::Sheet("First".into()));
        session.attach_document("Form2", &second).unwrap();
        session.attach_document("Form1", &first).unwrap();
        assert_eq!(read(&session), "2:Form2,Form1,Form2", "{backend:?}");
        session.detach_document("Form2").unwrap();
        assert_eq!(read(&session), "1:Form1,Form1", "{backend:?}");
        // The owning route reads the same collection.
        session
            .bind_values(&forms, &[], api::ValueType::String)
            .unwrap();
        let mut context = api::TypedContext {
            remaining_blocks: 10_000,
        };
        let value = session
            .call_values(&forms, &[], &mut context)
            .unwrap_or_else(|error| panic!("{backend:?} owning: {error:?}"));
        assert!(
            matches!(&value, api::Value::String(text) if text.as_str() == "1:Form1,Form1"),
            "{backend:?}: {value:?}"
        );
    }
}

fn with_form(
    source: &str,
    form: &str,
    check: impl Fn(
        &mut calcvba_host::OwnedSession,
        Backend,
        bool,
        &Arc<TestHost>,
        &calcvba_host::Module,
    ),
) {
    let mut project = api::Project::module("Api", source);
    project.modules.push(api::SourceModule {
        name: "Panel".into(),
        source: form.into(),
    });
    project.references = vec![
        api::TypeLibraryReference::named("MSForms"),
        api::TypeLibraryReference::named("AlphaLib"),
    ];
    let host = Arc::new(TestHost {
        base: HostBuilder::new().profile(HalProfileId::Windows).build(),
        root: std::sync::Mutex::new(None),
    });
    let module = Provider::with_host(host.clone())
        .with_type_libraries(Rc::new(FormsResolver))
        .with_document_modules(vec![("Panel".into(), "MSForms.UserForm".into())])
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        for owning in [false, true] {
            let mut session = module.clone().into_session(backend).unwrap();
            check(&mut session, backend, owning, &host, &module);
        }
    }
}

fn probe_form(session: &calcvba_host::OwnedSession, owning: bool) -> String {
    let probe = session
        .bind("Api", "Probe", ProcedureKind::Function)
        .unwrap();
    if owning {
        session
            .bind_values(&probe, &[], api::ValueType::String)
            .unwrap();
        let mut context = api::TypedContext {
            remaining_blocks: 10_000,
        };
        let value = session.call_values(&probe, &[], &mut context).unwrap();
        let api::Value::String(text) = value else {
            panic!("{value:?}")
        };
        text.as_str().to_string()
    } else {
        session
            .call_bound(&probe, &[], 10_000)
            .unwrap()
            .as_bstr()
            .unwrap()
            .to_string()
    }
}

#[test]
fn user_forms_direct_index_returns_the_loaded_default_instance() {
    with_form(
        r#"Option Explicit
Public Function Probe() As String
    Dim f As Object
    Set f = UserForms(0)
    If f Is Panel Then Probe = "first"
    On Error Resume Next
    Set f = UserForms(1)
    Probe = Probe & Err.Number
End Function"#,
        "Public Marker As Long\n",
        |session, backend, owning, _, _| {
            let source = make_object(Rc::new(World::default()), NodeKind::Sheet("Panel".into()));
            session.attach_document("Panel", &source).unwrap();
            assert_eq!(
                probe_form(session, owning),
                "first9",
                "{backend:?} owning={owning}"
            );
        },
    );
}

#[test]
fn unload_retires_the_default_instance_and_reload_starts_fresh() {
    with_form(
        r#"Option Explicit
Public Function Probe() As String
    Dim old As Object, forms As Object
    Set forms = UserForms
    Load Panel
    Set old = Panel
    Panel.Marker = 17
    Probe = forms.Count
    Unload Panel
    Probe = Probe & forms.Count
    Load Panel
    If old Is Panel Then Probe = Probe & "reused"
    Probe = Probe & forms.Count & Panel.Marker
    Unload Panel
    Probe = Probe & forms.Count
End Function"#,
        "Public Marker As Long\n",
        |session, backend, owning, _, _| {
            let source = make_object(Rc::new(World::default()), NodeKind::Sheet("Panel".into()));
            session.attach_document("Panel", &source).unwrap();
            assert_eq!(
                probe_form(session, owning),
                "10100",
                "{backend:?} owning={owning}"
            );
        },
    );
}

// A windowless form host. The host chooses when to notify VBA, including
// deferring modeless activation until its event pump runs (smc7, Excel 20625).
#[derive(Default)]
struct FormWindow {
    callbacks: RefCell<BTreeMap<String, EventCallback>>,
    pending: Cell<bool>,
    visible: Cell<bool>,
    closed: Cell<bool>,
    controls: Rc<World>,
    copies: RefCell<Vec<Rc<FormWindow>>>,
}

impl FormWindow {
    fn object(self: &Rc<Self>) -> HostObject {
        // SAFETY: the retained window supplies its identity and every service.
        unsafe {
            HostObject::new_with_services(
                IID_SHEET,
                vec![],
                self.clone(),
                Rc::as_ptr(self).cast(),
                self.clone(),
            )
        }
    }

    fn fire(&self, name: &str, args: &mut [api::Value]) {
        let callback = self.callbacks.borrow()[name].clone();
        callback(args).unwrap();
    }
}

impl HostObjectServices for FormWindow {
    fn new_user_form(&self) -> Result<HostObject, i32> {
        let copy = Rc::new(Self::default());
        self.copies.borrow_mut().push(copy.clone());
        Ok(copy.object())
    }

    fn user_form_visible(&self) -> bool {
        self.visible.get()
    }

    fn subscribe_event(
        &self,
        event: &EventDescriptor,
        callback: EventCallback,
    ) -> Result<EventSubscription, i32> {
        self.callbacks
            .borrow_mut()
            .insert(event.name.clone(), callback);
        Ok(EventSubscription::new(()))
    }

    fn invoke_dynamic(
        &self,
        call: &api::object::DynamicMemberCall,
        _: &mut [Variant],
        context: &mut api::TypedContext,
    ) -> Result<Variant, api::TypedFault> {
        if call.name.as_deref() == Some("Load") {
            self.closed.set(false);
            let callback = self.callbacks.borrow()["Initialize"].clone();
            api::with_native_call(context, || callback(&mut [])).map_err(|number| {
                api::TypedFault {
                    number,
                    description: "Initialize failed".into(),
                    source: None,
                    help_file: None,
                    help_context: None,
                }
            })?;
            return Ok(Variant::empty());
        }
        Ok(api::with_native_call(context, || {
            match call.name.as_deref() {
                Some("Unload") => {
                    let mut args = [0, 1].map(|n| api::Value::Variant(Variant::from_i16(n)));
                    self.fire("QueryClose", &mut args);
                    let api::Value::Variant(cancel) = &args[0] else {
                        panic!()
                    };
                    if cancel.as_i16().unwrap() != 0 {
                        return Variant::from_bool(false);
                    }
                    self.pending.set(false);
                    self.fire("Terminate", &mut []);
                    self.closed.set(true);
                    self.visible.set(false);
                    self.controls.cells.borrow_mut().clear();
                    Variant::empty()
                }
                _ => panic!("unexpected form call"),
            }
        }))
    }

    fn invoke_early(
        &self,
        call: &EarlyMemberCall<'_>,
        args: &mut [Variant],
        context: &mut api::TypedContext,
    ) -> Result<Variant, api::TypedFault> {
        match call.name {
            "Lookup" => {
                let key = args[0].as_bstr().unwrap().to_string();
                let control = make_object(self.controls.clone(), NodeKind::Item(key));
                return Ok(Variant::from_object_ref(control.object_ref()));
            }
            "Show" if self.closed.get() => {
                return Err(api::TypedFault {
                    number: -2147418105,
                    description: "Automation error".into(),
                    source: None,
                    help_file: None,
                    help_context: None,
                });
            }
            "Show" if args[0].as_i16() == Some(1) => api::with_native_call(context, || {
                self.fire("Activate", &mut []);
                let mut args = [0, 0].map(|n| api::Value::Variant(Variant::from_i16(n)));
                self.fire("QueryClose", &mut args);
                self.fire("Terminate", &mut []);
            }),
            "Show" => {
                self.visible.set(true);
                self.pending.set(true);
            }
            "Width" => api::with_native_call(context, || self.fire("Resize", &mut [])),
            _ => panic!("unexpected member {}", call.name),
        }
        Ok(Variant::empty())
    }
}

// frm1, Excel 20625. New and Add initialize immediately, in collection order.
// Each window exposes the same control names and keeps its own values.
#[test]
fn independent_user_forms() {
    with_form(
        r#"Option Explicit
Public Trace As String
Public Function Probe() As String
    Dim a As Panel, b As Panel, missing As Object
    Set a = New Panel
    Trace = Trace & UserForms.Count
    Set b = UserForms.Add("Panel")
    Trace = Trace & UserForms.Count
    If a Is b Then Trace = Trace & "same"
    If UserForms(0) Is a Then Trace = Trace & "a"
    If UserForms(1) Is b Then Trace = Trace & "b"
    a.Marker = "A"
    b.Marker = "B"
    a.Lookup("TextBox1").Value = "x"
    b.Lookup("TextBox1").Value = "y"
    Load a
    a.Show 0
    b.Show 0
    DoEvents
    a.Veto = True
    Unload a
    Trace = Trace & UserForms.Count
    Unload b
    Trace = Trace & UserForms.Count
    If UserForms(0) Is a Then Trace = Trace & "a"
    If b Is Nothing Then Trace = Trace & "lost"
    a.Veto = False
    Unload a
    On Error Resume Next
    b.Show 0
    Trace = Trace & "/" & Err.Number
    Err.Clear
    Trace = Trace & "/" & b.Lookup("TextBox1").Value & Err.Number
    Set missing = UserForms.Add("NoSuchForm")
    Probe = Trace & UserForms.Count & "/" & Err.Number
End Function"#,
        r#"Public Marker As String
Public Veto As Boolean
Private Sub UserForm_Initialize()
    Trace = Trace & "I"
End Sub
Private Sub UserForm_Activate()
    Trace = Trace & Marker & Me.Lookup("TextBox1").Value
End Sub
Private Sub UserForm_QueryClose(Cancel As Integer, CloseMode As Integer)
    Trace = Trace & "Q" & Marker & CloseMode
    If Veto Then Cancel = True
End Sub
Private Sub UserForm_Terminate()
    Trace = Trace & "T" & Marker
End Sub"#,
        |session, backend, owning, host, _| {
            let window = Rc::new(FormWindow::default());
            let source = window.object();
            *host.root.lock().unwrap() = Some(Variant::from_object_ref(source.object_ref()));
            session.register_user_form("Panel", &source).unwrap();
            assert_eq!(
                probe_form(session, owning),
                "I1I2abAxByQA12QB1TB1aQA1TA/-2147418105/00/424",
                "{backend:?} owning={owning}"
            );
        },
    );
}

#[test]
fn unload_me_keeps_a_copys_control_events_until_activate_returns() {
    with_form(
        r#"Public Trace As String
Public Function Probe() As String
    Dim a As Panel
    Set a = New Panel
    a.Show 0
    DoEvents
    Probe = Trace & UserForms.Count
End Function"#,
        r#"Private Sub UserForm_Initialize()
    Trace = Trace & "I"
End Sub
Private Sub UserForm_Activate()
    Trace = Trace & "A"
    Unload Me
    Me.Width = 300
    Trace = Trace & "!"
End Sub
Private Sub UserForm_QueryClose(Cancel As Integer, CloseMode As Integer)
    Trace = Trace & "Q"
End Sub
Private Sub UserForm_Resize()
    Trace = Trace & "R"
End Sub
Private Sub UserForm_Terminate()
    Trace = Trace & "T"
End Sub"#,
        |session, backend, owning, host, _| {
            let window = Rc::new(FormWindow::default());
            let source = window.object();
            *host.root.lock().unwrap() = Some(Variant::from_object_ref(source.object_ref()));
            session.register_user_form("Panel", &source).unwrap();
            assert_eq!(
                probe_form(session, owning),
                "IAQTR!0",
                "{backend:?} owning={owning}"
            );
        },
    );
}

#[test]
fn releasing_a_hidden_copy_terminates_without_queryclose_but_show_keeps_it_loaded() {
    with_form(
        r#"Public Trace As String
Private Sub OpenCopy()
    Dim f As Panel
    Set f = New Panel
    f.Show 0
End Sub
Public Function Probe() As String
    Dim a As Panel
    Set a = New Panel
    Set a = Nothing
    Trace = Trace & UserForms.Count
    OpenCopy
    Probe = Trace & UserForms.Count
End Function"#,
        r#"Private Sub UserForm_Initialize()
    Trace = Trace & "I"
End Sub
Private Sub UserForm_QueryClose(Cancel As Integer, CloseMode As Integer)
    Trace = Trace & "Q"
End Sub
Private Sub UserForm_Terminate()
    Trace = Trace & "T"
End Sub"#,
        |session, backend, owning, _, _| {
            let window = Rc::new(FormWindow::default());
            session
                .register_user_form("Panel", &window.object())
                .unwrap();
            assert_eq!(
                probe_form(session, owning),
                "IT0I1",
                "{backend:?} owning={owning}"
            );
        },
    );
}

/// Its own WithEvents variables do not keep a form that was never shown (Excel 16.0.20625).
#[test]
fn a_hidden_copy_that_watches_something_terminates_with_its_last_reference() {
    with_form(
        r#"Public Trace As String
Public Function Probe(ByVal doc As AlphaLib.SheetDoc) As String
    Dim a As Panel, b As Panel, c As Panel
    Set a = New Panel
    Set a.Page = doc
    Set a = Nothing
    Trace = Trace & UserForms.Count & " "
    Set b = New Panel
    Set c = New Panel
    Set b.Other = c
    Set b = Nothing
    Probe = Trace & UserForms.Count
End Function"#,
        r#"Public WithEvents Page As AlphaLib.SheetDoc
Public WithEvents Other As Panel
Public Event Rang()
Private Sub Page_Changed(ByVal Target As AlphaLib.Item)
    Trace = Trace & "P"
End Sub
Private Sub Other_Rang()
    Trace = Trace & "R"
End Sub
Private Sub UserForm_Initialize()
    Trace = Trace & "I"
End Sub
Private Sub UserForm_Terminate()
    Trace = Trace & "T"
End Sub"#,
        |session, backend, typed, _, _| {
            let window = Rc::new(FormWindow::default());
            (session.register_user_form("Panel", &window.object())).unwrap();
            let doc = make_object(Rc::new(World::default()), NodeKind::Sheet("Main".into()));
            let probe = (session.bind("Api", "Probe", ProcedureKind::Function)).unwrap();
            let text = if typed {
                let mut context = api::TypedContext {
                    remaining_blocks: 10_000,
                };
                let arguments = [api::ValueSlot::Object(doc.argument())];
                match session.call_values(&probe, &arguments, &mut context) {
                    Ok(api::Value::String(text)) => text.to_string(),
                    other => panic!("{backend:?}: {other:?}"),
                }
            } else {
                let arguments = [Variant::from_object_ref(doc.object_ref())];
                let value = session.call_bound(&probe, &arguments, 10_000).unwrap();
                value.as_bstr().unwrap().to_string()
            };
            assert_eq!(text, "IT0 IIT1", "{backend:?} typed={typed}");
        },
    );
}

#[test]
fn host_close_targets_only_the_supplied_copy_without_a_terminate_handler() {
    with_form(
        r#"Public Trace As String
Public a As Panel
Public Function Probe() As String
    If a Is Nothing Then
        Load Panel
        Set a = New Panel
    End If
    Probe = Trace & UserForms.Count
End Function"#,
        r#"Private Sub UserForm_Initialize()
    Trace = Trace & "I"
End Sub
Private Sub UserForm_Deactivate()
    Trace = Trace & "D"
End Sub"#,
        |session, backend, owning, _, _| {
            let window = Rc::new(FormWindow::default());
            session
                .register_user_form("Panel", &window.object())
                .unwrap();
            assert_eq!(probe_form(session, owning), "II2");
            let copy = window.copies.borrow()[0].clone();
            session.user_form_closed("Panel", &copy.object()).unwrap();
            copy.fire("Deactivate", &mut []);
            window.fire("Deactivate", &mut []);
            assert_eq!(
                probe_form(session, owning),
                "IID1",
                "{backend:?} owning={owning}"
            );
            session.detach_document("Panel").unwrap();
            assert_eq!(probe_form(session, owning), "IID0");
        },
    );
}

#[test]
fn form_handlers_run_on_the_active_call_and_cancel_close_by_ref() {
    with_form(
        r#"Option Explicit
Public Trace As String
Public Veto As Boolean
Public CloseOnActivate As Boolean
Public Function Probe() As String
    CloseOnActivate = False
    Trace = CStr(UserForms.Count)
    Load Panel
    Load Panel
    Panel.Show 0
    Trace = Trace & "/"
    VBA.Interaction.DoEvents
    Panel.Width = 300
    Veto = True
    Unload Panel
    Trace = Trace & UserForms.Count
    Veto = False
    Unload Panel
    Trace = Trace & UserForms.Count
    Panel.Show 0
    Unload Panel
    DoEvents
    Trace = Trace & UserForms.Count
    Panel.Show 1
    Trace = Trace & UserForms.Count
    CloseOnActivate = True
    Panel.Show 0
    DoEvents
    Probe = Trace & UserForms.Count
End Function"#,
        r#"Private Sub UserForm_Initialize()
    Trace = Trace & "I"
End Sub
Private Sub UserForm_Activate()
    Trace = Trace & "A"
    If CloseOnActivate Then
        Unload Me
        Me.Width = 300
        Trace = Trace & "!"
    End If
End Sub
Private Sub UserForm_QueryClose(Cancel As Integer, CloseMode As Integer)
    Trace = Trace & "Q" & CloseMode
    If Veto Then Cancel = True
End Sub
Private Sub UserForm_Deactivate()
    Trace = Trace & "D"
End Sub
Private Sub UserForm_Resize()
    Trace = Trace & "R"
End Sub
Private Sub UserForm_Terminate()
    Trace = Trace & "T"
End Sub"#,
        |session, backend, owning, host, module| {
            let window = Rc::new(FormWindow::default());
            let source = window.object();
            *host.root.lock().unwrap() = Some(Variant::from_object_ref(source.object_ref()));
            session.register_user_form("Panel", &source).unwrap();
            let check = |session: &calcvba_host::OwnedSession| {
                assert_eq!(
                    probe_form(session, owning),
                    concat!(
                        "0I/AR",    // Load once, Show returns, DoEvents activates, Width resizes.
                        "Q11",      // Cancel keeps Count at 1.
                        "Q1T0",     // Unload closes it.
                        "IQ1T0",    // Unload before the pump skips Activate.
                        "IAQ0T0",   // Modal close box.
                        "IAQ1TR!0"  // Unload Me returns into Activate, where Me still answers.
                    ),
                    "{backend:?} owning={owning}"
                );
            };
            check(session);
            session.reset().unwrap();
            check(session);
            session.reload(module.clone()).unwrap();
            check(session);
        },
    );
}

#[test]
fn failed_form_initialization_removes_the_half_loaded_instance() {
    with_form(
        r#"Public Sub OpenForm()
    Load Panel
End Sub
Public Function Probe() As String
    Probe = CStr(UserForms.Count)
End Function"#,
        "Private Sub UserForm_Initialize()\n    Err.Raise 1234\nEnd Sub\n",
        |session, backend, owning, _, _| {
            let window = Rc::new(FormWindow::default());
            let source = window.object();
            session.register_user_form("Panel", &source).unwrap();
            let open = session.bind("Api", "OpenForm", ProcedureKind::Sub).unwrap();
            let error = if owning {
                session
                    .bind_values(&open, &[], api::ValueType::Void)
                    .unwrap();
                let mut context = api::TypedContext {
                    remaining_blocks: 10_000,
                };
                let error = session.call_values(&open, &[], &mut context).unwrap_err();
                assert!(
                    !api::has_unhandled_event_fault(&context),
                    "{backend:?}: a later run at the same address would stop"
                );
                error
            } else {
                session.call_bound(&open, &[], 10_000).unwrap_err()
            };
            assert!(
                matches!(error, calcvba_host::Error::Runtime { number: 1234, .. }),
                "{backend:?} owning={owning} {error:?}"
            );
            assert_eq!(
                probe_form(session, owning),
                "0",
                "{backend:?} owning={owning}"
            );
        },
    );
}

#[test]
fn closing_without_a_terminate_handler_retires_the_form_and_its_callbacks() {
    with_form(
        r#"Public Trace As String
Public Function Probe() As String
    Probe = Trace & UserForms.Count
End Function"#,
        "Private Sub UserForm_Deactivate()\n    Trace = Trace & \"D\"\nEnd Sub\n",
        |session, backend, owning, _, _| {
            let window = Rc::new(FormWindow::default());
            let source = window.object();
            session.attach_document("Panel", &source).unwrap();
            let old = window.callbacks.borrow()["Deactivate"].clone();
            old(&mut []).unwrap();
            assert_eq!(probe_form(session, owning), "D1");
            // The host closed the window without a VBA Unload statement.
            session.user_form_closed("Panel", &source).unwrap();
            old(&mut []).unwrap();
            assert_eq!(
                probe_form(session, owning),
                "D0",
                "{backend:?} owning={owning}"
            );
            session.attach_document("Panel", &source).unwrap();
            old(&mut []).unwrap();
            window.fire("Deactivate", &mut []);
            assert_eq!(probe_form(session, owning), "DD1");
        },
    );
}

/// DNA Calc bug dc-x5o1d, as its host failed: YahooFinance.xlam opened its DAO database with an
/// unqualified `OpenDatabase`. First the host handed the application object's CLSID to
/// `CreateObject` as a ProgID (429); with that mended, a chained member went out late bound and
/// the host refused it. Each time the program's own error did not say which. The record does.
#[test]
fn the_record_alone_explains_a_failed_application_object_and_a_refused_late_call() {
    use calcvba_hal::outside::{OutsideRequest, SourceBinding, route};

    struct RefusingHost {
        inner: TestHost,
        /// Whether the application object can be had.
        opens: bool,
    }
    impl HostServices for RefusingHost {
        fn profile(&self) -> HalProfileId {
            self.inner.profile()
        }
        fn descriptor(&self) -> HalDescriptor {
            self.inner.descriptor()
        }
        fn policy(&self) -> &HostPolicy {
            self.inner.policy()
        }
        fn console(&self) -> &dyn ConsoleHal {
            self.inner.console()
        }
        fn ui(&self) -> &dyn UiInteractionHal {
            self.inner.ui()
        }
        fn events(&self) -> &dyn EventPumpHal {
            self.inner.events()
        }
        fn fs(&self) -> &dyn FileSystemHal {
            self.inner.fs()
        }
        fn process(&self) -> &dyn ProcessEnvHal {
            self.inner.process()
        }
        fn com(&self) -> &dyn ComHal {
            self
        }
        fn time_locale(&self) -> &dyn TimeLocaleHal {
            self.inner.time_locale()
        }
        fn dynlink(&self) -> &dyn DynamicLinkHal {
            self.inner.dynlink()
        }
        fn diag(&self) -> &dyn DiagnosticsHal {
            self.inner.diag()
        }
        fn typed_route_takes_outside_objects(&self) -> bool {
            false
        }
    }
    fn fault(number: i32, text: &str) -> calcvba_hal::error::HalError {
        calcvba_hal::error::HalError::adapter_fault(
            HalProfileId::Null,
            CapabilityId::ComActivationDispatch,
            "fixture",
            text,
        )
        .with_host_error_code(number)
    }
    impl ComHal for RefusingHost {
        fn app_object_variant(&self, class: Variant) -> HalResult<Variant> {
            if self.opens {
                return self.inner.app_object_variant(class);
            }
            // What the system answers to CLSIDFromProgID("{…}").
            route::note_route(route::Route::SystemCom);
            route::note_server(route::ServerAnswer {
                hresult: Some(0x8004_01F3_u32 as i32),
                ..Default::default()
            });
            Err(fault(429, "CLSIDFromProgID failed with HRESULT 0x800401F3"))
        }
        fn invoke_early_bound_object(
            &self,
            object: &ObjectRef,
            member: &TypeLibMemberMetadata,
            args: &[calcvba_com::call::ComArg<'_>],
        ) -> HalResult<Variant> {
            route::note_route(route::Route::Vtable);
            use calcvba_com::call::ComArgValue;
            let object = HostObject::from_object_ref(object)
                .ok_or_else(|| fault(438, "not a test object"))?;
            let mut values = args
                .iter()
                .map(|arg| match arg.value {
                    ComArgValue::Value(value) | ComArgValue::ByValOverride(value) => value.clone(),
                    ComArgValue::Reference(reference) => reference.clone(),
                    ComArgValue::Missing => Variant::empty(),
                })
                .collect::<Vec<_>>();
            let call = EarlyMemberCall {
                interface: object.header().iid,
                member_id: member.token,
                vtable_slot: member.vtable_slot,
                name: &member.name,
                kind: match member.invoke_kind {
                    K::PropertyGet => DynamicMemberKind::Get,
                    K::Method => DynamicMemberKind::Method,
                    K::PropertyPut => DynamicMemberKind::Let,
                    K::PropertyPutRef => DynamicMemberKind::Set,
                },
                arguments: &[],
            };
            object
                .invoke_early(
                    &call,
                    &mut values,
                    &mut api::TypedContext {
                        remaining_blocks: u64::MAX,
                    },
                )
                .map_err(|f| fault(f.number, &f.description))
        }
        fn invoke_object(
            &self,
            _: &ObjectRef,
            _: calcvba_com::call::ComMember<'_>,
            _: calcvba_com::call::ComCallKind,
            _: &[calcvba_com::call::ComArg<'_>],
        ) -> HalResult<Variant> {
            route::note_decider(route::Decider::Host);
            Err(fault(5, "a late-bound COM call"))
        }
        fn describe_object(
            &self,
            object: ObjectRef,
        ) -> HalResult<Option<calcvba_com::ComObjectDescriptor>> {
            self.inner.describe_object(object)
        }
        fn object_type_name(&self, _: ObjectRef) -> HalResult<Option<String>> {
            Ok(Some("Item".into()))
        }
        fn subscribe_event(
            &self,
            object: ObjectRef,
            event: calcvba_com::ComMemberToken,
        ) -> HalResult<calcvba_com::ComSubscriptionToken> {
            self.inner.subscribe_event(object, event)
        }
        fn poll_event_callback(&self) -> HalResult<Option<calcvba_com::ComCallbackPayload>> {
            Ok(None)
        }
        fn event_callback_subscription(
            &self,
            callback: calcvba_com::ComCallbackToken,
        ) -> HalResult<calcvba_com::ComSubscriptionToken> {
            self.inner.event_callback_subscription(callback)
        }
        fn event_callback_arity(
            &self,
            callback: calcvba_com::ComCallbackToken,
        ) -> HalResult<usize> {
            self.inner.event_callback_arity(callback)
        }
        fn resolve_typelib_reference(
            &self,
            request: &TypeLibResolveRequest,
        ) -> HalResult<TypeLibResolvedIdentity> {
            self.inner.resolve_typelib_reference(request)
        }
        fn load_typelib_metadata(
            &self,
            identity: &TypeLibResolvedIdentity,
        ) -> HalResult<TypeLibMetadataBlob> {
            self.inner.load_typelib_metadata(identity)
        }
        fn invalidate_typelib_cache(
            &self,
            scope: calcvba_com::TypeLibCacheScope,
            name: Option<&str>,
        ) -> HalResult<Variant> {
            self.inner.invalidate_typelib_cache(scope, name)
        }
    }

    let mut project = api::Project::module(
        "Db",
        "Public Sub Go()\n    Dim master As AlphaLib.Item\n    Set master = Lookup(\"A1\")\n    \
         Dim late As Object\n    Set late = master\n    late.Name = 1\nEnd Sub\n\
         Public Function Seven() As Long\n    Seven = 7\nEnd Function\n",
    );
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];
    let mut explained = Vec::new();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        for opens in [false, true] {
            let world = Rc::new(World::default());
            world.outside.set(true);
            world
                .cells
                .borrow_mut()
                .insert("A1".into(), Variant::from_i32(42));
            let root = make_object(world, NodeKind::Root);
            let policy = calcvba_hal::PolicyHost::full(Arc::new(RefusingHost {
                inner: TestHost {
                    base: HostBuilder::new().build(),
                    root: std::sync::Mutex::new(Some(Variant::from_object_ref(root.object_ref()))),
                },
                opens,
            }));
            let log = policy.audit();
            let session = Provider::with_host(policy.into_host())
                .with_type_libraries(Rc::new(TwoLibResolver))
                .compile(&project)
                .unwrap()
                .into_session(backend)
                .unwrap();
            let go = session.bind("Db", "Go", ProcedureKind::Sub).unwrap();
            // The host keeps a project that uses outside objects off the typed route.
            let seven = session
                .bind("Db", "Seven", ProcedureKind::Function)
                .unwrap();
            assert!(matches!(
                session.bind_values(&seven, &[], api::ValueType::Long),
                Err(calcvba_host::Error::UnsupportedSignature(_))
            ));
            let result = session.call_bound(&seven, &[], 1_000).unwrap();
            assert_eq!(result.as_i32(), Some(7));
            session.call_bound(&go, &[], 100_000).unwrap_err();
            let failure = log.last_failure().expect("the failure is recorded");
            let location = failure.location.as_ref().expect("a source location");
            assert_eq!(location.module, "Db", "{backend:?}");
            if opens {
                assert_eq!(location.line, 6, "{backend:?}");
                assert_eq!(failure.request, OutsideRequest::Call);
                assert_eq!(failure.class.as_deref(), Some("Item"));
                assert_eq!(failure.member.as_deref(), Some("Name"));
                assert_eq!(failure.binding, Some(SourceBinding::Late));
                assert_eq!(failure.decided_by, route::Decider::Host);
                assert_eq!(failure.route, None);
            } else {
                assert_eq!(location.line, 3, "{backend:?}");
                assert_eq!(failure.request, OutsideRequest::ApplicationObject);
                assert_eq!(failure.class.as_deref(), Some(ROOT_CLSID));
                assert_eq!(failure.decided_by, route::Decider::Server);
                assert_eq!(
                    failure.server.as_ref().and_then(|server| server.hresult),
                    Some(0x8004_01F3_u32 as i32)
                );
                assert_eq!(failure.error.as_ref().map(|error| error.number), Some(429));
            }
            explained.push((opens, failure));
        }
    }
    for (index, (opens, failure)) in explained.iter().enumerate().skip(2) {
        assert_eq!(
            (opens, failure),
            (&explained[index - 2].0, &explained[index - 2].1)
        );
    }
}

/// A synchronous host member can enter a second project on the caller's
/// budget. Work done in the first callback must be charged before the next.
#[test]
fn dynamic_host_calls_lend_the_run_budget_to_typed_callbacks() {
    use api::RuntimeProvider;

    struct Callback {
        remaining: RefCell<Vec<u64>>,
    }
    impl HostObjectServices for Callback {
        fn invoke_early(
            &self,
            _: &EarlyMemberCall<'_>,
            _: &mut [Variant],
            _: &mut api::TypedContext,
        ) -> Result<Variant, api::TypedFault> {
            let remaining = api::with_native_callback_context(|context| {
                let left = context.remaining_blocks;
                for _ in 0..100 {
                    context.step().unwrap();
                }
                left
            });
            self.remaining
                .borrow_mut()
                .push(remaining.unwrap_or_default());
            Ok(Variant::empty())
        }
        fn enumerator(
            &self,
            context: &mut api::TypedContext,
        ) -> Result<api::object::HostEnumerator, i32> {
            self.remaining.borrow_mut().push(context.remaining_blocks);
            let mut items = 0..1;
            Ok(api::object::HostEnumerator::new(move |context| {
                assert!(context.remaining_blocks < 1000);
                Ok(items.next().map(api::Value::Long))
            }))
        }
    }

    let mut project = api::Project::module(
        "Api",
        "Public Sub Probe(ByVal app As AlphaLib.Root)\napp.Run \"One\"\napp.Run \"Two\"\nDim item As Variant\nFor Each item In app\nNext\nEnd Sub",
    );
    project
        .references
        .push(api::TypeLibraryReference::named("AlphaLib"));
    let provider = Provider::with_host(Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: std::sync::Mutex::new(None),
    }))
    .with_type_libraries(Rc::new(TwoLibResolver));
    for backend in [api::Backend::Interpreter, api::Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != api::Backend::Jit || cfg!(feature = "jit"))
    {
        let session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        let probe = session
            .bind("Api", "Probe", api::ProcedureKind::Sub)
            .unwrap();
        let callback = Rc::new(Callback {
            remaining: RefCell::default(),
        });
        // SAFETY: the payload and services retain this same Rc identity.
        let app = unsafe {
            HostObject::new_with_services(
                IID_ROOT,
                vec![],
                callback.clone(),
                Rc::as_ptr(&callback).cast(),
                callback.clone(),
            )
        };
        session
            .call_bound(&probe, &[Variant::from_object_ref(app.object_ref())], 1000)
            .unwrap();
        let remaining = callback.remaining.borrow();
        assert_eq!(remaining.len(), 3);
        assert!(
            remaining[0] < 1000
                && remaining[2] > 0
                && remaining[1] + 100 <= remaining[0]
                && remaining[2] + 100 <= remaining[1],
            "{backend:?} remaining {remaining:?}"
        );
        assert!(matches!(
            api::with_native_callback_context(|_| ()),
            Err(api::Error::Reentry)
        ));
    }
}

/// An object that answers for itself is never asked for through the host's `ComHal` (`TestHost`
/// refuses there), whichever way the program reaches it: on the typed and the general route of both
/// backends, late and early.
#[test]
fn an_object_with_services_answers_for_itself_on_every_route() {
    const API: &str = r#"
Private kept As Watcher
Public Function Late(ByVal thing As Object) As String
    Dim n As Long, total As Long, each_ As Variant
    n = 4
    Late = TypeName(thing) & " " & VarType(thing) & " " & thing.Bump(n) & " " & n & " " & (thing + 1)
    For Each each_ In thing
        total = total + each_
    Next
    Late = Late & " " & total
    Dim title As String
    title = "old"
    thing.Rename title
    Late = Late & " " & title
    On Error Resume Next
    thing.Refuse
    Late = Late & " " & Err.Number & " " & Err.Source & " " & Err.Description
End Function
Public Function Early(ByVal thing As AlphaLib.Item) As String
    Dim n As Long, out As Long, text As Variant, total As Long, each_ As Variant
    n = 4
    out = 3
    text = "3"
    Early = thing.Bump(n) & " " & n & " " & thing.NamedMix(Flag:=True, OutN:=out, Id:=7) & " " & out
    Early = Early & " " & thing.Combine5(1, 2, text, 4, 5) & " " & thing.Format(Fourth:=True)
    thing.Value = 8
    Early = Early & " " & thing.Value
    thing.Panel.Content.Text = "kept"
    Early = Early & " " & thing.Panel.Content.Text
    For Each each_ In thing
        total = total + each_
    Next
    Early = Early & " " & total & " " & (TypeOf thing Is AlphaLib.Item)
End Function
Public Function Listen(ByVal doc As AlphaLib.SheetDoc) As String
    Dim held As Watcher
    Set held = New Watcher
    Set held.Source = doc
    doc.Lookup("B1").Value = 1
    Listen = held.Heard & " " & (held.Source Is doc)
    Set held.Source = Nothing
    doc.Lookup("B1").Value = 2
    Listen = Listen & " " & held.Heard & " " & (held.Source Is Nothing)
    Set held.Source = doc
    Set held = Nothing
    Listen = Listen & " " & doc.Lookup("gone").Value
    doc.Lookup("B1").Value = 3
    Listen = Listen & " " & doc.Lookup("gone").Value
End Function
Public Function Keep(ByVal doc As AlphaLib.SheetDoc) As String
    Set kept = New Watcher
    Set kept.Source = doc
End Function
Public Function Write_(ByVal doc As AlphaLib.SheetDoc) As String
    On Error Resume Next
    doc.Lookup("fail").Value = 1
    Write_ = "went on"
End Function
Public Function Spin(ByVal doc As AlphaLib.SheetDoc) As String
    doc.Lookup("spin").Value = 1
    Spin = "went on"
End Function
Public Function Dies(ByVal doc As AlphaLib.SheetDoc) As String
    Dim held As Mortal
    Set held = New Mortal
    Set held.Source = doc
    Set held = Nothing
    Dies = doc.Lookup("last").Value
    Dies = Dies & " went on"
End Function
Public Function DiesOfBoth(ByVal doc As AlphaLib.SheetDoc) As String
    Dim held As Both, bell As Bell
    Set bell = New Bell
    Set held = New Both
    Set held.Source = doc
    Set held.Rung = bell
    Set held = Nothing
    DiesOfBoth = doc.Lookup("both").Value
    bell.Ring
    DiesOfBoth = DiesOfBoth & " " & doc.Lookup("both").Value
End Function
Public Function Break(ByVal doc As AlphaLib.SheetDoc) As String
    Dim held As Watcher
    On Error Resume Next
    Set held = New Watcher
    Set held.Source = doc
    doc.Lookup("fail").Value = 1
    Break = "went on"
End Function
"#;
    const WATCHER: &str = r#"
Public WithEvents Source As AlphaLib.SheetDoc
Public Heard As Long
Private Sub Source_Changed(ByVal Target As AlphaLib.Item)
    Heard = Heard + 1
    If Target.Format = "fail" Then Err.Raise 5
    Do While Target.Format = "spin"
    Loop
End Sub
Private Sub Class_Terminate()
    If Not Source Is Nothing Then Source.Lookup("gone").Value = Heard
End Sub
"#;
    const MORTAL: &str = r#"
Public WithEvents Source As AlphaLib.SheetDoc
Private Sub Source_Changed(ByVal Target As AlphaLib.Item)
    If Target.Format = "fail" Then Err.Raise 5
End Sub
Private Sub Class_Terminate()
    Source.Lookup("last").Value = 7
    Source.Lookup("fail").Value = 1
    Source.Lookup("last").Value = 8
End Sub
"#;
    const BELL: &str = "Public Event Rang()\nPublic Sub Ring()\nRaiseEvent Rang\nEnd Sub\n";
    const BOTH: &str = r#"
Public WithEvents Source As AlphaLib.SheetDoc
Public WithEvents Rung As Bell
Private Sub Rung_Rang()
    Source.Lookup("both").Value = 2
End Sub
Private Sub Class_Terminate()
    Source.Lookup("both").Value = 1
End Sub
"#;
    let mut project = api::Project::module("Api", API);
    for (name, source) in [
        ("Watcher", WATCHER),
        ("Mortal", MORTAL),
        ("Bell", BELL),
        ("Both", BOTH),
    ] {
        project.modules.push(api::SourceModule {
            name: name.into(),
            source: source.into(),
        });
    }
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];
    let host = Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: Default::default(),
    });
    let module = Provider::with_host(host)
        .with_type_libraries(Rc::new(TwoLibResolver))
        .with_class_modules(["Watcher", "Mortal", "Bell", "Both"].map(Into::into).into())
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        for typed in [true, false] {
            let place = format!("{backend:?}, typed {typed}");
            let session = module.clone().into_session(backend).unwrap();
            let world = Rc::new(World::default());
            world.raise_on_write.set(true);
            (world.cells.borrow_mut()).insert("A1".into(), Variant::from_i32(42));
            let call_in = |session: &calcvba_host::OwnedSession, name: &str, kind: NodeKind| {
                let object = make_object(world.clone(), kind);
                let bound = session.bind("Api", name, ProcedureKind::Function).unwrap();
                if !typed {
                    let argument = Variant::from_object_ref(object.object_ref());
                    let result = session.call_bound(&bound, &[argument], 100_000);
                    return result.map(|value| value.as_bstr().unwrap().to_string());
                }
                let mut budget = api::TypedContext {
                    remaining_blocks: 100_000,
                };
                let arguments = [api::ValueSlot::Object(object.argument())];
                (session.call_values(&bound, &arguments, &mut budget)).map(|value| match value {
                    api::Value::String(text) => text.to_string(),
                    other => panic!("{place}: {other:?}"),
                })
            };
            let call = |name: &str, kind: NodeKind| call_in(&session, name, kind);
            assert_eq!(
                call("Late", NodeKind::Item("A1".into())).unwrap(),
                "Item 3 8 9 43 60 new 1004 AlphaLib The item refuses.",
                "{place}"
            );
            assert_eq!(
                call("Early", NodeKind::Item("A1".into())).unwrap(),
                "8 9 7:true 13 15 [EXT]A1 8 kept 60 True",
                "{place}"
            );
            assert_eq!(
                call("Listen", NodeKind::Sheet("Main".into())).unwrap(),
                // The subscription alone does not keep the watcher: it goes, and hears no more,
                // when its variable does. Its Class_Terminate still reads its source.
                "1 True 1 True 1 1",
                "{place}"
            );
            // An error in Class_Terminate ends only that, also when an event handler left it.
            assert_eq!(
                call("Dies", NodeKind::Sheet("Main".into())).as_deref().ok(),
                Some("7 went on"),
                "{place}"
            );
            // So does a watcher of the library and of a class of the project (Excel 16.0.20625). A
            // class that raises events runs on the general route only.
            if !typed {
                let answer = call("DiesOfBoth", NodeKind::Sheet("Main".into()));
                assert_eq!(answer.unwrap(), "1 1", "{place}");
            }
            // An error the handler leaves ends the macro, past its On Error Resume Next.
            assert!(
                matches!(
                    call("Break", NodeKind::Sheet("Main".into())),
                    Err(calcvba_host::Error::Runtime { number: 5, .. })
                ),
                "{place}"
            );
            // Also an error of another project's handler, and again the next time.
            let other = module.clone().into_session(backend).unwrap();
            call_in(&other, "Keep", NodeKind::Sheet("Main".into())).unwrap();
            for _ in 0..2 {
                assert!(
                    matches!(
                        call("Write_", NodeKind::Sheet("Main".into())),
                        Err(calcvba_host::Error::Runtime { number: 5, .. })
                    ),
                    "{place}"
                );
            }
            // Another project's handler runs on the caller's step budget.
            assert!(
                matches!(
                    call("Spin", NodeKind::Sheet("Main".into())),
                    Err(calcvba_host::Error::BudgetExceeded)
                ),
                "{place}"
            );
        }
    }
}

/// `Is` asks the library whether two of its wrappers are one object, and two interfaces of one
/// object are that object, on the typed and the general route of both backends.
#[test]
fn is_compares_the_objects_behind_the_wrappers() {
    let project = api::Project::module(
        "Api",
        r#"
Public Function Same(ByVal left As Object, ByVal right As Object) As String
    Dim one As Variant, two As Object, none As Object
    Set one = left
    Set two = right
    Same = (left Is right) & " " & (two Is one) & " " & (one Is left) & " " & (left Is none)
End Function
Public Function OverNothing(ByVal thing As Object, ByVal other As Object) As String
    Dim o As Object, c As Collection, z As Variant, item As Variant
    Set z = Nothing
    On Error Resume Next
    For Each item In o: Next
    OverNothing = Err.Number: Err.Clear
    For Each item In c: Next
    OverNothing = OverNothing & " " & Err.Number: Err.Clear
    For Each item In z: Next
    OverNothing = OverNothing & " " & Err.Number: Err.Clear
    z = Empty
    For Each item In z: Next
    OverNothing = OverNothing & " " & Err.Number
End Function
"#,
    );
    let world = Rc::new(World::default());
    let sheet = |name: &str| make_object(world.clone(), NodeKind::Sheet(name.into()));
    let item = || make_object(world.clone(), NodeKind::Item("A1".into()));
    let node = Rc::new(Node {
        world: world.clone(),
        kind: NodeKind::Item("A1".into()),
    });
    // SAFETY: `node` is retained by both payload and services for each view's lifetime.
    let view = |iid| unsafe {
        let identity = Rc::as_ptr(&node).cast();
        HostObject::new_with_services(iid, vec![], node.clone(), identity, node.clone())
    };
    let one = item();
    let pairs = [
        ("one sheet twice", sheet("Main"), sheet("Main"), true),
        ("two sheets", sheet("Main"), sheet("Other"), false),
        ("one item twice", item(), item(), false),
        ("a sheet and an item", sheet("A1"), item(), false),
        ("a copied reference", one.clone(), one, true),
        ("two interfaces", view(IID_ITEM), view(IID_PANEL), true),
    ];
    let mut wrong = Vec::new();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        let module = Provider::default().compile(&project).unwrap();
        for typed in [true, false] {
            let session = module.clone().into_session(backend).unwrap();
            let call = |name: &str, left: &HostObject, right: &HostObject| {
                let bound = session.bind("Api", name, ProcedureKind::Function).unwrap();
                if !typed {
                    let arguments = [left, right].map(|o| Variant::from_object_ref(o.object_ref()));
                    let value = session.call_bound(&bound, &arguments, 10_000).unwrap();
                    return value.as_bstr().unwrap().to_string();
                }
                let mut budget = api::TypedContext {
                    remaining_blocks: 10_000,
                };
                let arguments = [left, right].map(|o| api::ValueSlot::Object(o.argument()));
                match session
                    .call_values(&bound, &arguments, &mut budget)
                    .unwrap()
                {
                    api::Value::String(text) => text.to_string(),
                    other => panic!("{other:?}"),
                }
            };
            let mut check = |what: &str, answer: String, expected: &str| {
                if answer != expected {
                    wrong.push(format!("{backend:?}, typed {typed}, {what}: {answer}"));
                }
            };
            for (what, left, right, same) in &pairs {
                let same = if *same { "True True" } else { "False False" };
                check(
                    what,
                    call("Same", left, right),
                    &format!("{same} True False"),
                );
            }
            // Excel 16.0.20625 (conformance/excel-measurements/object-assignment).
            let over = call("OverNothing", &pairs[0].1, &pairs[0].2);
            check("For Each over Nothing", over, "424 424 424 13");
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A Dictionary finds a key that is an object by that object, not by the text it holds (Excel
/// 16.0.20625, dc-2b973).
#[test]
fn an_object_is_a_dictionary_key_as_itself() {
    let project = api::Project::module(
        "Api",
        r#"
Public Function AsKey(ByVal one As Object, ByVal other As Object) As String
    Dim d As Object
    Set d = CreateObject("Scripting.Dictionary")
    d.Add one, "object"
    AsKey = d.Exists(one) & " " & d.Exists(other) & " " & d.Exists("same")
    d.Add "same", "text"
    AsKey = AsKey & " " & d.Exists(one) & " " & d.Exists(other) & " " & d.Count
End Function
"#,
    );
    let module = Provider::default().compile(&project).unwrap();
    let world = Rc::new(World::default());
    (world.cells.borrow_mut()).insert("A1".into(), Variant::from_string("same"));
    let object = |kind| Variant::from_object_ref(make_object(world.clone(), kind).object_ref());
    let sheet = || object(NodeKind::Sheet("Main".into()));
    let item = || object(NodeKind::Item("A1".into()));
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        let session = module.clone().into_session(backend).unwrap();
        let bound = (session.bind("Api", "AsKey", ProcedureKind::Function)).unwrap();
        let answers = [[sheet(), sheet()], [item(), item()]].map(|arguments| {
            let value = session.call_bound(&bound, &arguments, 100_000).unwrap();
            value.as_bstr().unwrap().to_string()
        });
        assert_eq!(
            answers,
            [
                "True True False True True 2",
                "True False False True False 2"
            ],
            "{backend:?}"
        );
    }
}

/// `ThisWorkbook` passed ByRef As Workbook is the variable that holds the workbook: once the
/// procedure sets its parameter to Nothing, the module's name holds nothing, in the next run too
/// (Excel 16.0.20625, dc-1m71t).
#[test]
fn a_document_passed_byref_is_the_callers_variable() {
    let mut project = api::Project::module(
        "Api",
        r#"
Private Sub Look(sheet As AlphaLib.SheetDoc)
End Sub
Private Sub Forget(sheet As SheetDoc)
    Set sheet = Nothing
End Sub
Public Function Use() As String
    Look Doc1
    Use = Doc1.Name
End Function
Public Function Clear() As String
    Forget Doc1
    On Error Resume Next
    Clear = Doc1.Name
    Clear = Clear & Err.Number
End Function
Public Function After() As String
    On Error Resume Next
    After = Doc1.Name
    After = After & Err.Number
End Function
"#,
    );
    project.modules.push(api::SourceModule {
        name: "Doc1".into(),
        source: String::new(),
    });
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];
    let host = Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: Default::default(),
    });
    let module = Provider::with_host(host)
        .with_type_libraries(Rc::new(TwoLibResolver))
        .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        for typed in [true, false] {
            let session = module.clone().into_session(backend).unwrap();
            let world = Rc::new(World::default());
            let sheet = make_object(world, NodeKind::Sheet("Main".into()));
            session.attach_document("Doc1", &sheet).unwrap();
            for (name, expected) in [("Use", "Main"), ("Clear", "91"), ("After", "91")] {
                let bound = session.bind("Api", name, ProcedureKind::Function).unwrap();
                let value = if typed {
                    let mut budget = api::TypedContext {
                        remaining_blocks: 100_000,
                    };
                    session
                        .call_values(&bound, &[], &mut budget)
                        .unwrap()
                        .into()
                } else {
                    session.call_bound(&bound, &[], 100_000).unwrap()
                };
                let place = format!("{name} {backend:?}, typed {typed}");
                assert_eq!(value.as_bstr().unwrap().as_str(), expected, "{place}");
            }
        }
    }
}

/// A document module's own `Event` reaches a WithEvents variable of its type through the project,
/// not through the host object behind it, which has no such event.
#[test]
fn an_event_a_document_module_declares_reaches_its_watcher() {
    let mut project = api::Project::module(
        "Api",
        r#"
Public Function Hear() As String
    Dim held As Watcher
    Set held = New Watcher
    Set held.Page = Doc1
    Doc1.Move 3
    Doc1.Move 4
    Hear = held.Heard & " " & (held.Page Is Doc1)
    Set held.Page = Nothing
    Doc1.Move 5
    Hear = Hear & " " & held.Heard
End Function
"#,
    );
    for (name, source) in [
        (
            "Doc1",
            "Public Event Moved(ByVal By As Long)\nPublic Sub Move(ByVal By As Long)\nRaiseEvent Moved(By)\nEnd Sub\n",
        ),
        (
            "Watcher",
            "Public WithEvents Page As Doc1\nPublic Heard As Long\nPrivate Sub Page_Moved(ByVal By As Long)\nHeard = Heard + By\nEnd Sub\n",
        ),
    ] {
        project.modules.push(api::SourceModule {
            name: name.into(),
            source: source.into(),
        });
    }
    project.references = vec![
        api::TypeLibraryReference::named("AlphaLib"),
        api::TypeLibraryReference::named("BetaLib"),
    ];
    let host = Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: Default::default(),
    });
    let module = Provider::with_host(host)
        .with_type_libraries(Rc::new(TwoLibResolver))
        .with_class_modules(vec!["Watcher".into()])
        .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        let session = module.clone().into_session(backend).unwrap();
        let sheet = make_object(Rc::new(World::default()), NodeKind::Sheet("Main".into()));
        session.attach_document("Doc1", &sheet).unwrap();
        let bound = session
            .bind("Api", "Hear", ProcedureKind::Function)
            .unwrap();
        let heard = session.call_bound(&bound, &[], 100_000).unwrap();
        assert_eq!(heard.as_bstr().unwrap().as_str(), "7 True 7", "{backend:?}");
    }
}

/// A form's name passed ByRef `As UserForm` is a copy: the form stays when the parameter is emptied.
#[test]
fn a_form_passed_byref_keeps_the_form() {
    let mut project = api::Project::module(
        "Api",
        r#"
Private Sub Forget(form As UserForm)
    Set form = Nothing
End Sub
Public Function Go() As String
    Forget Form1
    Go = Form1.Name
End Function
"#,
    );
    project.modules.push(api::SourceModule {
        name: "Form1".into(),
        source: "Public Marker As Long\n".into(),
    });
    project.references = vec![
        api::TypeLibraryReference::named("MSForms"),
        api::TypeLibraryReference::named("AlphaLib"),
    ];
    let host = Arc::new(TestHost {
        base: HostBuilder::new().build(),
        root: Default::default(),
    });
    let module = Provider::with_host(host)
        .with_type_libraries(Rc::new(FormsResolver))
        .with_document_modules(vec![("Form1".into(), "MSForms.UserForm".into())])
        .compile(&project)
        .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        let session = module.clone().into_session(backend).unwrap();
        let form = make_object(Rc::new(World::default()), NodeKind::Sheet("Main".into()));
        session.attach_document("Form1", &form).unwrap();
        let bound = session.bind("Api", "Go", ProcedureKind::Function).unwrap();
        let name = session
            .call_bound(&bound, &[], 100_000)
            .unwrap_or_else(|error| panic!("{backend:?}: {error:?}"));
        assert_eq!(name.as_bstr().unwrap().as_str(), "Main", "{backend:?}");
    }
}
