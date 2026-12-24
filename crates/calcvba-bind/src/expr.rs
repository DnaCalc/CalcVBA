//! The expression binder: `bind_expr` walks every expression CST node, infers a
//! `VarTypeRef` bottom-up, and emits a `CoreValue` (plus a `CorePlace` when the
//! expression denotes an l-value).

use calcvba_bundle::coreir::{
    CoerceTarget, CoreArg, CoreBinOp, CoreCallee, CoreConst, CorePlace, CoreUnOp, CoreValue,
};
use calcvba_bundle::{BundleImport, ExportToken, ProjectMemberKind};
use calcvba_bundle::{NumericMode, RealStep};
use calcvba_symbol::binding::DispatchRoute;
use calcvba_symbol::model::SymbolKind;
use calcvba_symbol::signature::{BuiltinType, VarTypeRef};
use calcvba_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

use crate::call::com_member_return_type;
use crate::error::BindError;
use crate::semantic::ComCallSelector;
use crate::types;
use crate::{Bound, ProcLower};

pub(crate) fn builtin(b: BuiltinType) -> VarTypeRef {
    VarTypeRef::Builtin(b)
}

pub(crate) fn value_bound(mut value: CoreValue, ty: VarTypeRef) -> Bound {
    if let CoreValue::Call {
        callee: calcvba_bundle::coreir::CoreCallee::LateDispatch { return_type, .. },
        ..
    } = &mut value
        && matches!(ty, VarTypeRef::Object(_))
    {
        *return_type = Some(ty.clone());
    }
    Bound {
        value,
        ty,
        place: None,
    }
}

impl<'a> ProcLower<'a> {
    pub(crate) fn bind_expr(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        if let Some((_, _, bound)) = self
            .bound_ahead
            .take_if(|(kind, range, _)| (*kind, *range) == (node.kind(), node.text_range()))
        {
            return Ok(bound);
        }
        self.g.sites.clear();
        let bound = self
            .bind_expr_node(node)
            .inspect_err(|error| self.g.sites.note_node(node, error))?;
        if let Some(collector) = self.g.collector {
            collector.expression_type(node, &bound.ty);
        }
        Ok(bound)
    }

    fn bind_expr_node(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        match node.kind() {
            SyntaxKind::LiteralExpr => self.bind_literal(node),
            SyntaxKind::IdentExpr => self.bind_ident(node),
            SyntaxKind::ParenExpr => {
                let inner = node
                    .paren_inner()
                    .ok_or_else(|| BindError::Malformed("empty ()".into()))?;
                self.bind_expr(inner)
            }
            SyntaxKind::UnaryExpr => self.bind_unary(node),
            SyntaxKind::BinaryExpr => self.bind_binary(node),
            SyntaxKind::IndexExpr => self.bind_index_or_call(node),
            SyntaxKind::MemberExpr => self.bind_member(node),
            SyntaxKind::NewExpr => self.bind_new(node),
            SyntaxKind::AddressOfExpr => self.bind_address_of(node),
            SyntaxKind::ErrorNode => Err(BindError::Malformed("error expression node".into())),
            other => Err(BindError::Unsupported(format!("expression {other:?}"))),
        }
    }

    fn bind_literal(&self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        let tok = node
            .first_significant_token()
            .ok_or_else(|| BindError::Malformed("empty literal".into()))?;
        let (value, ty) = match tok.kind {
            SyntaxKind::IntLiteral => {
                let c = parse_int(tok.text)?;
                let ty = const_type(&c);
                (c, ty)
            }
            SyntaxKind::HexLiteral => {
                let c = parse_radix(tok.text, 16)?;
                let ty = radix_literal_type(&c);
                (c, ty)
            }
            SyntaxKind::OctLiteral => {
                let c = parse_radix(tok.text, 8)?;
                let ty = radix_literal_type(&c);
                (c, ty)
            }
            SyntaxKind::FloatLiteral => {
                // `@` → Currency, `!` → Single, `#`/none → Double (the trailing
                // type-declaration character; see `CoreConst::from_float_literal`).
                let c = CoreConst::from_float_literal(tok.text)
                    .ok_or_else(|| BindError::Malformed(format!("float literal `{}`", tok.text)))?;
                let ty = const_type(&c);
                (c, ty)
            }
            SyntaxKind::StringLiteral => (
                CoreConst::Str(unquote(tok.text)),
                builtin(BuiltinType::String),
            ),
            SyntaxKind::KwTrue => (CoreConst::Bool(true), builtin(BuiltinType::Boolean)),
            SyntaxKind::KwFalse => (CoreConst::Bool(false), builtin(BuiltinType::Boolean)),
            SyntaxKind::KwEmpty => (CoreConst::Empty, VarTypeRef::Variant),
            SyntaxKind::KwNull => (CoreConst::Null, VarTypeRef::Variant),
            SyntaxKind::KwNothing => (CoreConst::Nothing, VarTypeRef::Variant),
            SyntaxKind::DateLiteral => (
                CoreConst::Date(
                    calcvba_symbol::const_eval::date::parse_date_literal_serial_bits(tok.text)
                        .ok_or_else(|| {
                            BindError::Malformed(format!("date literal `{}`", tok.text))
                        })?,
                ),
                builtin(BuiltinType::Date),
            ),
            other => return Err(BindError::Unsupported(format!("literal {other:?}"))),
        };
        Ok(value_bound(CoreValue::Const(value), ty))
    }

