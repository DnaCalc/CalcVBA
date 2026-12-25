//! Function-local bindings for Cranelift symbols. Names are needed when exporting
//! code and when checking a binding. A running image only needs the values.
use super::*;
use std::cell::RefCell;

// cranelift_module reserves 0 and 1 for its functions and data.
pub(crate) const BINDING: u32 = 2;

#[derive(Clone)]
pub(crate) struct NamedFunction {
    pub(crate) ir: ir::Function,
    pub(crate) values: Vec<usize>,
    pub(crate) names: Option<Vec<String>>,
}

#[derive(Default)]
pub(crate) struct Symbols {
    values: RefCell<Vec<usize>>,
    names: Option<RefCell<Vec<String>>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Helper {
    pub(crate) name: &'static str,
    pub(crate) resolve: fn() -> usize,
}

/// Keep the spelling and the Rust item together, even when two helpers
/// happen to have identical machine code.
macro_rules! helper {
    ($item:path) => {
        $crate::symbols::Helper {
            name: stringify!($item),
            resolve: || $item as *const u8 as usize,
        }
    };
}

impl Symbols {
    pub(crate) fn finish(self, ir: ir::Function) -> NamedFunction {
        NamedFunction {
            ir,
            values: self.values.into_inner(),
            names: self.names.map(RefCell::into_inner),
        }
    }

    pub(crate) fn new(export: bool) -> Self {
        Self {
            names: export.then(RefCell::default),
            ..Self::default()
        }
    }

    pub(crate) fn bind(
        &self,
        b: &mut FunctionBuilder<'_>,
        value: usize,
        describe: impl FnOnce() -> (String, usize),
    ) -> Value {
        let mut values = self.values.borrow_mut();
        let index = values.len() as u32;
        values.push(value);
        drop(values);
        let name = b
            .func
            .declare_imported_user_function(ir::UserExternalName::new(BINDING, index));
        let global = b.func.create_global_value(ir::GlobalValueData::Symbol {
            name: ir::ExternalName::user(name),
            offset: 0.into(),
            colocated: false,
            tls: false,
        });
        let result = b.ins().symbol_value(POINTER, global);
        if cfg!(debug_assertions) || self.names.is_some() {
            let (name, resolved) = describe();
            debug_assert_eq!(self.payload(b, result), Some(resolved as i64), "{name}");
            if let Some(names) = &self.names {
                names.borrow_mut().push(name);
            }
        }
        result
    }

    pub(crate) fn helper(&self, b: &mut FunctionBuilder<'_>, helper: Helper) -> Value {
        self.bind(b, (helper.resolve)(), || {
            (format!("helper:{}", helper.name), (helper.resolve)())
        })
    }

    /// Descriptor payloads can be a numeric constant or a symbolic UTF-8
    /// address widened to the ABI's 64 bits.
    pub(crate) fn payload(&self, b: &FunctionBuilder<'_>, value: Value) -> Option<i64> {
        let dfg = &b.func.dfg;
        let inst = dfg.value_def(value).inst()?;
        match dfg.insts[inst] {
            ir::InstructionData::Unary {
                opcode: ir::Opcode::Uextend,
                arg,
            } if dfg.insts[dfg.value_def(arg).inst()?].opcode() == ir::Opcode::SymbolValue => {
                self.payload(b, arg)
            }
            ir::InstructionData::UnaryGlobalValue {
                opcode: ir::Opcode::SymbolValue,
                global_value,
            } => {
                let ir::ExternalName::User(name) = b.func.global_values[global_value].symbol_name()
                else {
                    return None;
                };
                let symbol = &b.func.params.user_named_funcs()[*name];
                (symbol.namespace == BINDING)
                    .then(|| self.values.borrow()[symbol.index as usize] as i64)
            }
            _ => crate::lowering::immediate(b, value),
        }
    }
}

impl LowerFunc<'_> {
    pub(crate) fn unit(&self, b: &mut FunctionBuilder<'_>) -> Value {
        self.symbols
            .bind(b, self.program.unit_name.as_ptr() as usize, || {
                let unit = &self.programs[self.program_index].unit_name;
                (format!("unit:{unit:?}"), unit.as_ptr() as usize)
            })
    }

    // A program's position in the link is a fixup too. Keep class,
    // procedure and global indices within that program as ordinary numbers.
    pub(crate) fn program_number(&self, b: &mut FunctionBuilder<'_>, index: usize) -> Value {
        let value = self.symbols.bind(b, index, || {
            let program = self.programs[index];
            let found = self
                .programs
                .iter()
                .position(|p| std::ptr::eq(*p, program))
                .unwrap();
            (format!("program:{:?}", program.unit_name), found)
        });
        if POINTER == types::I32 {
            value
        } else {
            b.ins().ireduce(types::I32, value)
        }
    }

    pub(crate) fn entry_slot(
        &self,
        b: &mut FunctionBuilder<'_>,
        proc: FuncId,
        frameless: bool,
    ) -> Value {
        let table = if frameless {
            self.frameless_entries
        } else {
            self.entries.cast()
        };
        let address = table.wrapping_add(proc.0) as usize;
        self.symbols.bind(b, address, || {
            let form = if frameless { "frameless" } else { "ordinary" };
            (
                format!("entry:{:?}:{form}:{}", self.program.unit_name, proc.0),
                table as usize + proc.0 * std::mem::size_of::<usize>(),
            )
        })
    }

