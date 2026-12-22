//! What a project asks of objects outside it, read from the compiled code, so it says what the
//! compiler bound and not what a second reading of the source would guess.
use std::collections::HashMap;

use calcvba_bundle::NativeImplId;
use calcvba_com::TypeLibMemberInvokeKind;
use calcvba_com::route::{EarlyRoute, early_route};
use calcvba_com::windows_typelib_loader::class_is_registered;
use calcvba_ir::CalcProgram;
use calcvba_ir::analysis::written_places;
use calcvba_ir::com::ComInterface;
use calcvba_ir::inst::{CalcAsNew, CalcInst};
use calcvba_ir::program::CalcFunc;
use calcvba_ir::ty::{CalcTy, ObjClass};
use calcvba_ir::value::{CalcCallArg, CalcCoerceTarget, CalcConst, CalcOperand, CalcPlace};
use calcvba_symbol::portability::{
    BrowserServices, Host, OutsideArgument, OutsideRequest, OutsideRoute, OutsideSite, OutsideUse,
    Support, com_activation_support, is_class_moniker,
};

use super::values::Values;
use super::{CallArgView, builtin_call};

/// The ProgID of the class each variable of a function holds when it holds an object: only a
/// variable that every assignment gives an object of the same class has one.
struct Classes(HashMap<CalcPlace, Option<String>>);