    fn bind_ident(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        let tok = node
            .ident_name_token()
            .ok_or_else(|| BindError::Malformed("identifier without name".into()))?;
        let name = tok.text;
        if node.ident_is_me() {
            let me = self.me_value().ok_or(BindError::InvalidUseOfMe)?;
            let ty = self
                .info
                .class_name
                .as_deref()
                .map(|n| VarTypeRef::Object(n.to_string()))
                .unwrap_or(VarTypeRef::Variant);
            let place = match &me {
                CoreValue::Load(p) => Some(p.clone()),
                _ => None,
            };
            return Ok(Bound {
                value: me,
                ty,
                place,
            });
        }
        // Reading the function's own name yields the result pseudo-variable.
        if let Some(rl) = self.return_target(name) {
            let place = CorePlace::Local(rl);
            return Ok(Bound {
                value: CoreValue::Load(place.clone()),
                ty: self.info.return_type.clone(),
                place: Some(place),
            });
        }
        let binding = match self.resolve_suffixed(node, name) {
            Some(b) => b,
            None => {
                // An unresolved bare name may still be a `VB_PredeclaredId` class
                // name (a referenced project's exposed predeclared instance is not a
                // global-namespace name, so it doesn't `resolve`).
                if let Some(bound) = self.bind_predeclared_instance(name)? {
                    return Ok(bound);
                }
                // A foreign name `[A1+1]` VBA does not know is the host's evaluation of it.
                if let Some(bound) = self.bind_foreign_name(name) {
                    return Ok(bound);
                }
                let (place, ty) = self.implicit_local(name)?;
                return Ok(Bound {
                    value: CoreValue::Load(place.clone()),
                    ty,
                    place: Some(place),
                });
            }
        };
        // A referenced project's published `Const`/`Enum` value carries its literal
        // in the route (surface-driven, no shared-symbol dependence).
        if let DispatchRoute::ConstValue(c) = &binding.route {
            return Ok(value_bound(CoreValue::Const(c.clone()), const_type(c)));
        }
        // A host-injected coclass used as a value: the host's instance of that class.
        if let DispatchRoute::ComObjectRoot { type_name, prog_id } = &binding.route {
            let class = prog_id.clone().unwrap_or_else(|| type_name.clone());
            return Ok(self.app_object_receiver(type_name, &class));
        }
        // `ActiveSheet`, `ThisWorkbook`: a member of the library's application object.
        if let DispatchRoute::AppObjectMember { type_name, class } = &binding.route {
            let recv = self.app_object_receiver(type_name, class);
            return self.bind_member_value(recv, crate::unbracket_identifier(name));
        }
        // An active-project `Const`/`Enum` member: its value is folded once in the
        // symbol layer (the published type system's single source of truth).
        if let Some(sym) = binding.symbol
            && let Some(c) = self.g.env.const_value(sym)
        {
            return Ok(value_bound(CoreValue::Const(c.clone()), const_type(c)));
        }
        // A `Const`/`Enum` member that did not fold is unresolvable (e.g. a circular
        // `Const` dependency) — a hard error, as in VBA. (Folding is non-fatal in the
        // symbol layer so one bad const can't abort a whole closure's binding; the
        // error surfaces here, at the use site.)
        if let Some(sym) = binding.symbol
            && matches!(
                self.g.env.symbols.symbol(sym).map(|s| s.kind),
                Some(SymbolKind::Const | SymbolKind::EnumMember)
            )
        {
            return Err(BindError::Unsupported(format!(
                "`{name}` is not a resolvable constant"
            )));
        }
        // A plain variable read.
        if let DispatchRoute::Value = binding.route
            && let Some(sym) = binding.symbol
            && let Some((place, ty)) = self.place_for_symbol(sym)
        {
            return Ok(Bound {
                value: CoreValue::Load(place.clone()),
                ty,
                place: Some(place),
            });
        }
        // A `VB_PredeclaredId` class name (which resolves as a class type/module, not
        // a plain value) → its global singleton instance.
        if let Some(bound) = self.bind_predeclared_instance(name)? {
            return Ok(bound);
        }
        if self.binding_is_module(&binding) {
            return Err(self.module_as_value_error(name));
        }
        // Otherwise a constant or a 0-argument call.
        self.bind_call_route(name, &binding, None)
    }

    /// An unresolved foreign name `[text]`: the text evaluated by the first application object
    /// that has a `DISPID_EVALUATE` member (Excel's `Global._Evaluate`). `None` for an
    /// ordinary name, or when no referenced library has such an application object.
    pub(crate) fn bind_foreign_name(&self, name: &str) -> Option<Bound> {
        let text = crate::foreign_name_text(name)?;
        let (type_name, class) = self.g.env.foreign_evaluator()?;
        let recv = self.app_object_receiver(&type_name, &class);
        Some(self.evaluate_foreign(recv.value, text))
    }

    /// A `VB_PredeclaredId` class referenced by its name → its global singleton: an
    /// active-project class lowers to `CoreValue::Predeclared`; a referenced project's
    /// exposed predeclared class lowers to a cross-bundle `CoreValue::PredeclaredExtern`
    /// (registering a `Class` import). These are VBA's document/class predeclared
    /// instances — `ThisWorkbook`, `Sheet1`, `UserForm1`, … Returns `None` when `name`
    /// is not a predeclared class.
    pub(crate) fn bind_predeclared_instance(
        &mut self,
        name: &str,
    ) -> Result<Option<Bound>, BindError> {
        let folded = calcvba_symbol::model::fold_identifier(name);
        if let Some(&class_id) = self.g.ids.predeclared_class_of.get(&folded) {
            let class_name = self.g.ids.classes[class_id.0].name.clone();
            let place = CorePlace::Predeclared { class: class_id };
            return Ok(Some(Bound {
                value: CoreValue::Predeclared { class: class_id },
                ty: VarTypeRef::Object(class_name),
                place: Some(place),
            }));
        }
        if let Some((unit, class)) = self.g.env.resolve_extern_predeclared(name) {
            let import = self.g.intern_import(BundleImport {
                unit,
                token: ExportToken::Class {
                    name: class.clone(),
                },
            });
            let place = CorePlace::PredeclaredExtern { import };
            return Ok(Some(Bound {
                value: CoreValue::PredeclaredExtern { import },
                ty: VarTypeRef::Object(class),
                place: Some(place),
            }));
        }
        Ok(None)
    }

