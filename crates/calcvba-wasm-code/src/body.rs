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
use std::collections::BinaryHeap;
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
    /// A program address, optionally widened into an i64 descriptor.
    Binding(u32, bool),
    Stack(bool),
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

type Wasm = wasm_encoder::Instruction<'static>;

fn by_width(ty: Type, (small, large): (Wasm, Wasm)) -> Wasm {
    match ty {
        types::I64 | types::F64 => large,
        _ => small,
    }
}

fn operation(op: Opcode, ty: Type) -> Result<Wasm, String> {
    use Opcode::*;
    use wasm_encoder::Instruction::*;
    let pair = match op {
        Iadd => (I32Add, I64Add),
        Isub => (I32Sub, I64Sub),
        Imul => (I32Mul, I64Mul),
        Band | BandNot => (I32And, I64And),
        Bor | BorNot => (I32Or, I64Or),
        Bxor | BxorNot => (I32Xor, I64Xor),
        Sdiv => (I32DivS, I64DivS),
        Srem => (I32RemS, I64RemS),
        Udiv => (I32DivU, I64DivU),
        Urem => (I32RemU, I64RemU),
        Ishl => (I32Shl, I64Shl),
        Ushr => (I32ShrU, I64ShrU),
        Sshr => (I32ShrS, I64ShrS),
        Rotl => (I32Rotl, I64Rotl),
        Rotr => (I32Rotr, I64Rotr),
        Clz if !is_narrow(ty) => (I32Clz, I64Clz),
        Ctz if !is_narrow(ty) => (I32Ctz, I64Ctz),
        Popcnt if !is_narrow(ty) => (I32Popcnt, I64Popcnt),
        Fadd => (F32Add, F64Add),
        Fsub => (F32Sub, F64Sub),
        Fmul => (F32Mul, F64Mul),
        Fdiv => (F32Div, F64Div),
        Fmin => (F32Min, F64Min),
        Fmax => (F32Max, F64Max),
        Fcopysign => (F32Copysign, F64Copysign),
        Fpromote => return Ok(F64PromoteF32),
        Fdemote => return Ok(F32DemoteF64),
        Fneg => (F32Neg, F64Neg),
        Fabs => (F32Abs, F64Abs),
        Sqrt => (F32Sqrt, F64Sqrt),
        Ceil => (F32Ceil, F64Ceil),
        Floor => (F32Floor, F64Floor),
        Trunc => (F32Trunc, F64Trunc),
        Nearest => (F32Nearest, F64Nearest),
        _ => return Err(format!("no WebAssembly for {op} of {ty}")),
    };
    Ok(by_width(ty, pair))
}

fn int_cc(cond: IntCC, ty: Type) -> Wasm {
    use IntCC::*;
    use wasm_encoder::Instruction::*;
    let pair = match cond {
        Equal => (I32Eq, I64Eq),
        NotEqual => (I32Ne, I64Ne),
        SignedLessThan => (I32LtS, I64LtS),
        SignedLessThanOrEqual => (I32LeS, I64LeS),
        SignedGreaterThan => (I32GtS, I64GtS),
        SignedGreaterThanOrEqual => (I32GeS, I64GeS),
        UnsignedLessThan => (I32LtU, I64LtU),
        UnsignedLessThanOrEqual => (I32LeU, I64LeU),
        UnsignedGreaterThan => (I32GtU, I64GtU),
        UnsignedGreaterThanOrEqual => (I32GeU, I64GeU),
    };
    by_width(ty, pair)
}

