//! Unit tests extracted from the former monolithic `lib.rs`.

use super::*;
use calcvba_bundle::{
    BundleImport, ExportToken, ProcedureKind, ProjectMemberKind, StringCompareMode,
};
use calcvba_hal::HostPolicy;
use calcvba_hal::adapters::null::NullHostServices;
use calcvba_ir::{
    CalcBlock, CalcClass, CalcClassField, CalcGlobal, CalcInst, CalcLocal, CalcParamInfo, ClassId,
    GlobalId, ImportId, LocalId, ObjClass, RecordLayoutId, TempId, verify_program,
};

/// Run `code` with the US formats its expected texts are in, whatever the
/// computer's own are.
fn in_us_format<T>(code: impl FnOnce() -> T) -> T {
    use calcvba_runtime::regional::{RegionalSettings, with_settings};
    with_settings(RegionalSettings::en_us(), code)
}

#[test]
fn stale_typed_address_cannot_execute_after_its_image_is_freed() {
    let program = CalcProgram {
        funcs: vec![CalcFunc {
            lines: Default::default(),
            name: "Answer".into(),
            kind: ProcedureKind::Function,
            locals: vec![CalcLocal {
                name: "Answer".into(),
                ty: CalcTy::Long,
                array_element: None,
                param: None,
                escaped: false,
            }],
            temps: vec![],
            param_count: 0,
            return_local: Some(LocalId(0)),
            entry: BlockId(0),
            blocks: vec![CalcBlock {
                id: BlockId(0),
                fault_target: None,
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::I32(42)),
                }],
                terminator: CalcTerminator::Return,
            }],
        }],
        unit_name: "TypedOwner".into(),
        ..CalcProgram::empty()
    };
    let first = JitEngine.compile_image(&[&program]).unwrap();
    let handle = first.bind_typed::<(), i32>(FuncId(0)).unwrap();
    assert_eq!(handle.invoke(&first, (), 100), Ok(42));
    drop(first);
    let replacement = JitEngine.compile_image(&[&program]).unwrap();
    assert_eq!(handle.invoke(&replacement, (), 100), Err(5));
    assert_eq!(
        replacement
            .bind_typed::<(), i32>(FuncId(0))
            .unwrap()
            .invoke(&replacement, (), 100),
        Ok(42)
    );
}

fn straight_line_program() -> CalcProgram {
    let n = LocalId(0);
    let t0 = TempId(0);
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(n),
                value: CalcOperand::Const(CalcConst::I32(10)),
            },
            CalcInst::Arith {
                dst: CalcPlace::Temp(t0),
                op: ArithOp::Add,
                lhs: CalcOperand::Use(CalcPlace::Local(n)),
                rhs: CalcOperand::Const(CalcConst::I32(5)),
                mode: long,
            },
            CalcInst::Arith {
                dst: CalcPlace::Local(n),
                op: ArithOp::Mul,
                lhs: CalcOperand::Use(CalcPlace::Temp(t0)),
                rhs: CalcOperand::Const(CalcConst::I32(2)),
                mode: long,
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let fault = CalcBlock {
        id: BlockId(1),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::FaultDispatch {
            resume: BlockId(0),
            resume_next: BlockId(2),
        },
    };
    let exit = CalcBlock {
        id: BlockId(2),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![CalcLocal {
            name: "n".to_string(),
            ty: CalcTy::Long,
            array_element: None,
            param: None,
            escaped: false,
        }],
        temps: vec![CalcTy::Long],
        param_count: 0,
        return_local: None,
        blocks: vec![entry, fault, exit],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "g".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn byte_arithmetic_program() -> CalcProgram {
    let byte = NumericMode::Checked(NumericCoerceTarget::Byte);
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Coerce {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::I32(10)),
                target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Byte),
            },
            CalcInst::Arith {
                dst: CalcPlace::Temp(TempId(0)),
                op: ArithOp::Add,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::I32(5)),
                mode: byte,
            },
            CalcInst::Arith {
                dst: CalcPlace::Local(LocalId(0)),
                op: ArithOp::Mul,
                lhs: CalcOperand::temp(TempId(0)),
                rhs: CalcOperand::Const(CalcConst::I32(2)),
                mode: byte,
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("n", CalcTy::Byte, None)],
        temps: vec![CalcTy::Byte],
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn byte_constant_arithmetic_program() -> CalcProgram {
    let byte = NumericMode::Checked(NumericCoerceTarget::Byte);
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![CalcInst::Arith {
            dst: CalcPlace::Local(LocalId(0)),
            op: ArithOp::Sub,
            lhs: CalcOperand::Const(CalcConst::I32(300)),
            rhs: CalcOperand::Const(CalcConst::I32(100)),
            mode: byte,
        }],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("n", CalcTy::Byte, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn double_arithmetic_program() -> CalcProgram {
    let double = NumericMode::Checked(NumericCoerceTarget::Double);
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::F64(1.25f64.to_bits())),
            },
            CalcInst::Arith {
                dst: CalcPlace::Temp(TempId(0)),
                op: ArithOp::Add,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::F64(2.5f64.to_bits())),
                mode: double,
            },
            CalcInst::Arith {
                dst: CalcPlace::Local(LocalId(0)),
                op: ArithOp::Mul,
                lhs: CalcOperand::temp(TempId(0)),
                rhs: CalcOperand::Const(CalcConst::F64(2.0f64.to_bits())),
                mode: double,
            },
            CalcInst::Arith {
                dst: CalcPlace::Local(LocalId(0)),
                op: ArithOp::Sub,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::F64(1.0f64.to_bits())),
                mode: double,
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("d", CalcTy::Double, None)],
        temps: vec![CalcTy::Double],
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn double_div_pow_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::F64(9.0f64.to_bits())),
            },
            CalcInst::Div {
                dst: CalcPlace::Global(GlobalId(0)),
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::F64(2.0f64.to_bits())),
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::F64(3.0f64.to_bits())),
            },
            CalcInst::Pow {
                dst: CalcPlace::Global(GlobalId(1)),
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::F64(4.0f64.to_bits())),
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("d", CalcTy::Double, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![
            CalcGlobal {
                name: "g_div".to_string(),
                ty: CalcTy::Double,
                array_element: None,
            },
            CalcGlobal {
                name: "g_pow".to_string(),
                ty: CalcTy::Double,
                array_element: None,
            },
        ],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn scalar_negation_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::I32(7)),
            },
            CalcInst::Neg {
                dst: CalcPlace::Global(GlobalId(0)),
                src: CalcOperand::local(LocalId(0)),
                mode: NumericMode::Checked(NumericCoerceTarget::Long),
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(1)),
                value: CalcOperand::Const(CalcConst::I64(10)),
            },
            CalcInst::Neg {
                dst: CalcPlace::Global(GlobalId(1)),
                src: CalcOperand::local(LocalId(1)),
                mode: NumericMode::Checked(NumericCoerceTarget::LongLong),
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(2)),
                value: CalcOperand::Const(CalcConst::Currency(1234)),
            },
            CalcInst::Neg {
                dst: CalcPlace::Global(GlobalId(2)),
                src: CalcOperand::local(LocalId(2)),
                mode: NumericMode::Checked(NumericCoerceTarget::Currency),
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(3)),
                value: CalcOperand::Const(CalcConst::F32(1.25f32.to_bits())),
            },
            CalcInst::Neg {
                dst: CalcPlace::Global(GlobalId(3)),
                src: CalcOperand::local(LocalId(3)),
                mode: NumericMode::Checked(NumericCoerceTarget::Single),
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(4)),
                value: CalcOperand::Const(CalcConst::F64(2.5f64.to_bits())),
            },
            CalcInst::Neg {
                dst: CalcPlace::Global(GlobalId(4)),
                src: CalcOperand::local(LocalId(4)),
                mode: NumericMode::Checked(NumericCoerceTarget::Double),
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("l", CalcTy::Long, None),
            local("ll", CalcTy::LongLong, None),
            local("c", CalcTy::Currency, None),
            local("s", CalcTy::Single, None),
            local("d", CalcTy::Double, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![
            CalcGlobal {
                name: "g_l".to_string(),
                ty: CalcTy::Long,
                array_element: None,
            },
            CalcGlobal {
                name: "g_ll".to_string(),
                ty: CalcTy::LongLong,
                array_element: None,
            },
            CalcGlobal {
                name: "g_c".to_string(),
                ty: CalcTy::Currency,
                array_element: None,
            },
            CalcGlobal {
                name: "g_s".to_string(),
                ty: CalcTy::Single,
                array_element: None,
            },
            CalcGlobal {
                name: "g_d".to_string(),
                ty: CalcTy::Double,
                array_element: None,
            },
        ],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn integer_div_rem_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::I32(17)),
            },
            CalcInst::Arith {
                dst: CalcPlace::Global(GlobalId(0)),
                op: ArithOp::IntDiv,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::I32(5)),
                mode: NumericMode::Checked(NumericCoerceTarget::Long),
            },
            CalcInst::Arith {
                dst: CalcPlace::Global(GlobalId(1)),
                op: ArithOp::Mod,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::I32(5)),
                mode: NumericMode::Checked(NumericCoerceTarget::Long),
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(1)),
                value: CalcOperand::Const(CalcConst::I64(5_000_000_017)),
            },
            CalcInst::Arith {
                dst: CalcPlace::Global(GlobalId(2)),
                op: ArithOp::IntDiv,
                lhs: CalcOperand::local(LocalId(1)),
                rhs: CalcOperand::Const(CalcConst::I64(5)),
                mode: NumericMode::Checked(NumericCoerceTarget::LongLong),
            },
            CalcInst::Arith {
                dst: CalcPlace::Global(GlobalId(3)),
                op: ArithOp::Mod,
                lhs: CalcOperand::local(LocalId(1)),
                rhs: CalcOperand::Const(CalcConst::I64(5)),
                mode: NumericMode::Checked(NumericCoerceTarget::LongLong),
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("l", CalcTy::Long, None),
            local("ll", CalcTy::LongLong, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![
            CalcGlobal {
                name: "g_l_div".to_string(),
                ty: CalcTy::Long,
                array_element: None,
            },
            CalcGlobal {
                name: "g_l_rem".to_string(),
                ty: CalcTy::Long,
                array_element: None,
            },
            CalcGlobal {
                name: "g_ll_div".to_string(),
                ty: CalcTy::LongLong,
                array_element: None,
            },
            CalcGlobal {
                name: "g_ll_rem".to_string(),
                ty: CalcTy::LongLong,
                array_element: None,
            },
        ],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_widening_double_arithmetic_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::F64(1.25f64.to_bits())),
            },
            CalcInst::Arith {
                dst: CalcPlace::Temp(TempId(0)),
                op: ArithOp::Add,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::F64(2.5f64.to_bits())),
                mode: NumericMode::Widening,
            },
            CalcInst::Coerce {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::temp(TempId(0)),
                target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Double),
            },
            CalcInst::Arith {
                dst: CalcPlace::Temp(TempId(0)),
                op: ArithOp::Mul,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::F64(2.0f64.to_bits())),
                mode: NumericMode::Widening,
            },
            CalcInst::Coerce {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::temp(TempId(0)),
                target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Double),
            },
            CalcInst::Arith {
                dst: CalcPlace::Temp(TempId(0)),
                op: ArithOp::Sub,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::F64(1.0f64.to_bits())),
                mode: NumericMode::Widening,
            },
            CalcInst::Coerce {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::temp(TempId(0)),
                target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Double),
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("d", CalcTy::Double, None)],
        temps: vec![CalcTy::Variant],
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_assignment_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::Empty),
            },
            CalcInst::Assign {
                dst: CalcPlace::Global(GlobalId(0)),
                value: CalcOperand::local(LocalId(0)),
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("v", CalcTy::Variant, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "g".to_string(),
            ty: CalcTy::Variant,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_box_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![CalcInst::Box {
            dst: CalcPlace::Global(GlobalId(0)),
            src: CalcOperand::Const(CalcConst::I16(42)),
            from: CalcTy::Integer,
        }],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "g".to_string(),
            ty: CalcTy::Variant,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_unbox_long_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Box {
                dst: CalcPlace::Temp(TempId(0)),
                src: CalcOperand::Const(CalcConst::I32(42)),
                from: CalcTy::Long,
            },
            CalcInst::Unbox {
                dst: CalcPlace::Global(GlobalId(0)),
                src: CalcOperand::temp(TempId(0)),
                to: CalcTy::Long,
                checked: true,
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: vec![CalcTy::Variant],
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "g".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_unbox_type_mismatch_program() -> CalcProgram {
    let mut program = variant_unbox_long_program();
    if let CalcInst::Box { src, from, .. } = &mut program.funcs[0].blocks[0].instrs[0] {
        *src = CalcOperand::Const(CalcConst::I16(42));
        *from = CalcTy::Integer;
    }
    program
}

fn variant_logical_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::Null),
            },
            CalcInst::Logical {
                dst: CalcPlace::Temp(TempId(0)),
                op: LogicalOp::And,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::Bool(false)),
            },
            CalcInst::Not {
                dst: CalcPlace::Global(GlobalId(0)),
                src: CalcOperand::temp(TempId(0)),
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("v", CalcTy::Variant, None)],
        temps: vec![CalcTy::Variant],
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "g".to_string(),
            ty: CalcTy::Variant,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_truthy_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::Null),
            },
            CalcInst::Truthy {
                dst: CalcPlace::Temp(TempId(0)),
                src: CalcOperand::local(LocalId(0)),
            },
        ],
        fault_target: Some(BlockId(3)),
        terminator: CalcTerminator::Branch {
            cond: CalcOperand::temp(TempId(0)),
            then_blk: BlockId(1),
            else_blk: BlockId(2),
        },
    };
    let then_blk = CalcBlock {
        id: BlockId(1),
        instrs: vec![CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(0)),
            value: CalcOperand::Const(CalcConst::I32(1)),
        }],
        fault_target: Some(BlockId(3)),
        terminator: CalcTerminator::Return,
    };
    let else_blk = CalcBlock {
        id: BlockId(2),
        instrs: vec![CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(0)),
            value: CalcOperand::Const(CalcConst::I32(2)),
        }],
        fault_target: Some(BlockId(3)),
        terminator: CalcTerminator::Return,
    };
    let fault = CalcBlock {
        id: BlockId(3),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::FaultDispatch {
            resume: BlockId(0),
            resume_next: BlockId(4),
        },
    };
    let exit = CalcBlock {
        id: BlockId(4),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("v", CalcTy::Variant, None)],
        temps: vec![CalcTy::Bool],
        param_count: 0,
        return_local: None,
        blocks: vec![entry, then_blk, else_blk, fault, exit],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "g".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_compare_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::Null),
            },
            CalcInst::Compare {
                coercion: calcvba_bundle::ComparisonCoercion::Strict,
                dst: CalcPlace::Global(GlobalId(0)),
                op: CmpOp::Eq,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::I32(1)),
                mode: StringCompareMode::Binary,
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("v", CalcTy::Variant, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "g".to_string(),
            ty: CalcTy::Variant,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_changed_program() -> CalcProgram {
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Box {
                dst: CalcPlace::Temp(TempId(0)),
                src: CalcOperand::Const(CalcConst::I32(1)),
                from: CalcTy::Long,
            },
            CalcInst::Box {
                dst: CalcPlace::Temp(TempId(1)),
                src: CalcOperand::Const(CalcConst::I32(2)),
                from: CalcTy::Long,
            },
            CalcInst::VariantChanged {
                dst: CalcPlace::Global(GlobalId(0)),
                current: CalcOperand::temp(TempId(0)),
                original: CalcOperand::temp(TempId(1)),
            },
            CalcInst::VariantChanged {
                dst: CalcPlace::Global(GlobalId(1)),
                current: CalcOperand::temp(TempId(0)),
                original: CalcOperand::temp(TempId(0)),
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: vec![CalcTy::Variant, CalcTy::Variant],
        param_count: 0,
        return_local: None,
        blocks: vec![
            entry,
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![
            CalcGlobal {
                name: "g_changed".to_string(),
                ty: CalcTy::Bool,
                array_element: None,
            },
            CalcGlobal {
                name: "g_same".to_string(),
                ty: CalcTy::Bool,
                array_element: None,
            },
        ],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn paramarray_no_alias_call_program() -> CalcProgram {
    let packed_array_ty = CalcTy::Array(Box::new(CalcTy::Variant), ArrayShape::Dynamic);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: vec![packed_array_ty.clone()],
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::ArrayLiteral {
                        dst: CalcPlace::Temp(TempId(0)),
                        values: vec![
                            CalcOperand::Const(CalcConst::I32(10)),
                            CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                            CalcOperand::Const(CalcConst::Bool(true)),
                        ],
                        aliases: vec![None, None, None],
                        lower_bound: 0,
                    },
                    CalcInst::CallProc {
                        dst: None,
                        proc: FuncId(1),
                        args: vec![CalcArg::ByVal(CalcOperand::temp(TempId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    let store_items = CalcFunc {
        lines: Default::default(),
        name: "StoreItems".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "items",
            packed_array_ty.clone(),
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: true,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Global(GlobalId(0)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, store_items],
        globals: vec![CalcGlobal {
            name: "stored".to_string(),
            ty: packed_array_ty,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn paramarray_scalar_arg_decline_program() -> CalcProgram {
    let mut program = paramarray_no_alias_call_program();
    program.funcs[0].temps.clear();
    program.funcs[0].blocks[0].instrs = vec![CalcInst::CallProc {
        dst: None,
        proc: FuncId(1),
        args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(10)))],
    }];
    program
}

fn paramarray_bounds_call_program(values: Vec<CalcOperand>) -> CalcProgram {
    let packed_array_ty = CalcTy::Array(Box::new(CalcTy::Variant), ArrayShape::Dynamic);
    let aliases = vec![None; values.len()];
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: vec![packed_array_ty.clone()],
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::ArrayLiteral {
                        dst: CalcPlace::Temp(TempId(0)),
                        values,
                        aliases,
                        lower_bound: 0,
                    },
                    CalcInst::CallProc {
                        dst: None,
                        proc: FuncId(1),
                        args: vec![CalcArg::ByVal(CalcOperand::temp(TempId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    let inspect_items = CalcFunc {
        lines: Default::default(),
        name: "InspectItems".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "items",
            packed_array_ty,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: true,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Bound {
                        dst: CalcPlace::Global(GlobalId(0)),
                        which: BoundWhich::Lower,
                        array: CalcOperand::local(LocalId(0)),
                        dimension: None,
                    },
                    CalcInst::Bound {
                        dst: CalcPlace::Global(GlobalId(1)),
                        which: BoundWhich::Upper,
                        array: CalcOperand::local(LocalId(0)),
                        dimension: None,
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, inspect_items],
        globals: vec![
            CalcGlobal {
                name: "lower".to_string(),
                ty: CalcTy::Long,
                array_element: None,
            },
            CalcGlobal {
                name: "upper".to_string(),
                ty: CalcTy::Long,
                array_element: None,
            },
        ],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_array_bounds_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("items", CalcTy::Variant, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::ArrayLiteral {
                        dst: CalcPlace::Local(LocalId(0)),
                        values: vec![
                            CalcOperand::Const(CalcConst::I32(10)),
                            CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                            CalcOperand::Const(CalcConst::Bool(true)),
                        ],
                        aliases: vec![None, None, None],
                        lower_bound: 0,
                    },
                    CalcInst::Bound {
                        dst: CalcPlace::Global(GlobalId(0)),
                        which: BoundWhich::Lower,
                        array: CalcOperand::local(LocalId(0)),
                        dimension: None,
                    },
                    CalcInst::Bound {
                        dst: CalcPlace::Global(GlobalId(1)),
                        which: BoundWhich::Upper,
                        array: CalcOperand::local(LocalId(0)),
                        dimension: None,
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![
            CalcGlobal {
                name: "lower".to_string(),
                ty: CalcTy::Long,
                array_element: None,
            },
            CalcGlobal {
                name: "upper".to_string(),
                ty: CalcTy::Long,
                array_element: None,
            },
        ],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn fixed_variant_array_store_load_program() -> CalcProgram {
    let array_ty = CalcTy::Array(Box::new(CalcTy::Variant), ArrayShape::Fixed { rank: 1 });
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("items", array_ty, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::ArrayRedim {
                        explicit_element: false,
                        dst: CalcPlace::Local(LocalId(0)),
                        upper_bounds: vec![CalcOperand::Const(CalcConst::I32(2))],
                        lower_bounds: Vec::new(),
                        element: ArrayElementType::Variant,
                        preserve: false,
                        fixed: true,
                    },
                    CalcInst::ArraySet {
                        array: CalcPlace::Local(LocalId(0)),
                        indices: vec![CalcOperand::Const(CalcConst::I32(0))],
                        value: CalcOperand::Const(CalcConst::I16(5)),
                    },
                    CalcInst::ArraySet {
                        array: CalcPlace::Local(LocalId(0)),
                        indices: vec![CalcOperand::Const(CalcConst::I32(1))],
                        value: CalcOperand::Const(CalcConst::I16(7)),
                    },
                    CalcInst::ArrayGet {
                        dst: CalcPlace::Global(GlobalId(0)),
                        array: CalcOperand::local(LocalId(0)),
                        indices: vec![CalcOperand::Const(CalcConst::I32(1))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "g".to_string(),
            ty: CalcTy::Variant,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn variant_bound_non_array_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("items", CalcTy::Variant, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Bound {
                    dst: CalcPlace::Global(GlobalId(0)),
                    which: BoundWhich::Upper,
                    array: CalcOperand::local(LocalId(0)),
                    dimension: None,
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "upper".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn dynamic_variant_array_bound_unallocated_program() -> CalcProgram {
    let array_ty = CalcTy::Array(Box::new(CalcTy::Variant), ArrayShape::Dynamic);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("items", array_ty, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Bound {
                    dst: CalcPlace::Global(GlobalId(0)),
                    which: BoundWhich::Upper,
                    array: CalcOperand::local(LocalId(0)),
                    dimension: None,
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        globals: vec![CalcGlobal {
            name: "upper".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

#[test]
fn jit_erl_seats_numeric_line_and_err_number_write() {
    let err_number = LocalId(0);
    let erl = LocalId(1);
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::SetErrorHandler(ErrorHandler::ResumeNext),
            CalcInst::SetLineNumber { line: 10 },
            CalcInst::Arith {
                dst: CalcPlace::Local(err_number),
                op: ArithOp::IntDiv,
                lhs: CalcOperand::Const(CalcConst::I32(1)),
                rhs: CalcOperand::Const(CalcConst::I32(0)),
                mode: NumericMode::Checked(NumericCoerceTarget::Long),
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Jump(BlockId(2)),
    };
    let fault = CalcBlock {
        id: BlockId(1),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::FaultDispatch {
            resume: BlockId(0),
            resume_next: BlockId(2),
        },
    };
    let exit = CalcBlock {
        id: BlockId(2),
        instrs: vec![
            CalcInst::ErrFieldGet {
                dst: CalcPlace::Local(err_number),
                field: ErrField::Number,
            },
            CalcInst::ErlGet {
                dst: CalcPlace::Local(erl),
            },
        ],
        fault_target: None,
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            CalcLocal {
                name: "errNumber".to_string(),
                ty: CalcTy::Long,
                array_element: None,
                param: None,
                escaped: false,
            },
            CalcLocal {
                name: "erl".to_string(),
                ty: CalcTy::Long,
                array_element: None,
                param: None,
                escaped: false,
            },
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![entry, fault, exit],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![main],
        globals: Vec::new(),
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };
    assert_eq!(verify_program(&program), Ok(()));
    let compiled = JitEngine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.err.number, 11);
    assert_eq!(
        outcome.values.first().and_then(Variant::as_i32),
        Some(11),
        "division-by-zero Err.Number"
    );
    assert_eq!(
        outcome.values.get(1).and_then(Variant::as_i32),
        Some(10),
        "Erl seats the active numeric line"
    );
}

#[test]
fn jit_compiles_and_runs_straight_line_long_arithmetic() {
    let program = straight_line_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(30));
}

#[test]
fn jit_compiles_and_runs_direct_byte_arithmetic() {
    let program = byte_arithmetic_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_u8), Some(30));
}

#[test]
fn jit_byte_arithmetic_narrows_result_after_operation() {
    let program = byte_constant_arithmetic_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_u8), Some(200));
}

#[test]
fn jit_lowers_direct_double_arithmetic() {
    let program = double_arithmetic_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_f64), Some(6.5));
}

#[test]
fn jit_lowers_direct_double_division_and_power() {
    let program = double_div_pow_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_f64), Some(4.5));
    assert_eq!(outcome.values.get(1).and_then(Variant::as_f64), Some(81.0));
}

#[test]
fn jit_lowers_direct_scalar_negation() {
    let program = scalar_negation_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(-7));
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i64), Some(-10));
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(Variant::as_currency_scaled_i64),
        Some(-1234)
    );
    assert_eq!(outcome.values.get(3).and_then(Variant::as_f32), Some(-1.25));
    assert_eq!(outcome.values.get(4).and_then(Variant::as_f64), Some(-2.5));
}

#[test]
fn jit_lowers_direct_integer_division_remainder() {
    let program = integer_div_rem_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(3));
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(2));
    assert_eq!(
        outcome.values.get(2).and_then(Variant::as_i64),
        Some(1_000_000_003)
    );
    assert_eq!(outcome.values.get(3).and_then(Variant::as_i64), Some(2));
}

#[test]
fn jit_lowers_variant_widening_double_arithmetic() {
    let program = variant_widening_double_arithmetic_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_f64), Some(6.5));
}

#[test]
fn jit_lowers_variant_assignment_to_slot() {
    let program = variant_assignment_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    let empty = Variant::empty();
    assert_eq!(outcome.values.first(), Some(&empty));
    assert_eq!(outcome.values.get(1), Some(&empty));
}

#[test]
fn jit_lowers_box_to_variant_slot() {
    let program = variant_box_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i16), Some(42));
}

#[test]
fn jit_lowers_checked_unbox_to_typed_slot() {
    let program = variant_unbox_long_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(42));
}

#[test]
fn jit_checked_unbox_type_mismatch_seats_error_13() {
    let program = variant_unbox_type_mismatch_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 13);
    assert_eq!(outcome.err.description, "Type mismatch");
}

#[test]
fn jit_lowers_variant_logical_and_not_to_slot() {
    let program = variant_logical_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(
        outcome.values.first().and_then(Variant::as_bool),
        Some(true)
    );
}

#[test]
fn jit_lowers_variant_truthy_to_bool_slot() {
    let program = variant_truthy_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(2));
}

#[test]
fn jit_lowers_variant_compare_to_slot() {
    let program = variant_compare_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(
        outcome.values.first().map(Variant::vtype),
        Some(VarType::Null)
    );
}

#[test]
fn jit_lowers_variant_changed_to_bool_slot() {
    let program = variant_changed_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(
        outcome.values.first().and_then(Variant::as_bool),
        Some(true)
    );
    assert_eq!(
        outcome.values.get(1).and_then(Variant::as_bool),
        Some(false)
    );
}

#[test]
fn jit_lowers_no_alias_paramarray_pack_and_static_call_copy_in() {
    let program = paramarray_no_alias_call_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    let stored = outcome.values.first().expect("stored ParamArray global");
    let (bounds, len) = stored
        .safearray_bounds_len()
        .expect("ParamArray should be stored as a Variant SAFEARRAY");
    assert_eq!(bounds, vec![SafeArrayBound { count: 3, lower: 0 }]);
    assert_eq!(len, 3);
    assert_eq!(
        stored.safearray_element(0).transpose().expect("element 0"),
        Some(Variant::from_i32(10))
    );
    assert_eq!(
        stored
            .safearray_element(1)
            .transpose()
            .expect("element 1")
            .and_then(|value| value.as_bstr().map(|text| text.as_str().to_owned())),
        Some("alpha".to_string())
    );
    assert_eq!(
        stored
            .safearray_element(2)
            .transpose()
            .expect("element 2")
            .and_then(|value| value.as_bool()),
        Some(true)
    );
}

#[test]
fn jit_declines_paramarray_without_packed_array_carrier() {
    let program = paramarray_scalar_arg_decline_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let err = match engine.compile_image(&[&program]) {
        Ok(_) => panic!("compile should decline"),
        Err(err) => err,
    };
    assert!(
        err.unsupported_message()
            .is_some_and(|message| message.contains("packed dynamic Variant-array carrier")),
        "{err:?}"
    );
}

#[test]
fn a_procedure_is_lowered_by_its_first_call() {
    let mut program = paramarray_no_alias_call_program();
    let mut unused = program.funcs[1].clone();
    unused.name = "Unused".into();
    program.funcs.push(unused);
    assert_eq!(verify_program(&program), Ok(()));
    let compiled = JitEngine.compile_image(&[&program]).expect("compile");
    assert_eq!(compiled.code.unlowered(0), [0, 1, 2]);
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(compiled.code.unlowered(0), [2]);
}

/// A floating expression never refuses, so a procedure with one waits too, and so does the first
/// one here, whose variables are all numbers and which may need no frame.
#[test]
fn a_procedure_with_a_floating_expression_waits() {
    let mut program = straight_line_program();
    let mut uncalled = program.funcs[0].clone();
    uncalled.name = "Uncalled".into();
    uncalled.locals = vec![
        local("d", CalcTy::Double, None),
        local("v", CalcTy::Variant, None),
    ];
    uncalled.temps = Vec::new();
    let d = CalcPlace::Local(LocalId(0));
    uncalled.blocks[0].instrs = vec![CalcInst::Real {
        dst: d,
        to: NumericCoerceTarget::Double,
        quiet: false,
        steps: vec![RealStep::LoadDouble, RealStep::LoadDouble, RealStep::Add],
        operands: vec![CalcOperand::Use(d), CalcOperand::Use(d)],
        failed: None,
    }];
    // The same when the error is raised after the store.
    let mut late = uncalled.clone();
    late.name = "Late".into();
    late.temps = vec![CalcTy::Long];
    let number = CalcPlace::Temp(TempId(0));
    let CalcInst::Real { failed, .. } = &mut late.blocks[0].instrs[0] else {
        unreachable!()
    };
    *failed = Some(number);
    late.blocks[0].instrs.push(CalcInst::RaiseNumber {
        number: CalcOperand::Use(number),
    });
    program.funcs.extend([uncalled, late]);
    assert_eq!(verify_program(&program), Ok(()));
    let compiled = JitEngine.compile_image(&[&program]).expect("compile");
    assert_eq!(compiled.code.unlowered(0), [0, 1, 2]);
}

#[test]
fn event_bodies_wait_but_a_bad_owner_destination_is_refused_at_preparation() {
    let owner = CalcOperand::local(LocalId(0));
    let dst = CalcPlace::Local(LocalId(1));
    let mut program = unsupported_project_object_instruction_program(CalcInst::WithEventsSet {
        dst,
        owner: owner.clone(),
        binding: 0,
        value: CalcOperand::Const(CalcConst::Nothing),
    });
    program.funcs[0].blocks[0].instrs.extend([
        CalcInst::WithEventsGet {
            dst,
            owner: owner.clone(),
            binding: 0,
        },
        CalcInst::RaiseEvent {
            source: owner,
            event: 1,
            args: vec![
                CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(1))),
                CalcArg::ByRef(CalcPlace::Local(LocalId(3))),
                CalcArg::Omitted,
            ],
        },
    ]);
    calcvba_ir::analysis::apply_escape_analysis(&mut program.funcs[0]);
    assert_eq!(verify_program(&program), Ok(()));
    {
        let image = JitEngine.compile_image(&[&program]).unwrap();
        assert_eq!(image.code.unlowered(0), [0]);
    }
    program.funcs[0].locals[1].ty = CalcTy::Long;
    let error = JitEngine
        .compile_image(&[&program])
        .err()
        .expect("bad owner");
    assert!(
        error
            .unsupported_message()
            .is_some_and(|m| m.contains("Variant-backed carrier")),
        "{error:?}"
    );
}

#[test]
fn local_and_linked_calls_wait_after_a_numeric_variant_argument_is_checked() {
    let mut program = direct_one_i32_function_program();
    let value = CalcPlace::Temp(TempId(0));
    program.funcs[0].temps.push(CalcTy::Variant);
    let args = vec![CalcArg::ByVal(CalcOperand::Use(value))];
    let dst = Some(CalcPlace::Global(GlobalId(0)));
    program.funcs[0].blocks[0].instrs = vec![
        CalcInst::Box {
            dst: value,
            src: CalcOperand::Const(CalcConst::I32(41)),
            from: CalcTy::Long,
        },
        CalcInst::CallProc {
            dst,
            proc: FuncId(1),
            args: args.clone(),
        },
        CalcInst::CallExtern {
            dst,
            import: ImportId(0),
            args,
        },
    ];
    let token = ExportToken::ModuleFunc {
        module: "Numbers".into(),
        member: "AddOne".into(),
        kind: ProjectMemberKind::Method,
    };
    let library = CalcProgram {
        unit_name: "Library".into(),
        funcs: vec![program.funcs[1].clone()],
        exports: vec![calcvba_bundle::BundleExport {
            token: token.clone(),
            target: ExportTarget::Proc(0),
        }],
        ..CalcProgram::empty()
    };
    program.imports.push(BundleImport {
        unit: library.unit_name.clone(),
        token,
    });
    assert_eq!(verify_program(&program), Ok(()));
    let image = JitEngine.compile_image(&[&library, &program]).unwrap();
    assert!(image.code.unlowered(1).contains(&0));
    let host = NullHostServices::new(HostPolicy::default());
    let result = image.run(&host).unwrap();
    assert_eq!(result.values[0].as_i32(), Some(42));
    let error = JitEngine
        .compile_image(&[&program])
        .err()
        .expect("missing library");
    assert!(
        error
            .unsupported_message()
            .is_some_and(|m| m.contains("could not resolve unit")),
        "{error:?}"
    );
}

#[test]
fn a_variant_for_a_long_argument_or_negation_is_checked_before_deferring() {
    let temp = CalcPlace::Temp(TempId(0));
    let dst = CalcPlace::Global(GlobalId(0));
    let call = CalcInst::CallProc {
        dst: Some(dst),
        proc: FuncId(1),
        args: vec![CalcArg::ByVal(CalcOperand::Use(temp))],
    };
    let negate = CalcInst::Neg {
        dst,
        src: CalcOperand::Use(temp),
        mode: NumericMode::Checked(NumericCoerceTarget::Long),
    };
    for (instruction, expected) in [(call, 42), (negate, -41)] {
        let mut program = direct_one_i32_function_program();
        let main = &mut program.funcs[0];
        main.temps.push(CalcTy::Variant);
        main.locals.push(local("v", CalcTy::Variant, None));
        // Reading a Variant variable leaves the temporary's type unknown.
        main.blocks[0].instrs = vec![
            CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::I32(41)),
                from: CalcTy::Long,
            },
            CalcInst::Assign {
                dst: temp,
                value: CalcOperand::local(LocalId(0)),
            },
            instruction,
        ];
        assert_eq!(verify_program(&program), Ok(()));
        assert_eq!(
            crate::plan::Plan::refine(&program, &program.funcs[0]).ty(0),
            None
        );
        {
            let image = JitEngine.compile_image(&[&program]).unwrap();
            assert!(image.code.unlowered(0).contains(&0));
            let host = NullHostServices::new(HostPolicy::default());
            let result = image.run(&host).unwrap();
            assert!(!result.raised, "{:?}", result.err);
            assert_eq!(result.values[0].as_i32(), Some(expected));
        }

        // A known LongLong cannot be read through the Long lane.
        program.funcs[0]
            .locals
            .push(local("wide", CalcTy::LongLong, None));
        program.funcs[0].blocks[0].instrs[1] = CalcInst::Box {
            dst: temp,
            src: CalcOperand::local(LocalId(1)),
            from: CalcTy::LongLong,
        };
        assert_eq!(verify_program(&program), Ok(()));
        assert_eq!(
            crate::plan::Plan::refine(&program, &program.funcs[0]).ty(0),
            Some(&CalcTy::LongLong)
        );
        let error = JitEngine
            .compile_image(&[&program])
            .err()
            .expect("incompatible lane");
        assert!(
            error
                .unsupported_message()
                .is_some_and(|m| m.contains("Long/Byte/Integer/Bool")),
            "{error:?}"
        );
    }
}

#[test]
fn a_variant_compared_with_a_boolean_waits_unless_refined_to_longlong() {
    let mut program = straight_line_program();
    let temp = CalcPlace::Temp(TempId(0));
    let func = &mut program.funcs[0];
    func.temps[0] = CalcTy::Variant;
    func.locals.push(local("flag", CalcTy::Bool, None));
    func.blocks[0].instrs = vec![
        CalcInst::Box {
            dst: temp,
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Long,
        },
        CalcInst::Neg {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Use(temp),
            mode: NumericMode::Checked(NumericCoerceTarget::Long),
        },
        CalcInst::Compare {
            dst: CalcPlace::Local(LocalId(1)),
            op: CmpOp::Eq,
            lhs: CalcOperand::Use(temp),
            rhs: CalcOperand::local(LocalId(1)),
            mode: StringCompareMode::Binary,
            coercion: calcvba_bundle::ComparisonCoercion::Numeric,
        },
    ];
    assert_eq!(verify_program(&program), Ok(()));
    {
        let image = JitEngine.compile_image(&[&program]).unwrap();
        assert_eq!(image.code.unlowered(0), [0]);
    }
    let func = &mut program.funcs[0];
    func.locals[0].ty = CalcTy::LongLong;
    func.blocks[0].instrs.remove(1);
    func.blocks[0].instrs[0] = CalcInst::Box {
        dst: temp,
        src: CalcOperand::local(LocalId(0)),
        from: CalcTy::LongLong,
    };
    let error = JitEngine
        .compile_image(&[&program])
        .err()
        .expect("incompatible comparison");
    assert!(
        error
            .unsupported_message()
            .is_some_and(|m| m.contains("LongLong/Long/Byte/Integer")),
        "{error:?}"
    );
}

/// A large procedure runs quick code, then optimized code made on another thread, and its
/// answers are the same.
#[cfg(not(target_family = "wasm"))] // No quick code without threads.
#[test]
fn a_large_procedure_is_optimized_after_its_second_call() {
    let mut program = straight_line_program();
    let body = &mut program.funcs[0].blocks[0].instrs;
    let (first, mut steps) = (body[0].clone(), body[1..].to_vec());
    // n = (n + 5) * 2, then back to a small number: 300 times.
    steps.push(CalcInst::Arith {
        dst: CalcPlace::Local(LocalId(0)),
        op: ArithOp::Mod,
        lhs: CalcOperand::Use(CalcPlace::Local(LocalId(0))),
        rhs: CalcOperand::Const(CalcConst::I32(1009)),
        mode: NumericMode::Checked(NumericCoerceTarget::Long),
    });
    *body = std::iter::once(first)
        .chain(steps.iter().cycle().take(900).cloned())
        .collect();
    body.push(CalcInst::Assign {
        dst: CalcPlace::Global(GlobalId(0)),
        value: CalcOperand::Use(CalcPlace::Local(LocalId(0))),
    });
    let expected = (0..300).fold(10, |n, _| (n + 5) * 2 % 1009);
    let compiled = JitEngine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    assert_eq!(compiled.code.is_optimized(0, 0), None);
    for optimized in [false, false, true, true] {
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(outcome.values[0].as_i32(), Some(expected));
        assert_eq!(compiled.code.is_optimized(0, 0), Some(optimized));
        compiled.code.wait_for_optimized();
    }
}

/// A thread with little stack left runs the optimized code from the first call.
#[cfg(not(target_family = "wasm"))] // No quick code without threads.
#[test]
fn a_large_procedure_without_room_for_its_quick_code_is_optimized_at_once() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            let mut program = straight_line_program();
            let body = &mut program.funcs[0].blocks[0].instrs;
            *body = body.iter().cycle().take(900).cloned().collect();
            let compiled = JitEngine.compile_image(&[&program]).expect("compile");
            compiled.code.entry(0, 0).expect("quick code");
            assert_eq!(compiled.code.is_optimized(0, 0), Some(false));
            // The thread may get a larger stack than it asks for, one that another left.
            compiled.code.set_quick_frame(0, 0, u32::MAX);
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{:?}", outcome.err);
            assert_eq!(compiled.code.is_optimized(0, 0), Some(true));
        })
        .expect("a thread")
        .join()
        .expect("the run");
}