    fn bind_unary(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        let op = node
            .unary_op_token()
            .ok_or_else(|| BindError::Malformed("unary without operator".into()))?;
        let operand_node = node
            .unary_operand()
            .ok_or_else(|| BindError::Malformed("unary without operand".into()))?;
        let operand = self.bind_expr(operand_node)?;
        let operand = if matches!(op.kind, SyntaxKind::Minus | SyntaxKind::KwNot) {
            let operand = self.bind_default_member_value_context(operand, operand_node)?;
            self.object_operand_value(operand, operand_node)
        } else {
            operand
        };
        match op.kind {
            SyntaxKind::Plus => Ok(operand),
            // Unary minus is fixed-typed arithmetic: `-ai` (Integer) overflows at
            // `-(-32768)`; the numeric regime rides on the op.
            SyntaxKind::Minus => {
                // Negating a `Byte` yields an `Integer` in Office (`-CByte(200)` is -200).
                let ty = if matches!(operand.ty, VarTypeRef::Builtin(BuiltinType::Byte)) {
                    builtin(BuiltinType::Integer)
                } else {
                    operand.ty.clone()
                };
                if types::is_real(&ty) {
                    return Ok(self.real(RealStep::Neg, operand, None, ty));
                }
                let value = CoreValue::Unary {
                    op: CoreUnOp::Negate,
                    expr: Box::new(operand.value),
                    num: self.g.numeric_mode(&ty),
                };
                Ok(value_bound(value, ty))
            }
            SyntaxKind::KwNot => {
                // `Not` of a Variant keeps its operand's subtype (`Not w` of an Integer default
                // is the Integer -43).
                let ty = if matches!(operand.ty, VarTypeRef::Variant) {
                    VarTypeRef::Variant
                } else if matches!(
                    operand.ty,
                    VarTypeRef::Builtin(BuiltinType::Byte | BuiltinType::Integer)
                ) {
                    // `Not` keeps a Byte or Integer (`Not CByte(1)` is the Byte 254).
                    operand.ty.clone()
                } else if types::is_boolean(&operand.ty) {
                    builtin(BuiltinType::Boolean)
                } else if self.g.is_longlong(&operand.ty) {
                    builtin(BuiltinType::LongLong)
                } else {
                    builtin(BuiltinType::Long)
                };
                Ok(value_bound(
                    CoreValue::Unary {
                        op: CoreUnOp::Not,
                        expr: Box::new(self.typed_string_as_long(operand.value, &operand.ty)),
                        num: NumericMode::Widening,
                    },
                    ty,
                ))
            }
            other => Err(BindError::Unsupported(format!("unary {other:?}"))),
        }
    }

    /// One typed floating operation (`CoreValue::Real`).
    pub(crate) fn real(
        &self,
        op: RealStep,
        lhs: Bound,
        rhs: Option<Bound>,
        ty: VarTypeRef,
    ) -> Bound {
        if op == RealStep::Neg {
            let negated = match lhs.value {
                CoreValue::Const(CoreConst::F64(bits)) => {
                    Some(CoreConst::F64((-f64::from_bits(bits)).to_bits()))
                }
                CoreValue::Const(CoreConst::F32(bits)) => {
                    Some(CoreConst::F32((-f32::from_bits(bits)).to_bits()))
                }
                _ => None,
            };
            if let Some(negated) = negated {
                return value_bound(CoreValue::Const(negated), ty);
            }
        }
        // An operand keeps its declared type: that is how it is read, whatever carries it.
        let operand = |operand: Bound| {
            Box::new(match operand.value {
                value @ (CoreValue::Real { .. } | CoreValue::Const(_)) => value,
                value if types::is_text(&operand.ty) => {
                    self.g.coerce_store(value, &builtin(BuiltinType::Double))
                }
                value => self.g.coerce_store(value, &operand.ty),
            })
        };
        let Some(CoerceTarget::Numeric(target)) = self.g.coerce_target(&ty) else {
            unreachable!("a floating operation has a numeric type");
        };
        let value = CoreValue::Real {
            op,
            lhs: operand(lhs),
            rhs: rhs.map(operand),
            ty: target,
        };
        value_bound(value, ty)
    }

    /// A floating operation converted to `to`; any other value as it is.
    fn converted_real(&self, value: CoreValue, to: BuiltinType) -> CoreValue {
        match value {
            CoreValue::Real { .. } => self.g.coerce_store(value, &builtin(to)),
            other => other,
        }
    }

