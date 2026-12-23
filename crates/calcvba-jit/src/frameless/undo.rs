//! Numbers a frameless procedure writes into the arrays and records it is given.
//!
//! Those go straight to where they belong, so that whatever reads them later in the call finds
//! them. But a procedure that gives up must leave nothing behind: before each write it keeps
//! the address and the value there, and giving up puts the values back, the last one first. That
//! takes a write that happens at most once in a call, and an order known beforehand, so a
//! procedure with a loop has no frameless form if it writes this way.

use super::*;
use cranelift_frontend::Variable;

/// Whether an instruction writes into an array or a record.
pub(super) fn changes(inst: &CalcInst) -> bool {
    matches!(
        inst,
        CalcInst::ArraySet { .. } | CalcInst::RecordSet { .. } | CalcInst::RecordArraySet { .. }
    )
}

/// Whether what it writes into is a parameter, or an element on its way back into one.
pub(super) fn given(func: &CalcFunc, inst: &CalcInst) -> bool {
    let (CalcInst::ArraySet { array: place, .. }
    | CalcInst::RecordSet { record: place, .. }
    | CalcInst::RecordArraySet { record: place, .. }) = inst
    else {
        return false;
    };
    match place {
        CalcPlace::Local(id) => is_by_ref(func, id.0),
        CalcPlace::Temp(_) => true,
        CalcPlace::Global(_) => false,
    }
}

/// For each block of a procedure, a number higher than that of every block that can run before
/// it, if no block runs twice.
pub(super) fn ranks(func: &CalcFunc) -> Option<Vec<usize>> {
    let position = |id: BlockId| func.blocks.iter().position(|block| block.id == id);
    let mut before = vec![0; func.blocks.len()];
    let mut next = Vec::with_capacity(func.blocks.len());
    for block in &func.blocks {
        let after = match &block.terminator {
            CalcTerminator::Jump(next) => vec![position(*next)?],
            CalcTerminator::Branch {
                then_blk, else_blk, ..
            } => vec![position(*then_blk)?, position(*else_blk)?],
            _ => Vec::new(),
        };
        for at in &after {
            before[*at] += 1;
        }
        next.push(after);
    }
    let mut ready: Vec<usize> = (0..before.len()).filter(|at| before[*at] == 0).collect();
    let mut ranks = vec![0; before.len()];
    let mut ranked = 0;
    while let Some(at) = ready.pop() {
        ranks[at] = ranked;
        ranked += 1;
        for &after in &next[at] {
            before[after] -= 1;
            if before[after] == 0 {
                ready.push(after);
            }
        }
    }
    (ranked == ranks.len()).then_some(ranks)
}

/// One write: its address, 0 until it happens, and what was there.
struct Change {
    address: Variable,
    before: Variable,
    ty: std::cell::Cell<Option<ir::Type>>,
    /// The rank of its block.
    rank: std::cell::Cell<usize>,
}

/// The writes of a procedure, in the order they are lowered in.
#[derive(Default)]
pub(super) struct Changes {
    all: Vec<Change>,
    lowered: std::cell::Cell<usize>,
    ranks: Vec<usize>,
    /// The rank of the block being lowered.
    rank: std::cell::Cell<usize>,
}

impl Changes {
    pub(super) fn declare(builder: &mut FunctionBuilder<'_>, func: &CalcFunc) -> Self {
        let writes = func.blocks.iter().flat_map(|block| &block.instrs);
        let all = writes
            .filter(|inst| changes(inst))
            .map(|_| {
                let [address, before] = std::array::from_fn(|_| {
                    let variable = builder.declare_var(types::I64);
                    let none = builder.ins().iconst(types::I64, 0);
                    builder.def_var(variable, none);
                    variable
                });
                Change {
                    address,
                    before,
                    ty: Default::default(),
                    rank: Default::default(),
                }
            })
            .collect();
        Self {
            all,
            lowered: Default::default(),
            ranks: ranks(func).unwrap_or_default(),
            rank: Default::default(),
        }
    }
}

impl LowerFunc<'_> {
    /// The block at this position is lowered next.
    pub(crate) fn begin_changes(&self, position: usize) {
        if let Some(frameless) = self.frameless() {
            let changes = &frameless.changes;
            let rank = changes.ranks.get(position).copied();
            changes.rank.set(rank.unwrap_or_default());
        }
    }

    /// A number of this type is about to be written to `address`.
    pub(crate) fn keep_for_undo(
        &self,
        builder: &mut FunctionBuilder<'_>,
        lane: Lane,
        address: Value,
    ) -> Result<(), JitError> {
        let Some(frameless) = self.frameless() else {
            return Ok(());
        };
        let changes = &frameless.changes;
        let at = changes.lowered.get();
        changes.lowered.set(at + 1);
        let change = (changes.all.get(at))
            .ok_or_else(|| JitError::Compile("a write is counted beforehand".into()))?;
        let ty = match lane {
            Lane::Byte => types::I8,
            Lane::Bool | Lane::Integer => types::I16,
            Lane::Long | Lane::Single => types::I32,
            Lane::LongLong | Lane::Currency | Lane::Double | Lane::Date => types::I64,
        };
        let before = builder.ins().load(ty, trusted(), address, 0);
        let before = if ty == types::I64 {
            before
        } else {
            builder.ins().uextend(types::I64, before)
        };
        change.ty.set(Some(ty));
        change.rank.set(changes.rank.get());
        builder.def_var(change.before, before);
        builder.def_var(change.address, address);
        Ok(())
    }

    /// Put back what was there before the writes, on the way to giving up.
    pub(crate) fn undo_changes(&self, builder: &mut FunctionBuilder<'_>) {
        let Some(frameless) = self.frameless() else {
            return;
        };
        let mut all: Vec<_> = frameless.changes.all.iter().collect();
        // Those of one block keep their order.
        all.sort_by_key(|change| change.rank.get());
        for change in all.into_iter().rev() {
            let Some(ty) = change.ty.get() else { continue };
            let address = builder.use_var(change.address);
            let [put_back, next] = self.branches(builder);
            builder.ins().brif(address, put_back, &[], next, &[]);
            self.enter(builder, put_back);
            let before = builder.use_var(change.before);
            let before = if ty == types::I64 {
                before
            } else {
                builder.ins().ireduce(ty, before)
            };
            builder.ins().store(trusted(), before, address, 0);
            builder.ins().jump(next, &[]);
            self.enter(builder, next);
        }
    }
}