/// An image can go while a thread still optimizes one of its procedures.
#[cfg(not(target_family = "wasm"))] // No quick code without threads.
#[test]
fn an_image_can_go_while_its_code_is_optimized() {
    drop(image_being_optimized());
}

/// It can go with the thread that kept it, too. Windows ends that thread under a lock which the
/// optimizing thread needs to begin and to end.
#[cfg(not(target_family = "wasm"))] // No quick code without threads.
#[test]
fn a_thread_can_end_with_an_image_whose_code_is_optimized() {
    use std::cell::RefCell;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    thread_local!(static KEPT: RefCell<Option<Box<dyn std::any::Any>>> = const { RefCell::new(None) });
    let (running, ended) = channel::<()>();
    let thread = std::thread::spawn(move || {
        KEPT.with(|kept| *kept.borrow_mut() = Some(Box::new(image_being_optimized())));
        drop(running);
    });
    assert_eq!(ended.recv(), Err(std::sync::mpsc::RecvError));
    let (joined, waits) = channel::<()>();
    std::thread::spawn(move || {
        thread.join().expect("the thread");
        drop(joined);
    });
    let limit = std::time::Duration::from_secs(60);
    assert_eq!(
        waits.recv_timeout(limit),
        Err(RecvTimeoutError::Disconnected)
    );
}

#[cfg(not(target_family = "wasm"))]
fn image_being_optimized() -> impl Sized + 'static {
    let mut program = straight_line_program();
    let body = &mut program.funcs[0].blocks[0].instrs;
    *body = body.iter().cycle().take(900).cloned().collect();
    let program: &'static CalcProgram = Box::leak(Box::new(program));
    let compiled = JitEngine.compile_image(&[program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    for _ in 0..2 {
        compiled.run(&host).expect("run");
    }
    assert_eq!(compiled.code.is_optimized(0, 0), Some(false));
    compiled
}

#[test]
fn a_procedure_whose_code_cannot_be_made_says_why_at_every_call() {
    let program = paramarray_no_alias_call_program();
    let compiled = JitEngine.compile_image(&[&program]).expect("compile");
    compiled.code.share_number(0, 1, 0);
    compiled.code.entry(0, 0).expect("the first of the two");
    let said = || match compiled.code.entry(0, 1) {
        Ok(_) => panic!("two procedures with one number"),
        Err(error) => error.to_string(),
    };
    let first = said();
    assert!(first.contains("Duplicate"), "{first}");
    assert_eq!(said(), first);
}

/// Hand-made shapes the lowering refuses for a limit or for another instruction's sake: nobody
/// calls the procedure, and preparation reports it all the same.
#[test]
fn an_uncalled_procedure_is_admitted_only_when_it_lowers() {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let record = CalcPlace::Temp(TempId(0));
    let one = || CalcOperand::Const(CalcConst::I32(1));
    let half = || CalcOperand::Const(CalcConst::F64(0.5f64.to_bits()));
    let shapes = [
        (
            "record field number",
            "index",
            vec![CalcTy::Variant],
            vec![CalcInst::RecordSet {
                record,
                index: i32::MAX as usize + 1,
                value: one(),
            }],
        ),
        (
            "record array field number",
            "index",
            vec![CalcTy::Variant],
            vec![CalcInst::RecordArraySet {
                record,
                index: i32::MAX as usize + 1,
                indices: vec![one()],
                value: one(),
            }],
        ),
        (
            "arithmetic into a reference",
            "is not Long",
            vec![CalcTy::Long],
            vec![
                CalcInst::MakeRef {
                    dst: record,
                    base: calcvba_ir::CalcAddrBase::Place(CalcPlace::Local(LocalId(0))),
                    path: Vec::new(),
                },
                CalcInst::ReleaseRef { src: record },
                CalcInst::Arith {
                    dst: record,
                    op: ArithOp::Add,
                    lhs: one(),
                    rhs: one(),
                    mode: long,
                },
            ],
        ),
        (
            "a whole-number operator on two Doubles into a Double",
            "checked Double add/sub/mul",
            vec![CalcTy::Double],
            vec![CalcInst::Arith {
                dst: record,
                op: ArithOp::Mod,
                lhs: half(),
                rhs: half(),
                mode: NumericMode::Widening,
            }],
        ),
        (
            "bound of a temporary that only holds a Double",
            "Variant array carrier",
            vec![CalcTy::Variant, CalcTy::Long],
            vec![
                CalcInst::Arith {
                    dst: record,
                    op: ArithOp::Add,
                    lhs: half(),
                    rhs: half(),
                    mode: NumericMode::Widening,
                },
                CalcInst::Bound {
                    dst: CalcPlace::Temp(TempId(1)),
                    which: BoundWhich::Upper,
                    array: CalcOperand::Use(record),
                    dimension: None,
                },
            ],
        ),
    ];
    for (name, says, temps, instrs) in shapes {
        let mut program = straight_line_program();
        let mut uncalled = program.funcs[0].clone();
        uncalled.name = "Uncalled".into();
        uncalled.locals.push(local("v", CalcTy::Variant, None));
        uncalled.temps = temps;
        uncalled.blocks[0].instrs = instrs;
        uncalled.locals[0].escaped = calcvba_ir::analysis::escape_facts(&uncalled).locals[0];
        program.funcs.push(uncalled);
        assert_eq!(verify_program(&program), Ok(()), "{name}");
        match JitEngine.compile_image(&[&program]) {
            Ok(_) => panic!("{name}: admitted"),
            Err(error) => assert!(error.to_string().contains(says), "{name}: {error}"),
        }
    }
}

#[test]
fn a_refused_procedure_nobody_calls_still_refuses_the_image() {
    let mut program = straight_line_program();
    let refused = paramarray_scalar_arg_decline_program();
    let first = program.funcs.len();
    for mut func in refused.funcs {
        func.name = format!("Uncalled{}", func.name);
        for inst in func.blocks.iter_mut().flat_map(|block| &mut block.instrs) {
            if let CalcInst::CallProc { proc, .. } = inst {
                proc.0 += first;
            }
        }
        program.funcs.push(func);
    }
    program.globals.extend(refused.globals);
    let error = match JitEngine.compile_image(&[&program]) {
        Ok(_) => panic!("compile should decline"),
        Err(error) => error,
    };
    assert!(
        error
            .unsupported_message()
            .is_some_and(|message| message.contains("packed dynamic Variant-array carrier")),
        "{error:?}"
    );
}

#[test]
fn declines_name_every_refused_procedure_and_its_statement() {
    let mut program = paramarray_scalar_arg_decline_program();
    program.funcs[0].lines.module = "Module1".into();
    program.funcs[0].lines.blocks = vec![7];
    // A second procedure with the same body: the first refusal does not hide it.
    let mut again = program.funcs[0].clone();
    again.name = "Again".into();
    program.funcs.push(again);

    let declines = JitEngine.declines(&[&program]).unwrap();
    let names: Vec<_> = declines
        .iter()
        .map(|decline| decline.procedure.clone().unwrap())
        .collect();
    assert_eq!(
        names,
        [program.funcs[0].name.clone(), "Again".into()],
        "{declines:?}"
    );
    for decline in &declines {
        assert_eq!(decline.construct.as_deref(), Some("CallProc"));
        let at = decline.location.as_ref().expect("a statement");
        assert_eq!((at.module.as_str(), at.line), ("Module1", 7));
        assert!(
            decline
                .reason
                .contains("packed dynamic Variant-array carrier"),
            "{decline:?}"
        );
    }

    let accepted = straight_line_program();
    assert_eq!(JitEngine.declines(&[&accepted]).unwrap(), []);
}

#[test]
fn jit_lowers_paramarray_bounds_after_static_call_copy_in() {
    let program = paramarray_bounds_call_program(vec![
        CalcOperand::Const(CalcConst::I32(10)),
        CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        CalcOperand::Const(CalcConst::Bool(true)),
    ]);
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(0));
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(2));
}

#[test]
fn jit_lowers_empty_paramarray_bounds_after_static_call_copy_in() {
    let program = paramarray_bounds_call_program(Vec::new());
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(0));
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(-1));
}

#[test]
fn jit_lowers_variant_array_bounds() {
    let program = variant_array_bounds_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(0));
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(2));
}

#[test]
fn jit_lowers_fixed_variant_array_redim_get_set() {
    let program = fixed_variant_array_store_load_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.first().and_then(Variant::as_i16), Some(7));
}

#[test]
fn jit_variant_bound_non_array_raises_type_mismatch() {
    let program = variant_bound_non_array_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 13);
    assert_eq!(outcome.err.description, "Type mismatch");
}

#[test]
fn jit_dynamic_variant_array_bound_unallocated_raises_subscript_error() {
    let program = dynamic_variant_array_bound_unallocated_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 9);
    assert_eq!(outcome.err.description, "Subscript out of range");
}

#[test]
fn jit_direct_byte_arithmetic_overflow_seats_error_6() {
    let mut program = byte_arithmetic_program();
    if let CalcInst::Coerce { src, .. } = &mut program.funcs[0].blocks[0].instrs[0] {
        *src = CalcOperand::Const(CalcConst::I32(255));
    }
    program.funcs[0].blocks[0].instrs.truncate(2);
    if let CalcInst::Arith { dst, rhs, .. } = &mut program.funcs[0].blocks[0].instrs[1] {
        *dst = CalcPlace::Local(LocalId(0));
        *rhs = CalcOperand::Const(CalcConst::I32(1));
    }
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 6);
}

#[test]
fn jit_overflow_raises_through_rt_abi_shim() {
    let mut program = straight_line_program();
    if let CalcInst::Assign { value, .. } = &mut program.funcs[0].blocks[0].instrs[0] {
        *value = CalcOperand::Const(CalcConst::I32(i32::MAX));
    }
    if let CalcInst::Arith { rhs, .. } = &mut program.funcs[0].blocks[0].instrs[1] {
        *rhs = CalcOperand::Const(CalcConst::I32(1));
    }
    program.funcs[0].blocks[0].instrs.truncate(2);
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 6);
}

#[test]
fn jit_initializer_fault_status_is_observed() {
    let mut program = straight_line_program();
    program.global_initializer = Some(FuncId(0));
    program.entry = None;
    if let CalcInst::Assign { value, .. } = &mut program.funcs[0].blocks[0].instrs[0] {
        *value = CalcOperand::Const(CalcConst::I32(i32::MAX));
    }
    if let CalcInst::Arith { rhs, .. } = &mut program.funcs[0].blocks[0].instrs[1] {
        *rhs = CalcOperand::Const(CalcConst::I32(1));
    }
    program.funcs[0].blocks[0].instrs.truncate(2);
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 6);
}

#[test]
fn jit_call_helper_raises_error_28_at_stack_budget() {
    unsafe extern "C" fn unreachable_entry(_run: *mut JitRun, _state: *mut RawExecState) -> i32 {
        panic!("frame-depth guard must fire before invoking the callee")
    }

    let program = straight_line_program();
    let mut functions: Vec<JitEntryFn> = vec![unreachable_entry];
    let mut globals = Vec::new();
    let mut globals_table = vec![&mut globals as *mut Vec<Variant>];
    let program_images = [JitProgramImage {
        index: 0,
        code: std::ptr::null(),
        program: &program,
        functions: functions.as_mut_ptr(),
        function_count: functions.len(),
    }];
    let mut run = JitRun {
        globals: globals_table.as_mut_ptr(),
        global_count: globals_table.len(),
        frames: Vec::new(),
        explicit_refs: Vec::new(),
        for_each: Default::default(),
        as_new_slots: Default::default(),
        param_array_aliases: Default::default(),
        next_collection_instance_id: i32::MIN + 1,
        programs: program_images.as_ptr(),
        program_count: program_images.len(),
        current: Default::default(),
        spare: Vec::new(),
        parked: Vec::new(),
    };
    let mut frame = new_jit_frame(&program, 0, &program.funcs[0]).expect("frame");
    frame.stack_used = calcvba_rt_abi::stack_budget::STACK_BUDGET;
    run.push_frame(frame);
    let host = NullHostServices::new(HostPolicy::default());
    let mut exec = ExecState::new(&host);
    exec.programs = vec![build_loaded(&program).expect("loaded")];
    let state = exec_state_as_raw(&mut exec);

    // SAFETY: `run` and `exec` are owned test locals; `state` was derived from
    // the unique live `exec`, and the zero-argument call permits a null args pointer.
    let status = unsafe { rt_jit_call_proc_i32(&mut run, state, 0, 0, std::ptr::null(), -1, -1) };
    assert_eq!(status, ST_FAULT);
    assert_eq!(exec.err_engine.err.number, 28);
    assert_eq!(exec.err_engine.err.description, "Out of stack space");
}

#[test]
fn jit_compiled_static_call_raises_error_28_at_stack_budget() {
    let program = static_call_frame_guard_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let mut exec = ExecState::new(&host);
    exec.programs = vec![build_loaded(&program).expect("loaded")];
    let mut globals_table = vec![&mut exec.programs[0].globals as *mut Vec<Variant>];
    let program_images = [JitProgramImage {
        index: 0,
        code: (&raw const compiled.code).cast(),
        program: &program,
        functions: compiled.code.table(0),
        function_count: program.funcs.len(),
    }];
    let mut run = JitRun {
        globals: globals_table.as_mut_ptr(),
        global_count: globals_table.len(),
        frames: Vec::new(),
        explicit_refs: Vec::new(),
        for_each: Default::default(),
        as_new_slots: Default::default(),
        param_array_aliases: Default::default(),
        next_collection_instance_id: i32::MIN + 1,
        programs: program_images.as_ptr(),
        program_count: program_images.len(),
        current: Default::default(),
        spare: Vec::new(),
        parked: Vec::new(),
    };
    let mut frame = new_jit_frame(&program, 0, &program.funcs[0]).expect("frame");
    frame.stack_used = calcvba_rt_abi::stack_budget::STACK_BUDGET;
    run.push_frame(frame);
    let state = exec_state_as_raw(&mut exec);
    let entry = compiled.code.entry(0, 0).expect("entry");

    // SAFETY: the entry pointer was compiled for `JitEntryFn`; owned `run` and
    // the uniquely borrowed execution state remain live for the synchronous call.
    let status = unsafe { entry(&mut run, state) };
    assert_eq!(status, ST_FAULT);
    assert_eq!(exec.err_engine.err.number, 28);
    assert_eq!(exec.err_engine.err.description, "Out of stack space");
    assert_eq!(exec.programs[0].globals[0].as_i32(), Some(0));
}

#[test]
fn jit_direct_one_i32_function_call_copies_return() {
    let program = direct_one_i32_function_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(42));
}

#[test]
fn jit_direct_ignored_noarg_function_call_preserves_side_effect() {
    let program = direct_ignored_noarg_function_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(17));
}

#[test]
fn jit_direct_ignored_one_i32_function_call_preserves_side_effect() {
    let program = direct_ignored_one_i32_function_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(42));
}

#[test]
fn jit_direct_one_i32_byref_sub_call_mutates_caller() {
    let program = direct_one_i32_byref_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(42));
}

#[test]
fn jit_direct_one_i32_byref_function_call_mutates_and_copies_return() {
    let program = direct_one_i32_byref_function_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(41));
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
}

#[test]
fn jit_direct_ignored_one_i32_byref_function_call_mutates_caller() {
    let program = direct_ignored_one_i32_byref_function_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(42));
}

#[test]
fn jit_direct_descriptor_string_byval_sub_call_preserves_side_effect() {
    let program = direct_descriptor_string_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(
        outcome
            .values
            .first()
            .and_then(|value| value.as_bstr().map(|text| text.as_str().to_owned())),
        Some("alpha".to_string())
    );
}

#[test]
fn jit_direct_two_i32_sub_call_preserves_side_effect() {
    let program = direct_two_i32_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(42));
}

#[test]
fn jit_direct_two_i32_function_call_copies_return() {
    let program = direct_two_i32_function_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(42));
}

#[test]
fn jit_direct_ignored_two_i32_function_call_preserves_side_effect() {
    let program = direct_ignored_two_i32_function_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(42));
}

