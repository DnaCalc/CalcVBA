//! Where the elements of an array are, kept in registers while a loop uses them.
//!
//! Finding an element reads the variable, the array's descriptor and the bounds of each
//! dimension. For an array that a loop indexes, those facts stay in registers after the first
//! access: only the comparison with the bounds is left for the next ones. An array whose first
//! count is 0 there is unknown, and the access reads the descriptor again.
//!
//! The same goes for an array in a field of a record variable, `r.Values(i)`, and for the
//! address of the record's own fields.
//!
//! Compiled code never moves an array itself. An instruction that writes the variable makes it
//! unknown, and so does, for an array that other procedures can reach, every call that may run
//! VBA code ([`LowerFunc::steps_to_memory`]).

use super::*;
use crate::plan::Lane;
use crate::texts::loops;
use calcvba_ir::CalcAddrBase;
use calcvba_ir::analysis::{escape_facts, written_places};
use calcvba_runtime::VbaRecordFieldKind as Kind;
use cranelift_frontend::Variable;

/// Arrays kept in registers at most, and the dimensions of one.
const MAX_VIEWS: usize = 6;
const MAX_DIMENSIONS: usize = 3;

/// An array variable that a loop indexes, an array in a record variable, or with no dimensions
/// a record variable whose fields a loop uses.
pub(crate) struct Viewed {
    place: CalcPlace,
    /// Where in the record the field starts.
    field: Option<usize>,
    dimensions: usize,
    /// Another procedure may give it other elements.
    shared: bool,
}

pub(crate) fn find(program: &CalcProgram, func: &CalcFunc) -> Vec<Viewed> {
    let mut found: Vec<Viewed> = Vec::new();
    let mut in_loop = None;
    let none = Vec::new();
    let mut escaped = None;
    for (position, block) in func.blocks.iter().enumerate() {
        for inst in &block.instrs {
            let (place, index, indices) = match inst {
                CalcInst::ArrayGet {
                    array: CalcOperand::Use(place),
                    indices,
                    ..
                }
                | CalcInst::ArraySet {
                    array: place,
                    indices,
                    ..
                } => (*place, None, indices),
                CalcInst::RecordArrayGet {
                    record: CalcOperand::Use(place),
                    index,
                    indices,
                    ..
                }
                | CalcInst::RecordArraySet {
                    record: place,
                    index,
                    indices,
                    ..
                } => (*place, Some(*index), indices),
                CalcInst::RecordGet {
                    record: CalcOperand::Use(place),
                    ..
                }
                | CalcInst::RecordSet { record: place, .. } => (*place, None, &none),
                _ => continue,
            };
            if indices.len() > MAX_DIMENSIONS
                || found.len() == MAX_VIEWS
                || !in_loop.get_or_insert_with(|| loops(func))[position]
            {
                continue;
            }
            let field = match (place_ty(program, func, place), index) {
                (Ok(CalcTy::Array(..) | CalcTy::Record(_)), None) => None,
                (Ok(CalcTy::Record(record)), Some(index)) => {
                    match array_field(program, *record, index) {
                        Some(offset) => Some(offset),
                        None => continue,
                    }
                }
                _ => continue,
            };
            if (found.iter()).any(|known| known.place == place && known.field == field) {
                continue;
            }
            let shared = match place {
                CalcPlace::Temp(_) => continue,
                CalcPlace::Global(_) => true,
                CalcPlace::Local(id) => {
                    let by_ref = func.locals[id.0].param.as_ref();
                    by_ref.is_some_and(|info| info.by_ref)
                        || escaped.get_or_insert_with(|| escape_facts(func).locals)[id.0]
                }
            };
            found.push(Viewed {
                place,
                field,
                dimensions: indices.len(),
                shared,
            });
        }
    }
    found
}

/// Where in a record a field with a dynamic array starts.
fn array_field(
    program: &CalcProgram,
    record: calcvba_ir::RecordLayoutId,
    index: usize,
) -> Option<usize> {
    let layout = calcvba_rt_abi::vba_record_layout_for_program_record(program, record).ok()?;
    let field = layout.fields().get(index)?;
    matches!(field.kind(), Kind::DynamicArray { .. }).then(|| field.offset())
}

/// Whether a new value of this kind may bring other arrays along.
fn brings_arrays(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Record(_) | Kind::DynamicArray { .. } | Kind::FixedArray { .. }
    )
}

pub(crate) struct View {
    place: CalcPlace,
    field: Option<usize>,
    shared: bool,
    pointer: ir::Type,
    data: Variable,
    /// The lower bound and the count of each dimension, in the descriptor's order.
    bounds: Vec<(Variable, Variable)>,
}

impl View {
    pub(crate) fn declare(
        builder: &mut FunctionBuilder<'_>,
        pointer: ir::Type,
        viewed: &Viewed,
    ) -> Self {
        let mut variable = |ty| {
            let variable = builder.declare_var(ty);
            let zero = builder.ins().iconst(ty, 0);
            builder.def_var(variable, zero);
            variable
        };
        Self {
            place: viewed.place,
            field: viewed.field,
            shared: viewed.shared,
            pointer,
            data: variable(pointer),
            bounds: (0..viewed.dimensions)
                .map(|_| (variable(types::I32), variable(types::I32)))
                .collect(),
        }
    }

    pub(crate) fn data(&self, builder: &mut FunctionBuilder<'_>) -> Value {
        builder.use_var(self.data)
    }

    pub(crate) fn bounds(&self, builder: &mut FunctionBuilder<'_>) -> Vec<(Value, Value)> {
        let read = |(lower, count): &(Variable, Variable)| {
            (builder.use_var(*lower), builder.use_var(*count))
        };
        self.bounds.iter().map(read).collect()
    }

