use std::collections::HashMap;

use calcvba_bundle::NativeImplId;
use calcvba_ir::CalcProgram;
use calcvba_ir::analysis::{EscapeFacts, escape_facts};
use calcvba_ir::ids::FuncId;
use calcvba_ir::inst::CalcInst;
use calcvba_ir::program::CalcFunc;
use calcvba_ir::value::{CalcCoerceTarget, CalcConst, CalcOperand, CalcPlace};

use super::{builtin_call, effects};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Value {
    Text(String),
    EnvironmentPath { name: String, suffix: String },
    WorkbookPath(String),
    UserPath(String),
    Application,
    Workbook,
    Procedure(FuncId),
}

impl Value {
    pub fn literal(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn path(&self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text.clone()),
            Self::EnvironmentPath { name, suffix } => Some(format!("Env({name}){suffix}")),
            Self::WorkbookPath(suffix) => Some(format!("WorkbookDir{suffix}")),
            Self::UserPath(suffix) => Some(format!("UserChosen{suffix}")),
            _ => None,
        }
    }

    fn concat(self, other: &Self) -> Option<Self> {
        const MAX_PATH_TEXT: usize = 4096;
        let other = other.literal()?;
        let mut result = self;
        let text = match &mut result {
            Self::Text(text)
            | Self::EnvironmentPath { suffix: text, .. }
            | Self::WorkbookPath(text)
            | Self::UserPath(text) => text,
            _ => return None,
        };
        if text.len().saturating_add(other.len()) > MAX_PATH_TEXT {
            return None;
        }
        text.push_str(other);
        Some(result)
    }
}

#[derive(Clone, Default)]
pub(super) struct Values(HashMap<CalcPlace, Value>);

impl Values {
    pub fn get(&self, operand: &CalcOperand) -> Option<Value> {
        match operand {
            CalcOperand::Const(CalcConst::Str(text)) => Some(Value::Text(text.clone())),
            CalcOperand::Const(CalcConst::NullStr) => Some(Value::Text(String::new())),
            CalcOperand::Use(place) => self.0.get(place).cloned(),
            _ => None,
        }
    }

    pub fn at(&self, place: CalcPlace) -> Option<Value> {
        self.0.get(&place).cloned()
    }

    fn set(&mut self, place: CalcPlace, value: Option<Value>) {
        if let Some(value) = value {
            self.0.insert(place, value);
        } else {
            self.0.remove(&place);
        }
    }

    fn retain_agreement(&mut self, other: &Self) -> bool {
        let previous_len = self.0.len();
        self.0
            .retain(|place, value| other.0.get(place) == Some(value));
        self.0.len() != previous_len
    }
}

pub(super) struct Flow<'a> {
    program: &'a CalcProgram,
    library: &'a calcvba_bundle::Bundle,
    function: &'a CalcFunc,
    escape: EscapeFacts,
}

impl<'a> Flow<'a> {
    pub fn new(
        program: &'a CalcProgram,
        library: &'a calcvba_bundle::Bundle,
        function: &'a CalcFunc,
    ) -> Self {
        Self {
            program,
            library,
            function,
            escape: escape_facts(function),
        }
    }

    pub fn entries(&self, procedure: &effects::Procedure) -> Vec<Values> {
        if procedure.dynamic_control || procedure.entry >= procedure.blocks.len() {
            return vec![Values::default(); procedure.blocks.len()];
        }
        let mut entries = vec![None; procedure.blocks.len()];
        entries[procedure.entry] = Some(Values::default());
        let mut pending = vec![procedure.entry];
        while let Some(index) = pending.pop() {
            let mut exit = entries[index].clone().unwrap_or_default();
            for inst in &self.function.blocks[index].instrs {
                self.step(&mut exit, inst);
            }
            for &successor in &procedure.blocks[index].successors {
                let changed = if let Some(entry) = &mut entries[successor] {
                    entry.retain_agreement(&exit)
                } else {
                    entries[successor] = Some(exit.clone());
                    true
                };
                if changed {
                    pending.push(successor);
                }
            }
        }
        entries.into_iter().map(Option::unwrap_or_default).collect()
    }