fn static_call_frame_guard_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProc {
                    dst: None,
                    proc: FuncId(1),
                    args: Vec::new(),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    let callee = CalcFunc {
        lines: Default::default(),
        name: "ShouldNotRun".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Global(GlobalId(0)),
                    value: CalcOperand::Const(CalcConst::I32(99)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(1),
                },
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, callee],
        globals: vec![CalcGlobal {
            name: "ran".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn direct_one_i32_function_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProc {
                    dst: Some(CalcPlace::Global(GlobalId(0))),
                    proc: FuncId(1),
                    args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(41)))],
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let callee = CalcFunc {
        lines: Default::default(),
        name: "AddOne".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "x",
                CalcTy::Long,
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("AddOne", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Arith {
                    dst: CalcPlace::Local(LocalId(1)),
                    op: ArithOp::Add,
                    lhs: CalcOperand::local(LocalId(0)),
                    rhs: CalcOperand::Const(CalcConst::I32(1)),
                    mode: long,
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, callee],
        globals: vec![CalcGlobal {
            name: "result".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn direct_ignored_noarg_function_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProc {
                    dst: None,
                    proc: FuncId(1),
                    args: Vec::new(),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let callee = CalcFunc {
        lines: Default::default(),
        name: "Touch".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("Touch", CalcTy::Long, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Global(GlobalId(0)),
                        value: CalcOperand::Const(CalcConst::I32(17)),
                    },
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::I32(99)),
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, callee],
        globals: vec![CalcGlobal {
            name: "result".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn direct_ignored_one_i32_function_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProc {
                    dst: None,
                    proc: FuncId(1),
                    args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(41)))],
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let callee = CalcFunc {
        lines: Default::default(),
        name: "TouchArg".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "x",
                CalcTy::Long,
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("TouchArg", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Arith {
                        dst: CalcPlace::Global(GlobalId(0)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::local(LocalId(0)),
                        rhs: CalcOperand::Const(CalcConst::I32(1)),
                        mode: long,
                    },
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(1)),
                        value: CalcOperand::Const(CalcConst::I32(99)),
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, callee],
        globals: vec![CalcGlobal {
            name: "result".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn direct_one_i32_byref_sub_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = direct_one_i32_byref_main(None);
    let callee = CalcFunc {
        lines: Default::default(),
        name: "Mutate".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![direct_one_i32_byref_param()],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: direct_one_i32_byref_blocks(vec![CalcInst::Arith {
            dst: CalcPlace::Local(LocalId(0)),
            op: ArithOp::Add,
            lhs: CalcOperand::local(LocalId(0)),
            rhs: CalcOperand::Const(CalcConst::I32(2)),
            mode: long,
        }]),
        entry: BlockId(0),
    };
    direct_one_i32_byref_program(vec![long_global("value")], main, callee)
}

fn direct_one_i32_byref_function_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = direct_one_i32_byref_main(Some(CalcPlace::Global(GlobalId(1))));
    let callee = CalcFunc {
        lines: Default::default(),
        name: "MutateAndReturn".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            direct_one_i32_byref_param(),
            local("MutateAndReturn", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: direct_one_i32_byref_blocks(vec![
            CalcInst::Arith {
                dst: CalcPlace::Local(LocalId(0)),
                op: ArithOp::Add,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::I32(1)),
                mode: long,
            },
            CalcInst::Arith {
                dst: CalcPlace::Local(LocalId(1)),
                op: ArithOp::Add,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::I32(1)),
                mode: long,
            },
        ]),
        entry: BlockId(0),
    };
    direct_one_i32_byref_program(
        vec![long_global("value"), long_global("result")],
        main,
        callee,
    )
}

fn direct_ignored_one_i32_byref_function_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = direct_one_i32_byref_main(None);
    let callee = CalcFunc {
        lines: Default::default(),
        name: "MutateIgnored".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            direct_one_i32_byref_param(),
            local("MutateIgnored", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: direct_one_i32_byref_blocks(vec![
            CalcInst::Arith {
                dst: CalcPlace::Local(LocalId(0)),
                op: ArithOp::Add,
                lhs: CalcOperand::local(LocalId(0)),
                rhs: CalcOperand::Const(CalcConst::I32(2)),
                mode: long,
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(1)),
                value: CalcOperand::Const(CalcConst::I32(99)),
            },
        ]),
        entry: BlockId(0),
    };
    direct_one_i32_byref_program(vec![long_global("value")], main, callee)
}

fn direct_one_i32_byref_main(dst: Option<CalcPlace>) -> CalcFunc {
    CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Global(GlobalId(0)),
                        value: CalcOperand::Const(CalcConst::I32(40)),
                    },
                    CalcInst::CallProc {
                        dst,
                        proc: FuncId(1),
                        args: vec![CalcArg::ByRef(CalcPlace::Global(GlobalId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    }
}

fn direct_one_i32_byref_param() -> CalcLocal {
    local(
        "x",
        CalcTy::Long,
        Some(CalcParamInfo {
            optional: false,
            by_ref: true,
            variadic: false,
            default: None,
        }),
    )
}

fn direct_one_i32_byref_blocks(instrs: Vec<CalcInst>) -> Vec<CalcBlock> {
    vec![
        CalcBlock {
            id: BlockId(0),
            instrs,
            fault_target: Some(BlockId(1)),
            terminator: CalcTerminator::Return,
        },
        CalcBlock {
            id: BlockId(1),
            instrs: Vec::new(),
            fault_target: None,
            terminator: CalcTerminator::FaultDispatch {
                resume: BlockId(0),
                resume_next: BlockId(2),
            },
        },
        CalcBlock {
            id: BlockId(2),
            instrs: Vec::new(),
            fault_target: None,
            terminator: CalcTerminator::Return,
        },
    ]
}

fn direct_one_i32_byref_program(
    globals: Vec<CalcGlobal>,
    main: CalcFunc,
    callee: CalcFunc,
) -> CalcProgram {
    CalcProgram {
        funcs: vec![main, callee],
        globals,
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn direct_descriptor_string_byval_sub_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProc {
                    dst: None,
                    proc: FuncId(1),
                    args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::Str(
                        "alpha".to_string(),
                    )))],
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let callee = CalcFunc {
        lines: Default::default(),
        name: "Capture".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "text",
            CalcTy::Str,
            Some(CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: direct_one_i32_byref_blocks(vec![CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(0)),
            value: CalcOperand::local(LocalId(0)),
        }]),
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, callee],
        globals: vec![string_global("result")],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn long_global(name: &str) -> CalcGlobal {
    CalcGlobal {
        name: name.to_string(),
        ty: CalcTy::Long,
        array_element: None,
    }
}

fn string_global(name: &str) -> CalcGlobal {
    CalcGlobal {
        name: name.to_string(),
        ty: CalcTy::Str,
        array_element: None,
    }
}

fn direct_two_i32_sub_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = direct_two_i32_main(None);
    let callee = CalcFunc {
        lines: Default::default(),
        name: "Add".to_string(),
        kind: ProcedureKind::Sub,
        locals: direct_two_i32_params(),
        temps: Vec::new(),
        param_count: 2,
        return_local: None,
        blocks: direct_two_i32_body_blocks(CalcPlace::Global(GlobalId(0)), long, false),
        entry: BlockId(0),
    };
    direct_two_i32_program(main, callee)
}

fn direct_two_i32_function_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = direct_two_i32_main(Some(CalcPlace::Global(GlobalId(0))));
    let callee = CalcFunc {
        lines: Default::default(),
        name: "Add".to_string(),
        kind: ProcedureKind::Function,
        locals: {
            let mut locals = direct_two_i32_params();
            locals.push(local("Add", CalcTy::Long, None));
            locals
        },
        temps: Vec::new(),
        param_count: 2,
        return_local: Some(LocalId(2)),
        blocks: direct_two_i32_body_blocks(CalcPlace::Local(LocalId(2)), long, false),
        entry: BlockId(0),
    };
    direct_two_i32_program(main, callee)
}

fn direct_ignored_two_i32_function_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = direct_two_i32_main(None);
    let callee = CalcFunc {
        lines: Default::default(),
        name: "TouchAdd".to_string(),
        kind: ProcedureKind::Function,
        locals: {
            let mut locals = direct_two_i32_params();
            locals.push(local("TouchAdd", CalcTy::Long, None));
            locals
        },
        temps: Vec::new(),
        param_count: 2,
        return_local: Some(LocalId(2)),
        blocks: direct_two_i32_body_blocks(CalcPlace::Global(GlobalId(0)), long, true),
        entry: BlockId(0),
    };
    direct_two_i32_program(main, callee)
}

fn direct_two_i32_main(dst: Option<CalcPlace>) -> CalcFunc {
    CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProc {
                    dst,
                    proc: FuncId(1),
                    args: vec![
                        CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(19))),
                        CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(23))),
                    ],
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    }
}

fn direct_two_i32_params() -> Vec<CalcLocal> {
    vec![
        local(
            "x",
            CalcTy::Long,
            Some(CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ),
        local(
            "y",
            CalcTy::Long,
            Some(CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ),
    ]
}

fn direct_two_i32_body_blocks(
    dst: CalcPlace,
    mode: NumericMode,
    assign_return: bool,
) -> Vec<CalcBlock> {
    let mut instrs = vec![CalcInst::Arith {
        dst,
        op: ArithOp::Add,
        lhs: CalcOperand::local(LocalId(0)),
        rhs: CalcOperand::local(LocalId(1)),
        mode,
    }];
    if assign_return {
        instrs.push(CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(2)),
            value: CalcOperand::Const(CalcConst::I32(99)),
        });
    }
    vec![
        CalcBlock {
            id: BlockId(0),
            instrs,
            fault_target: Some(BlockId(1)),
            terminator: CalcTerminator::Return,
        },
        CalcBlock {
            id: BlockId(1),
            instrs: Vec::new(),
            fault_target: None,
            terminator: CalcTerminator::FaultDispatch {
                resume: BlockId(0),
                resume_next: BlockId(2),
            },
        },
        CalcBlock {
            id: BlockId(2),
            instrs: Vec::new(),
            fault_target: None,
            terminator: CalcTerminator::Return,
        },
    ]
}

fn direct_two_i32_program(main: CalcFunc, callee: CalcFunc) -> CalcProgram {
    CalcProgram {
        funcs: vec![main, callee],
        globals: vec![CalcGlobal {
            name: "result".to_string(),
            ty: CalcTy::Long,
            array_element: None,
        }],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn branch_program() -> CalcProgram {
    let n = LocalId(0);
    let b = LocalId(1);
    let cond = TempId(0);
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Compare {
                coercion: calcvba_bundle::ComparisonCoercion::Strict,
                dst: CalcPlace::Temp(cond),
                op: CmpOp::Lt,
                lhs: CalcOperand::Const(CalcConst::I32(1)),
                rhs: CalcOperand::Const(CalcConst::I32(2)),
                mode: StringCompareMode::Binary,
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(b),
                value: CalcOperand::Use(CalcPlace::Temp(cond)),
            },
        ],
        fault_target: Some(BlockId(3)),
        terminator: CalcTerminator::Branch {
            cond: CalcOperand::Use(CalcPlace::Local(b)),
            then_blk: BlockId(1),
            else_blk: BlockId(2),
        },
    };
    let then_blk = CalcBlock {
        id: BlockId(1),
        instrs: vec![CalcInst::Assign {
            dst: CalcPlace::Local(n),
            value: CalcOperand::Const(CalcConst::I32(42)),
        }],
        fault_target: Some(BlockId(3)),
        terminator: CalcTerminator::Return,
    };
    let else_blk = CalcBlock {
        id: BlockId(2),
        instrs: vec![CalcInst::Assign {
            dst: CalcPlace::Local(n),
            value: CalcOperand::Const(CalcConst::I32(13)),
        }],
        fault_target: Some(BlockId(3)),
        terminator: CalcTerminator::Return,
    };
    let fault = CalcBlock {
        id: BlockId(3),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::FaultDispatch {
            resume: BlockId(0),
            resume_next: BlockId(4),
        },
    };
    let exit = CalcBlock {
        id: BlockId(4),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            CalcLocal {
                name: "n".to_string(),
                ty: CalcTy::Long,
                array_element: None,
                param: None,
                escaped: false,
            },
            CalcLocal {
                name: "b".to_string(),
                ty: CalcTy::Bool,
                array_element: None,
                param: None,
                escaped: false,
            },
        ],
        temps: vec![CalcTy::Bool],
        param_count: 0,
        return_local: None,
        blocks: vec![entry, then_blk, else_blk, fault, exit],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn bool_logical_program() -> CalcProgram {
    let n = LocalId(0);
    let not_false = TempId(0);
    let cond = TempId(1);
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Not {
                dst: CalcPlace::Temp(not_false),
                src: CalcOperand::Const(CalcConst::Bool(false)),
            },
            CalcInst::Logical {
                dst: CalcPlace::Temp(cond),
                op: LogicalOp::And,
                lhs: CalcOperand::Const(CalcConst::Bool(true)),
                rhs: CalcOperand::Use(CalcPlace::Temp(not_false)),
            },
        ],
        fault_target: Some(BlockId(3)),
        terminator: CalcTerminator::Branch {
            cond: CalcOperand::Use(CalcPlace::Temp(cond)),
            then_blk: BlockId(1),
            else_blk: BlockId(2),
        },
    };
    let then_blk = CalcBlock {
        id: BlockId(1),
        instrs: vec![CalcInst::Assign {
            dst: CalcPlace::Local(n),
            value: CalcOperand::Const(CalcConst::I32(1)),
        }],
        fault_target: Some(BlockId(3)),
        terminator: CalcTerminator::Return,
    };
    let else_blk = CalcBlock {
        id: BlockId(2),
        instrs: vec![CalcInst::Assign {
            dst: CalcPlace::Local(n),
            value: CalcOperand::Const(CalcConst::I32(2)),
        }],
        fault_target: Some(BlockId(3)),
        terminator: CalcTerminator::Return,
    };
    let fault = CalcBlock {
        id: BlockId(3),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::FaultDispatch {
            resume: BlockId(0),
            resume_next: BlockId(4),
        },
    };
    let exit = CalcBlock {
        id: BlockId(4),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("n", CalcTy::Long, None)],
        temps: vec![CalcTy::Bool, CalcTy::Bool],
        param_count: 0,
        return_local: None,
        blocks: vec![entry, then_blk, else_blk, fault, exit],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn numeric_logical_program() -> CalcProgram {
    let n = LocalId(0);
    let anded = TempId(0);
    let entry = CalcBlock {
        id: BlockId(0),
        instrs: vec![
            CalcInst::Logical {
                dst: CalcPlace::Temp(anded),
                op: LogicalOp::And,
                lhs: CalcOperand::Const(CalcConst::I32(6)),
                rhs: CalcOperand::Const(CalcConst::I32(3)),
            },
            CalcInst::Logical {
                dst: CalcPlace::Local(n),
                op: LogicalOp::Or,
                lhs: CalcOperand::Use(CalcPlace::Temp(anded)),
                rhs: CalcOperand::Const(CalcConst::I32(8)),
            },
        ],
        fault_target: Some(BlockId(1)),
        terminator: CalcTerminator::Return,
    };
    let fault = CalcBlock {
        id: BlockId(1),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::FaultDispatch {
            resume: BlockId(0),
            resume_next: BlockId(2),
        },
    };
    let exit = CalcBlock {
        id: BlockId(2),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::Return,
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("n", CalcTy::Long, None)],
        temps: vec![CalcTy::Long],
        param_count: 0,
        return_local: None,
        blocks: vec![entry, fault, exit],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn local(name: &str, ty: CalcTy, param: Option<calcvba_ir::CalcParamInfo>) -> CalcLocal {
    CalcLocal {
        name: name.to_string(),
        ty,
        array_element: None,
        param,
        escaped: false,
    }
}

fn escaped_local(name: &str, ty: CalcTy, param: Option<calcvba_ir::CalcParamInfo>) -> CalcLocal {
    let mut local = local(name, ty, param);
    local.escaped = true;
    local
}

fn run_jit_program(program: &CalcProgram) -> JitOutcome {
    assert_eq!(verify_program(program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    outcome
}

fn return_block(id: usize) -> CalcBlock {
    CalcBlock {
        id: BlockId(id),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::Return,
    }
}

fn fault_block(id: usize, resume: usize, resume_next: usize) -> CalcBlock {
    CalcBlock {
        id: BlockId(id),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::FaultDispatch {
            resume: BlockId(resume),
            resume_next: BlockId(resume_next),
        },
    }
}

fn class_import() -> BundleImport {
    BundleImport {
        unit: "VBA".to_string(),
        token: ExportToken::Class {
            name: "ExternalWidget".to_string(),
        },
    }
}

fn unsupported_project_object_instruction_program(inst: CalcInst) -> CalcProgram {
    let imports = if matches!(
        inst,
        CalcInst::NewExtern { .. }
            | CalcInst::PredeclaredExtern { .. }
            | CalcInst::PredeclaredExternSet { .. }
    ) {
        vec![class_import()]
    } else {
        Vec::new()
    };
    let object_local = local("obj", CalcTy::Object(ObjClass::Class(ClassId(0))), None);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            object_local,
            local("other", CalcTy::Object(ObjClass::Untyped), None),
            local("flag", CalcTy::Bool, None),
            local("value", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![inst],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main],
        classes: vec![CalcClass {
            name: "Widget".to_string(),
            runtime_type_name: None,
            predeclared: true,
            initialize: None,
            terminate: None,
            fields: vec![
                CalcClassField {
                    externally_visible: true,
                    name: "Value".to_string(),
                    token: 1,
                    ty: CalcTy::Long,
                    array_element: None,
                    dispid: None,
                    get_vtable_slot: None,
                    put_vtable_slot: None,
                    putref_vtable_slot: None,
                },
                CalcClassField {
                    externally_visible: true,
                    name: "Items".to_string(),
                    token: 2,
                    ty: CalcTy::Array(Box::new(CalcTy::Variant), ArrayShape::Dynamic),
                    array_element: Some(ArrayElementType::Variant),
                    dispid: None,
                    get_vtable_slot: None,
                    put_vtable_slot: None,
                    putref_vtable_slot: None,
                },
            ],
            methods: Vec::new(),
            events: Vec::new(),
            as_new_fields: Vec::new(),
            implements: vec!["IWidget".to_string()],
        }],
        imports,
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

#[test]
fn jit_addref_release_refcount_effects_compile_without_unsupported_diagnostic() {
    for (label, inst) in [
        (
            "AddRef",
            CalcInst::AddRef {
                object: CalcOperand::local(LocalId(0)),
            },
        ),
        (
            "Release",
            CalcInst::Release {
                object: CalcOperand::local(LocalId(0)),
                may_terminate: true,
            },
        ),
    ] {
        let program = unsupported_project_object_instruction_program(inst);
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let outcome = run_jit_program(&program);
        assert!(
            !outcome.raised,
            "{label} should execute as a JIT refcount effect, got {:?}",
            outcome.err
        );
    }
}

#[test]
fn jit_defaults_supported_carrier_slots() {
    let record = CalcTy::Record(RecordLayoutId(0));
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("dec", CalcTy::Decimal, None),
            local("obj", CalcTy::Object(ObjClass::Untyped), None),
            local("rec", record.clone(), None),
            local("fixed", CalcTy::FixedStr(4), None),
            local("proc", CalcTy::ProcRef, None),
            local(
                "decArray",
                CalcTy::Array(Box::new(CalcTy::Decimal), ArrayShape::Dynamic),
                None,
            ),
            local(
                "objArray",
                CalcTy::Array(
                    Box::new(CalcTy::Object(ObjClass::Untyped)),
                    ArrayShape::Dynamic,
                ),
                None,
            ),
            local(
                "recordArray",
                CalcTy::Array(Box::new(record), ArrayShape::Dynamic),
                None,
            ),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![return_block(0)],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![main],
        record_layouts: vec![vec![ArrayElementType::Long, ArrayElementType::String]],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };

    let outcome = run_jit_program(&program);
    assert_eq!(outcome.values[0].as_decimal96(), Some(Decimal96::default()));
    assert_eq!(outcome.values[1].vtype(), VarType::Object);
    assert!(outcome.values[1].as_object_ref().is_none());
    assert_eq!(outcome.values[2].vtype(), VarType::Record);
    assert!(outcome.values[2].as_vba_record().is_some());
    assert_eq!(
        outcome.values[3]
            .as_bstr()
            .map(|text| text.as_str().to_string()),
        Some("\0\0\0\0".to_string())
    );
    assert_eq!(outcome.values[4].vtype(), VarType::Empty);
    assert_eq!(
        outcome.values[5].array_element_vartype(),
        Some(VT_DECIMAL_VALUE)
    );
    assert_eq!(outcome.values[5].safearray_bounds_len(), None);
    assert_eq!(
        outcome.values[6].array_element_vartype(),
        Some(VT_DISPATCH_VALUE)
    );
    assert_eq!(
        outcome.values[7].array_element_vartype(),
        Some(VT_RECORD_VALUE)
    );
}

#[test]
fn jit_typeof_nothing_raises_91_without_object_descriptors() {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("is_widget", CalcTy::Bool, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::TypeOfIs {
                    dst: CalcPlace::Local(LocalId(0)),
                    object: CalcOperand::Const(CalcConst::Nothing),
                    type_name: "Widget".to_string(),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![main],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };
    assert_eq!(verify_program(&program), Ok(()));

    let compiled = JitEngine.compile_image(&[&program]).expect("compile");
    let outcome = compiled
        .run(&NullHostServices::new(HostPolicy::default()))
        .expect("run");
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 91);
}

#[test]
fn jit_copies_boxes_and_unboxes_supported_carriers() {
    let record = CalcTy::Record(RecordLayoutId(0));
    let array = CalcTy::Array(Box::new(CalcTy::Decimal), ArrayShape::Dynamic);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("obj0", CalcTy::Object(ObjClass::Untyped), None),
            local("objVariant", CalcTy::Variant, None),
            local("obj1", CalcTy::Object(ObjClass::Untyped), None),
            local("dec0", CalcTy::Decimal, None),
            local("decVariant", CalcTy::Variant, None),
            local("dec1", CalcTy::Decimal, None),
            local("rec0", record.clone(), None),
            local("recVariant", CalcTy::Variant, None),
            local("rec1", record, None),
            local("proc0", CalcTy::ProcRef, None),
            local("procVariant", CalcTy::Variant, None),
            local("proc1", CalcTy::ProcRef, None),
            local("array0", array.clone(), None),
            local("arrayVariant", CalcTy::Variant, None),
            local("array1", array, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::Nothing),
                    },
                    CalcInst::Box {
                        dst: CalcPlace::Local(LocalId(1)),
                        src: CalcOperand::local(LocalId(0)),
                        from: CalcTy::Object(ObjClass::Untyped),
                    },
                    CalcInst::Unbox {
                        dst: CalcPlace::Local(LocalId(2)),
                        src: CalcOperand::local(LocalId(1)),
                        to: CalcTy::Object(ObjClass::Untyped),
                        checked: true,
                    },
                    CalcInst::Box {
                        dst: CalcPlace::Local(LocalId(4)),
                        src: CalcOperand::local(LocalId(3)),
                        from: CalcTy::Decimal,
                    },
                    CalcInst::Unbox {
                        dst: CalcPlace::Local(LocalId(5)),
                        src: CalcOperand::local(LocalId(4)),
                        to: CalcTy::Decimal,
                        checked: true,
                    },
                    CalcInst::Box {
                        dst: CalcPlace::Local(LocalId(7)),
                        src: CalcOperand::local(LocalId(6)),
                        from: CalcTy::Record(RecordLayoutId(0)),
                    },
                    CalcInst::Unbox {
                        dst: CalcPlace::Local(LocalId(8)),
                        src: CalcOperand::local(LocalId(7)),
                        to: CalcTy::Record(RecordLayoutId(0)),
                        checked: true,
                    },
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(9)),
                        proc: FuncId(0),
                    },
                    CalcInst::Box {
                        dst: CalcPlace::Local(LocalId(10)),
                        src: CalcOperand::local(LocalId(9)),
                        from: CalcTy::ProcRef,
                    },
                    CalcInst::Unbox {
                        dst: CalcPlace::Local(LocalId(11)),
                        src: CalcOperand::local(LocalId(10)),
                        to: CalcTy::ProcRef,
                        checked: true,
                    },
                    CalcInst::Box {
                        dst: CalcPlace::Local(LocalId(13)),
                        src: CalcOperand::local(LocalId(12)),
                        from: CalcTy::Array(Box::new(CalcTy::Decimal), ArrayShape::Dynamic),
                    },
                    CalcInst::Unbox {
                        dst: CalcPlace::Local(LocalId(14)),
                        src: CalcOperand::local(LocalId(13)),
                        to: CalcTy::Array(Box::new(CalcTy::Decimal), ArrayShape::Dynamic),
                        checked: true,
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![main],
        record_layouts: vec![vec![ArrayElementType::Long]],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };

    let outcome = run_jit_program(&program);
    assert_eq!(outcome.values[2].vtype(), VarType::Object);
    assert!(outcome.values[2].as_object_ref().is_none());
    assert_eq!(outcome.values[5].as_decimal96(), Some(Decimal96::default()));
    assert_eq!(outcome.values[8].vtype(), VarType::Record);
    assert_eq!(outcome.values[11].as_proc_ref(), Some(0));
    assert_eq!(
        outcome.values[14].array_element_vartype(),
        Some(VT_DECIMAL_VALUE)
    );
}