impl Classes {
    fn of(program: &CalcProgram, library: &calcvba_bundle::Bundle, func: &CalcFunc) -> Self {
        let mut classes = Self(HashMap::new());
        for local in 0..func.param_count {
            classes
                .0
                .insert(CalcPlace::Local(calcvba_ir::ids::LocalId(local)), None);
        }
        let values = Values::default();
        // A copy in a loop can read a variable assigned further on. Each pass can only take a
        // class away or find one, so this ends.
        loop {
            let mut changed = false;
            for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
                changed |= classes.step(program, library, inst, &values);
            }
            if !changed {
                return classes;
            }
        }
    }

    fn step(
        &mut self,
        program: &CalcProgram,
        library: &calcvba_bundle::Bundle,
        inst: &CalcInst,
        values: &Values,
    ) -> bool {
        let (made, class) = match inst {
            CalcInst::ReleaseRef { .. } => return false,
            CalcInst::Assign { dst, value }
            | CalcInst::Box {
                dst, src: value, ..
            }
            | CalcInst::Unbox {
                dst, src: value, ..
            }
            | CalcInst::Coerce {
                dst,
                src: value,
                target: CalcCoerceTarget::ImplicitVariant,
            } => match value {
                CalcOperand::Const(CalcConst::Nothing | CalcConst::Empty) => return false,
                CalcOperand::Const(_) => (Some(*dst), None),
                CalcOperand::Use(CalcPlace::Global(_)) => (Some(*dst), None),
                CalcOperand::Use(place) => match self.0.get(place) {
                    Some(class) => (Some(*dst), class.clone()),
                    None => return false,
                },
            },
            CalcInst::AsNew {
                place,
                binding: CalcAsNew::ComClass { prog_id },
            } => (Some(*place), Some(prog_id.clone())),
            CalcInst::CallNative { dst: Some(dst), .. }
            | CalcInst::CallExtern { dst: Some(dst), .. } => {
                let class = builtin_call(program, library, inst).and_then(|call| {
                    let args = call.arguments(values);
                    made_class(call.id(), &args).map(str::to_owned)
                });
                (Some(*dst), class)
            }
            _ => (None, None),
        };
        let mut changed = false;
        for place in written_places(inst) {
            let class = if Some(place) == made {
                class.clone()
            } else {
                None
            };
            if matches!(place, CalcPlace::Global(_)) {
                continue;
            }
            match self.0.get_mut(&place) {
                None => {
                    self.0.insert(place, class);
                    changed = true;
                }
                Some(known) => {
                    let agrees = matches!((&*known, &class), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b));
                    if known.is_some() && !agrees {
                        *known = None;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    fn get(&self, operand: &CalcOperand) -> Option<&str> {
        match operand {
            CalcOperand::Use(place) => self.0.get(place)?.as_deref(),
            CalcOperand::Const(_) => None,
        }
    }
}

/// The ProgID of the object an activation makes, when it is a literal.
fn made_class(id: NativeImplId, args: &[CallArgView]) -> Option<&str> {
    let index = match id {
        NativeImplId::CreateObject | NativeImplId::NewComObject | NativeImplId::AppObject => 0,
        NativeImplId::GetObject => 1,
        _ => return None,
    };
    args.get(index)?.literal().filter(|class| !class.is_empty())
}

/// The requests of a report, each once with the places that make it.
pub(super) struct Uses {
    host: Host,
    browser: BrowserServices,
    uses: Vec<OutsideUse>,
}

/// The function whose code is being read.
pub(super) struct Reader<'a> {
    program: &'a CalcProgram,
    library: &'a calcvba_bundle::Bundle,
    func: &'a CalcFunc,
    classes: Classes,
    project: String,
    module: String,
    procedure: String,
    handles_errors: bool,
}

impl<'a> Reader<'a> {
    pub fn new(
        program: &'a CalcProgram,
        library: &'a calcvba_bundle::Bundle,
        func: &'a CalcFunc,
        (project, module, procedure): (String, String, String),
        handles_errors: bool,
    ) -> Self {
        Self {
            program,
            library,
            func,
            classes: Classes::of(program, library, func),
            project,
            module,
            procedure,
            handles_errors,
        }
    }

    fn type_of(&self, operand: &CalcOperand) -> Option<&'a CalcTy> {
        let CalcOperand::Use(place) = operand else {
            return None;
        };
        Some(match place {
            CalcPlace::Local(id) => &self.func.locals.get(id.0)?.ty,
            CalcPlace::Temp(id) => self.func.temps.get(id.0)?,
            CalcPlace::Global(id) => &self.program.globals.get(id.0)?.ty,
        })
    }

    /// The outside interface `operand` is declared as.
    fn interface(&self, operand: &CalcOperand) -> Option<&'a ComInterface> {
        match self.type_of(operand)? {
            CalcTy::Object(ObjClass::ComIface(id)) => self.program.com_interfaces.get(id.0),
            _ => None,
        }
    }

    /// Whether `operand` cannot be an outside object.
    fn is_own_object(&self, operand: &CalcOperand) -> bool {
        matches!(operand, CalcOperand::Const(_))
            || self.type_of(operand).is_some_and(|ty| {
                !matches!(
                    ty,
                    CalcTy::Variant | CalcTy::Object(ObjClass::Untyped | ObjClass::ComIface(_))
                )
            })
    }

    /// Whether `operand` is a Variant nothing shows to hold an object: reading its value reads a
    /// default member only when it does.
    fn is_plain_value(&self, operand: &CalcOperand) -> bool {
        self.type_of(operand) == Some(&CalcTy::Variant) && self.classes.get(operand).is_none()
    }

    fn blank(&self, request: OutsideRequest) -> OutsideUse {
        OutsideUse {
            project: self.project.clone(),
            request,
            class: None,
            iid: None,
            member: None,
            kind: None,
            early: Some(false),
            arguments: Vec::new(),
            route: None,
            support: None,
            error: None,
            reason: None,
            sites: Vec::new(),
        }
    }
}

fn kind_name(kind: TypeLibMemberInvokeKind) -> &'static str {
    match kind {
        TypeLibMemberInvokeKind::Method => "method",
        TypeLibMemberInvokeKind::PropertyGet => "get",
        TypeLibMemberInvokeKind::PropertyPut => "let",
        TypeLibMemberInvokeKind::PropertyPutRef => "set",
    }
}

fn arguments(args: &[CalcCallArg]) -> Vec<OutsideArgument> {
    args.iter()
        .map(|arg| match arg {
            CalcCallArg::Operand(_) | CalcCallArg::ByValOverride(_) | CalcCallArg::Const(_) => {
                OutsideArgument::Value
            }
            CalcCallArg::ByRef(_) => OutsideArgument::ByRef,
            CalcCallArg::Omitted => OutsideArgument::Omitted,
            CalcCallArg::Named { name, .. } => OutsideArgument::Named(name.clone()),
        })
        .collect()
}

