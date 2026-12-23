//! How a frameless procedure takes its arguments.
//!
//! A number comes in a register, also one passed ByRef: the procedure returns the new values of
//! those it writes, and the caller stores them. An array of numbers or records, and a record,
//! stays where it is: the procedure gets its address. That is the same as naming the caller's
//! variables as long as no number in a register is also in a variable that the procedure writes
//! ([`LowerFunc::stay_apart`], [`LowerFunc::name_one_variable`]).

use super::*;
use crate::inline::places::Way;
use calcvba_automation::abi::{VT_ARRAY, VT_BYREF};
use calcvba_ir::TempId;

/// What a frameless procedure can hold in a variable.
pub(super) enum Taken {
    Number(Lane),
    /// A ByRef array, by the `VARTYPE` of its elements.
    Array(u16),
    /// A ByRef record.
    Record,
}

/// What `func` takes in a parameter or holds in another variable, `None` for what no frameless
/// procedure can.
pub(super) fn taken(func: &CalcFunc, index: usize) -> Option<Taken> {
    let local = &func.locals[index];
    let by_ref = match &local.param {
        Some(info) if info.variadic => return None,
        info => info.as_ref().is_some_and(|info| info.by_ref),
    };
    match &local.ty {
        CalcTy::Array(element, _) if by_ref => element_vartype(element).map(Taken::Array),
        CalcTy::Record(_) if by_ref => Some(Taken::Record),
        ty => Lane::of(ty).map(Taken::Number),
    }
}

fn element_vartype(element: &CalcTy) -> Option<u16> {
    match element {
        CalcTy::Record(_) => Some(VarType::Record as u16),
        element => Lane::of(element).map(Lane::vartype),
    }
}

/// Where an argument is that the procedure gets the address of, or that compiled code finds there.
pub(crate) enum Source<'o> {
    /// A variable, or a temporary that names what `MakeRef` found.
    Place(CalcPlace),
    /// What `MakeRef` would find, which this call then does without.
    Way(Way<'o>),
}

/// An argument of a frameless call.
pub(crate) enum Argument<'o> {
    /// A number by value.
    Number(Lane, CalcOperand),
    /// A number in a variable, ByRef, that the procedure only reads.
    Named(Lane, CalcPlace),
    /// The same for one it writes.
    Written(Lane, CalcPlace),
    /// A number in an array or a record.
    Element {
        lane: Lane,
        from: Source<'o>,
        written: bool,
    },
    Array(Source<'o>, u16),
    Record(Source<'o>),
}

/// The `MakeRef` temporaries that only the next call reads, and where they lead.
pub(crate) type Made<'o> = Vec<(TempId, Way<'o>)>;

impl Argument<'_> {
    fn is_written(&self) -> bool {
        matches!(
            self,
            Self::Written(..) | Self::Element { written: true, .. }
        )
    }
}