#[test]
fn jit_static_calls_move_supported_carriers_byval_byref_and_return() {
    let record = CalcTy::Record(RecordLayoutId(0));
    let object = CalcTy::Object(ObjClass::Untyped);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("recordIn", record.clone(), None),
            local("recordOut", record.clone(), None),
            local("objectIn", object.clone(), None),
            local("objectOut", object.clone(), None),
            local("isNothing", CalcTy::Bool, None),
            escaped_local("procSlot", CalcTy::ProcRef, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::CallProc {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        proc: FuncId(1),
                        args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
                    },
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(2)),
                        value: CalcOperand::Const(CalcConst::Nothing),
                    },
                    CalcInst::CallProc {
                        dst: Some(CalcPlace::Local(LocalId(3))),
                        proc: FuncId(2),
                        args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(2)))],
                    },
                    CalcInst::CompareObjectIs {
                        dst: CalcPlace::Local(LocalId(4)),
                        lhs: CalcOperand::local(LocalId(3)),
                        rhs: CalcOperand::Const(CalcConst::Nothing),
                    },
                    CalcInst::CallProc {
                        dst: None,
                        proc: FuncId(3),
                        args: vec![CalcArg::ByRef(CalcPlace::Local(LocalId(5)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    let echo_record = CalcFunc {
        lines: Default::default(),
        name: "EchoRecord".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                record.clone(),
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoRecord", record, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    let echo_object = CalcFunc {
        lines: Default::default(),
        name: "EchoObject".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                object.clone(),
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoObject", object, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    let set_proc = CalcFunc {
        lines: Default::default(),
        name: "SetProc".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "target",
            CalcTy::ProcRef,
            Some(CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Local(LocalId(0)),
                    proc: FuncId(0),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![main, echo_record, echo_object, set_proc],
        record_layouts: vec![vec![ArrayElementType::Long]],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };

    let outcome = run_jit_program(&program);
    assert_eq!(outcome.values[1].vtype(), VarType::Record);
    assert_eq!(outcome.values[3].vtype(), VarType::Object);
    assert!(outcome.values[3].as_object_ref().is_none());
    assert_eq!(outcome.values[4].as_bool(), Some(true));
    assert_eq!(outcome.values[5].as_proc_ref(), Some(0));
}

#[test]
fn jit_static_calls_move_array_carriers_byval_byref_and_return() {
    let array = CalcTy::Array(Box::new(CalcTy::Long), ArrayShape::Dynamic);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("arrayIn", array.clone(), None),
            local("arrayOut", array.clone(), None),
            escaped_local("arrayByRef", array.clone(), None),
            local("upper", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::ArrayRedim {
                        explicit_element: false,
                        dst: CalcPlace::Local(LocalId(0)),
                        upper_bounds: vec![CalcOperand::Const(CalcConst::I32(0))],
                        lower_bounds: vec![CalcOperand::Const(CalcConst::I32(0))],
                        element: ArrayElementType::Long,
                        preserve: false,
                        fixed: false,
                    },
                    CalcInst::ArraySet {
                        array: CalcPlace::Local(LocalId(0)),
                        indices: vec![CalcOperand::Const(CalcConst::I32(0))],
                        value: CalcOperand::Const(CalcConst::I32(11)),
                    },
                    CalcInst::CallProc {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        proc: FuncId(1),
                        args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
                    },
                    CalcInst::CallProc {
                        dst: None,
                        proc: FuncId(2),
                        args: vec![CalcArg::ByRef(CalcPlace::Local(LocalId(2)))],
                    },
                    CalcInst::Bound {
                        dst: CalcPlace::Local(LocalId(3)),
                        which: BoundWhich::Upper,
                        array: CalcOperand::local(LocalId(2)),
                        dimension: None,
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    let echo_array = CalcFunc {
        lines: Default::default(),
        name: "EchoArray".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                array.clone(),
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoArray", array.clone(), None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    let fill_array = CalcFunc {
        lines: Default::default(),
        name: "FillArray".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "target",
            array,
            Some(CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::ArrayRedim {
                        explicit_element: false,
                        dst: CalcPlace::Local(LocalId(0)),
                        upper_bounds: vec![CalcOperand::Const(CalcConst::I32(1))],
                        lower_bounds: vec![CalcOperand::Const(CalcConst::I32(0))],
                        element: ArrayElementType::Long,
                        preserve: false,
                        fixed: false,
                    },
                    CalcInst::ArraySet {
                        array: CalcPlace::Local(LocalId(0)),
                        indices: vec![CalcOperand::Const(CalcConst::I32(1))],
                        value: CalcOperand::Const(CalcConst::I32(21)),
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            fault_block(1, 0, 2),
            return_block(2),
        ],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![main, echo_array, fill_array],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };

    let outcome = run_jit_program(&program);
    assert_eq!(outcome.values[1].array_element_vartype(), Some(VT_I4_VALUE));
    assert_eq!(
        outcome.values[1]
            .safearray_element(0)
            .transpose()
            .expect("arrayOut element"),
        Some(Variant::from_i32(11))
    );
    assert_eq!(outcome.values[3].as_i32(), Some(1));
    assert_eq!(
        outcome.values[2]
            .safearray_element(1)
            .transpose()
            .expect("arrayByRef element"),
        Some(Variant::from_i32(21))
    );
}

fn proc_ref_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("arg", CalcTy::Long, None),
            local("f", CalcTy::ProcRef, None),
            local("n", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::I32(21)),
                    },
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(1)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(2))),
                        target: CalcOperand::local(LocalId(1)),
                        args: vec![calcvba_ir::CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let double = CalcFunc {
        lines: Default::default(),
        name: "Double".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "x",
                CalcTy::Long,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("Double", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Arith {
                    dst: CalcPlace::Local(LocalId(1)),
                    op: ArithOp::Add,
                    lhs: CalcOperand::local(LocalId(0)),
                    rhs: CalcOperand::local(LocalId(0)),
                    mode: long,
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, double],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_two_arg_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("n", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: vec![
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(19))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(23))),
                        ],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let sum2 = CalcFunc {
        lines: Default::default(),
        name: "Sum2".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "a",
                CalcTy::Long,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local(
                "b",
                CalcTy::Long,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("Sum2", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 2,
        return_local: Some(LocalId(2)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Arith {
                    dst: CalcPlace::Local(LocalId(2)),
                    op: ArithOp::Add,
                    lhs: CalcOperand::local(LocalId(0)),
                    rhs: CalcOperand::local(LocalId(1)),
                    mode: long,
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, sum2],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_four_arg_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("n", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: vec![
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(1))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(2))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(3))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(4))),
                        ],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let sum4 = CalcFunc {
        lines: Default::default(),
        name: "Sum4".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "a",
                CalcTy::Long,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local(
                "b",
                CalcTy::Long,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local(
                "c",
                CalcTy::Long,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local(
                "d",
                CalcTy::Long,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("Sum4", CalcTy::Long, None),
        ],
        temps: vec![CalcTy::Long],
        param_count: 4,
        return_local: Some(LocalId(4)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Arith {
                        dst: CalcPlace::Temp(TempId(0)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::local(LocalId(0)),
                        rhs: CalcOperand::local(LocalId(1)),
                        mode: long,
                    },
                    CalcInst::Arith {
                        dst: CalcPlace::Temp(TempId(0)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::temp(TempId(0)),
                        rhs: CalcOperand::local(LocalId(2)),
                        mode: long,
                    },
                    CalcInst::Arith {
                        dst: CalcPlace::Local(LocalId(4)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::temp(TempId(0)),
                        rhs: CalcOperand::local(LocalId(3)),
                        mode: long,
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, sum4],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_five_arg_program() -> CalcProgram {
    let long = NumericMode::Checked(NumericCoerceTarget::Long);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("n", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: vec![
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(1))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(2))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(3))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(4))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(5))),
                        ],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let mut locals = Vec::new();
    for name in ["a", "b", "c", "d", "e"] {
        locals.push(local(
            name,
            CalcTy::Long,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ));
    }
    locals.push(local("Sum5", CalcTy::Long, None));
    let sum5 = CalcFunc {
        lines: Default::default(),
        name: "Sum5".to_string(),
        kind: ProcedureKind::Function,
        locals,
        temps: vec![CalcTy::Long],
        param_count: 5,
        return_local: Some(LocalId(5)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Arith {
                        dst: CalcPlace::Temp(TempId(0)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::local(LocalId(0)),
                        rhs: CalcOperand::local(LocalId(1)),
                        mode: long,
                    },
                    CalcInst::Arith {
                        dst: CalcPlace::Temp(TempId(0)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::temp(TempId(0)),
                        rhs: CalcOperand::local(LocalId(2)),
                        mode: long,
                    },
                    CalcInst::Arith {
                        dst: CalcPlace::Temp(TempId(0)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::temp(TempId(0)),
                        rhs: CalcOperand::local(LocalId(3)),
                        mode: long,
                    },
                    CalcInst::Arith {
                        dst: CalcPlace::Local(LocalId(5)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::temp(TempId(0)),
                        rhs: CalcOperand::local(LocalId(4)),
                        mode: long,
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, sum5],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_double_return_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("d", CalcTy::Double, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::F64(
                            21.25f64.to_bits(),
                        )))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let id_double = CalcFunc {
        lines: Default::default(),
        name: "IdDouble".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "x",
                CalcTy::Double,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("IdDouble", CalcTy::Double, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, id_double],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_long_return_to_variant_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("value", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: Vec::new(),
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let forty_two = CalcFunc {
        lines: Default::default(),
        name: "FortyTwo".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("FortyTwo", CalcTy::Long, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::I32(42)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, forty_two],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_ambiguous_same_signature_double_program() -> CalcProgram {
    let double = NumericMode::Checked(NumericCoerceTarget::Double);
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("d", CalcTy::Double, None),
            local("value", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(2),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::F64(
                            11.5f64.to_bits(),
                        )))],
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(2))),
                        target: CalcOperand::local(LocalId(0)),
                        args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::F64(
                            12.25f64.to_bits(),
                        )))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let id_double = CalcFunc {
        lines: Default::default(),
        name: "IdDouble".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "x",
                CalcTy::Double,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("IdDouble", CalcTy::Double, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let double_double = CalcFunc {
        lines: Default::default(),
        name: "DoubleDouble".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "x",
                CalcTy::Double,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("DoubleDouble", CalcTy::Double, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Arith {
                    dst: CalcPlace::Local(LocalId(1)),
                    op: ArithOp::Add,
                    lhs: CalcOperand::local(LocalId(0)),
                    rhs: CalcOperand::local(LocalId(0)),
                    mode: double,
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, id_double, double_double],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_currency_byref_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            escaped_local("value", CalcTy::Currency, None),
            local("f", CalcTy::ProcRef, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::Currency(100_000)),
                    },
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(1)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: None,
                        target: CalcOperand::local(LocalId(1)),
                        args: vec![CalcArg::ByRef(CalcPlace::Local(LocalId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let set_currency = CalcFunc {
        lines: Default::default(),
        name: "SetCurrency".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "x",
            CalcTy::Currency,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Currency(125_000)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, set_currency],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_string_return_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("text", CalcTy::Str, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::Str(
                            "alpha".to_string(),
                        )))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let echo_string = CalcFunc {
        lines: Default::default(),
        name: "EchoString".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoString", CalcTy::Str, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, echo_string],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_ambiguous_same_signature_string_return_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("text", CalcTy::Str, None),
            local("value", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(2),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: Vec::new(),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(2))),
                        target: CalcOperand::local(LocalId(0)),
                        args: Vec::new(),
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let alpha_string = CalcFunc {
        lines: Default::default(),
        name: "AlphaString".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("AlphaString", CalcTy::Str, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let beta_string = CalcFunc {
        lines: Default::default(),
        name: "BetaString".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("BetaString", CalcTy::Str, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Str("beta".to_string())),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, alpha_string, beta_string],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_ambiguous_same_signature_string_byval_return_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("text", CalcTy::Str, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(2),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::Str(
                            "alpha".to_string(),
                        )))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let fixed_string = CalcFunc {
        lines: Default::default(),
        name: "FixedString".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("FixedString", CalcTy::Str, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::Const(CalcConst::Str("gamma".to_string())),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let echo_string = CalcFunc {
        lines: Default::default(),
        name: "EchoString".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoString", CalcTy::Str, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, fixed_string, echo_string],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_string_return_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("text", CalcTy::Str, None),
            local("value", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(0))),
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: Vec::new(),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: Vec::new(),
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let alpha_string = CalcFunc {
        lines: Default::default(),
        name: "AlphaString".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("AlphaString", CalcTy::Str, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, alpha_string],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_string_byval_return_program(dst_ty: CalcTy) -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("text", CalcTy::Str, None),
            local("result", dst_ty, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let echo_string = CalcFunc {
        lines: Default::default(),
        name: "EchoString".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "text",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoString", CalcTy::Str, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, echo_string],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_string_byval_variant_return_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("text", CalcTy::Str, None),
            local("result", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let echo_text_variant = CalcFunc {
        lines: Default::default(),
        name: "EchoTextVariant".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "text",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoTextVariant", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Box {
                    dst: CalcPlace::Local(LocalId(1)),
                    src: CalcOperand::local(LocalId(0)),
                    from: CalcTy::Str,
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, echo_text_variant],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_two_string_byval_return_program(dst_ty: CalcTy) -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("first", CalcTy::Str, None),
            local("result", dst_ty, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: vec![
                            CalcArg::ByVal(CalcOperand::local(LocalId(0))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::Str("beta".to_string()))),
                        ],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let pick_second = CalcFunc {
        lines: Default::default(),
        name: "PickSecond".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "first",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local(
                "second",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("PickSecond", CalcTy::Str, None),
        ],
        temps: Vec::new(),
        param_count: 2,
        return_local: Some(LocalId(2)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(2)),
                    value: CalcOperand::local(LocalId(1)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, pick_second],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_two_string_byval_variant_return_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_two_string_byval_return_program(CalcTy::Variant);
    program.funcs[2].name = "PickSecondVariant".to_string();
    program.funcs[2].locals[2].name = "PickSecondVariant".to_string();
    program.funcs[2].locals[2].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![CalcInst::Box {
        dst: CalcPlace::Local(LocalId(2)),
        src: CalcOperand::local(LocalId(1)),
        from: CalcTy::Str,
    }];
    program
}

fn proc_ref_unknown_signature_two_string_variant_byval_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    proc_ref_unknown_signature_two_string_variant_byval_return_with_second_setup_program(
        dst_ty,
        vec![CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::Str("beta".to_string())),
            from: CalcTy::Str,
        }],
    )
}

fn proc_ref_unknown_signature_two_string_variant_byval_return_with_second_setup_program(
    dst_ty: CalcTy,
    mut second_setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_two_string_byval_return_program(dst_ty.clone());
    program.funcs[1].locals = vec![
        local("first_payload", CalcTy::Variant, None),
        local("second_payload", CalcTy::Variant, None),
        local("result", dst_ty, None),
    ];
    let mut instrs = vec![CalcInst::Box {
        dst: CalcPlace::Local(LocalId(0)),
        src: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        from: CalcTy::Str,
    }];
    instrs.append(&mut second_setup);
    instrs.push(CalcInst::CallProcRef {
        dst: Some(CalcPlace::Local(LocalId(2))),
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![
            CalcArg::ByVal(CalcOperand::local(LocalId(0))),
            CalcArg::ByVal(CalcOperand::local(LocalId(1))),
        ],
    });
    program.funcs[1].blocks[0].instrs = instrs;
    program
}

fn proc_ref_unknown_signature_two_string_variant_byval_variant_return_program() -> CalcProgram {
    proc_ref_unknown_signature_two_string_variant_byval_variant_return_with_second_setup_program(
        vec![CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::Str("beta".to_string())),
            from: CalcTy::Str,
        }],
    )
}

fn proc_ref_unknown_signature_two_string_variant_byval_variant_return_with_second_setup_program(
    mut second_setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_two_string_byval_variant_return_program();
    program.funcs[1].locals = vec![
        local("first_payload", CalcTy::Variant, None),
        local("second_payload", CalcTy::Variant, None),
        local("result", CalcTy::Variant, None),
    ];
    let mut instrs = vec![CalcInst::Box {
        dst: CalcPlace::Local(LocalId(0)),
        src: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        from: CalcTy::Str,
    }];
    instrs.append(&mut second_setup);
    instrs.push(CalcInst::CallProcRef {
        dst: Some(CalcPlace::Local(LocalId(2))),
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![
            CalcArg::ByVal(CalcOperand::local(LocalId(0))),
            CalcArg::ByVal(CalcOperand::local(LocalId(1))),
        ],
    });
    program.funcs[1].blocks[0].instrs = instrs;
    program
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_return_with_setup_program(
    dst_ty: CalcTy,
    mut setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_two_string_byval_return_program(dst_ty.clone());
    program.funcs[1].locals = vec![
        local("first", CalcTy::Str, None),
        local("second_payload", CalcTy::Variant, None),
        local("result", dst_ty, None),
    ];
    let mut instrs = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(0)),
        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
    }];
    instrs.append(&mut setup);
    instrs.push(CalcInst::CallProcRef {
        dst: Some(CalcPlace::Local(LocalId(2))),
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![
            CalcArg::ByVal(CalcOperand::local(LocalId(0))),
            CalcArg::ByVal(CalcOperand::local(LocalId(1))),
        ],
    });
    program.funcs[1].blocks[0].instrs = instrs;
    program
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    proc_ref_unknown_signature_mixed_string_variant_byval_return_with_setup_program(
        dst_ty,
        vec![CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::Str("beta".to_string())),
            from: CalcTy::Str,
        }],
    )
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_variant_return_with_setup_program(
    mut setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_two_string_byval_variant_return_program();
    program.funcs[1].locals = vec![
        local("first", CalcTy::Str, None),
        local("second_payload", CalcTy::Variant, None),
        local("result", CalcTy::Variant, None),
    ];
    let mut instrs = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(0)),
        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
    }];
    instrs.append(&mut setup);
    instrs.push(CalcInst::CallProcRef {
        dst: Some(CalcPlace::Local(LocalId(2))),
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![
            CalcArg::ByVal(CalcOperand::local(LocalId(0))),
            CalcArg::ByVal(CalcOperand::local(LocalId(1))),
        ],
    });
    program.funcs[1].blocks[0].instrs = instrs;
    program
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_variant_return_program() -> CalcProgram {
    proc_ref_unknown_signature_mixed_string_variant_byval_variant_return_with_setup_program(vec![
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::Str("beta".to_string())),
            from: CalcTy::Str,
        },
    ])
}

fn proc_ref_unknown_signature_string_byval_sub_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("text", CalcTy::Str, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                    },
                    CalcInst::CallProcRef {
                        dst: None,
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let store_text = CalcFunc {
        lines: Default::default(),
        name: "StoreText".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "text",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Global(GlobalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, store_text],
        globals: vec![
            CalcGlobal {
                name: "f".to_string(),
                ty: CalcTy::ProcRef,
                array_element: None,
            },
            CalcGlobal {
                name: "result".to_string(),
                ty: CalcTy::Str,
                array_element: None,
            },
        ],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_string_global_byval_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_sub_program();
    program.globals.push(CalcGlobal {
        name: "source".to_string(),
        ty: CalcTy::Str,
        array_element: None,
    });
    program.funcs[1].locals.clear();
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(2)),
            value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByVal(CalcOperand::Use(CalcPlace::Global(
                GlobalId(2),
            )))],
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_temp_byval_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_sub_program();
    program.funcs[1].locals.clear();
    program.funcs[1].temps = vec![CalcTy::Str];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Temp(TempId(0)),
            value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByVal(CalcOperand::temp(TempId(0)))],
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_variant_byval_sub_with_setup_program(
    mut setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_sub_program();
    program.funcs[1].locals = vec![local("payload", CalcTy::Variant, None)];
    setup.push(CalcInst::CallProcRef {
        dst: None,
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
    });
    program.funcs[1].blocks[0].instrs = setup;
    program
}

fn proc_ref_unknown_signature_string_variant_byval_sub_program() -> CalcProgram {
    proc_ref_unknown_signature_string_variant_byval_sub_with_setup_program(vec![CalcInst::Box {
        dst: CalcPlace::Local(LocalId(0)),
        src: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        from: CalcTy::Str,
    }])
}

fn proc_ref_unknown_signature_string_variant_byval_sub_long_payload_program() -> CalcProgram {
    proc_ref_unknown_signature_string_variant_byval_sub_with_setup_program(vec![CalcInst::Box {
        dst: CalcPlace::Local(LocalId(0)),
        src: CalcOperand::Const(CalcConst::I32(42)),
        from: CalcTy::Long,
    }])
}

fn proc_ref_unknown_signature_string_variant_byval_return_with_setup_program(
    dst_ty: CalcTy,
    mut setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_return_program(dst_ty.clone());
    program.funcs[1].locals = vec![
        local("payload", CalcTy::Variant, None),
        local("result", dst_ty, None),
    ];
    setup.push(CalcInst::CallProcRef {
        dst: Some(CalcPlace::Local(LocalId(1))),
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
    });
    program.funcs[1].blocks[0].instrs = setup;
    program
}

fn proc_ref_unknown_signature_string_variant_byval_return_program(dst_ty: CalcTy) -> CalcProgram {
    proc_ref_unknown_signature_string_variant_byval_return_with_setup_program(
        dst_ty,
        vec![CalcInst::Box {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
            from: CalcTy::Str,
        }],
    )
}

fn proc_ref_unknown_signature_string_variant_byval_return_long_payload_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    proc_ref_unknown_signature_string_variant_byval_return_with_setup_program(
        dst_ty,
        vec![CalcInst::Box {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(CalcConst::I32(42)),
            from: CalcTy::Long,
        }],
    )
}

fn proc_ref_unknown_signature_string_variant_byval_variant_return_with_setup_program(
    mut setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_variant_return_program();
    program.funcs[1].locals = vec![
        local("payload", CalcTy::Variant, None),
        local("result", CalcTy::Variant, None),
    ];
    setup.push(CalcInst::CallProcRef {
        dst: Some(CalcPlace::Local(LocalId(1))),
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
    });
    program.funcs[1].blocks[0].instrs = setup;
    program
}

fn proc_ref_unknown_signature_string_variant_byval_variant_return_program() -> CalcProgram {
    proc_ref_unknown_signature_string_variant_byval_variant_return_with_setup_program(vec![
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
            from: CalcTy::Str,
        },
    ])
}

fn proc_ref_unknown_signature_string_variant_byval_variant_return_long_payload_program()
-> CalcProgram {
    proc_ref_unknown_signature_string_variant_byval_variant_return_with_setup_program(vec![
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(CalcConst::I32(42)),
            from: CalcTy::Long,
        },
    ])
}

fn proc_ref_unknown_signature_string_fixed_local_byval_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_sub_program();
    program.funcs[1].locals = vec![local("fixed", CalcTy::FixedStr(3), None)];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Coerce {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(CalcConst::Str("ab".to_string())),
            target: CalcCoerceTarget::FixedStr(3),
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_sub_program();
    program.globals.truncate(1);
    program.funcs[1].locals = vec![escaped_local("text", CalcTy::Str, None)];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByRef(CalcPlace::Local(LocalId(0)))],
        },
    ];
    program.funcs[2].name = "SetText".to_string();
    program.funcs[2].locals = vec![local(
        "text",
        CalcTy::Str,
        Some(calcvba_ir::CalcParamInfo {
            optional: false,
            by_ref: true,
            variadic: false,
            default: None,
        }),
    )];
    program.funcs[2].blocks[0].instrs = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(0)),
        value: CalcOperand::Const(CalcConst::Str("beta".to_string())),
    }];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_sub_with_setup_program(
    mut setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_sub_program();
    program.funcs[1].locals = vec![
        escaped_local("text", CalcTy::Str, None),
        local("payload", CalcTy::Variant, None),
    ];
    let mut instrs = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(0)),
        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
    }];
    instrs.append(&mut setup);
    instrs.push(CalcInst::CallProcRef {
        dst: None,
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![
            CalcArg::ByRef(CalcPlace::Local(LocalId(0))),
            CalcArg::ByVal(CalcOperand::local(LocalId(1))),
        ],
    });
    program.funcs[1].blocks[0].instrs = instrs;
    program.funcs[2].name = "ReplaceText".to_string();
    program.funcs[2].locals = vec![
        local(
            "text",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        ),
        local(
            "value",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ),
    ];
    program.funcs[2].param_count = 2;
    program.funcs[2].blocks[0].instrs = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(0)),
        value: CalcOperand::local(LocalId(1)),
    }];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_sub_program() -> CalcProgram {
    proc_ref_unknown_signature_string_byref_variant_byval_sub_with_setup_program(vec![
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::I32(42)),
            from: CalcTy::Long,
        },
    ])
}

fn variant_byte_payload_setup(dst: LocalId) -> Vec<CalcInst> {
    vec![
        CalcInst::Coerce {
            dst: CalcPlace::Temp(TempId(0)),
            src: CalcOperand::Const(CalcConst::I32(7)),
            target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Byte),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(dst),
            src: CalcOperand::temp(TempId(0)),
            from: CalcTy::Byte,
        },
    ]
}

fn proc_ref_unknown_signature_string_byref_variant_byval_byte_payload_setup() -> Vec<CalcInst> {
    variant_byte_payload_setup(LocalId(1))
}

fn with_byte_payload_temp(mut program: CalcProgram) -> CalcProgram {
    program.funcs[1].temps = vec![CalcTy::Byte];
    program
}

fn proc_ref_unknown_signature_string_variant_byval_byte_sub_program() -> CalcProgram {
    with_byte_payload_temp(
        proc_ref_unknown_signature_string_variant_byval_sub_with_setup_program(
            variant_byte_payload_setup(LocalId(0)),
        ),
    )
}

fn proc_ref_unknown_signature_string_variant_byval_byte_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    with_byte_payload_temp(
        proc_ref_unknown_signature_string_variant_byval_return_with_setup_program(
            dst_ty,
            variant_byte_payload_setup(LocalId(0)),
        ),
    )
}

fn proc_ref_unknown_signature_string_variant_byval_byte_variant_return_program() -> CalcProgram {
    with_byte_payload_temp(
        proc_ref_unknown_signature_string_variant_byval_variant_return_with_setup_program(
            variant_byte_payload_setup(LocalId(0)),
        ),
    )
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_byte_sub_program() -> CalcProgram {
    with_byte_payload_temp(
        proc_ref_unknown_signature_mixed_string_variant_byval_sub_with_setup_program(
            variant_byte_payload_setup(LocalId(1)),
        ),
    )
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_byte_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    with_byte_payload_temp(
        proc_ref_unknown_signature_mixed_string_variant_byval_return_with_setup_program(
            dst_ty,
            variant_byte_payload_setup(LocalId(1)),
        ),
    )
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_byte_variant_return_program() -> CalcProgram
{
    with_byte_payload_temp(
        proc_ref_unknown_signature_mixed_string_variant_byval_variant_return_with_setup_program(
            variant_byte_payload_setup(LocalId(1)),
        ),
    )
}

fn proc_ref_unknown_signature_two_string_variant_byval_byte_sub_program() -> CalcProgram {
    with_byte_payload_temp(
        proc_ref_unknown_signature_two_string_variant_byval_sub_with_second_setup_program(
            variant_byte_payload_setup(LocalId(1)),
        ),
    )
}

fn proc_ref_unknown_signature_two_string_variant_byval_byte_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    with_byte_payload_temp(
        proc_ref_unknown_signature_two_string_variant_byval_return_with_second_setup_program(
            dst_ty,
            variant_byte_payload_setup(LocalId(1)),
        ),
    )
}

fn proc_ref_unknown_signature_two_string_variant_byval_byte_variant_return_program() -> CalcProgram
{
    with_byte_payload_temp(
        proc_ref_unknown_signature_two_string_variant_byval_variant_return_with_second_setup_program(
            variant_byte_payload_setup(LocalId(1)),
        ),
    )
}

fn proc_ref_unknown_signature_string_byref_variant_byval_byte_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_variant_byval_sub_with_setup_program(
        proc_ref_unknown_signature_string_byref_variant_byval_byte_payload_setup(),
    );
    program.funcs[1].temps = vec![CalcTy::Byte];
    program
}

fn vba_conversion_import(member: &str) -> BundleImport {
    BundleImport {
        unit: "VBA".to_string(),
        token: ExportToken::ModuleFunc {
            module: "Conversion".to_string(),
            member: member.to_string(),
            kind: ProjectMemberKind::Method,
        },
    }
}

fn extern_payload_setup(dst: LocalId, src: CalcOperand) -> Vec<CalcInst> {
    vec![CalcInst::CallExtern {
        dst: Some(CalcPlace::Local(dst)),
        import: ImportId(0),
        args: vec![CalcArg::ByVal(src)],
    }]
}

fn with_vba_conversion_import(mut program: CalcProgram, member: &str) -> CalcProgram {
    program.imports = vec![vba_conversion_import(member)];
    program
}

fn proc_ref_unknown_signature_string_variant_byval_extern_payload_sub_program(
    member: &str,
    src: CalcOperand,
) -> CalcProgram {
    with_vba_conversion_import(
        proc_ref_unknown_signature_string_variant_byval_sub_with_setup_program(
            extern_payload_setup(LocalId(0), src),
        ),
        member,
    )
}

fn proc_ref_unknown_signature_string_variant_byval_extern_payload_return_program(
    member: &str,
    src: CalcOperand,
    dst_ty: CalcTy,
) -> CalcProgram {
    with_vba_conversion_import(
        proc_ref_unknown_signature_string_variant_byval_return_with_setup_program(
            dst_ty,
            extern_payload_setup(LocalId(0), src),
        ),
        member,
    )
}

fn proc_ref_unknown_signature_string_variant_byval_extern_payload_variant_return_program(
    member: &str,
    src: CalcOperand,
) -> CalcProgram {
    with_vba_conversion_import(
        proc_ref_unknown_signature_string_variant_byval_variant_return_with_setup_program(
            extern_payload_setup(LocalId(0), src),
        ),
        member,
    )
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_extern_payload_sub_program(
    member: &str,
    src: CalcOperand,
) -> CalcProgram {
    with_vba_conversion_import(
        proc_ref_unknown_signature_mixed_string_variant_byval_sub_with_setup_program(
            extern_payload_setup(LocalId(1), src),
        ),
        member,
    )
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_extern_payload_return_program(
    member: &str,
    src: CalcOperand,
    dst_ty: CalcTy,
) -> CalcProgram {
    with_vba_conversion_import(
        proc_ref_unknown_signature_mixed_string_variant_byval_return_with_setup_program(
            dst_ty,
            extern_payload_setup(LocalId(1), src),
        ),
        member,
    )
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_extern_payload_variant_return_program(
    member: &str,
    src: CalcOperand,
) -> CalcProgram {
    with_vba_conversion_import(
        proc_ref_unknown_signature_mixed_string_variant_byval_variant_return_with_setup_program(
            extern_payload_setup(LocalId(1), src),
        ),
        member,
    )
}

fn proc_ref_unknown_signature_two_string_variant_byval_extern_payload_sub_program(
    member: &str,
    src: CalcOperand,
) -> CalcProgram {
    with_vba_conversion_import(
        proc_ref_unknown_signature_two_string_variant_byval_sub_with_second_setup_program(
            extern_payload_setup(LocalId(1), src),
        ),
        member,
    )
}

fn proc_ref_unknown_signature_two_string_variant_byval_extern_payload_return_program(
    member: &str,
    src: CalcOperand,
    dst_ty: CalcTy,
) -> CalcProgram {
    with_vba_conversion_import(
        proc_ref_unknown_signature_two_string_variant_byval_return_with_second_setup_program(
            dst_ty,
            extern_payload_setup(LocalId(1), src),
        ),
        member,
    )
}

fn proc_ref_unknown_signature_two_string_variant_byval_extern_payload_variant_return_program(
    member: &str,
    src: CalcOperand,
) -> CalcProgram {
    with_vba_conversion_import(
        proc_ref_unknown_signature_two_string_variant_byval_variant_return_with_second_setup_program(
            extern_payload_setup(LocalId(1), src),
        ),
        member,
    )
}

fn proc_ref_unknown_signature_string_byref_variant_byval_extern_payload_sub_program(
    member: &str,
    src: CalcOperand,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_variant_byval_sub_with_setup_program(
        extern_payload_setup(LocalId(1), src),
    );
    program.imports = vec![vba_conversion_import(member)];
    program
}

fn proc_ref_unknown_signature_string_byref_return_program(dst_ty: CalcTy) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_sub_program();
    program.funcs[1].locals = vec![
        escaped_local("text", CalcTy::Str, None),
        local("result", dst_ty, None),
    ];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        },
        CalcInst::CallProcRef {
            dst: Some(CalcPlace::Local(LocalId(1))),
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByRef(CalcPlace::Local(LocalId(0)))],
        },
    ];
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2].name = "SetTextAndReturn".to_string();
    program.funcs[2].locals = vec![
        local(
            "text",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        ),
        local("SetTextAndReturn", CalcTy::Str, None),
    ];
    program.funcs[2].return_local = Some(LocalId(1));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(CalcConst::Str("beta".to_string())),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(1)),
            value: CalcOperand::local(LocalId(0)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_return_with_setup_program(
    dst_ty: CalcTy,
    setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_string_byref_variant_byval_sub_with_setup_program(setup);
    program.funcs[1].locals.push(local("result", dst_ty, None));
    if let Some(CalcInst::CallProcRef { dst, .. }) = program.funcs[1].blocks[0].instrs.last_mut() {
        *dst = Some(CalcPlace::Local(LocalId(2)));
    }
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2].name = "ReplaceTextAndReturn".to_string();
    program.funcs[2].locals = vec![
        local(
            "text",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        ),
        local(
            "value",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ),
        local("ReplaceTextAndReturn", CalcTy::Str, None),
    ];
    program.funcs[2].return_local = Some(LocalId(2));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(2)),
            value: CalcOperand::local(LocalId(0)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    proc_ref_unknown_signature_string_byref_variant_byval_return_with_setup_program(
        dst_ty,
        vec![CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::I32(42)),
            from: CalcTy::Long,
        }],
    )
}

fn proc_ref_unknown_signature_string_byref_variant_byval_byte_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_string_byref_variant_byval_return_with_setup_program(
            dst_ty,
            proc_ref_unknown_signature_string_byref_variant_byval_byte_payload_setup(),
        );
    program.funcs[1].temps = vec![CalcTy::Byte];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_extern_payload_return_program(
    member: &str,
    src: CalcOperand,
    dst_ty: CalcTy,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_string_byref_variant_byval_return_with_setup_program(
            dst_ty,
            extern_payload_setup(LocalId(1), src),
        );
    program.imports = vec![vba_conversion_import(member)];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_return_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_return_program(CalcTy::Variant);
    program.funcs[2].name = "SetTextAndReturnVariant".to_string();
    program.funcs[2].locals[1].name = "SetTextAndReturnVariant".to_string();
    program.funcs[2].locals[1].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(CalcConst::Str("beta".to_string())),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Str,
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_variant_return_with_setup_program(
    setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_string_byref_variant_byval_return_with_setup_program(
            CalcTy::Variant,
            setup,
        );
    program.funcs[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(2)),
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Str,
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_variant_return_program() -> CalcProgram {
    proc_ref_unknown_signature_string_byref_variant_byval_variant_return_with_setup_program(vec![
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::I32(42)),
            from: CalcTy::Long,
        },
    ])
}

