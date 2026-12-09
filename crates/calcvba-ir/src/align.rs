//! How a procedure's code carries over an edit that only declares variables: the VBE lets a
//! procedure paused on the call stack go on after a `Dim` is added to it, so a debugger
//! moves the paused activation onto the new code at the same place.

use serde_json::Value;

use crate::ids::{BlockId, LocalId, TempId};
use crate::inst::{CalcBlock, CalcInst, CalcTerminator, ErrorHandler};
use crate::program::CalcFunc;
use crate::value::{CalcOperand, CalcPlace};

/// Where each part of a procedure's old code is in its new code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alignment {
    /// Each old block's new block.
    pub blocks: Vec<BlockId>,
    /// Each old temporary's new one (`None` for one the old code never uses).
    pub temps: Vec<Option<TempId>>,
}

/// The alignment of `old` with `new` when `new` is `old` with variables added and nothing
/// else changed: `locals` pairs each old local with its new index, and every new local
/// without a pair is added. The added variables may only be initialized, each by a
/// statement of its own (as a `Dim x As Long` is); any other difference gives `None`.
pub fn added_variables(
    old: &CalcFunc,
    new: &CalcFunc,
    locals: &[(usize, usize)],
) -> Option<Alignment> {
    if locals.len() != old.locals.len() || old.entry.0 >= old.blocks.len() {
        return None;
    }
    let mut local_map = vec![None; old.locals.len()];
    let mut added = vec![true; new.locals.len()];
    for &(from, to) in locals {
        *local_map.get_mut(from)? = Some(to);
        *added.get_mut(to)? = false;
    }
    // The new code's own blocks: an added variable's initializing statement and its pad.
    let mut extra: Vec<bool> = new
        .blocks
        .iter()
        .map(|block| initializes_added(block, &added))
        .collect();
    for block in &new.blocks {
        if let CalcTerminator::FaultDispatch { resume, .. } = block.terminator
            && block.instrs.is_empty()
            && extra.get(resume.0).copied().unwrap_or(false)
        {
            extra[block.id.0] = true;
        }
    }
    let kept: Vec<BlockId> = (0..new.blocks.len())
        .filter(|&index| !extra[index])
        .map(BlockId)
        .collect();
    if kept.len() != old.blocks.len()
        || old.blocks.iter().enumerate().any(|(i, b)| b.id.0 != i)
        || new.blocks.iter().enumerate().any(|(i, b)| b.id.0 != i)
    {
        return None;
    }
    let mut walk = Walk {
        locals: local_map,
        global_sources: None,
        temps: vec![None; old.temps.len()],
        temps_back: vec![None; new.temps.len()],
        clears: Vec::new(),
        extra: &extra,
        new,
        kept: &kept,
    };
    if !walk.block(old.entry, new.entry) {
        return None;
    }
    for (index, block) in old.blocks.iter().enumerate() {
        if !walk.same_block(block, &new.blocks[kept[index].0]) {
            return None;
        }
    }
    // A statement boundary releases the same temporaries before and after.
    for &(before, after) in &walk.clears {
        if walk
            .temps
            .iter()
            .enumerate()
            .any(|(from, to)| to.is_some_and(|to| (from >= before) != (to.0 >= after)))
        {
            return None;
        }
    }
    if walk
        .temps
        .iter()
        .enumerate()
        .any(|(from, to)| to.is_some_and(|to| old.temps[from] != new.temps[to.0]))
    {
        return None;
    }
    let temps = walk.temps;
    Some(Alignment {
        blocks: kept,
        temps,
    })
}