    /// `Abs`, `Int`, `Fix` and `Sgn` of a typed floating argument are operations of the
    /// expression around them, and a conversion of a floating expression takes its 64 bits.
    /// `None` leaves the call to the library.
    pub(crate) fn real_function(
        &mut self,
        member: &str,
        argument: SyntaxNode<'_>,
    ) -> Result<Option<Bound>, BindError> {
        let step = match member.to_ascii_lowercase().as_str() {
            "abs" => Some(RealStep::Abs),
            "int" => Some(RealStep::Int),
            "fix" => Some(RealStep::Fix),
            "sgn" => Some(RealStep::Sgn),
            "cbool" | "cbyte" | "cint" | "clng" | "clnglng" | "clngptr" | "csng" | "cdbl"
            | "ccur" => None,
            _ => return Ok(None),
        };
        let node = argument;
        let argument = self.bind_expr(node)?;
        // The library call binds its argument itself; it is given this one.
        let keep = |argument| Some((node.kind(), node.text_range(), argument));
        let Some(step) = step else {
            let Some(ty) = types::library_result(member)
                .filter(|_| matches!(argument.value, CoreValue::Real { .. }))
            else {
                self.bound_ahead = keep(argument);
                return Ok(None);
            };
            let value = self.g.coerce_store(argument.value, &builtin(ty));
            return Ok(Some(value_bound(value, builtin(ty))));
        };
        if !types::is_real(&argument.ty) {
            self.bound_ahead = keep(argument);
            return Ok(None);
        }
        let ty = if step == RealStep::Sgn {
            builtin(BuiltinType::Integer)
        } else {
            argument.ty.clone()
        };
        Ok(Some(self.real(step, argument, None, ty)))
    }

    /// A logical operator's operand statically typed String, Let into a Long; any other operand
    /// as it is.
    fn typed_string_as_long(&self, value: CoreValue, ty: &VarTypeRef) -> CoreValue {
        if matches!(
            ty,
            VarTypeRef::Builtin(BuiltinType::String) | VarTypeRef::FixedString(_)
        ) {
            self.g.coerce_store(value, &builtin(BuiltinType::Long))
        } else {
            value
        }
    }

    /// An operand statically typed `Object` (or an interface with no known default member)
    /// is converted as VBA compiles it: a late get of its default member, called before the
    /// operator (`o + 1` with `o As Object` is 43; probe temp/variant-layout-probe/ops13).
    pub(crate) fn object_operand_value(&self, operand: Bound, node: SyntaxNode<'_>) -> Bound {
        if !self.is_object_operand(&operand) {
            return operand;
        }
        value_bound(
            self.late_default_member_call(
                node.first_significant_token()
                    .map_or("", |token| token.text),
                ProjectMemberKind::PropertyGet,
                operand.value,
                Vec::new(),
            ),
            VarTypeRef::Variant,
        )
    }

    /// A procedure, member or default-member call result; library intrinsics (`CVar`, `Abs`,
    /// `CInt`) are not.
    fn is_call_result(&self, value: &CoreValue) -> bool {
        match value {
            CoreValue::Coerce { value, .. } => self.is_call_result(value),
            CoreValue::Call { callee, .. } => match callee {
                CoreCallee::Native(_) => false,
                CoreCallee::ExternProc { import } => self
                    .g
                    .imports
                    .borrow()
                    .imports
                    .get(*import)
                    .is_none_or(|item| !item.unit.eq_ignore_ascii_case("VBA")),
                _ => true,
            },
            _ => false,
        }
    }

    /// Whether [`Self::object_operand_value`] converts `operand`. An Enum-typed value can
    /// still be carried as `Object(name)`: it is a Long.
    fn is_object_operand(&self, operand: &Bound) -> bool {
        matches!(
            self.g.resolve_udt_type(operand.ty.clone()),
            VarTypeRef::Object(_)
        ) && !self.g.is_project_udt(&operand.ty)
    }