fn proc_ref_unknown_signature_string_byref_variant_byval_byte_variant_return_program() -> CalcProgram
{
    let mut program =
        proc_ref_unknown_signature_string_byref_variant_byval_variant_return_with_setup_program(
            proc_ref_unknown_signature_string_byref_variant_byval_byte_payload_setup(),
        );
    program.funcs[1].temps = vec![CalcTy::Byte];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_extern_payload_variant_return_program(
    member: &str,
    src: CalcOperand,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_string_byref_variant_byval_variant_return_with_setup_program(
            extern_payload_setup(LocalId(1), src),
        );
    program.imports = vec![vba_conversion_import(member)];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_function_statement_with_setup_program(
    setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_string_byref_variant_byval_sub_with_setup_program(setup);
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2].name = "ReplaceTextAndReturn".to_string();
    program.funcs[2]
        .locals
        .push(local("ReplaceTextAndReturn", CalcTy::Str, None));
    program.funcs[2].return_local = Some(LocalId(2));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(2)),
            value: CalcOperand::local(LocalId(0)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_variant_byval_variant_function_statement_with_setup_program(
    setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_string_byref_variant_byval_function_statement_with_setup_program(
            setup,
        );
    program.funcs[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(2)),
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Str,
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_string_byval_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_sub_program();
    program.funcs[1].locals = vec![
        escaped_local("text", CalcTy::Str, None),
        local("value", CalcTy::Str, None),
    ];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(1)),
            value: CalcOperand::Const(CalcConst::Str("gamma".to_string())),
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![
                CalcArg::ByRef(CalcPlace::Local(LocalId(0))),
                CalcArg::ByVal(CalcOperand::local(LocalId(1))),
            ],
        },
    ];
    program.funcs[2].name = "ReplaceText".to_string();
    program.funcs[2].locals = vec![
        local(
            "text",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        ),
        local(
            "value",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ),
    ];
    program.funcs[2].param_count = 2;
    program.funcs[2].blocks[0].instrs = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(0)),
        value: CalcOperand::local(LocalId(1)),
    }];
    program
}

fn proc_ref_unknown_signature_string_byref_string_byval_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_string_byval_sub_program();
    program.funcs[1].locals.push(local("result", dst_ty, None));
    if let Some(CalcInst::CallProcRef { dst, .. }) = program.funcs[1].blocks[0].instrs.last_mut() {
        *dst = Some(CalcPlace::Local(LocalId(2)));
    }
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2].name = "ReplaceTextAndReturn".to_string();
    program.funcs[2]
        .locals
        .push(local("ReplaceTextAndReturn", CalcTy::Str, None));
    program.funcs[2].return_local = Some(LocalId(2));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(2)),
            value: CalcOperand::local(LocalId(0)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_string_byval_variant_return_program() -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_string_byref_string_byval_return_program(CalcTy::Variant);
    program.funcs[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(2)),
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Str,
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_string_literal_byval_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_string_byval_sub_program();
    program.funcs[1].locals = vec![escaped_local("text", CalcTy::Str, None)];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![
                CalcArg::ByRef(CalcPlace::Local(LocalId(0))),
                CalcArg::ByVal(CalcOperand::Const(CalcConst::Str("delta".to_string()))),
            ],
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_static_byval_return_program(
    mut program: CalcProgram,
    dst_ty: CalcTy,
) -> CalcProgram {
    let result_id = LocalId(program.funcs[1].locals.len());
    program.funcs[1].locals.push(local("result", dst_ty, None));
    if let Some(CalcInst::CallProcRef { dst, .. }) = program.funcs[1].blocks[0].instrs.last_mut() {
        *dst = Some(CalcPlace::Local(result_id));
    }
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2].name = "ReplaceTextAndReturn".to_string();
    program.funcs[2]
        .locals
        .push(local("ReplaceTextAndReturn", CalcTy::Str, None));
    program.funcs[2].return_local = Some(LocalId(2));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(2)),
            value: CalcOperand::local(LocalId(0)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_static_byval_variant_return_program(
    program: CalcProgram,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_static_byval_return_program(
        program,
        CalcTy::Variant,
    );
    program.funcs[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(2)),
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Str,
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_static_byval_function_statement_program(
    mut program: CalcProgram,
) -> CalcProgram {
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2].name = "ReplaceTextAndReturn".to_string();
    program.funcs[2]
        .locals
        .push(local("ReplaceTextAndReturn", CalcTy::Str, None));
    program.funcs[2].return_local = Some(LocalId(2));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(2)),
            value: CalcOperand::local(LocalId(0)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_static_byval_variant_function_statement_program(
    program: CalcProgram,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_string_byref_static_byval_function_statement_program(program);
    program.funcs[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].name = "ReplaceTextAndReturnVariant".to_string();
    program.funcs[2].locals[2].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(2)),
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Str,
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_string_byval_function_statement_program() -> CalcProgram
{
    proc_ref_unknown_signature_string_byref_static_byval_function_statement_program(
        proc_ref_unknown_signature_string_byref_string_byval_sub_program(),
    )
}

fn proc_ref_unknown_signature_string_byref_string_byval_variant_function_statement_program()
-> CalcProgram {
    proc_ref_unknown_signature_string_byref_static_byval_variant_function_statement_program(
        proc_ref_unknown_signature_string_byref_string_byval_sub_program(),
    )
}

fn proc_ref_unknown_signature_string_byref_string_literal_byval_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    proc_ref_unknown_signature_string_byref_static_byval_return_program(
        proc_ref_unknown_signature_string_byref_string_literal_byval_sub_program(),
        dst_ty,
    )
}

fn proc_ref_unknown_signature_string_byref_string_literal_byval_variant_return_program()
-> CalcProgram {
    proc_ref_unknown_signature_string_byref_static_byval_variant_return_program(
        proc_ref_unknown_signature_string_byref_string_literal_byval_sub_program(),
    )
}

fn proc_ref_unknown_signature_string_byref_string_literal_byval_function_statement_program()
-> CalcProgram {
    proc_ref_unknown_signature_string_byref_static_byval_function_statement_program(
        proc_ref_unknown_signature_string_byref_string_literal_byval_sub_program(),
    )
}

fn proc_ref_unknown_signature_string_byref_string_literal_byval_variant_function_statement_program()
-> CalcProgram {
    proc_ref_unknown_signature_string_byref_static_byval_variant_function_statement_program(
        proc_ref_unknown_signature_string_byref_string_literal_byval_sub_program(),
    )
}

fn proc_ref_unknown_signature_string_byref_fixed_string_byval_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byref_string_byval_sub_program();
    program.funcs[1].locals = vec![
        escaped_local("text", CalcTy::Str, None),
        local("fixed", CalcTy::FixedStr(3), None),
    ];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        },
        CalcInst::Coerce {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::Str("xy".to_string())),
            target: CalcCoerceTarget::FixedStr(3),
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![
                CalcArg::ByRef(CalcPlace::Local(LocalId(0))),
                CalcArg::ByVal(CalcOperand::local(LocalId(1))),
            ],
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byref_fixed_string_byval_return_program(
    dst_ty: CalcTy,
) -> CalcProgram {
    proc_ref_unknown_signature_string_byref_static_byval_return_program(
        proc_ref_unknown_signature_string_byref_fixed_string_byval_sub_program(),
        dst_ty,
    )
}

fn proc_ref_unknown_signature_string_byref_fixed_string_byval_variant_return_program() -> CalcProgram
{
    proc_ref_unknown_signature_string_byref_static_byval_variant_return_program(
        proc_ref_unknown_signature_string_byref_fixed_string_byval_sub_program(),
    )
}

fn proc_ref_unknown_signature_string_byref_fixed_string_byval_function_statement_program()
-> CalcProgram {
    proc_ref_unknown_signature_string_byref_static_byval_function_statement_program(
        proc_ref_unknown_signature_string_byref_fixed_string_byval_sub_program(),
    )
}

fn proc_ref_unknown_signature_string_byref_fixed_string_byval_variant_function_statement_program()
-> CalcProgram {
    proc_ref_unknown_signature_string_byref_static_byval_variant_function_statement_program(
        proc_ref_unknown_signature_string_byref_fixed_string_byval_sub_program(),
    )
}

fn proc_ref_unknown_signature_mixed_long_string_byval_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_sub_program();
    program.funcs[1].locals.clear();
    program.funcs[1].blocks[0].instrs = vec![CalcInst::CallProcRef {
        dst: None,
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![
            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(1))),
            CalcArg::ByVal(CalcOperand::Const(CalcConst::Str("alpha".to_string()))),
        ],
    }];
    program
}

fn proc_ref_unknown_signature_string_byval_function_statement_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_sub_program();
    program.funcs[2].name = "StoreAndReturnText".to_string();
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2]
        .locals
        .push(local("StoreAndReturnText", CalcTy::Str, None));
    program.funcs[2].return_local = Some(LocalId(1));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(1)),
            value: CalcOperand::local(LocalId(0)),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(1)),
            value: CalcOperand::local(LocalId(0)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_string_byval_variant_function_statement_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_string_byval_function_statement_program();
    program.funcs[2].name = "StoreAndReturnTextVariant".to_string();
    program.funcs[2].locals[1].name = "StoreAndReturnTextVariant".to_string();
    program.funcs[2].locals[1].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(1)),
            value: CalcOperand::local(LocalId(0)),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Str,
        },
    ];
    program
}

fn proc_ref_unknown_signature_two_string_byval_sub_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("first", CalcTy::Str, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                    },
                    CalcInst::CallProcRef {
                        dst: None,
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: vec![
                            CalcArg::ByVal(CalcOperand::local(LocalId(0))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::Str("beta".to_string()))),
                        ],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let store_second = CalcFunc {
        lines: Default::default(),
        name: "StoreSecond".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local(
                "first",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local(
                "second",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
        ],
        temps: Vec::new(),
        param_count: 2,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Global(GlobalId(1)),
                    value: CalcOperand::local(LocalId(1)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, store_second],
        globals: vec![
            CalcGlobal {
                name: "f".to_string(),
                ty: CalcTy::ProcRef,
                array_element: None,
            },
            CalcGlobal {
                name: "result".to_string(),
                ty: CalcTy::Str,
                array_element: None,
            },
        ],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_two_string_variant_byval_sub_with_second_setup_program(
    mut second_setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_two_string_byval_sub_program();
    program.funcs[1].locals = vec![
        local("first_payload", CalcTy::Variant, None),
        local("second_payload", CalcTy::Variant, None),
    ];
    let mut instrs = vec![CalcInst::Box {
        dst: CalcPlace::Local(LocalId(0)),
        src: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
        from: CalcTy::Str,
    }];
    instrs.append(&mut second_setup);
    instrs.push(CalcInst::CallProcRef {
        dst: None,
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![
            CalcArg::ByVal(CalcOperand::local(LocalId(0))),
            CalcArg::ByVal(CalcOperand::local(LocalId(1))),
        ],
    });
    program.funcs[1].blocks[0].instrs = instrs;
    program
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_sub_with_setup_program(
    mut setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_two_string_byval_sub_program();
    program.funcs[1].locals = vec![
        local("first", CalcTy::Str, None),
        local("second_payload", CalcTy::Variant, None),
    ];
    let mut instrs = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(0)),
        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
    }];
    instrs.append(&mut setup);
    instrs.push(CalcInst::CallProcRef {
        dst: None,
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![
            CalcArg::ByVal(CalcOperand::local(LocalId(0))),
            CalcArg::ByVal(CalcOperand::local(LocalId(1))),
        ],
    });
    program.funcs[1].blocks[0].instrs = instrs;
    program
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_sub_program() -> CalcProgram {
    proc_ref_unknown_signature_mixed_string_variant_byval_sub_with_setup_program(vec![
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::Str("beta".to_string())),
            from: CalcTy::Str,
        },
    ])
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_function_statement_program() -> CalcProgram
{
    proc_ref_unknown_signature_mixed_string_variant_byval_function_statement_with_setup_program(
        vec![CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::Str("beta".to_string())),
            from: CalcTy::Str,
        }],
    )
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_function_statement_with_setup_program(
    setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_mixed_string_variant_byval_sub_with_setup_program(setup);
    program.funcs[2].name = "StoreSecondAndReturnText".to_string();
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2]
        .locals
        .push(local("StoreSecondAndReturnText", CalcTy::Str, None));
    program.funcs[2].return_local = Some(LocalId(2));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(1)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(2)),
            value: CalcOperand::local(LocalId(1)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_variant_function_statement_program()
-> CalcProgram {
    proc_ref_unknown_signature_mixed_string_variant_byval_variant_function_statement_with_setup_program(
        vec![CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::Const(CalcConst::Str("beta".to_string())),
            from: CalcTy::Str,
        }],
    )
}

fn proc_ref_unknown_signature_mixed_string_variant_byval_variant_function_statement_with_setup_program(
    setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_mixed_string_variant_byval_function_statement_with_setup_program(
            setup,
        );
    program.funcs[2].name = "StoreSecondAndReturnTextVariant".to_string();
    program.funcs[2].locals[2].name = "StoreSecondAndReturnTextVariant".to_string();
    program.funcs[2].locals[2].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(1)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(2)),
            src: CalcOperand::local(LocalId(1)),
            from: CalcTy::Str,
        },
    ];
    program
}

fn proc_ref_unknown_signature_two_string_variant_byval_function_statement_with_second_setup_program(
    second_setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_two_string_variant_byval_sub_with_second_setup_program(
            second_setup,
        );
    program.funcs[2].name = "StoreSecondAndReturnText".to_string();
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2]
        .locals
        .push(local("StoreSecondAndReturnText", CalcTy::Str, None));
    program.funcs[2].return_local = Some(LocalId(2));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(1)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(2)),
            value: CalcOperand::local(LocalId(1)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_two_string_variant_byval_variant_function_statement_with_second_setup_program(
    second_setup: Vec<CalcInst>,
) -> CalcProgram {
    let mut program =
        proc_ref_unknown_signature_two_string_variant_byval_function_statement_with_second_setup_program(
            second_setup,
        );
    program.funcs[2].name = "StoreSecondAndReturnTextVariant".to_string();
    program.funcs[2].locals[2].name = "StoreSecondAndReturnTextVariant".to_string();
    program.funcs[2].locals[2].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(1)),
            value: CalcOperand::local(LocalId(1)),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(2)),
            src: CalcOperand::local(LocalId(1)),
            from: CalcTy::Str,
        },
    ];
    program
}

fn proc_ref_unknown_signature_long_return_to_variant_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("value", CalcTy::Variant, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: Some(CalcPlace::Local(LocalId(0))),
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: Vec::new(),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let forty_two = CalcFunc {
        lines: Default::default(),
        name: "FortyTwo".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("FortyTwo", CalcTy::Long, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::I32(42)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, forty_two],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_variant_return_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("value", CalcTy::Variant, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: Some(CalcPlace::Local(LocalId(0))),
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: Vec::new(),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let give_variant = CalcFunc {
        lines: Default::default(),
        name: "GiveVariant".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("GiveVariant", CalcTy::Variant, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Box {
                    dst: CalcPlace::Local(LocalId(0)),
                    src: CalcOperand::Const(CalcConst::I32(42)),
                    from: CalcTy::Long,
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, give_variant],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_double_return_to_variant_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("value", CalcTy::Variant, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: Some(CalcPlace::Local(LocalId(0))),
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: Vec::new(),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let half = CalcFunc {
        lines: Default::default(),
        name: "Half".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("Half", CalcTy::Double, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, half],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_double_return_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("value", CalcTy::Double, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: Some(CalcPlace::Local(LocalId(0))),
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: Vec::new(),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let half = CalcFunc {
        lines: Default::default(),
        name: "Half".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("Half", CalcTy::Double, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, half],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_no_arg_return_program(
    return_ty: CalcTy,
    dst_ty: CalcTy,
    value: CalcConst,
) -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("value", dst_ty, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: Some(CalcPlace::Local(LocalId(0))),
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: Vec::new(),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let return_value_inst = if matches!(return_ty, CalcTy::Byte) {
        CalcInst::Coerce {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(value),
            target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Byte),
        }
    } else {
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(value),
        }
    };
    let ret = CalcFunc {
        lines: Default::default(),
        name: "ReturnValue".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local("ReturnValue", return_ty, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![return_value_inst],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, ret],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_no_arg_function_statement_program(
    name: &str,
    return_ty: CalcTy,
    result_ty: CalcTy,
    callee_instrs: Vec<CalcInst>,
) -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: None,
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: Vec::new(),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let callee = CalcFunc {
        lines: Default::default(),
        name: name.to_string(),
        kind: ProcedureKind::Function,
        locals: vec![local(name, return_ty, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: callee_instrs,
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, callee],
        globals: vec![
            CalcGlobal {
                name: "f".to_string(),
                ty: CalcTy::ProcRef,
                array_element: None,
            },
            CalcGlobal {
                name: "result".to_string(),
                ty: result_ty,
                array_element: None,
            },
        ],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_no_arg_long_function_statement_program() -> CalcProgram {
    proc_ref_unknown_signature_no_arg_function_statement_program(
        "StoreAndReturn",
        CalcTy::Long,
        CalcTy::Long,
        vec![
            CalcInst::Assign {
                dst: CalcPlace::Global(GlobalId(1)),
                value: CalcOperand::Const(CalcConst::I32(42)),
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::I32(42)),
            },
        ],
    )
}

fn proc_ref_unknown_signature_no_arg_string_function_statement_program() -> CalcProgram {
    proc_ref_unknown_signature_no_arg_function_statement_program(
        "StoreAndReturnText",
        CalcTy::Str,
        CalcTy::Str,
        vec![
            CalcInst::Assign {
                dst: CalcPlace::Global(GlobalId(1)),
                value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
            },
            CalcInst::Assign {
                dst: CalcPlace::Local(LocalId(0)),
                value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
            },
        ],
    )
}

fn proc_ref_unknown_signature_no_arg_variant_function_statement_program() -> CalcProgram {
    proc_ref_unknown_signature_no_arg_function_statement_program(
        "StoreAndReturnVariant",
        CalcTy::Variant,
        CalcTy::Long,
        vec![
            CalcInst::Assign {
                dst: CalcPlace::Global(GlobalId(1)),
                value: CalcOperand::Const(CalcConst::I32(42)),
            },
            CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::I32(42)),
                from: CalcTy::Long,
            },
        ],
    )
}

fn proc_ref_unknown_signature_no_arg_scalar_function_statement_program(
    name: &str,
    return_ty: CalcTy,
    return_inst: CalcInst,
) -> CalcProgram {
    proc_ref_unknown_signature_no_arg_function_statement_program(
        name,
        return_ty,
        CalcTy::Long,
        vec![
            CalcInst::Assign {
                dst: CalcPlace::Global(GlobalId(1)),
                value: CalcOperand::Const(CalcConst::I32(42)),
            },
            return_inst,
        ],
    )
}

fn proc_ref_unknown_signature_long_sub_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: None,
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(42)))],
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let store_value = CalcFunc {
        lines: Default::default(),
        name: "StoreValue".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "value",
            CalcTy::Long,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Global(GlobalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, store_value],
        globals: vec![
            CalcGlobal {
                name: "f".to_string(),
                ty: CalcTy::ProcRef,
                array_element: None,
            },
            CalcGlobal {
                name: "result".to_string(),
                ty: CalcTy::Long,
                array_element: None,
            },
        ],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_long_sub_with_byval_arg_program(arg: CalcOperand) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_sub_program();
    program.funcs[1].blocks[0].instrs = vec![CalcInst::CallProcRef {
        dst: None,
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![CalcArg::ByVal(arg)],
    }];
    program
}

fn proc_ref_unknown_signature_scalar_local_byval_long_sub_program(
    name: &str,
    ty: CalcTy,
    value: CalcOperand,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_sub_program();
    program.funcs[1].locals = vec![local(name, ty, None)];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value,
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
        },
    ];
    program
}

fn proc_ref_unknown_signature_bool_local_byval_long_sub_program() -> CalcProgram {
    proc_ref_unknown_signature_scalar_local_byval_long_sub_program(
        "flag",
        CalcTy::Bool,
        CalcOperand::Const(CalcConst::Bool(true)),
    )
}

fn proc_ref_unknown_signature_byte_local_byval_long_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_sub_program();
    program.funcs[1].locals = vec![local("byte_value", CalcTy::Byte, None)];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Coerce {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(CalcConst::I32(7)),
            target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Byte),
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
        },
    ];
    program
}

fn proc_ref_unknown_signature_variant_byval_long_sub_program(
    src: CalcOperand,
    from: CalcTy,
) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_sub_program();
    program.funcs[1].locals = vec![local("payload", CalcTy::Variant, None)];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(0)),
            src,
            from,
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
        },
    ];
    program
}

fn proc_ref_unknown_signature_byte_variant_byval_long_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_sub_program();
    program.funcs[1].locals = vec![
        local("byte_value", CalcTy::Byte, None),
        local("payload", CalcTy::Variant, None),
    ];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Coerce {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(CalcConst::I32(7)),
            target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Byte),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Byte,
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(1)))],
        },
    ];
    program
}

fn proc_ref_unknown_signature_two_long_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_sub_program();
    program.funcs[1].blocks[0].instrs = vec![CalcInst::CallProcRef {
        dst: None,
        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
        args: vec![
            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(40))),
            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(2))),
        ],
    }];
    program.funcs[2].name = "StoreSum".to_string();
    program.funcs[2].locals = vec![
        local(
            "left",
            CalcTy::Long,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ),
        local(
            "right",
            CalcTy::Long,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ),
    ];
    program.funcs[2].temps = vec![CalcTy::Long];
    program.funcs[2].param_count = 2;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Arith {
            dst: CalcPlace::Temp(TempId(0)),
            op: ArithOp::Add,
            lhs: CalcOperand::local(LocalId(0)),
            rhs: CalcOperand::local(LocalId(1)),
            mode: NumericMode::Checked(NumericCoerceTarget::Long),
        },
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(1)),
            value: CalcOperand::Use(CalcPlace::Temp(TempId(0))),
        },
    ];
    program
}

fn proc_ref_unknown_signature_long_function_statement_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_sub_program();
    program.funcs[2].name = "StoreAndReturn".to_string();
    program.funcs[2].kind = ProcedureKind::Function;
    program.funcs[2].locals = vec![
        local(
            "value",
            CalcTy::Long,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ),
        local("StoreAndReturn", CalcTy::Long, None),
    ];
    program.funcs[2].return_local = Some(LocalId(1));
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(1)),
            value: CalcOperand::local(LocalId(0)),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(1)),
            value: CalcOperand::local(LocalId(0)),
        },
    ];
    program
}

fn proc_ref_unknown_signature_long_variant_function_statement_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_function_statement_program();
    program.funcs[2].name = "StoreAndReturnVariant".to_string();
    program.funcs[2].locals[1].name = "StoreAndReturnVariant".to_string();
    program.funcs[2].locals[1].ty = CalcTy::Variant;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Global(GlobalId(1)),
            value: CalcOperand::local(LocalId(0)),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(1)),
            src: CalcOperand::local(LocalId(0)),
            from: CalcTy::Long,
        },
    ];
    program
}

fn proc_ref_unknown_signature_long_byref_sub_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![escaped_local("value", CalcTy::Long, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::I32(41)),
                    },
                    CalcInst::CallProcRef {
                        dst: None,
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: vec![CalcArg::ByRef(CalcPlace::Local(LocalId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let set_value = CalcFunc {
        lines: Default::default(),
        name: "SetValue".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "value",
            CalcTy::Long,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::I32(42)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, set_value],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_long_byref_byval_sub_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_byref_sub_program();
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(CalcConst::I32(40)),
        },
        CalcInst::CallProcRef {
            dst: None,
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![
                CalcArg::ByRef(CalcPlace::Local(LocalId(0))),
                CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(2))),
            ],
        },
    ];
    program.funcs[2].name = "AddAndStoreSub".to_string();
    program.funcs[2].locals = vec![
        local(
            "value",
            CalcTy::Long,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        ),
        local(
            "delta",
            CalcTy::Long,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
        ),
    ];
    program.funcs[2].temps = vec![CalcTy::Long];
    program.funcs[2].param_count = 2;
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Arith {
            dst: CalcPlace::Temp(TempId(0)),
            op: ArithOp::Add,
            lhs: CalcOperand::local(LocalId(0)),
            rhs: CalcOperand::local(LocalId(1)),
            mode: NumericMode::Checked(NumericCoerceTarget::Long),
        },
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Use(CalcPlace::Temp(TempId(0))),
        },
    ];
    program
}

fn proc_ref_unknown_signature_long_return_program(dst_ty: CalcTy) -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("result", dst_ty, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: Some(CalcPlace::Local(LocalId(0))),
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(42)))],
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let echo_long = CalcFunc {
        lines: Default::default(),
        name: "EchoLong".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                CalcTy::Long,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoLong", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, echo_long],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_long_variant_arg_return_program(dst_ty: CalcTy) -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_return_program(dst_ty.clone());
    program.funcs[1].locals = vec![
        local("payload", CalcTy::Variant, None),
        local("result", dst_ty, None),
    ];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(CalcConst::I32(42)),
            from: CalcTy::Long,
        },
        CalcInst::CallProcRef {
            dst: Some(CalcPlace::Local(LocalId(1))),
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
        },
    ];
    program
}

fn proc_ref_unknown_signature_variant_arg_variant_return_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_long_arg_variant_return_program();
    program.funcs[1].locals = vec![
        local("payload", CalcTy::Variant, None),
        local("result", CalcTy::Variant, None),
    ];
    program.funcs[1].blocks[0].instrs = vec![
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(0)),
            src: CalcOperand::Const(CalcConst::I32(42)),
            from: CalcTy::Long,
        },
        CalcInst::CallProcRef {
            dst: Some(CalcPlace::Local(LocalId(1))),
            target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
            args: vec![CalcArg::ByVal(CalcOperand::local(LocalId(0)))],
        },
    ];
    program
}