/// Whether active block headers still compute the state kept by the stopped frame.
/// The instructions exclude statement boundaries. `global_sources` maps each new
/// global to its old index when the edit added globals. The active blocks' known
/// temporary pairs also cover an inner header's use of its outer receiver.
pub fn held_code_matches<'a>(
    old: &CalcFunc,
    new: &CalcFunc,
    headers: impl IntoIterator<Item = (Vec<&'a CalcInst>, Vec<&'a CalcInst>)>,
    locals: &[(usize, usize)],
    global_sources: Option<&[Option<usize>]>,
    temps: &[Option<TempId>],
) -> bool {
    let mut local_map = vec![None; old.locals.len()];
    for &(from, to) in locals {
        local_map[from] = Some(to);
    }
    let mut temps_back = vec![None; new.temps.len()];
    for (from, to) in temps.iter().enumerate() {
        if let Some(to) = to {
            temps_back[to.0] = Some(from);
        }
    }
    let mut walk = Walk {
        locals: local_map,
        global_sources,
        temps: temps.to_vec(),
        temps_back,
        clears: Vec::new(),
        extra: &[],
        new,
        kept: &[],
    };
    headers.into_iter().all(|(before, after)| {
        before.len() == after.len()
            && before
                .into_iter()
                .zip(after)
                .all(|(before, after)| walk.same_json(before, after))
    }) && walk
        .temps
        .iter()
        .enumerate()
        .all(|(from, to)| to.is_none_or(|to| old.temps[from] == new.temps[to.0]))
}

/// Whether `block` is a statement that only sets an added variable to a constant: a
/// statement boundary, then constant coercions into temporaries and assignments to added
/// variables.
fn initializes_added(block: &CalcBlock, added: &[bool]) -> bool {
    let added_local = |place: &CalcPlace| matches!(place, CalcPlace::Local(LocalId(index)) if added.get(*index).copied().unwrap_or(false));
    let mut instrs = block.instrs.iter();
    if !matches!(instrs.next(), Some(CalcInst::StmtBoundary { .. })) {
        return false;
    }
    let mut assigns = 0;
    for inst in instrs {
        match inst {
            CalcInst::Coerce {
                dst: CalcPlace::Temp(_),
                src: CalcOperand::Const(_),
                ..
            } => {}
            CalcInst::Assign { dst, value } if added_local(dst) => {
                if !matches!(
                    value,
                    CalcOperand::Const(_) | CalcOperand::Use(CalcPlace::Temp(_))
                ) {
                    return false;
                }
                assigns += 1;
            }
            _ => return false,
        }
    }
    assigns > 0 && matches!(block.terminator, CalcTerminator::Jump(_))
}

struct Walk<'a> {
    locals: Vec<Option<usize>>,
    global_sources: Option<&'a [Option<usize>]>,
    temps: Vec<Option<TempId>>,
    temps_back: Vec<Option<usize>>,
    /// Each pair of statement boundaries' `clear_temps_from`.
    clears: Vec<(usize, usize)>,
    extra: &'a [bool],
    new: &'a CalcFunc,
    kept: &'a [BlockId],
}

