//! `text = text & …` in a loop without copying the text each time.
//!
//! Joining makes a new string of the whole text, so building a text piece by piece takes time
//! that grows with the square of its length. A String variable a loop appends to therefore has a
//! buffer with room to grow: an ordinary String in an extra slot after the procedure's own
//! variables, released with them. Two registers go with it: how many characters of the buffer
//! are the variable's text (-1: the text is in the variable's own slot only), and whether the
//! slot is out of date.
//!
//! The pieces of one statement go behind the text without counting as part of it until the
//! statement assigns the variable, so an error in the middle leaves the variable as it was. Any
//! other instruction that reads the variable first brings its slot up to date.

use super::*;
use crate::inline::call_address;
use crate::plain;
use crate::plan::RecordElement;
use calcvba_ir::analysis::{escape_facts, operands, written_places};
use calcvba_ir::inst::terminator_operands;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_frontend::Variable;
use std::collections::{HashMap, HashSet};

/// One `&` whose left side is an appended text.
pub(crate) struct Step {
    /// Index in [`Texts::variables`].
    text: usize,
    /// The left side is the variable; otherwise the temporary the step before writes.
    first: bool,
    /// How many of the instructions after this one assign the result to the variable; 0 when
    /// another step follows.
    pub(crate) assignment: usize,
}

#[derive(Default)]
pub(crate) struct Texts {
    pub(crate) variables: Vec<usize>,
    /// By block position and instruction index.
    pub(crate) steps: HashMap<(usize, usize), Step>,
}

/// How many times each temporary is written and read.
fn count_uses(func: &CalcFunc) -> Vec<(usize, usize)> {
    let mut uses = vec![(0, 0); func.temps.len()];
    for block in &func.blocks {
        let reads = block.instrs.iter().flat_map(operands);
        for operand in reads.chain(terminator_operands(&block.terminator)) {
            if let CalcOperand::Use(CalcPlace::Temp(temp)) = operand {
                uses[temp.0].1 += 1;
            }
        }
        for place in block.instrs.iter().flat_map(written_places) {
            if let CalcPlace::Temp(temp) = place {
                uses[temp.0].0 += 1;
            }
        }
    }
    uses
}

/// The positions of the blocks a jump back encloses: where the loops are, as blocks stand in
/// the order of the source.
pub(crate) fn loops(func: &CalcFunc) -> Vec<bool> {
    let position: HashMap<BlockId, usize> = func
        .blocks
        .iter()
        .enumerate()
        .map(|(index, block)| (block.id, index))
        .collect();
    // The first block after each position that no loop starting there or before still covers.
    let mut ends = vec![0; func.blocks.len()];
    for (index, block) in func.blocks.iter().enumerate() {
        let targets = match &block.terminator {
            CalcTerminator::Jump(to) => vec![to],
            CalcTerminator::Branch {
                then_blk, else_blk, ..
            } => vec![then_blk, else_blk],
            _ => Vec::new(),
        };
        for to in targets.into_iter().filter_map(|to| position.get(to)) {
            if *to <= index {
                ends[*to] = ends[*to].max(index + 1);
            }
        }
    }
    let mut end = 0;
    ends.iter()
        .enumerate()
        .map(|(index, own)| {
            end = end.max(*own);
            index < end
        })
        .collect()
}

