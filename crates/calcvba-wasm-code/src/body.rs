//! One function of Cranelift's IR as the body of a WebAssembly function.
//!
//! Every value gets a local, except constants, which are written where they are used, and a
//! calculation with one use in its own block, which is written inside that use. Integers of 8 and
//! 16 bits are held in an `i32` whose upper bits mean nothing until an instruction needs them.

use crate::flow::{self, Flow, Route};
use cranelift_codegen::entity::SecondaryMap;
use cranelift_codegen::ir::condcodes::{CondCode, FloatCC, IntCC};
use cranelift_codegen::ir::{
    self, ArgumentExtension, Block, BlockArg, BlockCall, ExternalName, Function, Inst,
    InstructionData, Opcode, StackSlot, Type, Value, ValueDef, types,
};
use cranelift_module::FuncId;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use wasm_encoder::{
    BlockType, BranchHint, Encode, Ieee32, Ieee64, InstructionSink, MemArg, MemArgTarget, ValType,
};

/// The bytes of a call to a function whose place is only known when its module is put together.
pub(crate) const CALL_LENGTH: usize = 13;

/// How deep calculations are written inside each other.
const MAX_DEPTH: u32 = 32;

pub(crate) type Signature = (Vec<ValType>, Vec<ValType>);

#[derive(Clone, Copy)]
pub(crate) enum Patch {
    /// Five bytes for the index of a type of this body.
    Type(usize),
    /// [`CALL_LENGTH`] bytes for a call.
    Call(FuncId, usize),
    /// Five bytes for the function's place in the table.
    Address(FuncId),
}

/// A translated function.
pub struct Body {
    pub(crate) signature: Signature,
    pub(crate) locals: Vec<ValType>,
    pub(crate) code: Vec<u8>,
    pub(crate) patches: Vec<(usize, Patch)>,
    /// Where the code branches between a part that rarely runs and one that often does, and
    /// whether the branch is usually taken. An engine then keeps values in registers for the
    /// latter.
    hints: Vec<(usize, bool)>,
    pub(crate) types: Vec<Signature>,
    /// Calls of a Rust function by its address, with the index in `types`.
    pub(crate) constant_callees: Vec<(u32, usize)>,
}

fn val_type(ty: Type) -> Result<ValType, String> {
    match ty {
        types::I8 | types::I16 | types::I32 => Ok(ValType::I32),
        types::I64 => Ok(ValType::I64),
        types::F32 => Ok(ValType::F32),
        types::F64 => Ok(ValType::F64),
        other => Err(format!("no WebAssembly type for {other}")),
    }
}

pub(crate) fn signature(signature: &ir::Signature) -> Result<Signature, String> {
    let list = |list: &[ir::AbiParam]| {
        let types = list.iter().map(|one| val_type(one.value_type));
        types.collect::<Result<Vec<_>, _>>()
    };
    Ok((list(&signature.params)?, list(&signature.returns)?))
}

fn is_narrow(ty: Type) -> bool {
    matches!(ty, types::I8 | types::I16)
}

/// A number in exactly five bytes, to be written over later.
pub(crate) fn padded(value: u32) -> [u8; 5] {
    let part = |shift: u32| (value >> shift) as u8 & 0x7f;
    let last = ((value as i32) >> 28) as u8 & 0x7f;
    [
        part(0) | 0x80,
        part(7) | 0x80,
        part(14) | 0x80,
        part(21) | 0x80,
        last,
    ]
}

enum Scope {
    /// A jump leads behind the end, where this node's code follows.
    Before(usize),
    Loop(usize),
    Other,
}

enum Task {
    Tree(usize),
    Within(usize, usize),
    End,
    Branch(usize, BlockCall),
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    None,
    /// Written where it is used.
    Inside,
    Local(u32),
}

struct Writer<'f> {
    func: &'f Function,
    flow: Flow,
    body: Body,
    places: SecondaryMap<Value, Option<Place>>,
    /// The uses that are not written yet.
    uses: SecondaryMap<Value, u32>,
    /// All uses.
    counted: SecondaryMap<Value, u32>,
    /// Used in the block that makes it and nowhere else.
    short: SecondaryMap<Value, bool>,
    /// Locals of values that are not needed any more.
    free: HashMap<ValType, Vec<u32>>,
    scopes: Vec<Scope>,
    slots: SecondaryMap<StackSlot, u32>,
    /// The local with the address of the stack slots.
    frame: Option<u32>,
    /// Where the code holds the size of the frame, five bytes each.
    frame_sizes: Vec<usize>,
    state: u32,
    blocks: Vec<Block>,
    /// By block.
    cold: Vec<bool>,
}

pub(crate) fn translate(func: &Function) -> Result<Body, String> {
    let blocks: Vec<Block> = func.layout.blocks().collect();
    let mut number = SecondaryMap::with_default(usize::MAX);
    for (index, block) in blocks.iter().enumerate() {
        number[*block] = index;
    }
    let mut successors = Vec::with_capacity(blocks.len());
    let mut tables = Vec::with_capacity(blocks.len());
    for block in &blocks {
        let last = func.layout.last_inst(*block).ok_or("an empty block")?;
        let calls = func.dfg.insts[last]
            .branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables);
        let targets = calls
            .iter()
            .map(|call| number[call.block(&func.dfg.value_lists)]);
        successors.push(targets.collect());
        tables.push(func.dfg.insts[last].opcode() == Opcode::BrTable);
    }
    let weight = |block: &Block| func.layout.block_insts(*block).count();
    let shape = flow::Blocks {
        successors,
        table: tables,
        cold: blocks.iter().map(|b| func.layout.is_cold(*b)).collect(),
        weight: blocks.iter().map(weight).collect(),
    };
    let flow = Flow::new(&shape);
    let own = signature(&func.signature)?;
    let mut writer = Writer {
        func,
        flow,
        body: Body {
            signature: own,
            locals: Vec::new(),
            code: Vec::new(),
            patches: Vec::new(),
            hints: Vec::new(),
            types: Vec::new(),
            constant_callees: Vec::new(),
        },
        places: SecondaryMap::new(),
        uses: SecondaryMap::new(),
        counted: SecondaryMap::new(),
        short: SecondaryMap::with_default(true),
        free: HashMap::new(),
        scopes: Vec::new(),
        slots: SecondaryMap::new(),
        frame: None,
        frame_sizes: Vec::new(),
        state: 0,
        blocks,
        cold: leads_to_cold(&shape.successors, shape.cold),
    };
    writer.survey(&number);
    writer.write(&number)?;
    Ok(writer.body)
}

/// The blocks that rarely run: those marked so, and those that only lead there.
fn leads_to_cold(successors: &[Vec<usize>], mut cold: Vec<bool>) -> Vec<bool> {
    let mut changed = true;
    while std::mem::take(&mut changed) {
        for (block, targets) in successors.iter().enumerate().rev() {
            let leads = !targets.is_empty() && targets.iter().all(|target| cold[*target]);
            if leads && !cold[block] {
                cold[block] = true;
                changed = true;
            }
        }
    }
    cold
}

