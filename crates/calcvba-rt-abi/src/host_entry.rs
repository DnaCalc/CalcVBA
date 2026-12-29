//! Versioned, allocation-free scalar host-entry convention and admission facts.
//! This is a bounded entry family, not an alternative semantic IR. Backends
//! consume the original OxFunc and the same checked admission facts.
use calcvba_bundle::{NumericCoerceTarget as N, NumericMode};
use calcvba_ir::{
    ArithOp, CalcCoerceTarget, CalcConst, CalcFunc, CalcInst, CalcOperand, CalcPlace,
    CalcTerminator, CalcTy,
};
use calcvba_runtime::ObjectRefExt;

pub use calcvba_host_api::{
    Arguments, MAX_TYPED_ARGS, Scalar, ScalarBits, TYPED_ENTRY_ABI, TypedContext,
};
pub const INLINE_TYPED_SLOTS: usize = 128;
pub const MAX_TYPED_SLOTS: usize = 1024;
pub use calcvba_host_api::ValueType as ScalarType;
pub mod activation;
mod aggregate;
pub use aggregate::array_flat_index;
pub mod collection;
mod iteration;
mod member;
pub use crate::forms::form_statement;
pub use member::host_form_lifecycle;
pub mod value;

/// The object-default interpretation of an index operation. Native lowering
/// uses this only for a project object; arrays retain their ordinary path.
pub fn index_member_call(inst: &CalcInst) -> Option<CalcInst> {
    use calcvba_com::TypeLibMemberInvokeKind as Kind;
    let (dst, recv, indices, value) = match inst {
        CalcInst::ArrayGet {
            dst,
            array,
            indices,
        } => (Some(*dst), array.clone(), indices, None),
        CalcInst::ArraySet {
            array,
            indices,
            value,
        } => (None, CalcOperand::Use(*array), indices, Some(value)),
        _ => return None,
    };
    let mut args: Vec<_> = indices
        .iter()
        .cloned()
        .map(calcvba_ir::CalcCallArg::Operand)
        .collect();
    if let Some(value) = value {
        args.push(calcvba_ir::CalcCallArg::Operand(value.clone()));
    }
    Some(CalcInst::ComCallLate {
        dst,
        recv,
        name: String::new(),
        default_member: true,
        invoke_kind: if value.is_some() {
            Kind::PropertyPut
        } else {
            Kind::PropertyGet
        },
        args,
    })
}
pub fn owning_builtin(id: calcvba_bundle::NativeImplId) -> bool {
    use calcvba_bundle::NativeImplId::*;
    matches!(
        id,
        DeferredCompileError
            | IsMissing
            | IsArray
            | IIf
            | VarType
            | CStr
            | CVar
            | Left
            | Right
            | Mid
            | UCase
            | LCase
            | Trim
            | LTrim
            | RTrim
            | Replace
            | Len
            | InStr
            | InStrRev
            | StrComp
            | Like
            | Join
            | Split
            | CDate
            | CVDate
            | CBool
            | CByte
            | CCur
            | CDbl
            | CInt
            | CLng
            | CLngLng
            | CSng
            | LenB
            | LeftB
            | RightB
            | Chr
            | Asc
            | ChrW
            | AscW
            | Space
            | StringRepeat
            | StrReverse
            | StrConv
            | Format
            | FormatNumber
            | FormatCurrency
            | FormatPercent
            | FormatDateTime
            | Filter
            | Int
            | Fix
            | Sgn
            | Round
            | Sin
            | Cos
            | Log
            | Exp
            | Atn
            | Tan
            | Calendar
            | CalendarLet
            | DateNow
            | DateLet
            | Now
            | Timer
            | DateSerial
            | TimeSerial
            | DateValue
            | TimeValue
            | DateAdd
            | DateDiff
            | Year
            | Month
            | Day
            | Weekday
            | Hour
            | Minute
            | Second
            | MonthName
            | WeekdayName
            | DatePart
            | Hex
            | Oct
            | Str
            | Val
            | CVErr
            | CDec
            | IsNumeric
            | IsError
            | IsDate
            | IsObject
            | IsNull
            | IsEmpty
            | TypeName
            | Rgb
            | MsgBox
            | CreateObject
            | NewComObject
            | AppObject
            // Library calls that take and return values only, as the dynamic route runs
            // them through the same calcvba-lib dispatch (dc-d9sx1). The statements that
            // change a variable (Input #, Line Input #, Get #, Mid$ =, LSet, RSet) are bound
            // as `variable = f(values)`.
            | ErrorText
            | MidStmt
            | MidBStmt
            | LSetStmt
            | RSetStmt
            | FileInput
            | FileLineInput
            | FileGetInto
            | FileRead
            | ConsoleInput
            | ConsoleLineInput
            | DebugPrint
            | Load
            | Unload
            | UserForms
            | DoEvents
            | Abs
            | Sqr
            | AscB
            | ChrB
            | InStrB
            | MidB
            | CLngPtr
            | Choose
            | Switch
            | Partition
            | QbColor
            | Beep
            | Command
            | Environ
            | Dir
            | DateNowText
            | TimeNow
            | TimeNowText
            | Ddb
            | Fv
            | IPmt
            | Irr
            | Mirr
            | NPer
            | Npv
            | PPmt
            | Pmt
            | Pv
            | Rate
            | Sln
            | Syd
            | Rnd
            | Randomize
            | GetSetting
            | SaveSetting
            | DeleteSetting
            | GetAllSettings
            | FreeFile
            | FileOpen
            | FileClose
            | FileReset
            | FileKill
            | FileMkDir
            | FileRmDir
            | FileCurDir
            | FileChDir
            | FileChDrive
            | FileLen
            | FileCopy
            | FileRename
            | FileGetAttr
            | FileSetAttr
            | FileDateTime
            | FileEof
            | FileLof
            | FileLoc
            | FileSeek
            | FileAttr
            | FilePrint
            | FileWrite
            | FilePut
            | FileWidth
            | FileWidthFunction
            | FileLock
            | FileUnlock
            | FileInputChars
            | FileInputBytes
            | ConsolePrint
            | InputBox
            | Shell
            | SendKeys
            | AppActivate
            | GetObject
            | IMEStatus
            | MacID
            | MacScript
            | AppleScriptTask
    )
}

/// Shared operations whose mechanics belong to the retained call/error stack.
/// Arithmetic and host callbacks still execute in the selected backend.
pub fn stack_instruction(inst: &CalcInst, layout: &ScalarLayout) -> bool {
    if matches!(inst, CalcInst::ComCallLate { .. }) {
        return layout.owning;
    }
    matches!(
        inst,
        CalcInst::CallProc { .. }
            | CalcInst::Predeclared { .. }
            | CalcInst::WithEventsGet { .. }
            | CalcInst::WithEventsSet { .. }
            | CalcInst::WithEventsClearOwner { .. }
            | CalcInst::NewObject { .. }
            | CalcInst::NewExtern { .. }
            | CalcInst::CallNative { .. }
            | CalcInst::ComCallLate { .. }
            | CalcInst::FieldGet { .. }
            | CalcInst::FieldSet { .. }
            | CalcInst::FieldArrayGet { .. }
            | CalcInst::FieldArraySet { .. }
            | CalcInst::DrainTerminations
            | CalcInst::CallExtern { .. }
            | CalcInst::SetErrorHandler(_)
            | CalcInst::ClearErr
            | CalcInst::ClearErrOnExit
            | CalcInst::ErrFieldGet { .. }
            | CalcInst::ErlGet { .. }
            | CalcInst::SetLineNumber { .. }
    )
}
pub fn stack_terminator(term: &CalcTerminator) -> bool {
    matches!(
        term,
        CalcTerminator::FaultDispatch { .. }
            | CalcTerminator::Resume
            | CalcTerminator::ResumeNext
            | CalcTerminator::ResumeLabel(_)
            | CalcTerminator::Raise { .. }
    )
}

fn scalar_type(ty: &CalcTy) -> Option<ScalarType> {
    match ty {
        CalcTy::Long => Some(ScalarType::Long),
        CalcTy::Double => Some(ScalarType::Double),
        CalcTy::Bool => Some(ScalarType::Boolean),
        CalcTy::Str => Some(ScalarType::String),
        CalcTy::Variant => Some(ScalarType::Variant),
        CalcTy::Record(_) => Some(ScalarType::Record),
        CalcTy::Array(_, _) => Some(ScalarType::Array),
        CalcTy::Object(_) => Some(ScalarType::HostObject),
        _ => None,
    }
}

pub fn native_scalar_type(ty: &CalcTy) -> Option<ScalarType> {
    scalar_type(ty).or(match ty {
        CalcTy::Byte => Some(ScalarType::Byte),
        CalcTy::Integer => Some(ScalarType::Integer),
        CalcTy::LongLong => Some(ScalarType::LongLong),
        CalcTy::Single => Some(ScalarType::Single),
        CalcTy::Currency => Some(ScalarType::Currency),
        CalcTy::Date => Some(ScalarType::Date),
        CalcTy::FixedStr(_) => Some(ScalarType::String),
        _ => None,
    })
}
fn extended_numeric(ty: ScalarType) -> bool {
    matches!(
        ty,
        ScalarType::Byte
            | ScalarType::Integer
            | ScalarType::LongLong
            | ScalarType::Single
            | ScalarType::Currency
            | ScalarType::Date
    )
}
#[derive(Clone, Copy)]
struct LayoutLimits {
    arguments: usize,
    slots: usize,
    native_numbers: bool,
}
const HOST_LIMITS: LayoutLimits = LayoutLimits {
    arguments: MAX_TYPED_ARGS,
    slots: MAX_TYPED_SLOTS,
    native_numbers: false,
};
const NATIVE_LIMITS: LayoutLimits = LayoutLimits {
    arguments: 32,
    slots: 4096,
    native_numbers: true,
};

fn physical_operand_type(
    func: &CalcFunc,
    physical: &[Option<ScalarType>],
    global_base: usize,
    op: &CalcOperand,
) -> Option<ScalarType> {
    match op {
        CalcOperand::Use(CalcPlace::Local(id)) if id.0 < func.locals.len() => physical[id.0],
        CalcOperand::Use(CalcPlace::Temp(id)) => func
            .locals
            .len()
            .checked_add(id.0)
            .and_then(|i| physical.get(i))
            .copied()
            .flatten(),
        CalcOperand::Use(CalcPlace::Global(id)) => {
            physical.get(global_base + id.0).copied().flatten()
        }
        CalcOperand::Const(CalcConst::I16(_) | CalcConst::I32(_)) => Some(ScalarType::Long),
        CalcOperand::Const(CalcConst::F64(_)) => Some(ScalarType::Double),
        CalcOperand::Const(CalcConst::Bool(_)) => Some(ScalarType::Boolean),
        _ => None,
    }
}

fn logical_type(lhs: ScalarType, rhs: ScalarType) -> Option<ScalarType> {
    match (lhs, rhs) {
        (ScalarType::Boolean, ScalarType::Boolean) => Some(ScalarType::Boolean),
        (ScalarType::Long, ScalarType::Long | ScalarType::Boolean)
        | (ScalarType::Boolean, ScalarType::Long) => Some(ScalarType::Long),
        _ => None,
    }
}

/// The status of a typed body whose host gave the run up while it was parked.
pub const TYPED_GIVEN_UP: i32 = -4;
/// VBA's error number for a person's interrupt.
pub const INTERRUPT: i32 = 18;

/// Transfer the caller's budget into a stack-owned typed activation.
/// # Safety
/// State follows RawExecState's live unique same-thread contract; context is a
/// nonaliasing, aligned, writable TypedContext for this synchronous call.
pub unsafe extern "C" fn typed_context_start(
    state: *mut crate::RawExecState,
    context: *mut TypedContext,
) -> i32 {
    crate::with_status(|| {
        // SAFETY: the generated adapter retains unique state/context storage.
        let Some(state) = (unsafe { crate::state_from_raw(state) }) else {
            return crate::ST_FAULT;
        };
        if context.is_null() {
            return crate::ST_FAULT;
        }
        // SAFETY: caller supplies aligned writable stack storage.
        unsafe {
            (*context).remaining_blocks = state.steps.limit().unwrap_or(u64::MAX);
        }
        crate::ST_OK
    })
}

/// Rejoin the dynamic error/budget convention after a typed activation.
/// # Safety
/// State and context follow typed_context_start's contract and remain live;
/// context contains the budget returned by that activation. A nonempty source
/// names one live readable allocation of source_len UTF-8 bytes.
pub unsafe extern "C" fn typed_context_finish(
    state: *mut crate::RawExecState,
    context: *const TypedContext,
    status: i32,
    source: *const u8,
    source_len: usize,
) -> i32 {
    crate::with_status(|| {
        if context.is_null() {
            return crate::ST_FAULT;
        }
        // SAFETY: caller owns both nonaliasing live objects for the call.
        let Some(exec) = (unsafe { crate::state_from_raw(state) }) else {
            return crate::ST_FAULT;
        };
        if exec.steps.limit().is_some() {
            // SAFETY: the context is live and generated entry has returned.
            exec.steps = crate::StepBudget::new(Some(unsafe { (*context).remaining_blocks }));
        }
        match status {
            0 => crate::ST_OK,
            -1 => crate::ST_ABORT,
            TYPED_GIVEN_UP => {
                exec.events.pending_abort = Some(crate::RunAbort::GivenUp);
                crate::ST_HALT
            }
            number => {
                let source = if source_len == 0 {
                    ""
                } else {
                    if source.is_null() {
                        return crate::ST_FAULT;
                    }
                    // SAFETY: generated code retains this UTF-8 program name
                    // for the image lifetime; caller guarantees its full extent.
                    let bytes = unsafe { std::slice::from_raw_parts(source, source_len) };
                    let Ok(source) = std::str::from_utf8(bytes) else {
                        return crate::ST_FAULT;
                    };
                    source
                };
                let mut fault = crate::Fault::new(number, crate::default_error_message(number));
                fault.source = Some(source.into());
                exec.err_engine
                    .raise(fault, exec.default_error_source.clone());
                crate::ST_FAULT
            }
        }
    })
}