fn proc_ref_unknown_signature_long_arg_variant_return_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("result", CalcTy::Variant, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: Some(CalcPlace::Local(LocalId(0))),
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(42)))],
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let echo_variant = CalcFunc {
        lines: Default::default(),
        name: "EchoVariant".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                CalcTy::Long,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoVariant", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Box {
                    dst: CalcPlace::Local(LocalId(1)),
                    src: CalcOperand::local(LocalId(0)),
                    from: CalcTy::Long,
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, echo_variant],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_two_long_return_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local("result", CalcTy::Long, None)],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::CallProcRef {
                    dst: Some(CalcPlace::Local(LocalId(0))),
                    target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                    args: vec![
                        CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(40))),
                        CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(2))),
                    ],
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let add_longs = CalcFunc {
        lines: Default::default(),
        name: "AddLongs".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "left",
                CalcTy::Long,
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local(
                "right",
                CalcTy::Long,
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("AddLongs", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 2,
        return_local: Some(LocalId(2)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Arith {
                    dst: CalcPlace::Local(LocalId(2)),
                    op: ArithOp::Add,
                    lhs: CalcOperand::local(LocalId(0)),
                    rhs: CalcOperand::local(LocalId(1)),
                    mode: NumericMode::Checked(NumericCoerceTarget::Long),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, add_longs],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_two_long_variant_return_program() -> CalcProgram {
    let mut program = proc_ref_unknown_signature_two_long_return_program();
    program.funcs[1].locals[0].ty = CalcTy::Variant;
    program.funcs[2].name = "AddLongsVariant".to_string();
    program.funcs[2].locals[2].name = "AddLongsVariant".to_string();
    program.funcs[2].locals[2].ty = CalcTy::Variant;
    program.funcs[2].temps = vec![CalcTy::Long];
    program.funcs[2].blocks[0].instrs = vec![
        CalcInst::Arith {
            dst: CalcPlace::Temp(TempId(0)),
            op: ArithOp::Add,
            lhs: CalcOperand::local(LocalId(0)),
            rhs: CalcOperand::local(LocalId(1)),
            mode: NumericMode::Checked(NumericCoerceTarget::Long),
        },
        CalcInst::Box {
            dst: CalcPlace::Local(LocalId(2)),
            src: CalcOperand::Use(CalcPlace::Temp(TempId(0))),
            from: CalcTy::Long,
        },
    ];
    program
}

fn proc_ref_unknown_signature_long_byref_return_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            escaped_local("value", CalcTy::Long, None),
            local("result", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::I32(40)),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: vec![
                            CalcArg::ByRef(CalcPlace::Local(LocalId(0))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(2))),
                        ],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let add_and_store = CalcFunc {
        lines: Default::default(),
        name: "AddAndStore".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                CalcTy::Long,
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: true,
                    variadic: false,
                    default: None,
                }),
            ),
            local(
                "delta",
                CalcTy::Long,
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("AddAndStore", CalcTy::Long, None),
        ],
        temps: Vec::new(),
        param_count: 2,
        return_local: Some(LocalId(2)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Arith {
                        dst: CalcPlace::Local(LocalId(0)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::local(LocalId(0)),
                        rhs: CalcOperand::local(LocalId(1)),
                        mode: NumericMode::Checked(NumericCoerceTarget::Long),
                    },
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(2)),
                        value: CalcOperand::local(LocalId(0)),
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, add_and_store],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_unknown_signature_long_byref_variant_return_program() -> CalcProgram {
    let init = CalcFunc {
        lines: Default::default(),
        name: "__GlobalInit".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::LoadProcRef {
                    dst: CalcPlace::Global(GlobalId(0)),
                    proc: FuncId(2),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            escaped_local("value", CalcTy::Long, None),
            local("result", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::I32(40)),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::Use(CalcPlace::Global(GlobalId(0))),
                        args: vec![
                            CalcArg::ByRef(CalcPlace::Local(LocalId(0))),
                            CalcArg::ByVal(CalcOperand::Const(CalcConst::I32(2))),
                        ],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let add_and_store_variant = CalcFunc {
        lines: Default::default(),
        name: "AddAndStoreVariant".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                CalcTy::Long,
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: true,
                    variadic: false,
                    default: None,
                }),
            ),
            local(
                "delta",
                CalcTy::Long,
                Some(CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("AddAndStoreVariant", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 2,
        return_local: Some(LocalId(2)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Arith {
                        dst: CalcPlace::Local(LocalId(0)),
                        op: ArithOp::Add,
                        lhs: CalcOperand::local(LocalId(0)),
                        rhs: CalcOperand::local(LocalId(1)),
                        mode: NumericMode::Checked(NumericCoerceTarget::Long),
                    },
                    CalcInst::Box {
                        dst: CalcPlace::Local(LocalId(2)),
                        src: CalcOperand::local(LocalId(0)),
                        from: CalcTy::Long,
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![init, main, add_and_store_variant],
        globals: vec![CalcGlobal {
            name: "f".to_string(),
            ty: CalcTy::ProcRef,
            array_element: None,
        }],
        entry: Some(FuncId(1)),
        global_initializer: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_string_return_to_variant_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            local("f", CalcTy::ProcRef, None),
            local("value", CalcTy::Variant, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(0)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: Some(CalcPlace::Local(LocalId(1))),
                        target: CalcOperand::local(LocalId(0)),
                        args: vec![CalcArg::ByVal(CalcOperand::Const(CalcConst::Str(
                            "alpha".to_string(),
                        )))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let echo_string = CalcFunc {
        lines: Default::default(),
        name: "EchoString".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![
            local(
                "value",
                CalcTy::Str,
                Some(calcvba_ir::CalcParamInfo {
                    optional: false,
                    by_ref: false,
                    variadic: false,
                    default: None,
                }),
            ),
            local("EchoString", CalcTy::Str, None),
        ],
        temps: Vec::new(),
        param_count: 1,
        return_local: Some(LocalId(1)),
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(1)),
                    value: CalcOperand::local(LocalId(0)),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, echo_string],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_string_byref_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            escaped_local("value", CalcTy::Str, None),
            local("f", CalcTy::ProcRef, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                    },
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(1)),
                        proc: FuncId(1),
                    },
                    CalcInst::CallProcRef {
                        dst: None,
                        target: CalcOperand::local(LocalId(1)),
                        args: vec![CalcArg::ByRef(CalcPlace::Local(LocalId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let set_string = CalcFunc {
        lines: Default::default(),
        name: "SetString".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "value",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Str("beta".to_string())),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, set_string],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

fn proc_ref_ambiguous_same_signature_string_byref_program() -> CalcProgram {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![
            escaped_local("value", CalcTy::Str, None),
            local("f", CalcTy::ProcRef, None),
        ],
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![
                    CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::Str("alpha".to_string())),
                    },
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(1)),
                        proc: FuncId(1),
                    },
                    CalcInst::LoadProcRef {
                        dst: CalcPlace::Local(LocalId(1)),
                        proc: FuncId(2),
                    },
                    CalcInst::CallProcRef {
                        dst: None,
                        target: CalcOperand::local(LocalId(1)),
                        args: vec![CalcArg::ByRef(CalcPlace::Local(LocalId(0)))],
                    },
                ],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let set_alpha = CalcFunc {
        lines: Default::default(),
        name: "SetAlpha".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "value",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Str("gamma".to_string())),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    let set_beta = CalcFunc {
        lines: Default::default(),
        name: "SetBeta".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![local(
            "value",
            CalcTy::Str,
            Some(calcvba_ir::CalcParamInfo {
                optional: false,
                by_ref: true,
                variadic: false,
                default: None,
            }),
        )],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![
            CalcBlock {
                id: BlockId(0),
                instrs: vec![CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Str("beta".to_string())),
                }],
                fault_target: Some(BlockId(1)),
                terminator: CalcTerminator::Return,
            },
            CalcBlock {
                id: BlockId(1),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::FaultDispatch {
                    resume: BlockId(0),
                    resume_next: BlockId(2),
                },
            },
            CalcBlock {
                id: BlockId(2),
                instrs: Vec::new(),
                fault_target: None,
                terminator: CalcTerminator::Return,
            },
        ],
        entry: BlockId(0),
    };
    CalcProgram {
        funcs: vec![main, set_alpha, set_beta],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    }
}

#[test]
fn jit_call_proc_ref_dispatches_through_address_of() {
    let program = proc_ref_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(2).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.get(1).and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_two_long_arguments() {
    let program = proc_ref_two_arg_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_four_long_arguments() {
    let program = proc_ref_four_arg_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(10));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_five_long_arguments() {
    let program = proc_ref_five_arg_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(15));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_known_double_return() {
    let program = proc_ref_double_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_f64), Some(21.25));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_known_long_return_to_variant() {
    let program = proc_ref_long_return_to_variant_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_ambiguous_same_signature_double_return() {
    let program = proc_ref_ambiguous_same_signature_double_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_f64), Some(23.0));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_ambiguous_same_signature_double_return_to_variant() {
    let program = proc_ref_ambiguous_same_signature_double_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(2).and_then(Variant::as_f64), Some(24.5));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_known_currency_byref() {
    let program = proc_ref_currency_byref_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .first()
            .and_then(Variant::as_currency_scaled_i64),
        Some(125_000)
    );
    assert_eq!(
        outcome.values.get(1).and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_known_string_return() {
    let program = proc_ref_string_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_ambiguous_same_signature_string_return() {
    let program = proc_ref_ambiguous_same_signature_string_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_ambiguous_same_signature_string_byval_return() {
    let program = proc_ref_ambiguous_same_signature_string_byval_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_ambiguous_same_signature_string_return_to_variant() {
    let program = proc_ref_ambiguous_same_signature_string_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_known_string_return_to_variant() {
    let program = proc_ref_string_return_to_variant_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_return() {
    let program = proc_ref_unknown_signature_string_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_return_to_variant() {
    let program = proc_ref_unknown_signature_string_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byval_return() {
    let program = proc_ref_unknown_signature_string_byval_return_program(CalcTy::Str);
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_two_string_byval_return() {
    let program = proc_ref_unknown_signature_two_string_byval_return_program(CalcTy::Str);
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_two_string_byval_return_to_variant() {
    let program = proc_ref_unknown_signature_two_string_byval_return_program(CalcTy::Variant);
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_two_string_variant_byval_return() {
    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let program = proc_ref_unknown_signature_two_string_variant_byval_return_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("beta".to_string())
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_two_string_variant_byval_selected_payloads() {
    let cases = vec![
        (
            "long",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I32(42)),
                from: CalcTy::Long,
            }],
            "42",
        ),
        (
            "bool",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Bool(true)),
                from: CalcTy::Bool,
            }],
            "True",
        ),
        (
            "double",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                from: CalcTy::Double,
            }],
            "12.5",
        ),
        (
            "single",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F32(12.5f32.to_bits())),
                from: CalcTy::Single,
            }],
            "12.5",
        ),
        (
            "currency",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Currency(123_456)),
                from: CalcTy::Currency,
            }],
            "12.3456",
        ),
        (
            "integer",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I16(44)),
                from: CalcTy::Integer,
            }],
            "44",
        ),
        (
            "longlong",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I64(5_000_000_012)),
                from: CalcTy::LongLong,
            }],
            "5000000012",
        ),
        (
            "date",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
                from: CalcTy::Date,
            }],
            "1/15/2020",
        ),
        (
            "string",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Str("omega".to_string())),
                from: CalcTy::Str,
            }],
            "omega",
        ),
        ("empty", Vec::new(), ""),
    ];

    for (label, setup, expected) in cases {
        let program =
            proc_ref_unknown_signature_two_string_variant_byval_sub_with_second_setup_program(
                setup.clone(),
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: sub");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = in_us_format(|| compiled.run(&host)).expect("run");
        assert!(!outcome.raised, "{label}: sub: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: sub"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: sub"
        );

        for dst_ty in [CalcTy::Str, CalcTy::Variant] {
            let program =
                proc_ref_unknown_signature_two_string_variant_byval_return_with_second_setup_program(
                    dst_ty,
                    setup.clone(),
                );
            assert_eq!(verify_program(&program), Ok(()), "{label}: return");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = in_us_format(|| compiled.run(&host)).expect("run");
            assert!(!outcome.raised, "{label}: return: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(3)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: return"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: return"
            );
        }

        let program =
            proc_ref_unknown_signature_two_string_variant_byval_variant_return_with_second_setup_program(
                setup,
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: variant-return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = in_us_format(|| compiled.run(&host)).expect("run");
        assert!(
            !outcome.raised,
            "{label}: variant-return: {:?}",
            outcome.err
        );
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: variant-return"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: variant-return"
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_two_string_variant_byval_byte_payload() {
    let programs = vec![
        (
            "sub",
            proc_ref_unknown_signature_two_string_variant_byval_byte_sub_program(),
            1,
        ),
        (
            "actual-variant-return",
            proc_ref_unknown_signature_two_string_variant_byval_byte_variant_return_program(),
            3,
        ),
    ];
    for (label, program, result_index) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(result_index)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("7".to_string()),
            "{label}"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}"
        );
    }

    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let program =
            proc_ref_unknown_signature_two_string_variant_byval_byte_return_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()), "return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "return: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("7".to_string()),
            "return"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "return"
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_two_string_variant_byval_error_decimal_payloads() {
    let cases = vec![
        // A CVErr payload into a String parameter is a Type mismatch (Let-coercion, as Excel
        // `s = CVErr(5)`); see spec_pass_laneb_vm3.rs.
        (
            "decimal",
            "CDec",
            CalcOperand::Const(CalcConst::I32(12345)),
            "12345",
        ),
    ];

    for (label, member, src, expected) in cases {
        let program =
            proc_ref_unknown_signature_two_string_variant_byval_extern_payload_sub_program(
                member,
                src.clone(),
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: sub");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: sub: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: sub"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: sub"
        );

        for dst_ty in [CalcTy::Str, CalcTy::Variant] {
            let program =
                proc_ref_unknown_signature_two_string_variant_byval_extern_payload_return_program(
                    member,
                    src.clone(),
                    dst_ty,
                );
            assert_eq!(verify_program(&program), Ok(()), "{label}: return");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{label}: return: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(3)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: return"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: return"
            );
        }

        let program =
            proc_ref_unknown_signature_two_string_variant_byval_extern_payload_variant_return_program(
                member,
                src,
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: variant-return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(
            !outcome.raised,
            "{label}: variant-return: {:?}",
            outcome.err
        );
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: variant-return"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: variant-return"
        );
    }
}

#[test]
fn jit_call_proc_ref_seats_unknown_signature_two_string_variant_byval_null_payload_errors() {
    let null_setup = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(1)),
        value: CalcOperand::Const(CalcConst::Null),
    }];
    let programs = vec![
        (
            "sub",
            proc_ref_unknown_signature_two_string_variant_byval_sub_with_second_setup_program(
                null_setup.clone(),
            ),
        ),
        (
            "string-dst",
            proc_ref_unknown_signature_two_string_variant_byval_return_with_second_setup_program(
                CalcTy::Str,
                null_setup.clone(),
            ),
        ),
        (
            "variant-dst",
            proc_ref_unknown_signature_two_string_variant_byval_return_with_second_setup_program(
                CalcTy::Variant,
                null_setup.clone(),
            ),
        ),
        (
            "actual-variant-return",
            proc_ref_unknown_signature_two_string_variant_byval_variant_return_with_second_setup_program(
                null_setup,
            ),
        ),
    ];
    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(outcome.raised, "{label}");
        assert_eq!(outcome.err.number, 94, "{label}");
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_mixed_string_variant_byval_return() {
    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let program = proc_ref_unknown_signature_mixed_string_variant_byval_return_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("beta".to_string())
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_mixed_string_variant_byval_variant_return() {
    let program = proc_ref_unknown_signature_mixed_string_variant_byval_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(3)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_mixed_string_variant_byval_selected_payloads() {
    let cases = vec![
        (
            "long",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I32(42)),
                from: CalcTy::Long,
            }],
            "42",
        ),
        (
            "bool",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Bool(true)),
                from: CalcTy::Bool,
            }],
            "True",
        ),
        (
            "double",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                from: CalcTy::Double,
            }],
            "12.5",
        ),
        (
            "single",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F32(12.5f32.to_bits())),
                from: CalcTy::Single,
            }],
            "12.5",
        ),
        (
            "currency",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Currency(123_456)),
                from: CalcTy::Currency,
            }],
            "12.3456",
        ),
        (
            "integer",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I16(44)),
                from: CalcTy::Integer,
            }],
            "44",
        ),
        (
            "longlong",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I64(5_000_000_012)),
                from: CalcTy::LongLong,
            }],
            "5000000012",
        ),
        (
            "date",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
                from: CalcTy::Date,
            }],
            "1/15/2020",
        ),
        (
            "string",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Str("omega".to_string())),
                from: CalcTy::Str,
            }],
            "omega",
        ),
        ("empty", Vec::new(), ""),
    ];
    for (label, setup, expected) in cases {
        let program = proc_ref_unknown_signature_mixed_string_variant_byval_sub_with_setup_program(
            setup.clone(),
        );
        assert_eq!(verify_program(&program), Ok(()), "{label}: sub");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = in_us_format(|| compiled.run(&host)).expect("run");
        assert!(!outcome.raised, "{label}: sub: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: sub"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: sub"
        );

        for dst_ty in [CalcTy::Str, CalcTy::Variant] {
            let program =
                proc_ref_unknown_signature_mixed_string_variant_byval_return_with_setup_program(
                    dst_ty,
                    setup.clone(),
                );
            assert_eq!(verify_program(&program), Ok(()), "{label}: return");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = in_us_format(|| compiled.run(&host)).expect("run");
            assert!(!outcome.raised, "{label}: return: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(3)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: return"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: return"
            );
        }

        let program =
            proc_ref_unknown_signature_mixed_string_variant_byval_variant_return_with_setup_program(
                setup,
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: variant-return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = in_us_format(|| compiled.run(&host)).expect("run");
        assert!(
            !outcome.raised,
            "{label}: variant-return: {:?}",
            outcome.err
        );
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: variant-return"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: variant-return"
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_mixed_string_variant_byval_error_decimal_payloads() {
    let cases = vec![
        // A CVErr payload into a String parameter is a Type mismatch (Let-coercion, as Excel
        // `s = CVErr(5)`); see spec_pass_laneb_vm3.rs.
        (
            "decimal",
            "CDec",
            CalcOperand::Const(CalcConst::I32(12345)),
            "12345",
        ),
    ];

    for (label, member, src, expected) in cases {
        let program =
            proc_ref_unknown_signature_mixed_string_variant_byval_extern_payload_sub_program(
                member,
                src.clone(),
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: sub");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: sub: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: sub"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: sub"
        );

        for dst_ty in [CalcTy::Str, CalcTy::Variant] {
            let program =
                proc_ref_unknown_signature_mixed_string_variant_byval_extern_payload_return_program(
                    member,
                    src.clone(),
                    dst_ty,
                );
            assert_eq!(verify_program(&program), Ok(()), "{label}: return");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{label}: return: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(3)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: return"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: return"
            );
        }

        let program =
            proc_ref_unknown_signature_mixed_string_variant_byval_extern_payload_variant_return_program(
                member,
                src,
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: variant-return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(
            !outcome.raised,
            "{label}: variant-return: {:?}",
            outcome.err
        );
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: variant-return"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: variant-return"
        );
    }
}

#[test]
fn jit_call_proc_ref_seats_unknown_signature_mixed_string_variant_byval_null_payload_errors() {
    let null_setup = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(1)),
        value: CalcOperand::Const(CalcConst::Null),
    }];
    let programs = vec![
        (
            "sub",
            proc_ref_unknown_signature_mixed_string_variant_byval_sub_with_setup_program(
                null_setup.clone(),
            ),
        ),
        (
            "string-dst",
            proc_ref_unknown_signature_mixed_string_variant_byval_return_with_setup_program(
                CalcTy::Str,
                null_setup.clone(),
            ),
        ),
        (
            "variant-dst",
            proc_ref_unknown_signature_mixed_string_variant_byval_return_with_setup_program(
                CalcTy::Variant,
                null_setup.clone(),
            ),
        ),
        (
            "actual-variant-return",
            proc_ref_unknown_signature_mixed_string_variant_byval_variant_return_with_setup_program(
                null_setup,
            ),
        ),
    ];
    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(outcome.raised, "{label}");
        assert_eq!(outcome.err.number, 94, "{label}");
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byval_sub() {
    let program = proc_ref_unknown_signature_string_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_global_byval_sub() {
    let program = proc_ref_unknown_signature_string_global_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_temp_byval_sub() {
    let program = proc_ref_unknown_signature_string_temp_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_variant_byval_sub() {
    let program = proc_ref_unknown_signature_string_variant_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_variant_byval_sub_long_payload() {
    let program = proc_ref_unknown_signature_string_variant_byval_sub_long_payload_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("42".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_variant_byval_sub_selected_payloads() {
    let cases = vec![
        (
            "bool",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Bool(true)),
                from: CalcTy::Bool,
            }],
            "True",
        ),
        (
            "double",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                from: CalcTy::Double,
            }],
            "12.5",
        ),
        (
            "single",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::F32(12.5f32.to_bits())),
                from: CalcTy::Single,
            }],
            "12.5",
        ),
        (
            "currency",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Currency(123_456)),
                from: CalcTy::Currency,
            }],
            "12.3456",
        ),
        (
            "integer",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::I16(44)),
                from: CalcTy::Integer,
            }],
            "44",
        ),
        (
            "longlong",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::I64(5_000_000_012)),
                from: CalcTy::LongLong,
            }],
            "5000000012",
        ),
        (
            "date",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
                from: CalcTy::Date,
            }],
            "1/15/2020",
        ),
        (
            "string",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Str("omega".to_string())),
                from: CalcTy::Str,
            }],
            "omega",
        ),
        ("empty", Vec::new(), ""),
    ];
    for (label, setup, expected) in cases {
        let program = proc_ref_unknown_signature_string_variant_byval_sub_with_setup_program(setup);
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = in_us_format(|| compiled.run(&host)).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}"
        );
    }
}

#[test]
fn jit_call_proc_ref_seats_unknown_signature_string_variant_byval_sub_null_payload_error() {
    let program = proc_ref_unknown_signature_string_variant_byval_sub_with_setup_program(vec![
        CalcInst::Assign {
            dst: CalcPlace::Local(LocalId(0)),
            value: CalcOperand::Const(CalcConst::Null),
        },
    ]);
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 94);
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_variant_byval_return() {
    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let program = proc_ref_unknown_signature_string_variant_byval_return_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(2)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("alpha".to_string())
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_variant_byval_return_long_payload() {
    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let program =
            proc_ref_unknown_signature_string_variant_byval_return_long_payload_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(2)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("42".to_string())
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_variant_byval_return_selected_payloads() {
    let cases = vec![
        (
            "bool",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Bool(true)),
                from: CalcTy::Bool,
            }],
            "True",
        ),
        (
            "double",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                from: CalcTy::Double,
            }],
            "12.5",
        ),
        (
            "single",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::F32(12.5f32.to_bits())),
                from: CalcTy::Single,
            }],
            "12.5",
        ),
        (
            "currency",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Currency(123_456)),
                from: CalcTy::Currency,
            }],
            "12.3456",
        ),
        (
            "integer",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::I16(44)),
                from: CalcTy::Integer,
            }],
            "44",
        ),
        (
            "longlong",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::I64(5_000_000_012)),
                from: CalcTy::LongLong,
            }],
            "5000000012",
        ),
        (
            "date",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
                from: CalcTy::Date,
            }],
            "1/15/2020",
        ),
        (
            "string",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Str("omega".to_string())),
                from: CalcTy::Str,
            }],
            "omega",
        ),
        ("empty", Vec::new(), ""),
    ];
    for (label, setup, expected) in cases {
        for dst_ty in [CalcTy::Str, CalcTy::Variant] {
            let program = proc_ref_unknown_signature_string_variant_byval_return_with_setup_program(
                dst_ty,
                setup.clone(),
            );
            assert_eq!(verify_program(&program), Ok(()), "{label}");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = in_us_format(|| compiled.run(&host)).expect("run");
            assert!(!outcome.raised, "{label}: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(2)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}"
            );
        }
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_variant_byval_error_decimal_payloads() {
    let cases = vec![
        // A CVErr payload into a String parameter is a Type mismatch (Let-coercion, as Excel
        // `s = CVErr(5)`); see spec_pass_laneb_vm3.rs.
        (
            "decimal",
            "CDec",
            CalcOperand::Const(CalcConst::I32(12345)),
            "12345",
        ),
    ];

    for (label, member, src, expected) in cases {
        let program = proc_ref_unknown_signature_string_variant_byval_extern_payload_sub_program(
            member,
            src.clone(),
        );
        assert_eq!(verify_program(&program), Ok(()), "{label}: sub");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: sub: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: sub"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: sub"
        );

        for dst_ty in [CalcTy::Str, CalcTy::Variant] {
            let program =
                proc_ref_unknown_signature_string_variant_byval_extern_payload_return_program(
                    member,
                    src.clone(),
                    dst_ty,
                );
            assert_eq!(verify_program(&program), Ok(()), "{label}: return");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{label}: return: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(2)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: return"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: return"
            );
        }

        let program =
            proc_ref_unknown_signature_string_variant_byval_extern_payload_variant_return_program(
                member, src,
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: variant-return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(
            !outcome.raised,
            "{label}: variant-return: {:?}",
            outcome.err
        );
        assert_eq!(
            outcome
                .values
                .get(2)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: variant-return"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: variant-return"
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_variant_byval_byte_payloads() {
    let mut scenarios = vec![
        (
            "string-sub",
            proc_ref_unknown_signature_string_variant_byval_byte_sub_program(),
            1usize,
        ),
        (
            "string-variant-return",
            proc_ref_unknown_signature_string_variant_byval_byte_variant_return_program(),
            2usize,
        ),
        (
            "mixed-sub",
            proc_ref_unknown_signature_mixed_string_variant_byval_byte_sub_program(),
            1usize,
        ),
        (
            "mixed-variant-return",
            proc_ref_unknown_signature_mixed_string_variant_byval_byte_variant_return_program(),
            3usize,
        ),
    ];
    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        scenarios.push((
            "string-return",
            proc_ref_unknown_signature_string_variant_byval_byte_return_program(dst_ty.clone()),
            2usize,
        ));
        scenarios.push((
            "mixed-return",
            proc_ref_unknown_signature_mixed_string_variant_byval_byte_return_program(dst_ty),
            3usize,
        ));
    }

    for (label, program, result_index) in scenarios {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(result_index)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("7".to_string()),
            "{label}"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}"
        );
    }
}

#[test]
fn jit_call_proc_ref_seats_unknown_signature_string_variant_byval_return_null_payload_errors() {
    let null_setup = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(0)),
        value: CalcOperand::Const(CalcConst::Null),
    }];
    let programs = vec![
        (
            "string-dst",
            proc_ref_unknown_signature_string_variant_byval_return_with_setup_program(
                CalcTy::Str,
                null_setup.clone(),
            ),
        ),
        (
            "variant-dst",
            proc_ref_unknown_signature_string_variant_byval_return_with_setup_program(
                CalcTy::Variant,
                null_setup.clone(),
            ),
        ),
        (
            "actual-variant-return",
            proc_ref_unknown_signature_string_variant_byval_variant_return_with_setup_program(
                null_setup,
            ),
        ),
    ];
    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(outcome.raised, "{label}");
        assert_eq!(outcome.err.number, 94, "{label}");
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_fixed_local_byval_sub() {
    let program = proc_ref_unknown_signature_string_fixed_local_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("ab ".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byref_sub() {
    let program = proc_ref_unknown_signature_string_byref_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_byref_variant_byval_sub() {
    let program = proc_ref_unknown_signature_string_byref_variant_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("42".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byref_return() {
    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let program = proc_ref_unknown_signature_string_byref_return_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("beta".to_string())
        );
        assert_eq!(
            outcome
                .values
                .get(2)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("beta".to_string())
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_byref_variant_byval_return() {
    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let program = proc_ref_unknown_signature_string_byref_variant_byval_return_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("42".to_string())
        );
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("42".to_string())
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byref_variant_return() {
    let program = proc_ref_unknown_signature_string_byref_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_byref_variant_byval_variant_return() {
    let program = proc_ref_unknown_signature_string_byref_variant_byval_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("42".to_string())
    );
    assert_eq!(
        outcome
            .values
            .get(3)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("42".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_byref_variant_byval_selected_payloads() {
    let cases = vec![
        (
            "bool",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Bool(true)),
                from: CalcTy::Bool,
            }],
            "True",
        ),
        (
            "double",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                from: CalcTy::Double,
            }],
            "12.5",
        ),
        ("empty", Vec::new(), ""),
    ];

    for (label, setup, expected) in cases {
        let program = proc_ref_unknown_signature_string_byref_variant_byval_sub_with_setup_program(
            setup.clone(),
        );
        assert_eq!(verify_program(&program), Ok(()), "{label}: sub");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: sub: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: sub alias"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: sub proc ref"
        );

        for dst_ty in [CalcTy::Str, CalcTy::Variant] {
            let program =
                proc_ref_unknown_signature_string_byref_variant_byval_return_with_setup_program(
                    dst_ty,
                    setup.clone(),
                );
            assert_eq!(verify_program(&program), Ok(()), "{label}: return");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{label}: return: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(1)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: return alias"
            );
            assert_eq!(
                outcome
                    .values
                    .get(3)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: return result"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: return proc ref"
            );
        }

        let program =
            proc_ref_unknown_signature_string_byref_variant_byval_variant_return_with_setup_program(
                setup,
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: variant-return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(
            !outcome.raised,
            "{label}: variant-return: {:?}",
            outcome.err
        );
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: variant-return alias"
        );
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: variant-return result"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: variant-return proc ref"
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_byref_variant_byval_byte_payload() {
    let program = proc_ref_unknown_signature_string_byref_variant_byval_byte_sub_program();
    assert_eq!(verify_program(&program), Ok(()), "sub");
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "sub: {:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("7".to_string()),
        "sub alias"
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2),
        "sub proc ref"
    );

    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let program =
            proc_ref_unknown_signature_string_byref_variant_byval_byte_return_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()), "return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "return: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("7".to_string()),
            "return alias"
        );
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("7".to_string()),
            "return result"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "return proc ref"
        );
    }

    let program =
        proc_ref_unknown_signature_string_byref_variant_byval_byte_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()), "variant-return");
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "variant-return: {:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("7".to_string()),
        "variant-return alias"
    );
    assert_eq!(
        outcome
            .values
            .get(3)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("7".to_string()),
        "variant-return result"
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2),
        "variant-return proc ref"
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_byref_variant_byval_error_decimal_payloads() {
    let cases = vec![
        // A CVErr payload into a String parameter is a Type mismatch (Let-coercion, as Excel
        // `s = CVErr(5)`); see spec_pass_laneb_vm3.rs.
        (
            "decimal",
            "CDec",
            CalcOperand::Const(CalcConst::I32(12345)),
            "12345",
        ),
    ];

    for (label, member, src, expected) in cases {
        let program =
            proc_ref_unknown_signature_string_byref_variant_byval_extern_payload_sub_program(
                member,
                src.clone(),
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: sub");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: sub: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: sub alias"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: sub proc ref"
        );

        for dst_ty in [CalcTy::Str, CalcTy::Variant] {
            let program =
                proc_ref_unknown_signature_string_byref_variant_byval_extern_payload_return_program(
                    member,
                    src.clone(),
                    dst_ty,
                );
            assert_eq!(verify_program(&program), Ok(()), "{label}: return");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{label}: return: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(1)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: return alias"
            );
            assert_eq!(
                outcome
                    .values
                    .get(3)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: return result"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: return proc ref"
            );
        }

        let program =
            proc_ref_unknown_signature_string_byref_variant_byval_extern_payload_variant_return_program(
                member,
                src,
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}: variant-return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(
            !outcome.raised,
            "{label}: variant-return: {:?}",
            outcome.err
        );
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: variant-return alias"
        );
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: variant-return result"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: variant-return proc ref"
        );
    }
}