impl Writer<'_> {
    fn sink(&mut self) -> InstructionSink<'_> {
        InstructionSink::new(&mut self.body.code)
    }

    fn resolve(&self, value: Value) -> Value {
        self.func.dfg.resolve_aliases(value)
    }

    fn ty(&self, value: Value) -> Type {
        self.func.dfg.value_type(value)
    }

    fn maker(&self, value: Value) -> Option<Inst> {
        match self.func.dfg.value_def(value) {
            ValueDef::Result(inst, _) => Some(inst),
            _ => None,
        }
    }

    /// Count the uses of every value and choose what is written inside its use.
    fn survey(&mut self, number: &SecondaryMap<Block, usize>) {
        let func = self.func;
        let mut home = SecondaryMap::with_default(usize::MAX);
        for block in self.blocks.clone() {
            for param in func.dfg.block_params(block) {
                home[*param] = number[block];
                self.short[*param] = false;
            }
            for inst in func.layout.block_insts(block) {
                for result in func.dfg.inst_results(inst) {
                    home[*result] = number[block];
                }
            }
        }
        let mut reached = vec![false; self.blocks.len()];
        for (node, block) in self.flow.block.iter().enumerate() {
            if self.flow.dispatcher != Some(node) {
                reached[*block] |= self.flow.position[node] != usize::MAX;
            }
        }
        let reachable: Vec<Block> = self
            .blocks
            .iter()
            .copied()
            .filter(|block| reached[number[*block]])
            .collect();
        for block in &reachable {
            for inst in func.layout.block_insts(*block) {
                for arg in func.dfg.inst_values(inst) {
                    let arg = func.dfg.resolve_aliases(arg);
                    self.uses[arg] += 1;
                    self.short[arg] &= home[arg] == number[*block];
                }
            }
        }
        let mut depth: SecondaryMap<Value, u32> = SecondaryMap::new();
        for block in &reachable {
            for inst in func.layout.block_insts(*block) {
                let op = func.dfg.insts[inst].opcode();
                let [result] = func.dfg.inst_results(inst) else {
                    continue;
                };
                let constant = matches!(
                    op,
                    Opcode::Iconst | Opcode::F32const | Opcode::F64const | Opcode::StackAddr
                );
                let pure = !op.can_trap()
                    && !op.other_side_effects()
                    && !op.can_load()
                    && !op.can_store()
                    && !op.is_call()
                    && op != Opcode::GetStackPointer;
                let inside = |arg: &Value| {
                    let arg = func.dfg.resolve_aliases(*arg);
                    let inside = self.places[arg] == Some(Place::Inside);
                    if inside { depth[arg] } else { 0 }
                };
                let below = func.dfg.inst_args(inst).iter().map(inside).max();
                let below = below.unwrap_or(0) + 1;
                let once = self.uses[*result] == 1 && self.short[*result];
                self.places[*result] = if constant || (pure && once && below < MAX_DEPTH) {
                    depth[*result] = below;
                    Some(Place::Inside)
                } else if pure && self.uses[*result] == 0 {
                    Some(Place::None)
                } else {
                    None
                };
            }
        }
        self.counted = self.uses.clone();
        // What only an unused calculation uses is still calculated; that is rare and harmless.
        self.share_locals(&reachable, &home, number);
    }

    /// Give the values that cross blocks their locals. A local serves one value after another,
    /// because the engine gives every local a place in the frame of each call. A value holds its
    /// local from the first to the last block, in the order they are written, that it lives in.
    /// A jump reads all it passes before it writes a parameter, so a parameter may take the local
    /// of a value that ends with the jump.
    fn share_locals(
        &mut self,
        reachable: &[Block],
        home: &SecondaryMap<Value, usize>,
        number: &SecondaryMap<Block, usize>,
    ) {
        let func = self.func;
        let nodes = self.flow.block.len();
        let mut nodes_of = vec![Vec::new(); self.blocks.len()];
        for (node, block) in self.flow.block.iter().enumerate() {
            if self.flow.position[node] != usize::MAX && self.flow.dispatcher != Some(node) {
                nodes_of[*block].push(node);
            }
        }
        let mut predecessors = vec![Vec::new(); nodes];
        let mut used = Vec::new();
        let first = self.blocks[0];
        for block in reachable {
            let here = number[*block];
            for inst in func.layout.block_insts(*block) {
                for arg in func.dfg.inst_values(inst) {
                    let arg = func.dfg.resolve_aliases(arg);
                    let given = home[arg] == 0 && func.dfg.block_params(first).contains(&arg);
                    if !self.short[arg] && self.places[arg].is_none() && !given {
                        used.push((arg, here));
                    }
                }
            }
            let last = func.layout.last_inst(*block).into_iter();
            let calls = last.flat_map(|last| {
                func.dfg.insts[last]
                    .branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables)
            });
            for call in calls {
                for from in &nodes_of[here] {
                    predecessors[self.target(*from, *call, number)].push(*from);
                }
            }
        }
        used.sort_unstable();
        used.dedup();
        // Without a dispatcher a value lives in all blocks from the first to the last, and the
        // loops there are enough to know: by position, where each starts and ends.
        let loops = self.flow.dispatcher.is_none().then(|| {
            let mut loops: Vec<(usize, usize)> = Vec::new();
            for (node, from) in predecessors.iter().enumerate() {
                let start = self.flow.position[node];
                let end = from.iter().map(|from| self.flow.position[*from]).max();
                loops.extend(end.filter(|end| *end >= start).map(|end| (start, end)));
            }
            loops.sort_unstable();
            loops
        });
        let mut spans = Vec::new();
        let mut seen = vec![usize::MAX; nodes];
        for uses in used.chunk_by(|a, b| a.0 == b.0) {
            let value = uses[0].0;
            let homes = &nodes_of[home[value]];
            let used_in = uses.iter().flat_map(|(_, block)| &nodes_of[*block]);
            let mut span = (usize::MAX, 0);
            if let Some(loops) = &loops {
                for node in homes.iter().chain(used_in) {
                    let at = self.flow.position[*node];
                    span = (span.0.min(at), span.1.max(at));
                }
                // A value from before a loop is needed until the loop ends.
                let inside = loops.partition_point(|(header, _)| *header <= span.0);
                for (header, end) in &loops[inside..] {
                    if *header > span.1 {
                        break;
                    }
                    span.1 = span.1.max(*end);
                }
                spans.push((span.0, span.1, value));
                continue;
            }
            let mut left = homes.clone();
            left.extend(used_in);
            while let Some(node) = left.pop() {
                if seen[node] == spans.len() {
                    continue;
                }
                seen[node] = spans.len();
                let at = self.flow.position[node];
                span = (span.0.min(at), span.1.max(at));
                if self.flow.block[node] != home[value] {
                    left.extend(&predecessors[node]);
                }
            }
            spans.push((span.0, span.1, value));
        }
        spans.sort_unstable();
        let mut held = BinaryHeap::new();
        let mut free: HashMap<ValType, Vec<u32>> = HashMap::new();
        for (from, to, value) in spans {
            while let Some(Reverse((end, local))) = held.peek().copied()
                && end < from
            {
                held.pop();
                free.entry(self.local_type(local)).or_default().push(local);
            }
            let Ok(ty) = val_type(self.ty(value)) else {
                continue;
            };
            let local = free.get_mut(&ty).and_then(Vec::pop);
            let local = local.unwrap_or_else(|| self.new_local(ty));
            held.push(Reverse((to, local)));
            self.places[value] = Some(Place::Local(local));
        }
    }

    fn local_type(&self, local: u32) -> ValType {
        self.body.locals[local as usize - self.body.signature.0.len()]
    }

    fn new_local(&mut self, ty: ValType) -> u32 {
        let index = self.body.signature.0.len() + self.body.locals.len();
        self.body.locals.push(ty);
        index as u32
    }

    fn borrow(&mut self, ty: ValType) -> u32 {
        let free = self.free.get_mut(&ty).and_then(Vec::pop);
        free.unwrap_or_else(|| self.new_local(ty))
    }

    fn give_back(&mut self, ty: ValType, local: u32) {
        self.free.entry(ty).or_default().push(local);
    }

    /// The local of a value.
    fn local(&mut self, value: Value) -> Result<u32, String> {
        if let Some(Place::Local(local)) = self.places[value] {
            return Ok(local);
        }
        let ty = val_type(self.ty(value))?;
        let local = if self.short[value] {
            self.borrow(ty)
        } else {
            self.new_local(ty)
        };
        self.places[value] = Some(Place::Local(local));
        Ok(local)
    }

    /// Put the stack's top into the local of a value.
    fn define(&mut self, value: Value) -> Result<(), String> {
        if self.uses[value] == 0 {
            self.sink().drop();
            return Ok(());
        }
        let local = self.local(value)?;
        self.sink().local_set(local);
        Ok(())
    }

    /// Push a value. The upper bits of a narrow one mean nothing.
    fn push(&mut self, value: Value) -> Result<(), String> {
        let value = self.resolve(value);
        if self.places[value] == Some(Place::Inside) {
            let inst = self.maker(value).ok_or("a parameter without a local")?;
            return self.calculate(inst);
        }
        let local = self.local(value)?;
        self.sink().local_get(local);
        // Only a value used in its own block is counted down: the uses of another may be written
        // before the jump that defines it.
        if self.short[value] {
            self.uses[value] -= 1;
            if self.uses[value] == 0 {
                self.give_back(val_type(self.ty(value))?, local);
            }
        }
        Ok(())
    }

    /// Whether the upper bits of a narrow value are known to be zero.
    fn is_clean(&self, value: Value) -> bool {
        let value = self.resolve(value);
        self.maker(value).is_some_and(|inst| {
            matches!(
                self.func.dfg.insts[inst].opcode(),
                Opcode::Icmp | Opcode::Fcmp | Opcode::Load | Opcode::Iconst
            )
        })
    }

    /// Push a value with its upper bits made zero.
    fn push_unsigned(&mut self, value: Value) -> Result<(), String> {
        self.push(value)?;
        let ty = self.ty(value);
        if is_narrow(ty) && !self.is_clean(value) {
            let mask = if ty == types::I8 { 0xff } else { 0xffff };
            self.sink().i32_const(mask).i32_and();
        }
        Ok(())
    }

    /// Push a value with its upper bits made equal to its sign.
    fn push_signed(&mut self, value: Value) -> Result<(), String> {
        self.push(value)?;
        self.sign_extend(self.ty(value));
        Ok(())
    }

    fn sign_extend(&mut self, ty: Type) {
        match ty {
            types::I8 => {
                self.sink().i32_extend8_s();
            }
            types::I16 => {
                self.sink().i32_extend16_s();
            }
            _ => {}
        }
    }

    /// Push 0 for zero and something else for any other integer, or with `zero` the opposite.
    fn push_condition(&mut self, value: Value, zero: bool) -> Result<(), String> {
        let func = self.func;
        let made = self.resolve(value);
        if self.places[made] == Some(Place::Inside)
            && let Some(inst) = self.maker(made)
            && let InstructionData::IntCompare { cond, args, .. } = func.dfg.insts[inst]
        {
            let cond = if zero { cond.complement() } else { cond };
            if cond == IntCC::NotEqual && self.is_zero(args[1]) && self.ty(args[0]) != types::I64 {
                return self.push_unsigned(args[0]);
            }
            return self.compare(cond, &args);
        }
        self.push_unsigned(value)?;
        match (zero, self.ty(value) == types::I64) {
            (true, true) => self.sink().i64_eqz(),
            (true, false) => self.sink().i32_eqz(),
            (false, true) => self.sink().i64_const(0).i64_ne(),
            (false, false) => return Ok(()),
        };
        Ok(())
    }

    fn is_zero(&self, value: Value) -> bool {
        let maker = self.maker(self.resolve(value));
        let data = maker.map(|inst| self.func.dfg.insts[inst]);
        matches!(data, Some(InstructionData::UnaryImm { opcode: Opcode::Iconst, imm }) if imm.bits() == 0)
    }

    fn push_address(&mut self, value: Value) -> Result<(), String> {
        self.push(value)?;
        if self.ty(value) == types::I64 {
            self.sink().i32_wrap_i64();
        }
        Ok(())
    }

    /// Push an address and give the offset the access itself adds.
    fn push_place(&mut self, value: Value, offset: i32) -> Result<MemArg, String> {
        self.push_address(value)?;
        if offset < 0 {
            self.sink().i32_const(offset).i32_add();
        }
        Ok(memory(offset.max(0) as u64))
    }

    fn push_abi(&mut self, value: Value, extension: ArgumentExtension) -> Result<(), String> {
        match extension {
            ArgumentExtension::Sext => self.push_signed(value),
            _ => self.push_unsigned(value),
        }
    }

    fn write(&mut self, number: &SecondaryMap<Block, usize>) -> Result<(), String> {
        let func = self.func;
        let entry = func.layout.entry_block().ok_or("a function without code")?;
        let params = func.dfg.block_params(entry);
        for (index, param) in params.iter().enumerate() {
            self.places[*param] = Some(Place::Local(index as u32));
        }
        let mut size = 0u32;
        for (slot, data) in func.sized_stack_slots.iter() {
            size = size.next_multiple_of(1 << data.align_shift.clamp(3, 4));
            self.slots[slot] = size;
            size += data.size;
        }
        let calls = |inst| {
            let op = func.dfg.insts[inst].opcode();
            op.is_call() || op == Opcode::GetStackPointer
        };
        let mut insts = self.blocks.iter().flat_map(|b| func.layout.block_insts(*b));
        if size > 0 || insts.any(calls) {
            let frame = self.new_local(ValType::I32);
            let cell = crate::stack::pointer_cell() as i32;
            self.frame = Some(frame);
            if size > crate::stack::UNCHECKED_BYTES {
                self.sink()
                    .i32_const(cell)
                    .i32_load(memory(0))
                    .i32_const(crate::stack::low() as i32);
                self.frame_size();
                self.sink()
                    .i32_add()
                    .i32_lt_u()
                    .if_(BlockType::Empty)
                    .unreachable()
                    .end();
            }
            self.sink()
                .i32_const(cell)
                .i32_const(cell)
                .i32_load(memory(0));
            self.frame_size();
            self.sink().i32_sub().local_tee(frame).i32_store(memory(0));
        }
        if self.flow.dispatcher.is_some() {
            self.state = self.new_local(ValType::I32);
        }
        let mut tasks = vec![Task::Tree(self.flow.root)];
        while let Some(task) = tasks.pop() {
            match task {
                Task::Tree(node) => {
                    if self.flow.is_loop[node] {
                        self.sink().loop_(BlockType::Empty);
                        self.scopes.push(Scope::Loop(node));
                        tasks.push(Task::End);
                    }
                    tasks.push(Task::Within(node, 0));
                }
                Task::Within(node, index) => match self.flow.merges[node].get(index).copied() {
                    Some(next) => {
                        self.sink().block(BlockType::Empty);
                        self.scopes.push(Scope::Before(next));
                        tasks.push(Task::Tree(next));
                        tasks.push(Task::End);
                        tasks.push(Task::Within(node, index + 1));
                    }
                    None => self.node(node, number, &mut tasks)?,
                },
                Task::End => {
                    self.scopes.pop();
                    self.sink().end();
                }
                Task::Branch(from, call) => self.branch(from, call, number, &mut tasks)?,
            }
        }
        self.sink().unreachable().end();
        // The last locals are only known now.
        let charge = crate::stack::charge(&self.body.signature.0, &self.body.locals);
        let size = padded((size + charge).next_multiple_of(16));
        for at in std::mem::take(&mut self.frame_sizes) {
            self.body.code[at..at + size.len()].copy_from_slice(&size);
        }
        Ok(())
    }

    /// Push the size of the frame, which is filled in at the end.
    fn frame_size(&mut self) {
        let code = &mut self.body.code;
        code.push(0x41);
        self.frame_sizes.push(code.len());
        code.extend(padded(0));
    }

    fn node(
        &mut self,
        node: usize,
        number: &SecondaryMap<Block, usize>,
        tasks: &mut Vec<Task>,
    ) -> Result<(), String> {
        if let Some(routes) = self.flow.routes.remove(&node) {
            if self.flow.dispatcher == Some(node) {
                return self.route(&routes);
            }
            let state = self.state;
            self.sink().local_get(state).if_(BlockType::Empty);
            self.scopes.push(Scope::Other);
            self.route(&routes)?;
            self.scopes.pop();
            self.sink().end();
        }
        let block = self.blocks[self.flow.block[node]];
        let func = self.func;
        for inst in func.layout.block_insts(block) {
            // Written before, when this block has a copy.
            for result in func.dfg.inst_results(inst) {
                if self.short[*result] && matches!(self.places[*result], Some(Place::Local(_))) {
                    self.places[*result] = None;
                    self.uses[*result] = self.counted[*result];
                }
            }
            if func.dfg.insts[inst].opcode().is_terminator() {
                return self.terminator(node, inst, number, tasks);
            }
            self.statement(inst)?;
        }
        Err("a block without a terminator".into())
    }

    /// Say whether the branch that is written next is usually taken.
    fn hint(&mut self, taken: Option<bool>) {
        let at = self.body.code.len();
        self.body.hints.extend(taken.map(|taken| (at, taken)));
    }

    fn label(&self, is: impl Fn(&Scope) -> bool) -> Result<u32, String> {
        let found = self.scopes.iter().rev().position(is);
        Ok(found.ok_or("a jump to a block that is not open")? as u32)
    }

    /// Go where the number of the dispatcher leads. Another number falls through to the end of
    /// the scope this is in. The number becomes 0 on arrival, so that the headers of loops can
    /// tell the next pass from a jump into the loop.
    fn route(&mut self, routes: &[Route]) -> Result<(), String> {
        let state = self.state;
        let last = routes.iter().map(|route| route.number).max().unwrap_or(0);
        if routes.iter().any(|route| !route.arrives) {
            self.sink().block(BlockType::Empty);
            self.scopes.push(Scope::Other);
            let labels = self.route_labels(routes, last, false)?;
            self.sink().local_get(state).br_table(labels, 0);
            self.scopes.pop();
            self.sink().end();
        }
        let labels = self.route_labels(routes, last, true)?;
        self.sink()
            .local_get(state)
            .i32_const(0)
            .local_set(state)
            .br_table(labels, 0);
        Ok(())
    }

    fn route_labels(
        &self,
        routes: &[Route],
        last: usize,
        arrive: bool,
    ) -> Result<Vec<u32>, String> {
        let mut labels = vec![0; last + 1];
        for route in routes.iter().filter(|route| route.arrives == arrive) {
            labels[route.number] =
                self.label(|scope| matches!(scope, Scope::Before(node) if *node == route.next))?;
        }
        Ok(labels)
    }

    /// The label of a jump that needs nothing else, `None` when the target's code belongs here.
    fn jump_label(&self, from: usize, target: usize) -> Result<Option<u32>, String> {
        let detour = self.flow.detour(from, target);
        let target = detour.map_or(target, |detour| detour.through);
        if self.flow.position[target] <= self.flow.position[from] {
            self.label(|scope| matches!(scope, Scope::Loop(node) if *node == target))
                .map(Some)
        } else if self.flow.is_merge[target] {
            self.label(|scope| matches!(scope, Scope::Before(node) if *node == target))
                .map(Some)
        } else {
            Ok(None)
        }
    }

    fn target(&self, from: usize, call: BlockCall, number: &SecondaryMap<Block, usize>) -> usize {
        let block = number[call.block(&self.func.dfg.value_lists)];
        self.flow.target(from, block)
    }

    /// Give the target's parameters their values, and the dispatcher its number.
    fn pass(&mut self, from: usize, call: BlockCall, target: usize) -> Result<(), String> {
        let func = self.func;
        let params = func.dfg.block_params(self.blocks[self.flow.block[target]]);
        let args: Vec<_> = call.args(&func.dfg.value_lists).collect();
        let mut passed = Vec::with_capacity(args.len());
        for (param, arg) in params.iter().zip(args) {
            let BlockArg::Value(arg) = arg else {
                return Err("a jump with the result of a call".into());
            };
            let arg = self.resolve(arg);
            // One may have got the local of the other, which ends here.
            let same = self.places[arg] == self.places[*param]
                && matches!(self.places[arg], Some(Place::Local(_)))
                && !self.short[arg];
            if arg != *param && !same {
                self.push(arg)?;
                passed.push(*param);
            }
        }
        for param in passed.into_iter().rev() {
            self.define(param)?;
        }
        if let Some(detour) = self.flow.detour(from, target) {
            let state = self.state;
            let number = detour.number as i32;
            self.sink().i32_const(number).local_set(state);
        }
        Ok(())
    }

    /// Whether [`Self::pass`] would write anything.
    fn passes(&self, from: usize, call: BlockCall, target: usize) -> bool {
        call.len(&self.func.dfg.value_lists) > 0 || self.flow.detour(from, target).is_some()
    }

    fn branch(
        &mut self,
        from: usize,
        call: BlockCall,
        number: &SecondaryMap<Block, usize>,
        tasks: &mut Vec<Task>,
    ) -> Result<(), String> {
        let target = self.target(from, call, number);
        self.pass(from, call, target)?;
        match self.jump_label(from, target)? {
            Some(label) => {
                self.sink().br(label);
            }
            None => tasks.push(Task::Tree(target)),
        }
        Ok(())
    }

    fn terminator(
        &mut self,
        node: usize,
        inst: Inst,
        number: &SecondaryMap<Block, usize>,
        tasks: &mut Vec<Task>,
    ) -> Result<(), String> {
        let func = self.func;
        match func.dfg.insts[inst] {
            InstructionData::Jump { destination, .. } => {
                self.branch(node, destination, number, tasks)
            }
            InstructionData::Brif { arg, blocks, .. } => {
                let mut size = [0; 2];
                let [first, second] =
                    blocks.map(|call| self.cold[self.flow.block[self.target(node, call, number)]]);
                // Which of the two is usual, when one is.
                let usual = (first != second).then_some(usize::from(first));
                for (index, call) in blocks.into_iter().enumerate() {
                    let target = self.target(node, call, number);
                    match self.jump_label(node, target)? {
                        Some(label) if !self.passes(node, call, target) => {
                            self.push_condition(arg, index == 1)?;
                            self.hint(usual.map(|usual| usual == index));
                            self.sink().br_if(label);
                            tasks.push(Task::Branch(node, blocks[1 - index]));
                            return Ok(());
                        }
                        Some(_) => {}
                        None => size[index] = self.flow.size[target],
                    }
                }
                // The smaller part goes inside, so that long code does not nest ever deeper.
                let inner = usize::from(size[1] < size[0]);
                self.push_condition(arg, inner == 1)?;
                self.hint(usual.map(|usual| usual == inner));
                self.sink().if_(BlockType::Empty);
                self.scopes.push(Scope::Other);
                tasks.push(Task::Branch(node, blocks[1 - inner]));
                tasks.push(Task::End);
                tasks.push(Task::Branch(node, blocks[inner]));
                Ok(())
            }
            InstructionData::BranchTable { arg, table, .. } => {
                let calls = func.dfg.jump_tables[table].all_branches();
                // A target that needs values gets a place of its own to pass them.
                let mut stubs: Vec<BlockCall> = Vec::new();
                let mut wanted = Vec::with_capacity(calls.len());
                for call in calls {
                    let target = self.target(node, *call, number);
                    if self.passes(node, *call, target) {
                        let same = |stub: &BlockCall| {
                            let lists = &func.dfg.value_lists;
                            stub.block(lists) == call.block(lists)
                                && stub.args(lists).eq(call.args(lists))
                        };
                        let known = stubs.iter().position(same);
                        wanted.push(Err(known.unwrap_or_else(|| {
                            stubs.push(*call);
                            stubs.len() - 1
                        })));
                    } else {
                        let label = self.jump_label(node, target)?;
                        wanted.push(Ok(label.ok_or("a jump table's target without a label")?));
                    }
                }
                for _ in &stubs {
                    self.sink().block(BlockType::Empty);
                    self.scopes.push(Scope::Other);
                }
                let labels: Vec<u32> = wanted
                    .into_iter()
                    .map(|label| match label {
                        Ok(label) => label + stubs.len() as u32,
                        Err(stub) => stub as u32,
                    })
                    .collect();
                self.push_unsigned(arg)?;
                self.sink().br_table(labels[1..].iter().copied(), labels[0]);
                for stub in stubs {
                    self.scopes.pop();
                    self.sink().end();
                    let target = self.target(node, stub, number);
                    self.pass(node, stub, target)?;
                    let label = self.jump_label(node, target)?;
                    self.sink()
                        .br(label.ok_or("a jump table's target without a label")?);
                }
                Ok(())
            }
            InstructionData::MultiAry {
                opcode: Opcode::Return,
                ..
            } => {
                let returns = &func.signature.returns;
                for (value, param) in func.dfg.inst_args(inst).iter().zip(returns) {
                    self.push_abi(*value, param.extension)?;
                }
                if let Some(frame) = self.frame {
                    let cell = crate::stack::pointer_cell() as i32;
                    self.sink().i32_const(cell).local_get(frame);
                    self.frame_size();
                    self.sink().i32_add().i32_store(memory(0));
                }
                self.sink().return_();
                Ok(())
            }
            InstructionData::Trap { .. } => {
                self.sink().unreachable();
                Ok(())
            }
            other => Err(format!("no WebAssembly for {}", other.opcode())),
        }
    }

    fn statement(&mut self, inst: Inst) -> Result<(), String> {
        let func = self.func;
        let data = func.dfg.insts[inst];
        let args = func.dfg.inst_args(inst);
        let results = func.dfg.inst_results(inst);
        if let [result] = results
            && matches!(self.places[*result], Some(Place::Inside | Place::None))
        {
            return Ok(());
        }
        match data {
            InstructionData::Store { opcode, offset, .. } => {
                let ty = self.ty(args[0]);
                let place = self.push_place(args[1], offset.into())?;
                self.push(args[0])?;
                let mut sink = self.sink();
                match (opcode, ty) {
                    (Opcode::Store, types::I8) | (Opcode::Istore8, types::I16 | types::I32) => {
                        sink.i32_store8(place)
                    }
                    (Opcode::Store, types::I16) | (Opcode::Istore16, types::I32) => {
                        sink.i32_store16(place)
                    }
                    (Opcode::Store, types::I32) => sink.i32_store(place),
                    (Opcode::Store, types::I64) => sink.i64_store(place),
                    (Opcode::Store, types::F32) => sink.f32_store(place),
                    (Opcode::Store, types::F64) => sink.f64_store(place),
                    (Opcode::Istore8, types::I64) => sink.i64_store8(place),
                    (Opcode::Istore16, types::I64) => sink.i64_store16(place),
                    (Opcode::Istore32, types::I64) => sink.i64_store32(place),
                    _ => return Err(format!("no WebAssembly for {opcode} of {ty}")),
                };
                return Ok(());
            }
            InstructionData::Call { func_ref, .. } => {
                let callee = &func.dfg.ext_funcs[func_ref];
                self.push_arguments(callee.signature, args)?;
                let kind = self.type_index(callee.signature)?;
                let id = self.function(func_ref)?;
                let at = self.body.code.len();
                self.body.patches.push((at, Patch::Call(id, kind)));
                self.body.code.extend([0; CALL_LENGTH]);
            }
            InstructionData::CallIndirect { sig_ref, .. } => {
                self.push_arguments(sig_ref, &args[1..])?;
                self.push_address(args[0])?;
                let kind = self.type_index(sig_ref)?;
                let callee = self.func.dfg.resolve_aliases(args[0]);
                if let Some(callee) = self.func.dfg.value_def(callee).inst()
                    && let InstructionData::UnaryImm { imm, .. } = self.func.dfg.insts[callee]
                {
                    let address = imm.bits() as u32;
                    self.body.constant_callees.push((address, kind));
                }
                self.body.code.push(0x11);
                let at = self.body.code.len();
                self.body.patches.push((at, Patch::Type(kind)));
                self.body.code.extend([0; 5]);
                self.body.code.push(0);
            }
            InstructionData::CondTrap { opcode, arg, .. } => {
                self.push_condition(arg, opcode == Opcode::Trapz)?;
                self.sink().if_(BlockType::Empty).unreachable().end();
                return Ok(());
            }
            InstructionData::NullAry {
                opcode: Opcode::Nop,
            } => return Ok(()),
            _ if results.len() == 2 => return self.with_overflow(inst),
            _ if results.len() == 1 => self.calculate(inst)?,
            other => return Err(format!("no WebAssembly for {}", other.opcode())),
        }
        for result in results.iter().rev() {
            self.define(*result)?;
        }
        Ok(())
    }

    fn push_arguments(&mut self, signature: ir::SigRef, args: &[Value]) -> Result<(), String> {
        let func = self.func;
        let params = &func.dfg.signatures[signature].params;
        for (arg, param) in args.iter().zip(params) {
            self.push_abi(*arg, param.extension)?;
        }
        Ok(())
    }

    fn type_index(&mut self, reference: ir::SigRef) -> Result<usize, String> {
        let wanted = signature(&self.func.dfg.signatures[reference])?;
        let known = self.body.types.iter().position(|ty| *ty == wanted);
        Ok(known.unwrap_or_else(|| {
            self.body.types.push(wanted);
            self.body.types.len() - 1
        }))
    }

    fn function(&self, reference: ir::FuncRef) -> Result<FuncId, String> {
        match self.func.dfg.ext_funcs[reference].name {
            ExternalName::User(name) => {
                let name = &self.func.params.user_named_funcs()[name];
                Ok(FuncId::from_u32(name.index))
            }
            ref other => Err(format!("no WebAssembly function for {other:?}")),
        }
    }

    /// The instructions that also say whether their result is too large.
    fn with_overflow(&mut self, inst: Inst) -> Result<(), String> {
        let func = self.func;
        let op = func.dfg.insts[inst].opcode();
        let args = func.dfg.inst_args(inst);
        let results = func.dfg.inst_results(inst);
        let ty = self.ty(args[0]);
        let kind = val_type(ty)?;
        let signed = matches!(
            op,
            Opcode::SaddOverflow | Opcode::SsubOverflow | Opcode::SmulOverflow
        );
        let [a, b, r] = [0; 3].map(|_: i32| self.borrow(kind));
        for (value, local) in args.iter().zip([a, b]) {
            if signed {
                self.push_signed(*value)?;
            } else {
                self.push_unsigned(*value)?;
            }
            self.sink().local_set(local);
        }
        let wide = ty == types::I64;
        let multiplies = matches!(op, Opcode::SmulOverflow | Opcode::UmulOverflow);
        let mut sink = self.sink();
        sink.local_get(a).local_get(b);
        match op {
            Opcode::SaddOverflow | Opcode::UaddOverflow if wide => sink.i64_add(),
            Opcode::SaddOverflow | Opcode::UaddOverflow => sink.i32_add(),
            Opcode::SsubOverflow | Opcode::UsubOverflow if wide => sink.i64_sub(),
            Opcode::SsubOverflow | Opcode::UsubOverflow => sink.i32_sub(),
            Opcode::SmulOverflow | Opcode::UmulOverflow if wide => sink.i64_mul(),
            Opcode::SmulOverflow | Opcode::UmulOverflow => sink.i32_mul(),
            _ => return Err(format!("no WebAssembly for {op}")),
        }
        .local_set(r);
        if is_narrow(ty) {
            // Narrow numbers have room for the whole result.
            self.sink().local_get(r).local_get(r);
            if signed {
                self.sign_extend(ty);
            } else {
                let mask = if ty == types::I8 { 0xff } else { 0xffff };
                self.sink().i32_const(mask).i32_and();
            }
            self.sink().i32_ne();
        } else if multiplies && !wide {
            let mut sink = self.sink();
            sink.local_get(a);
            if signed {
                sink.i64_extend_i32_s().local_get(b).i64_extend_i32_s();
                sink.i64_mul().local_get(r).i64_extend_i32_s();
            } else {
                sink.i64_extend_i32_u().local_get(b).i64_extend_i32_u();
                sink.i64_mul().local_get(r).i64_extend_i32_u();
            }
            sink.i64_ne();
        } else if multiplies {
            self.high_product(a, b, signed);
            if signed {
                self.sink().local_get(r).i64_const(63).i64_shr_s();
            } else {
                self.sink().i64_const(0);
            }
            self.sink().i64_ne();
        } else {
            let mut sink = self.sink();
            match (op, wide) {
                (Opcode::SaddOverflow, true) => sink
                    .local_get(a)
                    .local_get(r)
                    .i64_xor()
                    .local_get(b)
                    .local_get(r)
                    .i64_xor()
                    .i64_and()
                    .i64_const(0)
                    .i64_lt_s(),
                (Opcode::SaddOverflow, false) => sink
                    .local_get(a)
                    .local_get(r)
                    .i32_xor()
                    .local_get(b)
                    .local_get(r)
                    .i32_xor()
                    .i32_and()
                    .i32_const(0)
                    .i32_lt_s(),
                (Opcode::SsubOverflow, true) => sink
                    .local_get(a)
                    .local_get(b)
                    .i64_xor()
                    .local_get(a)
                    .local_get(r)
                    .i64_xor()
                    .i64_and()
                    .i64_const(0)
                    .i64_lt_s(),
                (Opcode::SsubOverflow, false) => sink
                    .local_get(a)
                    .local_get(b)
                    .i32_xor()
                    .local_get(a)
                    .local_get(r)
                    .i32_xor()
                    .i32_and()
                    .i32_const(0)
                    .i32_lt_s(),
                (Opcode::UaddOverflow, true) => sink.local_get(r).local_get(a).i64_lt_u(),
                (Opcode::UaddOverflow, false) => sink.local_get(r).local_get(a).i32_lt_u(),
                (_, true) => sink.local_get(a).local_get(b).i64_lt_u(),
                (_, false) => sink.local_get(a).local_get(b).i32_lt_u(),
            };
        }
        self.define(results[1])?;
        self.sink().local_get(r);
        self.define(results[0])?;
        for local in [a, b, r] {
            self.give_back(kind, local);
        }
        Ok(())
    }

    /// Push the upper half of the 128-bit product of two locals.
    fn high_product(&mut self, a: u32, b: u32, signed: bool) {
        const LOW: i64 = 0xffff_ffff;
        let [middle, other] = [0; 2].map(|_: i32| self.borrow(ValType::I64));
        let mut sink = self.sink();
        // middle = high(a) * low(b) + high(low(a) * low(b))
        sink.local_get(a).i64_const(32).i64_shr_u();
        sink.local_get(b).i64_const(LOW).i64_and().i64_mul();
        sink.local_get(a).i64_const(LOW).i64_and();
        sink.local_get(b).i64_const(LOW).i64_and().i64_mul();
        sink.i64_const(32).i64_shr_u().i64_add().local_set(middle);
        // other = low(a) * high(b) + low(middle)
        sink.local_get(a).i64_const(LOW).i64_and();
        sink.local_get(b).i64_const(32).i64_shr_u().i64_mul();
        sink.local_get(middle).i64_const(LOW).i64_and();
        sink.i64_add().local_set(other);
        sink.local_get(a).i64_const(32).i64_shr_u();
        sink.local_get(b).i64_const(32).i64_shr_u().i64_mul();
        sink.local_get(middle).i64_const(32).i64_shr_u().i64_add();
        sink.local_get(other).i64_const(32).i64_shr_u().i64_add();
        if signed {
            sink.local_get(a).i64_const(63).i64_shr_s();
            sink.local_get(b).i64_and().i64_sub();
            sink.local_get(b).i64_const(63).i64_shr_s();
            sink.local_get(a).i64_and().i64_sub();
        }
        self.give_back(ValType::I64, middle);
        self.give_back(ValType::I64, other);
    }

    /// Push the one result of an instruction.
    fn calculate(&mut self, inst: Inst) -> Result<(), String> {
        let func = self.func;
        let data = func.dfg.insts[inst];
        let op = data.opcode();
        let args = func.dfg.inst_args(inst);
        let ty = self.ty(func.dfg.first_result(inst));
        let wide = ty == types::I64;
        let single = ty == types::F32;
        match data {
            InstructionData::UnaryImm { imm, .. } => {
                let bits = imm.bits();
                match ty {
                    types::I8 => self.sink().i32_const(bits as i32 & 0xff),
                    types::I16 => self.sink().i32_const(bits as i32 & 0xffff),
                    types::I32 => self.sink().i32_const(bits as i32),
                    types::I64 => self.sink().i64_const(bits),
                    _ => return Err(format!("no WebAssembly constant of {ty}")),
                };
                return Ok(());
            }
            InstructionData::UnaryIeee32 { imm, .. } => {
                self.sink().f32_const(Ieee32::new(imm.bits()));
                return Ok(());
            }
            InstructionData::UnaryIeee64 { imm, .. } => {
                self.sink().f64_const(Ieee64::new(imm.bits()));
                return Ok(());
            }
            InstructionData::StackLoad {
                opcode: Opcode::StackAddr,
                stack_slot,
                offset,
            } => return self.stack_address(stack_slot, offset.into(), wide),
            InstructionData::Load { offset, .. } => {
                let place = self.push_place(args[0], offset.into())?;
                let mut sink = self.sink();
                match (op, ty) {
                    (Opcode::Load, types::I8) => sink.i32_load8_u(place),
                    (Opcode::Load, types::I16) => sink.i32_load16_u(place),
                    (Opcode::Load, types::I32) => sink.i32_load(place),
                    (Opcode::Load, types::I64) => sink.i64_load(place),
                    (Opcode::Load, types::F32) => sink.f32_load(place),
                    (Opcode::Load, types::F64) => sink.f64_load(place),
                    (Opcode::Uload8, types::I64) => sink.i64_load8_u(place),
                    (Opcode::Uload8, _) => sink.i32_load8_u(place),
                    (Opcode::Sload8, types::I64) => sink.i64_load8_s(place),
                    (Opcode::Sload8, _) => sink.i32_load8_s(place),
                    (Opcode::Uload16, types::I64) => sink.i64_load16_u(place),
                    (Opcode::Uload16, _) => sink.i32_load16_u(place),
                    (Opcode::Sload16, types::I64) => sink.i64_load16_s(place),
                    (Opcode::Sload16, _) => sink.i32_load16_s(place),
                    (Opcode::Uload32, _) => sink.i64_load32_u(place),
                    (Opcode::Sload32, _) => sink.i64_load32_s(place),
                    _ => return Err(format!("no WebAssembly for {op} of {ty}")),
                };
                return Ok(());
            }
            InstructionData::IntCompare { cond, .. } => return self.compare(cond, args),
            InstructionData::FloatCompare { cond, .. } => return self.compare_floats(cond, args),
            InstructionData::FuncAddr { func_ref, .. } => {
                let id = self.function(func_ref)?;
                self.body.code.push(0x41);
                let at = self.body.code.len();
                self.body.patches.push((at, Patch::Address(id)));
                self.body.code.extend([0; 5]);
                if wide {
                    self.sink().i64_extend_i32_u();
                }
                return Ok(());
            }
            _ => {}
        }
        match op {
            Opcode::GetStackPointer => {
                let frame = self.frame.ok_or("no stack frame")?;
                self.sink().local_get(frame);
                if wide {
                    self.sink().i64_extend_i32_u();
                }
            }
            Opcode::Iadd
            | Opcode::Isub
            | Opcode::Imul
            | Opcode::Band
            | Opcode::Bor
            | Opcode::Bxor => {
                self.push(args[0])?;
                self.push(args[1])?;
                let mut sink = self.sink();
                match (op, wide) {
                    (Opcode::Iadd, false) => sink.i32_add(),
                    (Opcode::Iadd, true) => sink.i64_add(),
                    (Opcode::Isub, false) => sink.i32_sub(),
                    (Opcode::Isub, true) => sink.i64_sub(),
                    (Opcode::Imul, false) => sink.i32_mul(),
                    (Opcode::Imul, true) => sink.i64_mul(),
                    (Opcode::Band, false) => sink.i32_and(),
                    (Opcode::Band, true) => sink.i64_and(),
                    (Opcode::Bor, false) => sink.i32_or(),
                    (Opcode::Bor, true) => sink.i64_or(),
                    (_, false) => sink.i32_xor(),
                    (_, true) => sink.i64_xor(),
                };
            }
            Opcode::BandNot | Opcode::BorNot | Opcode::BxorNot => {
                self.push(args[0])?;
                self.push(args[1])?;
                self.not(wide);
                let mut sink = self.sink();
                match (op, wide) {
                    (Opcode::BandNot, false) => sink.i32_and(),
                    (Opcode::BandNot, true) => sink.i64_and(),
                    (Opcode::BorNot, false) => sink.i32_or(),
                    (Opcode::BorNot, true) => sink.i64_or(),
                    (_, false) => sink.i32_xor(),
                    (_, true) => sink.i64_xor(),
                };
            }
            Opcode::Bnot => {
                self.push(args[0])?;
                self.not(wide);
            }
            Opcode::Ineg if wide => {
                self.sink().i64_const(0);
                self.push(args[0])?;
                self.sink().i64_sub();
            }
            Opcode::Ineg => {
                self.sink().i32_const(0);
                self.push(args[0])?;
                self.sink().i32_sub();
            }
            Opcode::Iabs => {
                let kind = val_type(ty)?;
                let local = self.borrow(kind);
                self.push_signed(args[0])?;
                let mut sink = self.sink();
                sink.local_set(local);
                if wide {
                    sink.i64_const(0)
                        .local_get(local)
                        .i64_sub()
                        .local_get(local);
                    sink.local_get(local).i64_const(0).i64_lt_s().select();
                } else {
                    sink.i32_const(0)
                        .local_get(local)
                        .i32_sub()
                        .local_get(local);
                    sink.local_get(local).i32_const(0).i32_lt_s().select();
                }
                self.give_back(kind, local);
            }
            Opcode::Smin | Opcode::Smax | Opcode::Umin | Opcode::Umax => {
                let kind = val_type(ty)?;
                let [a, b] = [0; 2].map(|_: i32| self.borrow(kind));
                for (arg, local) in args.iter().zip([a, b]) {
                    if matches!(op, Opcode::Smin | Opcode::Smax) {
                        self.push_signed(*arg)?;
                    } else {
                        self.push_unsigned(*arg)?;
                    }
                    self.sink().local_set(local);
                }
                let mut sink = self.sink();
                sink.local_get(a).local_get(b).local_get(a).local_get(b);
                match (op, wide) {
                    (Opcode::Smin, false) => sink.i32_lt_s(),
                    (Opcode::Smin, true) => sink.i64_lt_s(),
                    (Opcode::Smax, false) => sink.i32_gt_s(),
                    (Opcode::Smax, true) => sink.i64_gt_s(),
                    (Opcode::Umin, false) => sink.i32_lt_u(),
                    (Opcode::Umin, true) => sink.i64_lt_u(),
                    (_, false) => sink.i32_gt_u(),
                    (_, true) => sink.i64_gt_u(),
                }
                .select();
                self.give_back(kind, a);
                self.give_back(kind, b);
            }
            Opcode::Sdiv | Opcode::Srem | Opcode::Udiv | Opcode::Urem => {
                let signed = matches!(op, Opcode::Sdiv | Opcode::Srem);
                for arg in args {
                    if signed {
                        self.push_signed(*arg)?;
                    } else {
                        self.push_unsigned(*arg)?;
                    }
                }
                let mut sink = self.sink();
                match (op, wide) {
                    (Opcode::Sdiv, false) => sink.i32_div_s(),
                    (Opcode::Sdiv, true) => sink.i64_div_s(),
                    (Opcode::Srem, false) => sink.i32_rem_s(),
                    (Opcode::Srem, true) => sink.i64_rem_s(),
                    (Opcode::Udiv, false) => sink.i32_div_u(),
                    (Opcode::Udiv, true) => sink.i64_div_u(),
                    (_, false) => sink.i32_rem_u(),
                    (_, true) => sink.i64_rem_u(),
                };
                if op == Opcode::Sdiv && is_narrow(ty) {
                    return Err("a division of narrow integers".into());
                }
            }
            Opcode::Umulhi | Opcode::Smulhi if wide => {
                let [a, b] = [0; 2].map(|_: i32| self.borrow(ValType::I64));
                self.push(args[0])?;
                self.sink().local_set(a);
                self.push(args[1])?;
                self.sink().local_set(b);
                self.high_product(a, b, op == Opcode::Smulhi);
                self.give_back(ValType::I64, a);
                self.give_back(ValType::I64, b);
            }
            Opcode::Umulhi | Opcode::Smulhi => {
                let signed = op == Opcode::Smulhi;
                for arg in args {
                    if signed {
                        self.push_signed(*arg)?;
                        self.sink().i64_extend_i32_s();
                    } else {
                        self.push_unsigned(*arg)?;
                        self.sink().i64_extend_i32_u();
                    }
                }
                let bits = i64::from(ty.bits());
                self.sink()
                    .i64_mul()
                    .i64_const(bits)
                    .i64_shr_u()
                    .i32_wrap_i64();
            }
            Opcode::Ishl | Opcode::Ushr | Opcode::Sshr | Opcode::Rotl | Opcode::Rotr => {
                match op {
                    Opcode::Ushr => self.push_unsigned(args[0])?,
                    Opcode::Sshr => self.push_signed(args[0])?,
                    Opcode::Rotl | Opcode::Rotr if is_narrow(ty) => {
                        return Err("a rotation of a narrow integer".into());
                    }
                    _ => self.push(args[0])?,
                }
                self.push(args[1])?;
                match (wide, self.ty(args[1]) == types::I64) {
                    (true, false) => {
                        self.sink().i64_extend_i32_u();
                    }
                    (false, true) => {
                        self.sink().i32_wrap_i64();
                    }
                    _ => {}
                }
                if is_narrow(ty) {
                    self.sink().i32_const(ty.bits() as i32 - 1).i32_and();
                }
                let mut sink = self.sink();
                match (op, wide) {
                    (Opcode::Ishl, false) => sink.i32_shl(),
                    (Opcode::Ishl, true) => sink.i64_shl(),
                    (Opcode::Ushr, false) => sink.i32_shr_u(),
                    (Opcode::Ushr, true) => sink.i64_shr_u(),
                    (Opcode::Sshr, false) => sink.i32_shr_s(),
                    (Opcode::Sshr, true) => sink.i64_shr_s(),
                    (Opcode::Rotl, false) => sink.i32_rotl(),
                    (Opcode::Rotl, true) => sink.i64_rotl(),
                    (_, false) => sink.i32_rotr(),
                    (_, true) => sink.i64_rotr(),
                };
            }
            Opcode::Clz | Opcode::Ctz | Opcode::Popcnt if !is_narrow(ty) => {
                self.push(args[0])?;
                let mut sink = self.sink();
                match (op, wide) {
                    (Opcode::Clz, false) => sink.i32_clz(),
                    (Opcode::Clz, true) => sink.i64_clz(),
                    (Opcode::Ctz, false) => sink.i32_ctz(),
                    (Opcode::Ctz, true) => sink.i64_ctz(),
                    (_, false) => sink.i32_popcnt(),
                    (_, true) => sink.i64_popcnt(),
                };
            }
            Opcode::Select | Opcode::SelectSpectreGuard => {
                self.push(args[1])?;
                self.push(args[2])?;
                self.push_condition(args[0], false)?;
                self.sink().select();
            }
            Opcode::Bitselect if matches!(ty, types::I8 | types::I16 | types::I32 | types::I64) => {
                // The bits of the second where the first has ones: ((x ^ y) & c) ^ y.
                let kind = val_type(ty)?;
                let other = self.borrow(kind);
                self.push(args[2])?;
                self.sink().local_set(other);
                self.push(args[1])?;
                self.sink().local_get(other);
                if wide {
                    self.sink().i64_xor();
                } else {
                    self.sink().i32_xor();
                }
                self.push(args[0])?;
                let mut sink = self.sink();
                if wide {
                    sink.i64_and().local_get(other).i64_xor();
                } else {
                    sink.i32_and().local_get(other).i32_xor();
                }
                self.give_back(kind, other);
            }
            Opcode::Bmask => {
                // All ones for anything but zero.
                self.push_condition(args[0], false)?;
                self.sink().i32_eqz().i32_const(1).i32_sub();
                if wide {
                    self.sink().i64_extend_i32_s();
                }
            }
            Opcode::Uextend => {
                self.push_unsigned(args[0])?;
                if wide {
                    self.sink().i64_extend_i32_u();
                }
            }
            Opcode::Sextend => {
                self.push_signed(args[0])?;
                if wide {
                    self.sink().i64_extend_i32_s();
                }
            }
            Opcode::Ireduce => {
                self.push(args[0])?;
                if self.ty(args[0]) == types::I64 {
                    self.sink().i32_wrap_i64();
                }
            }
            Opcode::Fadd
            | Opcode::Fsub
            | Opcode::Fmul
            | Opcode::Fdiv
            | Opcode::Fmin
            | Opcode::Fmax
            | Opcode::Fcopysign => {
                self.push(args[0])?;
                self.push(args[1])?;
                let mut sink = self.sink();
                match (op, single) {
                    (Opcode::Fadd, false) => sink.f64_add(),
                    (Opcode::Fadd, true) => sink.f32_add(),
                    (Opcode::Fsub, false) => sink.f64_sub(),
                    (Opcode::Fsub, true) => sink.f32_sub(),
                    (Opcode::Fmul, false) => sink.f64_mul(),
                    (Opcode::Fmul, true) => sink.f32_mul(),
                    (Opcode::Fdiv, false) => sink.f64_div(),
                    (Opcode::Fdiv, true) => sink.f32_div(),
                    (Opcode::Fmin, false) => sink.f64_min(),
                    (Opcode::Fmin, true) => sink.f32_min(),
                    (Opcode::Fmax, false) => sink.f64_max(),
                    (Opcode::Fmax, true) => sink.f32_max(),
                    (_, false) => sink.f64_copysign(),
                    (_, true) => sink.f32_copysign(),
                };
            }
            Opcode::Fneg
            | Opcode::Fabs
            | Opcode::Sqrt
            | Opcode::Ceil
            | Opcode::Floor
            | Opcode::Trunc
            | Opcode::Nearest => {
                self.push(args[0])?;
                let mut sink = self.sink();
                match (op, single) {
                    (Opcode::Fneg, false) => sink.f64_neg(),
                    (Opcode::Fneg, true) => sink.f32_neg(),
                    (Opcode::Fabs, false) => sink.f64_abs(),
                    (Opcode::Fabs, true) => sink.f32_abs(),
                    (Opcode::Sqrt, false) => sink.f64_sqrt(),
                    (Opcode::Sqrt, true) => sink.f32_sqrt(),
                    (Opcode::Ceil, false) => sink.f64_ceil(),
                    (Opcode::Ceil, true) => sink.f32_ceil(),
                    (Opcode::Floor, false) => sink.f64_floor(),
                    (Opcode::Floor, true) => sink.f32_floor(),
                    (Opcode::Trunc, false) => sink.f64_trunc(),
                    (Opcode::Trunc, true) => sink.f32_trunc(),
                    (_, false) => sink.f64_nearest(),
                    (_, true) => sink.f32_nearest(),
                };
            }
            Opcode::Fpromote => {
                self.push(args[0])?;
                self.sink().f64_promote_f32();
            }
            Opcode::Fdemote => {
                self.push(args[0])?;
                self.sink().f32_demote_f64();
            }
            Opcode::FcvtFromSint | Opcode::FcvtFromUint => {
                let signed = op == Opcode::FcvtFromSint;
                if signed {
                    self.push_signed(args[0])?;
                } else {
                    self.push_unsigned(args[0])?;
                }
                let from_wide = self.ty(args[0]) == types::I64;
                let mut sink = self.sink();
                match (single, from_wide, signed) {
                    (false, false, true) => sink.f64_convert_i32_s(),
                    (false, false, false) => sink.f64_convert_i32_u(),
                    (false, true, true) => sink.f64_convert_i64_s(),
                    (false, true, false) => sink.f64_convert_i64_u(),
                    (true, false, true) => sink.f32_convert_i32_s(),
                    (true, false, false) => sink.f32_convert_i32_u(),
                    (true, true, true) => sink.f32_convert_i64_s(),
                    (true, true, false) => sink.f32_convert_i64_u(),
                };
            }
            Opcode::FcvtToSint
            | Opcode::FcvtToUint
            | Opcode::FcvtToSintSat
            | Opcode::FcvtToUintSat
                if !is_narrow(ty) =>
            {
                self.push(args[0])?;
                let from_single = self.ty(args[0]) == types::F32;
                let mut sink = self.sink();
                match (op, wide, from_single) {
                    (Opcode::FcvtToSint, false, false) => sink.i32_trunc_f64_s(),
                    (Opcode::FcvtToSint, false, true) => sink.i32_trunc_f32_s(),
                    (Opcode::FcvtToSint, true, false) => sink.i64_trunc_f64_s(),
                    (Opcode::FcvtToSint, true, true) => sink.i64_trunc_f32_s(),
                    (Opcode::FcvtToUint, false, false) => sink.i32_trunc_f64_u(),
                    (Opcode::FcvtToUint, false, true) => sink.i32_trunc_f32_u(),
                    (Opcode::FcvtToUint, true, false) => sink.i64_trunc_f64_u(),
                    (Opcode::FcvtToUint, true, true) => sink.i64_trunc_f32_u(),
                    (Opcode::FcvtToSintSat, false, false) => sink.i32_trunc_sat_f64_s(),
                    (Opcode::FcvtToSintSat, false, true) => sink.i32_trunc_sat_f32_s(),
                    (Opcode::FcvtToSintSat, true, false) => sink.i64_trunc_sat_f64_s(),
                    (Opcode::FcvtToSintSat, true, true) => sink.i64_trunc_sat_f32_s(),
                    (_, false, false) => sink.i32_trunc_sat_f64_u(),
                    (_, false, true) => sink.i32_trunc_sat_f32_u(),
                    (_, true, false) => sink.i64_trunc_sat_f64_u(),
                    (_, true, true) => sink.i64_trunc_sat_f32_u(),
                };
            }
            Opcode::Bitcast => {
                self.push(args[0])?;
                let mut sink = self.sink();
                match (func.dfg.value_type(args[0]), ty) {
                    (from, to) if from == to => {}
                    (types::I32, types::F32) => {
                        sink.f32_reinterpret_i32();
                    }
                    (types::F32, types::I32) => {
                        sink.i32_reinterpret_f32();
                    }
                    (types::I64, types::F64) => {
                        sink.f64_reinterpret_i64();
                    }
                    (types::F64, types::I64) => {
                        sink.i64_reinterpret_f64();
                    }
                    (from, to) => return Err(format!("no WebAssembly bitcast {from} to {to}")),
                }
            }
            other => return Err(format!("no WebAssembly for {other} of {ty}")),
        }
        Ok(())
    }

    fn not(&mut self, wide: bool) {
        if wide {
            self.sink().i64_const(-1).i64_xor();
        } else {
            self.sink().i32_const(-1).i32_xor();
        }
    }

    fn stack_address(&mut self, slot: StackSlot, offset: i32, wide: bool) -> Result<(), String> {
        let frame = self.frame.ok_or("no stack frame")?;
        let offset = self.slots[slot] as i32 + offset;
        self.sink().local_get(frame);
        if offset != 0 {
            self.sink().i32_const(offset).i32_add();
        }
        if wide {
            self.sink().i64_extend_i32_u();
        }
        Ok(())
    }

    fn compare(&mut self, cond: IntCC, args: &[Value]) -> Result<(), String> {
        let ty = self.ty(args[0]);
        let signed = matches!(
            cond,
            IntCC::SignedLessThan
                | IntCC::SignedLessThanOrEqual
                | IntCC::SignedGreaterThan
                | IntCC::SignedGreaterThanOrEqual
        );
        if cond == IntCC::Equal && self.is_zero(args[1]) {
            self.push_unsigned(args[0])?;
            if ty == types::I64 {
                self.sink().i64_eqz();
            } else {
                self.sink().i32_eqz();
            }
            return Ok(());
        }
        for arg in args {
            if signed {
                self.push_signed(*arg)?;
            } else {
                self.push_unsigned(*arg)?;
            }
        }
        let mut sink = self.sink();
        match (cond, ty == types::I64) {
            (IntCC::Equal, false) => sink.i32_eq(),
            (IntCC::Equal, true) => sink.i64_eq(),
            (IntCC::NotEqual, false) => sink.i32_ne(),
            (IntCC::NotEqual, true) => sink.i64_ne(),
            (IntCC::SignedLessThan, false) => sink.i32_lt_s(),
            (IntCC::SignedLessThan, true) => sink.i64_lt_s(),
            (IntCC::SignedLessThanOrEqual, false) => sink.i32_le_s(),
            (IntCC::SignedLessThanOrEqual, true) => sink.i64_le_s(),
            (IntCC::SignedGreaterThan, false) => sink.i32_gt_s(),
            (IntCC::SignedGreaterThan, true) => sink.i64_gt_s(),
            (IntCC::SignedGreaterThanOrEqual, false) => sink.i32_ge_s(),
            (IntCC::SignedGreaterThanOrEqual, true) => sink.i64_ge_s(),
            (IntCC::UnsignedLessThan, false) => sink.i32_lt_u(),
            (IntCC::UnsignedLessThan, true) => sink.i64_lt_u(),
            (IntCC::UnsignedLessThanOrEqual, false) => sink.i32_le_u(),
            (IntCC::UnsignedLessThanOrEqual, true) => sink.i64_le_u(),
            (IntCC::UnsignedGreaterThan, false) => sink.i32_gt_u(),
            (IntCC::UnsignedGreaterThan, true) => sink.i64_gt_u(),
            (IntCC::UnsignedGreaterThanOrEqual, false) => sink.i32_ge_u(),
            (IntCC::UnsignedGreaterThanOrEqual, true) => sink.i64_ge_u(),
        };
        Ok(())
    }

    fn compare_floats(&mut self, cond: FloatCC, args: &[Value]) -> Result<(), String> {
        let single = self.ty(args[0]) == types::F32;
        // WebAssembly has the ordered comparisons and "not equal"; an unordered one is the
        // opposite of an ordered one.
        let (plain, opposite) = match cond {
            FloatCC::Equal => (FloatCC::Equal, false),
            FloatCC::NotEqual => (FloatCC::NotEqual, false),
            FloatCC::LessThan => (FloatCC::LessThan, false),
            FloatCC::LessThanOrEqual => (FloatCC::LessThanOrEqual, false),
            FloatCC::GreaterThan => (FloatCC::GreaterThan, false),
            FloatCC::GreaterThanOrEqual => (FloatCC::GreaterThanOrEqual, false),
            FloatCC::UnorderedOrLessThan => (FloatCC::GreaterThanOrEqual, true),
            FloatCC::UnorderedOrLessThanOrEqual => (FloatCC::GreaterThan, true),
            FloatCC::UnorderedOrGreaterThan => (FloatCC::LessThanOrEqual, true),
            FloatCC::UnorderedOrGreaterThanOrEqual => (FloatCC::LessThan, true),
            FloatCC::Ordered
            | FloatCC::Unordered
            | FloatCC::OrderedNotEqual
            | FloatCC::UnorderedOrEqual => return self.compare_order(cond, args, single),
        };
        self.push(args[0])?;
        self.push(args[1])?;
        let mut sink = self.sink();
        match (plain, single) {
            (FloatCC::Equal, false) => sink.f64_eq(),
            (FloatCC::Equal, true) => sink.f32_eq(),
            (FloatCC::NotEqual, false) => sink.f64_ne(),
            (FloatCC::NotEqual, true) => sink.f32_ne(),
            (FloatCC::LessThan, false) => sink.f64_lt(),
            (FloatCC::LessThan, true) => sink.f32_lt(),
            (FloatCC::LessThanOrEqual, false) => sink.f64_le(),
            (FloatCC::LessThanOrEqual, true) => sink.f32_le(),
            (FloatCC::GreaterThan, false) => sink.f64_gt(),
            (FloatCC::GreaterThan, true) => sink.f32_gt(),
            (_, false) => sink.f64_ge(),
            (_, true) => sink.f32_ge(),
        };
        if opposite {
            sink.i32_eqz();
        }
        Ok(())
    }

    /// The comparisons that ask whether either number is NaN.
    fn compare_order(&mut self, cond: FloatCC, args: &[Value], single: bool) -> Result<(), String> {
        let kind = if single { ValType::F32 } else { ValType::F64 };
        let [a, b] = [0; 2].map(|_: i32| self.borrow(kind));
        self.push(args[0])?;
        self.sink().local_set(a);
        self.push(args[1])?;
        self.sink().local_set(b);
        let mut sink = self.sink();
        // Ordered: both equal themselves. Ordered and not equal: less or greater.
        let differs = matches!(cond, FloatCC::OrderedNotEqual | FloatCC::UnorderedOrEqual);
        sink.local_get(a).local_get(if differs { b } else { a });
        match (differs, single) {
            (true, false) => sink.f64_lt(),
            (true, true) => sink.f32_lt(),
            (false, false) => sink.f64_eq(),
            (false, true) => sink.f32_eq(),
        };
        sink.local_get(if differs { a } else { b }).local_get(b);
        match (differs, single) {
            (true, false) => sink.f64_gt().i32_or(),
            (true, true) => sink.f32_gt().i32_or(),
            (false, false) => sink.f64_eq().i32_and(),
            (false, true) => sink.f32_eq().i32_and(),
        };
        if matches!(cond, FloatCC::Unordered | FloatCC::UnorderedOrEqual) {
            sink.i32_eqz();
        }
        self.give_back(kind, a);
        self.give_back(kind, b);
        Ok(())
    }
}

pub(crate) fn memory(offset: u64) -> MemArg {
    MemArg {
        offset,
        align: 0,
        target: MemArgTarget::Memory(0),
        ordering: None,
    }
}

impl Body {
    /// The locals and the code as a module's code section holds them, and the hints about its
    /// branches.
    pub(crate) fn encode(&self, code: Vec<u8>) -> (Vec<u8>, Vec<BranchHint>) {
        let mut runs: Vec<(u32, ValType)> = Vec::new();
        for ty in &self.locals {
            match runs.last_mut() {
                Some((count, last)) if last == ty => *count += 1,
                _ => runs.push((1, *ty)),
            }
        }
        let mut bytes = Vec::with_capacity(code.len() + 2 * runs.len() + 5);
        runs.len().encode(&mut bytes);
        for (count, ty) in runs {
            count.encode(&mut bytes);
            ty.encode(&mut bytes);
        }
        let hint = |(at, taken): &(usize, bool)| BranchHint {
            branch_func_offset: (bytes.len() + at) as u32,
            branch_hint_value: u32::from(*taken),
        };
        let hints = self.hints.iter().map(hint).collect();
        bytes.extend(code);
        (bytes, hints)
    }
}