    pub(crate) fn instruction_address(
        &self,
        b: &mut FunctionBuilder<'_>,
        inst: &CalcInst,
    ) -> Value {
        let (block, index) = self.at.get();
        // A cut frameless body retains the original block and instruction
        // positions, but owns copies. Always name and use the image's original.
        let original = &self.program.funcs[self.procedure].blocks[block].instrs[index];
        debug_assert!(std::ptr::eq(&self.func.blocks[block].instrs[index], inst));
        self.metadata(b, std::ptr::from_ref(original) as usize, "inst", |i| {
            std::ptr::from_ref(i) as usize
        })
    }

    pub(crate) fn metadata(
        &self,
        b: &mut FunctionBuilder<'_>,
        addr: usize,
        kind: &'static str,
        get: fn(&CalcInst) -> usize,
    ) -> Value {
        self.symbols.bind(b, addr, || {
            let (block, index) = self.at.get();
            let func = &self.program.funcs[self.procedure];
            let inst = &func.blocks[block].instrs[index];
            (
                format!(
                    "{kind}:{:?}:{}:{block}:{index}",
                    self.program.unit_name, self.procedure
                ),
                get(inst),
            )
        })
    }

    pub(crate) fn member(&self, ptr: *const calcvba_com::TypeLibMemberMetadata) -> (String, usize) {
        let (block, index) = self.at.get();
        let CalcInst::ComCallEarly { method, .. } = self.func.blocks[block].instrs[index] else {
            unreachable!()
        };
        let member = self.program.com_method(method).unwrap();
        debug_assert!(std::ptr::eq(ptr, member));
        (
            format!(
                "member:{:?}:{}:{}",
                self.program.unit_name, method.iface.0, method.member
            ),
            std::ptr::from_ref(member) as usize,
        )
    }

    pub(crate) fn text_address(&self, b: &mut FunctionBuilder<'_>, text: &str) -> Value {
        let ptr = self.literals.text(text);
        self.symbols.bind(b, ptr as usize, || {
            (format!("text:{text:?}"), self.literals.text(text) as usize)
        })
    }
}

impl Symbols {
    pub(crate) fn instruction(
        &self,
        b: &mut FunctionBuilder<'_>,
        inst: &CalcInst,
        program: &CalcProgram,
        procedure: usize,
    ) -> Value {
        self.bind(b, std::ptr::from_ref(inst) as usize, || {
            let func = &program.funcs[procedure];
            let (block, index) = func
                .blocks
                .iter()
                .enumerate()
                .find_map(|(block, data)| {
                    data.instrs
                        .iter()
                        .position(|i| std::ptr::eq(i, inst))
                        .map(|index| (block, index))
                })
                .expect("instruction of this procedure");
            let found = &func.blocks[block].instrs[index];
            (
                format!("inst:{:?}:{procedure}:{block}:{index}", program.unit_name),
                std::ptr::from_ref(found) as usize,
            )
        })
    }
}

impl LowerFunc<'_> {
    pub(crate) fn site_address(
        &self,
        b: &mut FunctionBuilder<'_>,
        handle: code::Site,
        offset: usize,
    ) -> Value {
        self.symbols.bind(b, handle.ptr as usize + offset, || {
            let (block, index) = self.at.get();
            self.literals.with_site(handle, |site| {
                let early = (!site.early.is_null()).then(|| self.member(site.early).0);
                let expected = site.expected.map(|(p, f)| (&self.programs[p].unit_name, f));
                // A fresh site has empty caches. Its shape and the call must
                // refer to the same allocation, even among identical calls.
                let name = format!("site:{:?}:{}:{block}:{index}:{:?}:{:?}:{}:{}:{:?}:{early:?}:{expected:?}+{offset}",
                    self.program.unit_name, self.procedure, site.name, site.kind, site.public_only, site.wants_result, site.collection);
                (name, std::ptr::from_ref(site) as usize + offset)
            })
        })
    }
}

/// A descriptor's string is the UTF-8 text itself, never its payload bits.
/// The other fields (including the length in index) are ordinary numbers.
pub(crate) trait Descriptor {
    const KIND: &'static str;
    fn name(&self, literals: &code::Literals) -> serde_json::Value;
}
fn payload(literals: &code::Literals, kind: i32, value: i64, index: i32) -> serde_json::Value {
    if kind == JIT_VARIANT_OPERAND_STR_UTF8 {
        literals.text_name(value, index).into()
    } else {
        value.into()
    }
}
impl Descriptor for JitVariantOperandDesc {
    const KIND: &'static str = "operands";
    fn name(&self, literals: &code::Literals) -> serde_json::Value {
        serde_json::json!([
            self.kind,
            payload(literals, self.kind, self.value, self.index),
            self.area,
            self.index
        ])
    }
}
impl Descriptor for JitCallArgDesc {
    const KIND: &'static str = "arguments";
    fn name(&self, literals: &code::Literals) -> serde_json::Value {
        let value = match self.kind {
            JIT_CALL_ARG_BYVAL_VARIANT | JIT_CALL_ARG_BYREF_COPY | JIT_CALL_ARG_BYVAL_OVERRIDE => {
                payload(literals, self.aux, self.value, self.index)
            }
            _ => self.value.into(),
        };
        serde_json::json!([self.kind, self.aux, value, self.area, self.index])
    }
}
impl Descriptor for JitCallArgNameDesc {
    const KIND: &'static str = "names";
    fn name(&self, literals: &code::Literals) -> serde_json::Value {
        if self.len < 0 {
            debug_assert_eq!(self.ptr, 0);
            serde_json::Value::Null
        } else {
            literals.text_name(self.ptr, self.len).into()
        }
    }
}
