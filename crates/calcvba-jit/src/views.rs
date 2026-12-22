//! Where the elements of an array are, kept in registers while a loop uses them.
//!
//! Finding an element reads the variable, the array's descriptor and the bounds of each
//! dimension. For an array that a loop indexes, those facts stay in registers after the first
//! access: only the comparison with the bounds is left for the next ones. An array whose first
//! count is 0 there is unknown, and the access reads the descriptor again.
//!
//! Compiled code never moves an array itself. An instruction that writes the variable makes it
//! unknown, and so does, for an array that other procedures can reach, every call that may run
//! VBA code ([`LowerFunc::steps_to_memory`]).

use super::*;
use crate::plan::Lane;
use crate::texts::loops;
use calcvba_ir::analysis::{escape_facts, written_places};
use cranelift_frontend::Variable;

/// Arrays kept in registers at most, and the dimensions of one.
const MAX_VIEWS: usize = 6;
const MAX_DIMENSIONS: usize = 3;

/// An array variable that a loop indexes.
pub(crate) struct Viewed {
    place: CalcPlace,
    dimensions: usize,
    /// Another procedure may give it other elements.
    shared: bool,
}

pub(crate) fn find(program: &CalcProgram, func: &CalcFunc) -> Vec<Viewed> {
    let mut found: Vec<Viewed> = Vec::new();
    let mut in_loop = None;
    let mut escaped = None;
    for (position, block) in func.blocks.iter().enumerate() {
        for inst in &block.instrs {
            let (place, indices) = match inst {
                CalcInst::ArrayGet {
                    array: CalcOperand::Use(place),
                    indices,
                    ..
                }
                | CalcInst::ArraySet {
                    array: place,
                    indices,
                    ..
                } => (*place, indices),
                _ => continue,
            };
            if indices.len() > MAX_DIMENSIONS
                || found.len() == MAX_VIEWS
                || found.iter().any(|known| known.place == place)
                || !in_loop.get_or_insert_with(|| loops(func))[position]
                || !matches!(place_ty(program, func, place), Ok(CalcTy::Array(..)))
            {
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
                dimensions: indices.len(),
                shared,
            });
        }
    }
    found
}

pub(crate) struct View {
    place: CalcPlace,
    shared: bool,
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
            shared: viewed.shared,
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
        if let Some((_, count)) = self.bounds.first() {
            let unknown = builder.ins().iconst(types::I32, 0);
            builder.def_var(*count, unknown);
        }
    }
}

impl LowerFunc<'_> {
    pub(crate) fn view(&self, place: CalcPlace, dimensions: usize) -> Option<&View> {
        let views = &self.inline.as_ref()?.views;
        views
            .iter()
            .find(|view| view.place == place && view.bounds.len() == dimensions)
    }

    /// VBA code may run now.
    pub(crate) fn forget_shared_views(&self, builder: &mut FunctionBuilder<'_>) {
        for view in self.inline.iter().flat_map(|inline| &inline.views) {
            if view.shared {
                view.forget(builder);
            }
        }
    }

    /// `inst` is next: forget the arrays it may replace.
    pub(crate) fn forget_written_views(
        &self,
        builder: &mut FunctionBuilder<'_>,
        inst: &CalcInst,
    ) -> Result<(), JitError> {
        let Some(inline) = self
            .inline
            .as_ref()
            .filter(|inline| !inline.views.is_empty())
        else {
            return Ok(());
        };
        if matches!(inst, CalcInst::ArraySet { .. }) {
            return Ok(());
        }
        for place in written_places(inst) {
            if Lane::of(self.declared_ty(place)?).is_some() {
                continue;
            }
            // Two parameters may name one array.
            if !matches!(place, CalcPlace::Temp(_)) && self.can_be_shared(place) {
                self.forget_shared_views(builder);
            }
            for view in inline.views.iter().filter(|view| view.place == place) {
                view.forget(builder);
            }
        }
        Ok(())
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