    /// Keep what the descriptor said.
    pub(crate) fn keep(
        &self,
        builder: &mut FunctionBuilder<'_>,
        data: Value,
        bounds: &[(Value, Value)],
    ) {
        builder.def_var(self.data, data);
        for ((lower, count), (lower_value, count_value)) in self.bounds.iter().zip(bounds) {
            builder.def_var(*lower, *lower_value);
            builder.def_var(*count, *count_value);
        }
    }

    fn forget(&self, builder: &mut FunctionBuilder<'_>) {
        let (unknown, ty) = match self.bounds.first() {
            Some((_, count)) => (*count, types::I32),
            None => (self.data, self.pointer),
        };
        let none = builder.ins().iconst(ty, 0);
        builder.def_var(unknown, none);
    }
}

impl LowerFunc<'_> {
    /// The registers for an array variable, for the array at `field` of a record variable, or with
    /// no dimensions for a record variable itself.
    pub(crate) fn view(
        &self,
        place: CalcPlace,
        field: Option<usize>,
        dimensions: usize,
    ) -> Option<&View> {
        let views = &self.inline.as_ref()?.views;
        views.iter().find(|view| {
            view.place == place && view.field == field && view.bounds.len() == dimensions
        })
    }

    /// VBA code may run now.
    pub(crate) fn forget_shared_views(&self, builder: &mut FunctionBuilder<'_>) {
        for view in self.inline.iter().flat_map(|inline| &inline.views) {
            if view.shared {
                view.forget(builder);
            }
        }
    }

    /// The first of `insts` is next: forget the arrays it may replace.
    pub(crate) fn forget_written_views(
        &self,
        builder: &mut FunctionBuilder<'_>,
        insts: &[CalcInst],
    ) -> Result<(), JitError> {
        let Some(inline) = self
            .inline
            .as_ref()
            .filter(|inline| !inline.views.is_empty())
        else {
            return Ok(());
        };
        let Some(inst) = insts.first() else {
            return Ok(());
        };
        if self.keeps_arrays(insts)? {
            return Ok(());
        }
        // What an object holds may be here as a ByRef parameter.
        if matches!(
            inst,
            CalcInst::FieldSet { .. }
                | CalcInst::FieldArraySet { .. }
                | CalcInst::PredeclaredSet { .. }
                | CalcInst::PredeclaredExternSet { .. }
                | CalcInst::ExternGlobalSet { .. }
                | CalcInst::MakeRef { .. }
                | CalcInst::AddrOf { .. }
        ) {
            self.forget_shared_views(builder);
        }
        for place in written_places(inst) {
            if Lane::of(self.declared_ty(place)?).is_some() {
                continue;
            }
            match place {
                CalcPlace::Temp(temp) if !self.names_a_variable(temp) => {}
                // It may name an array or a record that no other procedure can reach.
                CalcPlace::Temp(_) if !matches!(inst, CalcInst::ReleaseRef { .. }) => {
                    for view in &inline.views {
                        view.forget(builder);
                    }
                }
                CalcPlace::Temp(_) => {}
                // Two parameters may name one array.
                place if self.can_be_shared(place) => self.forget_shared_views(builder),
                _ => {}
            }
            for view in inline.views.iter().filter(|view| view.place == place) {
                view.forget(builder);
            }
        }
        Ok(())
    }

    /// Whether the first instruction itself replaces no array, though it writes into one, into a
    /// record or into an object. Where it calls a helper that may run VBA code, such as the default
    /// property of an object in a Variant, [`Self::steps_to_memory`] forgets the shared arrays.
    fn keeps_arrays(&self, insts: &[CalcInst]) -> Result<bool, JitError> {
        let number = |value: &CalcOperand| Ok::<_, JitError>(self.operand_lane(value)?.is_some());
        let keeps = |ty: &CalcTy| self.kind_of(ty).is_some_and(|kind| !brings_arrays(&kind));
        Ok(match &insts[0] {
            CalcInst::ArraySet { array, .. } => match self.declared_ty(*array)? {
                CalcTy::Array(element, _) => keeps(element),
                CalcTy::Variant => true,
                _ => false,
            },
            CalcInst::RecordSet { record, index, .. }
            | CalcInst::RecordArraySet { record, index, .. } => {
                match self.kind_of(self.declared_ty(*record)?) {
                    Some(Kind::Record(layout)) => match layout.fields().get(*index) {
                        Some(field) => match (field.kind(), &insts[0]) {
                            (
                                Kind::DynamicArray { element } | Kind::FixedArray { element, .. },
                                CalcInst::RecordArraySet { .. },
                            ) => !brings_arrays(element),
                            (kind, _) => !brings_arrays(kind),
                        },
                        None => false,
                    },
                    _ => false,
                }
            }
            CalcInst::FieldSet { value, .. } | CalcInst::FieldArraySet { value, .. } => {
                number(value)?
            }
            CalcInst::MakeRef {
                base: CalcAddrBase::Place(place),
                path,
                ..
            } => {
                crate::inline::places::reference_in_passing(insts)
                    || (self.kind_at(*place, path)?).is_some_and(|kind| !brings_arrays(&kind))
            }
            _ => false,
        })
    }

    fn can_be_shared(&self, place: CalcPlace) -> bool {
        match place {
            CalcPlace::Local(id) => {
                let by_ref = self.func.locals[id.0].param.as_ref();
                by_ref.is_some_and(|info| info.by_ref)
            }
            _ => true,
        }
    }
}