impl Uses {
    pub fn new(host: Host, browser: BrowserServices) -> Self {
        Self {
            host,
            browser,
            uses: Vec::new(),
        }
    }

    pub fn finish(self) -> Vec<OutsideUse> {
        self.uses
    }

    /// The `As New` field of a class, made at its first use.
    pub fn field(&mut self, program: &CalcProgram, project: &str, module: &str, prog_id: &str) {
        let mut found = OutsideUse {
            project: project.to_owned(),
            request: OutsideRequest::Create,
            class: Some(prog_id.to_owned()),
            iid: None,
            member: None,
            kind: None,
            early: Some(true),
            arguments: Vec::new(),
            route: None,
            support: None,
            error: None,
            reason: None,
            sites: Vec::new(),
        };
        self.activation(&mut found, false, Some(true), program.mac_dialect);
        self.add(
            found,
            OutsideSite {
                module: module.to_owned(),
                procedure: None,
                line: None,
                handles_errors: false,
            },
        );
    }

    /// What `inst` of `reader`'s function asks of an outside object.
    pub fn read(
        &mut self,
        reader: &Reader<'_>,
        inst: &CalcInst,
        values: &Values,
        line: Option<u32>,
    ) {
        let program = reader.program;
        let mut found = match inst {
            CalcInst::AsNew {
                binding: CalcAsNew::ComClass { prog_id },
                ..
            } => {
                let mut found = OutsideUse {
                    class: Some(prog_id.clone()),
                    early: Some(true),
                    ..reader.blank(OutsideRequest::Create)
                };
                self.activation(&mut found, false, Some(true), program.mac_dialect);
                found
            }
            CalcInst::CallNative { .. } | CalcInst::CallExtern { .. } => {
                let Some(call) = builtin_call(program, reader.library, inst) else {
                    return;
                };
                let args = call.arguments(values);
                match self.library_request(reader, call.id(), &args) {
                    Some(found) => found,
                    None => return,
                }
            }
            CalcInst::ComCallEarly {
                method,
                invoke_kind,
                args,
                ..
            } => {
                let (Some(ComInterface::Com(interface)), Some(member)) = (
                    program.com_interfaces.get(method.iface.0),
                    program.com_method(*method),
                ) else {
                    return;
                };
                let mut found = OutsideUse {
                    class: Some(interface.name.clone()),
                    iid: interface.iid.map(iid_text),
                    member: Some(member.name.clone()),
                    kind: Some(kind_name(*invoke_kind)),
                    early: Some(true),
                    arguments: arguments(args),
                    ..reader.blank(OutsideRequest::Call)
                };
                if self.reaches_com(&mut found, program.mac_dialect) {
                    match early_route(member) {
                        EarlyRoute::Vtable => found.route = Some(OutsideRoute::Vtable),
                        EarlyRoute::Dispatch(reason) => {
                            found.route = Some(OutsideRoute::Dispatch);
                            found.reason = Some(reason.to_owned());
                        }
                        EarlyRoute::Refused(reason) => {
                            found.support = Some(Support::Reject);
                            found.error = Some(430);
                            found.reason = Some(reason.to_owned());
                        }
                    }
                }
                found
            }
            CalcInst::ComCallLate {
                recv,
                name,
                default_member,
                invoke_kind,
                args,
                ..
            } => {
                if reader.is_own_object(recv)
                    || *default_member && args.is_empty() && reader.is_plain_value(recv)
                {
                    return;
                }
                let mut found = OutsideUse {
                    member: (!default_member).then(|| name.clone()),
                    kind: Some(kind_name(*invoke_kind)),
                    arguments: arguments(args),
                    ..reader.blank(OutsideRequest::Call)
                };
                self.receiver(reader, &mut found, recv);
                found
            }
            CalcInst::CallByName {
                object, name, args, ..
            } => {
                if reader.is_own_object(object) {
                    return;
                }
                let mut found = OutsideUse {
                    member: values
                        .get(name)
                        .and_then(|name| name.literal().map(str::to_owned)),
                    arguments: arguments(args),
                    ..reader.blank(OutsideRequest::Call)
                };
                self.receiver(reader, &mut found, object);
                found
            }
            CalcInst::ForEachInit { source, .. } => {
                // Without a class it may as well be an array or a Collection.
                if reader.interface(source).is_none() && reader.classes.get(source).is_none() {
                    return;
                }
                let mut found = OutsideUse {
                    early: None,
                    ..reader.blank(OutsideRequest::Enumerate)
                };
                self.receiver(reader, &mut found, source);
                found
            }
            CalcInst::WithEventsSet { binding, value, .. } => {
                if matches!(value, CalcOperand::Const(CalcConst::Nothing)) {
                    return;
                }
                let Some(iid) = program.com_event_interface(*binding) else {
                    return;
                };
                let mut found = OutsideUse {
                    class: Some(iid.to_owned()),
                    iid: Some(iid.to_owned()),
                    early: Some(true),
                    ..reader.blank(OutsideRequest::Subscribe)
                };
                self.reaches_com(&mut found, program.mac_dialect);
                found
            }
            _ => return,
        };
        if found.support == Some(Support::Reject) {
            found.route = None;
        }
        self.add(
            found,
            OutsideSite {
                module: reader.module.clone(),
                procedure: Some(reader.procedure.clone()),
                line,
                handles_errors: reader.handles_errors,
            },
        );
    }