    fn bind_binary(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        if node.is_typeof() {
            let operand_node = node
                .typeof_operand()
                .ok_or_else(|| BindError::Malformed("TypeOf without operand".into()))?;
            let type_node = node
                .typeof_type()
                .ok_or_else(|| BindError::Malformed("TypeOf without type".into()))?;
            let operand = self.bind_expr(operand_node)?;
            return Ok(value_bound(
                CoreValue::TypeOfIs {
                    object: Box::new(operand.value),
                    type_name: type_node.text().trim().to_string(),
                },
                builtin(BuiltinType::Boolean),
            ));
        }

        let op_tok = node
            .binary_op_token()
            .ok_or_else(|| BindError::Malformed("binary without operator".into()))?;
        let op = core_binop(op_tok.kind)
            .ok_or_else(|| BindError::Unsupported(format!("operator {:?}", op_tok.kind)))?;
        let lhs_node = node
            .binary_lhs()
            .ok_or_else(|| BindError::Malformed("binary lhs".into()))?;
        let rhs_node = node
            .binary_rhs()
            .ok_or_else(|| BindError::Malformed("binary rhs".into()))?;
        let mut lhs = self.bind_expr(lhs_node)?;
        let mut rhs = self.bind_expr(rhs_node)?;
        if op != CoreBinOp::Is {
            lhs = self.bind_default_member_value_context(lhs, lhs_node)?;
            rhs = self.bind_default_member_value_context(rhs, rhs_node)?;
            let lhs_converted = self.is_object_operand(&lhs);
            let rhs_converted = self.is_object_operand(&rhs);
            lhs = self.object_operand_value(lhs, lhs_node);
            rhs = self.object_operand_value(rhs, rhs_node);
            // VBE7 answers a binary operator over a VBA class object held in a Variant with an
            // object's default member, the operation dropped, unless the right operand is a
            // call result (a procedure or member call, or a static Object converted by a late
            // default get). Then the operator is ordinary: read both Variant operands' simple
            // values first so the runtime rule (`class_operand_pick`) sees no object.
            if is_class_object_operator(op) && self.is_call_result(&rhs.value) {
                if lhs.ty == VarTypeRef::Variant && !lhs_converted {
                    lhs.value = CoreValue::LetValue(Box::new(lhs.value));
                }
                if rhs.ty == VarTypeRef::Variant && !rhs_converted {
                    rhs.value = CoreValue::LetValue(Box::new(rhs.value));
                }
            }
        }
        if op == CoreBinOp::Is && (!is_object_is_operand(&lhs.ty) || !is_object_is_operand(&rhs.ty))
        {
            return Err(BindError::TypeMismatch);
        }
        // An operator on a project UDT value (`"x" & t`) is a compile-time Type mismatch.
        if self.g.is_project_udt(&lhs.ty) || self.g.is_project_udt(&rhs.ty) {
            return Err(BindError::TypeMismatch);
        }
        if types::is_rejected_array_operand(op, &lhs.ty, &rhs.ty) {
            return Err(BindError::TypeMismatch);
        }
        // A typed String operand of a logical operator reads as a Long (Excel: with s1 As String
        // holding "True", `s1 And d1` and `Not s1` are 13), while a Variant's "True" reads as
        // True at run time (`arith::bitlogic`).
        if matches!(
            op,
            CoreBinOp::And | CoreBinOp::Or | CoreBinOp::Xor | CoreBinOp::Eqv | CoreBinOp::Imp
        ) {
            lhs.value = self.typed_string_as_long(lhs.value, &lhs.ty);
            rhs.value = self.typed_string_as_long(rhs.value, &rhs.ty);
        }
        // Excel VBA reads a String after a Boolean in `\` and `Mod` as CBool does and answers a
        // Boolean: True \ "2.5" is -1 \ -1, so True; False \ vbNullString is 5. That is
        // CBool(b \ CBool(s)), the inner `\` Boolean \ Boolean (an Integer).
        if matches!(op, CoreBinOp::IntDiv | CoreBinOp::Mod)
            && types::is_boolean(&lhs.ty)
            && rhs.ty == VarTypeRef::Builtin(BuiltinType::String)
        {
            let boolean = builtin(BuiltinType::Boolean);
            let integer = builtin(BuiltinType::Integer);
            let value = CoreValue::Binary {
                op,
                lhs: Box::new(lhs.value),
                rhs: Box::new(self.g.coerce_store(rhs.value, &boolean)),
                mode: self.info.compare_mode,
                num: self.g.numeric_mode(&integer),
            };
            return Ok(value_bound(self.g.coerce_store(value, &boolean), boolean));
        }
        // Every op's result type comes from the promotion lattice (`\` and `Mod` yield the
        // wider integer operand type, `LongLong` when either side is 64-bit).
        let ty = self.g.result_type(op, &lhs.ty, &rhs.ty);
        let step = match op {
            CoreBinOp::Add => Some(RealStep::Add),
            CoreBinOp::Sub => Some(RealStep::Sub),
            CoreBinOp::Mul => Some(RealStep::Mul),
            CoreBinOp::Div => Some(RealStep::Div),
            _ => None,
        };
        if let Some(step) = step
            && types::is_real(&ty)
        {
            return Ok(self.real(step, lhs, Some(rhs), ty));
        }
        // An operator on whole numbers or Currency converts a floating operand straight from its
        // 64 bits. Beside a Variant the operand is a Double first.
        if !types::is_variant(&lhs.ty) && !types::is_variant(&rhs.ty) {
            let own = match op {
                CoreBinOp::IntDiv
                | CoreBinOp::Mod
                | CoreBinOp::And
                | CoreBinOp::Or
                | CoreBinOp::Xor
                | CoreBinOp::Eqv
                | CoreBinOp::Imp => Some(if self.g.is_longlong(&ty) {
                    BuiltinType::LongLong
                } else {
                    BuiltinType::Long
                }),
                CoreBinOp::Add | CoreBinOp::Sub | CoreBinOp::Mul
                    if ty == builtin(BuiltinType::Currency) =>
                {
                    Some(BuiltinType::Currency)
                }
                _ => None,
            };
            if let Some(own) = own {
                lhs.value = self.converted_real(lhs.value, own);
                rhs.value = self.converted_real(rhs.value, own);
            }
        }
        // The numeric regime (checked-fixed vs widening) rides on the op itself, so the
        // VM and the JIT type the arithmetic without a separate coercion node.
        let value = CoreValue::Binary {
            op,
            lhs: Box::new(lhs.value),
            rhs: Box::new(rhs.value),
            mode: self.info.compare_mode,
            num: self.g.numeric_mode(&ty),
        };
        Ok(value_bound(value, ty))
    }