impl LowerFunc<'_> {
    /// The argument for a ByRef parameter, `None` for one that only an ordinary call can take.
    pub(super) fn by_ref_argument<'o>(
        &self,
        place: CalcPlace,
        callee: &CalcFunc,
        index: usize,
        known: Known,
        made: &mut Made<'o>,
    ) -> Result<Option<Argument<'o>>, JitError> {
        let written = known.writes_param(index);
        let way = |made: &mut Made<'o>| {
            let found = made
                .iter()
                .position(|(temp, _)| place == CalcPlace::Temp(*temp));
            match found {
                Some(at) => Source::Way(made.swap_remove(at).1),
                None => Source::Place(place),
            }
        };
        let named = match place {
            CalcPlace::Temp(temp) if self.names_a_variable(temp) => Some(temp),
            _ => None,
        };
        let param = &callee.locals[index].ty;
        Ok(match taken(callee, index) {
            Some(Taken::Number(lane)) => match named {
                Some(_) => (self.declared_ty(place)? == param).then(|| Argument::Element {
                    lane,
                    from: way(made),
                    written,
                }),
                None if self.place_ty(place)? != param => None,
                None if written => Some(Argument::Written(lane, place)),
                None => Some(Argument::Named(lane, place)),
            },
            Some(Taken::Array(vartype)) => {
                let same = matches!((self.declared_ty(place)?, param),
                    (CalcTy::Array(given, _), CalcTy::Array(wanted, _)) if given == wanted);
                let kept = named.is_some() || !matches!(place, CalcPlace::Temp(_));
                (same && kept).then(|| Argument::Array(way(made), vartype))
            }
            Some(Taken::Record) => {
                (self.declared_ty(place)? == param).then(|| Argument::Record(way(made)))
            }
            None => None,
        })
    }

    /// Whether nothing the procedure writes can be something else it uses, apart from what
    /// [`Self::name_one_variable`] compares when the call runs.
    pub(super) fn stay_apart(&self, arguments: &[Argument<'_>], known: Known) -> bool {
        let place_of = |argument: &Argument<'_>| match argument {
            Argument::Named(_, place) | Argument::Written(_, place) => Some(*place),
            _ => None,
        };
        let holds_more = arguments
            .iter()
            .any(|argument| matches!(argument, Argument::Array(..) | Argument::Record(_)));
        arguments.iter().enumerate().all(|(index, argument)| {
            if !argument.is_written() {
                // It reads it once, when it starts.
                let elsewhere = match argument {
                    Argument::Named(_, place) => self.is_reference(*place),
                    Argument::Element { .. } => true,
                    _ => false,
                };
                return !(elsewhere && known.changes);
            }
            let (outside, inside) = match argument {
                Argument::Written(_, place @ CalcPlace::Global(_)) => {
                    (true, self.is_reference(*place))
                }
                Argument::Written(_, place) => {
                    (self.is_reference(*place), self.is_reference(*place))
                }
                _ => (false, true),
            };
            let twice = place_of(argument).is_some_and(|place| {
                arguments
                    .iter()
                    .enumerate()
                    .any(|(other, argument)| other != index && place_of(argument) == Some(place))
            });
            !(twice || outside && (known.reads || known.writes) || inside && holds_more)
        })
    }

    /// Where an argument is that is not only in a register. Control goes to `other` when only an
    /// ordinary call can take it from there.
    pub(super) fn argument_address(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        argument: &Argument<'_>,
        other: ir::Block,
    ) -> Result<Option<Value>, JitError> {
        let (from, vartype) = match argument {
            Argument::Number(..) | Argument::Named(..) | Argument::Written(..) => return Ok(None),
            Argument::Element { lane, from, .. } => (from, Some(lane.vartype())),
            Argument::Array(from, vartype) => (from, Some(VT_ARRAY | vartype)),
            Argument::Record(from) => (from, None),
        };
        let place = match from {
            Source::Way(way) => return Ok(Some(self.emit_way_to(builder, module, way, other)?)),
            Source::Place(place) => *place,
        };
        let Some(vartype) = vartype else {
            return Ok(Some(self.emit_record_data(builder, place, other)?));
        };
        let go_on = |builder: &mut FunctionBuilder<'_>, condition: Value| {
            let [next] = self.branches(builder);
            builder.ins().brif(condition, next, &[], other, &[]);
            self.enter(builder, next);
        };
        if let Some((payload, _)) = self.reference_address(place) {
            go_on(builder, payload);
            return Ok(Some(payload));
        }
        let named = matches!(place, CalcPlace::Temp(_));
        let expected = if named { VT_BYREF | vartype } else { vartype };
        let cell = self.cell_address(builder, place)?;
        let held = builder.ins().load(types::I16, trusted(), cell, 0);
        let holds = builder.ins().icmp_imm(
            ir::condcodes::IntCC::Equal,
            held,
            i64::from(expected.cast_signed()),
        );
        go_on(builder, holds);
        Ok(Some(if named {
            builder.ins().load(types::I64, trusted(), cell, PAYLOAD)
        } else {
            builder.ins().iadd_imm(cell, i64::from(PAYLOAD))
        }))
    }

    /// Whether two of the arguments are one variable, for those of which that is only known when
    /// the call runs: an element or a field, and a variable this procedure was itself given.
    pub(super) fn name_one_variable(
        &self,
        builder: &mut FunctionBuilder<'_>,
        arguments: &[Argument<'_>],
        addresses: &[Option<Value>],
    ) -> Result<Option<Value>, JitError> {
        let mut found: Vec<(Value, bool)> = Vec::new();
        let mut same = None;
        for (argument, address) in arguments.iter().zip(addresses) {
            let address = match argument {
                Argument::Element { .. } => *address,
                Argument::Named(_, place) | Argument::Written(_, place) => {
                    match self.reference_address(*place) {
                        Some((payload, _)) => Some(payload),
                        // Only a reference may lead to it too.
                        None if matches!(place, CalcPlace::Global(_)) => {
                            let cell = self.cell_address(builder, *place)?;
                            Some(builder.ins().iadd_imm(cell, i64::from(PAYLOAD)))
                        }
                        None => None,
                    }
                }
                _ => None,
            };
            let Some(address) = address else { continue };
            for (other, written) in &found {
                if *written || argument.is_written() {
                    let one = builder
                        .ins()
                        .icmp(ir::condcodes::IntCC::Equal, address, *other);
                    same = Some(match same {
                        Some(before) => builder.ins().bor(before, one),
                        None => one,
                    });
                }
            }
            found.push((address, argument.is_written()));
        }
        Ok(same)
    }

    /// What the procedure gets for an argument.
    pub(super) fn argument_value(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        argument: &Argument<'_>,
        address: Option<Value>,
    ) -> Result<Value, JitError> {
        match (argument, address) {
            (Argument::Number(lane, operand), _) => {
                self.lower_lane_operand(builder, module, *lane, operand)
            }
            (Argument::Named(lane, place) | Argument::Written(lane, place), _) => {
                self.lower_lane_operand(builder, module, *lane, &CalcOperand::Use(*place))
            }
            (Argument::Element { lane, .. }, Some(address)) => {
                Ok(self.load_payload(builder, *lane, address, 0))
            }
            (Argument::Array(..) | Argument::Record(_), Some(address)) => Ok(address),
            // A frameless caller passes on what it was given.
            (
                Argument::Array(Source::Place(place), _) | Argument::Record(Source::Place(place)),
                None,
            ) => {
                let given = self.reference_address(*place).map(|(address, _)| address);
                let missing = "a frameless procedure has no arrays or records of its own";
                given.ok_or_else(|| JitError::unsupported(missing))
            }
            (Argument::Element { .. } | Argument::Array(..) | Argument::Record(_), None) => Err(
                JitError::unsupported("a frameless procedure names no elements"),
            ),
        }
    }

    /// Store what the procedure wrote.
    pub(super) fn store_argument(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        argument: &Argument<'_>,
        address: Option<Value>,
        value: Value,
    ) -> Result<(), JitError> {
        match (argument, address) {
            (Argument::Written(lane, place), _) => {
                self.store_scalar(builder, module, *place, *lane, value)?;
            }
            (Argument::Element { lane, .. }, Some(address)) => {
                self.store_payload(builder, *lane, value, address);
            }
            _ => {}
        }
        Ok(())
    }
}
