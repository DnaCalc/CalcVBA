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

/// Whether the blocks of a procedure run in the order they are listed in, except for the ones
/// that only return.
pub(super) fn runs_forward(func: &CalcFunc) -> bool {
    let position = |id: BlockId| func.blocks.iter().position(|block| block.id == id);
    let returns = |at: usize| {
        let block = &func.blocks[at];
        block.instrs.is_empty() && matches!(block.terminator, CalcTerminator::Return)
    };
    func.blocks.iter().enumerate().all(|(at, block)| {
        let next = match &block.terminator {
            CalcTerminator::Jump(next) => vec![*next],
            CalcTerminator::Branch {
                then_blk, else_blk, ..
            } => vec![*then_blk, *else_blk],
            _ => Vec::new(),
        };
        (next.into_iter()).all(|next| position(next).is_some_and(|next| next > at || returns(next)))
    })
}

/// One write: its address, 0 until it happens, and what was there.
struct Change {
    address: Variable,
    before: Variable,
    ty: std::cell::Cell<Option<ir::Type>>,
}

/// The writes of a procedure, in the order they run.
#[derive(Default)]
pub(super) struct Changes {
    all: Vec<Change>,
    lowered: std::cell::Cell<usize>,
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
                }
            })
            .collect();
        Self {
            all,
            lowered: Default::default(),
        }
    }
}

impl LowerFunc<'_> {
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
        builder.def_var(change.before, before);
        builder.def_var(change.address, address);
        Ok(())
    }

    /// Put back what was there before the writes, on the way to giving up.
    pub(crate) fn undo_changes(&self, builder: &mut FunctionBuilder<'_>) {
        let Some(frameless) = self.frameless() else {
            return;
        };
        for change in frameless.changes.all.iter().rev() {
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
