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
    pub(crate) address: usize,
}

/// Keep the spelling and the Rust item together, even when two helpers
/// happen to have identical machine code.
macro_rules! helper {
    ($item:path) => {
        $crate::symbols::Helper {
            name: stringify!($item),
            address: $item as *const u8 as usize,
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

    /// The check starts from the emitted spelling. For literals with private
    /// storage it rebuilds the contents before returning the retained address.
    pub(crate) fn bind(
        &self,
        b: &mut FunctionBuilder<'_>,
        value: usize,
        describe: impl FnOnce() -> String,
        resolve: impl FnOnce(&str) -> usize,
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
            let name = describe();
            debug_assert_eq!(
                resolve(&name),
                self.values.borrow()[index as usize],
                "{name}"
            );
            if let Some(names) = &self.names {
                names.borrow_mut().push(name);
            }
        }
        result
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.values.borrow().is_empty()
    }

    pub(crate) fn helper(&self, b: &mut FunctionBuilder<'_>, helper: Helper) -> Value {
        self.bind(
            b,
            helper.address,
            || format!("helper:{}", helper.name),
            resolve_helper,
        )
    }
}

// Check indirect helpers independently of the item passed to lowering. Direct
// calls instead use the module's declarations, including its imported helpers.
fn resolve_helper(name: &str) -> usize {
    let name = name.strip_prefix("helper:").unwrap();
    indirect_helpers()
        .into_iter()
        .find(|h| h.name == name)
        .unwrap_or_else(|| panic!("unknown helper {name}"))
        .address
}

pub(crate) fn indirect_helpers() -> impl IntoIterator<Item = Helper> {
    use crate::code::rt_jit_large;
    use crate::slices::rt_jit_out_of_steps;
    use calcvba_rt_abi::host_entry::{activation, value};
    macro_rules! lookup {
        ($($item:path),* $(,)?) => {
            [$(helper!($item)),*]
        }
    }
    lookup! {
        activation::check_object_interface,
        activation::clear_variant,
        activation::constant_variant,
        activation::literal_string,
        activation::result_drop,
        activation::result_write_checked,
        activation::scratch_clear,
        activation::slot_read,
        activation::slot_write,
        calcvba_rt_abi::host_entry::value::evaluate,
        crate::slices::typed_out_of_steps,
        helpers::raise_values,
        helpers::rt_jit_direct_exit_noarg_func,
        helpers::rt_jit_direct_exit_noarg_sub,
        helpers::rt_jit_enter,
        helpers::rt_jit_load_bool,
        helpers::rt_jit_load_f32,
        helpers::rt_jit_load_f64,
        helpers::rt_jit_load_i32,
        helpers::rt_jit_load_i64,
        helpers::rt_jit_parameter_cell,
        helpers::rt_jit_raise_overflow,
        helpers::rt_jit_random,
        helpers::rt_jit_reference,
        helpers::rt_jit_settle_slot,
        helpers::rt_jit_store_bool,
        helpers::rt_jit_store_currency_i64,
        helpers::rt_jit_store_date_f64,
        helpers::rt_jit_store_f32,
        helpers::rt_jit_store_f64,
        helpers::rt_jit_store_i16,
        helpers::rt_jit_store_i32,
        helpers::rt_jit_store_i64,
        helpers::rt_jit_store_u8,
        helpers::rt_jit_unwind,
        plain::rt_jit_array_field_cell,
        plain::rt_jit_clear_temps,
        plain::rt_jit_enter_member,
        plain::rt_jit_field_cell,
        plain::rt_jit_general,
        plain::rt_jit_object_element_get,
        plain::rt_jit_plain_any_element,
        plain::rt_jit_plain_arith,
        plain::rt_jit_plain_compare,
        plain::rt_jit_plain_concat,
        plain::rt_jit_plain_copy,
        plain::rt_jit_plain_element_get,
        plain::rt_jit_plain_element_set,
        plain::rt_jit_plain_field_get,
        plain::rt_jit_plain_field_set,
        plain::rt_jit_plain_for_each,
        plain::rt_jit_plain_library,
        plain::rt_jit_plain_logical,
        plain::rt_jit_plain_neg,
        plain::rt_jit_plain_not,
        plain::rt_jit_plain_numeric,
        plain::rt_jit_plain_record_get,
        plain::rt_jit_plain_reference,
        plain::rt_jit_plain_string,
        plain::rt_jit_plain_text_element_get,
        plain::rt_jit_plain_text_element_set,
        plain::rt_jit_plain_truthy,
        plain::rt_jit_real,
        plain::rt_jit_real_pair,
        plain::rt_jit_release_temps,
        plain::rt_jit_text_append,
        plain::rt_jit_text_open,
        plain::rt_jit_text_store,
        rt_div_i32,
        rt_div_i64,
        rt_jit_large,
        rt_jit_out_of_steps,
        rt_raise_error_number,
        rt_rem_i32,
        rt_rem_i64,
        value::plain_real,
    }
}

pub(crate) fn project(programs: &[&CalcProgram], unit: &str) -> usize {
    let mut found = programs
        .iter()
        .enumerate()
        .filter(|(_, p)| p.unit_name == unit);
    let (index, _) = found.next().expect("named project");
    assert!(found.next().is_none(), "ambiguous project name {unit:?}");
    index
}

fn resolve_metadata(programs: &[&CalcProgram], name: &str) -> usize {
    let (kind, data) = name.split_once(':').unwrap();
    let (unit, procedure, block, index): (String, usize, usize, usize) =
        serde_json::from_str(data).unwrap();
    let program = programs[project(programs, &unit)];
    let inst = &program.funcs[procedure].blocks[block].instrs[index];
    match (kind, inst) {
        ("inst", _) => std::ptr::from_ref(inst) as usize,
        ("fields", CalcInst::NewRecord { fields, .. }) => fields.as_ptr() as usize,
        (
            "element",
            CalcInst::ArrayRedim { element, .. } | CalcInst::ArrayErase { element, .. },
        ) => std::ptr::from_ref(element) as usize,
        _ => panic!("invalid instruction metadata {name}"),
    }
}

impl LowerFunc<'_> {
    pub(crate) fn unit(&self, b: &mut FunctionBuilder<'_>) -> Value {
        self.symbols.bind(
            b,
            self.program.unit_name.as_ptr() as usize,
            || format!("unit:{}", serde_json::json!(self.program.unit_name)),
            |name| {
                let unit: String =
                    serde_json::from_str(name.strip_prefix("unit:").unwrap()).unwrap();
                self.programs[project(self.programs, &unit)]
                    .unit_name
                    .as_ptr() as usize
            },
        )
    }

    // A program's position in the link is a fixup too. Keep class,
    // procedure and global indices within that program as ordinary numbers.
    pub(crate) fn program_number(&self, b: &mut FunctionBuilder<'_>, index: usize) -> Value {
        let value = self.symbols.bind(
            b,
            index,
            || {
                format!(
                    "program:{}",
                    serde_json::json!(self.programs[index].unit_name)
                )
            },
            |name| {
                let unit: String =
                    serde_json::from_str(name.strip_prefix("program:").unwrap()).unwrap();
                project(self.programs, &unit)
            },
        );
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
        self.symbols.bind(
            b,
            address,
            || {
                let form = if frameless { "frameless" } else { "ordinary" };
                format!(
                    "entry:{}",
                    serde_json::json!([self.program.unit_name, form, proc.0])
                )
            },
            |name| {
                let (unit, form, proc): (String, String, usize) =
                    serde_json::from_str(name.strip_prefix("entry:").unwrap()).unwrap();
                assert_eq!(project(self.programs, &unit), self.program_index);
                assert!(proc < self.program.funcs.len());
                let start = match form.as_str() {
                    "ordinary" => self.entries as usize,
                    "frameless" => self.frameless_entries as usize,
                    _ => panic!("unknown form {form}"),
                };
                start + proc * std::mem::size_of::<usize>()
            },
        )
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
        self.metadata(b, std::ptr::from_ref(original) as usize, "inst")
    }

    pub(crate) fn metadata(
        &self,
        b: &mut FunctionBuilder<'_>,
        addr: usize,
        kind: &'static str,
    ) -> Value {
        self.symbols.bind(
            b,
            addr,
            || {
                let (block, index) = self.at.get();
                format!(
                    "{kind}:{}",
                    serde_json::json!([self.program.unit_name, self.procedure, block, index])
                )
            },
            |name| resolve_metadata(self.programs, name),
        )
    }

    fn method(&self) -> calcvba_ir::ComMethodRef {
        let (block, index) = self.at.get();
        let CalcInst::ComCallEarly { method, .. } = self.func.blocks[block].instrs[index] else {
            unreachable!()
        };
        method
    }

    pub(crate) fn member_address(
        &self,
        b: &mut FunctionBuilder<'_>,
        member: &calcvba_com::TypeLibMemberMetadata,
    ) -> Value {
        self.symbols.bind(
            b,
            std::ptr::from_ref(member) as usize,
            || {
                format!(
                    "member:{}",
                    serde_json::json!([self.program.unit_name, self.method()])
                )
            },
            |name| {
                let (unit, method): (String, calcvba_ir::ComMethodRef) =
                    serde_json::from_str(name.strip_prefix("member:").unwrap()).unwrap();
                let program = self.programs[project(self.programs, &unit)];
                std::ptr::from_ref(program.com_method(method).unwrap()) as usize
            },
        )
    }

    pub(crate) fn text_address(&self, b: &mut FunctionBuilder<'_>, text: &str) -> Value {
        let ptr = self.literals.text(text);
        self.symbols.bind(
            b,
            ptr as usize,
            || format!("text:{}", serde_json::json!(text)),
            |name| {
                let text: String =
                    serde_json::from_str(name.strip_prefix("text:").unwrap()).unwrap();
                self.literals.text(&text) as usize
            },
        )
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
        self.bind(
            b,
            std::ptr::from_ref(inst) as usize,
            || {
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
                format!(
                    "inst:{}",
                    serde_json::json!([program.unit_name, procedure, block, index])
                )
            },
            |name| resolve_metadata(&[program], name),
        )
    }
}