impl Walk<'_> {
    /// Whether new block `to` is where old block `from` went, through the new code's own
    /// blocks (which fall through to the next statement).
    fn block(&self, from: BlockId, mut to: BlockId) -> bool {
        for _ in 0..=self.new.blocks.len() {
            if !self.extra.get(to.0).copied().unwrap_or(false) {
                return self.kept.get(from.0) == Some(&to);
            }
            let CalcTerminator::Jump(next) = self.new.blocks[to.0].terminator else {
                return false;
            };
            to = next;
        }
        false
    }

    fn same_block(&mut self, old: &CalcBlock, new: &CalcBlock) -> bool {
        let fault = match (old.fault_target, new.fault_target) {
            (None, None) => true,
            (Some(from), Some(to)) => self.block(from, to),
            _ => false,
        };
        fault
            && old.instrs.len() == new.instrs.len()
            && old
                .instrs
                .iter()
                .zip(&new.instrs)
                .all(|(a, b)| self.same_inst(a, b))
            && self.same_terminator(&old.terminator, &new.terminator)
    }

    fn same_inst(&mut self, old: &CalcInst, new: &CalcInst) -> bool {
        match (old, new) {
            // The statement's index in the source map moves with the edit.
            (
                CalcInst::StmtBoundary {
                    clear_temps_from: before,
                    ..
                },
                CalcInst::StmtBoundary {
                    clear_temps_from: after,
                    ..
                },
            ) => {
                self.clears.push((*before, *after));
                true
            }
            (
                CalcInst::SetErrorHandler(ErrorHandler::GotoLabel(from)),
                CalcInst::SetErrorHandler(ErrorHandler::GotoLabel(to)),
            ) => self.block(*from, *to),
            _ => self.same_json(old, new),
        }
    }

    fn same_terminator(&mut self, old: &CalcTerminator, new: &CalcTerminator) -> bool {
        use CalcTerminator as T;
        match (old, new) {
            (T::Jump(from), T::Jump(to)) | (T::ResumeLabel(from), T::ResumeLabel(to)) => {
                self.block(*from, *to)
            }
            (
                T::Branch {
                    cond: a,
                    then_blk: then_a,
                    else_blk: else_a,
                },
                T::Branch {
                    cond: b,
                    then_blk: then_b,
                    else_blk: else_b,
                },
            ) => {
                self.same_json(a, b) && self.block(*then_a, *then_b) && self.block(*else_a, *else_b)
            }
            (
                T::FaultDispatch {
                    resume: resume_a,
                    resume_next: next_a,
                },
                T::FaultDispatch {
                    resume: resume_b,
                    resume_next: next_b,
                },
            ) => self.block(*resume_a, *resume_b) && self.block(*next_a, *next_b),
            (
                T::GoSub {
                    target: target_a,
                    ret: ret_a,
                },
                T::GoSub {
                    target: target_b,
                    ret: ret_b,
                },
            ) => self.block(*target_a, *target_b) && self.block(*ret_a, *ret_b),
            (T::Raise { .. }, T::Raise { .. }) => self.same_json(old, new),
            (
                T::Return | T::Halt | T::Resume | T::ResumeNext | T::GoSubReturn | T::Unreachable,
                _,
            ) => old == new,
            _ => false,
        }
    }

    /// Compare two pieces of code that hold no block ids: equal but for local and temporary
    /// indices, which must follow the alignment.
    fn same_json<T: serde::Serialize>(&mut self, old: &T, new: &T) -> bool {
        match (serde_json::to_value(old), serde_json::to_value(new)) {
            (Ok(a), Ok(b)) => self.same_value(&a, &b),
            _ => false,
        }
    }

    fn same_value(&mut self, old: &Value, new: &Value) -> bool {
        match (old, new) {
            (Value::Object(a), Value::Object(b)) => {
                if a.len() == 1 && b.len() == 1 {
                    let index = |value: &Value| value.as_u64().map(|index| index as usize);
                    if let (Some(from), Some(to)) = (a.get("Local"), b.get("Local")) {
                        return match (index(from), index(to)) {
                            (Some(from), Some(to)) => {
                                self.locals.get(from).copied().flatten() == Some(to)
                            }
                            _ => false,
                        };
                    }
                    if let (Some(from), Some(to)) = (a.get("Temp"), b.get("Temp")) {
                        return match (index(from), index(to)) {
                            (Some(from), Some(to)) => self.temp(from, to),
                            _ => false,
                        };
                    }
                    if let Some(sources) = self.global_sources
                        && let (Some(from), Some(to)) = (a.get("Global"), b.get("Global"))
                    {
                        return match (index(from), index(to)) {
                            (Some(from), Some(to)) => sources.get(to) == Some(&Some(from)),
                            _ => false,
                        };
                    }
                }
                a.len() == b.len()
                    && a.iter().all(|(key, value)| {
                        b.get(key)
                            .is_some_and(|other| self.same_value(value, other))
                    })
            }
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| self.same_value(x, y))
            }
            _ => old == new,
        }
    }

    fn temp(&mut self, from: usize, to: usize) -> bool {
        let (Some(forward), Some(back)) = (self.temps.get(from), self.temps_back.get(to)) else {
            return false;
        };
        match (forward, back) {
            (None, None) => {
                self.temps[from] = Some(TempId(to));
                self.temps_back[to] = Some(from);
                true
            }
            (Some(mapped), Some(source)) => mapped.0 == to && *source == from,
            _ => false,
        }
    }
}
