//! One verified function per instruction. Return every result, including overflow flags,
//! so that the writer cannot omit an unused calculation.
use crate::body;
use cranelift_codegen::ir::{
    AbiParam, ExtFuncData, ExternalName, Function, InstBuilder, InstructionData, JumpTableData,
    MemFlagsData,
    Opcode::*,
    StackSlotData, StackSlotKind, TrapCode, Type, UserExternalName, Value,
    condcodes::{FloatCC, IntCC},
    types::{F32, F64, I8, I16, I32, I64},
};
use cranelift_codegen::{settings, verify_function};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use std::fmt::Write;
use wasm_encoder::{Encode, Instruction};

const INTS: [Type; 4] = [I8, I16, I32, I64];
const TYPES: [Type; 6] = [I8, I16, I32, I64, F32, F64];

struct Snapshot(std::str::Lines<'static>);

impl Snapshot {
    fn case<const N: usize, R>(
        &mut self,
        params: [Type; N],
        build: impl FnOnce(&mut FunctionBuilder, [Value; N]) -> R,
    ) {
        let mut func = Function::new();
        func.signature.params.extend(params.map(AbiParam::new));
        let mut context = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut func, &mut context);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let args = b.block_params(entry).try_into().unwrap();
        build(&mut b, args);

        let inst = b.func.layout.last_inst(entry).unwrap();
        let data = b.func.dfg.insts[inst];
        let op = data.opcode();
        let results = b.inst_results(inst).to_vec();
        if !op.is_terminator() {
            for &value in &results {
                let ty = b.func.dfg.value_type(value);
                b.func.signature.returns.push(AbiParam::new(ty));
            }
            b.ins().return_(&results);
        }
        b.seal_all_blocks();
        b.finalize();
        let flags = settings::Flags::new(settings::builder());
        verify_function(&func, &flags).unwrap_or_else(|e| panic!("{}\n{e}", func.display()));

        let mut line = op.to_string();
        match data {
            InstructionData::IntCompare { cond, .. } => write!(line, " {cond}").unwrap(),
            InstructionData::FloatCompare { cond, .. } => write!(line, " {cond}").unwrap(),
            _ => {}
        }
        for ty in params {
            write!(line, " {ty}").unwrap();
        }
        for result in results {
            write!(line, " -> {}", func.dfg.value_type(result)).unwrap();
        }
        let code = match body::translate(&func) {
            Ok(body) => encoded(
                &body,
                matches!(op, StackAddr | GetStackPointer | Call | CallIndirect),
            ),
            Err(error) => error,
        };
        write!(line, "  {code}").unwrap();
        assert_eq!(self.0.next(), Some(line.as_str()), "{}", func.display());
    }
}

// Include the local declarations. In functions with a frame the stack pointer cell's
// address changes between runs. Keep all three references visible in the snapshot.
fn encoded(body: &body::Body, frame: bool) -> String {
    let (bytes, _) = body.encode(body.code.clone());
    let mut code = String::new();
    let mut cell = Vec::new();
    if frame {
        Instruction::I32Const(crate::stack::pointer_cell() as i32).encode(&mut cell);
    }
    let mut rest = bytes.as_slice();
    while !rest.is_empty() {
        if !cell.is_empty() && rest.starts_with(&cell) {
            code.push_str("[cell]");
            rest = &rest[cell.len()..];
        } else {
            write!(code, "{:02x}", rest[0]).unwrap();
            rest = &rest[1..];
        }
    }
    if frame {
        assert_eq!(code.matches("[cell]").count(), 3);
    }
    code
}

#[test]
fn instructions() {
    let mut s = Snapshot(include_str!("instructions.snap").lines());
    for ty in INTS {
        s.case([], |b, []| b.ins().iconst(ty, 123));
        for op in [Bnot, Ineg, Iabs, Clz, Ctz, Popcnt] {
            s.case([ty], |b, [x]| b.ins().Unary(op, ty, x).0);
        }
        for op in [
            Iadd,
            Isub,
            Imul,
            Band,
            Bor,
            Bxor,
            BandNot,
            BorNot,
            BxorNot,
            Smin,
            Smax,
            Umin,
            Umax,
            Sdiv,
            Srem,
            Udiv,
            Urem,
            Smulhi,
            Umulhi,
            SaddOverflow,
            UaddOverflow,
            SsubOverflow,
            UsubOverflow,
            SmulOverflow,
            UmulOverflow,
        ] {
            s.case([ty, ty], |b, [x, y]| b.ins().Binary(op, ty, x, y).0);
        }
        s.case([ty; 3], |b, [c, x, y]| b.ins().bitselect(c, x, y));
        for &cc in IntCC::all() {
            s.case([ty, ty], |b, [x, y]| b.ins().icmp(cc, x, y));
        }
        s.case([ty], |b, [x]| b.ins().icmp_imm(IntCC::Equal, x, 0));
        for other in INTS {
            for op in [Ishl, Ushr, Sshr, Rotl, Rotr] {
                s.case([ty, other], |b, [x, y]| b.ins().Binary(op, ty, x, y).0);
            }
            s.case([ty], |b, [x]| b.ins().bmask(other, x));
            if ty.bits() < other.bits() {
                s.case([ty], |b, [x]| b.ins().uextend(other, x));
                s.case([ty], |b, [x]| b.ins().sextend(other, x));
                s.case([other], |b, [x]| b.ins().ireduce(ty, x));
            }
        }
        for result in TYPES {
            for op in [Select, SelectSpectreGuard] {
                s.case([ty, result, result], |b, [c, x, y]| {
                    b.ins().Ternary(op, result, c, x, y).0
                });
            }
        }
    }

    s.case([], |b, []| b.ins().f32const(1.25f32));
    s.case([], |b, []| b.ins().f64const(-2.5f64));
    s.case([F32], |b, [x]| b.ins().fpromote(F64, x));
    s.case([F64], |b, [x]| b.ins().fdemote(F32, x));
    for ty in [F32, F64] {
        for op in [Fadd, Fsub, Fmul, Fdiv, Fmin, Fmax, Fcopysign] {
            s.case([ty, ty], |b, [x, y]| b.ins().Binary(op, ty, x, y).0);
        }
        for op in [Fneg, Fabs, Sqrt, Ceil, Floor, Trunc, Nearest] {
            s.case([ty], |b, [x]| b.ins().Unary(op, ty, x).0);
        }
        for &cc in FloatCC::all() {
            s.case([ty, ty], |b, [x, y]| b.ins().fcmp(cc, x, y));
        }
        for int in INTS {
            s.case([int], |b, [x]| b.ins().fcvt_from_sint(ty, x));
            s.case([int], |b, [x]| b.ins().fcvt_from_uint(ty, x));
            for op in [FcvtToSint, FcvtToUint, FcvtToSintSat, FcvtToUintSat] {
                s.case([ty], |b, [x]| b.ins().Unary(op, int, x).0);
            }
        }
    }
    for from in TYPES {
        for to in TYPES {
            if from.bits() == to.bits() {
                s.case([from], |b, [x]| b.ins().bitcast(to, MemFlagsData::new(), x));
            }
        }
    }
    memory(&mut s);
    control(&mut s);
    assert_eq!(s.0.next(), None);
}