/// Inspectable physical layout for a scalar entry. Construction checks every
/// instruction, including unreachable blocks. Unsupported bodies are refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScalarLayout {
    pub library_news: std::collections::HashSet<calcvba_ir::ImportId>,
    pub slots: Vec<ScalarType>,
    pub local_count: usize,
    pub parameters: Vec<ScalarType>,
    /// Required nominal identity for each object parameter (None for Object).
    pub parameter_iids: Vec<Option<[u8; 16]>>,
    /// Nominal destination views, keyed by physical local/temp/global slot.
    pub slot_iids: std::collections::HashMap<usize, [u8; 16]>,
    pub parameter_classes: Vec<Option<String>>,
    pub assignment_classes: std::collections::HashMap<String, String>,
    pub class_calls: Vec<(CalcInst, calcvba_ir::FuncId, calcvba_ir::ClassId)>,
    pub class_news: std::collections::HashMap<calcvba_ir::ClassId, Option<calcvba_ir::FuncId>>,
    pub by_ref_parameters: Vec<bool>,
    pub optional_parameters: Vec<bool>,
    pub param_array: Option<usize>,
    pub array_slots: std::collections::HashMap<usize, u16>,
    pub array_record_slots: std::collections::HashMap<
        usize,
        (
            calcvba_ir::RecordLayoutId,
            std::sync::Arc<calcvba_runtime::vba_record::VbaRecordLayout>,
        ),
    >,
    pub record_slots: std::collections::HashMap<
        usize,
        std::sync::Arc<calcvba_runtime::vba_record::VbaRecordLayout>,
    >,
    pub has_result: bool,
    pub calls: std::collections::HashMap<calcvba_ir::FuncId, CallSignature>,
    pub extern_calls: std::collections::HashMap<calcvba_ir::ImportId, LinkedCall>,
    pub result: ScalarType,
    pub return_slot: usize,
    /// The declared subtype of a result, local or parameter that an owning frame carries
    /// in a Variant cell (Byte, Integer, LongLong, Single, Currency, Date, Decimal).
    boxed_numeric_result: Option<calcvba_bundle::NumericCoerceTarget>,
    boxed_locals: Vec<(usize, calcvba_bundle::NumericCoerceTarget)>,
    boxed_parameters: Vec<(usize, calcvba_bundle::NumericCoerceTarget)>,
    boxed_event_parameters: Vec<(usize, ScalarType)>,
    pub specialized_variant_temps: Vec<usize>,
    literal_integer_temps: std::collections::HashSet<usize>,
    pub host_calls: std::collections::HashMap<calcvba_ir::ComMethodRef, HostCallPlan>,
    /// Runtime value coercion selects only compiler-retained default getters.
    pub default_calls: std::collections::HashMap<[u8; 16], HostCallPlan>,
    pub default_faults: std::collections::HashMap<[u8; 16], i32>,
    /// Globals have virtual physical indices after the actual frame slots.
    pub global_base: usize,
    /// The frame's own Variant cells; entry allocates these and never scans the globals.
    /// Scratch for a global read is allocated when a value first needs it.
    pub local_variant_cells: usize,
    pub assignment_iids: std::collections::HashMap<String, Option<[u8; 16]>>,
    unsupported_globals: std::collections::HashSet<usize>,
    boxed_global_numbers: std::collections::HashMap<usize, N>,
    owning: bool,
    native_numbers: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSignature {
    pub parameters: Vec<ScalarType>,
    pub by_ref: Vec<bool>,
    pub optional: Vec<bool>,
    pub result: Option<ScalarType>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedCall {
    pub target: LinkedTarget,
    pub signature: CallSignature,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedTarget {
    Procedure {
        program: usize,
        procedure: calcvba_ir::FuncId,
    },
    Builtin(calcvba_bundle::NativeImplId),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCallPlan {
    pub native: Option<calcvba_com::TypeLibMemberMetadata>,
    pub iid: [u8; 16],
    pub slot: usize,
    pub long_argument: bool,
    pub parameters: Vec<ScalarType>,
    pub result: ScalarType,
    pub result_iid: Option<[u8; 16]>,
}
impl ScalarLayout {
    pub fn new(func: &CalcFunc) -> Result<Self, String> {
        Self::with_interfaces(func, &[])
    }
    pub fn with_interfaces(
        func: &CalcFunc,
        interfaces: &[calcvba_ir::ComInterface],
    ) -> Result<Self, String> {
        Self::with_storage(
            func,
            interfaces,
            None,
            false,
            Default::default(),
            HOST_LIMITS,
        )
    }
    pub fn with_program(
        func: &CalcFunc,
        program: &calcvba_ir::CalcProgram,
    ) -> Result<Self, String> {
        Self::with_programs(func, program, &[program])
    }
    pub fn with_programs(
        func: &CalcFunc,
        program: &calcvba_ir::CalcProgram,
        programs: &[&calcvba_ir::CalcProgram],
    ) -> Result<Self, String> {
        let mut external = std::collections::HashMap::new();
        for inst in func.blocks.iter().flat_map(|b| &b.instrs) {
            if let CalcInst::CallExtern { import, args, .. } = inst {
                let request = program
                    .imports
                    .get(import.0)
                    .ok_or("invalid typed import")?;
                if request.unit.eq_ignore_ascii_case("VBA")
                    && !programs
                        .iter()
                        .any(|p| p.unit_name.eq_ignore_ascii_case("VBA"))
                {
                    let native = calcvba_bundle::NativeImplId::ALL
                        .iter()
                        .copied()
                        .filter(|id| owning_builtin(*id))
                        .find(|native| {
                            native.library_member().is_some_and(|(module, primary)| {
                                std::iter::once(primary)
                                    .chain(native.library_member_aliases().iter().copied())
                                    .any(|member| {
                                        request.token.matches(
                                            &calcvba_bundle::ExportToken::ModuleFunc {
                                                module: module.into(),
                                                member: member.into(),
                                                kind: calcvba_bundle::ProjectMemberKind::Method,
                                            },
                                        )
                                    })
                            })
                        });
                    if let Some(native) = native {
                        external.insert(
                            *import,
                            LinkedCall {
                                target: LinkedTarget::Builtin(native),
                                signature: CallSignature {
                                    parameters: vec![ScalarType::Variant; args.len()],
                                    by_ref: vec![true; args.len()],
                                    optional: vec![true; args.len()],
                                    result: Some(ScalarType::Variant),
                                },
                            },
                        );
                        continue;
                    }
                }
                let (unit, target) = programs
                    .iter()
                    .enumerate()
                    .find(|(_, p)| p.unit_name.eq_ignore_ascii_case(&request.unit))
                    .ok_or_else(|| {
                        format!(
                            "unlinked typed source project {} ({:?})",
                            request.unit, request.token
                        )
                    })?;
                let export = target
                    .exports
                    .iter()
                    .find(|e| e.token.matches(&request.token))
                    .ok_or("unresolved typed source export")?;
                let calcvba_bundle::ExportTarget::Proc(id) = export.target else {
                    return Err("typed class import remains open".into());
                };
                let callee = target
                    .funcs
                    .get(id)
                    .ok_or("invalid typed exported procedure")?;
                external.insert(
                    *import,
                    LinkedCall {
                        target: LinkedTarget::Procedure {
                            program: unit,
                            procedure: calcvba_ir::FuncId(id),
                        },
                        signature: call_signature(callee)?,
                    },
                );
            }
        }
        Self::with_storage(
            func,
            &program.com_interfaces,
            Some(program),
            true,
            external,
            HOST_LIMITS,
        )
    }
    /// Native exports have a generated ABI signature, rather than the host's
    /// fixed four-slot Arguments carrier. Source-project calls remain local.
    pub fn with_native_program(
        func: &CalcFunc,
        program: &calcvba_ir::CalcProgram,
    ) -> Result<Self, String> {
        use calcvba_bundle::NativeImplId;
        let numeric_operand = |operand: &CalcOperand| {
            let ty = match operand {
                CalcOperand::Use(CalcPlace::Local(id)) => native_scalar_type(&func.locals[id.0].ty),
                CalcOperand::Use(CalcPlace::Temp(id)) => native_scalar_type(&func.temps[id.0]),
                CalcOperand::Use(CalcPlace::Global(id)) => {
                    native_scalar_type(&program.globals[id.0].ty)
                }
                CalcOperand::Const(
                    CalcConst::Bool(_)
                    | CalcConst::I16(_)
                    | CalcConst::I32(_)
                    | CalcConst::I64(_)
                    | CalcConst::F32(_)
                    | CalcConst::F64(_),
                ) => Some(ScalarType::Double),
                _ => None,
            };
            ty.is_some_and(|ty| {
                extended_numeric(ty)
                    || matches!(
                        ty,
                        ScalarType::Long | ScalarType::Double | ScalarType::Boolean
                    )
            })
        };
        let mut external = std::collections::HashMap::new();
        for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
            if let CalcInst::CallExtern { dst, import, args } = inst {
                let native = crate::library::resolve_import(program, *import)?.implementation;
                let result = match dst {
                    Some(CalcPlace::Local(id)) => native_scalar_type(&func.locals[id.0].ty),
                    Some(CalcPlace::Temp(id)) => native_scalar_type(&func.temps[id.0]),
                    Some(CalcPlace::Global(id)) => native_scalar_type(&program.globals[id.0].ty),
                    None => None,
                };
                let numeric = match native {
                    NativeImplId::Abs | NativeImplId::Sqr => Some(ScalarType::Double),
                    NativeImplId::CByte => Some(ScalarType::Byte),
                    NativeImplId::CInt => Some(ScalarType::Integer),
                    NativeImplId::CLngLng | NativeImplId::CLngPtr => Some(ScalarType::LongLong),
                    NativeImplId::CSng => Some(ScalarType::Single),
                    NativeImplId::CCur => Some(ScalarType::Currency),
                    NativeImplId::CDate => Some(ScalarType::Date),
                    NativeImplId::CLng => Some(ScalarType::Long),
                    NativeImplId::CDbl => Some(ScalarType::Double),
                    NativeImplId::CBool => Some(ScalarType::Boolean),
                    _ => None,
                };
                let math = matches!(native, NativeImplId::Abs | NativeImplId::Sqr)
                    && matches!(result, None | Some(ScalarType::Double))
                    && matches!(args.as_slice(), [calcvba_ir::CalcArg::ByVal(operand)] if numeric_operand(operand));
                let mut linked = LinkedCall {
                    target: LinkedTarget::Builtin(native),
                    signature: CallSignature {
                        parameters: vec![
                            if math {
                                ScalarType::Double
                            } else {
                                ScalarType::Variant
                            };
                            args.len()
                        ],
                        by_ref: vec![!math; args.len()],
                        optional: vec![true; args.len()],
                        result: if matches!(native, NativeImplId::Abs | NativeImplId::Sqr) {
                            result.or(numeric)
                        } else {
                            numeric.or(result)
                        },
                    },
                };
                if let Some(previous) = external.get(import) {
                    let previous: &LinkedCall = previous;
                    let count = linked
                        .signature
                        .parameters
                        .len()
                        .max(previous.signature.parameters.len());
                    if linked
                        .signature
                        .parameters
                        .iter()
                        .chain(&previous.signature.parameters)
                        .any(|ty| *ty != ScalarType::Double)
                    {
                        linked.signature.parameters = vec![ScalarType::Variant; count];
                        linked.signature.by_ref = vec![true; count];
                    }
                    linked.signature.optional = vec![true; count];
                    linked.signature.result = linked.signature.result.or(previous.signature.result);
                }
                external.insert(*import, linked);
            }
        }
        Self::with_storage(
            func,
            &program.com_interfaces,
            Some(program),
            true,
            external,
            NATIVE_LIMITS,
        )
    }
    fn with_storage(
        func: &CalcFunc,
        interfaces: &[calcvba_ir::ComInterface],
        program: Option<&calcvba_ir::CalcProgram>,
        owning: bool,
        extern_calls: std::collections::HashMap<calcvba_ir::ImportId, LinkedCall>,
        limits: LayoutLimits,
    ) -> Result<Self, String> {
        let LayoutLimits {
            arguments: argument_limit,
            slots: slot_limit,
            native_numbers,
        } = limits;
        let storage_type = |ty: &CalcTy| {
            if native_numbers {
                native_scalar_type(ty)
            } else {
                scalar_type(ty)
            }
        };
        let globals = program.map_or(&[][..], |p| &p.globals);
        let functions = program.map_or(&[][..], |p| &p.funcs);
        let owning_event_handler = owning
            && !native_numbers
            && program.is_some_and(|program| {
                program.event_routes.iter().any(|route| {
                    program
                        .funcs
                        .get(route.handler)
                        .is_some_and(|handler| std::ptr::eq(handler, func))
                })
            });
        let record_layouts = program.map_or(&[][..], |p| &p.record_layouts);
        let classes = program.map_or(&[][..], |p| &p.classes);
        use calcvba_com::{TypeLibParamType as P, TypeLibWireType};
        let mut host_calls = std::collections::HashMap::new();
        for block in &func.blocks {
            for inst in &block.instrs {
                let CalcInst::ComCallEarly {
                    method,
                    invoke_kind,
                    args,
                    ..
                } = inst
                else {
                    continue;
                };
                let descriptor = interfaces
                    .get(method.iface.0)
                    .and_then(|i| i.com_members())
                    .and_then(|m| m.get(method.member))
                    .ok_or("typed host call has no retained interface descriptor")?;
                let native = descriptor.callconv_is_stdcall
                    || descriptor.is_dual
                    || descriptor.source_typekind.is_some();
                let has_named = args
                    .iter()
                    .any(|arg| matches!(arg, calcvba_ir::CalcCallArg::Named { .. }));
                let native_signature = if native {
                    if !owning {
                        return Err("native typed COM requires an owning activation".into());
                    }
                    Some(
                        (!has_named)
                            .then(|| {
                                calcvba_com::typed_slots::plan::visible_signature(
                                    descriptor,
                                    args.len(),
                                )
                            })
                            .flatten()
                            .or_else(|| {
                                calcvba_com::typed_slots::plan::service_signature_args(
                                    descriptor,
                                    args.len(),
                                    has_named,
                                )
                            })
                            .ok_or("unsupported native typed COM signature")?,
                    )
                } else {
                    None
                };
                let from_param = |ty| match ty {
                    P::Long => Some(ScalarType::Long),
                    P::Double => Some(ScalarType::Double),
                    P::Boolean => Some(ScalarType::Boolean),
                    P::String => Some(ScalarType::String),
                    P::Variant => Some(ScalarType::Variant),
                    P::Object => Some(ScalarType::HostObject),
                    _ => None,
                };
                let parameters = if let Some((parameters, _)) = &native_signature {
                    parameters.clone()
                } else {
                    descriptor
                        .parameter_types
                        .iter()
                        .copied()
                        .enumerate()
                        .map(|(i, ty)| {
                            let ty =
                                from_param(ty).ok_or("unsupported typed host argument carrier")?;
                            Ok(if let Some(Some(iid)) = descriptor.parameter_iids.get(i) {
                                ScalarType::Interface(iid_bytes(*iid))
                            } else {
                                ty
                            })
                        })
                        .collect::<Result<Vec<_>, &str>>()?
                };
                let result = if let Some((_, result)) = &native_signature {
                    *result
                } else {
                    match descriptor.return_type {
                        Some(ty) => {
                            from_param(ty).ok_or("unsupported typed host result carrier")?
                        }
                        None => ScalarType::Void,
                    }
                };
                if descriptor.invoke_kind != *invoke_kind
                    || (!native && parameters.len() > MAX_TYPED_ARGS)
                    || (!native && descriptor.parameter_optional.iter().any(|p| *p))
                    || (!native
                        && descriptor
                            .parameter_wire_types
                            .iter()
                            .zip(&descriptor.parameter_types)
                            .any(|(wire, ty)| {
                                !matches!(wire, TypeLibWireType::Automation(p) if p == ty)
                                    && !matches!(wire, TypeLibWireType::InterfacePointer { .. })
                            }))
                {
                    return Err("invalid typed host member signature".into());
                }
                let result_iid = match &descriptor.return_wire_type {
                    Some(TypeLibWireType::InterfacePointer { name })
                        if name.eq_ignore_ascii_case("IDispatch")
                            || name.eq_ignore_ascii_case("IUnknown") =>
                    {
                        None
                    }
                    Some(TypeLibWireType::InterfacePointer { name }) => {
                        let bare = name.rsplit('.').next().unwrap_or(name);
                        let matched = interfaces
                            .iter()
                            .find(|i| i.name().eq_ignore_ascii_case(name))
                            .or_else(|| {
                                interfaces.iter().find(|i| {
                                    i.name()
                                        .rsplit('.')
                                        .next()
                                        .is_some_and(|n| n.eq_ignore_ascii_case(bare))
                                })
                            });
                        Some(
                            matched
                                .and_then(|i| match i {
                                    calcvba_ir::ComInterface::Com(meta) => meta.iid,
                                    _ => None,
                                })
                                .map(iid_bytes)
                                .ok_or("host result has no retained nominal interface")?,
                        )
                    }
                    Some(TypeLibWireType::Automation(p)) if Some(*p) != descriptor.return_type => {
                        return Err("typed host result wire mismatch".into());
                    }
                    _ => None,
                };
                if !owning
                    && matches!(
                        result,
                        ScalarType::HostObject | ScalarType::String | ScalarType::Variant
                    )
                {
                    return Err("owning member results require an owning frame".into());
                }
                let iid = descriptor
                    .interface_iid
                    .ok_or("typed host slot requires interface identity")?;
                let mut bytes = [0u8; 16];
                bytes[..4].copy_from_slice(&iid.data1.to_le_bytes());
                bytes[4..6].copy_from_slice(&iid.data2.to_le_bytes());
                bytes[6..8].copy_from_slice(&iid.data3.to_le_bytes());
                bytes[8..].copy_from_slice(&iid.data4);
                let slot = calcvba_com::typed_slots::plan::table_slot(
                    descriptor,
                    interfaces[method.iface.0]
                        .com_members()
                        .ok_or("typed host interface is missing")?,
                )
                .ok_or("typed host table index is missing or exceeds declared table")?;
                let plan = HostCallPlan {
                    native: native.then(|| descriptor.clone()),
                    iid: bytes,
                    slot,
                    long_argument: parameters == [ScalarType::Long] && result == ScalarType::Double,
                    parameters,
                    result,
                    result_iid,
                };
                if let Some(old) = host_calls.get_mut(method) {
                    let old: &mut HostCallPlan = old;
                    if old.parameters.len() < plan.parameters.len() {
                        old.parameters = plan.parameters;
                    }
                } else {
                    host_calls.insert(*method, plan);
                }
            }
        }
        let mut default_calls = std::collections::HashMap::new();
        let mut default_faults = std::collections::HashMap::new();
        if owning {
            for interface in interfaces {
                for member in interface.com_members().into_iter().flatten().filter(|m| {
                    m.is_default_member
                        && m.invoke_kind == calcvba_com::TypeLibMemberInvokeKind::PropertyGet
                }) {
                    let native = member.callconv_is_stdcall
                        || member.is_dual
                        || member.source_typekind.is_some();
                    let native_signature = native
                        .then(|| {
                            calcvba_com::typed_slots::plan::visible_signature(member, 0).or_else(
                                || calcvba_com::typed_slots::plan::service_signature(member, 0),
                            )
                        })
                        .flatten();
                    if (!native && !member.parameter_types.is_empty())
                        || (native && native_signature.is_none())
                    {
                        if (!native
                            || (calcvba_com::typed_slots::plan::validate(member)
                                && calcvba_com::typed_slots::plan::visible_indices(member)
                                    .iter()
                                    .any(|&i| {
                                        calcvba_com::typed_slots::plan::default_value(member, i)
                                            .is_none()
                                    })))
                            && let Some(iid) = member.interface_iid.map(iid_bytes)
                        {
                            default_faults.insert(iid, 450);
                        }
                        continue;
                    }
                    let result = if let Some((_, result)) = &native_signature {
                        *result
                    } else {
                        match member.return_type {
                            Some(P::Long) => ScalarType::Long,
                            Some(P::Double) => ScalarType::Double,
                            Some(P::Boolean) => ScalarType::Boolean,
                            Some(P::String) => ScalarType::String,
                            Some(P::Variant) => ScalarType::Variant,
                            Some(P::Object) => ScalarType::HostObject,
                            _ => continue,
                        }
                    };
                    let Some(iid) = member.interface_iid.map(iid_bytes) else {
                        continue;
                    };
                    let Some(slot) = calcvba_com::typed_slots::plan::table_slot(
                        member,
                        interface.com_members().unwrap_or(&[]),
                    ) else {
                        continue;
                    };
                    let plan = HostCallPlan {
                        native: native.then(|| member.clone()),
                        iid,
                        slot,
                        long_argument: false,
                        parameters: vec![],
                        result,
                        result_iid: None,
                    };
                    if let Some(old) = default_calls.insert(iid, plan.clone())
                        && old != plan
                    {
                        return Err("ambiguous runtime default member".into());
                    }
                }
            }
        }
        let scalar = |ty: &CalcTy| {
            storage_type(ty)
                .filter(|ty| {
                    owning
                        || !matches!(
                            ty,
                            ScalarType::String
                                | ScalarType::Variant
                                | ScalarType::Record
                                | ScalarType::Array
                        )
                })
                .ok_or_else(|| format!("typed entry carrier {ty:?} is not supported"))
        };
        // An owning frame keeps VBA's narrower numeric types in Variant cells of their
        // declared subtype, as it does for temporaries and project globals.
        let boxed_numeric = |ty: &CalcTy| {
            use calcvba_bundle::NumericCoerceTarget as N;
            if !owning || native_numbers {
                return None;
            }
            Some(match ty {
                CalcTy::Byte => N::Byte,
                CalcTy::Integer => N::Integer,
                CalcTy::LongLong => N::LongLong,
                CalcTy::Single => N::Single,
                CalcTy::Currency => N::Currency,
                CalcTy::Date => N::Date,
                _ => return None,
            })
        };
        let return_scalar = |ty: &CalcTy| {
            if boxed_numeric(ty).is_some() {
                Ok(ScalarType::Variant)
            } else {
                scalar(ty)
            }
        };
        // The owning host activation borrows the session's project storage.
        // Only its locals and temporaries occupy frame slots.
        let frame_slots = func.locals.len().saturating_add(func.temps.len());
        let slot_count = if native_numbers {
            frame_slots.saturating_add(globals.len())
        } else {
            frame_slots
        };
        // Automatic callbacks receive Me in addition to the event source's arguments.
        if (func.param_count > argument_limit && !owning_event_handler)
            || func.param_count > func.locals.len()
            || slot_count > slot_limit
        {
            return Err("typed entry exceeds argument/slot bounds".into());
        }
        let result = func.return_local;
        if result.is_none() && !owning {
            return Err("typed scalar entries require a Function/Property Get result".into());
        }
        let mut calls = std::collections::HashMap::new();
        for inst in func.blocks.iter().flat_map(|b| &b.instrs) {
            if let CalcInst::CallProc { proc, .. } = inst {
                let callee = functions.get(proc.0).ok_or("invalid typed callee")?;
                if callee.param_count > argument_limit || callee.param_count > callee.locals.len() {
                    return Err("typed callee exceeds argument bounds".into());
                }
                let mut by_ref = Vec::new();
                let mut optional = Vec::new();
                let mut parameters = Vec::new();
                for local in &callee.locals[..callee.param_count] {
                    let p = local
                        .param
                        .as_ref()
                        .ok_or("missing callee parameter metadata")?;
                    by_ref.push(p.by_ref);
                    optional.push(p.optional);
                    parameters.push(if boxed_numeric(&local.ty).is_some() {
                        ScalarType::Variant
                    } else {
                        scalar(&local.ty)?
                    });
                }
                let result = callee
                    .return_local
                    .map(|id| {
                        callee
                            .locals
                            .get(id.0)
                            .ok_or_else(|| "invalid callee result".to_string())
                            .and_then(|l| return_scalar(&l.ty))
                    })
                    .transpose()?;
                calls.insert(
                    *proc,
                    CallSignature {
                        parameters,
                        by_ref,
                        optional,
                        result,
                    },
                );
            }
        }
        // Fields live in the instance's Variant cells; a fixed-length String field keeps its
        // width through the IR's coercion on every store, as on the dynamic route.
        if owning
            && classes
                .iter()
                .flat_map(|class| &class.fields)
                .any(|field| native_scalar_type(&field.ty).is_none())
        {
            return Err("typed source class field has no owning carrier".into());
        }
        let mut class_calls = Vec::new();
        if owning {
            for inst in func.blocks.iter().flat_map(|b| &b.instrs) {
                let translated = if native_numbers && index_member_call(inst).is_some() {
                    index_member_call(inst)
                } else if let CalcInst::CallByName {
                    dst,
                    object,
                    name: CalcOperand::Const(CalcConst::Str(name)),
                    calltype,
                    args,
                } = inst
                {
                    let kind = match calltype {
                        CalcOperand::Const(CalcConst::I16(value)) => Some(i32::from(*value)),
                        CalcOperand::Const(CalcConst::I32(value)) => Some(*value),
                        _ => None,
                    };
                    kind.and_then(|kind| match kind {
                        1 => Some(calcvba_com::TypeLibMemberInvokeKind::Method),
                        2 => Some(calcvba_com::TypeLibMemberInvokeKind::PropertyGet),
                        4 => Some(calcvba_com::TypeLibMemberInvokeKind::PropertyPut),
                        8 => Some(calcvba_com::TypeLibMemberInvokeKind::PropertyPutRef),
                        _ => None,
                    })
                    .map(|invoke_kind| CalcInst::ComCallLate {
                        dst: *dst,
                        recv: object.clone(),
                        name: name.clone(),
                        invoke_kind,
                        default_member: false,
                        args: args.clone(),
                    })
                } else {
                    None
                };
                let lookup = translated.as_ref().unwrap_or(inst);
                if let CalcInst::ComCallLate {
                    recv: CalcOperand::Use(place),
                    name,
                    invoke_kind,
                    default_member,
                    args,
                    dst,
                } = lookup
                {
                    let ty = match place {
                        CalcPlace::Local(id) => func.locals.get(id.0).map(|l| &l.ty),
                        CalcPlace::Temp(id) => func.temps.get(id.0),
                        CalcPlace::Global(id) => globals.get(id.0).map(|g| &g.ty),
                    };
                    if matches!(inst, CalcInst::ArrayGet { .. } | CalcInst::ArraySet { .. })
                        && !matches!(ty, Some(CalcTy::Variant | CalcTy::Object(_)))
                    {
                        continue;
                    }
                    let declared = match ty {
                        Some(CalcTy::Object(calcvba_ir::ObjClass::Class(id))) => Some(*id),
                        _ => None,
                    };
                    let interface_name = match ty {
                        Some(CalcTy::Object(calcvba_ir::ObjClass::Iface(id))) => {
                            interfaces.get(id.0).map(|interface| interface.name())
                        }
                        _ => declared
                            .and_then(|id| classes.get(id.0))
                            .filter(|candidate| {
                                classes.iter().any(|class| {
                                    class
                                        .implements
                                        .iter()
                                        .any(|name| name.eq_ignore_ascii_case(&candidate.name))
                                })
                            })
                            .map(|class| class.name.as_str()),
                    };
                    for (index, class) in classes.iter().enumerate() {
                        let id = calcvba_ir::ClassId(index);
                        if let Some(interface) = interface_name {
                            if !class.name.eq_ignore_ascii_case(interface)
                                && !class
                                    .implements
                                    .iter()
                                    .any(|name| name.eq_ignore_ascii_case(interface))
                            {
                                continue;
                            }
                        } else if declared.is_some_and(|declared| declared != id) {
                            continue;
                        }
                        let methods: Vec<_> = class
                            .methods
                            .iter()
                            .filter(|m| {
                                (if matches!(inst, CalcInst::CallByName { .. }) {
                                    m.externally_visible
                                } else {
                                    declared.is_some()
                                        || interface_name.is_some()
                                        || m.externally_visible
                                }) && (if *default_member {
                                    m.is_default_member
                                } else {
                                    m.name.eq_ignore_ascii_case(name)
                                }) && (matches!(inst, CalcInst::ArraySet { .. })
                                    && matches!(
                                        m.kind,
                                        calcvba_bundle::ProjectMemberKind::PropertySet
                                    )
                                    || matches!(
                                        (m.kind, invoke_kind),
                                        (
                                            calcvba_bundle::ProjectMemberKind::Method,
                                            calcvba_com::TypeLibMemberInvokeKind::Method
                                        ) | (
                                            calcvba_bundle::ProjectMemberKind::PropertyGet,
                                            calcvba_com::TypeLibMemberInvokeKind::PropertyGet
                                        )
                                    )
                                    // A late-bound read (`v = o.Keys`) invokes with
                                    // DISPATCH_METHOD Or DISPATCH_PROPERTYGET: it reaches a
                                    // Function as well as a Property Get.
                                    || (matches!(
                                        (m.kind, invoke_kind),
                                        (
                                            calcvba_bundle::ProjectMemberKind::Method,
                                            calcvba_com::TypeLibMemberInvokeKind::PropertyGet
                                        )
                                    ) && functions
                                        .get(m.proc.0)
                                        .is_some_and(|func| func.return_local.is_some()))
                                    // `x = o.P(n)` looks like a method call and reaches a
                                    // Property Get with a parameter too.
                                    || (dst.is_some()
                                        && matches!(inst, CalcInst::ComCallLate { .. })
                                        && matches!(
                                            (m.kind, invoke_kind),
                                            (
                                                calcvba_bundle::ProjectMemberKind::PropertyGet,
                                                calcvba_com::TypeLibMemberInvokeKind::Method
                                            )
                                        ))
                                    || matches!(
                                        (m.kind, invoke_kind),
                                        (
                                            calcvba_bundle::ProjectMemberKind::PropertyLet,
                                            calcvba_com::TypeLibMemberInvokeKind::PropertyPut
                                        ) | (
                                            calcvba_bundle::ProjectMemberKind::PropertySet,
                                            calcvba_com::TypeLibMemberInvokeKind::PropertyPutRef
                                        )
                                    ))
                            })
                            .collect();
                        // A default member read with no arguments (`v = x`, a Let of an
                        // object) reaches only a default member that needs none; one with a
                        // required parameter (a Dictionary's `Item(Key)`) raises instead.
                        let methods: Vec<_> = if *default_member && args.is_empty() {
                            methods
                                .into_iter()
                                .filter(|m| {
                                    functions.get(m.proc.0).is_some_and(|func| {
                                        func.locals
                                            .iter()
                                            .take(func.param_count)
                                            .skip(crate::hidden_me_receiver_param_count(func))
                                            .all(|local| {
                                                local
                                                    .param
                                                    .as_ref()
                                                    .is_some_and(|p| p.optional || p.variadic)
                                            })
                                    })
                                })
                                .collect()
                        } else {
                            methods
                        };
                        if methods.is_empty() {
                            if declared.is_some()
                                && interface_name.is_none()
                                && !matches!(inst, CalcInst::CallByName { .. })
                            {
                                return Err("unresolved typed source class member".into());
                            }
                            continue;
                        }
                        if args.iter().any(|a| {
                            !matches!(
                                a,
                                calcvba_ir::CalcCallArg::Operand(_)
                                    | calcvba_ir::CalcCallArg::ByRef(_)
                                    | calcvba_ir::CalcCallArg::Omitted
                            )
                        }) {
                            return Err("named source class arguments remain open".into());
                        }
                        for method in methods {
                            calls.insert(
                                method.proc,
                                call_signature_with(
                                    functions.get(method.proc.0).ok_or("invalid class method")?,
                                    if native_numbers {
                                        native_scalar_type
                                    } else {
                                        scalar_type
                                    },
                                )?,
                            );
                            class_calls.push((inst.clone(), method.proc, id));
                        }
                    }
                }
            }
        }
        let mut class_news = std::collections::HashMap::new();
        if owning {
            for class in classes {
                if let Some(proc) = class.terminate {
                    calls.insert(
                        proc,
                        call_signature(functions.get(proc.0).ok_or("invalid class finalizer")?)?,
                    );
                }
            }
            for inst in func.blocks.iter().flat_map(|b| &b.instrs) {
                if let CalcInst::NewObject { class, .. } | CalcInst::Predeclared { class, .. } =
                    inst
                {
                    let plan = classes.get(class.0).ok_or("invalid class constructor")?;
                    if matches!(inst, CalcInst::Predeclared { .. })
                        && !plan
                            .fields
                            .iter()
                            .any(|field| field.token == calcvba_bundle::HOST_DOCUMENT_FIELD)
                    {
                        return Err("owning predeclared instances require an explicitly bound host document".into());
                    }
                    class_news.insert(*class, plan.initialize);
                    if let Some(proc) = plan.initialize {
                        calls.insert(
                            proc,
                            call_signature(
                                functions.get(proc.0).ok_or("invalid class initializer")?,
                            )?,
                        );
                    }
                }
            }
        }
        let mut boxed_locals = Vec::new();
        let mut boxed_parameters = Vec::new();
        let mut boxed_event_parameters = Vec::new();
        let mut physical = func
            .locals
            .iter()
            .enumerate()
            .map(|(index, local)| {
                if result.is_some_and(|slot| slot.0 == index) {
                    return_scalar(&local.ty).map(Some)
                } else if let Some(target) = boxed_numeric(&local.ty)
                    && !(owning_event_handler
                        && index < func.param_count
                        && matches!(local.ty, CalcTy::Integer | CalcTy::Single))
                {
                    if index < func.param_count {
                        boxed_parameters.push((index, target));
                    } else {
                        boxed_locals.push((index, target));
                    }
                    Ok(Some(ScalarType::Variant))
                } else if owning_event_handler
                    && index < func.param_count
                    && matches!(local.ty, CalcTy::Integer | CalcTy::Single)
                {
                    let carrier = if local.ty == CalcTy::Integer {
                        ScalarType::Integer
                    } else {
                        ScalarType::Single
                    };
                    boxed_event_parameters.push((index, carrier));
                    Ok(Some(ScalarType::Variant))
                } else {
                    scalar(&local.ty).map(Some)
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        let escapes = calcvba_ir::escape_facts(func);
        let mut integer_writers = std::collections::HashMap::<usize, usize>::new();
        for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
            if let Some(CalcPlace::Temp(id)) = instruction_destination(inst) {
                *integer_writers.entry(id.0).or_default() += 1;
            }
        }
        let mut integer_constants = std::collections::HashMap::<usize, i16>::new();
        loop {
            let mut changed = false;
            for inst in func.blocks.iter().flat_map(|b| &b.instrs) {
                let (dst, value) = match inst {
                    CalcInst::Assign {
                        dst: CalcPlace::Temp(dst),
                        value: CalcOperand::Const(CalcConst::I16(value)),
                    } => (*dst, Some(*value)),
                    CalcInst::Neg {
                        dst: CalcPlace::Temp(dst),
                        src,
                        ..
                    } => {
                        let value = match src {
                            CalcOperand::Const(CalcConst::I16(value)) => Some(*value),
                            CalcOperand::Use(CalcPlace::Temp(id)) => {
                                integer_constants.get(&id.0).copied()
                            }
                            _ => None,
                        }
                        .and_then(i16::checked_neg);
                        (*dst, value)
                    }
                    _ => continue,
                };
                if owning
                    && func.temps.get(dst.0) == Some(&CalcTy::Integer)
                    && integer_writers.get(&dst.0) == Some(&1)
                    && !escapes.temps[dst.0]
                    && let Some(value) = value
                    && integer_constants.insert(dst.0, value).is_none()
                {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let literal_integer_temps: std::collections::HashSet<_> = integer_constants
            .keys()
            .map(|id| func.locals.len() + id)
            .collect();
        physical.extend(func.temps.iter().enumerate().map(|(index, ty)| {
            if literal_integer_temps.contains(&(func.locals.len() + index)) {
                return Some(ScalarType::Long);
            }
            if native_numbers && matches!(ty, CalcTy::FixedStr(_)) {
                let destination = CalcPlace::Temp(calcvba_ir::TempId(index));
                let writers: Vec<_> = func
                    .blocks
                    .iter()
                    .flat_map(|b| &b.instrs)
                    .filter(|i| instruction_destination(i) == Some(destination))
                    .collect();
                if !writers.is_empty()
                    && writers.iter().all(|i| {
                        matches!(
                            i,
                            CalcInst::RecordGet { .. }
                                | CalcInst::Coerce {
                                    target: calcvba_ir::CalcCoerceTarget::FixedStr(_),
                                    ..
                                }
                        )
                    })
                {
                    return Some(ScalarType::String);
                }
            }
            if !owning && *ty == CalcTy::Variant {
                None
            } else if owning && matches!(ty, CalcTy::FixedStr(_)) {
                // The IR coerces each store to the declared width.
                Some(ScalarType::String)
            } else if owning
                && !native_numbers
                && matches!(
                    ty,
                    CalcTy::Byte
                        | CalcTy::Integer
                        | CalcTy::LongLong
                        | CalcTy::Single
                        | CalcTy::Currency
                        | CalcTy::Date
                        | CalcTy::Decimal
                )
            {
                Some(ScalarType::Variant)
            } else {
                storage_type(ty)
            }
        }));
        let global_base = physical.len();
        let mut boxed_global_numbers = std::collections::HashMap::new();
        let mut unsupported_globals = std::collections::HashSet::new();
        for (i, global) in globals.iter().enumerate() {
            let carrier = storage_type(&global.ty).unwrap_or_else(|| {
                if owning
                    && !native_numbers
                    && let Some(target) = crate::declared_numeric_target(&global.ty)
                {
                    boxed_global_numbers.insert(global_base + i, target);
                    return ScalarType::Variant;
                }
                // A placeholder for an unused global. slot() checks access before execution.
                unsupported_globals.insert(i);
                ScalarType::Long
            });
            physical.push(Some(carrier));
        }
        // Widening arithmetic is semantically Variant, but numeric operands
        // with at least one Double prove a Double payload. Specialize only compiler temporaries whose writers
        // prove Double; never a user-declared Variant or Long-only widening.
        loop {
            let mut changed = false;
            for block in &func.blocks {
                for inst in &block.instrs {
                    let source_result = match inst {
                        CalcInst::CallNative {
                            dst: Some(CalcPlace::Temp(id)),
                            callee:
                                calcvba_ir::CalcNativeCallee::Builtin(
                                    calcvba_bundle::NativeImplId::CreateObject
                                    | calcvba_bundle::NativeImplId::NewComObject
                                    | calcvba_bundle::NativeImplId::AppObject,
                                ),
                            ..
                        } if owning => Some((*id, Some(ScalarType::HostObject))),
                        CalcInst::Not {
                            dst: CalcPlace::Temp(id),
                            src,
                        } => physical_operand_type(func, &physical, global_base, src)
                            .filter(|ty| matches!(ty, ScalarType::Boolean | ScalarType::Long))
                            .map(|ty| (*id, Some(ty))),
                        CalcInst::Logical {
                            dst: CalcPlace::Temp(id),
                            lhs,
                            rhs,
                            ..
                        } => physical_operand_type(func, &physical, global_base, lhs)
                            .zip(physical_operand_type(func, &physical, global_base, rhs))
                            .and_then(|(left, right)| logical_type(left, right))
                            .map(|ty| (*id, Some(ty))),
                        CalcInst::CallProc {
                            dst: Some(CalcPlace::Temp(id)),
                            proc,
                            ..
                        } => Some((*id, calls.get(proc).and_then(|c| c.result))),
                        CalcInst::CallExtern {
                            dst: Some(CalcPlace::Temp(id)),
                            import,
                            ..
                        } => Some((
                            *id,
                            extern_calls.get(import).and_then(|c| c.signature.result),
                        )),
                        _ => None,
                    };
                    if let Some((id, next)) = source_result {
                        let index = func
                            .locals
                            .len()
                            .checked_add(id.0)
                            .ok_or("invalid temp index")?;
                        let slot = physical.get_mut(index).ok_or("invalid temp index")?;
                        if slot.is_none() || *slot == Some(ScalarType::Variant) {
                            changed |= next.is_some() && next != *slot;
                            *slot = next;
                        }
                    }
                    if let CalcInst::ComCallEarly {
                        dst: Some(CalcPlace::Temp(id)),
                        method,
                        ..
                    } = inst
                        && host_calls.contains_key(method)
                    {
                        let index = func
                            .locals
                            .len()
                            .checked_add(id.0)
                            .ok_or("invalid temp index")?;
                        let slot = physical.get_mut(index).ok_or("invalid temp index")?;
                        let next = Some(host_calls[method].result);
                        if (slot.is_none() || *slot == Some(ScalarType::Variant)) && next != *slot {
                            *slot = next;
                            changed = true;
                        }
                    }
                    if let CalcInst::Arith {
                        dst: CalcPlace::Temp(id),
                        lhs,
                        rhs,
                        mode: NumericMode::Widening,
                        ..
                    } = inst
                    {
                        let index = func
                            .locals
                            .len()
                            .checked_add(id.0)
                            .ok_or("invalid temp index")?;
                        let Some(slot) = physical.get(index) else {
                            return Err("invalid temp index".into());
                        };
                        if slot.is_some() && *slot != Some(ScalarType::Variant) {
                            continue;
                        }
                        let ty = |o: &CalcOperand| match o {
                            CalcOperand::Use(CalcPlace::Local(i)) if i.0 < func.locals.len() => {
                                physical[i.0]
                            }
                            CalcOperand::Use(CalcPlace::Temp(i)) => func
                                .locals
                                .len()
                                .checked_add(i.0)
                                .and_then(|i| physical.get(i))
                                .copied()
                                .flatten(),
                            CalcOperand::Use(CalcPlace::Global(i)) => {
                                physical.get(global_base + i.0).copied().flatten()
                            }
                            CalcOperand::Const(CalcConst::F64(_)) => Some(ScalarType::Double),
                            CalcOperand::Const(CalcConst::I16(_) | CalcConst::I32(_)) => {
                                Some(ScalarType::Long)
                            }
                            _ => None,
                        };
                        let (left, right) = (ty(lhs), ty(rhs));
                        let numeric =
                            |ty| matches!(ty, Some(ScalarType::Long | ScalarType::Double));
                        if numeric(left)
                            && numeric(right)
                            && (left == Some(ScalarType::Double)
                                || right == Some(ScalarType::Double))
                        {
                            physical[index] = Some(ScalarType::Double);
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        if let Some(index) = physical.iter().position(Option::is_none) {
            let ty = func
                .locals
                .iter()
                .map(|l| &l.ty)
                .chain(func.temps.iter())
                .chain(globals.iter().map(|g| &g.ty))
                .nth(index);
            return Err(format!(
                "typed entry {} has an unsupported carrier at slot {index}: {ty:?}",
                func.name
            ));
        }
        let slots = physical
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or("typed entry has an unproven carrier")?;
        let parameters = slots[..func.param_count].to_vec();
        let mut record_slots = std::collections::HashMap::new();
        let mut array_slots = std::collections::HashMap::new();
        let mut array_record_slots = std::collections::HashMap::new();
        for (index, ty) in func
            .locals
            .iter()
            .map(|l| &l.ty)
            .chain(func.temps.iter())
            .chain(globals.iter().map(|g| &g.ty))
            .enumerate()
        {
            if let CalcTy::Record(id) = ty {
                let fields = record_layouts
                    .get(id.0)
                    .ok_or("missing typed record layout")?;
                record_slots.insert(index, calcvba_bundle::vba_record_layout_for_fields(fields)?);
            }
            if let CalcTy::Array(element, _) = ty {
                if let CalcTy::Record(id) = element.as_ref() {
                    let fields = record_layouts
                        .get(id.0)
                        .ok_or("missing array record layout")?;
                    array_record_slots.insert(
                        index,
                        (*id, calcvba_bundle::vba_record_layout_for_fields(fields)?),
                    );
                }
                use calcvba_runtime::safe_array::*;
                let vt = match element.as_ref() {
                    CalcTy::Variant => VT_VARIANT_VALUE,
                    CalcTy::Byte => VT_UI1_VALUE,
                    CalcTy::Integer => VT_I2_VALUE,
                    CalcTy::Long => VT_I4_VALUE,
                    CalcTy::LongLong => VT_I8_VALUE,
                    CalcTy::Single => VT_R4_VALUE,
                    CalcTy::Double => VT_R8_VALUE,
                    CalcTy::Currency => VT_CY_VALUE,
                    CalcTy::Date => VT_DATE_VALUE,
                    CalcTy::Decimal => VT_DECIMAL_VALUE,
                    CalcTy::Bool => VT_BOOL_VALUE,
                    CalcTy::Str | CalcTy::FixedStr(_) => VT_BSTR_VALUE,
                    CalcTy::Object(_) => VT_DISPATCH_VALUE,
                    CalcTy::Record(_) => VT_RECORD_VALUE,
                    _ => return Err("unsupported typed array element metadata".into()),
                };
                array_slots.insert(index, vt);
            }
        }
        let slot_iids = func
            .locals
            .iter()
            .map(|l| &l.ty)
            .chain(func.temps.iter())
            .chain(globals.iter().map(|g| &g.ty))
            .enumerate()
            .filter_map(|(index, ty)| {
                let CalcTy::Object(calcvba_ir::ObjClass::ComIface(id)) = ty else {
                    return None;
                };
                Some((|| {
                    let Some(calcvba_ir::ComInterface::Com(meta)) = interfaces.get(id.0) else {
                        return Err("typed object slot has no interface descriptor");
                    };
                    Ok((
                        index,
                        iid_bytes(
                            meta.iid
                                .ok_or("typed object slot has no interface identity")?,
                        ),
                    ))
                })())
            })
            .collect::<Result<std::collections::HashMap<_, _>, _>>()?;
        if func.locals[..func.param_count].iter().any(|local| {
            matches!(local.ty, CalcTy::Object(calcvba_ir::ObjClass::Iface(_)))
                || (!owning && matches!(local.ty, CalcTy::Object(calcvba_ir::ObjClass::Class(_))))
        }) {
            return Err("typed project-object parameter ABI remains open".into());
        }
        let parameter_iids = (0..func.param_count)
            .map(|i| slot_iids.get(&i).copied())
            .collect();
        if !owning && parameters.contains(&ScalarType::Boolean) {
            return Err("typed Boolean parameter ABI remains open".into());
        }
        for local in func.locals.iter().take(func.param_count) {
            let p = local.param.as_ref().ok_or("missing parameter metadata")?;
            if (p.by_ref || p.optional || p.variadic) && !owning {
                return Err("typed entry requires required ByVal parameters".into());
            }
        }
        let specialized_variant_temps = func
            .temps
            .iter()
            .enumerate()
            .filter(|(i, ty)| {
                **ty == CalcTy::Variant && slots[func.locals.len() + i] != ScalarType::Variant
            })
            .map(|(i, _)| func.locals.len() + i)
            .collect();
        let mut assignment_iids = std::collections::HashMap::new();
        let mut assignment_classes = std::collections::HashMap::new();
        if owning {
            for inst in func.blocks.iter().flat_map(|b| &b.instrs) {
                let target_type_name = match inst {
                    CalcInst::ValidateAssignment {
                        target_type_name,
                        target_kind,
                        ..
                    } if *target_kind != calcvba_bundle::AssignmentTargetKind::Scalar => {
                        target_type_name
                    }
                    CalcInst::TypeOfIs { type_name, .. } => type_name,
                    _ => continue,
                };
                {
                    let bare = target_type_name
                        .rsplit('.')
                        .next()
                        .unwrap_or(target_type_name);
                    if let Some(class) = classes.iter().find(|class| {
                        class.name.eq_ignore_ascii_case(target_type_name)
                            || (!target_type_name.contains('.')
                                && class
                                    .name
                                    .rsplit('.')
                                    .next()
                                    .is_some_and(|name| name.eq_ignore_ascii_case(bare)))
                            || program.is_some_and(|p| {
                                format!("{}.{}", p.unit_name, class.name)
                                    .eq_ignore_ascii_case(target_type_name)
                            })
                    }) {
                        assignment_classes.insert(target_type_name.clone(), class.name.clone());
                        assignment_iids.insert(target_type_name.clone(), None);
                        continue;
                    }
                    if let Some(class) = calcvba_lib::objects::class_name(target_type_name) {
                        assignment_classes.insert(target_type_name.clone(), class.to_string());
                    }
                    let iid = if bare.is_empty()
                        || bare.eq_ignore_ascii_case("Object")
                        || bare.eq_ignore_ascii_case("Variant")
                        || target_type_name.eq_ignore_ascii_case("VBA.Collection")
                        || target_type_name.eq_ignore_ascii_case("Collection")
                        || calcvba_lib::objects::class_name(target_type_name).is_some()
                    {
                        None
                    } else {
                        let exact = interfaces
                            .iter()
                            .any(|i| i.name().eq_ignore_ascii_case(target_type_name));
                        let candidates: Vec<_> = interfaces
                            .iter()
                            .filter(|i| {
                                if exact {
                                    i.name().eq_ignore_ascii_case(target_type_name)
                                } else {
                                    !target_type_name.contains('.')
                                        && i.name()
                                            .rsplit('.')
                                            .next()
                                            .is_some_and(|n| n.eq_ignore_ascii_case(bare))
                                }
                            })
                            .filter_map(|i| match i {
                                calcvba_ir::ComInterface::Com(meta) => meta.iid,
                                _ => None,
                            })
                            .collect();
                        let first = *candidates
                            .first()
                            .ok_or("owning assignment has no interface identity")?;
                        if candidates.iter().any(|iid| *iid != first) {
                            return Err("ambiguous owning assignment interface".into());
                        }
                        let mut bytes = [0; 16];
                        bytes[..4].copy_from_slice(&first.data1.to_le_bytes());
                        bytes[4..6].copy_from_slice(&first.data2.to_le_bytes());
                        bytes[6..8].copy_from_slice(&first.data3.to_le_bytes());
                        bytes[8..].copy_from_slice(&first.data4);
                        Some(bytes)
                    };
                    assignment_iids.insert(target_type_name.clone(), iid);
                }
            }
        }
        let local_variant_cells = slots[..global_base]
            .iter()
            .filter(|ty| **ty == ScalarType::Variant)
            .count();
        let layout = Self {
            // Only class imports can construct a Collection. Looking up every
            // imported function in the VBA library repeats a full export scan
            // for every procedure in the project.
            library_news: program
                .into_iter()
                .flat_map(|p| p.imports.iter().enumerate())
                .filter_map(|(i, import)| {
                    if !matches!(import.token, calcvba_bundle::ExportToken::Class { .. })
                        || !import.unit.eq_ignore_ascii_case("VBA")
                    {
                        return None;
                    }
                    let library = calcvba_bundle::vba_library_bundle();
                    library.exports.iter().any(|export| {
                        export.token.matches(&import.token)
                            && matches!(export.target, calcvba_bundle::ExportTarget::Class(id)
                                if library.classes.get(id).is_some_and(|c| c.name.eq_ignore_ascii_case("Collection")))
                    }).then_some(calcvba_ir::ImportId(i))
                })
                .collect(),
            parameter_classes: func.locals[..func.param_count]
                .iter()
                .map(|l| {
                    if let CalcTy::Object(calcvba_ir::ObjClass::Class(id)) = l.ty {
                        classes.get(id.0).map(|c| c.name.clone())
                    } else {
                        None
                    }
                })
                .collect(),
            assignment_classes,
            class_calls,
            class_news,
            param_array: func.locals[..func.param_count]
                .iter()
                .position(|l| l.param.as_ref().is_some_and(|p| p.variadic)),
            record_slots,
            array_record_slots,
            array_slots,
            result: result
                .map(|id| slots.get(id.0).copied().ok_or("invalid return slot"))
                .transpose()?
                .unwrap_or(ScalarType::Void),
            has_result: result.is_some(),
            by_ref_parameters: func.locals[..func.param_count]
                .iter()
                .map(|l| l.param.as_ref().is_some_and(|p| p.by_ref))
                .collect(),
            optional_parameters: func.locals[..func.param_count]
                .iter()
                .map(|l| l.param.as_ref().is_some_and(|p| p.optional))
                .collect(),
            calls,
            extern_calls,
            slots,
            local_count: func.locals.len(),
            parameters,
            parameter_iids,
            slot_iids,
            return_slot: result.map_or(usize::MAX, |id| id.0),
            boxed_numeric_result: result
                .and_then(|id| func.locals.get(id.0))
                .and_then(|local| boxed_numeric(&local.ty)),
            boxed_locals,
            boxed_parameters,
            boxed_event_parameters,
            specialized_variant_temps,
            literal_integer_temps,
            host_calls,
            default_calls,
            default_faults,
            local_variant_cells,
            global_base,
            assignment_iids,
            unsupported_globals,
            boxed_global_numbers,
            owning,
            native_numbers,
        };
        if !owning
            && matches!(
                layout.result,
                ScalarType::Boolean
                    | ScalarType::HostObject
                    | ScalarType::String
                    | ScalarType::Variant
                    | ScalarType::Void
                    | ScalarType::Record
                    | ScalarType::Array
            )
        {
            return Err("typed Boolean/object result ABI remains open".into());
        }
        let ids = func
            .blocks
            .iter()
            .map(|b| b.id)
            .collect::<std::collections::HashSet<_>>();
        if ids.len() != func.blocks.len() || !ids.contains(&func.entry) {
            return Err("invalid typed block identity".into());
        }
        for block in &func.blocks {
            if block.fault_target.is_some_and(|id| !ids.contains(&id))
                || calcvba_ir::terminator_successors(&block.terminator)
                    .iter()
                    .any(|id| !ids.contains(id))
            {
                return Err("invalid typed block target".into());
            }
            for inst in &block.instrs {
                layout
                    .check(inst)
                    .map_err(|e| format!("typed entry {}: {e}; instruction {inst:?}", func.name))?;
            }
            match &block.terminator {
                CalcTerminator::Jump(_)
                | CalcTerminator::Return
                | CalcTerminator::FaultDispatch { .. }
                | CalcTerminator::Unreachable => {}
                CalcTerminator::GoSub { .. } | CalcTerminator::GoSubReturn if native_numbers => {}
                // Native code returns `native_export::END_STATUS`, which passes every On Error
                // handler; the export wrapper resets the project.
                CalcTerminator::Halt if native_numbers => {}
                CalcTerminator::Resume
                | CalcTerminator::ResumeNext
                | CalcTerminator::ResumeLabel(_)
                    if owning => {}
                CalcTerminator::Raise {
                    number,
                    source,
                    description,
                    help_file,
                    help_context,
                    ..
                } if owning => {
                    if layout.operand_type(number)? != ScalarType::Long
                        || help_context
                            .as_ref()
                            .is_some_and(|o| layout.operand_type(o) != Ok(ScalarType::Long))
                        || [source, description, help_file].iter().any(|o| {
                            o.as_ref().is_some_and(|o| {
                                !layout.native_numbers
                                    && !matches!(
                                        o,
                                        CalcOperand::Const(CalcConst::Str(_) | CalcConst::NullStr)
                                    )
                            })
                        })
                    {
                        return Err(
                            "typed Raise requires Long number/help and constant text".into()
                        );
                    }
                }
                CalcTerminator::Branch { cond, .. }
                    if layout.operand_type(cond)? == ScalarType::Boolean => {}
                _ => return Err("typed entry terminator requires the dynamic runtime".into()),
            }
        }
        Ok(layout)
    }
    pub fn owns_values(&self) -> bool {
        self.owning
    }
    pub fn slot(&self, place: CalcPlace) -> Result<usize, String> {
        let index = match place {
            CalcPlace::Local(id) if id.0 < self.local_count => id.0,
            CalcPlace::Temp(id) => self
                .local_count
                .checked_add(id.0)
                .ok_or("typed slot overflow")?,
            CalcPlace::Global(id) if !self.unsupported_globals.contains(&id.0) => self
                .global_base
                .checked_add(id.0)
                .ok_or("typed global overflow")?,
            _ => return Err("typed entry cannot access project storage".into()),
        };
        self.slots.get(index).ok_or("typed slot out of bounds")?;
        Ok(index)
    }
    /// Integer literal temporaries may use a Long physical carrier, while their
    /// Variant subtype remains Integer (including the implicit For step).
    pub fn is_integer_literal_operand(&self, value: &CalcOperand) -> bool {
        match value {
            CalcOperand::Const(CalcConst::I16(_)) => true,
            CalcOperand::Use(place) => self
                .slot(*place)
                .is_ok_and(|slot| self.literal_integer_temps.contains(&slot)),
            _ => false,
        }
    }
    pub fn operand_type(&self, value: &CalcOperand) -> Result<ScalarType, String> {
        match value {
            CalcOperand::Use(p) => Ok(self.slots[self.slot(*p)?]),
            CalcOperand::Const(CalcConst::F64(_)) => Ok(ScalarType::Double),
            CalcOperand::Const(CalcConst::I16(_) | CalcConst::I32(_)) => Ok(ScalarType::Long),
            CalcOperand::Const(CalcConst::Bool(_)) => Ok(ScalarType::Boolean),
            CalcOperand::Const(CalcConst::I64(_)) if self.native_numbers => {
                Ok(ScalarType::LongLong)
            }
            CalcOperand::Const(CalcConst::F32(_)) if self.native_numbers => Ok(ScalarType::Single),
            CalcOperand::Const(CalcConst::Currency(_)) if self.native_numbers => {
                Ok(ScalarType::Currency)
            }
            CalcOperand::Const(CalcConst::Date(_)) if self.native_numbers => Ok(ScalarType::Date),
            CalcOperand::Const(CalcConst::Nothing) => Ok(ScalarType::HostObject),
            CalcOperand::Const(CalcConst::Str(_) | CalcConst::NullStr) if self.owning => {
                Ok(ScalarType::String)
            }
            CalcOperand::Const(CalcConst::Empty | CalcConst::Null | CalcConst::Missing)
                if self.owning =>
            {
                Ok(ScalarType::Variant)
            }
            _ => Err("typed operand requires the dynamic runtime".into()),
        }
    }
    pub fn comparison_type(
        &self,
        lhs: &CalcOperand,
        rhs: &CalcOperand,
    ) -> Result<ScalarType, String> {
        let left = self.operand_type(lhs)?;
        let right = self.operand_type(rhs)?;
        if self.owning
            && (left == ScalarType::HostObject
                || right == ScalarType::HostObject
                || left == ScalarType::Variant
                || right == ScalarType::Variant)
        {
            return Ok(ScalarType::Variant);
        }
        if left == ScalarType::HostObject || right == ScalarType::HostObject {
            return Err("typed object value comparison requires default-member semantics".into());
        }
        if left == right {
            if matches!(left, ScalarType::Record | ScalarType::Array) {
                return if self.owning {
                    Ok(ScalarType::Variant)
                } else {
                    Err("aggregate comparison requires value semantics".into())
                };
            }
            return Ok(left);
        }
        if matches!(
            (left, right),
            (ScalarType::Long, ScalarType::Double) | (ScalarType::Double, ScalarType::Long)
        ) {
            return Ok(ScalarType::Double);
        }
        Err("typed comparison requires compatible scalar operands".into())
    }
    fn accepts(&self, dst: CalcPlace, src: &CalcOperand) -> Result<(), String> {
        let slot = self.slot(dst)?;
        let to = self.slots[slot];
        let from = self.operand_type(src)?;
        if self.specialized_variant_temps.contains(&slot) && from != to {
            return Err("specialized temporary needs a proven Double writer".into());
        }
        if to == from
            || (self.native_numbers
                && matches!(
                    (to, from),
                    (ScalarType::HostObject, ScalarType::Variant)
                        | (ScalarType::Variant, ScalarType::HostObject)
                ))
            || (self.owning && !self.native_numbers && to == ScalarType::Variant)
            || (to == ScalarType::Double && from == ScalarType::Long)
            || (self.native_numbers
                && to == ScalarType::Long
                && matches!(from, ScalarType::Integer | ScalarType::Byte))
            || (self.native_numbers
                && to == ScalarType::Variant
                && matches!(
                    from,
                    ScalarType::Long
                        | ScalarType::Double
                        | ScalarType::Boolean
                        | ScalarType::Integer
                        | ScalarType::Byte
                        | ScalarType::LongLong
                        | ScalarType::Single
                        | ScalarType::Currency
                        | ScalarType::Date
                        | ScalarType::String
                ))
        {
            Ok(())
        } else {
            Err("typed narrowing/coercion requires the dynamic runtime".into())
        }
    }
    fn check(&self, inst: &CalcInst) -> Result<(), String> {
        if self.owning
            && let CalcInst::CallByName {
                dst,
                object,
                name,
                calltype,
                args,
            } = inst
        {
            for operand in [object, name, calltype] {
                self.operand_type(operand)?;
            }
            if let Some(dst) = dst {
                self.slot(*dst)?;
            }
            if args.len() > 32 {
                return Err("CallByName exceeds 32 arguments".into());
            }
            for argument in args {
                match argument {
                    calcvba_ir::CalcCallArg::Operand(operand)
                    | calcvba_ir::CalcCallArg::ByValOverride(operand)
                    | calcvba_ir::CalcCallArg::Named {
                        value: operand,
                        by_ref: None,
                        ..
                    } => {
                        self.operand_type(operand)?;
                    }
                    calcvba_ir::CalcCallArg::ByRef(place)
                    | calcvba_ir::CalcCallArg::Named {
                        by_ref: Some(place),
                        ..
                    } => {
                        self.slot(*place)?;
                    }
                    calcvba_ir::CalcCallArg::Omitted | calcvba_ir::CalcCallArg::Const(_) => {}
                }
            }
            return Ok(());
        }
        if let CalcInst::RaiseNumber { number } = inst {
            self.operand_type(number)?;
            return Ok(());
        }
        if let CalcInst::Real {
            dst,
            operands,
            failed,
            ..
        } = inst
        {
            self.slot(*dst)?;
            if let Some(failed) = failed {
                self.slot(*failed)?;
            }
            for operand in operands {
                self.operand_type(operand)?;
            }
            if !self.owning && !self.native_numbers && !value::is_plain_real(inst, self) {
                return Err(
                    "a typed expression on other types requires the dynamic runtime".into(),
                );
            }
            return Ok(());
        }
        if self.native_numbers {
            match inst {
                CalcInst::AsNew { place, .. } => {
                    if self.slots[self.slot(*place)?] != ScalarType::HostObject {
                        return Err("As New requires an Object cell".into());
                    }
                    return Ok(());
                }
                CalcInst::TypeOfIs { dst, object, .. } => {
                    self.slot(*dst)?;
                    self.operand_type(object)?;
                    return Ok(());
                }
                CalcInst::ArrayErase { array, .. } => {
                    self.slot(*array)?;
                    return Ok(());
                }
                CalcInst::ErrFieldSet { src, .. } => {
                    self.operand_type(src)?;
                    return Ok(());
                }

                CalcInst::ArrayLiteral {
                    dst,
                    values,
                    aliases,
                    ..
                } => {
                    self.slot(*dst)?;
                    for alias in aliases.iter().flatten() {
                        self.slot(*alias)?;
                    }
                    for value in values {
                        self.operand_type(value)?;
                    }
                    return Ok(());
                }
                CalcInst::ForEachInit { iter, source } => {
                    self.slot(*iter)?;
                    self.operand_type(source)?;
                    return Ok(());
                }
                CalcInst::ForEachEnd { iter } => {
                    self.slot(*iter)?;
                    return Ok(());
                }
                CalcInst::ForEachNext {
                    iter,
                    item,
                    has_value,
                } => {
                    self.slot(*iter)?;
                    self.slot(*item)?;
                    self.slot(*has_value)?;
                    return Ok(());
                }
                CalcInst::Arith { dst, lhs, rhs, .. } if value::needs_helper(inst, self) => {
                    self.slot(*dst)?;
                    self.operand_type(lhs)?;
                    self.operand_type(rhs)?;
                    return Ok(());
                }
                CalcInst::CallNative {
                    dst,
                    callee: calcvba_ir::CalcNativeCallee::Builtin(_),
                    args,
                } => {
                    if let Some(dst) = dst {
                        self.slot(*dst)?;
                    }
                    for argument in args {
                        match argument {
                            calcvba_ir::CalcCallArg::Operand(operand) => {
                                self.operand_type(operand)?;
                            }
                            calcvba_ir::CalcCallArg::ByRef(place) => {
                                self.slot(*place)?;
                            }
                            calcvba_ir::CalcCallArg::Const(_)
                            | calcvba_ir::CalcCallArg::Omitted => {}
                            _ => return Err("native library named argument is not admitted".into()),
                        }
                    }
                    return Ok(());
                }
                CalcInst::Pow { dst, lhs, rhs } => {
                    self.slot(*dst)?;
                    self.operand_type(lhs)?;
                    self.operand_type(rhs)?;
                    return Ok(());
                }
                _ => {}
            }
        }
        if self.native_numbers
            && let CalcInst::Logical { dst, lhs, rhs, .. } = inst
        {
            self.slot(*dst)?;
            for operand in [lhs, rhs] {
                let ty = self.operand_type(operand)?;
                if !matches!(
                    ty,
                    ScalarType::Long
                        | ScalarType::Double
                        | ScalarType::Boolean
                        | ScalarType::Variant
                ) && !extended_numeric(ty)
                {
                    return Err(
                        "native logical operation requires numeric or Variant inputs".into(),
                    );
                }
            }
            return Ok(());
        }
        if self.native_numbers
            && matches!(
                inst,
                CalcInst::AddrOf { .. }
                    | CalcInst::CallNative {
                        callee: calcvba_ir::CalcNativeCallee::Declare { .. },
                        ..
                    }
            )
        {
            return Ok(()); // The direct native backend checks the exact foreign signature.
        }
        if self.native_numbers {
            let extended = |op: &CalcOperand| self.operand_type(op).is_ok_and(extended_numeric);
            let dst_extended = instruction_destination(inst).is_some_and(|dst| {
                self.slot(dst)
                    .is_ok_and(|i| extended_numeric(self.slots[i]))
            });
            let uses_extended = match inst {
                CalcInst::Assign { value, .. } => extended(value),
                CalcInst::Coerce { src, .. }
                | CalcInst::Box { src, .. }
                | CalcInst::Unbox { src, .. }
                | CalcInst::Truthy { src, .. }
                | CalcInst::Neg { src, .. }
                | CalcInst::Not { src, .. } => extended(src),
                CalcInst::Arith { lhs, rhs, .. }
                | CalcInst::Div { lhs, rhs, .. }
                | CalcInst::Compare { lhs, rhs, .. } => extended(lhs) || extended(rhs),
                _ => false,
            };
            if (dst_extended || uses_extended)
                && matches!(
                    inst,
                    CalcInst::Assign { .. }
                        | CalcInst::Coerce { .. }
                        | CalcInst::Box { .. }
                        | CalcInst::Unbox { .. }
                        | CalcInst::Truthy { .. }
                        | CalcInst::Neg { .. }
                        | CalcInst::Not { .. }
                        | CalcInst::Arith { .. }
                        | CalcInst::Div { .. }
                        | CalcInst::Compare { .. }
                )
            {
                return Ok(());
            }
        }
        if let Some(dst) = instruction_destination(inst)
            && self.literal_integer_temps.contains(&self.slot(dst)?)
            && !matches!(
                inst,
                CalcInst::Assign {
                    value: CalcOperand::Const(CalcConst::I16(_)),
                    ..
                } | CalcInst::Neg { .. }
            )
        {
            return Err("Integer literal temporary has a conflicting writer".into());
        }
        if matches!(inst, CalcInst::Neg { dst, .. } if self.literal_integer_temps.contains(&self.slot(*dst)?))
        {
            return Ok(());
        }
        if self.owning && (iteration::admit(self, inst)? || aggregate::admit(self, inst)?) {
            return Ok(());
        }
        match inst {
            CalcInst::FieldArrayGet {
                dst,
                object,
                indices,
                ..
            } if self.owning => {
                self.slot(*dst)?;
                self.operand_type(object)?;
                for index in indices {
                    self.operand_type(index)?;
                }
                Ok(())
            }
            CalcInst::FieldArraySet {
                object,
                indices,
                value,
                ..
            } if self.owning => {
                self.operand_type(object)?;
                self.operand_type(value)?;
                for index in indices {
                    self.operand_type(index)?;
                }
                Ok(())
            }
            CalcInst::NewExtern { dst, import }
                if self.owning && self.library_news.contains(import) =>
            {
                self.slot(*dst).map(|_| ())
            }
            CalcInst::CallNative {
                dst,
                callee: calcvba_ir::CalcNativeCallee::Builtin(id),
                args,
            } if self.owning && owning_builtin(*id) => {
                if let Some(dst) = dst {
                    self.slot(*dst)?;
                }
                for arg in args {
                    match arg {
                        calcvba_ir::CalcCallArg::Operand(op) => {
                            self.operand_type(op)?;
                        }
                        calcvba_ir::CalcCallArg::ByRef(p) => {
                            self.slot(*p)?;
                        }
                        calcvba_ir::CalcCallArg::Omitted | calcvba_ir::CalcCallArg::Const(_) => {}
                        _ => return Err("named native library arguments remain open".into()),
                    }
                }
                Ok(())
            }
            CalcInst::Predeclared { dst, class }
                if self.owning && self.class_news.contains_key(class) =>
            {
                self.slot(*dst)?;
                Ok(())
            }
            CalcInst::WithEventsGet { dst, owner, .. }
            | CalcInst::WithEventsClearOwner { dst, owner }
                if self.owning =>
            {
                self.slot(*dst)?;
                if !matches!(
                    self.operand_type(owner)?,
                    ScalarType::HostObject | ScalarType::Variant
                ) {
                    return Err("invalid WithEvents owner".into());
                }
                Ok(())
            }
            CalcInst::WithEventsSet {
                dst, owner, value, ..
            } if self.owning => {
                self.slot(*dst)?;
                if !matches!(
                    self.operand_type(owner)?,
                    ScalarType::HostObject | ScalarType::Variant
                ) || !matches!(
                    self.operand_type(value)?,
                    ScalarType::HostObject | ScalarType::Variant
                ) {
                    return Err("invalid WithEvents assignment".into());
                }
                Ok(())
            }
            CalcInst::ComCallLate { dst, .. }
                if self.owning && self.class_calls.iter().any(|(site, _, _)| site == inst) =>
            {
                if let Some(dst) = dst {
                    self.slot(*dst)?;
                }
                Ok(())
            }
            CalcInst::ComCallLate {
                dst, recv, args, ..
            } if self.owning => {
                if !matches!(
                    self.operand_type(recv)?,
                    ScalarType::HostObject | ScalarType::Variant
                ) || args.len()
                    > if self.native_numbers {
                        32
                    } else {
                        MAX_TYPED_ARGS
                    }
                {
                    return Err("invalid dynamic member receiver/arity".into());
                }
                if let Some(dst) = dst {
                    self.slot(*dst)?;
                }
                for arg in args {
                    match arg {
                        calcvba_ir::CalcCallArg::Operand(op)
                        | calcvba_ir::CalcCallArg::ByValOverride(op)
                        | calcvba_ir::CalcCallArg::Named { value: op, .. } => {
                            self.operand_type(op)?;
                        }
                        calcvba_ir::CalcCallArg::ByRef(place) => {
                            self.slot(*place)?;
                        }
                        calcvba_ir::CalcCallArg::Omitted | calcvba_ir::CalcCallArg::Const(_) => {}
                    }
                }
                Ok(())
            }
            CalcInst::NewObject { dst, class }
                if self.owning
                    && self.class_news.contains_key(class)
                    && self.slots[self.slot(*dst)?] == ScalarType::HostObject =>
            {
                Ok(())
            }
            CalcInst::FieldGet { dst, object, .. } if self.owning => {
                self.slot(*dst)?;
                self.operand_type(object).map(|_| ())
            }
            CalcInst::FieldSet { object, value, .. } if self.owning => {
                self.operand_type(object)?;
                self.operand_type(value).map(|_| ())
            }
            CalcInst::CallProc { dst, args, .. } | CalcInst::CallExtern { dst, args, .. } => {
                let value_builtin = matches!(inst, CalcInst::CallExtern { import, .. }
                    if self.extern_calls.get(import).is_some_and(|call| matches!(call.target, LinkedTarget::Builtin(_))));
                let call = match inst {
                    CalcInst::CallProc { proc, .. } => self.calls.get(proc),
                    CalcInst::CallExtern { import, .. } => {
                        self.extern_calls.get(import).map(|c| &c.signature)
                    }
                    _ => None,
                }
                .ok_or("unplanned typed call")?;
                if args.len() > call.parameters.len()
                    || call.parameters[args.len()..]
                        .iter()
                        .zip(&call.optional[args.len()..])
                        .any(|(ty, opt)| !*opt || *ty != ScalarType::Variant)
                {
                    return Err("typed call arity mismatch".into());
                }
                for (i, ((arg, ty), by_ref)) in args
                    .iter()
                    .zip(&call.parameters)
                    .zip(&call.by_ref)
                    .enumerate()
                {
                    if matches!(arg, calcvba_ir::CalcArg::Omitted)
                        && call.optional[i]
                        && *ty == ScalarType::Variant
                    {
                        continue;
                    }
                    let (from, alias) = match arg {
                        calcvba_ir::CalcArg::ByVal(op) => (self.operand_type(op)?, false),
                        calcvba_ir::CalcArg::ByRef(p) => (self.slots[self.slot(*p)?], true),
                        _ => return Err("omitted typed arguments remain open".into()),
                    };
                    let private_variant =
                        (self.owning || value_builtin) && !alias && *ty == ScalarType::Variant;
                    let private_object = self.owning
                        && !alias
                        && from == ScalarType::Variant
                        && *ty == ScalarType::HostObject;
                    let native_numeric = self.native_numbers
                        && !alias
                        && (extended_numeric(from)
                            || matches!(
                                from,
                                ScalarType::Long | ScalarType::Double | ScalarType::Boolean
                            ))
                        && (extended_numeric(*ty)
                            || matches!(
                                ty,
                                ScalarType::Long | ScalarType::Double | ScalarType::Boolean
                            ));
                    if (from != *ty && !private_variant && !private_object && !native_numeric)
                        || (alias && !by_ref)
                    {
                        return Err("typed call carrier/passing mismatch".into());
                    }
                }
                if let Some(dst) = dst
                    && Some(self.slots[self.slot(*dst)?]) != call.result
                {
                    return Err("typed call result mismatch".into());
                }
                Ok(())
            }
            CalcInst::CallNative {
                dst: Some(dst),
                callee:
                    calcvba_ir::CalcNativeCallee::Builtin(
                        native @ (calcvba_bundle::NativeImplId::IsMissing
                        | calcvba_bundle::NativeImplId::IsArray),
                    ),
                args,
            } if self.owning => {
                if args.len() != 1
                    || !matches!(
                        self.slots[self.slot(*dst)?],
                        ScalarType::Boolean | ScalarType::Variant
                    )
                {
                    return Err("invalid typed IsMissing signature".into());
                }
                match &args[0] {
                    calcvba_ir::CalcCallArg::Operand(op)
                        if *native == calcvba_bundle::NativeImplId::IsArray
                            || self.operand_type(op)? == ScalarType::Variant =>
                    {
                        Ok(())
                    }
                    calcvba_ir::CalcCallArg::ByRef(p)
                        if *native == calcvba_bundle::NativeImplId::IsArray
                            || self.slots[self.slot(*p)?] == ScalarType::Variant =>
                    {
                        Ok(())
                    }
                    _ => Err("IsMissing requires a retained Variant".into()),
                }
            }
            CalcInst::SetErrorHandler(_)
            | CalcInst::ClearErr
            | CalcInst::ClearErrOnExit
            | CalcInst::SetLineNumber { .. }
                if self.owning =>
            {
                Ok(())
            }
            CalcInst::ErrFieldGet {
                dst,
                field:
                    calcvba_ir::ErrField::Number
                    | calcvba_ir::ErrField::HelpContext
                    | calcvba_ir::ErrField::LastDllError,
            }
            | CalcInst::ErlGet { dst }
                if self.owning && self.slots[self.slot(*dst)?] == ScalarType::Long =>
            {
                Ok(())
            }
            CalcInst::ErrFieldGet {
                dst,
                field:
                    calcvba_ir::ErrField::Description
                    | calcvba_ir::ErrField::Source
                    | calcvba_ir::ErrField::HelpFile,
            } if self.owning && self.slots[self.slot(*dst)?] == ScalarType::String => Ok(()),
            CalcInst::ComCallEarly {
                dst,
                method,
                recv,
                args,
                ..
            } => {
                let plan = self.host_calls.get(method).ok_or("unplanned host slot")?;
                let has_named = args
                    .iter()
                    .any(|arg| matches!(arg, calcvba_ir::CalcCallArg::Named { .. }));
                let native_params = if let Some(native) = &plan.native {
                    (!has_named)
                        .then(|| {
                            calcvba_com::typed_slots::plan::visible_signature(native, args.len())
                        })
                        .flatten()
                        .or_else(|| {
                            calcvba_com::typed_slots::plan::service_signature_args(
                                native,
                                args.len(),
                                has_named,
                            )
                        })
                        .map(|(parameters, _)| parameters)
                } else {
                    None
                };
                let expected_params = if let Some(params) = &native_params {
                    params.as_slice()
                } else {
                    plan.parameters.as_slice()
                };
                let arity = if plan.native.is_some() {
                    native_params.is_some()
                } else {
                    args.len() == plan.parameters.len()
                };
                let receiver = self.operand_type(recv)?;
                if !arity
                    || !(receiver == ScalarType::HostObject
                        || (plan.native.is_some() && receiver == ScalarType::Variant))
                {
                    return Err("typed host call signature mismatch".into());
                }
                match dst {
                    Some(dst) if self.slots[self.slot(*dst)?] == plan.result => {}
                    None => {}
                    _ => return Err("typed host result destination mismatch".into()),
                }
                let mapped_indices = plan.native.as_ref().and_then(|member| {
                    calcvba_com::typed_slots::plan::service_param_indices(
                        member,
                        args.len(),
                        has_named,
                    )
                });
                for (index, (arg, positional_ty)) in args.iter().zip(expected_params).enumerate() {
                    let ty = match (arg, &plan.native) {
                        (calcvba_ir::CalcCallArg::Named { name, .. }, Some(member)) => {
                            let indices = calcvba_com::typed_slots::plan::visible_indices(member);
                            let native_idx = indices
                                .iter()
                                .copied()
                                .find(|&idx| {
                                    member
                                        .parameter_names
                                        .get(idx)
                                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                                })
                                .ok_or("unknown named host argument")?;
                            calcvba_com::typed_slots::plan::service_carrier(
                                member.parameter_types[native_idx],
                            )
                            .ok_or("unsupported named host argument carrier")?
                        }
                        _ => *positional_ty,
                    };
                    let from = match arg {
                        calcvba_ir::CalcCallArg::Operand(op)
                        | calcvba_ir::CalcCallArg::ByValOverride(op) => self.operand_type(op)?,
                        calcvba_ir::CalcCallArg::ByRef(p) => self.slots[self.slot(*p)?],
                        calcvba_ir::CalcCallArg::Named { value, by_ref, .. }
                            if plan.native.is_some() =>
                        {
                            if let Some(p) = by_ref {
                                self.slots[self.slot(*p)?]
                            } else {
                                self.operand_type(value)?
                            }
                        }
                        calcvba_ir::CalcCallArg::Const(_) => ScalarType::Long,
                        calcvba_ir::CalcCallArg::Omitted
                            if plan.native.as_ref().is_some_and(|member| {
                                mapped_indices
                                    .as_ref()
                                    .and_then(|m| m.get(index).copied())
                                    .is_some_and(|native_idx| {
                                        member
                                            .parameter_optional
                                            .get(native_idx)
                                            .copied()
                                            .unwrap_or(false)
                                            || calcvba_com::typed_slots::plan::default_value(
                                                member, native_idx,
                                            )
                                            .is_some()
                                    })
                            }) =>
                        {
                            ty.carrier()
                        }
                        _ => {
                            return Err(
                                "typed host argument is not a required positional value".into()
                            );
                        }
                    };
                    let boxed_native_input = plan.native.is_some()
                        && ty.carrier() == ScalarType::Variant
                        && matches!(
                            arg,
                            calcvba_ir::CalcCallArg::Operand(_)
                                | calcvba_ir::CalcCallArg::ByRef(_)
                                | calcvba_ir::CalcCallArg::Named { .. }
                        );
                    let converted_native_value = plan.native.is_some()
                        && from == ScalarType::Variant
                        && matches!(
                            ty.carrier(),
                            ScalarType::Long
                                | ScalarType::Double
                                | ScalarType::Boolean
                                | ScalarType::String
                                | ScalarType::HostObject
                        )
                        && matches!(
                            arg,
                            calcvba_ir::CalcCallArg::Operand(_)
                                | calcvba_ir::CalcCallArg::ByValOverride(_)
                                | calcvba_ir::CalcCallArg::Named { by_ref: None, .. }
                        );
                    // A Boolean is its -1/0 Long word, which is VBA's Boolean-to-Long
                    // conversion (an enum parameter given False: CutCopyMode = False).
                    let boolean_as_long = from == ScalarType::Boolean
                        && ty.carrier() == ScalarType::Long
                        && matches!(
                            arg,
                            calcvba_ir::CalcCallArg::Operand(_)
                                | calcvba_ir::CalcCallArg::ByValOverride(_)
                        );
                    if from != ty.carrier()
                        && !boxed_native_input
                        && !converted_native_value
                        && !boolean_as_long
                    {
                        return Err("typed host argument carrier mismatch".into());
                    }
                }
                Ok(())
            }
            CalcInst::StmtBoundary {
                clear_temps_from, ..
            } if *clear_temps_from <= self.global_base - self.local_count => Ok(()),
            CalcInst::ValidateAssignment {
                src,
                intent:
                    calcvba_bundle::AssignmentIntent::Let | calcvba_bundle::AssignmentIntent::Implicit,
                target_kind: calcvba_bundle::AssignmentTargetKind::Scalar,
                ..
            } if self.operand_type(src)? == ScalarType::Record => Ok(()),
            CalcInst::ValidateAssignment {
                src,
                intent: calcvba_bundle::AssignmentIntent::Set,
                target_kind:
                    calcvba_bundle::AssignmentTargetKind::Object
                    | calcvba_bundle::AssignmentTargetKind::Variant,
                target_type_name,
                ..
            } if self.assignment_iids.contains_key(target_type_name)
                && matches!(
                    self.operand_type(src)?,
                    ScalarType::HostObject | ScalarType::Variant
                ) =>
            {
                Ok(())
            }
            CalcInst::DrainTerminations => Ok(()),
            CalcInst::VariantChanged {
                dst,
                current,
                original,
            } if self.native_numbers || self.owning => {
                if self.slots[self.slot(*dst)?] != ScalarType::Boolean {
                    return Err("VariantChanged requires Boolean output".into());
                }
                self.operand_type(current)?;
                self.operand_type(original).map(|_| ())
            }
            CalcInst::ValidateAssignment { src, .. } if self.native_numbers => {
                self.operand_type(src).map(|_| ())
            }
            CalcInst::Assign { dst, value } => self.accepts(*dst, value),
            CalcInst::Box { dst, src, .. }
                if self.owning && self.slots[self.slot(*dst)?] == ScalarType::Variant =>
            {
                self.operand_type(src).map(|_| ())
            }
            CalcInst::Unbox { dst, src, .. }
                if self.owning
                    && (self.operand_type(src)? == ScalarType::Variant
                        || self.operand_type(src)? == self.slots[self.slot(*dst)?]) =>
            {
                self.slot(*dst).map(|_| ())
            }
            CalcInst::Coerce { dst, src, target }
                if self.owning
                    && (matches!(
                        target,
                        CalcCoerceTarget::Numeric(N::Long | N::Double | N::Boolean)
                            | CalcCoerceTarget::Str
                            | CalcCoerceTarget::ImplicitVariant
                    ) || (self.slots[self.slot(*dst)?] == ScalarType::Variant
                        && matches!(target, CalcCoerceTarget::Numeric(_)))
                        || matches!(target, CalcCoerceTarget::FixedStr(_))) =>
            {
                self.slot(*dst)?;
                self.operand_type(src)?;
                Ok(())
            }
            CalcInst::Concat { dst, lhs, rhs }
                if self.owning
                    && self.slots[self.slot(*dst)?] == ScalarType::String
                    && self.operand_type(lhs).is_ok()
                    && self.operand_type(rhs).is_ok() =>
            {
                Ok(())
            }
            CalcInst::Coerce {
                dst,
                src,
                target: CalcCoerceTarget::Numeric(N::Double),
            } if self.slots[self.slot(*dst)?] == ScalarType::Double => self.accepts(*dst, src),
            CalcInst::Coerce {
                dst,
                src,
                target: CalcCoerceTarget::Numeric(N::Long),
            } if self.slots[self.slot(*dst)?] == ScalarType::Long => self.accepts(*dst, src),
            CalcInst::Arith {
                dst,
                lhs,
                rhs,
                mode,
                op,
            } => {
                let ty = self.slots[self.slot(*dst)?];
                if self.owning
                    && matches!(
                        (ty, mode),
                        (ScalarType::Long, NumericMode::Checked(N::Long))
                            | (ScalarType::Double, NumericMode::Checked(N::Double))
                    )
                    && matches!(op, ArithOp::Add | ArithOp::Sub | ArithOp::Mul)
                    && self.operand_type(lhs).is_ok()
                    && self.operand_type(rhs).is_ok()
                    && [self.operand_type(lhs)?, self.operand_type(rhs)?]
                        .iter()
                        .any(|t| {
                            matches!(
                                t,
                                ScalarType::Variant
                                    | ScalarType::String
                                    | ScalarType::HostObject
                                    | ScalarType::Record
                                    | ScalarType::Array
                            )
                        })
                {
                    return Ok(());
                }
                if self.owning
                    && ty == ScalarType::Variant
                    && matches!(
                        mode,
                        NumericMode::Widening
                            | NumericMode::Checked(
                                N::Byte
                                    | N::Integer
                                    | N::LongLong
                                    | N::Single
                                    | N::Currency
                                    | N::Date
                            )
                    )
                    && matches!(op, ArithOp::Add | ArithOp::Sub | ArithOp::Mul)
                    && self.operand_type(lhs).is_ok()
                    && self.operand_type(rhs).is_ok()
                {
                    return Ok(());
                }
                if !matches!(
                    (ty, mode),
                    (ScalarType::Long, NumericMode::Checked(N::Long))
                        | (
                            ScalarType::Double,
                            NumericMode::Checked(N::Double) | NumericMode::Widening
                        )
                ) || !(matches!(op, ArithOp::Add | ArithOp::Sub | ArithOp::Mul)
                    || (ty == ScalarType::Long && matches!(op, ArithOp::IntDiv | ArithOp::Mod)))
                {
                    return Err("typed arithmetic mode requires the dynamic runtime".into());
                }
                let left = self.operand_type(lhs)?;
                let right = self.operand_type(rhs)?;
                if matches!(mode, NumericMode::Widening)
                    && (left != ScalarType::Double && right != ScalarType::Double)
                {
                    return Err("typed widening needs a proven Double operand".into());
                }
                // Arithmetic operands are read after numeric promotion. The
                // writer proof concerns the result, not each operand's tag.
                for from in [left, right] {
                    if from != ty && !(ty == ScalarType::Double && from == ScalarType::Long) {
                        return Err("typed arithmetic needs compatible numeric operands".into());
                    }
                }
                Ok(())
            }
            // A Variant operand gives a Variant quotient (Single, Double, Decimal or Null).
            CalcInst::Div { dst, lhs, rhs }
                if self.slots[self.slot(*dst)?] == ScalarType::Double
                    || (self.owning && self.slots[self.slot(*dst)?] == ScalarType::Variant) =>
            {
                if self.owning {
                    self.operand_type(lhs)?;
                    self.operand_type(rhs)?;
                    return Ok(());
                }
                self.accepts(*dst, lhs)?;
                self.accepts(*dst, rhs)
            }
            CalcInst::CompareObjectIs { dst, lhs, rhs }
                if self.owning && self.slots[self.slot(*dst)?] == ScalarType::Boolean =>
            {
                self.operand_type(lhs)?;
                self.operand_type(rhs)?;
                Ok(())
            }
            CalcInst::TypeOfIs {
                dst,
                object,
                type_name,
            } if self.owning
                && self.slots[self.slot(*dst)?] == ScalarType::Boolean
                && self.assignment_iids.contains_key(type_name) =>
            {
                self.operand_type(object).map(|_| ())
            }
            CalcInst::Compare { dst, lhs, rhs, .. }
                if self.slots[self.slot(*dst)?] == ScalarType::Boolean
                    || (self.owning && self.slots[self.slot(*dst)?] == ScalarType::Variant) =>
            {
                self.comparison_type(lhs, rhs).map(|_| ())
            }
            CalcInst::Logical { dst, lhs, rhs, .. }
                if logical_type(self.operand_type(lhs)?, self.operand_type(rhs)?)
                    == Some(self.slots[self.slot(*dst)?]) =>
            {
                Ok(())
            }
            CalcInst::Logical { dst, lhs, rhs, .. }
                if self.owning
                    && matches!(
                        self.slots[self.slot(*dst)?],
                        ScalarType::Boolean | ScalarType::Long | ScalarType::Variant
                    ) =>
            {
                self.operand_type(lhs)?;
                self.operand_type(rhs).map(|_| ())
            }
            CalcInst::Not { dst, src }
                if self.slots[self.slot(*dst)?] == self.operand_type(src)?
                    && matches!(
                        self.operand_type(src)?,
                        ScalarType::Long | ScalarType::Boolean
                    ) =>
            {
                Ok(())
            }
            CalcInst::Not { dst, src }
                if self.owning
                    && matches!(
                        self.slots[self.slot(*dst)?],
                        ScalarType::Boolean | ScalarType::Long | ScalarType::Variant
                    ) =>
            {
                self.operand_type(src).map(|_| ())
            }
            CalcInst::Neg { dst, src, mode }
                if self.owning
                    && matches!(
                        (self.slots[self.slot(*dst)?], mode),
                        (ScalarType::Long, NumericMode::Checked(N::Long))
                            | (ScalarType::Double, NumericMode::Checked(N::Double))
                            | (ScalarType::Variant, NumericMode::Widening)
                    ) =>
            {
                self.operand_type(src).map(|_| ())
            }
            CalcInst::Truthy { dst, src }
                if self.slots[self.slot(*dst)?] == ScalarType::Boolean =>
            {
                if !self.owning && self.operand_type(src)? == ScalarType::HostObject {
                    Err("typed object condition requires default-member semantics".into())
                } else {
                    Ok(())
                }
            }
            _ => Err(format!(
                "typed instruction {inst:?} requires the dynamic runtime"
            )),
        }
    }
    pub fn read(&self, slots: &[ScalarBits], operand: &CalcOperand, to: ScalarType) -> ScalarBits {
        let (bits, from) = match operand {
            CalcOperand::Use(place) => {
                let slot = self.slot(*place).expect("admitted slot");
                (slots[slot], self.slots[slot])
            }
            CalcOperand::Const(CalcConst::F64(bits)) => {
                (ScalarBits::from_bits(*bits), ScalarType::Double)
            }
            CalcOperand::Const(CalcConst::I16(value)) => {
                (ScalarBits::long(i32::from(*value)), ScalarType::Long)
            }
            CalcOperand::Const(CalcConst::I32(value)) => {
                (ScalarBits::long(*value), ScalarType::Long)
            }
            CalcOperand::Const(CalcConst::Bool(value)) => (
                ScalarBits::long(if *value { -1 } else { 0 }),
                ScalarType::Boolean,
            ),
            CalcOperand::Const(CalcConst::Nothing) => {
                (ScalarBits::object(std::ptr::null()), ScalarType::HostObject)
            }
            _ => unreachable!("admitted operand"),
        };
        if to == ScalarType::Double && from == ScalarType::Long {
            ScalarBits::double(f64::from(bits.as_long()))
        } else {
            bits
        }
    }
}

fn iid_bytes(iid: calcvba_com::ComInterfaceIid) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&iid.data1.to_le_bytes());
    bytes[4..6].copy_from_slice(&iid.data2.to_le_bytes());
    bytes[6..8].copy_from_slice(&iid.data3.to_le_bytes());
    bytes[8..].copy_from_slice(&iid.data4);
    bytes
}
/// Nominal source class checks never interpret a native/portable host table as
/// a project allocation, and never route an object through another session.
pub fn class_matches(object: &calcvba_runtime::ObjectRef, required: &str) -> bool {
    if !object.is_project_instance() || calcvba_runtime::stand_in::of_another_session(object) {
        return false;
    }
    let descriptor = object.class_descriptor();
    descriptor.name.eq_ignore_ascii_case(required)
        || descriptor.project_identity.is_some_and(|p| {
            format!("{}.{}", p.unit_name, descriptor.name).eq_ignore_ascii_case(required)
        })
}

fn instruction_destination(inst: &CalcInst) -> Option<CalcPlace> {
    match inst {
        CalcInst::Assign { dst, .. }
        | CalcInst::Box { dst, .. }
        | CalcInst::Unbox { dst, .. }
        | CalcInst::Coerce { dst, .. }
        | CalcInst::Truthy { dst, .. }
        | CalcInst::Arith { dst, .. }
        | CalcInst::Div { dst, .. }
        | CalcInst::Real { dst, .. }
        | CalcInst::Neg { dst, .. }
        | CalcInst::Not { dst, .. }
        | CalcInst::Compare { dst, .. }
        | CalcInst::CompareObjectIs { dst, .. }
        | CalcInst::Concat { dst, .. }
        | CalcInst::VariantChanged { dst, .. }
        | CalcInst::ErrFieldGet { dst, .. }
        | CalcInst::ErlGet { dst }
        | CalcInst::NewObject { dst, .. }
        | CalcInst::FieldGet { dst, .. }
        | CalcInst::NewRecord { dst, .. }
        | CalcInst::RecordGet { dst, .. }
        | CalcInst::RecordArrayGet { dst, .. }
        | CalcInst::ArrayLiteral { dst, .. }
        | CalcInst::ArrayAppend { dst, .. }
        | CalcInst::ArrayGet { dst, .. }
        | CalcInst::Bound { dst, .. } => Some(*dst),
        CalcInst::CallProc { dst, .. }
        | CalcInst::CallExtern { dst, .. }
        | CalcInst::CallNative { dst, .. }
        | CalcInst::ComCallEarly { dst, .. }
        | CalcInst::ComCallLate { dst, .. } => *dst,
        CalcInst::RecordSet { record, .. }
        | CalcInst::RecordLSet { record, .. }
        | CalcInst::RecordArraySet { record, .. } => Some(*record),
        CalcInst::ArraySet { array, .. } => Some(*array),
        _ => None,
    }
}
fn call_signature(callee: &CalcFunc) -> Result<CallSignature, String> {
    call_signature_with(callee, scalar_type)
}
/// `carrier` names the types that the call can hand over: built programs take more of them.
fn call_signature_with(
    callee: &CalcFunc,
    carrier: fn(&CalcTy) -> Option<ScalarType>,
) -> Result<CallSignature, String> {
    if callee.param_count > MAX_TYPED_ARGS || callee.param_count > callee.locals.len() {
        return Err("typed imported argument bound".into());
    }
    let mut parameters = Vec::new();
    let mut by_ref = Vec::new();
    let mut optional = Vec::new();
    for local in &callee.locals[..callee.param_count] {
        let p = local
            .param
            .as_ref()
            .ok_or("missing imported parameter metadata")?;
        parameters.push(carrier(&local.ty).ok_or("unsupported imported carrier")?);
        by_ref.push(p.by_ref);
        optional.push(p.optional);
    }
    let result = callee
        .return_local
        .map(|id| {
            callee
                .locals
                .get(id.0)
                .and_then(|l| carrier(&l.ty))
                .ok_or("unsupported imported result")
        })
        .transpose()?;
    Ok(CallSignature {
        parameters,
        by_ref,
        optional,
        result,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owning_object_roots_keep_object_temporaries_and_declared_variant_locals() {
        use calcvba_bundle::NativeImplId::{AppObject, CreateObject};
        use calcvba_ir::{BlockId, CalcBlock, CalcLocal, CalcProgram, LocalId, TempId};
        let call = |dst, callee| CalcInst::CallNative {
            dst: Some(dst),
            callee: calcvba_ir::CalcNativeCallee::Builtin(callee),
            args: vec![calcvba_ir::CalcCallArg::Operand(CalcOperand::Const(
                CalcConst::Str("Host.Widget".into()),
            ))],
        };
        let program = CalcProgram {
            funcs: vec![CalcFunc {
                lines: Default::default(),
                name: "Main".into(),
                kind: calcvba_bundle::ProcedureKind::Sub,
                locals: vec![CalcLocal {
                    name: "declared".into(),
                    ty: CalcTy::Variant,
                    array_element: None,
                    param: None,
                    escaped: false,
                }],
                temps: vec![CalcTy::Variant, CalcTy::Variant],
                param_count: 0,
                return_local: None,
                entry: BlockId(0),
                blocks: vec![CalcBlock {
                    id: BlockId(0),
                    fault_target: None,
                    instrs: vec![
                        call(CalcPlace::Temp(TempId(0)), CreateObject),
                        call(CalcPlace::Temp(TempId(1)), AppObject),
                        call(CalcPlace::Local(LocalId(0)), AppObject),
                    ],
                    terminator: CalcTerminator::Return,
                }],
            }],
            ..Default::default()
        };
        let layout = ScalarLayout::with_program(&program.funcs[0], &program).unwrap();
        for temp in [TempId(0), TempId(1)] {
            assert_eq!(
                layout.operand_type(&CalcOperand::temp(temp)).unwrap(),
                ScalarType::HostObject
            );
        }
        assert_eq!(
            layout
                .operand_type(&CalcOperand::local(LocalId(0)))
                .unwrap(),
            ScalarType::Variant
        );
    }

    mod variant_com_receiver {
        use super::ScalarLayout;
        use crate::host_entry::{activation::Activation, value};
        use calcvba_com::{
            ComInterfaceIid, SourceTypeKind, TypeLibMemberInvokeKind, TypeLibMemberMetadata,
            TypeLibParamType, TypeLibWireType,
        };
        use calcvba_host_api::{self as api, Value};
        use calcvba_ir::{
            BlockId, CalcBlock, CalcFunc, CalcInst, CalcLocal, CalcOperand, CalcParamInfo,
            CalcPlace, CalcProgram, CalcTerminator, CalcTy, ComInterface, ComMethodRef, IfaceId,
            LocalId,
        };
        use std::rc::Rc;

        struct Application(Option<TypeLibParamType>);
        impl api::HostObjectServices for Application {
            fn invoke_early(
                &self,
                call: &api::object::EarlyMemberCall<'_>,
                args: &mut [api::Variant],
                _: &mut api::TypedContext,
            ) -> Result<api::Variant, api::TypedFault> {
                assert_eq!(call.name, "Name");
                Ok(match self.0 {
                    Some(TypeLibParamType::String) => {
                        assert!(args[0].as_bstr().is_some());
                        args[0].clone()
                    }
                    Some(TypeLibParamType::Long) => {
                        api::Variant::from_string(args[0].as_i32().unwrap().to_string().as_str())
                    }
                    None => api::Variant::from_string("Probe application"),
                    _ => unreachable!(),
                })
            }
        }

        #[test]
        fn owning_early_call_can_read_an_object_from_a_variant_receiver() {
            assert!(
                matches!(read_name(true, None), Value::String(name) if name.as_str() == "Probe application")
            );
        }

        #[test]
        fn owning_early_call_coerces_variant_value_arguments_to_the_com_signature() {
            for (parameter, value) in [
                (TypeLibParamType::String, api::Variant::from_i32(17)),
                (TypeLibParamType::Long, api::Variant::from_string("17")),
            ] {
                assert!(
                    matches!(read_name(false, Some((parameter, value))), Value::String(name) if name.as_str() == "17")
                );
            }
        }

        fn read_name(
            variant_receiver: bool,
            key: Option<(TypeLibParamType, api::Variant)>,
        ) -> Value {
            let iid = ComInterfaceIid {
                data1: 0x30303030,
                data2: 0x3030,
                data3: 0x3030,
                data4: [0x30; 8],
            };
            let interface_id = [0x30; 16];
            let has_key = key.is_some();
            let mut member = TypeLibMemberMetadata {
                name: "Name".into(),
                token: 1,
                vtable_slot: None,
                requires_argument: false,
                invoke_kind: TypeLibMemberInvokeKind::PropertyGet,
                parameter_names: vec![],
                parameter_optional: vec![],
                parameter_optional_defaults: vec![],
                is_default_member: false,
                parameter_types: vec![],
                parameter_wire_types: vec![],
                parameter_iids: vec![],
                return_type: Some(TypeLibParamType::String),
                return_wire_type: Some(TypeLibWireType::Automation(TypeLibParamType::String)),
                callconv_is_stdcall: true,
                is_dual: false,
                interface_iid: Some(iid),
                source_typekind: Some(SourceTypeKind::Dispatch),
                vtable_slot_bound: Some(7),
            };
            if let Some((parameter_type, _)) = &key {
                member.requires_argument = true;
                member.parameter_names.push("Key".into());
                member.parameter_optional.push(false);
                member
                    .parameter_optional_defaults
                    .push(calcvba_com::OptionalParamDefault::Required);
                member.parameter_types.push(*parameter_type);
                member
                    .parameter_wire_types
                    .push(TypeLibWireType::Automation(*parameter_type));
                member.parameter_iids.push(None);
            }
            let interface = calcvba_com::TypeLibInterfaceMetadata {
                name: "Control".into(),
                iid: Some(iid),
                members: vec![member],
            };
            let local = |name: &str, ty, param| CalcLocal {
                name: name.into(),
                ty,
                array_element: None,
                param,
                escaped: false,
            };
            let parameter = CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            };
            let receiver_type = if variant_receiver {
                CalcTy::Variant
            } else {
                CalcTy::Object(calcvba_ir::ObjClass::Untyped)
            };
            let mut locals = vec![local("Receiver", receiver_type, Some(parameter.clone()))];
            let mut args = Vec::new();
            if has_key {
                locals.push(local("Key", CalcTy::Variant, Some(parameter)));
                args.push(calcvba_ir::CalcCallArg::Operand(CalcOperand::local(
                    LocalId(1),
                )));
            }
            let return_local = LocalId(locals.len());
            locals.push(local("Result", CalcTy::Str, None));
            let program = CalcProgram {
                com_interfaces: vec![ComInterface::Com(interface)],
                funcs: vec![CalcFunc {
                    lines: Default::default(),
                    name: "GetName".into(),
                    kind: calcvba_bundle::ProcedureKind::Function,
                    locals,
                    temps: vec![],
                    param_count: return_local.0,
                    return_local: Some(return_local),
                    entry: BlockId(0),
                    blocks: vec![CalcBlock {
                        id: BlockId(0),
                        fault_target: None,
                        instrs: vec![CalcInst::ComCallEarly {
                            dst: Some(CalcPlace::Local(return_local)),
                            recv: CalcOperand::local(LocalId(0)),
                            method: ComMethodRef {
                                iface: IfaceId(0),
                                member: 0,
                            },
                            invoke_kind: TypeLibMemberInvokeKind::PropertyGet,
                            args,
                        }],
                        terminator: CalcTerminator::Return,
                    }],
                }],
                ..Default::default()
            };
            let function = &program.funcs[0];
            let layout = ScalarLayout::with_program(function, &program).unwrap();
            let application = Rc::new(Application(key.as_ref().map(|(ty, _)| *ty)));
            // SAFETY: the retained application keeps the supplied identity live.
            let object = unsafe {
                api::HostObject::new_with_services(
                    interface_id,
                    vec![],
                    application.clone(),
                    Rc::as_ptr(&application).cast(),
                    application,
                )
            };
            let receiver = api::Variant::from_object_ref(object.object_ref());
            let mut inputs = vec![if variant_receiver {
                api::ValueSlot::Variant(&receiver)
            } else {
                api::ValueSlot::Object(object.argument())
            }];
            if let Some((_, key)) = &key {
                inputs.push(api::ValueSlot::Variant(key));
            }
            // SAFETY: the function has no project globals and the input remains live.
            let mut activation = unsafe {
                Activation::new_values(
                    &std::rc::Rc::new(layout),
                    &inputs,
                    std::ptr::null_mut(),
                    0,
                    0,
                )
            }
            .unwrap();
            let mut context = api::TypedContext {
                remaining_blocks: 10,
            };
            assert_eq!(
                // SAFETY: the instruction and frame share the checked layout and own the context.
                unsafe {
                    value::evaluate(
                        activation.raw_mut(),
                        &function.blocks[0].instrs[0],
                        &mut context,
                    )
                },
                0
            );
            activation.take_result()
        }
    }

    #[test]
    fn dynamic_adapter_keeps_callee_source_and_budget_abort_does_not_replace_err() {
        let host = calcvba_hal::adapters::builder::HostBuilder::new().build();
        let mut state = crate::ExecState::new(&*host);
        state.default_error_source = "Caller".into();
        state.steps = crate::StepBudget::new(Some(8));
        let raw = crate::exec_state_as_raw(&mut state);
        let mut context = TypedContext {
            remaining_blocks: 0,
        };
        // SAFETY: unique live state and initialized nonaliasing stack context.
        let status = unsafe { typed_context_start(raw, &mut context) };
        assert_eq!(status, crate::ST_OK);
        context.step().unwrap();
        let source = b"NumericLibrary";
        // SAFETY: the same unique state/context are live, as is the full UTF-8 source slice.
        let status =
            unsafe { typed_context_finish(raw, &context, 6, source.as_ptr(), source.len()) };
        assert_eq!(status, crate::ST_FAULT);
        assert_eq!(state.steps.limit(), Some(7));
        assert_eq!(state.err_engine.err.source, "NumericLibrary");
        assert_eq!(state.err_engine.err.description, "Overflow");
        let before = state.err_engine.err.clone();
        context.remaining_blocks = 0;
        // SAFETY: no state borrow overlaps the synchronous helper call.
        let status =
            unsafe { typed_context_finish(raw, &context, -1, source.as_ptr(), source.len()) };
        assert_eq!(status, crate::ST_ABORT);
        assert_eq!(state.err_engine.err, before);
    }

    #[test]
    fn malformed_scalar_places_and_blocks_are_refused_before_codegen() {
        use calcvba_ir::{BlockId, CalcBlock, CalcLocal, LocalId, TempId};
        let mut func = CalcFunc {
            lines: Default::default(),
            name: "Malformed".into(),
            kind: calcvba_bundle::ProcedureKind::Function,
            locals: vec![CalcLocal {
                name: "Malformed".into(),
                ty: CalcTy::Long,
                array_element: None,
                param: None,
                escaped: false,
            }],
            temps: vec![CalcTy::Long],
            param_count: 0,
            return_local: Some(LocalId(0)),
            entry: BlockId(0),
            blocks: vec![CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::temp(TempId(usize::MAX)),
                }],
                fault_target: None,
                terminator: CalcTerminator::Return,
            }],
        };
        assert!(ScalarLayout::new(&func).is_err());
        func.blocks[0].instrs.clear();
        func.entry = BlockId(9);
        assert!(ScalarLayout::new(&func).is_err());
        func.entry = BlockId(0);
        func.param_count = 2;
        assert!(ScalarLayout::new(&func).is_err());

        // Double + integer has a proven Double result; Long-only widening
        // does not. A second writer must not invalidate a successful proof.
        func.param_count = 0;
        func.locals[0].ty = CalcTy::Double;
        func.temps[0] = CalcTy::Variant;
        func.blocks[0].instrs = vec![CalcInst::Arith {
            dst: CalcPlace::Temp(TempId(0)),
            op: ArithOp::Add,
            lhs: CalcOperand::Const(CalcConst::F64(1.0f64.to_bits())),
            rhs: CalcOperand::Const(CalcConst::I32(2)),
            mode: NumericMode::Widening,
        }];
        assert!(ScalarLayout::new(&func).is_ok());
        if let CalcInst::Arith { lhs, .. } = &mut func.blocks[0].instrs[0] {
            *lhs = CalcOperand::Const(CalcConst::I32(1));
        }
        assert!(ScalarLayout::new(&func).is_err());
        if let CalcInst::Arith { lhs, .. } = &mut func.blocks[0].instrs[0] {
            *lhs = CalcOperand::Const(CalcConst::F64(1.0f64.to_bits()));
        }
        func.blocks[0].instrs.push(CalcInst::Assign {
            dst: CalcPlace::Temp(TempId(0)),
            value: CalcOperand::Const(CalcConst::I32(3)),
        });
        assert!(ScalarLayout::new(&func).is_err());

        // Object value comparisons/conditions require default-value dispatch,
        // never integer truth/comparison of the physical object pointer.
        func.locals.push(CalcLocal {
            name: "ObjectValue".into(),
            ty: CalcTy::Object(calcvba_ir::ObjClass::Untyped),
            array_element: None,
            param: None,
            escaped: false,
        });
        func.temps = vec![CalcTy::Bool];
        let object = CalcOperand::Use(CalcPlace::Local(LocalId(1)));
        func.blocks[0].instrs = vec![CalcInst::Truthy {
            dst: CalcPlace::Temp(TempId(0)),
            src: object.clone(),
        }];
        assert!(ScalarLayout::new(&func).is_err());
        func.blocks[0].instrs = vec![CalcInst::Compare {
            coercion: calcvba_bundle::ComparisonCoercion::Strict,
            dst: CalcPlace::Temp(TempId(0)),
            op: calcvba_ir::CmpOp::Eq,
            lhs: object.clone(),
            rhs: object,
            mode: calcvba_bundle::StringCompareMode::Binary,
        }];
        assert!(ScalarLayout::new(&func).is_err());
    }
}