impl LowerFunc<'_> {
    pub(crate) fn site_address(
        &self,
        b: &mut FunctionBuilder<'_>,
        handle: code::Site,
        offset: usize,
    ) -> Value {
        self.symbols.bind(
            b,
            handle.ptr as usize + offset,
            || {
                self.literals.with_site(handle, |site| {
                    let (block, index) = self.at.get();
                    let early = (!site.early.is_null()).then(|| self.method());
                    let expected = site.expected.map(|(p, f)| (&self.programs[p].unit_name, f));
                    let collection = site.collection.map(|method| format!("{method:?}"));
                    // A fresh site has empty caches. Its shape and the call must
                    // refer to the same allocation, even among identical calls.
                    format!(
                        "site:{}",
                        serde_json::json!([
                            self.program.unit_name,
                            self.procedure,
                            block,
                            index,
                            site.name,
                            site.kind,
                            site.public_only,
                            site.wants_result,
                            collection,
                            early,
                            expected,
                            offset
                        ])
                    )
                })
            },
            |name| {
                self.literals.with_site(handle, |site| {
                    let data = name.strip_prefix("site:").unwrap();
                    let (
                        unit,
                        proc,
                        block,
                        index,
                        member,
                        kind,
                        public_only,
                        wants_result,
                        collection,
                        early,
                        expected,
                        offset,
                    ): SiteName = serde_json::from_str(data).unwrap();
                    let p = project(self.programs, &unit);
                    assert_eq!(
                        (p, proc, (block, index)),
                        (self.program_index, self.procedure, self.at.get())
                    );
                    let early = early.map_or(std::ptr::null(), |method| {
                        std::ptr::from_ref(self.programs[p].com_method(method).unwrap())
                    });
                    let expected = expected.map(|(unit, f)| {
                        let p = project(self.programs, &unit);
                        assert!(f < self.programs[p].funcs.len());
                        (p, f)
                    });
                    let collection = collection.map(|method| match method.as_str() {
                        "Add" => CollectionMethod::Add,
                        "Item" => CollectionMethod::Item,
                        "Count" => CollectionMethod::Count,
                        "Remove" => CollectionMethod::Remove,
                        _ => panic!("unknown collection method {method}"),
                    });
                    assert_eq!(site.name, member);
                    assert_eq!(site.kind, kind);
                    assert_eq!(site.public_only, public_only);
                    assert_eq!(site.wants_result, wants_result);
                    assert_eq!(site.collection, collection);
                    assert_eq!(site.early, early);
                    assert_eq!(site.expected, expected);
                    assert!(site.found.get().is_none());
                    assert_eq!(site.shape.get(), [0; 2]);
                    assert!(
                        offset == 0 || offset == std::mem::offset_of!(plain::MemberSite, shape)
                    );
                    std::ptr::from_ref(site) as usize + offset
                })
            },
        )
    }
}