#[test]
fn jit_call_proc_ref_seats_unknown_signature_string_byref_variant_byval_null_payload_errors() {
    let null_setup = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(1)),
        value: CalcOperand::Const(CalcConst::Null),
    }];
    let programs = vec![
        (
            "sub",
            proc_ref_unknown_signature_string_byref_variant_byval_sub_with_setup_program(
                null_setup.clone(),
            ),
        ),
        (
            "string-dst",
            proc_ref_unknown_signature_string_byref_variant_byval_return_with_setup_program(
                CalcTy::Str,
                null_setup.clone(),
            ),
        ),
        (
            "variant-dst",
            proc_ref_unknown_signature_string_byref_variant_byval_return_with_setup_program(
                CalcTy::Variant,
                null_setup.clone(),
            ),
        ),
        (
            "actual-variant-return",
            proc_ref_unknown_signature_string_byref_variant_byval_variant_return_with_setup_program(
                null_setup,
            ),
        ),
    ];

    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(outcome.raised, "{label}");
        assert_eq!(outcome.err.number, 94, "{label}");
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_byref_variant_byval_function_statement_selected_payloads()
 {
    let cases = vec![
        (
            "long",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I32(42)),
                from: CalcTy::Long,
            }],
            "42",
        ),
        (
            "bool",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Bool(true)),
                from: CalcTy::Bool,
            }],
            "True",
        ),
        (
            "double",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                from: CalcTy::Double,
            }],
            "12.5",
        ),
        (
            "single",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F32(12.5f32.to_bits())),
                from: CalcTy::Single,
            }],
            "12.5",
        ),
        (
            "currency",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Currency(123_456)),
                from: CalcTy::Currency,
            }],
            "12.3456",
        ),
        (
            "integer",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I16(44)),
                from: CalcTy::Integer,
            }],
            "44",
        ),
        (
            "longlong",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I64(5_000_000_012)),
                from: CalcTy::LongLong,
            }],
            "5000000012",
        ),
        (
            "date",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
                from: CalcTy::Date,
            }],
            "1/15/2020",
        ),
        (
            "string",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Str("omega".to_string())),
                from: CalcTy::Str,
            }],
            "omega",
        ),
        ("empty", Vec::new(), ""),
    ];

    for (label, setup, expected) in cases {
        let programs = vec![
            (
                "string-fn",
                proc_ref_unknown_signature_string_byref_variant_byval_function_statement_with_setup_program(
                    setup.clone(),
                ),
            ),
            (
                "variant-fn",
                proc_ref_unknown_signature_string_byref_variant_byval_variant_function_statement_with_setup_program(
                    setup,
                ),
            ),
        ];
        for (shape, program) in programs {
            assert_eq!(verify_program(&program), Ok(()), "{label}: {shape}");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = in_us_format(|| compiled.run(&host)).expect("run");
            assert!(!outcome.raised, "{label}: {shape}: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(1)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: {shape}: alias"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: {shape}: proc ref"
            );
        }
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_byref_variant_byval_function_statement_byte_payload()
 {
    let programs = vec![
        (
            "string-fn",
            with_byte_payload_temp(
                proc_ref_unknown_signature_string_byref_variant_byval_function_statement_with_setup_program(
                    variant_byte_payload_setup(LocalId(1)),
                ),
            ),
        ),
        (
            "variant-fn",
            with_byte_payload_temp(
                proc_ref_unknown_signature_string_byref_variant_byval_variant_function_statement_with_setup_program(
                    variant_byte_payload_setup(LocalId(1)),
                ),
            ),
        ),
    ];
    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("7".to_string()),
            "{label}: alias"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: proc ref"
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_byref_variant_byval_function_statement_error_decimal_payloads()
 {
    let cases = vec![
        // A CVErr payload into a String parameter is a Type mismatch (Let-coercion, as Excel
        // `s = CVErr(5)`); see spec_pass_laneb_vm3.rs.
        (
            "decimal",
            "CDec",
            CalcOperand::Const(CalcConst::I32(12345)),
            "12345",
        ),
    ];

    for (label, member, src, expected) in cases {
        let programs = vec![
            (
                "string-fn",
                with_vba_conversion_import(
                    proc_ref_unknown_signature_string_byref_variant_byval_function_statement_with_setup_program(
                        extern_payload_setup(LocalId(1), src.clone()),
                    ),
                    member,
                ),
            ),
            (
                "variant-fn",
                with_vba_conversion_import(
                    proc_ref_unknown_signature_string_byref_variant_byval_variant_function_statement_with_setup_program(
                        extern_payload_setup(LocalId(1), src),
                    ),
                    member,
                ),
            ),
        ];
        for (shape, program) in programs {
            assert_eq!(verify_program(&program), Ok(()), "{label}: {shape}");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{label}: {shape}: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(1)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: {shape}: alias"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: {shape}: proc ref"
            );
        }
    }
}

#[test]
fn jit_call_proc_ref_seats_unknown_signature_string_byref_variant_byval_function_statement_null_payload_errors()
 {
    let null_setup = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(1)),
        value: CalcOperand::Const(CalcConst::Null),
    }];
    let programs = vec![
        (
            "string-fn",
            proc_ref_unknown_signature_string_byref_variant_byval_function_statement_with_setup_program(
                null_setup.clone(),
            ),
        ),
        (
            "variant-fn",
            proc_ref_unknown_signature_string_byref_variant_byval_variant_function_statement_with_setup_program(
                null_setup,
            ),
        ),
    ];
    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(outcome.raised, "{label}");
        assert_eq!(outcome.err.number, 94, "{label}");
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byref_string_byval_source_place() {
    let program = proc_ref_unknown_signature_string_byref_string_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()), "sub");
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "sub: {:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("gamma".to_string()),
        "sub alias"
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2),
        "sub proc ref"
    );

    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let program = proc_ref_unknown_signature_string_byref_string_byval_return_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()), "return");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "return: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("gamma".to_string()),
            "return alias"
        );
        assert_eq!(
            outcome
                .values
                .get(3)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("gamma".to_string()),
            "return result"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "return proc ref"
        );
    }

    let program = proc_ref_unknown_signature_string_byref_string_byval_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()), "variant-return");
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "variant-return: {:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("gamma".to_string()),
        "variant-return alias"
    );
    assert_eq!(
        outcome
            .values
            .get(3)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("gamma".to_string()),
        "variant-return result"
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2),
        "variant-return proc ref"
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byref_static_byval_carriers() {
    let cases = vec![
        (
            "literal",
            proc_ref_unknown_signature_string_byref_string_literal_byval_sub_program(),
            "delta",
        ),
        (
            "fixed-string",
            proc_ref_unknown_signature_string_byref_fixed_string_byval_sub_program(),
            "xy ",
        ),
    ];

    for (label, program, expected) in cases {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: alias"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: proc ref"
        );
    }

    for dst_ty in [CalcTy::Str, CalcTy::Variant] {
        let cases = vec![
            (
                "literal-return",
                proc_ref_unknown_signature_string_byref_string_literal_byval_return_program(
                    dst_ty.clone(),
                ),
                "delta",
                2,
            ),
            (
                "fixed-string-return",
                proc_ref_unknown_signature_string_byref_fixed_string_byval_return_program(dst_ty),
                "xy ",
                3,
            ),
        ];

        for (label, program, expected, result_index) in cases {
            assert_eq!(verify_program(&program), Ok(()), "{label}");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{label}: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(1)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: alias"
            );
            assert_eq!(
                outcome
                    .values
                    .get(result_index)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: result"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: proc ref"
            );
        }
    }

    let cases = vec![
        (
            "literal-variant-return",
            proc_ref_unknown_signature_string_byref_string_literal_byval_variant_return_program(),
            "delta",
            2,
        ),
        (
            "fixed-string-variant-return",
            proc_ref_unknown_signature_string_byref_fixed_string_byval_variant_return_program(),
            "xy ",
            3,
        ),
    ];

    for (label, program, expected, result_index) in cases {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: alias"
        );
        assert_eq!(
            outcome
                .values
                .get(result_index)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: result"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: proc ref"
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byref_static_byval_function_statements() {
    let cases = vec![
        (
            "source-place-string-fn",
            proc_ref_unknown_signature_string_byref_string_byval_function_statement_program(),
            "gamma",
        ),
        (
            "source-place-variant-fn",
            proc_ref_unknown_signature_string_byref_string_byval_variant_function_statement_program(),
            "gamma",
        ),
        (
            "literal-string-fn",
            proc_ref_unknown_signature_string_byref_string_literal_byval_function_statement_program(
            ),
            "delta",
        ),
        (
            "literal-variant-fn",
            proc_ref_unknown_signature_string_byref_string_literal_byval_variant_function_statement_program(
            ),
            "delta",
        ),
        (
            "fixed-string-fn",
            proc_ref_unknown_signature_string_byref_fixed_string_byval_function_statement_program(
            ),
            "xy ",
        ),
        (
            "fixed-variant-fn",
            proc_ref_unknown_signature_string_byref_fixed_string_byval_variant_function_statement_program(
            ),
            "xy ",
        ),
    ];

    for (label, program, expected) in cases {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}: alias"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}: proc ref"
        );
    }
}

#[test]
fn jit_call_proc_ref_declines_unknown_signature_mixed_long_string_byval_sub() {
    let program = proc_ref_unknown_signature_mixed_long_string_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let err = match engine.compile_image(&[&program]) {
        Ok(_) => panic!("mixed Long/String unknown-signature ProcRef unexpectedly compiled"),
        Err(err) => err,
    };
    let message = err
        .unsupported_message()
        .expect("mixed Long/String ProcRef should be an unsupported JIT boundary");
    assert!(
        message.contains("M4-4")
            && (message.contains("i32 operand")
                || message.contains("Long")
                || message.contains("String ByVal")),
        "{message}"
    );
}

#[test]
fn jit_call_proc_ref_declines_unknown_signature_wider_scalar_byval_long_sub() {
    let cases = vec![
        CalcOperand::Const(CalcConst::I64(5_000_000_012)),
        CalcOperand::Const(CalcConst::Currency(123_456)),
        CalcOperand::Const(CalcConst::F32(2.5f32.to_bits())),
        CalcOperand::Const(CalcConst::F64(42.5f64.to_bits())),
        CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
    ];
    for arg in cases {
        let program = proc_ref_unknown_signature_long_sub_with_byval_arg_program(arg.clone());
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let err = match engine.compile_image(&[&program]) {
            Ok(_) => {
                panic!("wider scalar unknown-signature ProcRef unexpectedly compiled for {arg:?}")
            }
            Err(err) => err,
        };
        let message = err
            .unsupported_message()
            .expect("wider scalar ProcRef should be an unsupported JIT boundary");
        assert!(
            message.contains("M4-4") && message.contains("i32 operand"),
            "{message}"
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byval_function_statement() {
    let program = proc_ref_unknown_signature_string_byval_function_statement_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byval_variant_function_statement() {
    let program = proc_ref_unknown_signature_string_byval_variant_function_statement_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_two_string_byval_sub() {
    let program = proc_ref_unknown_signature_two_string_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_mixed_string_variant_byval_sub() {
    let program = proc_ref_unknown_signature_mixed_string_variant_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_mixed_string_variant_byval_function_statement() {
    let program =
        proc_ref_unknown_signature_mixed_string_variant_byval_function_statement_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_mixed_string_variant_byval_variant_function_statement()
 {
    let program =
        proc_ref_unknown_signature_mixed_string_variant_byval_variant_function_statement_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(1)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_mixed_string_variant_byval_function_statement_selected_payloads()
 {
    let cases = vec![
        (
            "long",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I32(42)),
                from: CalcTy::Long,
            }],
            "42",
        ),
        (
            "bool",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Bool(true)),
                from: CalcTy::Bool,
            }],
            "True",
        ),
        (
            "double",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                from: CalcTy::Double,
            }],
            "12.5",
        ),
        (
            "single",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F32(12.5f32.to_bits())),
                from: CalcTy::Single,
            }],
            "12.5",
        ),
        (
            "currency",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Currency(123_456)),
                from: CalcTy::Currency,
            }],
            "12.3456",
        ),
        (
            "integer",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I16(44)),
                from: CalcTy::Integer,
            }],
            "44",
        ),
        (
            "longlong",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I64(5_000_000_012)),
                from: CalcTy::LongLong,
            }],
            "5000000012",
        ),
        (
            "date",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
                from: CalcTy::Date,
            }],
            "1/15/2020",
        ),
        (
            "string",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Str("omega".to_string())),
                from: CalcTy::Str,
            }],
            "omega",
        ),
        ("empty", Vec::new(), ""),
    ];

    for (label, setup, expected) in cases {
        let programs = vec![
            (
                "string-fn",
                proc_ref_unknown_signature_mixed_string_variant_byval_function_statement_with_setup_program(
                    setup.clone(),
                ),
            ),
            (
                "variant-fn",
                proc_ref_unknown_signature_mixed_string_variant_byval_variant_function_statement_with_setup_program(
                    setup,
                ),
            ),
        ];
        for (shape, program) in programs {
            assert_eq!(verify_program(&program), Ok(()), "{label}: {shape}");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = in_us_format(|| compiled.run(&host)).expect("run");
            assert!(!outcome.raised, "{label}: {shape}: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(1)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: {shape}"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: {shape}"
            );
        }
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_mixed_string_variant_byval_function_statement_byte_payload()
 {
    let programs = vec![
        (
            "string-fn",
            with_byte_payload_temp(
                proc_ref_unknown_signature_mixed_string_variant_byval_function_statement_with_setup_program(
                    variant_byte_payload_setup(LocalId(1)),
                ),
            ),
        ),
        (
            "variant-fn",
            with_byte_payload_temp(
                proc_ref_unknown_signature_mixed_string_variant_byval_variant_function_statement_with_setup_program(
                    variant_byte_payload_setup(LocalId(1)),
                ),
            ),
        ),
    ];
    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("7".to_string()),
            "{label}"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}"
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_mixed_string_variant_byval_function_statement_error_decimal_payloads()
 {
    let cases = vec![
        // A CVErr payload into a String parameter is a Type mismatch (Let-coercion, as Excel
        // `s = CVErr(5)`); see spec_pass_laneb_vm3.rs.
        (
            "decimal",
            "CDec",
            CalcOperand::Const(CalcConst::I32(12345)),
            "12345",
        ),
    ];

    for (label, member, src, expected) in cases {
        let programs = vec![
            (
                "string-fn",
                with_vba_conversion_import(
                    proc_ref_unknown_signature_mixed_string_variant_byval_function_statement_with_setup_program(
                        extern_payload_setup(LocalId(1), src.clone()),
                    ),
                    member,
                ),
            ),
            (
                "variant-fn",
                with_vba_conversion_import(
                    proc_ref_unknown_signature_mixed_string_variant_byval_variant_function_statement_with_setup_program(
                        extern_payload_setup(LocalId(1), src),
                    ),
                    member,
                ),
            ),
        ];
        for (shape, program) in programs {
            assert_eq!(verify_program(&program), Ok(()), "{label}: {shape}");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{label}: {shape}: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(1)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: {shape}"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: {shape}"
            );
        }
    }
}

#[test]
fn jit_call_proc_ref_seats_unknown_signature_mixed_string_variant_byval_function_statement_null_payload_errors()
 {
    let null_setup = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(1)),
        value: CalcOperand::Const(CalcConst::Null),
    }];
    let programs = vec![
        (
            "string-fn",
            proc_ref_unknown_signature_mixed_string_variant_byval_function_statement_with_setup_program(
                null_setup.clone(),
            ),
        ),
        (
            "variant-fn",
            proc_ref_unknown_signature_mixed_string_variant_byval_variant_function_statement_with_setup_program(
                null_setup,
            ),
        ),
    ];
    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(outcome.raised, "{label}");
        assert_eq!(outcome.err.number, 94, "{label}");
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_two_string_variant_byval_function_statement_selected_payloads()
 {
    let cases = vec![
        (
            "long",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I32(42)),
                from: CalcTy::Long,
            }],
            "42",
        ),
        (
            "bool",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Bool(true)),
                from: CalcTy::Bool,
            }],
            "True",
        ),
        (
            "double",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                from: CalcTy::Double,
            }],
            "12.5",
        ),
        (
            "single",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::F32(12.5f32.to_bits())),
                from: CalcTy::Single,
            }],
            "12.5",
        ),
        (
            "currency",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Currency(123_456)),
                from: CalcTy::Currency,
            }],
            "12.3456",
        ),
        (
            "integer",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I16(44)),
                from: CalcTy::Integer,
            }],
            "44",
        ),
        (
            "longlong",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::I64(5_000_000_012)),
                from: CalcTy::LongLong,
            }],
            "5000000012",
        ),
        (
            "date",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
                from: CalcTy::Date,
            }],
            "1/15/2020",
        ),
        (
            "string",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(1)),
                src: CalcOperand::Const(CalcConst::Str("omega".to_string())),
                from: CalcTy::Str,
            }],
            "omega",
        ),
        ("empty", Vec::new(), ""),
    ];

    for (label, setup, expected) in cases {
        let programs = vec![
            (
                "string-fn",
                proc_ref_unknown_signature_two_string_variant_byval_function_statement_with_second_setup_program(
                    setup.clone(),
                ),
            ),
            (
                "variant-fn",
                proc_ref_unknown_signature_two_string_variant_byval_variant_function_statement_with_second_setup_program(
                    setup,
                ),
            ),
        ];
        for (shape, program) in programs {
            assert_eq!(verify_program(&program), Ok(()), "{label}: {shape}");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = in_us_format(|| compiled.run(&host)).expect("run");
            assert!(!outcome.raised, "{label}: {shape}: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(1)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: {shape}"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: {shape}"
            );
        }
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_two_string_variant_byval_function_statement_byte_payload()
 {
    let programs = vec![
        (
            "string-fn",
            with_byte_payload_temp(
                proc_ref_unknown_signature_two_string_variant_byval_function_statement_with_second_setup_program(
                    variant_byte_payload_setup(LocalId(1)),
                ),
            ),
        ),
        (
            "variant-fn",
            with_byte_payload_temp(
                proc_ref_unknown_signature_two_string_variant_byval_variant_function_statement_with_second_setup_program(
                    variant_byte_payload_setup(LocalId(1)),
                ),
            ),
        ),
    ];
    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(1)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some("7".to_string()),
            "{label}"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}"
        );
    }
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_two_string_variant_byval_function_statement_error_decimal_payloads()
 {
    let cases = vec![
        // A CVErr payload into a String parameter is a Type mismatch (Let-coercion, as Excel
        // `s = CVErr(5)`); see spec_pass_laneb_vm3.rs.
        (
            "decimal",
            "CDec",
            CalcOperand::Const(CalcConst::I32(12345)),
            "12345",
        ),
    ];

    for (label, member, src, expected) in cases {
        let programs = vec![
            (
                "string-fn",
                with_vba_conversion_import(
                    proc_ref_unknown_signature_two_string_variant_byval_function_statement_with_second_setup_program(
                        extern_payload_setup(LocalId(1), src.clone()),
                    ),
                    member,
                ),
            ),
            (
                "variant-fn",
                with_vba_conversion_import(
                    proc_ref_unknown_signature_two_string_variant_byval_variant_function_statement_with_second_setup_program(
                        extern_payload_setup(LocalId(1), src),
                    ),
                    member,
                ),
            ),
        ];
        for (shape, program) in programs {
            assert_eq!(verify_program(&program), Ok(()), "{label}: {shape}");
            let engine = JitEngine;
            let compiled = engine.compile_image(&[&program]).expect("compile");
            let host = NullHostServices::new(HostPolicy::default());
            let outcome = compiled.run(&host).expect("run");
            assert!(!outcome.raised, "{label}: {shape}: {:?}", outcome.err);
            assert_eq!(
                outcome
                    .values
                    .get(1)
                    .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                Some(expected.to_string()),
                "{label}: {shape}"
            );
            assert_eq!(
                outcome.values.first().and_then(Variant::as_proc_ref),
                Some(2),
                "{label}: {shape}"
            );
        }
    }
}