impl Texts {
    pub(crate) fn find(func: &CalcFunc) -> Self {
        let mut found = Self::default();
        let begins = |inst: &CalcInst| {
            matches!(inst, CalcInst::Concat { dst: CalcPlace::Temp(_), lhs: CalcOperand::Use(CalcPlace::Local(id)), .. }
                if func.locals[id.0].ty == CalcTy::Str)
        };
        if !func.blocks.iter().flat_map(|b| &b.instrs).any(begins) {
            return found;
        }
        let escaped = escape_facts(func).locals;
        let uses = count_uses(func);
        let in_loop = loops(func);
        for (position, block) in func.blocks.iter().enumerate() {
            if !in_loop[position] {
                continue;
            }
            for (index, inst) in block.instrs.iter().enumerate() {
                let CalcInst::Concat {
                    lhs: CalcOperand::Use(CalcPlace::Local(id)),
                    ..
                } = inst
                else {
                    continue;
                };
                let local = &func.locals[id.0];
                if !begins(inst)
                    || escaped[id.0]
                    || local.param.as_ref().is_some_and(|info| info.by_ref)
                {
                    continue;
                }
                let Some((steps, assignment)) = follow(func, &uses, &block.instrs, index, id.0)
                else {
                    continue;
                };
                let text = found
                    .variables
                    .iter()
                    .position(|known| *known == id.0)
                    .unwrap_or_else(|| {
                        found.variables.push(id.0);
                        found.variables.len() - 1
                    });
                let last = steps.len() - 1;
                for (order, at) in steps.into_iter().enumerate() {
                    let step = Step {
                        text,
                        first: order == 0,
                        assignment: if order == last { assignment } else { 0 },
                    };
                    found.steps.insert((position, at), step);
                }
            }
        }
        found
    }
}

/// Follow the text that begins with the `&` at `first` to its assignment to `local`: the
/// indices of its steps and the number of instructions of the assignment.
fn follow(
    func: &CalcFunc,
    uses: &[(usize, usize)],
    insts: &[CalcInst],
    first: usize,
    local: usize,
) -> Option<(Vec<usize>, usize)> {
    let variable = CalcPlace::Local(calcvba_ir::LocalId(local));
    let text = |place: &CalcPlace| match place {
        CalcPlace::Temp(temp) => uses[temp.0] == (1, 1) && func.temps[temp.0] == CalcTy::Str,
        _ => false,
    };
    let mut steps = vec![first];
    let CalcInst::Concat { dst, .. } = &insts[first] else {
        return None;
    };
    let mut current = *dst;
    if !text(&current) {
        return None;
    }
    for (index, inst) in insts.iter().enumerate().skip(first + 1) {
        let carried = CalcOperand::Use(current);
        match inst {
            CalcInst::Concat { dst, lhs, .. } if *lhs == carried && text(dst) => {
                steps.push(index);
                current = *dst;
            }
            CalcInst::Assign { dst, value } if *value == carried => {
                return (*dst == variable && index == steps.last()? + 1).then_some((steps, 1));
            }
            CalcInst::Coerce {
                dst,
                src,
                target: CalcCoerceTarget::Str,
            } if *src == carried && text(dst) => {
                let assigns = matches!(insts.get(index + 1), Some(CalcInst::Assign { dst: to, value })
                    if *to == variable && *value == CalcOperand::Use(*dst));
                return (assigns && index == steps.last()? + 1).then_some((steps, 2));
            }
            CalcInst::StmtBoundary { .. } => return None,
            other => {
                if operands(other).into_iter().any(|read| *read == carried)
                    || written_places(other).contains(&variable)
                {
                    return None;
                }
            }
        }
    }
    None
}

/// The registers and the buffer of one appended text.
pub(crate) struct Text {
    local: usize,
    /// How many characters of the buffer are the text, or -1.
    length: Variable,
    /// The variable's slot is out of date.
    stale: Variable,
    /// During a statement: the characters with the pieces so far, or -1 when they are in the
    /// step's temporary.
    joined: Variable,
    /// The address of the buffer's cell.
    buffer: Value,
}

impl Text {
    pub(crate) fn declare(builder: &mut FunctionBuilder<'_>, local: usize, buffer: Value) -> Self {
        let mut variable = |value: i64| {
            let variable = builder.declare_var(types::I64);
            let value = builder.ins().iconst(types::I64, value);
            builder.def_var(variable, value);
            variable
        };
        Self {
            local,
            length: variable(-1),
            stale: variable(0),
            joined: variable(-1),
            buffer,
        }
    }
}