    fn library_request(
        &self,
        reader: &Reader<'_>,
        id: NativeImplId,
        args: &[CallArgView],
    ) -> Option<OutsideUse> {
        let class = made_class(id, args).map(str::to_owned);
        let mac_dialect = reader.program.mac_dialect;
        Some(match id {
            NativeImplId::CreateObject | NativeImplId::NewComObject => {
                let mut found = OutsideUse {
                    class,
                    early: Some(id == NativeImplId::NewComObject),
                    ..reader.blank(OutsideRequest::Create)
                };
                self.activation(&mut found, false, Some(true), mac_dialect);
                found
            }
            NativeImplId::GetObject => {
                let path = args.first();
                let moniker = path
                    .and_then(CallArgView::literal)
                    .filter(|path| is_class_moniker(path));
                let mut found = OutsideUse {
                    class: class.or_else(|| moniker.map(str::to_owned)),
                    ..reader.blank(OutsideRequest::Get)
                };
                let makes = match path {
                    None | Some(CallArgView::Omitted) => Some(false),
                    Some(path) => path
                        .literal()
                        .map(|text| text.is_empty() || moniker.is_some()),
                };
                self.activation(&mut found, moniker.is_none(), makes, mac_dialect);
                if found.error.is_some() {
                    // A named file or moniker that gives no object is its own error.
                    found.error = match path {
                        None | Some(CallArgView::Omitted) => Some(429),
                        Some(path) => path
                            .literal()
                            .map(|text| if text.is_empty() { 429 } else { 432 }),
                    };
                }
                found
            }
            NativeImplId::AppObject => {
                let mut found = OutsideUse {
                    class,
                    early: Some(true),
                    ..reader.blank(OutsideRequest::ApplicationObject)
                };
                if self.reaches_com(&mut found, mac_dialect) {
                    found.route = Some(OutsideRoute::SystemCom);
                }
                found
            }
            _ => return None,
        })
    }