    pub fn step(&self, values: &mut Values, inst: &CalcInst) {
        if matches!(
            inst,
            CalcInst::CallNative {
                callee: calcvba_ir::value::CalcNativeCallee::Declare { .. },
                ..
            }
        ) {
            values.0.clear();
            return;
        }
        let (dst, value) = match inst {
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
                target: CalcCoerceTarget::Str | CalcCoerceTarget::ImplicitVariant,
            } => (*dst, values.get(value)),
            CalcInst::Concat { dst, lhs, rhs } => (
                *dst,
                values
                    .get(lhs)
                    .and_then(|lhs| lhs.concat(&values.get(rhs)?)),
            ),
            CalcInst::LoadProcRef { dst, proc } => (*dst, Some(Value::Procedure(*proc))),
            CalcInst::CallNative { dst: Some(dst), .. }
            | CalcInst::CallExtern { dst: Some(dst), .. } => {
                let value = builtin_call(self.program, self.library, inst).and_then(|call| {
                    let args = call.arguments(values);
                    let arg = args.first()?.literal()?;
                    match call.id() {
                        NativeImplId::Environ if !arg.is_empty() => Some(Value::EnvironmentPath {
                            name: arg.to_uppercase(),
                            suffix: String::new(),
                        }),
                        NativeImplId::AppObject
                            if [
                                "Excel.Application",
                                "Excel._Application",
                                "Excel.Global",
                                "Excel._Global",
                            ]
                            .iter()
                            .any(|root| arg.eq_ignore_ascii_case(root)) =>
                        {
                            Some(Value::Application)
                        }
                        _ => None,
                    }
                });
                (*dst, value)
            }
            CalcInst::ComCallEarly {
                dst: Some(dst),
                recv,
                method,
                ..
            } => {
                let member = self
                    .program
                    .com_method(*method)
                    .map(|method| method.name.as_str());
                (*dst, self.object_result(values, recv, member))
            }
            CalcInst::ComCallLate {
                dst: Some(dst),
                recv,
                name,
                default_member: false,
                ..
            } => (*dst, self.object_result(values, recv, Some(name))),
            CalcInst::AsNew { place: dst, .. }
            | CalcInst::Coerce { dst, .. }
            | CalcInst::Truthy { dst, .. }
            | CalcInst::VariantChanged { dst, .. }
            | CalcInst::Arith { dst, .. }
            | CalcInst::Div { dst, .. }
            | CalcInst::Real { dst, .. }
            | CalcInst::Pow { dst, .. }
            | CalcInst::Neg { dst, .. }
            | CalcInst::Compare { dst, .. }
            | CalcInst::CompareObjectIs { dst, .. }
            | CalcInst::Logical { dst, .. }
            | CalcInst::Not { dst, .. }
            | CalcInst::TypeOfIs { dst, .. }
            | CalcInst::CallProc { dst: Some(dst), .. }
            | CalcInst::CallProcRef { dst: Some(dst), .. }
            | CalcInst::CallByName { dst: Some(dst), .. }
            | CalcInst::ComCallLate { dst: Some(dst), .. }
            | CalcInst::NewObject { dst, .. }
            | CalcInst::NewExtern { dst, .. }
            | CalcInst::Predeclared { dst, .. }
            | CalcInst::PredeclaredExtern { dst, .. }
            | CalcInst::ExternGlobalGet { dst, .. }
            | CalcInst::NewRecord { dst, .. }
            | CalcInst::FieldGet { dst, .. }
            | CalcInst::RecordGet { dst, .. }
            | CalcInst::RecordArrayGet { dst, .. }
            | CalcInst::ArrayLiteral { dst, .. }
            | CalcInst::ArrayAppend { dst, .. }
            | CalcInst::ArrayRedim { dst, .. }
            | CalcInst::ArrayGet { dst, .. }
            | CalcInst::FieldArrayGet { dst, .. }
            | CalcInst::Bound { dst, .. }
            | CalcInst::AddrOf { dst, .. }
            | CalcInst::MakeRef { dst, .. }
            | CalcInst::WithEventsGet { dst, .. }
            | CalcInst::WithEventsSet { dst, .. }
            | CalcInst::WithEventsFirstOwner { dst, .. }
            | CalcInst::WithEventsNextOwner { dst, .. }
            | CalcInst::WithEventsClearOwner { dst, .. }
            | CalcInst::ErrFieldGet { dst, .. }
            | CalcInst::ErlGet { dst, .. } => (*dst, None),
            CalcInst::ForEachNext {
                iter,
                item,
                has_value,
            } => {
                for dst in [iter, item, has_value] {
                    values.set(*dst, None);
                }
                return;
            }
            CalcInst::StmtBoundary {
                clear_temps_from, ..
            } => {
                values.0.retain(
                    |place, _| !matches!(place, CalcPlace::Temp(id) if id.0 >= *clear_temps_from),
                );
                return;
            }
            _ => return,
        };
        let track = match dst {
            CalcPlace::Local(id) => {
                id.0 >= self.function.param_count && self.escape.locals.get(id.0) == Some(&false)
            }
            CalcPlace::Temp(id) => self.escape.temps.get(id.0) == Some(&false),
            CalcPlace::Global(_) => false,
        };
        if track {
            values.set(dst, value);
        }
    }

    fn object_result(
        &self,
        values: &Values,
        recv: &CalcOperand,
        name: Option<&str>,
    ) -> Option<Value> {
        let name = name?;
        match values.get(recv)? {
            Value::Application if name.eq_ignore_ascii_case("ThisWorkbook") => {
                Some(Value::Workbook)
            }
            Value::Application
                if name.eq_ignore_ascii_case("GetOpenFilename")
                    || name.eq_ignore_ascii_case("GetSaveAsFilename") =>
            {
                Some(Value::UserPath(String::new()))
            }
            Value::Workbook if name.eq_ignore_ascii_case("Path") => {
                Some(Value::WorkbookPath(String::new()))
            }
            _ => None,
        }
    }
}