fn memory(s: &mut Snapshot) {
    let flags = MemFlagsData::new();
    for addr in [I32, I64] {
        for ty in TYPES {
            s.case([addr], |b, [p]| b.ins().load(ty, flags, p, 12));
            s.case([ty, addr], |b, [x, p]| b.ins().store(flags, x, p, -4));
        }
        for ty in [I16, I32, I64] {
            s.case([addr], |b, [p]| b.ins().uload8(ty, flags, p, 1));
            s.case([addr], |b, [p]| b.ins().sload8(ty, flags, p, 1));
            s.case([ty, addr], |b, [x, p]| b.ins().istore8(flags, x, p, 1));
        }
        for ty in [I32, I64] {
            s.case([addr], |b, [p]| b.ins().uload16(ty, flags, p, 2));
            s.case([addr], |b, [p]| b.ins().sload16(ty, flags, p, 2));
            s.case([ty, addr], |b, [x, p]| b.ins().istore16(flags, x, p, 2));
        }
        s.case([addr], |b, [p]| b.ins().uload32(flags, p, 4));
        s.case([addr], |b, [p]| b.ins().sload32(flags, p, 4));
        s.case([I64, addr], |b, [x, p]| b.ins().istore32(flags, x, p, 4));
        s.case([], |b, []| b.ins().get_stack_pointer(addr));
        s.case([], |b, []| {
            let slot =
                b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
            b.ins().stack_addr(addr, slot, 4)
        });
    }
}

fn callee(b: &mut FunctionBuilder, ty: Type) -> cranelift_codegen::ir::FuncRef {
    let mut sig = b.func.signature.clone();
    sig.params = vec![AbiParam::new(ty)];
    sig.returns.push(AbiParam::new(ty));
    let signature = b.import_signature(sig);
    let name = b
        .func
        .declare_imported_user_function(UserExternalName::new(0, 1));
    b.import_function(ExtFuncData {
        name: ExternalName::User(name),
        signature,
        colocated: false,
        patchable: false,
    })
}

fn control(s: &mut Snapshot) {
    let trap = TrapCode::unwrap_user(1);
    s.case([], |b, []| b.ins().nop());
    s.case([], |b, []| b.ins().trap(trap));
    for ty in INTS {
        s.case([ty], |b, [x]| b.ins().trapz(x, trap));
        s.case([ty], |b, [x]| b.ins().trapnz(x, trap));
        s.case([ty], |b, [x]| {
            let yes = b.create_block();
            let no = b.create_block();
            b.ins().brif(x, yes, &[], no, &[]);
            b.switch_to_block(yes);
            b.ins().return_(&[]);
            b.switch_to_block(no);
            b.ins().trap(trap);
        });
    }
    s.case([I32], |b, [x]| {
        let yes = b.create_block();
        let no = b.create_block();
        let default = b.func.dfg.block_call(no, &[]);
        let target = b.func.dfg.block_call(yes, &[]);
        let table = b.create_jump_table(JumpTableData::new(default, &[target]));
        b.ins().br_table(x, table);
        b.switch_to_block(yes);
        b.ins().return_(&[]);
        b.switch_to_block(no);
        b.ins().trap(trap);
    });
    for addr in [I32, I64] {
        s.case([], |b, []| {
            let f = callee(b, I32);
            b.ins().func_addr(addr, f)
        });
    }
    for ty in TYPES {
        s.case([ty], |b, [x]| {
            b.func.signature.returns.push(AbiParam::new(ty));
            b.ins().return_(&[x])
        });
        s.case([ty], |b, [x]| {
            let target = b.create_block();
            b.append_block_param(target, ty);
            b.ins().jump(target, &[x.into()]);
            b.switch_to_block(target);
            b.func.signature.returns.push(AbiParam::new(ty));
            let result = b.block_params(target)[0];
            b.ins().return_(&[result]);
        });
        s.case([ty], |b, [x]| {
            let f = callee(b, ty);
            b.ins().call(f, &[x])
        });
        for addr in [I32, I64] {
            s.case([addr, ty], |b, [p, x]| {
                let f = callee(b, ty);
                let sig = b.func.dfg.ext_funcs[f].signature;
                b.ins().call_indirect(sig, p, &[x])
            });
        }
    }
}