    pub(crate) fn bind_index_or_call(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        let base = node
            .index_base()
            .ok_or_else(|| BindError::Malformed("index without base".into()))?;
        // Decide array-index vs call by resolving the base name. A name that
        // resolves to a callable is a call even when it equals the enclosing
        // function's name (a recursive call `f(args)` — VBA does not allow
        // indexing the result pseudo-variable, so `f(i)` is always a call).
        if base.kind() == SyntaxKind::IdentExpr
            && let Some(tok) = base.ident_name_token()
        {
            let binding = self
                .resolve_suffixed(base, tok.text)
                .map(|b| self.left_exception(tok.text, b, node.index_arg_list()));
            match binding {
                Some(binding) => {
                    if self.binding_is_module(&binding)
                        && self.bind_predeclared_instance(tok.text)?.is_none()
                    {
                        return Err(self.module_as_value_error(tok.text));
                    }
                    if !matches!(binding.route, DispatchRoute::Value) {
                        return self.bind_call_route(tok.text, &binding, node.index_arg_list());
                    }
                }
                // A name an earlier assignment declared implicitly (no Option Explicit) is a
                // variable: `a = Array(1): x = a(1)` indexes it.
                None if self.is_implicit_local(tok.text) => {}
                None if tok.text.eq_ignore_ascii_case("Me") && self.me_value().is_some() => {}
                // The evaluation of a foreign name takes only its text: `[A1:B2](2, 1)`.
                None if self.bind_foreign_name(tok.text).is_some() => {
                    return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                }
                None => {
                    return Err(self.unresolved(tok.text, "call statement"));
                }
            }
        }
        // `obj(i)` on an Object variable is a DEFAULT-MEMBER call (`obj.Item(i)` /
        // dispid-0), not an array subscript. VBA resolves `obj(…)` for an object
        // receiver through its default member. The gate is the receiver's static
        // type being a scalar `Object` (a typed COM coclass, `Dim As Object`, the
        // built-in `Collection`, or a referenced coclass). A declared array
        // (`VarTypeRef::Array`, including `Dim arr() As Object`) and an ambiguous
        // bare `Variant` (which a `ReDim`/`ParamArray` makes an array, decided at
        // run time) are NOT objects here and fall through to the array-index path.
        //   * a typed COM receiver whose default member resolves to a ComMember →
        //     early-bound dispatch by the default member's dispid;
        //   * any other late-bound Object, or an extensible interface that declares no default
        //     member → late dispatch of the dispid-0 default member, named "Item"
        //     (Collection/Dictionary's default).
        if let Some((source, recv)) = self.indexed_object(base)?
            && let Some(bound) =
                self.bind_default_member_index(source, recv, node.index_arg_list())?
        {
            return Ok(bound);
        }
        // `obj.Member(args)` — a method/property call, or an index into a member
        // array. The member binder decides by resolving the member.
        if base.kind() == SyntaxKind::MemberExpr {
            // `Module.Arr(i)`: a module-qualified variable indexed like the bare name.
            if !self.is_qualified_module_variable(base) {
                return self.bind_member_call(base, node.index_arg_list());
            }
        }
        // A call or parenthesized expression may yield an array as well as an
        // object. Variant receivers decide between indexing and dispatch at run time.
        if matches!(base.kind(), SyntaxKind::IndexExpr | SyntaxKind::ParenExpr) {
            let recv = self.bind_expr(base)?;
            let args = self.bind_positional_values(
                node.index_arg_list()
                    .ok_or_else(|| BindError::Malformed("default member index".into()))?,
            )?;
            if !matches!(recv.ty, VarTypeRef::Object(_)) {
                let ty = match &recv.ty {
                    VarTypeRef::Array(element) => *element.clone(),
                    _ => VarTypeRef::Variant,
                };
                return Ok(value_bound(
                    CoreValue::Index {
                        array: Box::new(recv.value),
                        indices: args,
                    },
                    ty,
                ));
            }
            return Ok(value_bound(
                self.late_default_member_call(
                    base.first_significant_token()
                        .map_or("", |token| token.text),
                    calcvba_bundle::ProjectMemberKind::PropertyGet,
                    recv.value,
                    args.into_iter().map(CoreArg::ByVal).collect(),
                ),
                VarTypeRef::Variant,
            ));
        }
        // An array element read.
        let (place, ty) = self.bind_place(node)?;
        Ok(Bound {
            value: CoreValue::Load(place.clone()),
            ty,
            place: Some(place),
        })
    }