fn float_cc(cond: FloatCC, ty: Type) -> Option<Wasm> {
    use FloatCC::*;
    use wasm_encoder::Instruction::*;
    let pair = match cond {
        Equal => (F32Eq, F64Eq),
        NotEqual => (F32Ne, F64Ne),
        LessThan => (F32Lt, F64Lt),
        LessThanOrEqual => (F32Le, F64Le),
        GreaterThan => (F32Gt, F64Gt),
        GreaterThanOrEqual => (F32Ge, F64Ge),
        _ => return None,
    };
    Some(by_width(ty, pair))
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

/// Only the four numeric types returned by val_type have locals.
#[derive(Default)]
struct FreeLocals([Vec<u32>; 4]);

impl FreeLocals {
    fn of(&mut self, ty: ValType) -> &mut Vec<u32> {
        &mut self.0[match ty {
            ValType::I32 => 0,
            ValType::I64 => 1,
            ValType::F32 => 2,
            ValType::F64 => 3,
            _ => unreachable!("non-numeric local"),
        }]
    }
}

struct Writer<'f> {
    bindings: Option<&'f [usize]>,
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
    free: FreeLocals,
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

#[cfg(test)]
pub(crate) fn translate(func: &Function) -> Result<Body, String> {
    translate_with_symbols(func, Some(&[]))
}

pub(crate) fn translate_with_symbols(
    func: &Function,
    bindings: Option<&[usize]>,
) -> Result<Body, String> {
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
        bindings,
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
        free: FreeLocals::default(),
        scopes: Vec::new(),
        slots: SecondaryMap::new(),
        frame: None,
        frame_sizes: Vec::new(),
        state: 0,
        blocks,
        cold: leads_to_cold(&shape.successors, shape.cold),
    };
    writer.survey(&shape.successors);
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

    // InstructionSink has only the individual methods. Encode table entries into the same bytes.
    fn instruction(&mut self, instruction: Wasm) {
        instruction.encode(&mut self.body.code);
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
    fn survey(&mut self, successors: &[Vec<usize>]) {
        let func = self.func;
        for (index, param) in func.dfg.block_params(self.blocks[0]).iter().enumerate() {
            self.places[*param] = Some(Place::Local(index as u32));
        }
        // compile has already resolved every alias, including in jump arguments.
        let mut home = SecondaryMap::with_default(usize::MAX);
        let values = func.dfg.num_values();
        home.resize(values);
        self.uses.resize(values);
        self.short.resize(values);
        self.places.resize(values);
        let mut reached = vec![false; self.blocks.len()];
        for (node, &block) in self.flow.block.iter().enumerate() {
            if self.flow.dispatcher != Some(node) && self.flow.position[node] != usize::MAX {
                reached[block] = true;
            }
        }
        let mut used = Vec::new();
        for (here, &block) in self.blocks.iter().enumerate() {
            if !reached[here] {
                continue;
            }
            for param in func.dfg.block_params(block) {
                home[*param] = here;
                self.short[*param] = false;
            }
            for inst in func.layout.block_insts(block) {
                for result in func.dfg.inst_results(inst) {
                    home[*result] = here;
                }
                // A local definition precedes its uses. If the definition has not
                // been seen, it must be in another block. The span always includes
                // the definition, so we need not record earlier uses there.
                let mut count = |arg: Value| {
                    self.uses[arg] += 1;
                    if home[arg] != here || !self.short[arg] {
                        self.short[arg] = false;
                        used.push((arg, here));
                    }
                };
                if func.dfg.insts[inst].opcode().is_branch() {
                    // Include the arguments passed to each destination.
                    func.dfg.inst_values(inst).for_each(count);
                } else {
                    for &arg in func.dfg.inst_args(inst) {
                        count(arg);
                    }
                }
            }
        }
        let mut depth: SecondaryMap<Value, u32> = SecondaryMap::new();
        depth.resize(values);
        for (here, &block) in self.blocks.iter().enumerate() {
            if !reached[here] {
                continue;
            }
            for inst in func.layout.block_insts(block) {
                let op = func.dfg.insts[inst].opcode();
                let [result] = func.dfg.inst_results(inst) else {
                    continue;
                };
                let constant = matches!(
                    op,
                    Opcode::Iconst
                        | Opcode::SymbolValue
                        | Opcode::F32const
                        | Opcode::F64const
                        | Opcode::StackAddr
                );
                let pure = !op.can_trap()
                    && !op.other_side_effects()
                    && !op.can_load()
                    && !op.can_store()
                    && !op.is_call()
                    && op != Opcode::GetStackPointer;
                let inside = |&arg: &Value| {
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
        if self.flow.dispatcher.is_some() {
            self.counted = self.uses.clone();
        }
        // What only an unused calculation uses is still calculated; that is rare and harmless.
        used.retain(|(arg, _)| self.places[*arg].is_none());
        self.share_locals(&mut used, &home, successors);
    }

    /// Give the values that cross blocks their locals. A local serves one value after another,
    /// because the engine gives every local a place in the frame of each call. A value holds its
    /// local from the first to the last block, in the order they are written, that it lives in.
    /// A jump reads all it passes before it writes a parameter, so a parameter may take the local
    /// of a value that ends with the jump.
    fn share_locals(
        &mut self,
        used: &mut Vec<(Value, usize)>,
        home: &SecondaryMap<Value, usize>,
        successors: &[Vec<usize>],
    ) {
        used.sort_unstable();
        used.dedup();
        let mut spans = Vec::new();
        if self.flow.dispatcher.is_none() {
            // Each block has one position. Only backward edges can extend a span.
            let position = &self.flow.position;
            let mut loops = Vec::new();
            for (from, targets) in successors.iter().enumerate() {
                let end = position[from];
                if end != usize::MAX {
                    for &to in targets {
                        if position[to] <= end {
                            loops.push((position[to], end));
                        }
                    }
                }
            }
            loops.sort_unstable();
            for uses in used.chunk_by(|a, b| a.0 == b.0) {
                let value = uses[0].0;
                let start = position[home[value]];
                let mut end = uses
                    .iter()
                    .map(|(_, block)| position[*block])
                    .max()
                    .unwrap()
                    .max(start);
                // A value from before a loop is needed until the loop ends.
                let inside = loops.partition_point(|(header, _)| *header <= start);
                for &(header, last) in &loops[inside..] {
                    if header > end {
                        break;
                    }
                    end = end.max(last);
                }
                spans.push((start, end, value));
            }
        } else {
            // A dispatcher can give a block several copies. Walk back from
            // every use to the definitions in the original control flow.
            let nodes = self.flow.block.len();
            let mut nodes_of = vec![Vec::new(); self.blocks.len()];
            let mut predecessors = vec![Vec::new(); nodes];
            for (node, &block) in self.flow.block.iter().enumerate() {
                if self.flow.position[node] != usize::MAX && self.flow.dispatcher != Some(node) {
                    nodes_of[block].push(node);
                    for &to in &successors[block] {
                        predecessors[self.flow.target(node, to)].push(node);
                    }
                }
            }
            let mut seen = vec![usize::MAX; nodes];
            let mut left: Vec<usize> = Vec::new();
            for uses in used.chunk_by(|a, b| a.0 == b.0) {
                let value = uses[0].0;
                left.extend(&nodes_of[home[value]]);
                left.extend(uses.iter().flat_map(|(_, block)| &nodes_of[*block]));
                let mut span = (usize::MAX, 0);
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
        }
        spans.sort_unstable();
        let mut held = BinaryHeap::new();
        let mut free = FreeLocals::default();
        for (from, to, value) in spans {
            while let Some(Reverse((end, local))) = held.peek().copied()
                && end < from
            {
                held.pop();
                free.of(self.local_type(local)).push(local);
            }
            let Ok(ty) = val_type(self.ty(value)) else {
                continue;
            };
            let local = free.of(ty).pop();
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
        let free = self.free.of(ty).pop();
        free.unwrap_or_else(|| self.new_local(ty))
    }

    fn give_back(&mut self, ty: ValType, local: u32) {
        self.free.of(ty).push(local);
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
        self.maker(value).is_some_and(|inst| {
            matches!(
                self.func.dfg.insts[inst].opcode(),
                Opcode::Icmp | Opcode::Fcmp | Opcode::Load | Opcode::Iconst
            )
        })
    }

    /// Extend a narrow operand to the full width of its WebAssembly value.
    fn push_extended(&mut self, value: Value, signed: bool) -> Result<(), String> {
        self.push(value)?;
        let ty = self.ty(value);
        if is_narrow(ty) && (signed || !self.is_clean(value)) {
            self.extend(ty, signed);
        }
        Ok(())
    }

    fn extend(&mut self, ty: Type, signed: bool) {
        use wasm_encoder::Instruction::*;
        if signed {
            self.instruction(if ty == types::I8 {
                I32Extend8S
            } else {
                I32Extend16S
            });
        } else {
            let mask = if ty == types::I8 { 0xff } else { 0xffff };
            self.sink().i32_const(mask).i32_and();
        }
    }

    fn extend_to_i64(&mut self, signed: bool) {
        use wasm_encoder::Instruction::*;
        self.instruction(if signed { I64ExtendI32S } else { I64ExtendI32U });
    }

    /// Push 0 for zero and something else for any other integer, or with `zero` the opposite.
    fn push_condition(&mut self, value: Value, zero: bool) -> Result<(), String> {
        let func = self.func;
        if self.places[value] == Some(Place::Inside)
            && let Some(inst) = self.maker(value)
            && let InstructionData::IntCompare { cond, args, .. } = func.dfg.insts[inst]
        {
            let cond = if zero { cond.complement() } else { cond };
            if cond == IntCC::NotEqual && self.is_zero(args[1]) && self.ty(args[0]) != types::I64 {
                return self.push_extended(args[0], false);
            }
            return self.compare(cond, &args);
        }
        self.push_extended(value, false)?;
        match (zero, self.ty(value) == types::I64) {
            (true, true) => self.sink().i64_eqz(),
            (true, false) => self.sink().i32_eqz(),
            (false, true) => self.sink().i64_const(0).i64_ne(),
            (false, false) => return Ok(()),
        };
        Ok(())
    }

    fn is_zero(&self, value: Value) -> bool {
        let maker = self.maker(value);
        let data = maker.map(|inst| self.func.dfg.insts[inst]);
        matches!(data, Some(InstructionData::UnaryImm { opcode: Opcode::Iconst, imm }) if imm.bits() == 0)
    }

    fn push_i32(&mut self, value: Value) -> Result<(), String> {
        self.push(value)?;
        if self.ty(value) == types::I64 {
            self.sink().i32_wrap_i64();
        }
        Ok(())
    }

    /// Push an address and give the offset the access itself adds.
    fn push_place(&mut self, value: Value, offset: i32) -> Result<MemArg, String> {
        self.push_i32(value)?;
        if offset < 0 {
            self.sink().i32_const(offset).i32_add();
        }
        Ok(memory(offset.max(0) as u64))
    }

    fn stack_cell(&mut self, low: bool) {
        if self.bindings.is_some() {
            let cell = if low {
                crate::stack::low_cell()
            } else {
                crate::stack::pointer_cell()
            };
            self.sink().i32_const(cell as i32);
        } else {
            self.hole(Patch::Stack(low), false);
        }
    }

    fn hole(&mut self, patch: Patch, wide: bool) {
        self.body.code.push(if wide { 0x42 } else { 0x41 });
        self.body.patches.push((self.body.code.len(), patch));
        self.body.code.extend([0; 5]);
    }

    fn write(&mut self, number: &SecondaryMap<Block, usize>) -> Result<(), String> {
        let func = self.func;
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
            self.frame = Some(frame);
            if crate::stack::needs_check(size, func.dfg.num_values()) {
                self.stack_cell(false);
                self.sink().i32_load(memory(0));
                self.stack_cell(true);
                self.sink().i32_load(memory(0));
                self.frame_size();
                self.sink()
                    .i32_add()
                    .i32_lt_u()
                    .if_(BlockType::Empty)
                    .unreachable()
                    .end();
            }
            self.stack_cell(false);
            self.stack_cell(false);
            self.sink().i32_load(memory(0));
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
            if self.flow.dispatcher.is_some() {
                for result in func.dfg.inst_results(inst) {
                    if self.short[*result] && matches!(self.places[*result], Some(Place::Local(_)))
                    {
                        self.places[*result] = None;
                        self.uses[*result] = self.counted[*result];
                    }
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
        let args = call.args(&func.dfg.value_lists);
        let mut passed = Vec::new();
        for (param, arg) in params.iter().zip(args) {
            let BlockArg::Value(arg) = arg else {
                return Err("a jump with the result of a call".into());
            };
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
                self.push_extended(arg, false)?;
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
                    self.push_extended(*value, param.extension == ArgumentExtension::Sext)?;
                }
                if let Some(frame) = self.frame {
                    self.stack_cell(false);
                    self.sink().local_get(frame);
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
                use types::*;
                use wasm_encoder::Instruction::*;
                self.instruction(match (opcode, ty) {
                    (Opcode::Store, I8) | (Opcode::Istore8, I16 | I32) => I32Store8(place),
                    (Opcode::Store, I16) | (Opcode::Istore16, I32) => I32Store16(place),
                    (Opcode::Store, I32) => I32Store(place),
                    (Opcode::Store, I64) => I64Store(place),
                    (Opcode::Store, F32) => F32Store(place),
                    (Opcode::Store, F64) => F64Store(place),
                    (Opcode::Istore8, I64) => I64Store8(place),
                    (Opcode::Istore16, I64) => I64Store16(place),
                    (Opcode::Istore32, I64) => I64Store32(place),
                    _ => return Err(format!("no WebAssembly for {opcode} of {ty}")),
                });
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
                self.push_i32(args[0])?;
                let kind = self.type_index(sig_ref)?;
                if cfg!(debug_assertions)
                    && let Some(callee) = self.func.dfg.value_def(args[0]).inst()
                {
                    let address = match self.func.dfg.insts[callee] {
                        InstructionData::UnaryImm { imm, .. } => Some(imm.bits() as u32),
                        InstructionData::UnaryGlobalValue { global_value, .. } => {
                            let index = self.binding(global_value)?;
                            self.bindings.map(|values| values[index as usize] as u32)
                        }
                        _ => None,
                    };
                    if let Some(address) = address {
                        self.body.constant_callees.push((address, kind));
                    }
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
            self.push_extended(*arg, param.extension == ArgumentExtension::Sext)?;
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
        use Opcode::*;
        let (arithmetic, signed) = match op {
            SaddOverflow => (Iadd, true),
            UaddOverflow => (Iadd, false),
            SsubOverflow => (Isub, true),
            UsubOverflow => (Isub, false),
            SmulOverflow => (Imul, true),
            UmulOverflow => (Imul, false),
            _ => return Err(format!("no WebAssembly for {op}")),
        };
        let [a, b, r] = self.operands(args, signed)?;
        self.sink().local_get(a).local_get(b);
        self.instruction(operation(arithmetic, ty)?);
        self.sink().local_set(r);
        if is_narrow(ty) {
            // Narrow numbers have room for the whole result.
            self.sink().local_get(r).local_get(r);
            self.extend(ty, signed);
            self.sink().i32_ne();
        } else if arithmetic == Imul && ty == types::I32 {
            for local in [a, b] {
                self.sink().local_get(local);
                self.extend_to_i64(signed);
            }
            self.sink().i64_mul().local_get(r);
            self.extend_to_i64(signed);
            self.sink().i64_ne();
        } else if arithmetic == Imul {
            self.high_product(a, b, signed);
            if signed {
                self.sink().local_get(r).i64_const(63).i64_shr_s();
            } else {
                self.sink().i64_const(0);
            }
            self.sink().i64_ne();
        } else if signed {
            // Addition overflows if both signs differ from the result's. Subtraction
            // overflows if a differs in sign from both b and the result.
            let pairs = match arithmetic {
                Iadd => [(a, r), (b, r)],
                _ => [(a, b), (a, r)],
            };
            for (x, y) in pairs {
                self.sink().local_get(x).local_get(y);
                self.instruction(operation(Bxor, ty)?);
            }
            self.instruction(operation(Band, ty)?);
            self.instruction(by_width(ty, (Wasm::I32Const(0), Wasm::I64Const(0))));
            self.instruction(int_cc(IntCC::SignedLessThan, ty));
        } else {
            let (x, y) = if arithmetic == Iadd { (r, a) } else { (a, b) };
            self.sink().local_get(x).local_get(y);
            self.instruction(int_cc(IntCC::UnsignedLessThan, ty));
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

    fn binding(&self, gv: ir::GlobalValue) -> Result<u32, String> {
        if let ir::GlobalValueData::Symbol {
            name: ExternalName::User(name),
            offset,
            tls: false,
            ..
        } = self.func.global_values[gv]
        {
            let name = &self.func.params.user_named_funcs()[name];
            if name.namespace == 2 && offset.bits() == 0 {
                return Ok(name.index);
            }
        }
        Err(format!("unsupported WebAssembly symbol {gv}"))
    }

    fn symbol(&mut self, gv: ir::GlobalValue, wide: bool) -> Result<(), String> {
        let index = self.binding(gv)?;
        if let Some(values) = self.bindings {
            let address = *values
                .get(index as usize)
                .ok_or("missing WebAssembly binding")? as u32;
            if wide {
                self.sink().i64_const(i64::from(address));
            } else {
                self.sink().i32_const(address as i32);
            }
        } else {
            self.hole(Patch::Binding(index, wide), wide);
        }
        Ok(())
    }

    /// Push the one result of an instruction.
    fn calculate(&mut self, inst: Inst) -> Result<(), String> {
        let func = self.func;
        let data = func.dfg.insts[inst];
        let op = data.opcode();
        let args = func.dfg.inst_args(inst);
        let ty = self.ty(func.dfg.first_result(inst));
        use Opcode::*;
        use types::*;
        // The ABI also carries UTF-8 pointers in i64 descriptor fields.
        // Write a single wide constant, just as for the numeric payloads.
        if op == Uextend
            && ty == I64
            && let Some(inst) = self.maker(args[0])
            && let InstructionData::UnaryGlobalValue {
                opcode: SymbolValue,
                global_value,
            } = func.dfg.insts[inst]
        {
            return self.symbol(global_value, true);
        }
        match data {
            InstructionData::UnaryGlobalValue {
                opcode: SymbolValue,
                global_value,
            } => return self.symbol(global_value, false),
            InstructionData::UnaryImm { imm, .. } => self.instruction(match ty {
                I8 => Wasm::I32Const(imm.bits() as i32 & 0xff),
                I16 => Wasm::I32Const(imm.bits() as i32 & 0xffff),
                I32 => Wasm::I32Const(imm.bits() as i32),
                I64 => Wasm::I64Const(imm.bits()),
                _ => return Err(format!("no WebAssembly constant of {ty}")),
            }),
            InstructionData::UnaryIeee32 { imm, .. } => {
                self.instruction(Wasm::F32Const(Ieee32::new(imm.bits())))
            }
            InstructionData::UnaryIeee64 { imm, .. } => {
                self.instruction(Wasm::F64Const(Ieee64::new(imm.bits())))
            }
            InstructionData::StackLoad {
                opcode: StackAddr,
                stack_slot,
                offset,
            } => {
                let frame = self.frame.ok_or("no stack frame")?;
                let offset = self.slots[stack_slot] as i32 + i32::from(offset);
                self.sink().local_get(frame);
                if offset != 0 {
                    self.sink().i32_const(offset).i32_add();
                }
                self.finish_address(ty);
            }
            InstructionData::Load { offset, .. } => {
                let place = self.push_place(args[0], offset.into())?;
                use wasm_encoder::Instruction::*;
                self.instruction(match (op, ty) {
                    (Opcode::Load, I8) | (Uload8, I16 | I32) => I32Load8U(place),
                    (Opcode::Load, I16) | (Uload16, I32) => I32Load16U(place),
                    (Opcode::Load, I32) => I32Load(place),
                    (Opcode::Load, I64) => I64Load(place),
                    (Opcode::Load, F32) => F32Load(place),
                    (Opcode::Load, F64) => F64Load(place),
                    (Uload8, I64) => I64Load8U(place),
                    (Sload8, I64) => I64Load8S(place),
                    (Sload8, I16 | I32) => I32Load8S(place),
                    (Uload16, I64) => I64Load16U(place),
                    (Sload16, I64) => I64Load16S(place),
                    (Sload16, I32) => I32Load16S(place),
                    (Uload32, I64) => I64Load32U(place),
                    (Sload32, I64) => I64Load32S(place),
                    _ => return Err(format!("no WebAssembly for {op} of {ty}")),
                });
            }
            InstructionData::IntCompare { cond, .. } => return self.compare(cond, args),
            InstructionData::FloatCompare { cond, .. } => return self.compare_floats(cond, args),
            InstructionData::FuncAddr { func_ref, .. } => {
                let id = self.function(func_ref)?;
                self.body.code.push(0x41);
                let at = self.body.code.len();
                self.body.patches.push((at, Patch::Address(id)));
                self.body.code.extend([0; 5]);
                self.finish_address(ty);
            }
            _ => return self.calculate_op(op, ty, args),
        }
        Ok(())
    }

    fn calculate_op(&mut self, op: Opcode, ty: Type, args: &[Value]) -> Result<(), String> {
        use Opcode::*;
        use types::*;
        let wide = ty == I64;
        match op {
            GetStackPointer => {
                let frame = self.frame.ok_or("no stack frame")?;
                self.sink().local_get(frame);
                self.finish_address(ty);
            }
            Bnot => {
                self.push(args[0])?;
                self.not(ty)?;
            }
            Ineg => {
                self.instruction(by_width(ty, (Wasm::I32Const(0), Wasm::I64Const(0))));
                self.push(args[0])?;
                self.instruction(operation(Isub, ty)?);
            }
            Iabs => {
                let kind = val_type(ty)?;
                let local = self.borrow(kind);
                self.push_extended(args[0], true)?;
                self.sink().local_set(local);
                self.instruction(by_width(ty, (Wasm::I32Const(0), Wasm::I64Const(0))));
                self.sink().local_get(local);
                self.instruction(operation(Isub, ty)?);
                self.sink().local_get(local).local_get(local);
                self.instruction(by_width(ty, (Wasm::I32Const(0), Wasm::I64Const(0))));
                self.instruction(int_cc(IntCC::SignedLessThan, ty));
                self.sink().select();
                self.give_back(kind, local);
            }
            Smin => self.min_max(args, IntCC::SignedLessThan)?,
            Smax => self.min_max(args, IntCC::SignedGreaterThan)?,
            Umin => self.min_max(args, IntCC::UnsignedLessThan)?,
            Umax => self.min_max(args, IntCC::UnsignedGreaterThan)?,
            Sdiv | Srem | Udiv | Urem => {
                for &arg in args {
                    self.push_extended(arg, matches!(op, Sdiv | Srem))?;
                }
                if op == Sdiv && is_narrow(ty) {
                    return Err("a division of narrow integers".into());
                }
                self.instruction(operation(op, ty)?);
            }
            Umulhi | Smulhi if wide => {
                let [a, b] = self.operands(args, false)?;
                self.high_product(a, b, op == Smulhi);
                self.give_back(ValType::I64, a);
                self.give_back(ValType::I64, b);
            }
            Umulhi | Smulhi => {
                for &arg in args {
                    self.push_extended(arg, op == Smulhi)?;
                    self.extend_to_i64(op == Smulhi);
                }
                let bits = i64::from(ty.bits());
                self.sink().i64_mul().i64_const(bits);
                self.sink().i64_shr_u().i32_wrap_i64();
            }
            Ishl | Ushr | Sshr | Rotl | Rotr => {
                if matches!(op, Rotl | Rotr) && is_narrow(ty) {
                    return Err("a rotation of a narrow integer".into());
                }
                match op {
                    Ushr | Sshr => self.push_extended(args[0], op == Sshr)?,
                    _ => self.push(args[0])?,
                }
                self.push(args[1])?;
                match (wide, self.ty(args[1])) {
                    (true, I64) => {}
                    (true, _) => self.instruction(Wasm::I64ExtendI32U),
                    (false, I64) => self.instruction(Wasm::I32WrapI64),
                    _ => {}
                }
                if is_narrow(ty) {
                    self.sink().i32_const(ty.bits() as i32 - 1).i32_and();
                }
                self.instruction(operation(op, ty)?);
            }
            Select | SelectSpectreGuard => {
                self.push(args[1])?;
                self.push(args[2])?;
                self.push_condition(args[0], false)?;
                self.sink().select();
            }
            Bitselect if matches!(ty, I8 | I16 | I32 | I64) => {
                // The bits of the second where the first has ones: ((x ^ y) & c) ^ y.
                let kind = val_type(ty)?;
                let other = self.borrow(kind);
                self.push(args[2])?;
                self.sink().local_set(other);
                self.push(args[1])?;
                self.sink().local_get(other);
                self.instruction(operation(Bxor, ty)?);
                self.push(args[0])?;
                self.instruction(operation(Band, ty)?);
                self.sink().local_get(other);
                self.instruction(operation(Bxor, ty)?);
                self.give_back(kind, other);
            }
            Bmask => {
                // All ones for anything but zero.
                self.push_condition(args[0], false)?;
                self.sink().i32_eqz().i32_const(1).i32_sub();
                if wide {
                    self.sink().i64_extend_i32_s();
                }
            }
            Uextend | Sextend => {
                self.push_extended(args[0], op == Sextend)?;
                if wide {
                    self.extend_to_i64(op == Sextend);
                }
            }
            Ireduce => self.push_i32(args[0])?,
            FcvtFromSint | FcvtFromUint | FcvtToSint | FcvtToUint | FcvtToSintSat
            | FcvtToUintSat => {
                use wasm_encoder::Instruction::*;
                if is_narrow(ty) {
                    return Err(format!("no WebAssembly for {op} of {ty}"));
                }
                self.push_extended(args[0], op == FcvtFromSint)?;
                let pair = match (op, self.ty(args[0])) {
                    (FcvtFromSint, I64) => (F32ConvertI64S, F64ConvertI64S),
                    (FcvtFromUint, I64) => (F32ConvertI64U, F64ConvertI64U),
                    (FcvtFromSint, I8 | I16 | I32) => (F32ConvertI32S, F64ConvertI32S),
                    (FcvtFromUint, I8 | I16 | I32) => (F32ConvertI32U, F64ConvertI32U),
                    (FcvtToSint, F32) => (I32TruncF32S, I64TruncF32S),
                    (FcvtToSint, F64) => (I32TruncF64S, I64TruncF64S),
                    (FcvtToUint, F32) => (I32TruncF32U, I64TruncF32U),
                    (FcvtToUint, F64) => (I32TruncF64U, I64TruncF64U),
                    (FcvtToSintSat, F32) => (I32TruncSatF32S, I64TruncSatF32S),
                    (FcvtToSintSat, F64) => (I32TruncSatF64S, I64TruncSatF64S),
                    (FcvtToUintSat, F32) => (I32TruncSatF32U, I64TruncSatF32U),
                    (FcvtToUintSat, F64) => (I32TruncSatF64U, I64TruncSatF64U),
                    _ => return Err(format!("no WebAssembly for {op} of {ty}")),
                };
                self.instruction(by_width(ty, pair));
            }
            Bitcast => {
                self.push(args[0])?;
                self.instruction(match (self.ty(args[0]), ty) {
                    (from, to) if from == to => return Ok(()),
                    (I32, F32) => Wasm::F32ReinterpretI32,
                    (F32, I32) => Wasm::I32ReinterpretF32,
                    (I64, F64) => Wasm::F64ReinterpretI64,
                    (F64, I64) => Wasm::I64ReinterpretF64,
                    (from, to) => return Err(format!("no WebAssembly bitcast {from} to {to}")),
                });
            }
            _ => {
                let instruction = operation(op, ty)?;
                for &arg in args {
                    self.push(arg)?;
                }
                if matches!(op, BandNot | BorNot | BxorNot) {
                    self.not(ty)?;
                }
                self.instruction(instruction);
            }
        }
        Ok(())
    }

    fn not(&mut self, ty: Type) -> Result<(), String> {
        self.instruction(by_width(ty, (Wasm::I32Const(-1), Wasm::I64Const(-1))));
        self.instruction(operation(Opcode::Bxor, ty)?);
        Ok(())
    }

    fn finish_address(&mut self, ty: Type) {
        if ty == types::I64 {
            self.sink().i64_extend_i32_u();
        }
    }

    // Reserve all locals before pushing either operand, including the result for overflow checks.
    fn operands<const N: usize>(
        &mut self,
        args: &[Value],
        signed: bool,
    ) -> Result<[u32; N], String> {
        let kind = val_type(self.ty(args[0]))?;
        let locals = std::array::from_fn(|_| self.borrow(kind));
        for (&arg, local) in args.iter().zip(locals) {
            self.push_extended(arg, signed)?;
            self.sink().local_set(local);
        }
        Ok(locals)
    }

    fn min_max(&mut self, args: &[Value], cond: IntCC) -> Result<(), String> {
        let ty = self.ty(args[0]);
        let kind = val_type(ty)?;
        let [a, b] = self.operands(args, cond != cond.unsigned())?;
        self.sink().local_get(a).local_get(b);
        self.sink().local_get(a).local_get(b);
        self.instruction(int_cc(cond, ty));
        self.sink().select();
        self.give_back(kind, a);
        self.give_back(kind, b);
        Ok(())
    }

    fn compare(&mut self, cond: IntCC, args: &[Value]) -> Result<(), String> {
        let ty = self.ty(args[0]);
        if cond == IntCC::Equal && self.is_zero(args[1]) {
            self.push_extended(args[0], false)?;
            self.instruction(by_width(ty, (Wasm::I32Eqz, Wasm::I64Eqz)));
            return Ok(());
        }
        for &arg in args {
            self.push_extended(arg, cond != cond.unsigned())?;
        }
        self.instruction(int_cc(cond, ty));
        Ok(())
    }

    fn compare_floats(&mut self, cond: FloatCC, args: &[Value]) -> Result<(), String> {
        let ty = self.ty(args[0]);
        // An unordered relation is the opposite of an ordered one.
        let (test, invert) = match float_cc(cond, ty) {
            Some(test) => (test, false),
            None => match float_cc(cond.complement(), ty) {
                Some(test) => (test, true),
                None => return self.compare_order(cond, args),
            },
        };
        self.push(args[0])?;
        self.push(args[1])?;
        self.instruction(test);
        if invert {
            self.sink().i32_eqz();
        }
        Ok(())
    }

    /// The comparisons that ask whether either number is NaN.
    fn compare_order(&mut self, cond: FloatCC, args: &[Value]) -> Result<(), String> {
        use FloatCC::*;
        let ty = self.ty(args[0]);
        let kind = val_type(ty)?;
        let [a, b] = self.operands(args, false)?;
        // Ordered: both equal themselves. Ordered and not equal: less or greater.
        let (tests, combine) = match cond {
            Ordered | Unordered => ([(a, a, Equal), (b, b, Equal)], Wasm::I32And),
            OrderedNotEqual | UnorderedOrEqual => {
                ([(a, b, LessThan), (a, b, GreaterThan)], Wasm::I32Or)
            }
            _ => return Err(format!("no WebAssembly comparison for {cond}")),
        };
        for (x, y, test) in tests {
            self.sink().local_get(x).local_get(y);
            self.instruction(float_cc(test, ty).ok_or("missing floating comparison")?);
        }
        self.instruction(combine);
        if matches!(cond, Unordered | UnorderedOrEqual) {
            self.sink().i32_eqz();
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

impl Body {
    /// The final function body, including locals. All indices that are
    /// assigned at link time have five zero bytes. An external call uses the
    /// same indirect form as it does in a running module.
    pub fn relocatable(
        self,
        symbols: &[String],
        function: impl Fn(FuncId) -> String,
    ) -> (Vec<u8>, Vec<String>) {
        let (mut bytes, hints) = self.encode(self.code.clone());
        let prefix = bytes.len() - self.code.len();
        let signature = |s: &Signature| format!("{:?}->{:?}", s.0, s.1).replace(' ', "");
        let mut names = vec![format!("signature:{}", signature(&self.signature))];
        for &(offset, patch) in &self.patches {
            let at = prefix + offset;
            match patch {
                Patch::Binding(index, wide) => names.push(format!(
                    "{at}:{}:{}",
                    if wide { "i64" } else { "i32" },
                    symbols[index as usize]
                )),
                Patch::Stack(low) => names.push(format!(
                    "{at}:i32:stack:{}",
                    if low { "low" } else { "pointer" }
                )),
                Patch::Address(id) => names.push(format!("{at}:i32:{}", function(id))),
                Patch::Type(kind) => {
                    names.push(format!("{at}:type:{}", signature(&self.types[kind])))
                }
                Patch::Call(id, kind) => {
                    bytes[at] = 0x41;
                    bytes[at + 6] = 0x11;
                    names.push(format!("{}:i32:{}", at + 1, function(id)));
                    names.push(format!("{}:type:{}", at + 7, signature(&self.types[kind])));
                }
            }
        }
        names.extend(
            hints
                .iter()
                .map(|h| format!("hint:{}:{}", h.branch_func_offset, h.branch_hint_value)),
        );
        (bytes, names)
    }
}