    /// The answer to a request for an object of `found.class`. `makes` tells whether the request
    /// makes a new object rather than gets a running one, `None` when a run decides.
    fn activation(
        &self,
        found: &mut OutsideUse,
        is_get: bool,
        makes: Option<bool>,
        mac_dialect: bool,
    ) {
        let class = found.class.as_deref();
        let support = |makes| {
            com_activation_support(is_get, class, makes, self.host, self.browser, mac_dialect)
        };
        if self.host == Host::Windows && !mac_dialect {
            found.route = Some(OutsideRoute::SystemCom);
            let Some(class) = class else {
                found.reason = Some("the class is computed when the code runs".into());
                return;
            };
            // A CLSID or a moniker is not looked up, and a report for a Windows elsewhere
            // cannot know what is installed there.
            let registered = if class.contains(['{', ':', '\\']) {
                None
            } else {
                class_is_registered(class)
            };
            match registered {
                Some(true) => found.support = Some(Support::Native),
                Some(false) => {
                    found.support = Some(Support::Reject);
                    found.error = Some(429);
                    found.reason = Some("no such class is registered".into());
                }
                None => found.reason = Some("needs the class registered on that machine".into()),
            }
            return;
        }
        if class.is_none() && makes != Some(false) {
            found.reason = Some("the class is computed when the code runs".into());
            return;
        }
        let Some(makes) = makes else {
            if support(true) == Support::Reject {
                self.absent(found);
            } else {
                found.reason = Some("the path is computed when the code runs".into());
            }
            return;
        };
        match support(makes) {
            Support::Reject => self.absent(found),
            support => {
                found.support = Some(support);
                found.route = Some(OutsideRoute::PortableClass);
            }
        }
    }

    fn absent(&self, found: &mut OutsideUse) {
        found.support = Some(Support::Reject);
        found.error = Some(429);
        found.reason = Some(match found.class {
            Some(_) => format!("{} has no such class", self.host.as_str()),
            None => format!("{} has no COM to ask for the object", self.host.as_str()),
        });
    }

    /// Whether the host has COM; without it nothing gives an object of a type library's class.
    fn reaches_com(&self, found: &mut OutsideUse, mac_dialect: bool) -> bool {
        if self.host == Host::Windows && !mac_dialect {
            found.support = Some(Support::Native);
            return true;
        }
        found.support = Some(Support::Reject);
        found.reason = Some(format!(
            "{} has no object of this class, so the variable stays Nothing",
            self.host.as_str()
        ));
        false
    }

    /// The class of the object a late-bound request is about, and the route that gives it.
    fn receiver(&self, reader: &Reader<'_>, found: &mut OutsideUse, object: &CalcOperand) {
        let mac_dialect = reader.program.mac_dialect;
        if let Some(ComInterface::Com(interface)) = reader.interface(object) {
            found.class = Some(interface.name.clone());
            found.iid = interface.iid.map(iid_text);
            if self.reaches_com(found, mac_dialect) {
                found.route = Some(OutsideRoute::Dispatch);
            }
            return;
        }
        let Some(class) = reader.classes.get(object) else {
            found.reason = Some("the object is known when the code runs".into());
            return;
        };
        found.class = Some(class.to_owned());
        if self.host == Host::Windows && !mac_dialect {
            found.route = Some(OutsideRoute::Dispatch);
            return;
        }
        match com_activation_support(
            false,
            Some(class),
            true,
            self.host,
            self.browser,
            mac_dialect,
        ) {
            Support::Reject => {
                self.reaches_com(found, mac_dialect);
            }
            // The class answers; whether it has the member is not looked up.
            _ => found.route = Some(OutsideRoute::PortableClass),
        }
    }

    fn add(&mut self, found: OutsideUse, site: OutsideSite) {
        let same = |known: &OutsideUse| {
            known.project == found.project
                && known.request == found.request
                && known.class == found.class
                && known.member == found.member
                && known.kind == found.kind
                && known.early == found.early
                && known.arguments == found.arguments
                && known.route == found.route
                && known.error == found.error
                && known.reason == found.reason
        };
        let index = match self.uses.iter().position(same) {
            Some(index) => index,
            None => {
                self.uses.push(found);
                self.uses.len() - 1
            }
        };
        let sites = &mut self.uses[index].sites;
        if !sites.contains(&site) {
            sites.push(site);
        }
    }
}

fn iid_text(iid: calcvba_com::ComInterfaceIid) -> String {
    let [a, b, c, d, e, f, g, h] = iid.data4;
    format!(
        "{{{:08X}-{:04X}-{:04X}-{a:02X}{b:02X}-{c:02X}{d:02X}{e:02X}{f:02X}{g:02X}{h:02X}}}",
        iid.data1, iid.data2, iid.data3
    )
}