    /// The object that `base` holds when an argument list after it goes to a default member: an
    /// object variable, `Me`, or a class with a default instance by its name. A default member
    /// that takes no arguments has been read already (`Me("TextBox1")` is
    /// `Me.Controls("TextBox1")`).
    pub(crate) fn indexed_object<'n>(
        &mut self,
        base: SyntaxNode<'n>,
    ) -> Result<Option<(&'n str, Bound)>, BindError> {
        if base.kind() != SyntaxKind::IdentExpr {
            return Ok(None);
        }
        let Some(name) = base.ident_name_token().map(|token| token.text) else {
            return Ok(None);
        };
        let recv = match self.resolve(name) {
            Some(binding) if self.binding_is_module(&binding) => {
                self.bind_predeclared_instance(name)?
            }
            Some(binding) => match binding.symbol.map(|sym| self.symbol_type(sym)) {
                Some(ty @ VarTypeRef::Object(_)) => {
                    let place = self.place_by_name(name)?;
                    Some(value_bound(CoreValue::Load(place), ty))
                }
                _ => None,
            },
            None if name.eq_ignore_ascii_case("Me") && self.me_value().is_some() => {
                Some(self.bind_expr(base)?)
            }
            None => None,
        };
        match recv {
            Some(recv) => Ok(Some((name, self.through_plain_default(name, recv)?))),
            None => Ok(None),
        }
    }

    /// `recv(args)` on an object: a call of its default member. `None` when it has none to call.
    fn bind_default_member_index(
        &mut self,
        source: &str,
        recv: Bound,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Option<Bound>, BindError> {
        if let Some(binding) = self.resolve_default_member(&recv.ty) {
            match &binding.route {
                DispatchRoute::ProjectMember { kind } => {
                    let sym = binding
                        .symbol
                        .ok_or_else(|| self.unresolved(source, "default member"))?;
                    let member = self
                        .symbol_display_name(sym)
                        .unwrap_or_else(|| source.to_string());
                    let kind = match kind {
                        ProjectMemberKind::Method => ProjectMemberKind::Method,
                        _ => ProjectMemberKind::PropertyGet,
                    };
                    let signature = self.project_property_accessor_signature(sym, kind, &member)?;
                    let args = self.bind_member_args(arglist, &signature, sym)?;
                    let ret = signature.return_type.unwrap_or(VarTypeRef::Variant);
                    let dispatch = self.interface_dispatch_name(&recv.ty, &member);
                    self.note_default_dispatch(source, kind, &binding);
                    return Ok(Some(value_bound(
                        self.late_member_call(&dispatch, kind, recv.value, args),
                        ret,
                    )));
                }
                DispatchRoute::ComMember {
                    member_name,
                    member_kind,
                    interface_name,
                    member: com_member,
                    ..
                } => {
                    // `obj(i)` is a value-context read: dispatch the default member as a
                    // Property Get (or Method), never its Let/Set variant (a default
                    // member that shares its dispid across get/put/putref can resolve to
                    // the writer by typelib order).
                    let member_kind = match member_kind {
                        ProjectMemberKind::Method => ProjectMemberKind::Method,
                        _ => ProjectMemberKind::PropertyGet,
                    };
                    let args = self.bind_com_args(arglist, com_member)?;
                    return Ok(Some(value_bound(
                        self.early_com_call(
                            ComCallSelector::Default {
                                receiver: source,
                                name: member_name,
                            },
                            member_kind,
                            interface_name,
                            com_member,
                            recv.value,
                            args,
                        ),
                        com_member_return_type(com_member),
                    )));
                }
                DispatchRoute::ExternMember {
                    member,
                    kind,
                    param_types,
                    ..
                } => {
                    let kind = match kind {
                        ProjectMemberKind::Method => ProjectMemberKind::Method,
                        _ => ProjectMemberKind::PropertyGet,
                    };
                    let args = self.bind_extern_args(arglist, param_types)?;
                    self.note_default_dispatch(source, kind, &binding);
                    return Ok(Some(value_bound(
                        self.late_member_call(
                            &self.extern_dispatch_name(&recv.ty, member),
                            kind,
                            recv.value,
                            args,
                        ),
                        VarTypeRef::Variant,
                    )));
                }
                _ => {}
            }
        }
        if self.binds_unknown_member_late(&recv.ty) {
            let args = self.bind_extern_args(arglist, &[])?;
            return Ok(Some(value_bound(
                self.late_default_member_call(
                    source,
                    calcvba_bundle::ProjectMemberKind::PropertyGet,
                    recv.value,
                    args,
                ),
                VarTypeRef::Variant,
            )));
        }
        Ok(None)
    }

    /// Is `member` (`Module.Name`) a module-qualified non-object variable, which an argument
    /// list indexes (`Module.Arr(i)`), rather than a procedure or property it calls?
    pub(crate) fn is_qualified_module_variable(&self, member: SyntaxNode<'_>) -> bool {
        member.member_name_token().is_some_and(|name| {
            self.qualified_namespace_member_binding(member, name.text)
                .filter(|binding| matches!(binding.route, DispatchRoute::Value))
                .and_then(|binding| binding.symbol)
                .filter(|sym| self.g.env.const_value(*sym).is_none())
                .and_then(|sym| self.place_for_symbol(sym))
                .is_some_and(|(_, ty)| !matches!(ty, VarTypeRef::Object(_)))
        })
    }

    /// MS-VBAL §5.6.10: a `Left` match that is a parameterless function, subroutine or
    /// Property Get, not typed as a class, `Object` or `Variant`, is discarded when it is
    /// indexed with two arguments (`Left("abcd", 2)` inside a class with `Property Left`):
    /// the name then binds on the lower tiers, the library `Left`.
    fn left_exception(
        &self,
        name: &str,
        binding: calcvba_symbol::binding::Binding,
        arglist: Option<SyntaxNode<'_>>,
    ) -> calcvba_symbol::binding::Binding {
        if !name.eq_ignore_ascii_case("Left")
            || arglist.is_none_or(|a| a.arg_items().len() != 2)
            || !matches!(binding.route, DispatchRoute::ProjectMember { .. })
        {
            return binding;
        }
        let DispatchRoute::ProjectMember { kind } = binding.route else {
            return binding;
        };
        let kind = match kind {
            ProjectMemberKind::Method => ProjectMemberKind::Method,
            _ => ProjectMemberKind::PropertyGet,
        };
        let Some(sig) = binding
            .symbol
            .and_then(|s| self.project_property_accessor_signature(s, kind, name).ok())
        else {
            return binding;
        };
        let discard = sig.params.is_empty()
            && !matches!(
                sig.return_type,
                Some(VarTypeRef::Object(_) | VarTypeRef::Variant)
            );
        if discard && let Some(library) = self.g.env.resolve_in_libraries(name) {
            return library;
        }
        binding
    }

    fn bind_new(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        let name = node
            .new_type_name()
            .ok_or_else(|| BindError::Malformed("New without a type".into()))?;
        let (value, ty) = self.new_value_for_type(&name)?;
        Ok(value_bound(value, ty))
    }

    /// Resolve `New <name>` to its instantiation value + inferred object type — the
    /// resolution ladder shared by the `New` expression and `Dim x As New Foo`
    /// auto-instantiation. A project class mints in-bundle; a referenced project's
    /// coclass mints cross-bundle; a COM coclass activates via `CreateObject`.
    pub(crate) fn new_value_for_type(
        &mut self,
        name: &str,
    ) -> Result<
        (
            calcvba_bundle::coreir::CoreValue,
            calcvba_symbol::signature::VarTypeRef,
        ),
        BindError,
    > {
        self.g.new_value_for_type(name)
    }

    /// `AddressOf proc` — resolve the operand to a standard-module procedure and
    /// emit a procedure reference. VBA forbids `AddressOf` of a class member (it
    /// has no standalone address), so reject that.
    fn bind_address_of(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        let operand = node
            .first_expr_child()
            .ok_or_else(|| BindError::Malformed("AddressOf without an operand".into()))?;
        let name = match operand.kind() {
            SyntaxKind::IdentExpr => operand.ident_name_token().map(|t| t.text),
            SyntaxKind::MemberExpr => operand.member_name_token().map(|t| t.text),
            _ => None,
        }
        .ok_or_else(|| BindError::Unsupported("AddressOf requires a procedure name".into()))?;
        // `AddressOf Module2.Foo` names Module2's `Foo`, not whichever `Foo` the bare name
        // resolves to here.
        let binding = if operand.kind() == SyntaxKind::MemberExpr {
            self.qualified_namespace_member_binding(operand, name)
        } else {
            self.resolve(name)
        }
        .ok_or_else(|| self.unresolved(name, "AddressOf operand"))?;
        let proc = binding
            .symbol
            .and_then(|s| self.g.ids.proc_of.get(&s).copied())
            .ok_or_else(|| {
                BindError::Unsupported(format!("AddressOf of `{name}` (not a project procedure)"))
            })?;
        if self.g.ids.procs[proc.0].class_name.is_some() {
            return Err(BindError::Unsupported(format!(
                "AddressOf of class member `{name}` is not allowed"
            )));
        }
        Ok(value_bound(
            CoreValue::AddressOf(proc),
            builtin(BuiltinType::Long),
        ))
    }
}