#[test]
fn jit_call_proc_ref_seats_unknown_signature_two_string_variant_byval_function_statement_null_payload_errors()
 {
    let null_setup = vec![CalcInst::Assign {
        dst: CalcPlace::Local(LocalId(1)),
        value: CalcOperand::Const(CalcConst::Null),
    }];
    let programs = vec![
        (
            "string-fn",
            proc_ref_unknown_signature_two_string_variant_byval_function_statement_with_second_setup_program(
                null_setup.clone(),
            ),
        ),
        (
            "variant-fn",
            proc_ref_unknown_signature_two_string_variant_byval_variant_function_statement_with_second_setup_program(
                null_setup,
            ),
        ),
    ];
    for (label, program) in programs {
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(outcome.raised, "{label}");
        assert_eq!(outcome.err.number, 94, "{label}");
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byval_return_to_variant() {
    let program = proc_ref_unknown_signature_string_byval_return_program(CalcTy::Variant);
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_byval_variant_return() {
    let program = proc_ref_unknown_signature_string_byval_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_string_variant_byval_variant_return() {
    let program = proc_ref_unknown_signature_string_variant_byval_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("alpha".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_variant_byval_variant_return_long_payload() {
    let program =
        proc_ref_unknown_signature_string_variant_byval_variant_return_long_payload_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("42".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_coerces_unknown_signature_string_variant_byval_variant_return_selected_payloads()
 {
    let cases = vec![
        (
            "bool",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Bool(true)),
                from: CalcTy::Bool,
            }],
            "True",
        ),
        (
            "double",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                from: CalcTy::Double,
            }],
            "12.5",
        ),
        (
            "single",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::F32(12.5f32.to_bits())),
                from: CalcTy::Single,
            }],
            "12.5",
        ),
        (
            "currency",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Currency(123_456)),
                from: CalcTy::Currency,
            }],
            "12.3456",
        ),
        (
            "integer",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::I16(44)),
                from: CalcTy::Integer,
            }],
            "44",
        ),
        (
            "longlong",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::I64(5_000_000_012)),
                from: CalcTy::LongLong,
            }],
            "5000000012",
        ),
        (
            "date",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
                from: CalcTy::Date,
            }],
            "1/15/2020",
        ),
        (
            "string",
            vec![CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Const(CalcConst::Str("omega".to_string())),
                from: CalcTy::Str,
            }],
            "omega",
        ),
        ("empty", Vec::new(), ""),
    ];
    for (label, setup, expected) in cases {
        let program =
            proc_ref_unknown_signature_string_variant_byval_variant_return_with_setup_program(
                setup,
            );
        assert_eq!(verify_program(&program), Ok(()), "{label}");
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = in_us_format(|| compiled.run(&host)).expect("run");
        assert!(!outcome.raised, "{label}: {:?}", outcome.err);
        assert_eq!(
            outcome
                .values
                .get(2)
                .and_then(|value| value.as_bstr().map(|text| text.as_str())),
            Some(expected.to_string()),
            "{label}"
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2),
            "{label}"
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_two_string_byval_variant_return() {
    let program = proc_ref_unknown_signature_two_string_byval_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(2)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_two_string_variant_byval_variant_return() {
    let program = proc_ref_unknown_signature_two_string_variant_byval_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .get(3)
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_return_to_variant() {
    let program = proc_ref_unknown_signature_long_return_to_variant_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_variant_return() {
    let program = proc_ref_unknown_signature_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_double_return_to_variant() {
    let program = proc_ref_unknown_signature_double_return_to_variant_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_f64), Some(12.5));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_double_return() {
    let program = proc_ref_unknown_signature_double_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_f64), Some(12.5));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_exact_scalar_returns() {
    enum Expected {
        I64(i64),
        Currency(i64),
        F32(f32),
        Date(f64),
        U8(u8),
        I16(i16),
        Bool(bool),
    }

    let cases = [
        (
            CalcTy::LongLong,
            CalcConst::I64(5_000_000_012),
            Expected::I64(5_000_000_012),
        ),
        (
            CalcTy::Currency,
            CalcConst::Currency(123_456),
            Expected::Currency(123_456),
        ),
        (
            CalcTy::Single,
            CalcConst::F32(2.5f32.to_bits()),
            Expected::F32(2.5),
        ),
        (
            CalcTy::Date,
            CalcConst::Date(43_845.0f64.to_bits()),
            Expected::Date(43_845.0),
        ),
        (CalcTy::Byte, CalcConst::I32(7), Expected::U8(7)),
        (CalcTy::Integer, CalcConst::I16(44), Expected::I16(44)),
        (CalcTy::Bool, CalcConst::Bool(true), Expected::Bool(true)),
    ];

    for (return_ty, value, expected) in cases {
        let program =
            proc_ref_unknown_signature_no_arg_return_program(return_ty.clone(), return_ty, value);
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        let actual = outcome.values.get(1).expect("return local snapshot");
        match expected {
            Expected::I64(value) => assert_eq!(actual.as_i64(), Some(value)),
            Expected::Currency(value) => {
                assert_eq!(actual.as_currency_scaled_i64(), Some(value));
            }
            Expected::F32(value) => assert_eq!(actual.as_f32(), Some(value)),
            Expected::Date(value) => assert_eq!(actual.as_date_f64(), Some(value)),
            Expected::U8(value) => assert_eq!(actual.as_u8(), Some(value)),
            Expected::I16(value) => assert_eq!(actual.as_i16(), Some(value)),
            Expected::Bool(value) => assert_eq!(actual.as_bool(), Some(value)),
        }
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_scalar_returns_to_variant() {
    enum Expected {
        I64(i64),
        Currency(i64),
        F32(f32),
        Date(f64),
        U8(u8),
        I16(i16),
        Bool(bool),
    }

    let cases = [
        (
            CalcTy::LongLong,
            CalcConst::I64(5_000_000_012),
            Expected::I64(5_000_000_012),
        ),
        (
            CalcTy::Currency,
            CalcConst::Currency(123_456),
            Expected::Currency(123_456),
        ),
        (
            CalcTy::Single,
            CalcConst::F32(2.5f32.to_bits()),
            Expected::F32(2.5),
        ),
        (
            CalcTy::Date,
            CalcConst::Date(43_845.0f64.to_bits()),
            Expected::Date(43_845.0),
        ),
        (CalcTy::Byte, CalcConst::I32(7), Expected::U8(7)),
        (CalcTy::Integer, CalcConst::I16(44), Expected::I16(44)),
        (CalcTy::Bool, CalcConst::Bool(true), Expected::Bool(true)),
    ];

    for (return_ty, value, expected) in cases {
        let program =
            proc_ref_unknown_signature_no_arg_return_program(return_ty, CalcTy::Variant, value);
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        let actual = outcome.values.get(1).expect("return local snapshot");
        match expected {
            Expected::I64(value) => assert_eq!(actual.as_i64(), Some(value)),
            Expected::Currency(value) => {
                assert_eq!(actual.as_currency_scaled_i64(), Some(value));
            }
            Expected::F32(value) => assert_eq!(actual.as_f32(), Some(value)),
            Expected::Date(value) => assert_eq!(actual.as_date_f64(), Some(value)),
            Expected::U8(value) => assert_eq!(actual.as_u8(), Some(value)),
            Expected::I16(value) => assert_eq!(actual.as_i16(), Some(value)),
            Expected::Bool(value) => assert_eq!(actual.as_bool(), Some(value)),
        }
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_sub() {
    let program = proc_ref_unknown_signature_long_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_i32_compatible_byval_long_sub() {
    let cases = vec![
        (
            proc_ref_unknown_signature_long_sub_with_byval_arg_program(CalcOperand::Const(
                CalcConst::I16(42),
            )),
            42,
        ),
        (
            proc_ref_unknown_signature_long_sub_with_byval_arg_program(CalcOperand::Const(
                CalcConst::Bool(true),
            )),
            -1,
        ),
        (
            proc_ref_unknown_signature_bool_local_byval_long_sub_program(),
            -1,
        ),
        (
            proc_ref_unknown_signature_byte_local_byval_long_sub_program(),
            7,
        ),
        (
            proc_ref_unknown_signature_scalar_local_byval_long_sub_program(
                "integer_value",
                CalcTy::Integer,
                CalcOperand::Const(CalcConst::I16(42)),
            ),
            42,
        ),
    ];
    for (program, expected) in cases {
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(
            outcome.values.get(1).and_then(Variant::as_i32),
            Some(expected)
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_variant_byval_long_sub() {
    let cases = vec![
        (
            proc_ref_unknown_signature_variant_byval_long_sub_program(
                CalcOperand::Const(CalcConst::I32(42)),
                CalcTy::Long,
            ),
            42,
        ),
        (
            proc_ref_unknown_signature_variant_byval_long_sub_program(
                CalcOperand::Const(CalcConst::I16(42)),
                CalcTy::Integer,
            ),
            42,
        ),
        (
            proc_ref_unknown_signature_byte_variant_byval_long_sub_program(),
            7,
        ),
        (
            proc_ref_unknown_signature_variant_byval_long_sub_program(
                CalcOperand::Const(CalcConst::Bool(true)),
                CalcTy::Bool,
            ),
            -1,
        ),
    ];
    for (program, expected) in cases {
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(
            outcome.values.get(1).and_then(Variant::as_i32),
            Some(expected)
        );
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_two_long_sub() {
    let program = proc_ref_unknown_signature_two_long_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_function_statement() {
    let program = proc_ref_unknown_signature_long_function_statement_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_variant_function_statement() {
    let program = proc_ref_unknown_signature_long_variant_function_statement_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_no_arg_function_statements() {
    enum Expected {
        Long(i32),
        Str(&'static str),
    }

    let cases = vec![
        (
            proc_ref_unknown_signature_no_arg_long_function_statement_program(),
            Expected::Long(42),
        ),
        (
            proc_ref_unknown_signature_no_arg_scalar_function_statement_program(
                "StoreAndReturnLongLong",
                CalcTy::LongLong,
                CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::I64(5_000_000_012)),
                },
            ),
            Expected::Long(42),
        ),
        (
            proc_ref_unknown_signature_no_arg_scalar_function_statement_program(
                "StoreAndReturnCurrency",
                CalcTy::Currency,
                CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Currency(123_456)),
                },
            ),
            Expected::Long(42),
        ),
        (
            proc_ref_unknown_signature_no_arg_scalar_function_statement_program(
                "StoreAndReturnSingle",
                CalcTy::Single,
                CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::F32(2.5f32.to_bits())),
                },
            ),
            Expected::Long(42),
        ),
        (
            proc_ref_unknown_signature_no_arg_scalar_function_statement_program(
                "StoreAndReturnDouble",
                CalcTy::Double,
                CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::F64(12.5f64.to_bits())),
                },
            ),
            Expected::Long(42),
        ),
        (
            proc_ref_unknown_signature_no_arg_scalar_function_statement_program(
                "StoreAndReturnDate",
                CalcTy::Date,
                CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Date(43_845.0f64.to_bits())),
                },
            ),
            Expected::Long(42),
        ),
        (
            proc_ref_unknown_signature_no_arg_scalar_function_statement_program(
                "StoreAndReturnByte",
                CalcTy::Byte,
                CalcInst::Coerce {
                    dst: CalcPlace::Local(LocalId(0)),
                    src: CalcOperand::Const(CalcConst::I32(7)),
                    target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Byte),
                },
            ),
            Expected::Long(42),
        ),
        (
            proc_ref_unknown_signature_no_arg_scalar_function_statement_program(
                "StoreAndReturnInteger",
                CalcTy::Integer,
                CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::I16(44)),
                },
            ),
            Expected::Long(42),
        ),
        (
            proc_ref_unknown_signature_no_arg_scalar_function_statement_program(
                "StoreAndReturnBool",
                CalcTy::Bool,
                CalcInst::Assign {
                    dst: CalcPlace::Local(LocalId(0)),
                    value: CalcOperand::Const(CalcConst::Bool(true)),
                },
            ),
            Expected::Long(42),
        ),
        (
            proc_ref_unknown_signature_no_arg_string_function_statement_program(),
            Expected::Str("alpha"),
        ),
        (
            proc_ref_unknown_signature_no_arg_variant_function_statement_program(),
            Expected::Long(42),
        ),
    ];

    for (program, expected) in cases {
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        match expected {
            Expected::Long(expected) => {
                assert_eq!(
                    outcome.values.get(1).and_then(Variant::as_i32),
                    Some(expected)
                );
            }
            Expected::Str(expected) => {
                assert_eq!(
                    outcome
                        .values
                        .get(1)
                        .and_then(|value| value.as_bstr().map(|text| text.as_str())),
                    Some(expected.to_string())
                );
            }
        }
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_byref_sub() {
    let program = proc_ref_unknown_signature_long_byref_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_byref_byval_sub() {
    let program = proc_ref_unknown_signature_long_byref_byval_sub_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_return() {
    let program = proc_ref_unknown_signature_long_return_program(CalcTy::Long);
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_return_with_arg_to_variant() {
    let program = proc_ref_unknown_signature_long_return_program(CalcTy::Variant);
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_variant_arg_long_return() {
    for dst_ty in [CalcTy::Long, CalcTy::Variant] {
        let program = proc_ref_unknown_signature_long_variant_arg_return_program(dst_ty);
        assert_eq!(verify_program(&program), Ok(()));
        let engine = JitEngine;
        let compiled = engine.compile_image(&[&program]).expect("compile");
        let host = NullHostServices::new(HostPolicy::default());
        let outcome = compiled.run(&host).expect("run");
        assert!(!outcome.raised, "{:?}", outcome.err);
        assert_eq!(outcome.values.get(2).and_then(Variant::as_i32), Some(42));
        assert_eq!(
            outcome.values.first().and_then(Variant::as_proc_ref),
            Some(2)
        );
    }
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_arg_variant_return() {
    let program = proc_ref_unknown_signature_long_arg_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_variant_arg_variant_return() {
    let program = proc_ref_unknown_signature_variant_arg_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(2).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_two_long_return() {
    let program = proc_ref_unknown_signature_two_long_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_two_long_variant_return() {
    let program = proc_ref_unknown_signature_two_long_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_byref_return() {
    let program = proc_ref_unknown_signature_long_byref_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(outcome.values.get(2).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_unknown_signature_long_byref_variant_return() {
    let program = proc_ref_unknown_signature_long_byref_variant_return_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(outcome.values.get(1).and_then(Variant::as_i32), Some(42));
    assert_eq!(outcome.values.get(2).and_then(Variant::as_i32), Some(42));
    assert_eq!(
        outcome.values.first().and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_known_string_byref() {
    let program = proc_ref_string_byref_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .first()
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.get(1).and_then(Variant::as_proc_ref),
        Some(1)
    );
}

#[test]
fn jit_call_proc_ref_dispatches_ambiguous_same_signature_string_byref() {
    let program = proc_ref_ambiguous_same_signature_string_byref_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised, "{:?}", outcome.err);
    assert_eq!(
        outcome
            .values
            .first()
            .and_then(|value| value.as_bstr().map(|text| text.as_str())),
        Some("beta".to_string())
    );
    assert_eq!(
        outcome.values.get(1).and_then(Variant::as_proc_ref),
        Some(2)
    );
}

#[test]
fn jit_call_proc_ref_invalid_target_seats_error_490() {
    let mut program = proc_ref_program();
    program.funcs[0].blocks[0]
        .instrs
        .retain(|inst| !matches!(inst, CalcInst::LoadProcRef { .. }));
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 490);
    assert_eq!(outcome.err.description, "invalid procedure reference");
}

#[test]
fn jit_call_proc_ref_out_of_range_target_seats_error_490() {
    let program = proc_ref_program();
    let mut globals = Vec::new();
    let mut globals_table = vec![&mut globals as *mut Vec<Variant>];
    let program_images = [JitProgramImage {
        index: 0,
        code: std::ptr::null(),
        program: &program,
        functions: std::ptr::null(),
        function_count: 2,
    }];
    let mut frame = new_jit_frame(&program, 0, &program.funcs[0]).expect("frame");
    frame.locals[1] = Variant::from_proc_ref(99);
    let mut run = JitRun {
        globals: globals_table.as_mut_ptr(),
        global_count: globals_table.len(),
        frames: vec![Box::new(frame)],
        explicit_refs: Vec::new(),
        for_each: Default::default(),
        as_new_slots: Default::default(),
        param_array_aliases: Default::default(),
        next_collection_instance_id: i32::MIN + 1,
        programs: program_images.as_ptr(),
        program_count: program_images.len(),
        current: Default::default(),
        spare: Vec::new(),
        parked: Vec::new(),
    };
    let host = NullHostServices::new(HostPolicy::default());
    let mut exec = ExecState::new(&host);
    exec.programs = vec![build_loaded(&program).expect("loaded")];
    let state = exec_state_as_raw(&mut exec);
    let args = [JitCallArgDesc {
        kind: 0,
        aux: 0,
        value: 21,
        area: AREA_GLOBAL as i32,
        index: 0,
    }];
    // SAFETY: owned `run` and the uniquely borrowed state remain live; `args`
    // contains the single initialized descriptor required by `argc`.
    let status = unsafe {
        rt_jit_call_proc_ref_i32(
            &mut run,
            state,
            AREA_LOCAL as i32,
            1,
            -1,
            JIT_PROC_REF_RET_LONG,
            1,
            args.as_ptr(),
            AREA_LOCAL as i32,
            2,
        )
    };
    assert_eq!(status, ST_FAULT);
    assert_eq!(exec.err_engine.err.number, 490);
    assert_eq!(
        exec.err_engine.err.description,
        "invalid procedure reference"
    );
}

#[test]
fn jit_expect_proc_ref_helper_seats_error_490_for_out_of_range_target() {
    let program = proc_ref_program();
    let mut globals = Vec::new();
    let mut globals_table = vec![&mut globals as *mut Vec<Variant>];
    let program_images = [JitProgramImage {
        index: 0,
        code: std::ptr::null(),
        program: &program,
        functions: std::ptr::null(),
        function_count: 2,
    }];
    let mut frame = new_jit_frame(&program, 0, &program.funcs[0]).expect("frame");
    frame.locals[1] = Variant::from_proc_ref(99);
    let mut run = JitRun {
        globals: globals_table.as_mut_ptr(),
        global_count: globals_table.len(),
        frames: vec![Box::new(frame)],
        explicit_refs: Vec::new(),
        for_each: Default::default(),
        as_new_slots: Default::default(),
        param_array_aliases: Default::default(),
        next_collection_instance_id: i32::MIN + 1,
        programs: program_images.as_ptr(),
        program_count: program_images.len(),
        current: Default::default(),
        spare: Vec::new(),
        parked: Vec::new(),
    };
    let host = NullHostServices::new(HostPolicy::default());
    let mut exec = ExecState::new(&host);
    exec.programs = vec![build_loaded(&program).expect("loaded")];
    let state = exec_state_as_raw(&mut exec);
    // SAFETY: owned `run` and the uniquely borrowed execution state remain live;
    // the helper reads only the initialized procedure-reference slot.
    let status = unsafe { rt_jit_expect_proc_ref_i32(&mut run, state, AREA_LOCAL as i32, 1, 1) };
    assert_eq!(status, ST_FAULT);
    assert_eq!(exec.err_engine.err.number, 490);
    assert_eq!(
        exec.err_engine.err.description,
        "invalid procedure reference"
    );
}

#[test]
fn jit_call_helper_installs_missing_for_omitted_variant_arg() {
    unsafe extern "C" fn assert_missing_entry(run: *mut JitRun, _state: *mut RawExecState) -> i32 {
        if run.is_null() {
            return ST_FAULT;
        }
        // SAFETY: null was rejected and this test owns the synthetic run.
        let run = unsafe { &mut *run };
        let got_missing = run
            .frames
            .last()
            .and_then(|frame| frame.locals.first())
            .and_then(Variant::as_error_code)
            == Some(MISSING_ARG);
        if got_missing { ST_OK } else { ST_FAULT }
    }

    let entry = CalcBlock {
        id: BlockId(0),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::Return,
    };
    let callee = CalcFunc {
        lines: Default::default(),
        name: "Touch".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![CalcLocal {
            name: "value".to_string(),
            ty: CalcTy::Variant,
            array_element: None,
            param: Some(CalcParamInfo {
                // Only a declared Optional parameter can be omitted.
                optional: true,
                by_ref: false,
                variadic: false,
                default: None,
            }),
            escaped: false,
        }],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![entry],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![callee],
        entry: None,
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };
    let mut globals = Vec::new();
    let functions: Vec<JitEntryFn> = vec![assert_missing_entry];
    let mut globals_table = vec![&mut globals as *mut Vec<Variant>];
    let program_images = [JitProgramImage {
        index: 0,
        code: std::ptr::null(),
        program: &program,
        functions: functions.as_ptr(),
        function_count: functions.len(),
    }];
    let mut run = JitRun {
        globals: globals_table.as_mut_ptr(),
        global_count: globals_table.len(),
        frames: vec![Box::new(
            new_jit_frame(&program, 0, &program.funcs[0]).expect("frame"),
        )],
        explicit_refs: Vec::new(),
        for_each: Default::default(),
        as_new_slots: Default::default(),
        param_array_aliases: Default::default(),
        next_collection_instance_id: i32::MIN + 1,
        programs: program_images.as_ptr(),
        program_count: program_images.len(),
        current: Default::default(),
        spare: Vec::new(),
        parked: Vec::new(),
    };
    let host = NullHostServices::new(HostPolicy::default());
    let mut exec = ExecState::new(&host);
    exec.programs = vec![build_loaded(&program).expect("loaded")];
    let state = exec_state_as_raw(&mut exec);
    let args = [JitCallArgDesc {
        kind: JIT_CALL_ARG_OMITTED,
        aux: 0,
        value: 0,
        area: 0,
        index: 0,
    }];
    // SAFETY: owned `run` and the uniquely borrowed state remain live; `args`
    // contains the single initialized descriptor required by `argc`.
    let status = unsafe { rt_jit_call_proc_i32(&mut run, state, 0, 1, args.as_ptr(), -1, -1) };
    assert_eq!(status, ST_OK);
}

#[test]
fn jit_call_helper_copies_variant_return() {
    unsafe extern "C" fn set_variant_return(run: *mut JitRun, _state: *mut RawExecState) -> i32 {
        if run.is_null() {
            return ST_FAULT;
        }
        // SAFETY: null was rejected and this test owns the synthetic run.
        let run = unsafe { &mut *run };
        let Some(ret) = run
            .frames
            .last_mut()
            .and_then(|frame| frame.locals.first_mut())
        else {
            return ST_FAULT;
        };
        *ret = Variant::from_i32(77);
        ST_OK
    }

    let entry = CalcBlock {
        id: BlockId(0),
        instrs: Vec::new(),
        fault_target: None,
        terminator: CalcTerminator::Return,
    };
    let callee = CalcFunc {
        lines: Default::default(),
        name: "GetValue".to_string(),
        kind: ProcedureKind::Function,
        locals: vec![CalcLocal {
            name: "GetValue".to_string(),
            ty: CalcTy::Variant,
            array_element: None,
            param: None,
            escaped: false,
        }],
        temps: Vec::new(),
        param_count: 0,
        return_local: Some(LocalId(0)),
        blocks: vec![entry],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![callee],
        globals: vec![CalcGlobal {
            name: "g".to_string(),
            ty: CalcTy::Variant,
            array_element: None,
        }],
        entry: None,
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };
    let mut globals = vec![Variant::empty()];
    let functions: Vec<JitEntryFn> = vec![set_variant_return];
    let mut globals_table = vec![&mut globals as *mut Vec<Variant>];
    let program_images = [JitProgramImage {
        index: 0,
        code: std::ptr::null(),
        program: &program,
        functions: functions.as_ptr(),
        function_count: functions.len(),
    }];
    let mut run = JitRun {
        globals: globals_table.as_mut_ptr(),
        global_count: globals_table.len(),
        frames: vec![Box::new(
            new_jit_frame(&program, 0, &program.funcs[0]).expect("frame"),
        )],
        explicit_refs: Vec::new(),
        for_each: Default::default(),
        as_new_slots: Default::default(),
        param_array_aliases: Default::default(),
        next_collection_instance_id: i32::MIN + 1,
        programs: program_images.as_ptr(),
        program_count: program_images.len(),
        current: Default::default(),
        spare: Vec::new(),
        parked: Vec::new(),
    };
    let host = NullHostServices::new(HostPolicy::default());
    let mut exec = ExecState::new(&host);
    exec.programs = vec![build_loaded(&program).expect("loaded")];
    let state = exec_state_as_raw(&mut exec);
    // SAFETY: owned `run` and the uniquely borrowed state remain live; this
    // zero-argument call permits null args and writes to a valid global slot.
    let status = unsafe {
        rt_jit_call_proc_i32(
            &mut run,
            state,
            0,
            0,
            std::ptr::null(),
            AREA_GLOBAL as i32,
            0,
        )
    };
    assert_eq!(status, ST_OK);
    assert_eq!(globals.first().and_then(Variant::as_i32), Some(77));
}

unsafe extern "C" fn nested_as_new_initializer_entry(
    run: *mut JitRun,
    state: *mut RawExecState,
) -> i32 {
    if run.is_null() || state.is_null() {
        return ST_FAULT;
    }
    let depth = {
        // SAFETY: the fake entry is invoked only through `jit_proc_invoke` with
        // the live synthetic run; this borrow ends before nested entry.
        unsafe { &*run }.frames.len()
    };
    if depth == 1 {
        // SAFETY: the test owns the live state/run pair; this shared As-New
        // path synchronously re-enters the same initializer at depth two.
        let nested = match unsafe {
            instantiate_as_new_for_jit(run, state, 0, CalcAsNew::ProjectClass { class: ClassId(0) })
        } {
            Ok(value) => value,
            Err(status) => return status,
        };
        // SAFETY: nested entry returned and no typed run borrow spans it.
        unsafe { &mut *run }.explicit_refs.push(nested);
    }
    // SAFETY: all nested entry work returned.
    unsafe { &mut *run }
        .explicit_refs
        .push(Variant::from_i32(depth as i32));
    ST_OK
}

#[test]
fn jit_fake_entry_reenters_as_new_and_registration_clears_before_context_drop() {
    let initializer = CalcFunc {
        lines: Default::default(),
        name: "Class_Initialize".to_string(),
        kind: ProcedureKind::Sub,
        locals: vec![CalcLocal {
            name: "Me".to_string(),
            ty: CalcTy::Variant,
            array_element: None,
            param: Some(CalcParamInfo {
                optional: false,
                by_ref: false,
                variadic: false,
                default: None,
            }),
            escaped: false,
        }],
        temps: Vec::new(),
        param_count: 1,
        return_local: None,
        blocks: vec![CalcBlock {
            id: BlockId(0),
            instrs: Vec::new(),
            fault_target: None,
            terminator: CalcTerminator::Return,
        }],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![initializer],
        classes: vec![CalcClass {
            name: "Widget".to_string(),
            runtime_type_name: None,
            predeclared: false,
            initialize: Some(FuncId(0)),
            terminate: None,
            fields: Vec::new(),
            methods: Vec::new(),
            events: Vec::new(),
            as_new_fields: Vec::new(),
            implements: Vec::new(),
        }],
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };
    let functions: Vec<JitEntryFn> = vec![nested_as_new_initializer_entry];
    let program_images = [JitProgramImage {
        index: 0,
        code: std::ptr::null(),
        program: &program,
        functions: functions.as_ptr(),
        function_count: functions.len(),
    }];
    let mut globals = Vec::new();
    let mut globals_table = vec![&mut globals as *mut Vec<Variant>];
    let mut run = JitRun {
        globals: globals_table.as_mut_ptr(),
        global_count: globals_table.len(),
        frames: Vec::new(),
        explicit_refs: Vec::new(),
        for_each: Default::default(),
        as_new_slots: Default::default(),
        param_array_aliases: Default::default(),
        next_collection_instance_id: i32::MIN + 1,
        programs: program_images.as_ptr(),
        program_count: program_images.len(),
        current: Default::default(),
        spare: Vec::new(),
        parked: Vec::new(),
    };
    let host = NullHostServices::new(HostPolicy::default());
    let mut exec = ExecState::new(&host);
    exec.programs = vec![build_loaded(&program).expect("loaded")];
    let state = exec_state_as_raw(&mut exec);
    let mut bridge_ctx = JitProcInvokeCtx {
        run: &raw mut run,
        state,
    };
    assert_eq!(
        // SAFETY: state, run, callback context, program, and fake entry table all
        // remain live until the registration guard is explicitly dropped.
        unsafe {
            rt_install_proc_invoker(
                state,
                (&raw mut bridge_ctx).cast::<c_void>(),
                Some(jit_proc_invoke),
            )
        },
        ST_OK
    );
    let registration = ProcInvokerRegistration { state };
    let mut object = Variant::empty();

    // SAFETY: the installed bridge and initialized output satisfy the object
    // helper contract; the fake initializer performs one nested As-New call.
    let status = unsafe { rt_project_new_object(state, 0, 0, &mut object) };

    assert_eq!(status, ST_OK);
    assert!(object.as_object_ref().is_some());
    assert!(run.frames.is_empty());
    assert!(run.param_array_aliases.is_empty());
    assert_eq!(
        run.explicit_refs
            .iter()
            .filter_map(Variant::as_i32)
            .collect::<Vec<_>>(),
        vec![2, 1]
    );

    drop(registration);
    exec.err_engine.clear_err();
    let mut after_clear = Variant::empty();
    // SAFETY: state/output remain live; this call must fail closed because
    // the RAII guard cleared the bridge before `bridge_ctx` can expire.
    let status_after_clear = unsafe { rt_project_new_object(state, 0, 0, &mut after_clear) };
    assert_eq!(status_after_clear, ST_FAULT);
    assert_eq!(exec.err_engine.err.number, 5);
    assert!(run.frames.is_empty());
}

#[test]
fn failing_local_and_extern_calls_restore_err_frames_and_real_paramarray_aliases() {
    unsafe extern "C" fn fail_after_observing_aliases(
        run: *mut JitRun,
        state: *mut RawExecState,
    ) -> i32 {
        if run.is_null() || state.is_null() {
            return ST_FAULT;
        }
        let alias_present = {
            // SAFETY: the fake entry receives the live stable run root and this
            // read-only inspection ends before seating the failure.
            let run = unsafe { &*run };
            let callee = run.frames.len().checked_sub(1);
            callee.is_some_and(|callee| {
                run.param_array_aliases.contains_key(&SlotAlias {
                    frame: Some(callee),
                    area: AREA_LOCAL,
                    index: 0,
                })
            })
        };
        if !alias_present {
            return ST_FAULT;
        }
        // SAFETY: the test owns the live state root for this synchronous entry.
        unsafe { rt_raise_runtime_error_number(state, 91) }
    }

    let program = paramarray_no_alias_call_program();
    let functions: Vec<JitEntryFn> = vec![fail_after_observing_aliases; 2];
    let program_images = [JitProgramImage {
        index: 0,
        code: std::ptr::null(),
        program: &program,
        functions: functions.as_ptr(),
        function_count: functions.len(),
    }];
    let mut globals = vec![Variant::from_i32(10)];
    let mut globals_table = vec![&mut globals as *mut Vec<Variant>];
    let caller_array =
        Variant::from_safearray(SafeArray::from_variants(vec![Variant::from_i32(10)]));
    let caller_alias = SlotAlias {
        frame: Some(0),
        area: AREA_TEMP,
        index: 0,
    };
    let element_alias = SlotAlias {
        frame: Some(0),
        area: AREA_GLOBAL,
        index: 0,
    };
    let mut caller_frame = new_jit_frame(&program, 0, &program.funcs[0]).expect("frame");
    caller_frame.temps[0] = caller_array.clone();
    let mut run = JitRun {
        globals: globals_table.as_mut_ptr(),
        global_count: globals_table.len(),
        frames: vec![Box::new(caller_frame)],
        explicit_refs: Vec::new(),
        for_each: Default::default(),
        as_new_slots: Default::default(),
        param_array_aliases: HashMap::from_iter([(caller_alias, vec![Some(element_alias)])]),
        next_collection_instance_id: i32::MIN + 1,
        programs: program_images.as_ptr(),
        program_count: program_images.len(),
        current: Default::default(),
        spare: Vec::new(),
        parked: Vec::new(),
    };
    let host = NullHostServices::new(HostPolicy::default());
    let mut exec = ExecState::new(&host);
    exec.programs = vec![build_loaded(&program).expect("loaded")];
    let state = exec_state_as_raw(&mut exec);
    let args = [JitCallArgDesc {
        kind: JIT_CALL_ARG_BYVAL_VARIANT,
        aux: JIT_VARIANT_OPERAND_PLACE,
        value: 0,
        area: AREA_TEMP as i32,
        index: 0,
    }];

    for call_extern in [false, true] {
        // Each call takes the array its caller made for it.
        run.frames[0].temps[0] = caller_array.clone();
        exec.err_engine
            .raise(Fault::described(7, "saved caller Err"), "AliasTest");
        exec.err_engine.error_mode = calcvba_rt_abi::ErrorMode::Goto(BlockId(7));
        // SAFETY: run/state/descriptor storage remains live and uniquely owned.
        let status = unsafe {
            if call_extern {
                rt_jit_call_extern_proc_i32(&mut run, state, 0, 1, 1, args.as_ptr(), -1, -1)
            } else {
                rt_jit_call_proc_i32(&mut run, state, 1, 1, args.as_ptr(), -1, -1)
            }
        };

        assert_eq!(status, ST_FAULT);
        assert_eq!(exec.err_engine.err.number, 91);
        assert_eq!(
            exec.err_engine.error_mode,
            calcvba_rt_abi::ErrorMode::Goto(BlockId(7))
        );
        assert_eq!(run.frames.len(), 1);
        assert_eq!(run.param_array_aliases.len(), 1);
        assert!(run.param_array_aliases.get(&caller_alias) == Some(&vec![Some(element_alias)]));
    }
}

#[test]
fn jit_lowers_explicit_termination_drain_with_current_run_handle() {
    let main = CalcFunc {
        lines: Default::default(),
        name: "Main".to_string(),
        kind: ProcedureKind::Sub,
        locals: Vec::new(),
        temps: Vec::new(),
        param_count: 0,
        return_local: None,
        blocks: vec![CalcBlock {
            id: BlockId(0),
            instrs: vec![CalcInst::DrainTerminations],
            fault_target: None,
            terminator: CalcTerminator::Return,
        }],
        entry: BlockId(0),
    };
    let program = CalcProgram {
        funcs: vec![main],
        entry: Some(FuncId(0)),
        unit_name: "VBAProject".to_string(),
        ..CalcProgram::empty()
    };
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());

    let outcome = compiled.run(&host).expect("run");

    assert!(!outcome.raised, "{:?}", outcome.err);
}

#[test]
fn jit_lowers_compare_and_branch_control_flow() {
    let program = branch_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(42));
    assert_eq!(outcome.values.get(1).and_then(Variant::as_bool), Some(true));
}

#[test]
fn jit_lowers_bool_logical_and_not_control_flow() {
    let program = bool_logical_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(1));
}

#[test]
fn jit_lowers_numeric_logical_long() {
    let program = numeric_logical_program();
    assert_eq!(verify_program(&program), Ok(()));
    let engine = JitEngine;
    let compiled = engine.compile_image(&[&program]).expect("compile");
    let host = NullHostServices::new(HostPolicy::default());
    let outcome = compiled.run(&host).expect("run");
    assert!(!outcome.raised);
    assert_eq!(outcome.values.first().and_then(Variant::as_i32), Some(10));
}

#[test]
fn symbol_sanitizer_keeps_stable_names() {
    let name = sanitize_symbol("Main.Worker$");
    assert_eq!(name, "Main_Worker_");
    let _ = ProjectMemberKind::Method;
    let _ = GlobalId(0);
}

/// Windows commits a thread's stack one guard page at a time, so a frame larger than a page has to
/// touch each page in order before using it; a store past the guard page faults (0xC0000005).
/// AtlasProbe's `ApplyTyped` compiles to a 139,600-byte JIT frame and crashed every typed-shape
/// atlas row on Windows (dc-759hh.4), so every frame the JIT emits probes the stack.
#[cfg(target_arch = "x86_64")]
#[test]
fn jit_frames_larger_than_a_page_probe_each_page() {
    for (opt_level, allocator) in [
        ("speed", "backtracking"),
        ("none", "backtracking"),
        ("none", "single_pass"),
    ] {
        let isa = native_isa(opt_level, allocator).expect("isa");
        let mut context = cranelift_codegen::Context::new();
        context.func.signature = ir::Signature::new(isa.default_call_conv());
        context
            .func
            .signature
            .returns
            .push(AbiParam::new(types::I64));
        let mut builder_context = FunctionBuilderContext::new();
        {
            let mut b = FunctionBuilder::new(&mut context.func, &mut builder_context);
            let slot = b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                139_600,
                3,
            ));
            let entry = b.create_block();
            b.switch_to_block(entry);
            let address = b.ins().stack_addr(types::I64, slot, 0);
            b.ins().return_(&[address]);
            b.seal_all_blocks();
            b.finalize();
        }
        context.set_disasm(true);
        let code = context
            .compile(&*isa, &mut Default::default())
            .expect("compile");
        let listing = code.vcode.as_deref().unwrap_or_default();
        assert!(
            listing.contains("stack_probe_loop") && listing.contains("guard_size=4096"),
            "{opt_level}: a 139,600-byte frame without a page-by-page stack probe:\n{listing}"
        );
    }
}

/// The same frame, run: JIT code whose frame is larger than a page, on a fresh thread whose stack
/// is committed only as far as it has been used. Without stack probes this faulted (0xC0000005)
/// on Windows, as every typed-shape atlas row did (dc-759hh.4).
#[cfg(target_arch = "x86_64")]
#[test]
fn jit_code_with_a_frame_larger_than_a_page_runs_on_a_fresh_thread() {
    let isa = native_isa("speed", "backtracking").expect("isa");
    let mut module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
    let mut context = module.make_context();
    context
        .func
        .signature
        .returns
        .push(AbiParam::new(types::I64));
    let id = module
        .declare_function("big_frame", Linkage::Local, &context.func.signature)
        .expect("declare");
    let mut builder_context = FunctionBuilderContext::new();
    {
        let mut b = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let slot =
            b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 139_600, 3));
        let entry = b.create_block();
        b.switch_to_block(entry);
        let seven = b.ins().iconst(types::I64, 7);
        b.ins().stack_store(seven, slot, 0);
        let loaded = b.ins().stack_load(types::I64, slot, 0);
        b.ins().return_(&[loaded]);
        b.seal_all_blocks();
        b.finalize();
    }
    module.define_function(id, &mut context).expect("define");
    module.finalize_definitions().expect("finalize");
    let code = module.get_finalized_function(id) as usize;
    let answer = std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            // SAFETY: `code` is the finalized function above, which takes nothing and returns an
            // i64 in the platform's C calling convention; the module outlives the call.
            let big_frame = unsafe { std::mem::transmute::<usize, extern "C" fn() -> i64>(code) };
            big_frame()
        })
        .expect("spawn")
        .join()
        .expect("join");
    assert_eq!(answer, 7);
}

#[test]
fn the_first_refused_procedure_is_reported_whichever_thread_lowers_it() {
    let mut program = straight_line_program();
    let body = program.funcs[0].clone();
    program.funcs = (0..60)
        .map(|index| {
            let mut func = body.clone();
            func.name = format!("Proc{index}");
            if index == 41 || index == 23 || index == 58 {
                // A `For Each` cursor is always a temporary: this shape is refused.
                func.blocks[0].instrs.push(CalcInst::ForEachEnd {
                    iter: CalcPlace::Local(calcvba_ir::LocalId(0)),
                });
            }
            func
        })
        .collect();
    for _ in 0..8 {
        let refused = JitEngine.compile_image(&[&program]).map(drop);
        let message = refused.expect_err("refused").to_string();
        assert!(message.contains("Proc23:"), "{message}");
    }
}

/// Machine code would not notice another signature; WebAssembly stops at the call.
#[cfg(target_family = "wasm")]
#[test]
fn every_helper_has_the_signature_that_compiled_code_calls() {
    let mut builder = runtime::JitConfiguration::native()
        .expect("target")
        .builder();
    helpers::register_symbols(&mut builder);
    builder.symbol("another", helpers::rt_jit_load_i32 as *const u8);
    let mut module = JITModule::new(builder);
    helpers::declare_imports(&mut module).expect("imports");
    let nothing = module.make_signature();
    module
        .declare_function("another", Linkage::Import, &nothing)
        .expect("import");
    let wrong = module.mismatched_imports().expect("a check");
    assert_eq!(wrong, ["another"]);
}