impl LowerFunc<'_> {
    fn text(&self, place: CalcPlace) -> Option<&Text> {
        let CalcPlace::Local(id) = place else {
            return None;
        };
        let texts = &self.inline.as_ref()?.texts;
        texts.iter().find(|text| text.local == id.0)
    }

    /// Bring the slots of the appended texts `inst` reads up to date, and note which ones it
    /// writes.
    pub(crate) fn settle_texts(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        insts: &[CalcInst],
    ) -> Result<(), JitError> {
        let Some(inline) = self
            .inline
            .as_ref()
            .filter(|inline| !inline.texts.is_empty())
        else {
            return Ok(());
        };
        // One access to a UDT array element is several instructions.
        let count = crate::plan::record_element(self.program, self.func, &inline.plan.uses, insts)
            .map_or(1, |RecordElement { length, .. }| length);
        let insts = &insts[..count];
        let mut read = HashSet::new();
        for operand in insts.iter().flat_map(operands) {
            if let CalcOperand::Use(place) = operand
                && let Some(text) = self.text(*place)
                && read.insert(text.local)
                && !self.asks_only_length(&insts[0], *place)?
            {
                self.store_text(builder, module, text)?;
            }
        }
        for place in insts.iter().flat_map(written_places) {
            if let Some(text) = self.text(place) {
                self.close_text(builder, text);
            }
        }
        Ok(())
    }

    /// Bring the slots of the appended texts `terminator` reads up to date (`Err.Raise 5, , text`).
    pub(crate) fn settle_read_texts(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        terminator: &CalcTerminator,
    ) -> Result<(), JitError> {
        for operand in terminator_operands(terminator) {
            if let CalcOperand::Use(place) = operand
                && let Some(text) = self.text(*place)
            {
                self.store_text(builder, module, text)?;
            }
        }
        Ok(())
    }

    /// The slot alone has the text now.
    fn close_text(&self, builder: &mut FunctionBuilder<'_>, text: &Text) {
        let none = builder.ins().iconst(types::I64, -1);
        builder.def_var(text.length, none);
        let current = builder.ins().iconst(types::I64, 0);
        builder.def_var(text.stale, current);
    }

    /// The procedure returns: its result goes back in its slot.
    pub(crate) fn store_text_result(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
    ) -> Result<(), JitError> {
        match self.func.return_local.map(CalcPlace::Local) {
            Some(place) => match self.text(place) {
                Some(text) => self.store_text(builder, module, text),
                None => Ok(()),
            },
            None => Ok(()),
        }
    }

    fn store_text(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        text: &Text,
    ) -> Result<(), JitError> {
        let [store, next] = self.branches(builder);
        let stale = builder.use_var(text.stale);
        builder.ins().brif(stale, store, &[], next, &[]);
        self.enter(builder, store);
        let length = builder.use_var(text.length);
        let place = CalcPlace::Local(calcvba_ir::LocalId(text.local));
        self.emit_store_text(builder, module, text, length, place)?;
        let current = builder.ins().iconst(types::I64, 0);
        builder.def_var(text.stale, current);
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(())
    }

    fn emit_store_text(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        text: &Text,
        length: Value,
        place: CalcPlace,
    ) -> Result<(), JitError> {
        let out = self.text_cell(builder, place)?;
        let address = helper!(plain::rt_jit_text_store);
        let args = [text.buffer, length, out];
        let status = call_address(
            self.symbols,
            builder,
            module,
            address,
            &args,
            Some(types::I32),
        )
        .expect("text status");
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn text_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
    ) -> Result<Value, JitError> {
        self.slot_cell(builder, place)?
            .ok_or_else(|| JitError::Compile("an appended text has a slot".into()))
    }

    /// Append the right side of an `&` to the text's buffer. Answers how many instructions that
    /// covered, 0 for none.
    pub(crate) fn emit_text_step(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        at: (usize, usize),
        insts: &[CalcInst],
    ) -> Result<usize, JitError> {
        let Some(inline) = &self.inline else {
            return Ok(0);
        };
        let Some(step) = inline.plan.texts.steps.get(&at) else {
            return Ok(0);
        };
        let text = &inline.texts[step.text];
        let CalcInst::Concat { lhs, rhs, .. } = &insts[0] else {
            return Ok(0);
        };
        let CalcOperand::Use(left) = lhs else {
            return Ok(0);
        };
        if let CalcOperand::Use(place) = rhs
            && let Some(other) = self.text(*place)
        {
            self.store_text(builder, module, other)?;
        }
        let in_memory = inline.steps_in_memory.get();
        let [ready, append, appended, declined, ordinary, next] = self.branches(builder);
        let start = builder.append_block_param(ready, types::I64);
        if step.first {
            let length = builder.use_var(text.length);
            let open = builder
                .ins()
                .icmp_imm(IntCC::SignedGreaterThanOrEqual, length, 0);
            let [fill] = self.branches(builder);
            builder.ins().brif(open, ready, &[length.into()], fill, &[]);
            self.enter(builder, fill);
            let cell = self.text_cell(builder, *left)?;
            let address = helper!(plain::rt_jit_text_open);
            let args = [text.buffer, cell];
            let length = call_address(
                self.symbols,
                builder,
                module,
                address,
                &args,
                Some(types::I64),
            )
            .expect("text length");
            builder.def_var(text.length, length);
            builder.ins().jump(ready, &[length.into()]);
        } else {
            let joined = builder.use_var(text.joined);
            builder.ins().jump(ready, &[joined.into()]);
        }
        self.enter(builder, ready);
        let open = builder
            .ins()
            .icmp_imm(IntCC::SignedGreaterThanOrEqual, start, 0);
        builder.ins().brif(open, append, &[], ordinary, &[]);
        self.enter(builder, append);
        let joined = match self.read_cell(builder, module, rhs, 1)? {
            Some(cell) => {
                let address = helper!(plain::rt_jit_text_append);
                let args = [text.buffer, start, cell];
                call_address(
                    self.symbols,
                    builder,
                    module,
                    address,
                    &args,
                    Some(types::I64),
                )
                .expect("text length")
            }
            None => builder.ins().iconst(types::I64, -1),
        };
        let open = builder
            .ins()
            .icmp_imm(IntCC::SignedGreaterThanOrEqual, joined, 0);
        builder.ins().brif(open, appended, &[], declined, &[]);

        // Something other than plain text and numbers: join the ordinary way from here on.
        self.enter_cold(builder, declined);
        if step.first {
            self.store_text(builder, module, text)?;
        } else {
            self.emit_store_text(builder, module, text, start, *left)?;
        }
        builder.ins().jump(ordinary, &[]);
        self.enter_cold(builder, ordinary);
        self.lower_block_inst(builder, module, at, &insts[0])?;
        let none = builder.ins().iconst(types::I64, -1);
        builder.def_var(text.joined, none);
        if step.assignment > 0 {
            for (offset, inst) in insts.iter().enumerate().take(1 + step.assignment).skip(1) {
                self.lower_block_inst(builder, module, (at.0, at.1 + offset), inst)?;
            }
            self.close_text(builder, text);
        }
        if !in_memory {
            self.steps_to_register(builder);
        }
        builder.ins().jump(next, &[]);

        self.enter(builder, appended);
        builder.def_var(text.joined, joined);
        if step.assignment > 0 {
            builder.def_var(text.length, joined);
            let stale = builder.ins().iconst(types::I64, 1);
            builder.def_var(text.stale, stale);
        }
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(1 + step.assignment)
    }

    /// The length of an appended text, while its buffer has it: goes on to `known` with it, and
    /// otherwise continues here, with the slot up to date.
    pub(crate) fn branch_on_open_text(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
        known: impl FnOnce(&mut FunctionBuilder<'_>, Value) -> Result<(), JitError>,
        next: ir::Block,
    ) -> Result<(), JitError> {
        let Some(text) = self.text(place) else {
            return Ok(());
        };
        let length = builder.use_var(text.length);
        let is_open = builder
            .ins()
            .icmp_imm(IntCC::SignedGreaterThanOrEqual, length, 0);
        let [open, closed] = self.branches(builder);
        builder.ins().brif(is_open, open, &[], closed, &[]);
        self.enter(builder, open);
        let length = builder.ins().ireduce(types::I32, length);
        known(builder, length)?;
        builder.ins().jump(next, &[]);
        self.enter(builder, closed);
        Ok(())
    }
}
