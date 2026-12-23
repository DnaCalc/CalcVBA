//! Which temporaries a path still reads.
//!
//! A statement boundary clears the temporaries of the statement before it, so a value matters
//! until the last instruction that reads it, or updates what it holds in place, on any path to
//! such a boundary. Paths include those from a fault to its handler and from there to every
//! block the runtime may continue at.

use super::*;
use crate::plan::Bits;
use calcvba_ir::analysis::{operands, written_places};
use calcvba_ir::inst::terminator_operands;

pub(crate) struct Live<'a> {
    func: &'a CalcFunc,
    handles_errors: bool,
    runtime_targets: &'a [BlockId],
    position: HashMap<BlockId, usize>,
    /// The temporaries that are live where each block starts, by its position.
    at_start: Vec<Bits>,
}

impl<'a> Live<'a> {
    pub(crate) fn new(
        func: &'a CalcFunc,
        handles_errors: bool,
        runtime_targets: &'a [BlockId],
    ) -> Self {
        let position = func.blocks.iter().enumerate();
        let mut live = Self {
            func,
            handles_errors,
            runtime_targets,
            position: position.map(|(index, block)| (block.id, index)).collect(),
            at_start: vec![Bits::new(func.temps.len(), false); func.blocks.len()],
        };
        loop {
            let mut changed = false;
            for index in (0..func.blocks.len()).rev() {
                let start = live.walk(index, |_, _| {});
                changed |= live.at_start[index].combine(&start, |a, b| a | b);
            }
            if !changed {
                return live;
            }
        }
    }

    /// The first temporary from which on none is live at the start of `block`.
    pub(crate) fn end_at(&self, block: BlockId) -> usize {
        self.position
            .get(&block)
            .and_then(|index| self.at_start[*index].iter_from(0).last())
            .map_or(0, |last| last + 1)
    }

    /// Go through a block from its end: `visit` gets each instruction with what is live after
    /// it. Answers what is live before the block.
    pub(crate) fn walk(&self, index: usize, mut visit: impl FnMut(&'a CalcInst, &Bits)) -> Bits {
        let block = &self.func.blocks[index];
        let temps = self.func.temps.len();
        let mut live = Bits::new(temps, false);
        let join = |live: &mut Bits, id: &BlockId| {
            if let Some(index) = self.position.get(id) {
                live.combine(&self.at_start[*index], |a, b| a | b);
            }
        };
        for id in calcvba_ir::terminator_successors(&block.terminator) {
            join(&mut live, &id);
        }
        if matches!(
            block.terminator,
            CalcTerminator::FaultDispatch { .. }
                | CalcTerminator::Resume
                | CalcTerminator::ResumeNext
                | CalcTerminator::ResumeLabel(_)
                | CalcTerminator::GoSubReturn
        ) {
            for id in self.runtime_targets {
                join(&mut live, id);
            }
        }
        let read = |live: &mut Bits, operand: &CalcOperand| {
            if let CalcOperand::Use(CalcPlace::Temp(temp)) = operand {
                live.set(temp.0, true);
            }
        };
        for operand in terminator_operands(&block.terminator) {
            read(&mut live, operand);
        }
        let handler = block.fault_target.filter(|_| self.handles_errors);
        if let Some(handler) = &handler {
            join(&mut live, handler);
        }
        for inst in block.instrs.iter().rev() {
            visit(inst, &live);
            if let CalcInst::StmtBoundary {
                clear_temps_from, ..
            } = inst
            {
                live.clear_from((*clear_temps_from).min(temps));
            }
            match replaced(inst) {
                Some(temp) => live.set(temp, false),
                None => {
                    for place in written_places(inst) {
                        if let CalcPlace::Temp(temp) = place {
                            live.set(temp.0, true);
                        }
                    }
                }
            }
            for operand in operands(inst) {
                read(&mut live, operand);
            }
            // It may fail before it writes.
            if let Some(handler) = &handler {
                join(&mut live, handler);
            }
        }
        live
    }
}

/// The temporary whose value `inst` only replaces, and writes nothing else.
fn replaced(inst: &CalcInst) -> Option<usize> {
    match inst {
        CalcInst::Assign { dst, .. }
        | CalcInst::Box { dst, .. }
        | CalcInst::Unbox { dst, .. }
        | CalcInst::Coerce { dst, .. }
        | CalcInst::Truthy { dst, .. }
        | CalcInst::Arith { dst, .. }
        | CalcInst::Div { dst, .. }
        | CalcInst::Pow { dst, .. }
        | CalcInst::Neg { dst, .. }
        | CalcInst::Concat { dst, .. }
        | CalcInst::Compare { dst, .. }
        | CalcInst::CompareObjectIs { dst, .. }
        | CalcInst::Logical { dst, .. }
        | CalcInst::Not { dst, .. }
        | CalcInst::TypeOfIs { dst, .. }
        | CalcInst::NewRecord { dst, .. }
        | CalcInst::FieldGet { dst, .. }
        | CalcInst::RecordGet { dst, .. }
        | CalcInst::ArrayGet { dst, .. }
        | CalcInst::Bound { dst, .. } => match dst {
            CalcPlace::Temp(temp) => Some(temp.0),
            _ => None,
        },
        _ => None,
    }
}