pub(crate) type SiteName = (
    String,
    usize,
    usize,
    usize,
    String,
    ProjectMemberKind,
    bool,
    bool,
    Option<String>,
    Option<calcvba_ir::ComMethodRef>,
    Option<(String, usize)>,
    usize,
);

/// A descriptor's string is the UTF-8 text itself, never its payload bits.
/// The other fields (including the length in index) are ordinary numbers.
pub(crate) trait Descriptor: std::fmt::Debug + PartialEq {
    const KIND: &'static str;
    fn name(&self, text: Option<&str>) -> serde_json::Value;
    fn resolve(name: serde_json::Value, literals: &code::Literals) -> Self;
}

fn payload(text: Option<&str>, value: i64) -> serde_json::Value {
    text.map_or_else(|| value.into(), Into::into)
}

fn resolve_payload(
    value: serde_json::Value,
    text: bool,
    index: i32,
    literals: &code::Literals,
) -> i64 {
    if text {
        let text = value.as_str().unwrap();
        assert_eq!(text.len(), index as usize);
        literals.text(text) as i64
    } else {
        value.as_i64().unwrap()
    }
}

impl Descriptor for JitVariantOperandDesc {
    const KIND: &'static str = "operands";
    fn name(&self, text: Option<&str>) -> serde_json::Value {
        serde_json::json!([self.kind, payload(text, self.value), self.area, self.index])
    }
    fn resolve(name: serde_json::Value, literals: &code::Literals) -> Self {
        let (kind, value, area, index) = serde_json::from_value(name).unwrap();
        let value = resolve_payload(value, kind == JIT_VARIANT_OPERAND_STR_UTF8, index, literals);
        Self {
            kind,
            _pad: 0,
            value,
            area,
            index,
        }
    }
}
impl Descriptor for JitCallArgDesc {
    const KIND: &'static str = "arguments";
    fn name(&self, text: Option<&str>) -> serde_json::Value {
        serde_json::json!([
            self.kind,
            self.aux,
            payload(text, self.value),
            self.area,
            self.index
        ])
    }
    fn resolve(name: serde_json::Value, literals: &code::Literals) -> Self {
        let (kind, aux, value, area, index) = serde_json::from_value(name).unwrap();
        let text = matches!(
            kind,
            JIT_CALL_ARG_BYVAL_VARIANT | JIT_CALL_ARG_BYREF_COPY | JIT_CALL_ARG_BYVAL_OVERRIDE
        ) && aux == JIT_VARIANT_OPERAND_STR_UTF8;
        let value = resolve_payload(value, text, index, literals);
        Self {
            kind,
            aux,
            value,
            area,
            index,
        }
    }
}
impl Descriptor for JitCallArgNameDesc {
    const KIND: &'static str = "names";
    fn name(&self, text: Option<&str>) -> serde_json::Value {
        text.into()
    }
    fn resolve(name: serde_json::Value, literals: &code::Literals) -> Self {
        let (ptr, len) = if name.is_null() {
            (0, -1)
        } else {
            let text = name.as_str().unwrap();
            (literals.text(text) as i64, text.len() as i32)
        };
        Self { ptr, len, _pad: 0 }
    }
}