// ── Literal parsing ──────────────────────────────────────────────────────────

fn parse_int(text: &str) -> Result<CoreConst, BindError> {
    CoreConst::from_int_literal(text)
        .ok_or_else(|| BindError::Malformed(format!("integer literal `{text}`")))
}

fn parse_radix(text: &str, radix: u32) -> Result<CoreConst, BindError> {
    // `&H1F` / `&O17`, with the width-based two's-complement sign rule and an
    // optional `%`/`&`/`^` type character (MS-VBAL §3.3.2).
    CoreConst::from_vba_radix(text, radix)
        .ok_or_else(|| BindError::Malformed(format!("radix literal `{text}`")))
}

/// The declared type of a hex/oct literal follows its width carrier.
fn radix_literal_type(c: &CoreConst) -> VarTypeRef {
    match c {
        CoreConst::I16(_) => builtin(BuiltinType::Integer),
        CoreConst::I64(_) => builtin(BuiltinType::LongLong),
        _ => builtin(BuiltinType::Long),
    }
}

fn unquote(text: &str) -> String {
    let inner = text.strip_prefix('"').unwrap_or(text);
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    inner.replace("\"\"", "\"")
}

fn is_object_is_operand(ty: &VarTypeRef) -> bool {
    matches!(ty, VarTypeRef::Object(_) | VarTypeRef::Variant)
}

/// The inferred type of a folded constant value.
pub(crate) fn const_type(c: &CoreConst) -> VarTypeRef {
    match c {
        CoreConst::I16(_) => builtin(BuiltinType::Integer),
        CoreConst::I32(_) => builtin(BuiltinType::Long),
        CoreConst::I64(_) => builtin(BuiltinType::LongLong),
        CoreConst::F64(_) => builtin(BuiltinType::Double),
        CoreConst::F32(_) => builtin(BuiltinType::Single),
        CoreConst::Currency(_) => builtin(BuiltinType::Currency),
        CoreConst::Str(_) | CoreConst::NullStr => builtin(BuiltinType::String),
        CoreConst::Bool(_) => builtin(BuiltinType::Boolean),
        CoreConst::Date(_) => builtin(BuiltinType::Date),
        _ => VarTypeRef::Variant,
    }
}

fn core_binop(kind: SyntaxKind) -> Option<CoreBinOp> {
    Some(match kind {
        SyntaxKind::Plus => CoreBinOp::Add,
        SyntaxKind::Minus => CoreBinOp::Sub,
        SyntaxKind::Star => CoreBinOp::Mul,
        SyntaxKind::Slash => CoreBinOp::Div,
        SyntaxKind::Backslash => CoreBinOp::IntDiv,
        SyntaxKind::Caret => CoreBinOp::Pow,
        SyntaxKind::Ampersand => CoreBinOp::Concat,
        SyntaxKind::Eq => CoreBinOp::Eq,
        SyntaxKind::LtGt => CoreBinOp::Ne,
        SyntaxKind::Lt => CoreBinOp::Lt,
        SyntaxKind::LtEq => CoreBinOp::Le,
        SyntaxKind::Gt => CoreBinOp::Gt,
        SyntaxKind::GtEq => CoreBinOp::Ge,
        SyntaxKind::KwMod => CoreBinOp::Mod,
        SyntaxKind::KwAnd => CoreBinOp::And,
        SyntaxKind::KwOr => CoreBinOp::Or,
        SyntaxKind::KwXor => CoreBinOp::Xor,
        SyntaxKind::KwEqv => CoreBinOp::Eqv,
        SyntaxKind::KwImp => CoreBinOp::Imp,
        SyntaxKind::KwIs => CoreBinOp::Is,
        SyntaxKind::KwLike => CoreBinOp::Like,
        _ => return None,
    })
}

/// The comparison `CoreBinOp` for a `Case Is <op>` operator token.
pub(crate) fn comparison_binop(tok: SyntaxToken<'_>) -> Option<CoreBinOp> {
    match tok.kind {
        SyntaxKind::Eq => Some(CoreBinOp::Eq),
        SyntaxKind::LtGt => Some(CoreBinOp::Ne),
        SyntaxKind::Lt => Some(CoreBinOp::Lt),
        SyntaxKind::LtEq => Some(CoreBinOp::Le),
        SyntaxKind::Gt => Some(CoreBinOp::Gt),
        SyntaxKind::GtEq => Some(CoreBinOp::Ge),
        _ => None,
    }
}

/// The binary operators VBE7 answers with a VBA class object's default member (comparisons
/// and `Is` are not affected).
fn is_class_object_operator(op: CoreBinOp) -> bool {
    use CoreBinOp::*;
    matches!(
        op,
        Add | Sub | Mul | Div | IntDiv | Mod | Pow | Concat | And | Or | Xor | Eqv | Imp | Like
    )
}
