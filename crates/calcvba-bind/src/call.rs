//! The call binder: maps a resolved `DispatchRoute` to a `CoreCallee` (project
//! proc / native / `Declare` / special form), binds arguments (positional /
//! named / omitted, ByVal coercion, ByRef aliasing), and lowers member access
//! (the `Err` object for now; objects/COM arrive in a later phase).

use calcvba_bundle::coreir::{
    BoundWhich, CoreArg, CoreBinOp, CoreCallee, CoreConst, CoreIfArm, CorePlace, CorePtrOperand,
    CoreStmt, CoreValue, ErrField, PtrKind,
};
use calcvba_bundle::native::NativeImplId;
use calcvba_bundle::{
    ArrayElementType, AssignmentIntent, BundleImport, ExportToken, NumericMode, ProjectMemberKind,
    StringCompareMode,
};
use calcvba_com::typelib::TypeLibMemberInvokeKind;
use calcvba_com::{OptionalParamDefault, TypeLibMemberMetadata, TypeLibParamType, TypeLibWireType};
use calcvba_symbol::binding::{Binding, DispatchRoute, SpecialForm};
use calcvba_symbol::model::{
    PredeclaredObjectId, SymbolId, SymbolImpl, SymbolKind, SymbolNamespace, fold_identifier,
};
use calcvba_symbol::signature::{BuiltinType, Param, PassingMode, Signature, VarTypeRef};
use calcvba_symbol::structural::StructuralIntrinsic;
use calcvba_syntax::red::{ArgItem, CallSitePassing};
use calcvba_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

use crate::error::BindError;
use crate::expr::{builtin, value_bound};
use crate::semantic::ComCallSelector;
use crate::types;
use crate::{Bound, ProcLower, resolve_object_array_element};

/// The argument of a call with exactly one, given by position.
fn single_positional(arglist: Option<SyntaxNode<'_>>) -> Option<SyntaxNode<'_>> {
    match arglist?.arg_items()[..] {
        [ArgItem::Positional(expr, _)] => Some(expr),
        _ => None,
    }
}

impl<'a> ProcLower<'a> {
    /// A floating expression given for an integer parameter is converted from its 64 bits.
    fn real_integer_arguments(&self, member: &str, args: &mut [CoreArg]) {
        for (index, arg) in args.iter_mut().enumerate() {
            if let CoreArg::ByVal(value @ CoreValue::Real { .. }) = arg
                && let Some(ty) = types::library_integer_argument(member, index)
            {
                *value = self.g.coerce_store(value.clone(), &builtin(ty));
            }
        }
    }

    /// A VBA library call's result, as a value of the type the library declares for it. The
    /// call itself answers a Variant.
    fn library_value(&self, member: &str, call: CoreValue) -> Bound {
        match types::library_result(member) {
            Some(ty) => value_bound(self.g.coerce_store(call, &builtin(ty)), builtin(ty)),
            None => value_bound(call, VarTypeRef::Variant),
        }
    }

    fn validate_len_operand(&mut self, arglist: Option<SyntaxNode<'_>>) -> Result<(), BindError> {
        let Some(item) = arglist.and_then(|args| args.arg_items().into_iter().next()) else {
            return Ok(());
        };
        let expr = match item {
            ArgItem::Positional(expr, _) | ArgItem::Named { value: expr, .. } => expr,
            ArgItem::Omitted => return Ok(()),
        };
        let value = self.bind_expr(expr)?;
        let needs_variable = matches!(&value.ty, VarTypeRef::Builtin(kind) if *kind != BuiltinType::String)
            || matches!(value.ty, VarTypeRef::Udt(_))
            || self.len_numeric_library_expression(expr, &value.value)?;
        if needs_variable && self.bind_argument_place(expr).is_err() {
            return Err(BindError::VariableRequired);
        }
        Ok(())
    }

    fn len_numeric_library_expression(
        &mut self,
        mut expr: SyntaxNode<'_>,
        value: &CoreValue,
    ) -> Result<bool, BindError> {
        let CoreValue::Call { callee, .. } = value else {
            return Ok(false);
        };
        while expr.kind() == SyntaxKind::ParenExpr {
            let Some(inner) = expr.paren_inner() else {
                break;
            };
            expr = inner;
        }
        let member = match callee {
            CoreCallee::ExternProc { import } => {
                let imports = self.g.imports.borrow();
                let Some(item) = imports.imports.get(*import) else {
                    return Ok(false);
                };
                let ExportToken::ModuleFunc { member, .. } = &item.token else {
                    return Ok(false);
                };
                if !item.unit.eq_ignore_ascii_case("VBA") {
                    return Ok(false);
                }
                fold_identifier(member)
            }
            CoreCallee::Native(id) => match id.library_member() {
                Some((_, member)) => fold_identifier(member),
                None => return Ok(false),
            },
            _ => return Ok(false),
        };
        if matches!(member.as_str(), "abs" | "fix" | "int" | "sgn") {
            // These intrinsics preserve a Variant operand's dynamic result;
            // a typed operand produces a numeric value expression (Excel).
            let first = expr
                .index_arg_list()
                .and_then(|args| args.arg_items().into_iter().next());
            return match first {
                Some(ArgItem::Positional(arg, _) | ArgItem::Named { value: arg, .. }) => {
                    let bound = self.bind_expr(arg)?;
                    Ok(matches!(
                        bound.ty,
                        VarTypeRef::Builtin(_) | VarTypeRef::FixedString(_)
                    ) || self.len_numeric_library_expression(arg, &bound.value)?)
                }
                _ => Ok(false),
            };
        }
        // The non-Variant numeric/Boolean returns in VBA's public typelib.
        // Keep the runtime call's Variant carrier; this is only Len syntax.
        Ok(matches!(
            member.as_str(),
            "cbool"
                | "cbyte"
                | "ccur"
                | "cdate"
                | "cdbl"
                | "cint"
                | "clng"
                | "clnglng"
                | "clngptr"
                | "csng"
                | "macid"
                | "val"
                | "timer"
                | "eof"
                | "fileattr"
                | "filelen"
                | "freefile"
                | "getattr"
                | "loc"
                | "lof"
                | "seek"
                | "ddb"
                | "fv"
                | "ipmt"
                | "irr"
                | "mirr"
                | "nper"
                | "npv"
                | "pmt"
                | "ppmt"
                | "pv"
                | "rate"
                | "sln"
                | "syd"
                | "erl"
                | "imestatus"
                | "isarray"
                | "isdate"
                | "isempty"
                | "iserror"
                | "ismissing"
                | "isnull"
                | "isnumeric"
                | "isobject"
                | "qbcolor"
                | "rgb"
                | "vartype"
                | "doevents"
                | "msgbox"
                | "shell"
                | "atn"
                | "cos"
                | "exp"
                | "log"
                | "rnd"
                | "sin"
                | "sqr"
                | "tan"
                | "asc"
                | "ascb"
                | "ascw"
                | "instrrev"
        ))
    }

    pub(crate) fn is_vba_library_call(
        &self,
        value: &CoreValue,
        module: &str,
        member: &str,
    ) -> bool {
        let CoreValue::Call { callee, .. } = value else {
            return false;
        };
        match callee {
            CoreCallee::ExternProc { import } => self.g.imports.borrow().imports.get(*import).is_some_and(|item| {
                item.unit.eq_ignore_ascii_case("VBA")
                    && matches!(&item.token, ExportToken::ModuleFunc { module: owner, member: name, .. }
                        if owner.eq_ignore_ascii_case(module) && name.eq_ignore_ascii_case(member))
            }),
            CoreCallee::Native(id) => id.library_member().is_some_and(|(owner, name)| owner.eq_ignore_ascii_case(module) && name.eq_ignore_ascii_case(member)),
            _ => false,
        }
    }

    /// Lower a resolved name + optional argument list to a value (a call, a
    /// constant, or a special form).
    pub(crate) fn bind_call_route(
        &mut self,
        name: &str,
        binding: &Binding,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Bound, BindError> {
        self.reject_sub_in_value_context(name, binding)?;
        let bound = self.bind_call_route_any(name, binding, arglist, false)?;
        self.preserve_typed_abs_result(bound, arglist)
    }

    /// Lower a resolved statement-position call. Unlike value context, this may
    /// target a `Sub`, whose result is discarded by the enclosing `Eval`.
    fn bind_call_route_statement(
        &mut self,
        name: &str,
        binding: &Binding,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Bound, BindError> {
        let bound = self.bind_call_route_any(name, binding, arglist, true)?;
        self.preserve_typed_abs_result(bound, arglist)
    }

    fn bind_call_route_any(
        &mut self,
        name: &str,
        binding: &Binding,
        arglist: Option<SyntaxNode<'_>>,
        statement: bool,
    ) -> Result<Bound, BindError> {
        match &binding.route {
            DispatchRoute::Value if self.binding_is_module(binding) => {
                Err(self.module_as_value_error(name))
            }
            // A folded constant literal (a referenced project's `Public Const`/`Enum`
            // member, or a `vb*` base-library constant) used in callee/index position
            // (`Call vbCrLf`, `vbReadOnly(0)`): inline the literal, ignoring any index
            // arguments — exactly as the value path does. The normal value paths in
            // `expr::bind_ident` / `finish_value_or_call` intercept `ConstValue` first;
            // this arm covers the callee-shaped sites that still route here.
            DispatchRoute::ConstValue(c) => Ok(value_bound(
                CoreValue::Const(c.clone()),
                crate::expr::const_type(c),
            )),
            DispatchRoute::ProjectMember { kind } => {
                self.bind_project_call(name, binding, *kind, arglist, statement)
            }
            // `DAO.DBEngine`: the library's application object itself.
            DispatchRoute::ComObjectRoot { type_name, prog_id } if arglist.is_none() => {
                let class = prog_id.as_ref().unwrap_or(type_name);
                Ok(self.app_object_receiver(type_name, class))
            }
            // `Range("A1")`: a member of the library's application object.
            DispatchRoute::AppObjectMember { type_name, class } => {
                let recv = self.app_object_receiver(type_name, class);
                self.bind_member_call_on(recv, name, arglist, true)
            }
            // A referenced project's hidden-module function (no receiver): register a
            // cross-bundle import and emit an `ExternProc` call. `has_receiver: true`
            // never reaches here (a coclass member needs a receiver — it arrives via
            // `bind_member_*`); reject it defensively.
            DispatchRoute::ExternMember {
                unit,
                owner,
                member,
                kind,
                param_types,
                param_names,
                param_optional,
                param_optional_defaults,
                declared_return_type,
                variadic,
                has_receiver,
            } => {
                if *has_receiver {
                    return Err(BindError::Unsupported(format!(
                        "`{name}` is a referenced coclass member; call it on a receiver"
                    )));
                }
                let source_reference = !unit.eq_ignore_ascii_case("VBA");
                if source_reference
                    && !*variadic
                    && param_names.is_empty()
                    && let Some(indices) = arglist.filter(|args| !args.arg_items().is_empty())
                {
                    let Some(ty) = declared_return_type else {
                        return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                    };
                    let mut result = self.bind_call_route_any(name, binding, None, statement)?;
                    result.ty = ty.clone();
                    return self.index_call_result(name, result, indices, statement);
                }
                if unit == "VBA"
                    && matches!(member.as_str(), "Left" | "Chr" | "Val")
                    && arglist.is_none_or(|args| args.arg_items().is_empty())
                    && let Some(parameter) = param_names.first()
                {
                    return Err(BindError::ArgumentNotOptional {
                        parameter: parameter.clone(),
                    });
                }
                if unit.eq_ignore_ascii_case("VBA")
                    && (member.eq_ignore_ascii_case("Len") || member.eq_ignore_ascii_case("LenB"))
                {
                    self.validate_len_operand(arglist)?;
                }
                if unit.eq_ignore_ascii_case("VBA")
                    && let Some(argument) = single_positional(arglist)
                    && let Some(value) = self.real_function(member, argument)?
                {
                    return Ok(value);
                }
                let import = self.g.intern_import(BundleImport {
                    unit: unit.clone(),
                    token: ExportToken::ModuleFunc {
                        module: owner.clone(),
                        member: member.clone(),
                        kind: *kind,
                    },
                });
                // VBA's `Len`/`LenB` take a UDT (its length); every other library argument is
                // a Variant or a scalar.
                let udt_ok = unit.eq_ignore_ascii_case("VBA")
                    && (member.eq_ignore_ascii_case("Len") || member.eq_ignore_ascii_case("LenB"));
                let single = arglist
                    .map(|a| a.arg_items())
                    .and_then(|items| match items[..] {
                        [ArgItem::Positional(expr, passing)] => Some((expr, passing)),
                        _ => None,
                    });
                let mut args = match single {
                    Some((expr, passing)) if udt_ok => {
                        vec![self.bind_extern_one_with(expr, param_types.first(), passing, true)?]
                    }
                    Some((expr, _))
                        if unit.eq_ignore_ascii_case("VBA")
                            && member.eq_ignore_ascii_case("CDate") =>
                    {
                        vec![self.bind_cdate_arg(expr, false)?]
                    }
                    _ => self.bind_extern_proc_args(
                        arglist,
                        param_types,
                        param_names,
                        param_optional,
                        param_optional_defaults,
                        RestArgs::of(*variadic, RestArgs::OneArray),
                    )?,
                };
                if source_reference {
                    let fixed_parameters = param_names.len().saturating_sub(usize::from(*variadic));
                    for (index, parameter) in param_names.iter().take(fixed_parameters).enumerate()
                    {
                        if !param_optional.get(index).copied().unwrap_or(false)
                            && args
                                .get(index)
                                .is_none_or(|arg| matches!(arg, CoreArg::Omitted))
                        {
                            return Err(BindError::ArgumentNotOptional {
                                parameter: parameter.clone(),
                            });
                        }
                    }
                }
                // Excel returns True when IsMissing receives the empty ParamArray itself
                // (P_IsMissing.11). Its declared parameter slot identifies this use.
                if unit.eq_ignore_ascii_case("VBA")
                    && member.eq_ignore_ascii_case("IsMissing")
                    && let [
                        CoreArg::ByRef(CorePlace::Local(local))
                        | CoreArg::ByVal(CoreValue::Load(CorePlace::Local(local))),
                    ] = args.as_slice()
                    && self.info.param_array == Some(*local)
                {
                    let bound = |which| {
                        Box::new(CoreValue::Bound {
                            which,
                            array: Box::new(CoreValue::Load(CorePlace::Local(*local))),
                            dimension: None,
                        })
                    };
                    return Ok(value_bound(
                        CoreValue::Binary {
                            op: CoreBinOp::Lt,
                            lhs: bound(BoundWhich::Upper),
                            rhs: bound(BoundWhich::Lower),
                            mode: self.info.compare_mode,
                            num: NumericMode::Widening,
                        },
                        builtin(BuiltinType::Boolean),
                    ));
                }
                self.inject_option_compare(member, &mut args);
                if unit.eq_ignore_ascii_case("VBA") {
                    self.literal_radix_text_into_long_long(member, &mut args);
                    self.real_integer_arguments(member, &mut args);
                }
                let call = CoreValue::Call {
                    callee: CoreCallee::ExternProc { import },
                    args,
                };
                Ok(if unit.eq_ignore_ascii_case("VBA") {
                    self.library_value(member, call)
                } else {
                    value_bound(call, VarTypeRef::Variant)
                })
            }
            DispatchRoute::PredeclaredObject(PredeclaredObjectId::Err) => {
                if arglist.is_some_and(|a| !a.arg_items().is_empty()) {
                    return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                }
                Ok(value_bound(
                    CoreValue::Call {
                        callee: CoreCallee::Native(NativeImplId::ErrObjectValue),
                        args: Vec::new(),
                    },
                    VarTypeRef::Object("ErrObject".into()),
                ))
            }
            DispatchRoute::Native(id) => {
                let member = id.library_member().map_or("", |(_, member)| member);
                if let Some(argument) = single_positional(arglist)
                    && let Some(value) = self.real_function(member, argument)?
                {
                    return Ok(value);
                }
                let mut args = self.bind_native_args(*id, arglist)?;
                self.real_integer_arguments(member, &mut args);
                let call = CoreValue::Call {
                    callee: CoreCallee::Native(*id),
                    args,
                };
                Ok(self.library_value(member, call))
            }
            DispatchRoute::Declare { descriptor_id } => {
                // ByRef `Declare` params write back to the caller slot (copy-out).
                // String params write back even when `ByVal` (the ANSI-buffer
                // contract). A `VarPtr(x)` argument is the address of `x` itself, so a
                // callee writing through it needs no write-back.
                let by_ref = self.declare_param_by_ref(binding.symbol);
                let is_string = self.declare_param_is_string(binding.symbol);
                let args = self.bind_declare_args(arglist, &by_ref, &is_string)?;
                Ok(value_bound(
                    CoreValue::Call {
                        callee: CoreCallee::Declare {
                            descriptor_id: *descriptor_id,
                        },
                        args,
                    },
                    binding
                        .symbol
                        .and_then(|id| self.g.env.symbols.symbol(id))
                        .and_then(|s| match &s.imp {
                            SymbolImpl::Declare(d) => d.return_record_type.clone(),
                            _ => None,
                        })
                        .filter(|name| self.g.env.is_udt(name))
                        .map(VarTypeRef::Udt)
                        .unwrap_or(VarTypeRef::Variant),
                ))
            }
            DispatchRoute::SpecialForm(SpecialForm::Array { use_option_base }) => {
                // `Array(t)`: each element is a Variant, so a project UDT is refused.
                let mut items = Vec::new();
                for item in arglist.map(|a| a.arg_items()).unwrap_or_default() {
                    let (ArgItem::Positional(expr, _) | ArgItem::Named { value: expr, .. }) = item
                    else {
                        return Err(BindError::Malformed("omitted index/element".into()));
                    };
                    let bound = self.bind_expr(expr)?;
                    self.reject_udt_variant_arg(None, &bound.ty, false)?;
                    items.push(bound.value);
                }
                Ok(value_bound(
                    CoreValue::ArrayLiteral {
                        elems: items,
                        lower_bound: if *use_option_base {
                            self.info.option_base
                        } else {
                            0
                        },
                        aliases: Vec::new(),
                    },
                    VarTypeRef::Variant,
                ))
            }
            // `IIf`/`Choose`/`Switch` are eager VBA library functions (every
            // argument is evaluated before the call) — lower them as native
            // calls, not as lazy/short-circuit forms.
            DispatchRoute::SpecialForm(
                sf @ (SpecialForm::IIf | SpecialForm::Choose | SpecialForm::Switch),
            ) => {
                let id = match sf {
                    SpecialForm::IIf => NativeImplId::IIf,
                    SpecialForm::Choose => NativeImplId::Choose,
                    SpecialForm::Switch => NativeImplId::Switch,
                    _ => unreachable!(),
                };
                let args = self.bind_native_args(id, arglist)?;
                Ok(value_bound(
                    CoreValue::Call {
                        callee: CoreCallee::Native(id),
                        args,
                    },
                    VarTypeRef::Variant,
                ))
            }
            // `UBound`/`LBound` take an array expression plus an optional
            // one-based dimension argument. Invalid dimensions must remain a
            // run-time error so VBA `On Error Resume Next` feature probes work.
            DispatchRoute::SpecialForm(sf @ (SpecialForm::UBound | SpecialForm::LBound)) => {
                let which = if matches!(sf, SpecialForm::UBound) {
                    BoundWhich::Upper
                } else {
                    BoundWhich::Lower
                };
                let mut items = arglist.map(|a| a.arg_items()).unwrap_or_default();
                if items.is_empty() {
                    return Err(BindError::Malformed(format!(
                        "`{name}` requires an array argument"
                    )));
                }
                if items.len() > 2 {
                    return Err(BindError::Malformed(format!(
                        "`{name}` accepts at most array and dimension arguments"
                    )));
                }
                let first = items.remove(0);
                let dimension = items
                    .into_iter()
                    .next()
                    .map(|item| match item {
                        ArgItem::Positional(e, _) => self.bind_expr(e).map(|bound| bound.value),
                        _ => Err(BindError::Malformed(format!("`{name}` dimension argument"))),
                    })
                    .transpose()?;
                let expr = match first {
                    ArgItem::Positional(e, _) => e,
                    _ => return Err(BindError::Malformed(format!("`{name}` array argument"))),
                };
                let array = self.bind_expr(expr)?;
                // Excel accepts CVar(array) on its own, but its conversion
                // syntax cannot be the array operand of LBound/UBound.
                if self.is_vba_library_call(&array.value, "Conversion", "CVar") {
                    return Err(BindError::SyntaxError);
                }
                Ok(value_bound(
                    CoreValue::Bound {
                        which,
                        array: Box::new(array.value),
                        dimension: dimension.map(Box::new),
                    },
                    builtin(BuiltinType::Long),
                ))
            }
            DispatchRoute::SpecialForm(SpecialForm::CallByName) => self.bind_callbyname(arglist),
            DispatchRoute::SpecialForm(SpecialForm::Erl) => {
                let items = arglist.map(|a| a.arg_items()).unwrap_or_default();
                if !items.is_empty() {
                    return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                }
                Ok(value_bound(CoreValue::Erl, builtin(BuiltinType::Long)))
            }
            DispatchRoute::ErrMember(_) => Err(BindError::Unsupported(format!(
                "`{name}` Err member in value context"
            ))),
            // The pointer-helper intrinsics yield the real address of their operand's
            // storage as a `LongPtr` (or the BSTR / interface pointer it holds). An
            // r-value operand (`StrPtr("literal")`) lives in a statement temporary.
            // `AddressOf` (a procedure pointer) is a SpecialForm, handled in `expr.rs`.
            DispatchRoute::Structural(
                s @ (StructuralIntrinsic::VarPtr
                | StructuralIntrinsic::StrPtr
                | StructuralIntrinsic::ObjPtr),
            ) => {
                let first = arglist
                    .and_then(|a| a.arg_items().into_iter().next())
                    .ok_or_else(|| {
                        BindError::Malformed(format!("`{name}` requires an argument"))
                    })?;
                let expr = match first {
                    ArgItem::Positional(e, _) => e,
                    _ => return Err(BindError::Malformed(format!("`{name}` argument"))),
                };
                let (kind, operand) = self.pointer_operand(*s, expr)?;
                Ok(value_bound(
                    CoreValue::Ptr { kind, operand },
                    builtin(BuiltinType::LongPtr),
                ))
            }
            other => Err(BindError::Unsupported(format!(
                "call route {other:?} for `{name}`"
            ))),
        }
    }

    /// `Len(x)` / `LenB(x)` of a variable declared with a fixed-size type is the Integer storage
    /// size of that type (Excel: `Len(longVar)` is the Integer 4, `LenB(fixedStr5)` the Integer
    /// 10), not the length of its text; a Variant holding the same value is measured as text.
    /// The static type decides, so the call folds to a constant here. `String`, `Variant`,
    /// objects, arrays and UDTs stay with the library; the length of a `String` is a Long.
    fn fold_len_of_typed_operand(
        &mut self,
        bound: &Bound,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Option<Bound>, BindError> {
        let bytes = if self.is_vba_library_call(&bound.value, "Strings", "LenB") {
            true
        } else if self.is_vba_library_call(&bound.value, "Strings", "Len") {
            false
        } else {
            return Ok(None);
        };
        let Some(ArgItem::Positional(expr, _) | ArgItem::Named { value: expr, .. }) =
            arglist.and_then(|args| args.arg_items().into_iter().next())
        else {
            return Ok(None);
        };
        let operand = self.bind_expr(expr)?;
        let longptr_size = if self.g.type_ctx.longptr_is_64() {
            8
        } else {
            4
        };
        let size: i16 = match operand.ty {
            VarTypeRef::Builtin(BuiltinType::Byte) => 1,
            VarTypeRef::Builtin(BuiltinType::Boolean | BuiltinType::Integer) => 2,
            VarTypeRef::Builtin(BuiltinType::Long | BuiltinType::Single) => 4,
            VarTypeRef::Builtin(BuiltinType::LongPtr) => longptr_size,
            VarTypeRef::Builtin(
                BuiltinType::LongLong
                | BuiltinType::Double
                | BuiltinType::Currency
                | BuiltinType::Date,
            ) => 8,
            // A byte length above the Integer range is left to the library call.
            VarTypeRef::FixedString(n) if bytes => match i16::try_from(n.saturating_mul(2)) {
                Ok(size) => size,
                Err(_) => return Ok(None),
            },
            // The length of a String is a Long; of a Variant, Null if that is Null.
            VarTypeRef::Builtin(BuiltinType::String) => {
                let long = builtin(BuiltinType::Long);
                let length = self.g.coerce_store(bound.value.clone(), &long);
                return Ok(Some(value_bound(length, long)));
            }
            // The call to CStr answers a Variant, which always holds a String.
            _ if !bytes && self.is_vba_library_call(&operand.value, "Conversion", "CStr") => {
                let long = builtin(BuiltinType::Long);
                let length = self.g.coerce_store(bound.value.clone(), &long);
                return Ok(Some(value_bound(length, long)));
            }
            _ => return Ok(None),
        };
        Ok(Some(value_bound(
            CoreValue::Const(CoreConst::I16(size)),
            builtin(BuiltinType::Integer),
        )))
    }

    fn preserve_typed_abs_result(
        &mut self,
        bound: Bound,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Bound, BindError> {
        if let Some(folded) = self.fold_len_of_typed_operand(&bound, arglist)? {
            return Ok(folded);
        }
        if !self.is_vba_library_call(&bound.value, "Math", "Abs") {
            return Ok(bound);
        }
        let Some(ArgItem::Positional(expr, _) | ArgItem::Named { value: expr, .. }) =
            arglist.and_then(|args| args.arg_items().into_iter().next())
        else {
            return Ok(bound);
        };
        let operand = self.bind_expr(expr)?;
        let ty = match operand.ty {
            ty @ VarTypeRef::Builtin(
                BuiltinType::Integer
                | BuiltinType::Long
                | BuiltinType::LongLong
                | BuiltinType::LongPtr,
            ) => Some(ty),
            _ => [
                ("CInt", BuiltinType::Integer),
                ("CLng", BuiltinType::Long),
                ("CLngLng", BuiltinType::LongLong),
                ("CLngPtr", BuiltinType::LongPtr),
            ]
            .into_iter()
            .find(|(name, _)| self.is_vba_library_call(&operand.value, "Conversion", name))
            .map(|(_, ty)| builtin(ty)),
        };
        // Variant integer minima promote in the library. Typed integer operands
        // must keep their type, so the same magnitude raises overflow instead.
        match ty {
            Some(ty) => Ok(value_bound(self.g.coerce_store(bound.value, &ty), ty)),
            None => Ok(bound),
        }
    }

    fn reject_sub_in_value_context(&self, name: &str, binding: &Binding) -> Result<(), BindError> {
        if self.is_statement_only_vba_library_member(binding) {
            return Err(BindError::ExpectedFunctionOrVariable {
                name: name.to_string(),
            });
        }
        if matches!(
            binding.route,
            DispatchRoute::ProjectMember {
                kind: ProjectMemberKind::Method
            }
        ) && let Some(sym) = binding.symbol
            && self
                .proc_signature_for(sym, ProjectMemberKind::Method)
                .is_some_and(|sig| sig.return_type.is_none())
        {
            return Err(BindError::ExpectedFunctionOrVariable {
                name: name.to_string(),
            });
        }
        Ok(())
    }

    fn is_statement_only_vba_library_member(&self, binding: &Binding) -> bool {
        matches!(
            &binding.route,
            DispatchRoute::ExternMember {
                unit,
                owner,
                member,
                kind: ProjectMemberKind::Method,
                has_receiver: false,
                ..
            } if fold_identifier(unit) == "vba"
                && fold_identifier(owner) == "interaction"
                && matches!(fold_identifier(member).as_str(), "sendkeys" | "appactivate")
        )
    }

    fn bind_native_args(
        &mut self,
        id: NativeImplId,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Vec<CoreArg>, BindError> {
        if matches!(id, NativeImplId::Len | NativeImplId::LenB) {
            self.validate_len_operand(arglist)?;
        }
        let entry = calcvba_symbol::catalog::intrinsic_entry(id);
        let udt_ok = matches!(id, NativeImplId::Len | NativeImplId::LenB);
        if entry.param_names.is_empty() {
            return self.bind_args_with(arglist, None, udt_ok);
        }
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        let mut slots = vec![None; entry.param_names.len()];
        let mut extra = Vec::new();
        let mut pos = 0usize;
        let mut seen_named = false;
        for item in items {
            match item {
                ArgItem::Omitted => {
                    if seen_named {
                        return Err(BindError::Unsupported(
                            "positional argument cannot follow named argument".into(),
                        ));
                    }
                    if pos < slots.len() {
                        slots[pos] = Some(CoreArg::Omitted);
                    } else {
                        extra.push(CoreArg::Omitted);
                    }
                    pos += 1;
                }
                ArgItem::Positional(expr, passing) => {
                    if seen_named {
                        return Err(BindError::Unsupported(
                            "positional argument cannot follow named argument".into(),
                        ));
                    }
                    let arg = if id == NativeImplId::CDate && pos == 0 {
                        self.bind_cdate_arg(expr, udt_ok)?
                    } else {
                        self.bind_one_arg_with(expr, None, passing, udt_ok)?
                    };
                    if pos < slots.len() {
                        slots[pos] = Some(arg);
                    } else {
                        extra.push(arg);
                    }
                    pos += 1;
                }
                ArgItem::Named { name, value } => {
                    seen_named = true;
                    let folded = fold_identifier(name.text);
                    let Some(index) = entry
                        .param_names
                        .iter()
                        .position(|candidate| fold_identifier(candidate) == folded)
                    else {
                        return Err(self.unresolved(name.text, "named argument"));
                    };
                    if slots[index].is_some() {
                        return Err(BindError::Unsupported(format!(
                            "duplicate argument for parameter {}",
                            entry.param_names[index]
                        )));
                    }
                    slots[index] = Some(CoreArg::ByVal(self.bind_expr(value)?.value));
                }
            }
        }
        let mut args: Vec<CoreArg> = slots
            .into_iter()
            .map(|slot| slot.unwrap_or(CoreArg::Omitted))
            .collect();
        while matches!(args.last(), Some(CoreArg::Omitted)) {
            args.pop();
        }
        args.extend(extra);
        Ok(args)
    }

    /// `CLngLng` and `CLngPtr` of a string literal read up to 32 bits of hex or octal text as
    /// unsigned, unlike a Variant holding it (Excel 16.0.20625, P_CLngLng.17 and P_CLngPtr.10).
    fn literal_radix_text_into_long_long(&self, member: &str, args: &mut [CoreArg]) {
        if (member.eq_ignore_ascii_case("CLngLng") || member.eq_ignore_ascii_case("CLngPtr"))
            && self.g.type_ctx.longptr_is_64()
            && let [CoreArg::ByVal(CoreValue::Const(literal))] = args
            && let CoreConst::Str(text) = literal
            && let Some(number) = calcvba_runtime::coerce::unsigned_radix_text(text)
        {
            *literal = CoreConst::I64(number.into());
        }
    }

    /// Inject the module's `Option Compare` as the trailing `compare` argument of
    /// the string functions that take one (`InStr`/`InStrRev`/`StrComp`/`Replace`/
    /// `Filter`), when the call omits it and the module is `Option Compare Text`.
    /// `Binary` is the library default, so nothing is injected there. An omitted
    /// *intermediate* optional is padded with `Omitted` (the lib treats that
    /// Missing sentinel as absent), so the injected `compare` lands at the right
    /// index. `InStr` is arity-based — a 2-arg `InStr(s1,s2)` is first promoted to
    /// `InStr(1, s1, s2)` so `compare` can occupy slot 3. (These builtins route via
    /// `ExternMember` to the "VBA" library bundle, so this runs there.)
    fn inject_option_compare(&self, member: &str, args: &mut Vec<CoreArg>) {
        if self.info.compare_mode != StringCompareMode::Text {
            return;
        }
        let text = || CoreArg::ByVal(CoreValue::Const(CoreConst::I32(1)));
        match member {
            "StrComp" => set_trailing_arg(args, 2, text()),
            "Filter" => set_trailing_arg(args, 3, text()),
            "InStrRev" => set_trailing_arg(args, 3, text()),
            "Replace" => set_trailing_arg(args, 5, text()),
            "InStr" | "InStrB" => {
                if args.len() == 2 {
                    args.insert(0, CoreArg::ByVal(CoreValue::Const(CoreConst::I32(1))));
                }
                set_trailing_arg(args, 3, text());
            }
            _ => {}
        }
    }

    fn bind_project_call(
        &mut self,
        name: &str,
        binding: &Binding,
        kind: ProjectMemberKind,
        arglist: Option<SyntaxNode<'_>>,
        statement: bool,
    ) -> Result<Bound, BindError> {
        let sym = binding
            .symbol
            .ok_or_else(|| self.unresolved(name, "project member"))?;
        let proc_id = match kind {
            ProjectMemberKind::Method => self.g.ids.proc_of.get(&sym).copied(),
            _ => self.g.ids.prop_accessor_of.get(&(sym, kind)).copied(),
        }
        .ok_or_else(|| self.unresolved(name, "project proc"))?;

        let signature = self.proc_signature_for(sym, kind);
        if let Some(indices) = zero_param_index(signature.as_ref(), arglist) {
            let result = self.bind_project_call(name, binding, kind, None, statement)?;
            return self.index_call_result(name, result, indices, statement);
        }
        let mut args = match &signature {
            Some(sig) => self.bind_proc_args(arglist, sig, sym)?,
            None => self.bind_args(arglist, None)?,
        };
        if let Some(target_class) = self
            .g
            .ids
            .procs
            .get(proc_id.0)
            .and_then(|info| info.class_name.as_deref())
            && self.info.class_name.as_deref().map(fold_identifier)
                == Some(fold_identifier(target_class))
        {
            let me = self
                .me_value()
                .ok_or_else(|| BindError::Malformed(format!("class member `{name}` without Me")))?;
            args.insert(0, CoreArg::ByVal(me));
        }
        let ty = signature
            .and_then(|s| s.return_type)
            .unwrap_or(VarTypeRef::Variant);
        Ok(value_bound(
            CoreValue::Call {
                callee: CoreCallee::VbaProc { proc: proc_id },
                args,
            },
            ty,
        ))
    }

    /// Index the result of a parameterless Function or Property Get. A Variant resolves
    /// arrays and default members at run time, while a typed object uses its default member.
    fn index_call_result(
        &mut self,
        name: &str,
        result: Bound,
        indices: SyntaxNode<'_>,
        statement: bool,
    ) -> Result<Bound, BindError> {
        let ty = self.g.resolve_udt_type(result.ty);
        if !matches!(ty, VarTypeRef::Variant | VarTypeRef::Object(_)) {
            return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
        }
        let items = indices.arg_items();
        if let Some(ArgItem::Named { name, .. }) = items
            .iter()
            .find(|item| matches!(item, ArgItem::Named { .. }))
        {
            let error = BindError::NamedArgumentsNotAllowed;
            self.note_named_argument(indices, *name, &error);
            return Err(error);
        }
        if matches!(ty, VarTypeRef::Object(_)) {
            match self
                .resolve_default_member(&ty)
                .map(|binding| binding.route)
            {
                Some(DispatchRoute::ExternMember {
                    unit,
                    owner,
                    member,
                    ..
                }) if unit == "VBA"
                    && owner == "Collection"
                    && member == "Item"
                    && items.len() > 1 =>
                {
                    return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                }
                Some(DispatchRoute::ComMember {
                    interface_name,
                    member,
                    ..
                }) if statement && is_excel_range(&interface_name, &member) => {
                    return Err(BindError::InvalidUseOfProperty);
                }
                _ => {}
            }
            let indices = self.bind_positional_values(indices)?;
            return Ok(value_bound(
                self.late_default_member_call(
                    name,
                    ProjectMemberKind::PropertyGet,
                    result.value,
                    indices.into_iter().map(CoreArg::ByVal).collect(),
                ),
                VarTypeRef::Variant,
            ));
        }
        let indices = self.bind_positional_values(indices)?;
        Ok(value_bound(
            CoreValue::Index {
                array: Box::new(result.value),
                indices,
            },
            VarTypeRef::Variant,
        ))
    }

    fn note_named_argument(
        &self,
        arguments: SyntaxNode<'_>,
        name: SyntaxToken<'_>,
        error: &BindError,
    ) {
        let name_end = name.offset + name.text.len() as u32;
        let end = arguments
            .child_tokens()
            .into_iter()
            .find(|token| token.offset >= name_end && token.kind == SyntaxKind::ColonEq)
            .map_or(name_end, |token| token.offset + token.text.len() as u32);
        self.g.sites.note_span(name.offset, end, error);
    }

    /// Bind one positional argument against an optional parameter: ByRef aliasing
    /// of an l-value when the parameter is ByRef, else ByVal with coercion to the
    /// parameter type. A parenthesized argument `(x)` is forced ByVal (VBA forces
    /// pass-by-value when an argument is wrapped in parentheses).
    fn bind_one_arg(
        &mut self,
        expr: SyntaxNode<'_>,
        param: Option<&Param>,
        passing: CallSitePassing,
    ) -> Result<CoreArg, BindError> {
        self.bind_one_arg_with(expr, param, passing, false)
    }

    /// CDate's argument. A typed number, or an operator's result (typed in VBA), converts to a
    /// Date as Let does, where a number past the Date range is Overflow (Excel: CDate of a
    /// Double variable holding 1E+300 raises 6); a Variant reaches the library, where it is a
    /// type mismatch (13), as in Excel.
    fn bind_cdate_arg(&mut self, expr: SyntaxNode<'_>, udt_ok: bool) -> Result<CoreArg, BindError> {
        let bound = self.bind_expr(expr)?;
        self.reject_udt_variant_arg(None, &bound.ty, udt_ok)?;
        let typed = match &bound.ty {
            VarTypeRef::Variant => types::is_operator_value(&bound.value),
            VarTypeRef::Builtin(kind) => !matches!(kind, BuiltinType::String | BuiltinType::Date),
            _ => false,
        };
        let value = if typed {
            let date = VarTypeRef::Builtin(BuiltinType::Date);
            self.g.coerce(bound.value, &bound.ty, &date)
        } else {
            bound.value
        };
        Ok(CoreArg::ByVal(value))
    }

    /// VBA refuses a project UDT where a Variant is expected: a Variant parameter, a
    /// ParamArray, an intrinsic's argument, or a call without a static signature.
    fn reject_udt_variant_arg(
        &self,
        param: Option<&Param>,
        actual: &VarTypeRef,
        udt_ok: bool,
    ) -> Result<(), BindError> {
        if udt_ok || !self.g.is_project_udt(actual) {
            return Ok(());
        }
        let expects_variant = param
            .is_none_or(|p| matches!(self.g.resolve_udt_type(p.ty.clone()), VarTypeRef::Variant));
        if expects_variant {
            return Err(BindError::UdtVariantCoercion);
        }
        Ok(())
    }

    /// `v = t` and `t = v`: a project UDT never converts to or from a Variant.
    pub(crate) fn reject_udt_variant_assignment(
        &self,
        target: &VarTypeRef,
        value: &VarTypeRef,
    ) -> Result<(), BindError> {
        let target_udt = self.g.is_project_udt(target);
        let value_udt = self.g.is_project_udt(value);
        if (target_udt && matches!(value, VarTypeRef::Variant))
            || (value_udt && matches!(target, VarTypeRef::Variant))
        {
            return Err(BindError::UdtVariantCoercion);
        }
        Ok(())
    }

    fn bind_one_arg_with(
        &mut self,
        expr: SyntaxNode<'_>,
        param: Option<&Param>,
        passing: CallSitePassing,
        udt_ok: bool,
    ) -> Result<CoreArg, BindError> {
        // A call-site `ByVal`/`ByRef` overrides the callee's declared direction;
        // otherwise the declared direction (default ByRef) stands.
        let by_ref = match passing {
            CallSitePassing::ByVal => false,
            CallSitePassing::ByRef => true,
            CallSitePassing::Default => {
                param.map(|p| p.mode == PassingMode::ByRef).unwrap_or(false)
            }
        };
        // VBA forces pass-by-value when an argument is wrapped in parentheses.
        let forced_by_val = expr.kind() == SyntaxKind::ParenExpr;
        if by_ref
            && !forced_by_val
            && let Some(param) = param
            && let Ok((place @ CorePlace::Predeclared { .. }, place_ty)) = self.bind_place(expr)
            && self
                .g
                .is_document_host(&place_ty, &self.g.resolve_udt_type(param.ty.clone()))
            && !self.g.is_user_form(&place_ty)
        {
            // `ThisWorkbook` passed ByRef As Workbook is the variable that holds the workbook:
            // after `Set book = Nothing`, `ThisWorkbook.Name` is error 91, in the next run too
            // (Excel 16.0.20625, dc-1m71t).
            return Ok(CoreArg::ByRef(CorePlace::Field {
                object: Box::new(CoreValue::Load(place)),
                field: calcvba_bundle::HOST_DOCUMENT_FIELD,
            }));
        }
        if by_ref
            && !forced_by_val
            && !self.is_object_default_member_index_expr(expr)
            && let Ok((place, place_ty)) = self.bind_argument_place(expr)
            && !self.byref_variant_takes_temporary(param, &place, &place_ty)
            && !self.is_default_instance_of_another_type(param, &place, &place_ty)
            && !self.is_control_for_a_plain_value(param, &place, &place_ty)
            // `obj.field` reaches the field through the object's interface: passed ByRef it
            // is a copy the callee's writes never reach (Excel: `IncL kk.n` leaves `kk.n`).
            // A form's control is such a field too: `Read(Form1.TextBox1)` gives a String its text.
            && !(expr.kind() == SyntaxKind::MemberExpr
                && matches!(place, CorePlace::Field { .. } | CorePlace::WithEvents { .. }))
        {
            self.reject_udt_variant_arg(param, &place_ty, udt_ok)?;
            if let Some(param) = param {
                self.ensure_byref_type_compatible(&param.ty, &place_ty)
                    .inspect_err(|error| {
                        if matches!(
                            error,
                            BindError::ByRefArrayTypeMismatch | BindError::ByRefTypeMismatch { .. }
                        ) {
                            self.g.sites.note_node(expr, error);
                        }
                    })?;
            }
            return Ok(CoreArg::ByRef(place));
        }
        let mut bound = self.bind_expr(expr)?;
        // A parenthesised object passed to an object or a Variant is evaluated: it reads the
        // object's default member (438 when the class has none, as in Excel).
        if forced_by_val
            && param.is_none_or(|p| {
                matches!(
                    self.g.resolve_udt_type(p.ty.clone()),
                    VarTypeRef::Object(_) | VarTypeRef::Variant
                ) && !self.g.is_project_udt(&p.ty)
            })
        {
            bound = self.object_operand_value(bound, expr);
        }
        self.reject_udt_variant_arg(param, &bound.ty, udt_ok)?;
        if param.is_some_and(|param| {
            matches!(
                param.ty,
                VarTypeRef::Builtin(_) | VarTypeRef::FixedString(_)
            )
        }) {
            bound = self.bind_default_member_value_context(bound, expr)?;
        }
        let value = match param {
            Some(p) => {
                let expected = self.g.resolve_udt_type(p.ty.clone());
                let actual = self.g.resolve_udt_type(bound.ty.clone());
                ensure_byval_type_compatible(&expected, &actual)?;
                if types::is_rejected_longlong_narrowing(self.g.type_ctx, &actual, &expected) {
                    return Err(BindError::TypeMismatch);
                }
                if matches!(
                    bound.value,
                    CoreValue::Load(CorePlace::RecordField { .. } | CorePlace::Field { .. })
                ) {
                    // Aggregate field reads use a Variant carrier in OxIR. A
                    // ByVal parameter must establish its declared scalar type.
                    self.g.coerce_store(bound.value, &p.ty)
                } else {
                    self.g.coerce(bound.value, &bound.ty, &p.ty)
                }
            }
            None => bound.value,
        };
        Ok(CoreArg::ByVal(value))
    }

    fn paramarray_alias_place(
        &mut self,
        expr: SyntaxNode<'_>,
        passing: CallSitePassing,
    ) -> Option<CorePlace> {
        if passing == CallSitePassing::ByVal
            || expr.kind() == SyntaxKind::ParenExpr
            || self.is_object_default_member_index_expr(expr)
        {
            return None;
        }
        self.bind_argument_place(expr).map(|(place, _)| place).ok()
    }

    /// Whether a ByRef argument is passed as a temporary copy. A typed variable passed to a
    /// ByRef `Variant` parameter is referred to, not copied: the callee gets a
    /// `VT_BYREF | vt` cell pointing at it, and its writes reach the variable (Excel: a Long
    /// is `&H4003`, `"12"` written through it is 12). A fixed-length string is converted,
    /// so it is a copy. An array element or UDT field is a reference too (`MakeRef`); a
    /// typed class field is still a copy.
    fn byref_variant_takes_temporary(
        &self,
        param: Option<&Param>,
        place: &CorePlace,
        actual: &VarTypeRef,
    ) -> bool {
        let Some(param) = param else {
            return false;
        };
        let expected = canonical_byref_type(self.g.resolve_udt_type(param.ty.clone()));
        let raw_actual = self.g.resolve_udt_type(actual.clone());
        let actual = canonical_byref_type(raw_actual.clone());
        let generic_object = |ty: &VarTypeRef| matches!(ty, VarTypeRef::Object(name) if name.eq_ignore_ascii_case("Object"));
        // A class field is still copied in and out (it has no reference form yet).
        let class_field = matches!(place, CorePlace::Field { .. });
        (matches!(expected, VarTypeRef::Variant)
            && (matches!(raw_actual, VarTypeRef::FixedString(_))
                || (class_field
                    && matches!(raw_actual, VarTypeRef::Builtin(_) | VarTypeRef::Object(_)))))
            // A class-typed object variable passed to a ByRef `As Object` parameter: the
            // callee gets a temporary holding the same object (dc-tey4.4, VBA-Web's
            // `CreateFromHttp ..., Me.Http`).
            || (generic_object(&expected)
                && matches!(&actual, VarTypeRef::Object(_))
                && !generic_object(&actual))
    }

    /// Whether the argument is a class's default instance (`UserForm1`) and the
    /// parameter an object of another type. Such a name is no variable, so its reference is
    /// converted and copied; a variable of the class would be a type mismatch.
    fn is_default_instance_of_another_type(
        &self,
        param: Option<&Param>,
        place: &CorePlace,
        actual: &VarTypeRef,
    ) -> bool {
        matches!(
            place,
            CorePlace::Predeclared { .. } | CorePlace::PredeclaredExtern { .. }
        ) && param.is_some_and(|param| {
            let expected = self.g.resolve_udt_type(param.ty.clone());
            matches!(expected, VarTypeRef::Object(_)) && expected != *actual
        })
    }

    /// Whether the argument is a form's own control (`TextBox1`) and the parameter a String or
    /// another plain value. A control is a property of its form, not a variable: the parameter gets
    /// its default value, and what the callee writes stays with it (Excel 16.0.20729).
    fn is_control_for_a_plain_value(
        &self,
        param: Option<&Param>,
        place: &CorePlace,
        actual: &VarTypeRef,
    ) -> bool {
        matches!(place, CorePlace::WithEvents { .. })
            && matches!(actual, VarTypeRef::Object(_))
            && param.is_some_and(|param| {
                matches!(
                    self.g.resolve_udt_type(param.ty.clone()),
                    VarTypeRef::Builtin(_) | VarTypeRef::FixedString(_)
                )
            })
    }

    fn ensure_byref_type_compatible(
        &self,
        expected: &VarTypeRef,
        actual: &VarTypeRef,
    ) -> Result<(), BindError> {
        let expected = canonical_byref_type(self.g.resolve_udt_type(expected.clone()));
        let actual = canonical_byref_type(self.g.resolve_udt_type(actual.clone()));
        if expected == actual
            || byref_variant_accepts(&expected, &actual)
            || self.is_same_object_type(&expected, &actual)
            // An `Object` variable for a typed object compiles; the object is checked at the call
            // (Excel 16.0.20729). A Variant, or a variable of another class, doesn't compile.
            || (matches!(expected, VarTypeRef::Object(_))
                && matches!(&actual, VarTypeRef::Object(name) if name.eq_ignore_ascii_case("Object")))
        {
            return Ok(());
        }
        if matches!(expected, VarTypeRef::Array(_)) {
            return Err(BindError::ByRefArrayTypeMismatch);
        }
        Err(BindError::ByRefTypeMismatch {
            expected: types::type_name(&expected),
            actual: types::type_name(&actual),
        })
    }

    /// Whether two object types are one type, written with and without the name of its library
    /// or project (`Excel.Range` and `Range`, `MSForms.ComboBox` and `ComboBox`).
    fn is_same_object_type(&self, left: &VarTypeRef, right: &VarTypeRef) -> bool {
        match (left, right) {
            (VarTypeRef::Array(left), VarTypeRef::Array(right)) => {
                left == right || self.is_same_object_type(left, right)
            }
            (VarTypeRef::Object(left), VarTypeRef::Object(right)) => {
                let bare = |name: &str| fold_identifier(name.rsplit('.').next().unwrap_or(name));
                let interface =
                    |name: &str| resolve_object_array_element(self.g.env, self.g.manifest, name);
                bare(left) == bare(right)
                    && matches!(interface(left), ArrayElementType::Interface(iid)
                        if interface(right) == ArrayElementType::Interface(iid))
            }
            _ => false,
        }
    }

    /// Bind one argument given an explicit by-ref flag (COM/`Declare`, where the
    /// direction comes from a typelib/`Declare` param list, not a project
    /// `Signature`). ByRef l-value (not parenthesised) → `ByRef`; else `ByVal`
    /// (no coercion — the value is marshaled by the callee).
    fn bind_arg_byref(
        &mut self,
        expr: SyntaxNode<'_>,
        by_ref: bool,
        passing: CallSitePassing,
    ) -> Result<CoreArg, BindError> {
        // A call-site `ByVal`/`ByRef` overrides the typelib/`Declare` direction.
        let by_ref = match passing {
            CallSitePassing::ByVal => false,
            CallSitePassing::ByRef => true,
            CallSitePassing::Default => by_ref,
        };
        if by_ref
            && expr.kind() != SyntaxKind::ParenExpr
            && !self.is_object_default_member_index_expr(expr)
            && let Ok((place, _)) = self.bind_argument_place(expr)
            // `obj.field` is a property's value, as for a project call (Excel 16.0.20625,
            // dc-titv0: a late call leaves it alone).
            && !(expr.kind() == SyntaxKind::MemberExpr
                && matches!(place, CorePlace::Field { .. } | CorePlace::WithEvents { .. }))
        {
            return Ok(CoreArg::ByRef(place));
        }
        Ok(CoreArg::ByVal(self.bind_argument_value(expr)?.value))
    }

    /// An argument passed by its value. An object in brackets is its default member, 438 where it
    /// has none: `Worksheets((cell))` is the sheet that the cell names (Excel 16.0.20729).
    fn bind_argument_value(&mut self, expr: SyntaxNode<'_>) -> Result<Bound, BindError> {
        let bound = self.bind_expr(expr)?;
        Ok(if expr.kind() == SyntaxKind::ParenExpr {
            self.object_operand_value(bound, expr)
        } else {
            bound
        })
    }

    fn is_object_default_member_index_expr(&mut self, expr: SyntaxNode<'_>) -> bool {
        if expr.kind() != SyntaxKind::IndexExpr {
            return false;
        }
        let Some(base) = expr.index_base() else {
            return false;
        };
        self.bind_expr(base)
            .map(|bound| matches!(bound.ty, VarTypeRef::Object(_)))
            .unwrap_or(false)
    }

    /// Arguments for an early-bound COM call. Unlike a genuinely late-bound
    /// `Object` dispatch, a typed COM receiver has a typelib descriptor at bind
    /// time, so named arguments are validated and reordered into descriptor order.
    pub(crate) fn bind_com_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        member: &TypeLibMemberMetadata,
    ) -> Result<Vec<CoreArg>, BindError> {
        self.bind_com_args_inner(arglist, member, None, false)
    }

    /// Arguments for a COM `Property Let`/`Set` assignment. The indexed arguments
    /// bind against the visible parameters before the trailing `[propput]` value,
    /// which is supplied separately from the assignment RHS.
    fn bind_com_property_put_index_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        member: &TypeLibMemberMetadata,
    ) -> Result<Vec<CoreArg>, BindError> {
        self.bind_com_args_inner(arglist, member, Some(1), false)
    }

    fn bind_com_args_inner(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        member: &TypeLibMemberMetadata,
        reserved_visible_tail: Option<usize>,
        excel_range_sort: bool,
    ) -> Result<Vec<CoreArg>, BindError> {
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        let visible = visible_com_param_indices(member);
        let bindable_count = visible
            .len()
            .saturating_sub(reserved_visible_tail.unwrap_or(0));
        let variadic_slot = reserved_visible_tail
            .is_none()
            .then(|| com_member_paramarray_index(member))
            .flatten()
            .and_then(|param_index| {
                visible[..bindable_count]
                    .iter()
                    .position(|&i| i == param_index)
            });
        let fixed_count = variadic_slot.unwrap_or(bindable_count);
        let mut slots: Vec<Option<CoreArg>> = (0..fixed_count).map(|_| None).collect();
        // Excel evaluates every Sort argument in written order, even a repeated one.
        // Keep the names here so elaboration can select the first value for each slot.
        let mut sort_args = excel_range_sort.then(Vec::new);
        let mut variadic_tail = Vec::new();
        let mut pos = 0usize;
        let mut seen_named = false;
        for item in items {
            match item {
                ArgItem::Positional(expr, passing) => {
                    if seen_named {
                        return Err(BindError::Unsupported(
                            "positional argument cannot follow named argument".into(),
                        ));
                    }
                    if pos < fixed_count {
                        let param_index = visible[pos];
                        let arg =
                            self.bind_com_one(
                                expr,
                                if member.parameter_wire_types.get(param_index).is_some_and(
                                    |wire| {
                                        matches!(
                                            wire,
                                            TypeLibWireType::ByRefSafeArray { .. }
                                                | TypeLibWireType::ByRefSafeArrayVariant
                                        )
                                    },
                                ) {
                                    Some(&TypeLibParamType::ByRefVariant)
                                } else {
                                    member.parameter_types.get(param_index)
                                },
                                passing,
                            )?;
                        if let Some(args) = &mut sort_args {
                            args.push(arg.clone());
                        }
                        slots[pos] = Some(arg);
                    } else if variadic_slot.is_some() {
                        variadic_tail.push(self.bind_com_one(
                            expr,
                            Some(&TypeLibParamType::Variant),
                            CallSitePassing::ByVal,
                        )?);
                    } else {
                        return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                    }
                    pos += 1;
                }
                ArgItem::Omitted => {
                    if seen_named {
                        return Err(BindError::Unsupported(
                            "positional argument cannot follow named argument".into(),
                        ));
                    }
                    if pos < fixed_count {
                        if let Some(args) = &mut sort_args {
                            args.push(CoreArg::Omitted);
                        }
                        slots[pos] = Some(CoreArg::Omitted);
                    } else if variadic_slot.is_some() {
                        variadic_tail.push(CoreArg::Omitted);
                    } else {
                        return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                    }
                    pos += 1;
                }
                ArgItem::Named { name, value } => {
                    seen_named = true;
                    let folded = fold_identifier(name.text);
                    if variadic_slot.is_some_and(|slot| {
                        member
                            .parameter_names
                            .get(visible[slot])
                            .is_some_and(|p| fold_identifier(p) == folded)
                    }) {
                        return Err(BindError::Unsupported(
                            "named argument to a ParamArray parameter".into(),
                        ));
                    }
                    let Some(slot_index) = visible[..fixed_count].iter().position(|&i| {
                        member
                            .parameter_names
                            .get(i)
                            .is_some_and(|p| fold_identifier(p) == folded)
                    }) else {
                        return Err(BindError::NamedArgumentNotFound {
                            name: name.text.to_string(),
                        });
                    };
                    if slots[slot_index].is_some() && sort_args.is_none() {
                        let param_name = member
                            .parameter_names
                            .get(visible[slot_index])
                            .map(String::as_str)
                            .unwrap_or(name.text);
                        return Err(BindError::Unsupported(format!(
                            "duplicate argument for parameter {param_name}"
                        )));
                    }
                    let param_index = visible[slot_index];
                    let arg = self.bind_com_one(
                        value,
                        if member
                            .parameter_wire_types
                            .get(param_index)
                            .is_some_and(|wire| {
                                matches!(
                                    wire,
                                    TypeLibWireType::ByRefSafeArray { .. }
                                        | TypeLibWireType::ByRefSafeArrayVariant
                                )
                            })
                        {
                            Some(&TypeLibParamType::ByRefVariant)
                        } else {
                            member.parameter_types.get(param_index)
                        },
                        CallSitePassing::Default,
                    )?;
                    if let Some(args) = &mut sort_args {
                        let (value, by_ref) = match &arg {
                            CoreArg::ByVal(value) => (value.clone(), None),
                            CoreArg::ByRef(place) => {
                                (CoreValue::Load(place.clone()), Some(place.clone()))
                            }
                            _ => unreachable!(
                                "binding a supplied COM argument yields a value or place"
                            ),
                        };
                        args.push(CoreArg::Named {
                            name: member.parameter_names[param_index].clone(),
                            value,
                            by_ref,
                        });
                    }
                    slots[slot_index].get_or_insert(arg);
                }
            }
        }

        if variadic_slot.is_some() {
            let mut args = Vec::with_capacity(fixed_count + 1);
            for (slot_index, slot) in slots.into_iter().enumerate() {
                let param_index = visible[slot_index];
                match slot {
                    Some(CoreArg::Omitted) | None
                        if !com_param_is_optional(member, param_index) =>
                    {
                        return Err(BindError::ArgumentNotOptional {
                            parameter: com_param_display_name(member, param_index),
                        });
                    }
                    Some(CoreArg::Omitted) | None => args.push(CoreArg::Omitted),
                    Some(arg) => args.push(arg),
                }
            }
            let mut elems = Vec::with_capacity(variadic_tail.len());
            let mut aliases = Vec::with_capacity(variadic_tail.len());
            for arg in variadic_tail {
                elems.push(paramarray_element(arg));
                aliases.push(None);
            }
            args.push(CoreArg::ByVal(CoreValue::ArrayLiteral {
                elems,
                lower_bound: 0,
                aliases,
            }));
            return Ok(args);
        }

        let Some(last_supplied) = slots.iter().rposition(Option::is_some) else {
            self.require_no_missing_com_required(member, &visible[..bindable_count])?;
            return Ok(Vec::new());
        };
        self.require_no_missing_com_required(member, &visible[last_supplied + 1..bindable_count])?;
        let mut args = Vec::with_capacity(last_supplied + 1);
        for (slot_index, slot) in slots.into_iter().take(last_supplied + 1).enumerate() {
            match slot {
                // An argument left empty (`d.Add , 1`) is one the call does not give.
                Some(arg) if !matches!(arg, CoreArg::Omitted) => args.push(arg),
                _ => {
                    let param_index = visible[slot_index];
                    if com_param_is_optional(member, param_index) {
                        args.push(CoreArg::Omitted);
                    } else {
                        return Err(BindError::ArgumentNotOptional {
                            parameter: com_param_display_name(member, param_index),
                        });
                    }
                }
            }
        }
        Ok(sort_args.unwrap_or(args))
    }

    fn require_no_missing_com_required(
        &self,
        member: &TypeLibMemberMetadata,
        indices: &[usize],
    ) -> Result<(), BindError> {
        for &param_index in indices {
            if !com_param_is_optional(member, param_index) {
                return Err(BindError::ArgumentNotOptional {
                    parameter: com_param_display_name(member, param_index),
                });
            }
        }
        Ok(())
    }

    /// Bind `Declare` arguments, ByRef-aware like [`Self::bind_arg_byref`].
    fn bind_declare_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        param_by_ref: &[bool],
        param_is_string: &[bool],
    ) -> Result<Vec<CoreArg>, BindError> {
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        let mut args = Vec::with_capacity(items.len());
        for (i, item) in items.into_iter().enumerate() {
            match item {
                ArgItem::Omitted => args.push(CoreArg::Omitted),
                ArgItem::Named { name, value } => args.push(CoreArg::Named {
                    name: name.text.to_string(),
                    value: self.bind_expr(value)?.value,
                    by_ref: None,
                }),
                ArgItem::Positional(expr, passing) => {
                    // A call-site `ByVal`/`ByRef` overrides the declared direction.
                    let declared_by_ref = param_by_ref.get(i).copied().unwrap_or(false);
                    let by_ref = match passing {
                        CallSitePassing::ByVal => false,
                        CallSitePassing::ByRef => true,
                        CallSitePassing::Default => declared_by_ref,
                    };
                    if passing == CallSitePassing::ByVal && declared_by_ref {
                        // Explicit call-site `ByVal` overriding a `ByRef` Declare parameter
                        // (e.g. `CopyMemory ByVal pMem, ...`, `DispCallFunc ..., ByVal 0&`):
                        // pass the value directly rather than taking the address of a temporary.
                        args.push(CoreArg::ByValOverride(self.bind_expr(expr)?.value));
                    } else if !by_ref && param_is_string.get(i).copied().unwrap_or(false) {
                        // A call-site `ByVal` over a `ByVal As String` param suppresses
                        // the pre-sized-buffer write-back; `Default` keeps it.
                        args.push(self.bind_byval_string_arg(expr, passing)?);
                    } else {
                        // `by_ref` already folds in the override, so pass `Default`.
                        args.push(self.bind_arg_byref(expr, by_ref, CallSitePassing::Default)?);
                    }
                }
            }
        }
        Ok(args)
    }

    /// Bind a `ByVal … As String` `Declare` argument. VBA converts a `Declare`
    /// String argument to a system-codepage ANSI buffer for the call and converts
    /// the (possibly callee-mutated) buffer back into the variable afterwards —
    /// `ByVal` notwithstanding; that is the pre-sized-buffer idiom
    /// (`s = String(255, 0): GetWindowsDirectoryA s, 255`). A String-typed,
    /// non-parenthesised l-value therefore binds ByRef so the marshaled-back value
    /// reaches the variable; anything else (a literal, an expression, `(s)`, or a
    /// non-String l-value, whose conversion temp VBA also discards) binds ByVal
    /// with no write-back.
    fn bind_byval_string_arg(
        &mut self,
        expr: SyntaxNode<'_>,
        passing: CallSitePassing,
    ) -> Result<CoreArg, BindError> {
        // An explicit call-site `ByVal` opts out of the pre-sized-buffer
        // write-back: the caller wants a pure value, not the marshaled-back buffer.
        if passing != CallSitePassing::ByVal
            && expr.kind() != SyntaxKind::ParenExpr
            && let Ok((place, ty)) = self.bind_argument_place(expr)
            && matches!(ty, VarTypeRef::Builtin(BuiltinType::String))
        {
            return Ok(CoreArg::ByRef(place));
        }
        Ok(CoreArg::ByVal(self.bind_expr(expr)?.value))
    }

    /// Bind a pointer-helper operand: the `PtrKind` and the storage it addresses. A
    /// variable, array element (`VarPtr(a(i))` is the element's own address, as in
    /// VBA), UDT field or class field is addressed in place; anything else is an
    /// r-value held in a statement temporary.
    fn pointer_operand(
        &mut self,
        intrinsic: StructuralIntrinsic,
        operand: SyntaxNode<'_>,
    ) -> Result<(PtrKind, CorePtrOperand), BindError> {
        if let Ok((place, ty)) = self.bind_argument_place(operand)
            && addressable_place(&place)
        {
            return Ok((pointer_kind(intrinsic, &ty), CorePtrOperand::Place(place)));
        }
        let operand = self.bind_expr(operand)?;
        Ok((
            pointer_kind(intrinsic, &operand.ty),
            CorePtrOperand::Value(Box::new(operand.value)),
        ))
    }

    /// Bind one positional cross-bundle extern argument against its published
    /// parameter type: a ByRef parameter aliases an l-value argument (or passes the
    /// value when it is not an l-value / is parenthesised); a ByVal parameter coerces
    /// its argument to the parameter type — exactly as a same-bundle project call.
    fn bind_extern_one(
        &mut self,
        expr: SyntaxNode<'_>,
        param: Option<&TypeLibParamType>,
        passing: CallSitePassing,
    ) -> Result<CoreArg, BindError> {
        self.bind_extern_one_with(expr, param, passing, false)
    }

    fn bind_extern_one_with(
        &mut self,
        expr: SyntaxNode<'_>,
        param: Option<&TypeLibParamType>,
        passing: CallSitePassing,
        udt_ok: bool,
    ) -> Result<CoreArg, BindError> {
        // A call-site `ByVal`/`ByRef` overrides the typelib param direction.
        let by_ref = match passing {
            CallSitePassing::ByVal => false,
            CallSitePassing::ByRef => true,
            CallSitePassing::Default => param.is_some_and(|p| p.is_by_ref()),
        };
        let expects_variant =
            !udt_ok && param.is_none_or(|p| matches!(tlb_param_to_vartype(p), VarTypeRef::Variant));
        if by_ref {
            if expr.kind() != SyntaxKind::ParenExpr
                && let Ok((place, place_ty)) = self.bind_argument_place(expr)
            {
                if expects_variant {
                    self.reject_udt_variant_arg(None, &place_ty, false)?;
                }
                if let Some(param) = param
                    && !self.is_object_default_member_index_expr(expr)
                    && !(expr.kind() == SyntaxKind::MemberExpr
                        && matches!(
                            place,
                            CorePlace::Field { .. } | CorePlace::WithEvents { .. }
                        ))
                {
                    self.ensure_extern_byref_type(expr, param, &place_ty)?;
                }
                return Ok(CoreArg::ByRef(place));
            }
            let bound = self.bind_argument_value(expr)?;
            if expects_variant {
                self.reject_udt_variant_arg(None, &bound.ty, false)?;
            }
            return Ok(CoreArg::ByVal(bound.value));
        }
        let bound = self.bind_argument_value(expr)?;
        if expects_variant {
            self.reject_udt_variant_arg(None, &bound.ty, false)?;
        }
        let value = match param {
            Some(p) => self
                .g
                .coerce(bound.value, &bound.ty, &tlb_param_to_vartype(p)),
            None => bound.value,
        };
        Ok(CoreArg::ByVal(value))
    }

    /// A variable passed to a ByRef parameter of a library's member has the parameter's own type, as
    /// for a procedure of the project: Excel 16.0.20625 refuses a Variant, an Integer or an
    /// undeclared variable for the ByRef Long of `Chart.GetChartElement`, and takes `(n)`. Objects,
    /// records and arrays are left to the call: the published type does not name theirs.
    fn ensure_extern_byref_type(
        &self,
        expr: SyntaxNode<'_>,
        param: &TypeLibParamType,
        actual: &VarTypeRef,
    ) -> Result<(), BindError> {
        // LongPtr is the LongLong of 64-bit VBA.
        let plain = |ty: VarTypeRef| match canonical_byref_type(ty) {
            VarTypeRef::Builtin(BuiltinType::LongPtr) => VarTypeRef::Builtin(BuiltinType::LongLong),
            other => other,
        };
        let expected = plain(tlb_param_to_vartype(param));
        let actual = plain(self.g.resolve_udt_type(actual.clone()));
        if !param.is_by_ref()
            || !matches!(expected, VarTypeRef::Builtin(_))
            || !matches!(actual, VarTypeRef::Builtin(_) | VarTypeRef::Variant)
        {
            return Ok(());
        }
        self.ensure_byref_type_compatible(&expected, &actual)
            .inspect_err(|error| self.g.sites.note_node(expr, error))
    }

    fn bind_com_one(
        &mut self,
        expr: SyntaxNode<'_>,
        param: Option<&TypeLibParamType>,
        passing: CallSitePassing,
    ) -> Result<CoreArg, BindError> {
        self.bind_extern_one(expr, param, passing)
    }

    /// Arguments for a cross-bundle **coclass member** (`LateDispatch` on a receiver):
    /// positional args bind against their published types; named args are kept
    /// verbatim for runtime name-dispatch.
    pub(crate) fn bind_extern_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        param_types: &[TypeLibParamType],
    ) -> Result<Vec<CoreArg>, BindError> {
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        let mut args = Vec::with_capacity(items.len());
        for (i, item) in items.into_iter().enumerate() {
            match item {
                ArgItem::Omitted => args.push(CoreArg::Omitted),
                ArgItem::Named { name, value } => {
                    args.push(CoreArg::Named {
                        name: name.text.to_string(),
                        value: self.bind_expr(value)?.value,
                        by_ref: None,
                    });
                }
                ArgItem::Positional(expr, passing) => {
                    args.push(self.bind_extern_one(expr, param_types.get(i), passing)?)
                }
            }
        }
        Ok(args)
    }

    /// Arguments for a cross-bundle coclass `Property Let`/`Set` assignment.
    /// Unlike a generic late-dispatch member call, the referenced export surface
    /// publishes the accessor signature. Bind named index arguments into that
    /// descriptor order and reserve the trailing value parameter for the RHS.
    fn bind_extern_property_put_index_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        param_types: &[TypeLibParamType],
        param_names: &[String],
        param_optional: &[bool],
        param_optional_defaults: &[Option<CoreConst>],
    ) -> Result<Vec<CoreArg>, BindError> {
        let total_count = param_types.len().max(param_names.len());
        let bindable_count = total_count.saturating_sub(1);
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        let mut slots: Vec<Option<CoreArg>> = (0..bindable_count).map(|_| None).collect();
        let mut pos = 0usize;
        let mut seen_named = false;
        for item in items {
            match item {
                ArgItem::Positional(expr, passing) => {
                    if seen_named {
                        return Err(BindError::Unsupported(
                            "positional argument cannot follow named argument".into(),
                        ));
                    }
                    if pos >= bindable_count {
                        return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                    }
                    slots[pos] = Some(self.bind_extern_one(expr, param_types.get(pos), passing)?);
                    pos += 1;
                }
                ArgItem::Omitted => {
                    if seen_named {
                        return Err(BindError::Unsupported(
                            "positional argument cannot follow named argument".into(),
                        ));
                    }
                    if pos >= bindable_count {
                        return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                    }
                    slots[pos] = Some(CoreArg::Omitted);
                    pos += 1;
                }
                ArgItem::Named { name, value } => {
                    seen_named = true;
                    let folded = fold_identifier(name.text);
                    match param_names
                        .iter()
                        .position(|p| fold_identifier(p) == folded)
                    {
                        Some(i) if i < bindable_count => {
                            if slots[i].is_some() {
                                return Err(BindError::NamedArgumentAlreadySpecified);
                            }
                            slots[i] = Some(self.bind_extern_one(
                                value,
                                param_types.get(i),
                                CallSitePassing::Default,
                            )?);
                        }
                        Some(_) => {
                            return Err(
                                BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment,
                            );
                        }
                        None => return Err(self.unresolved(name.text, "named argument")),
                    }
                }
            }
        }
        Ok(slots
            .into_iter()
            .enumerate()
            .map(|(i, slot)| {
                slot.unwrap_or_else(|| {
                    self.omitted_extern_optional_arg(
                        i,
                        param_types,
                        param_names,
                        param_optional,
                        param_optional_defaults,
                    )
                })
            })
            .collect())
    }

    /// Arguments for a cross-bundle **free function** (`ExternProc`): the callee is
    /// positional, so named args are reordered into their declared slots by name
    /// and declared optional gaps receive the same default synthesis used for
    /// same-bundle `VbaProc` calls. Required gaps remain `Omitted` for the caller's
    /// signature check or the callee's runtime argument check.
    /// Without this, an out-of-order named call (`Lib.F(b:=2, a:=1)`) would pass
    /// arguments in source order. `rest` says how the arguments of a ParamArray travel.
    fn bind_extern_proc_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        param_types: &[TypeLibParamType],
        param_names: &[String],
        param_optional: &[bool],
        param_optional_defaults: &[Option<CoreConst>],
        rest: RestArgs,
    ) -> Result<Vec<CoreArg>, BindError> {
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        let n = param_names.len() - usize::from(rest != RestArgs::None);
        let mut slots: Vec<Option<CoreArg>> = (0..n).map(|_| None).collect();
        let (mut elems, mut aliases, mut each) = (Vec::new(), Vec::new(), Vec::new());
        let mut pos = 0usize;
        let mut seen_named = false;
        for item in items {
            match item {
                ArgItem::Positional(expr, passing) => {
                    if seen_named {
                        return Err(BindError::Unsupported(
                            "positional argument cannot follow named argument".into(),
                        ));
                    }
                    if pos < n {
                        let arg = self.bind_extern_one(expr, param_types.get(pos), passing)?;
                        slots[pos] = Some(arg)
                    } else if rest == RestArgs::Each {
                        each.push(match self.paramarray_alias_place(expr, passing) {
                            Some(place) => CoreArg::ByRef(place),
                            None => self.bind_extern_one(expr, None, passing)?,
                        });
                    } else if rest == RestArgs::OneArray {
                        aliases.push(self.paramarray_alias_place(expr, passing));
                        elems.push(paramarray_element(
                            self.bind_extern_one(expr, None, passing)?,
                        ));
                    } else {
                        return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                    }
                    pos += 1;
                }
                ArgItem::Omitted => {
                    if seen_named {
                        return Err(BindError::Unsupported(
                            "positional argument cannot follow named argument".into(),
                        ));
                    }
                    if pos < n {
                        slots[pos] = Some(CoreArg::Omitted)
                    } else if rest == RestArgs::Each {
                        each.push(CoreArg::Omitted);
                    } else if rest == RestArgs::OneArray {
                        aliases.push(None);
                        elems.push(paramarray_element(CoreArg::Omitted));
                    } else {
                        return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                    }
                    pos += 1;
                }
                ArgItem::Named { name, value } => {
                    seen_named = true;
                    let folded = fold_identifier(name.text);
                    match param_names
                        .iter()
                        .position(|p| fold_identifier(p) == folded)
                    {
                        Some(i) if i == n => {
                            return Err(BindError::Unsupported(
                                "named argument to a ParamArray parameter".into(),
                            ));
                        }
                        Some(i) => {
                            if slots[i].is_some() {
                                return Err(BindError::NamedArgumentAlreadySpecified);
                            }
                            slots[i] = Some(self.bind_extern_one(
                                value,
                                param_types.get(i),
                                CallSitePassing::Default,
                            )?)
                        }
                        None => {
                            let error = BindError::NamedArgumentNotFound {
                                name: name.text.into(),
                            };
                            if let Some(arguments) = arglist {
                                self.note_named_argument(arguments, name, &error);
                            }
                            return Err(error);
                        }
                    }
                }
            }
        }
        let mut args: Vec<CoreArg> = slots
            .into_iter()
            .enumerate()
            .map(|(i, s)| match s {
                Some(CoreArg::Omitted) | None => self.omitted_extern_optional_arg(
                    i,
                    param_types,
                    param_names,
                    param_optional,
                    param_optional_defaults,
                ),
                Some(arg) => arg,
            })
            .collect();
        if rest == RestArgs::OneArray {
            args.push(CoreArg::ByVal(CoreValue::ArrayLiteral {
                elems,
                lower_bound: 0,
                aliases,
            }));
        }
        if each.is_empty() {
            while matches!(args.last(), Some(CoreArg::Omitted)) {
                args.pop();
            }
        }
        args.extend(each);
        Ok(args)
    }

    fn omitted_extern_optional_arg(
        &self,
        index: usize,
        param_types: &[TypeLibParamType],
        param_names: &[String],
        param_optional: &[bool],
        param_optional_defaults: &[Option<CoreConst>],
    ) -> CoreArg {
        if index >= param_names.len() || !param_optional.get(index).copied().unwrap_or(false) {
            return CoreArg::Omitted;
        }
        if let Some(Some(default)) = param_optional_defaults.get(index) {
            let ty = param_types
                .get(index)
                .map(tlb_param_to_vartype)
                .unwrap_or(VarTypeRef::Variant);
            return CoreArg::ByVal(self.g.coerce_store(CoreValue::Const(default.clone()), &ty));
        }
        let ty = param_types
            .get(index)
            .map(tlb_param_to_vartype)
            .unwrap_or(VarTypeRef::Variant);
        match &ty {
            VarTypeRef::Variant => CoreArg::Omitted,
            VarTypeRef::Object(_) => CoreArg::ByVal(CoreValue::Const(CoreConst::Nothing)),
            ty => CoreArg::ByVal(self.g.coerce_store(zero_const(ty), ty)),
        }
    }

    /// Arguments for native / late-bound / `Declare` callees: positional in order,
    /// named preserved verbatim (the callee resolves names itself), omitted kept.
    pub(crate) fn bind_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        signature: Option<&Signature>,
    ) -> Result<Vec<CoreArg>, BindError> {
        self.bind_args_with(arglist, signature, false)
    }

    fn bind_args_with(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        signature: Option<&Signature>,
        udt_ok: bool,
    ) -> Result<Vec<CoreArg>, BindError> {
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        let mut args = Vec::with_capacity(items.len());
        for (i, item) in items.into_iter().enumerate() {
            match item {
                ArgItem::Omitted => args.push(CoreArg::Omitted),
                ArgItem::Named { name, value } => {
                    let v = self.bind_expr(value)?.value;
                    args.push(CoreArg::Named {
                        name: name.text.to_string(),
                        value: v,
                        by_ref: None,
                    });
                }
                ArgItem::Positional(expr, passing) => {
                    args.push(self.bind_one_arg_with(
                        expr,
                        signature.and_then(|s| s.params.get(i)),
                        passing,
                        udt_ok,
                    )?);
                }
            }
        }
        Ok(args)
    }

    /// Arguments for a genuinely late-bound COM dispatch. With no static
    /// signature, VBA still passes an unparenthesized l-value argument by
    /// reference so a COM `[out]`/`[in,out]` parameter can write back to the
    /// caller. Parenthesized expressions and explicit `ByVal` stay value temps.
    pub(crate) fn bind_late_dispatch_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Vec<CoreArg>, BindError> {
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        let mut args = Vec::with_capacity(items.len());
        for item in items {
            args.push(self.bind_late_dispatch_arg(item)?);
        }
        Ok(args)
    }

    /// One argument of [`Self::bind_late_dispatch_args`], or one that `CallByName` hands on.
    fn bind_late_dispatch_arg(&mut self, item: ArgItem<'_>) -> Result<CoreArg, BindError> {
        match item {
            ArgItem::Omitted => Ok(CoreArg::Omitted),
            // A named argument passes ByRef like a positional one (Excel: `o.Bump n:=lk`
            // updates `lk`); a parenthesized expression stays a value.
            ArgItem::Named { name, value } => {
                self.reject_udt_expr(value)?;
                let (value, by_ref) =
                    match self.bind_arg_byref(value, true, CallSitePassing::Default)? {
                        CoreArg::ByRef(place) => (CoreValue::Load(place.clone()), Some(place)),
                        CoreArg::ByVal(value) => (value, None),
                        _ => unreachable!("bind_arg_byref yields ByRef or ByVal"),
                    };
                Ok(CoreArg::Named {
                    name: name.text.to_string(),
                    value,
                    by_ref,
                })
            }
            ArgItem::Positional(expr, passing) => {
                self.reject_udt_expr(expr)?;
                self.bind_arg_byref(expr, true, passing)
            }
        }
    }

    /// A late-bound argument (no static signature) must not be a project UDT.
    fn reject_udt_expr(&mut self, expr: SyntaxNode<'_>) -> Result<(), BindError> {
        let ty = match self.bind_argument_place(expr) {
            Ok((_, ty)) => ty,
            Err(_) => return Ok(()),
        };
        self.reject_udt_variant_arg(None, &ty, false)
    }

    /// `Prop(index…) = rhs` — an indexed `Property Let`/`Set`. Lowers to a call of the
    /// accessor proc with the index arguments followed by the assigned value (the
    /// accessor's trailing parameter). Returns `None` when the base is not a bare
    /// project property (e.g. an array-element store, or a member-qualified target),
    /// so the caller falls back to a place store.
    pub(crate) fn bind_indexed_property_let(
        &mut self,
        target: SyntaxNode<'_>,
        kind: ProjectMemberKind,
        (rhs, passed): (&CoreValue, &CoreValue),
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        let Some(base) = target.index_base() else {
            return Ok(None);
        };
        // A member-qualified indexed property put — `recv.Prop(index…) = rhs`. For a
        // COM / cross-project / late-bound receiver this is a parameterised
        // Property Let/Set: the accessor takes the index arguments followed by the
        // assigned value. (P2 `d.Item(k)=v`, P5 `d.Key(o)=n`, P6 `Set d.Item(k)=obj`.)
        if base.kind() == SyntaxKind::MemberExpr {
            return self.bind_member_indexed_property_let(target, base, kind, (rhs, passed));
        }
        if base.kind() == SyntaxKind::IndexExpr {
            return self.bind_member_result_indexed_let(target, base, kind, (rhs, passed));
        }
        if base.kind() != SyntaxKind::IdentExpr {
            return Ok(None); // any other base shape is a place store path
        }
        let Some(name) = base.ident_name_token().map(|t| t.text) else {
            return Ok(None);
        };
        let own = matches!(
            self.resolve(name).map(|binding| binding.route),
            None | Some(DispatchRoute::Value)
        );
        if own && let Some((_, recv)) = self.indexed_object(base)? {
            if let Some(writer) = self.resolve_default_member_kind(&recv.ty, Some(kind)) {
                return self.bind_default_member_indexed_property_let_on(
                    recv.value,
                    name,
                    &recv.ty,
                    writer,
                    target.index_arg_list(),
                    kind,
                    (rhs, passed),
                );
            }
            let of_library = kind == ProjectMemberKind::PropertyLet
                && self.resolve_default_member(&recv.ty).is_some_and(|getter| {
                    matches!(getter.route, DispatchRoute::ExternMember { .. })
                });
            if of_library || self.has_get_only_object_default(&recv.ty, kind) {
                return self.bind_call_result_default_let(target, kind, rhs);
            }
        }
        let Some(binding) = self.resolve(name) else {
            return Ok(None);
        };
        if kind == ProjectMemberKind::PropertyLet
            && matches!(
                binding.route,
                DispatchRoute::ProjectMember {
                    kind: ProjectMemberKind::Method
                }
            )
        {
            return self.bind_project_call_result_let(target, &binding, rhs);
        }
        if let DispatchRoute::Value = binding.route
            && let Some(sym) = binding.symbol
            && matches!(self.symbol_type(sym), VarTypeRef::Variant)
            && let Ok(place) = self.place_by_name(name)
            && let Some(stmts) = self.bind_variant_index_store(
                place,
                name,
                target.index_arg_list(),
                kind,
                (rhs, passed),
            )?
        {
            return Ok(Some(stmts));
        }
        if let DispatchRoute::Value = binding.route
            && let Some(sym) = binding.symbol
            && let ty @ VarTypeRef::Object(_) = self.symbol_type(sym)
            && self.binds_unknown_member_late(&ty)
        {
            let mut args = self.bind_args(target.index_arg_list(), None)?;
            args.push(CoreArg::ByVal(passed.clone()));
            let recv = CoreValue::Load(self.place_by_name(name)?);
            return Ok(Some(vec![CoreStmt::Eval(
                self.late_default_member_call(name, kind, recv, args),
            )]));
        }
        if let Some(stmts) =
            self.bind_extern_module_property_put(&binding, target.index_arg_list(), kind, rhs)?
        {
            return Ok(Some(stmts));
        }
        // A global library function (`Range("B2") = 50`, `Cells(1, 1) = x`): the call
        // returns an object and the assignment is a Let of that object's default member.
        if matches!(
            binding.route,
            DispatchRoute::ComMember { .. }
                | DispatchRoute::AppObjectMember { .. }
                | DispatchRoute::ExternMember {
                    has_receiver: false,
                    ..
                }
        ) {
            return self.bind_call_result_default_let(target, kind, rhs);
        }
        if !matches!(
            binding.route,
            DispatchRoute::ProjectMember {
                kind: ProjectMemberKind::PropertyGet
                    | ProjectMemberKind::PropertyLet
                    | ProjectMemberKind::PropertySet
            }
        ) {
            return Ok(None); // not a property (e.g. an array → place store)
        }
        self.bind_project_property_put(name, &binding, target, kind, rhs)
    }

    /// `sheet.Range("A1:B2")(1, 1) = rhs`: a put of the default member, with the arguments, on the object that the
    /// member gives. `None` when `base` is an element of an array.
    fn bind_member_result_indexed_let(
        &mut self,
        target: SyntaxNode<'_>,
        base: SyntaxNode<'_>,
        kind: ProjectMemberKind,
        (rhs, passed): (&CoreValue, &CoreValue),
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        let mut inner = base;
        while inner.kind() == SyntaxKind::IndexExpr
            && let Some(own) = inner.index_base()
        {
            inner = own;
        }
        if inner.kind() != SyntaxKind::MemberExpr || self.bind_place(base).is_ok() {
            return Ok(None);
        }
        self.g.sites.clear();
        let object = self.bind_expr(base)?;
        let label = base.text().trim().to_string();
        if let Some(writer) = self.resolve_default_member_kind(&object.ty, Some(kind)) {
            return self.bind_default_member_indexed_property_let_on(
                object.value,
                &label,
                &object.ty,
                writer,
                target.index_arg_list(),
                kind,
                (rhs, passed),
            );
        }
        if !matches!(object.ty, VarTypeRef::Variant) && !self.binds_unknown_member_late(&object.ty)
        {
            return Ok(None);
        }
        let mut args = self.bind_args(target.index_arg_list(), None)?;
        args.push(CoreArg::ByVal(passed.clone()));
        let call = self.late_default_member_call(&label, kind, object.value, args);
        Ok(Some(vec![CoreStmt::Eval(call)]))
    }

    /// `Prop = rhs` or `Prop(index…) = rhs` where `binding` is a property of a standard module of a referenced
    /// project: a call of its Property Let/Set. `None` when it is something else.
    pub(crate) fn bind_extern_module_property_put(
        &mut self,
        binding: &Binding,
        arglist: Option<SyntaxNode<'_>>,
        kind: ProjectMemberKind,
        rhs: &CoreValue,
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        let DispatchRoute::ExternMember {
            unit,
            owner,
            member,
            kind: read,
            has_receiver: false,
            ..
        } = &binding.route
        else {
            return Ok(None);
        };
        if unit.eq_ignore_ascii_case("VBA") || *read == ProjectMemberKind::Method {
            return Ok(None);
        }
        let module = VarTypeRef::Object(format!("{unit}.{owner}"));
        let Some(Binding {
            route:
                DispatchRoute::ExternMember {
                    param_types,
                    param_names,
                    param_optional,
                    param_optional_defaults,
                    ..
                },
            ..
        }) = self.resolve_member(&module, member, Some(kind))
        else {
            // Without one, a Let goes to the default member of the object that the property gives.
            return if kind == ProjectMemberKind::PropertyLet {
                Ok(None)
            } else {
                Err(missing_project_property_accessor(member, kind))
            };
        };
        let mut args = self.bind_extern_property_put_index_args(
            arglist,
            &param_types,
            &param_names,
            &param_optional,
            &param_optional_defaults,
        )?;
        let value = match param_types.last() {
            Some(param) if kind == ProjectMemberKind::PropertyLet => self
                .g
                .coerce_store(rhs.clone(), &tlb_param_to_vartype(param)),
            _ => rhs.clone(),
        };
        args.push(CoreArg::ByVal(value));
        let import = self.g.intern_import(BundleImport {
            unit: unit.clone(),
            token: ExportToken::ModuleFunc {
                module: owner.clone(),
                member: member.clone(),
                kind,
            },
        });
        Ok(Some(vec![CoreStmt::Eval(CoreValue::Call {
            callee: CoreCallee::ExternProc { import },
            args,
        })]))
    }

    /// The accessor call for `Prop(index…) = rhs` once `binding` is known to be a project property.
    fn bind_project_property_put(
        &mut self,
        name: &str,
        binding: &Binding,
        target: SyntaxNode<'_>,
        kind: ProjectMemberKind,
        rhs: &CoreValue,
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        let Some(sym) = binding.symbol else {
            return Ok(None);
        };
        let Some(proc_id) = self.g.ids.prop_accessor_of.get(&(sym, kind)).copied() else {
            return Err(missing_project_property_accessor(name, kind));
        };
        // Bind the index arguments against the accessor's signature (its trailing
        // value parameter is supplied by the RHS, not the index list).
        let signature = self.project_property_accessor_signature(sym, kind, name)?;
        let mut args =
            self.bind_property_put_proc_args(target.index_arg_list(), &signature, sym)?;
        match args.last_mut() {
            Some(slot) => *slot = CoreArg::ByVal(rhs.clone()),
            None => args.push(CoreArg::ByVal(rhs.clone())),
        }
        // A bare indexed property of a class module is an implicit `Me.Prop(index) = rhs`, as for the
        // unindexed form (VBA-KeyedCollection's `LetSet(Item) = value`, a private Property Let of the class).
        if self
            .g
            .ids
            .procs
            .get(proc_id.0)
            .and_then(|info| info.class_name.as_deref())
            .is_some()
            && let Some(recv) = self.me_value()
        {
            let call = self.late_member_call(name, kind, recv, args);
            return Ok(Some(vec![CoreStmt::Eval(call)]));
        }
        Ok(Some(vec![CoreStmt::Eval(CoreValue::Call {
            callee: CoreCallee::VbaProc { proc: proc_id },
            args,
        })]))
    }

    /// `recv.Prop(index…) = rhs` — a member-qualified indexed Property Let/Set on a
    /// COM / cross-project / late-bound receiver. The accessor is called with the
    /// bound index arguments followed by the assigned value as its trailing
    /// parameter (the `[propput]`/`[propputref]` value). `kind` is `PropertyLet`
    /// for a `Let`/value assignment and `PropertySet` for a `Set` (the latter
    /// routes to PROPERTYPUTREF at the HAL). Returns `None` when the member is not
    /// such a property (the caller falls back to a place store).
    fn bind_member_indexed_property_let(
        &mut self,
        target: SyntaxNode<'_>,
        base: SyntaxNode<'_>,
        kind: ProjectMemberKind,
        (rhs, passed): (&CoreValue, &CoreValue),
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        let Some(member) = base.member_name_token().map(|t| t.text) else {
            return Ok(None);
        };
        // `recv!key(index…) = rhs`: the default member of what `recv!key` returns.
        if base.member_is_bang() {
            let recv = self.bind_member(base)?;
            let mut args = self.bind_late_dispatch_args(target.index_arg_list())?;
            args.push(CoreArg::ByVal(passed.clone()));
            return Ok(Some(vec![CoreStmt::Eval(
                self.late_default_member_call(member, kind, recv.value, args),
            )]));
        }
        // `Module.Arr(i) = v` assigns the element place.
        if self.is_qualified_module_variable(base) {
            return Ok(None);
        }
        // `Module1.Items(i) = v`: an indexed Property Let/Set of a standard module.
        if let Some(binding) = self.qualified_namespace_member_binding(base, member)
            && matches!(
                binding.route,
                DispatchRoute::ProjectMember {
                    kind: ProjectMemberKind::PropertyGet
                        | ProjectMemberKind::PropertyLet
                        | ProjectMemberKind::PropertySet
                }
            )
        {
            return self.bind_project_property_put(member, &binding, target, kind, rhs);
        }
        if let Some(binding) = self.qualified_namespace_member_binding(base, member)
            && let Some(stmts) =
                self.bind_extern_module_property_put(&binding, target.index_arg_list(), kind, rhs)?
        {
            return Ok(Some(stmts));
        }
        let recv = self.member_receiver_bound(base)?;
        let recv = self.document_member_receiver(recv, member, Some(kind));
        // The index argument list lives on the enclosing IndexExpr (`target`).
        let arglist = target.index_arg_list();
        match self.resolve_member(&recv.ty, member, Some(kind)) {
            // A project class/interface property: dispatch to the resolved accessor
            // with index arguments followed by the assigned value, matching the
            // bare `Prop(index) = rhs` lowering without falling back to field/index
            // place assignment.
            Some(Binding {
                route: DispatchRoute::ProjectMember { .. },
                symbol: Some(sym),
                ..
            }) => {
                let signature = self.project_property_accessor_signature(sym, kind, member)?;
                let mut args = self.bind_property_put_proc_args(arglist, &signature, sym)?;
                match args.last_mut() {
                    Some(slot) => *slot = CoreArg::ByVal(rhs.clone()),
                    None => args.push(CoreArg::ByVal(rhs.clone())),
                }
                let dispatch = self.interface_dispatch_name(&recv.ty, member);
                Ok(Some(vec![CoreStmt::Eval(
                    self.late_member_call(&dispatch, kind, recv.value, args),
                )]))
            }
            // A typed COM receiver: dispatch the put/set by dispid with the index
            // args (ByRef per the typelib) followed by the value.
            Some(Binding {
                route:
                    DispatchRoute::ComMember {
                        interface_name,
                        member: com_member,
                        invoke_kind: found_kind,
                        ..
                    },
                ..
            }) => {
                // The member found is a read-only call (`rng.Offset(1, 0) = 9`): the call
                // returns an object and the assignment is a Let of its default member.
                if matches!(
                    found_kind,
                    TypeLibMemberInvokeKind::PropertyGet | TypeLibMemberInvokeKind::Method
                ) && let Some(stmts) = self.bind_call_result_default_let(target, kind, rhs)?
                {
                    return Ok(Some(stmts));
                }
                let mut args = self.bind_com_property_put_index_args(arglist, &com_member)?;
                args.push(CoreArg::ByVal(com_put_value(&com_member, rhs, passed)));
                Ok(Some(vec![CoreStmt::Eval(self.early_com_call(
                    ComCallSelector::Named(member),
                    kind,
                    &interface_name,
                    &com_member,
                    recv.value,
                    args,
                ))]))
            }
            // A cross-project coclass property: late dispatch by name, index args
            // coerced to the published param types, then the value.
            Some(Binding {
                route:
                    DispatchRoute::ExternMember {
                        member: m,
                        param_types,
                        param_names,
                        param_optional,
                        param_optional_defaults,
                        ..
                    },
                ..
            }) => {
                let mut args = self.bind_extern_property_put_index_args(
                    arglist,
                    &param_types,
                    &param_names,
                    &param_optional,
                    &param_optional_defaults,
                )?;
                args.push(CoreArg::ByVal(rhs.clone()));
                Ok(Some(vec![CoreStmt::Eval(self.late_member_call(
                    &self.extern_dispatch_name(&recv.ty, &m),
                    kind,
                    recv.value,
                    args,
                ))]))
            }
            // `recv.field(index…) = rhs` where the field holds an object: the object's default
            // member Property Let/Set (`Me.UrlSegments(Key) = Value`), not an array store.
            Some(Binding {
                route: DispatchRoute::Value,
                symbol: Some(sym),
                ..
            }) if matches!(
                self.g.resolve_udt_type(self.symbol_type(sym)),
                VarTypeRef::Object(_)
            ) && self
                .resolve_default_member_kind(
                    &self.g.resolve_udt_type(self.symbol_type(sym)),
                    Some(kind),
                )
                .is_some() =>
            {
                let ty = self.g.resolve_udt_type(self.symbol_type(sym));
                let default_binding = self
                    .resolve_default_member_kind(&ty, Some(kind))
                    .expect("checked by the guard");
                let (field_place, _) = self.member_place(recv.value, sym)?;
                self.bind_default_member_indexed_property_let_on(
                    CoreValue::Load(field_place),
                    member,
                    &ty,
                    default_binding,
                    arglist,
                    kind,
                    (rhs, passed),
                )
            }
            Some(Binding {
                route: DispatchRoute::Value,
                symbol: Some(sym),
                ..
            }) if self.has_get_only_object_default(&self.symbol_type(sym), kind) => {
                self.bind_call_result_default_let(target, kind, rhs)
            }
            Some(Binding {
                route: DispatchRoute::Value,
                symbol: Some(sym),
                ..
            }) if matches!(self.symbol_type(sym), VarTypeRef::Variant) => {
                let (field_place, _) = self.member_place(recv.value, sym)?;
                self.bind_variant_index_store(field_place, member, arglist, kind, (rhs, passed))
            }
            // An untyped / foreign receiver: a late-bound indexed property put.
            None if self.binds_unknown_member_late(&recv.ty) => {
                let mut args = self.bind_late_dispatch_args(arglist)?;
                args.push(CoreArg::ByVal(passed.clone()));
                Ok(Some(vec![CoreStmt::Eval(
                    self.late_member_call(member, kind, recv.value, args),
                )]))
            }
            // A read-only COM call (`rng.Offset(1, 0) = 9`, no put accessor): the call
            // returns an object and the assignment is a Let of its default member.
            None if {
                let read = self.document_member_receiver(
                    recv.clone(),
                    member,
                    Some(ProjectMemberKind::PropertyGet),
                );
                matches!(
                    self.resolve_member(&read.ty, member, Some(ProjectMemberKind::PropertyGet)),
                    Some(Binding {
                        route: DispatchRoute::ComMember { .. },
                        ..
                    })
                )
            } =>
            {
                self.bind_call_result_default_let(target, kind, rhs)
            }
            // A read-only indexed property of a project class that returns an object
            // (`rs.Fields("Code") = 5`): a Let of that object's default member.
            None if kind == ProjectMemberKind::PropertyLet
                && self
                    .resolve_member(&recv.ty, member, Some(ProjectMemberKind::PropertyGet))
                    .is_some_and(|binding| {
                        matches!(binding.route, DispatchRoute::ProjectMember { .. })
                            && binding
                                .symbol
                                .is_some_and(|sym| self.is_get_only_object_property(sym, member))
                    }) =>
            {
                self.bind_call_result_default_let(target, kind, rhs)
            }
            // A project member or a plain field/method member → a place store path.
            _ => Ok(None),
        }
    }

    pub(crate) fn bind_project_call_result_let(
        &mut self,
        target: SyntaxNode<'_>,
        binding: &Binding,
        rhs: &CoreValue,
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        if let Some(sym) = binding.symbol
            && let Some(signature) = self.proc_signature_for(sym, ProjectMemberKind::Method)
            && signature.return_type.is_none()
        {
            // A Sub has no return value, but VBA diagnoses missing arguments first.
            self.bind_proc_args(target.index_arg_list(), &signature, sym)?;
            return Ok(None);
        }
        self.bind_call_result_default_let(target, ProjectMemberKind::PropertyLet, rhs)?
            .map(Some)
            .ok_or(BindError::FunctionAssignmentNeedsObject)
    }

    /// An assignment to the result of a library call or property get:
    /// a Let of the returned object's default member (`Range("B2") = 50` sets `.Value`).
    /// `None` when the call does not produce an object or Variant, or for a Set.
    pub(crate) fn bind_call_result_default_let(
        &mut self,
        target: SyntaxNode<'_>,
        kind: ProjectMemberKind,
        rhs: &CoreValue,
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        if kind != ProjectMemberKind::PropertyLet {
            return Ok(None);
        }
        self.bind_call_result_assignment(target, kind, rhs)
    }

    pub(crate) fn bind_call_result_assignment(
        &mut self,
        target: SyntaxNode<'_>,
        kind: ProjectMemberKind,
        rhs: &CoreValue,
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        let call = self.bind_expr(target)?;
        if !matches!(call.ty, VarTypeRef::Object(_) | VarTypeRef::Variant) {
            return Ok(None);
        }
        let base = target.index_base().unwrap_or(target);
        let receiver = base
            .member_name_token()
            .or_else(|| base.ident_name_token())
            .map_or("", |token| token.text);
        if let Some(binding) = self.resolve_default_member_kind(&call.ty, Some(kind))
            && matches!(binding.route, DispatchRoute::ComMember { .. })
        {
            return self.bind_default_member_indexed_property_let_on(
                call.value,
                receiver,
                &call.ty,
                binding,
                None,
                kind,
                (rhs, rhs),
            );
        }
        Ok(Some(vec![CoreStmt::Eval(self.late_default_member_call(
            receiver,
            kind,
            call.value,
            vec![CoreArg::ByVal(rhs.clone())],
        ))]))
    }

    /// `v(index…) = rhs` where `v` is a non-array Variant (a local, a module variable or an
    /// object's field) whose index is not statically integral (VBA-Web's `web_pBody(Key) = Value`
    /// with a Dictionary in the Variant). What `v` holds decides at run time: an object takes its
    /// default member Let/Set, an array a subscripted store with the index converted to Long.
    /// Written as an explicit branch so both executors lower it (the JIT subscripts only with
    /// integral operands).
    fn bind_variant_index_store(
        &mut self,
        place: CorePlace,
        target_name: &str,
        arglist: Option<SyntaxNode<'_>>,
        kind: ProjectMemberKind,
        (rhs, passed): (&CoreValue, &CoreValue),
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        let Some(arglist) = arglist else {
            return Ok(None);
        };
        let mut indices = Vec::new();
        let mut integral = true;
        for item in arglist.arg_items() {
            let ArgItem::Positional(expr, _) = item else {
                return Ok(None);
            };
            let bound = self.bind_expr(expr)?;
            if !matches!(
                bound.ty,
                VarTypeRef::Builtin(
                    BuiltinType::Byte
                        | BuiltinType::Integer
                        | BuiltinType::Long
                        | BuiltinType::Boolean
                )
            ) {
                integral = false;
            }
            indices.push(self.g.coerce(
                bound.value,
                &bound.ty,
                &VarTypeRef::Builtin(BuiltinType::Long),
            ));
        }
        if integral {
            return Ok(None); // an ordinary subscripted store
        }
        let mut object_args = self.bind_late_dispatch_args(Some(arglist))?;
        object_args.push(CoreArg::ByVal(passed.clone()));
        let object_branch = CoreStmt::Eval(self.late_default_member_call(
            target_name,
            kind,
            CoreValue::Load(place.clone()),
            object_args,
        ));
        let intent = if kind == ProjectMemberKind::PropertySet {
            AssignmentIntent::Set
        } else {
            AssignmentIntent::Let
        };
        let array_branch = CoreStmt::Assign {
            place: CorePlace::Index {
                array: Box::new(place.clone()),
                indices,
            },
            value: rhs.clone(),
            intent,
            target_kind: types::assignment_target_kind(&VarTypeRef::Variant),
            target_name: target_name.to_string(),
            target_type_name: types::type_name(&VarTypeRef::Variant),
        };
        let is_object = CoreValue::Call {
            callee: CoreCallee::Native(NativeImplId::IsObject),
            args: vec![CoreArg::ByVal(CoreValue::Load(place))],
        };
        Ok(Some(vec![CoreStmt::If {
            arms: vec![CoreIfArm {
                condition: is_object,
                body: vec![object_branch],
            }],
            else_body: vec![array_branch],
        }]))
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_default_member_indexed_property_let_on(
        &mut self,
        recv: CoreValue,
        receiver_name: &str,
        receiver_ty: &VarTypeRef,
        default_binding: Binding,
        arglist: Option<SyntaxNode<'_>>,
        kind: ProjectMemberKind,
        (rhs, passed): (&CoreValue, &CoreValue),
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        match &default_binding.route {
            DispatchRoute::ProjectMember { .. } => {
                let sym = default_binding
                    .symbol
                    .ok_or_else(|| self.unresolved(receiver_name, "default member"))?;
                let member = self
                    .symbol_display_name(sym)
                    .unwrap_or_else(|| receiver_name.to_string());
                let signature = self.project_property_accessor_signature(sym, kind, &member)?;
                let mut args = self.bind_property_put_proc_args(arglist, &signature, sym)?;
                match args.last_mut() {
                    Some(slot) => *slot = CoreArg::ByVal(rhs.clone()),
                    None => args.push(CoreArg::ByVal(rhs.clone())),
                }
                let dispatch = self.interface_dispatch_name(receiver_ty, &member);
                self.note_default_dispatch(receiver_name, kind, &default_binding);
                Ok(Some(vec![CoreStmt::Eval(
                    self.late_member_call(&dispatch, kind, recv, args),
                )]))
            }
            DispatchRoute::ComMember { member_name, .. } => {
                let writer = self
                    .resolve_member(receiver_ty, member_name, Some(kind))
                    .unwrap_or_else(|| default_binding.clone());
                if let DispatchRoute::ComMember {
                    interface_name,
                    member: com_member,
                    ..
                } = writer.route
                {
                    let mut args = self.bind_com_property_put_index_args(arglist, &com_member)?;
                    args.push(CoreArg::ByVal(com_put_value(&com_member, rhs, passed)));
                    Ok(Some(vec![CoreStmt::Eval(self.early_com_call(
                        ComCallSelector::Default {
                            receiver: receiver_name,
                            name: member_name,
                        },
                        kind,
                        &interface_name,
                        &com_member,
                        recv,
                        args,
                    ))]))
                } else {
                    Ok(None)
                }
            }
            DispatchRoute::ExternMember { member, .. } => {
                let writer = self
                    .resolve_member(receiver_ty, member, Some(kind))
                    .unwrap_or_else(|| default_binding.clone());
                if let DispatchRoute::ExternMember {
                    member,
                    param_types,
                    param_names,
                    param_optional,
                    param_optional_defaults,
                    ..
                } = writer.route
                {
                    let mut args = self.bind_extern_property_put_index_args(
                        arglist,
                        &param_types,
                        &param_names,
                        &param_optional,
                        &param_optional_defaults,
                    )?;
                    args.push(CoreArg::ByVal(rhs.clone()));
                    self.note_default_dispatch(receiver_name, kind, &default_binding);
                    Ok(Some(vec![CoreStmt::Eval(self.late_member_call(
                        &self.extern_dispatch_name(receiver_ty, &member),
                        kind,
                        recv,
                        args,
                    ))]))
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    /// A bare object in a value/Let context (`r = obj`) reads the receiver's
    /// authoritative default member. Keep this context-specific: object contexts
    /// such as `Set other = obj` must see the receiver object itself.
    pub(crate) fn bind_default_member_value(
        &mut self,
        receiver: Bound,
        receiver_source: &str,
        receiver_label: &str,
    ) -> Result<Option<Bound>, BindError> {
        let ty = receiver.ty.clone();
        let VarTypeRef::Object(_) = ty else {
            return Ok(None);
        };
        let Some(default_binding) = self.resolve_default_member(&ty) else {
            return Ok(None);
        };
        self.bind_resolved_default_member_value(
            &ty,
            receiver.value,
            default_binding,
            receiver_source,
            receiver_label,
        )
    }

    fn bind_resolved_default_member_value(
        &mut self,
        receiver_ty: &VarTypeRef,
        receiver_value: CoreValue,
        default_binding: Binding,
        receiver_source: &str,
        receiver_label: &str,
    ) -> Result<Option<Bound>, BindError> {
        match &default_binding.route {
            DispatchRoute::ProjectMember { kind } => {
                let sym = default_binding
                    .symbol
                    .ok_or_else(|| self.unresolved(receiver_label, "default member"))?;
                let member = self
                    .symbol_display_name(sym)
                    .unwrap_or_else(|| receiver_label.to_string());
                let kind = match kind {
                    ProjectMemberKind::Method => ProjectMemberKind::Method,
                    _ => ProjectMemberKind::PropertyGet,
                };
                let signature = self.project_property_accessor_signature(sym, kind, &member)?;
                let ret = self
                    .g
                    .resolve_udt_type(signature.return_type.unwrap_or(VarTypeRef::Variant));
                let dispatch = self.interface_dispatch_name(receiver_ty, &member);
                self.note_default_dispatch(receiver_source, kind, &default_binding);
                Ok(Some(value_bound(
                    self.g.coerce_store(
                        self.late_member_call(&dispatch, kind, receiver_value, Vec::new()),
                        &ret,
                    ),
                    ret,
                )))
            }
            DispatchRoute::ComMember {
                member_kind,
                interface_name,
                member: com_member,
                ..
            } => {
                let kind = match member_kind {
                    ProjectMemberKind::Method => ProjectMemberKind::Method,
                    _ => ProjectMemberKind::PropertyGet,
                };
                let args = self.bind_com_args(None, com_member)?;
                Ok(Some(value_bound(
                    self.early_com_call(
                        ComCallSelector::Default {
                            receiver: receiver_source,
                            name: receiver_label,
                        },
                        kind,
                        interface_name,
                        com_member,
                        receiver_value,
                        args,
                    ),
                    com_member_return_type(com_member),
                )))
            }
            DispatchRoute::ExternMember { member, kind, .. } => {
                let kind = match kind {
                    ProjectMemberKind::Method => ProjectMemberKind::Method,
                    _ => ProjectMemberKind::PropertyGet,
                };
                self.note_default_dispatch(receiver_source, kind, &default_binding);
                Ok(Some(value_bound(
                    self.late_member_call(
                        &self.extern_dispatch_name(receiver_ty, member),
                        kind,
                        receiver_value,
                        Vec::new(),
                    ),
                    VarTypeRef::Variant,
                )))
            }
            _ => Ok(None),
        }
    }

    /// `obj = rhs` in Let context, where `obj` is an object variable with a default
    /// member, is a default-member Property Let. `Set obj = rhs` remains ordinary
    /// object-reference assignment and deliberately does not use this path.
    pub(crate) fn bind_default_member_property_let(
        &mut self,
        receiver_name: &str,
        receiver_ty: &VarTypeRef,
        default_binding: Binding,
        rhs: &CoreValue,
    ) -> Result<Option<Vec<CoreStmt>>, BindError> {
        let recv = CoreValue::Load(self.place_by_name(receiver_name)?);
        match &default_binding.route {
            DispatchRoute::ProjectMember { .. } => {
                let sym = default_binding
                    .symbol
                    .ok_or_else(|| self.unresolved(receiver_name, "default member"))?;
                let member = self
                    .symbol_display_name(sym)
                    .unwrap_or_else(|| receiver_name.to_string());
                let signature = self.project_property_accessor_signature(
                    sym,
                    ProjectMemberKind::PropertyLet,
                    &member,
                )?;
                let mut args = self.bind_property_put_proc_args(None, &signature, sym)?;
                match args.last_mut() {
                    Some(slot) => *slot = CoreArg::ByVal(rhs.clone()),
                    None => args.push(CoreArg::ByVal(rhs.clone())),
                }
                let dispatch = self.interface_dispatch_name(receiver_ty, &member);
                self.note_default_dispatch(
                    receiver_name,
                    ProjectMemberKind::PropertyLet,
                    &default_binding,
                );
                Ok(Some(vec![CoreStmt::Eval(self.late_member_call(
                    &dispatch,
                    ProjectMemberKind::PropertyLet,
                    recv,
                    args,
                ))]))
            }
            DispatchRoute::ComMember { member_name, .. } => {
                let writer = self
                    .resolve_member(
                        receiver_ty,
                        member_name,
                        Some(ProjectMemberKind::PropertyLet),
                    )
                    .unwrap_or_else(|| default_binding.clone());
                if let DispatchRoute::ComMember {
                    interface_name,
                    member: com_member,
                    ..
                } = writer.route
                {
                    let mut args = self.bind_com_property_put_index_args(None, &com_member)?;
                    args.push(CoreArg::ByVal(rhs.clone()));
                    Ok(Some(vec![CoreStmt::Eval(self.early_com_call(
                        ComCallSelector::Default {
                            receiver: receiver_name,
                            name: member_name,
                        },
                        ProjectMemberKind::PropertyLet,
                        &interface_name,
                        &com_member,
                        recv,
                        args,
                    ))]))
                } else {
                    Ok(None)
                }
            }
            DispatchRoute::ExternMember { member, .. } => {
                let writer = self
                    .resolve_member(receiver_ty, member, Some(ProjectMemberKind::PropertyLet))
                    .unwrap_or_else(|| default_binding.clone());
                if let DispatchRoute::ExternMember {
                    member,
                    param_types,
                    ..
                } = writer.route
                {
                    let mut args = self.bind_extern_args(None, &param_types)?;
                    args.push(CoreArg::ByVal(rhs.clone()));
                    self.note_default_dispatch(
                        receiver_name,
                        ProjectMemberKind::PropertyLet,
                        &default_binding,
                    );
                    Ok(Some(vec![CoreStmt::Eval(self.late_member_call(
                        &self.extern_dispatch_name(receiver_ty, &member),
                        ProjectMemberKind::PropertyLet,
                        recv,
                        args,
                    ))]))
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    /// Arguments for a project `VbaProc`: named args are reordered into their
    /// positional slots by parameter name (linearize binds VbaProc args strictly
    /// positionally), with unfilled slots left `Omitted`.
    pub(crate) fn bind_proc_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        signature: &Signature,
        proc_sym: SymbolId,
    ) -> Result<Vec<CoreArg>, BindError> {
        self.bind_proc_args_inner(arglist, signature, proc_sym, None)
    }

    /// [`Self::bind_proc_args`] for a member that the call finds at run time: the arguments of its
    /// ParamArray stay apart, and the call makes the array.
    pub(crate) fn bind_member_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        signature: &Signature,
        proc_sym: SymbolId,
    ) -> Result<Vec<CoreArg>, BindError> {
        let mut args = self.bind_proc_args(arglist, signature, proc_sym)?;
        if signature.params.iter().any(|param| param.param_array)
            && let Some(CoreArg::ByVal(CoreValue::ArrayLiteral { elems, aliases, .. })) = args.pop()
        {
            args.extend(
                elems.into_iter().zip(aliases).map(|(value, alias)| {
                    alias.map_or_else(|| CoreArg::ByVal(value), CoreArg::ByRef)
                }),
            );
        }
        Ok(args)
    }

    pub(crate) fn bind_property_put_proc_args(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        signature: &Signature,
        proc_sym: SymbolId,
    ) -> Result<Vec<CoreArg>, BindError> {
        let n = signature.params.len();
        if n == 0 {
            return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
        }
        self.bind_proc_args_inner(arglist, signature, proc_sym, Some(n - 1))
    }

    fn bind_proc_args_inner(
        &mut self,
        arglist: Option<SyntaxNode<'_>>,
        signature: &Signature,
        proc_sym: SymbolId,
        reserved_trailing_value_index: Option<usize>,
    ) -> Result<Vec<CoreArg>, BindError> {
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        let n = signature.params.len();
        // The fixed parameters precede a trailing `ParamArray` (if any). Positional
        // args at/after that index form the variadic tail, which linearize boxes
        // into one array for the ParamArray slot; the ParamArray's own fixed slot is
        // not emitted (so `args` is `fixed… ++ tail`).
        let variadic_index = signature.params.iter().position(|p| p.param_array);
        let fixed_count = variadic_index.unwrap_or(n);
        let bindable_fixed_count = reserved_trailing_value_index
            .filter(|&i| i < fixed_count)
            .unwrap_or(fixed_count);
        let mut slots: Vec<Option<CoreArg>> = (0..fixed_count).map(|_| None).collect();
        let mut tail: Vec<(CoreArg, Option<CorePlace>)> = Vec::new();
        let mut pos = 0usize;
        let mut seen_named = false;
        for item in items {
            match item {
                ArgItem::Positional(expr, passing) => {
                    // MS-VBAL 5.6.13.1: a positional argument after a named one is a
                    // syntax error, a ParamArray tail included (Excel: "Syntax error").
                    if seen_named {
                        return Err(BindError::Malformed(
                            "Syntax error: positional argument cannot follow named argument".into(),
                        ));
                    }
                    // MS-VBAL 5.6.13.1: call-site `ByVal` is valid only for an
                    // external (`Declare`) procedure; to a VBA procedure Excel
                    // reports "Type mismatch".
                    if passing == CallSitePassing::ByVal {
                        return Err(BindError::TypeMismatch);
                    }
                    if pos < bindable_fixed_count {
                        slots[pos] =
                            Some(self.bind_one_arg(expr, signature.params.get(pos), passing)?);
                    } else if variadic_index.is_some() {
                        // Variadic-tail (ParamArray) element — bound ByVal, no
                        // fixed signature param.
                        let alias = self.paramarray_alias_place(expr, passing);
                        tail.push((self.bind_one_arg(expr, None, passing)?, alias));
                    } else {
                        return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                    }
                    pos += 1;
                }
                ArgItem::Omitted => {
                    if seen_named {
                        return Err(BindError::Malformed(
                            "Syntax error: positional argument cannot follow named argument".into(),
                        ));
                    }
                    if pos < bindable_fixed_count {
                        slots[pos] = Some(CoreArg::Omitted);
                    } else if variadic_index.is_some() {
                        tail.push((CoreArg::Omitted, None));
                    } else {
                        return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                    }
                    pos += 1;
                }
                ArgItem::Named { name, value } => {
                    seen_named = true;
                    let folded = fold_identifier(name.text);
                    match signature
                        .params
                        .iter()
                        .position(|p| fold_identifier(&p.name) == folded)
                    {
                        Some(i) if variadic_index == Some(i) => {
                            return Err(BindError::Unsupported(
                                "named argument to a ParamArray parameter".into(),
                            ));
                        }
                        Some(i) if Some(i) == reserved_trailing_value_index => {
                            return Err(
                                BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment,
                            );
                        }
                        Some(i) if i < bindable_fixed_count => {
                            if slots[i].is_some() {
                                return Err(BindError::NamedArgumentAlreadySpecified);
                            }
                            // A named arg has no call-site `ByVal`/`ByRef` modifier.
                            slots[i] = Some(self.bind_one_arg(
                                value,
                                signature.params.get(i),
                                CallSitePassing::Default,
                            )?);
                        }
                        Some(_) => {
                            return Err(BindError::Unsupported(
                                "named argument past the parameter list".into(),
                            ));
                        }
                        None => return Err(self.unresolved(name.text, "named argument")),
                    }
                }
            }
        }
        // An omitted optional slot (trailing, or an explicit `,`) binds the parameter's
        // default — its folded default expression, else the declared-type zero, else
        // `Missing` (a Variant optional with no default).
        let mut args: Vec<CoreArg> = Vec::with_capacity(fixed_count);
        for (i, slot) in slots.into_iter().enumerate() {
            let param = &signature.params[i];
            if Some(i) == reserved_trailing_value_index {
                if slot.is_some() {
                    return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
                }
                args.push(CoreArg::Omitted);
                continue;
            }
            match slot {
                Some(CoreArg::Omitted) | None if !param.optional => {
                    return Err(BindError::ArgumentNotOptional {
                        parameter: param.name.clone(),
                    });
                }
                Some(CoreArg::Omitted) | None => {
                    args.push(self.omitted_optional_arg(
                        proc_sym,
                        i,
                        param,
                        reserved_trailing_value_index.is_some(),
                    ));
                }
                Some(arg) => args.push(arg),
            }
        }
        match variadic_index {
            // Box the variadic tail into one fresh 0-based array for the ParamArray
            // slot (empty tail → an empty array, UBound -1). Doing this in the binder
            // — which has the signature — keeps the call vector one-arg-per-param, so
            // free procs and methods need no downstream variadic handling.
            Some(_) => {
                let mut elems = Vec::with_capacity(tail.len());
                let mut aliases = Vec::with_capacity(tail.len());
                for (arg, alias) in tail {
                    elems.push(paramarray_element(arg));
                    aliases.push(alias);
                }
                // A `ParamArray` slot is always 0-based, regardless of `Option Base`.
                args.push(CoreArg::ByVal(CoreValue::ArrayLiteral {
                    elems,
                    lower_bound: 0,
                    aliases,
                }));
            }
            None => args.extend(tail.into_iter().map(|(arg, _)| arg)),
        }
        Ok(args)
    }

    /// The argument for an omitted optional parameter: its folded default expression
    /// (coerced to the declared type), else the declared-type zero value, else
    /// `Missing` (a `Variant` optional with no default — an `Object` yields `Nothing`).
    fn omitted_optional_arg(
        &self,
        proc_sym: SymbolId,
        index: usize,
        param: &Param,
        is_put: bool,
    ) -> CoreArg {
        // A parameter typed with a module `Enum` is carried as `Object(name)` until resolved; it is a
        // `Long` (an `Object` here made the default store raise error 91).
        let ty = self.g.resolve_udt_type(param.ty.clone());
        let folded = if is_put {
            self.g.env.optional_default_for_put(proc_sym, index)
        } else {
            self.g.env.optional_default(proc_sym, index)
        };
        if let Some(c) = folded {
            return CoreArg::ByVal(self.g.coerce_store(CoreValue::Const(c.clone()), &ty));
        }
        if !param.optional {
            return CoreArg::Omitted;
        }
        match &ty {
            VarTypeRef::Variant => CoreArg::Omitted, // the `Missing` marker
            VarTypeRef::Object(_) => CoreArg::ByVal(CoreValue::Const(CoreConst::Nothing)),
            ty => CoreArg::ByVal(self.g.coerce_store(zero_const(ty), ty)),
        }
    }

    /// `CallByName(Object, ProcName$, CallType, [Args…])` — dispatch by a runtime
    /// member name. Object/ProcName/CallType are forwarded as the first three
    /// operands; the rest are the arguments of a late-bound call, a variable by reference
    /// (Excel 16.0.20625, dc-titv0: a Long for `ByRef ... As Integer` is error 13).
    fn bind_callbyname(&mut self, arglist: Option<SyntaxNode<'_>>) -> Result<Bound, BindError> {
        let items = match arglist {
            Some(a) => a.arg_items(),
            None => Vec::new(),
        };
        if items.len() < 3 {
            return Err(BindError::Malformed(
                "CallByName requires Object, ProcName, and CallType".into(),
            ));
        }
        let mut args: Vec<CoreArg> = Vec::with_capacity(items.len());
        for (i, item) in items.into_iter().enumerate() {
            let arg = match item {
                item if i >= 3 => self.bind_late_dispatch_arg(item)?,
                ArgItem::Positional(expr, _) => CoreArg::ByVal(self.bind_expr(expr)?.value),
                _ => {
                    return Err(BindError::Malformed(
                        "CallByName Object/ProcName/CallType must be positional".into(),
                    ));
                }
            };
            args.push(arg);
        }
        Ok(value_bound(
            CoreValue::Call {
                callee: CoreCallee::DynamicByName,
                args,
            },
            VarTypeRef::Variant,
        ))
    }

    /// The declared signature of an `Event` symbol (whose `imp` is a plain
    /// `Signature`, like a method), for binding `RaiseEvent` arguments with the
    /// event's ByRef/ByVal parameter directions.
    pub(crate) fn event_signature(&self, sym: SymbolId) -> Option<Signature> {
        match &self.g.env.symbols.symbol(sym)?.imp {
            SymbolImpl::Signature(id) => self.g.env.signatures.get(*id).cloned(),
            _ => None,
        }
    }

    fn proc_signature_for(&self, sym: SymbolId, kind: ProjectMemberKind) -> Option<Signature> {
        let imp = &self.g.env.symbols.symbol(sym)?.imp;
        let sig_id = match (imp, kind) {
            (SymbolImpl::Signature(id), ProjectMemberKind::Method) => Some(*id),
            (SymbolImpl::Property(group), ProjectMemberKind::PropertyGet) => group.get,
            (SymbolImpl::Property(group), ProjectMemberKind::PropertyLet) => group.let_,
            (SymbolImpl::Property(group), ProjectMemberKind::PropertySet) => group.set,
            _ => None,
        }?;
        self.g.env.signatures.get(sig_id).cloned()
    }

    pub(crate) fn project_property_accessor_signature(
        &self,
        sym: SymbolId,
        kind: ProjectMemberKind,
        member: &str,
    ) -> Result<Signature, BindError> {
        self.proc_signature_for(sym, kind)
            .ok_or_else(|| missing_project_property_accessor(member, kind))
    }

    pub(crate) fn symbol_display_name(&self, sym: SymbolId) -> Option<String> {
        let name = self.g.env.symbols.symbol(sym)?.name;
        self.g
            .env
            .symbols
            .name(name)
            .map(|n| n.first_spelling.clone())
    }

    /// The per-parameter by-ref flags of a `Declare` symbol (empty if unknown).
    fn declare_param_by_ref(&self, sym: Option<SymbolId>) -> Vec<bool> {
        match sym
            .and_then(|s| self.g.env.symbols.symbol(s))
            .map(|s| &s.imp)
        {
            Some(SymbolImpl::Declare(d)) => d.param_by_ref.clone(),
            _ => Vec::new(),
        }
    }

    /// The per-parameter `As String`-ness of a `Declare` symbol (empty if
    /// unknown) — String params marshal through an ANSI buffer that writes back
    /// even when declared `ByVal` (see [`Self::bind_byval_string_arg`]).
    fn declare_param_is_string(&self, sym: Option<SymbolId>) -> Vec<bool> {
        match sym
            .and_then(|s| self.g.env.symbols.symbol(s))
            .map(|s| &s.imp)
        {
            Some(SymbolImpl::Declare(d)) => d
                .param_types
                .iter()
                .map(|t| matches!(t, calcvba_bundle::DeclareParamType::String))
                .collect(),
            _ => Vec::new(),
        }
    }

    // ── Member access ───────────────────────────────────────

    pub(crate) fn document_member_receiver(
        &self,
        recv: Bound,
        member: &str,
        want: Option<ProjectMemberKind>,
    ) -> Bound {
        if self.resolve_member(&recv.ty, member, want).is_none()
            && let Some(host) = self.g.document_host_type(&recv.ty)
        {
            let ty = VarTypeRef::Object(host.into());
            if self.resolve_member(&ty, member, want).is_some() {
                let place = CorePlace::Field {
                    object: Box::new(recv.value),
                    field: calcvba_bundle::HOST_DOCUMENT_FIELD,
                };
                return Bound {
                    value: CoreValue::Load(place.clone()),
                    place: Some(place),
                    ty,
                };
            }
        }
        recv
    }

    /// The receiver of a `MemberExpr` as a bound value: an explicit `obj` (or
    /// `Me`), or the active `With` block's object for a leading-dot member.
    pub(crate) fn member_receiver_bound(
        &mut self,
        node: SyntaxNode<'_>,
    ) -> Result<Bound, BindError> {
        if node.member_has_leading_dot() {
            return self
                .with_stack
                .last()
                .cloned()
                .ok_or_else(|| BindError::Malformed("leading '.' outside a With block".into()));
        }
        let recv = node
            .member_receiver()
            .ok_or_else(|| BindError::Malformed("member without receiver".into()))?;
        self.bind_expr(recv)
    }

    /// A member read `recv.member` (no argument list): an instance field load, or
    /// a property-get / parameterless-method call (receiver passed as `args[0]`).
    pub(crate) fn bind_member(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        let member = node
            .member_name_token()
            .ok_or_else(|| BindError::Malformed("member without name".into()))?
            .text;
        // `x!k` (and `!k` inside `With x`) is `x.DefaultMember("k")` (MS-VBAL §5.6.14).
        if node.member_is_bang() {
            let recv = self.member_receiver_bound(node)?;
            let recv = self.through_plain_default(member, recv)?;
            return self.bind_bang_member(recv, crate::unbracket_identifier(member));
        }
        // `Err.Number` / `Err.Description` / `Err.Source` are error-state reads.
        if let Some(recv) = node.member_receiver()
            && self.is_err_receiver(recv)
            && let Some((field, ty)) = err_field(member)
        {
            self.note_library_member(member, "ErrObject");
            return Ok(value_bound(CoreValue::ErrField(field), ty));
        }
        if let Some(parts) = self.qualified_namespace_member_parts(node, member)
            && self.is_own_default_instance(&parts)
            && let Some(instance) =
                self.bind_predeclared_instance(crate::unbracket_identifier(member))?
        {
            return Ok(instance);
        }
        // `Module.Member` / `Enum.Member` where the receiver is a namespace
        // qualifier, not a value.
        if let Some(bound) = self.try_module_qualified(node, member, None)? {
            return Ok(bound);
        }
        // A field read of a UDT value (`p.X`) — load the record's fixed-index element.
        if let Some((place, ty)) = self.udt_field_place(node)? {
            return Ok(Bound {
                value: CoreValue::Load(place.clone()),
                ty,
                place: Some(place),
            });
        }
        let recv = self.member_receiver_bound(node)?;
        // A field of a UDT-valued call result (`GetDescriptor(a).count`).
        if recv.place.is_none()
            && let VarTypeRef::Udt(udt) = self.g.resolve_udt_type(recv.ty.clone())
            && let Some((index, field_ty)) = self.udt_field_of(&udt, member)
        {
            return Ok(value_bound(
                CoreValue::RecordFieldOf {
                    record: Box::new(recv.value),
                    index,
                },
                self.g.resolve_udt_type(field_ty),
            ));
        }
        self.bind_member_value(recv, member)
    }

    /// The dictionary access `recv!key`: the receiver's default member called with the
    /// name as a String argument. A project class's default member is called by name; any
    /// other receiver dispatches its default member late.
    fn bind_bang_member(&mut self, recv: Bound, key: &str) -> Result<Bound, BindError> {
        let args = vec![CoreArg::ByVal(CoreValue::Const(CoreConst::Str(
            key.to_string(),
        )))];
        if let VarTypeRef::Object(_) = &recv.ty
            && let Some(default) = self.resolve_default_member(&recv.ty)
            && let DispatchRoute::ProjectMember { kind } = &default.route
            && let Some(sym) = default.symbol
        {
            let kind = match kind {
                ProjectMemberKind::Method => ProjectMemberKind::Method,
                _ => ProjectMemberKind::PropertyGet,
            };
            let name = self
                .symbol_display_name(sym)
                .unwrap_or_else(|| key.to_string());
            let signature = self.project_property_accessor_signature(sym, kind, &name)?;
            let ret = self
                .g
                .resolve_udt_type(signature.return_type.unwrap_or(VarTypeRef::Variant));
            let dispatch = self.interface_dispatch_name(&recv.ty, &name);
            self.note_default_dispatch(key, kind, &default);
            return Ok(value_bound(
                self.g.coerce_store(
                    self.late_member_call(&dispatch, kind, recv.value, args),
                    &ret,
                ),
                ret,
            ));
        }
        if let Some(bound) = self.bind_com_bang_member(&recv, key)? {
            return Ok(bound);
        }
        Ok(value_bound(
            self.late_default_member_call(key, ProjectMemberKind::PropertyGet, recv.value, args),
            VarTypeRef::Variant,
        ))
    }

    /// What `recv`'s default member returns, while that member is a project class's property
    /// without parameters that returns an object: arguments given to `recv` go on to it.
    pub(crate) fn through_plain_default(
        &mut self,
        source: &str,
        mut recv: Bound,
    ) -> Result<Bound, BindError> {
        // A class whose default member returns the class itself never ends.
        for _ in 0..8 {
            let VarTypeRef::Object(_) = &recv.ty else {
                break;
            };
            let Some(default) = self.resolve_default_member(&recv.ty) else {
                break;
            };
            let (DispatchRoute::ProjectMember { kind }, Some(sym)) =
                (&default.route, default.symbol)
            else {
                break;
            };
            let kind = match kind {
                ProjectMemberKind::Method => ProjectMemberKind::Method,
                _ => ProjectMemberKind::PropertyGet,
            };
            let Some(name) = self.symbol_display_name(sym) else {
                break;
            };
            let Ok(signature) = self.project_property_accessor_signature(sym, kind, &name) else {
                break;
            };
            let Some(ty @ VarTypeRef::Object(_)) = signature.return_type else {
                break;
            };
            if !signature.params.is_empty() {
                break;
            }
            let dispatch = self.interface_dispatch_name(&recv.ty, &name);
            self.note_default_dispatch(source, kind, &default);
            let value = self.late_member_call(&dispatch, kind, recv.value, Vec::new());
            recv = value_bound(value, ty);
        }
        Ok(recv)
    }

    /// `recv!key = rhs` and `Set recv!key = rhs`: an assignment to the receiver's default
    /// member with the name as its argument, as `recv("key") = rhs`. Where the default member
    /// only reads (DAO's `rs!Name = 1`), a Let goes to the default member of what it returns.
    pub(crate) fn bind_bang_assignment(
        &mut self,
        target: SyntaxNode<'_>,
        kind: ProjectMemberKind,
        rhs: &CoreValue,
    ) -> Result<Vec<CoreStmt>, BindError> {
        let key = crate::unbracket_identifier(
            target
                .member_name_token()
                .ok_or_else(|| BindError::Malformed("member without name".into()))?
                .text,
        );
        let recv = self.member_receiver_bound(target)?;
        let recv = self.through_plain_default(key, recv)?;
        let args = vec![
            CoreArg::ByVal(CoreValue::Const(CoreConst::Str(key.to_string()))),
            CoreArg::ByVal(rhs.clone()),
        ];
        let Some(default) = self.resolve_default_member(&recv.ty) else {
            return Ok(vec![CoreStmt::Eval(
                self.late_default_member_call(key, kind, recv.value, args),
            )]);
        };
        let writer = self.resolve_default_member_kind(&recv.ty, Some(kind));
        match writer.as_ref().map(|writer| &writer.route) {
            Some(DispatchRoute::ProjectMember { .. }) => {
                let writer = writer.as_ref().expect("matched above");
                if let Some(sym) = writer.symbol
                    && self.proc_signature_for(sym, kind).is_some()
                {
                    let name = self
                        .symbol_display_name(sym)
                        .unwrap_or_else(|| key.to_string());
                    let dispatch = self.interface_dispatch_name(&recv.ty, &name);
                    self.note_default_dispatch(key, kind, writer);
                    return Ok(vec![CoreStmt::Eval(
                        self.late_member_call(&dispatch, kind, recv.value, args),
                    )]);
                }
            }
            Some(DispatchRoute::ComMember {
                member_name,
                interface_name,
                member,
                invoke_kind,
                ..
            }) if !matches!(
                invoke_kind,
                TypeLibMemberInvokeKind::PropertyGet | TypeLibMemberInvokeKind::Method
            ) && visible_com_param_indices(member).len() == 2 =>
            {
                return Ok(vec![CoreStmt::Eval(self.early_com_call(
                    ComCallSelector::Default {
                        receiver: key,
                        name: member_name,
                    },
                    kind,
                    interface_name,
                    member,
                    recv.value,
                    args,
                ))]);
            }
            Some(DispatchRoute::ExternMember { member, .. }) => {
                self.note_default_dispatch(key, kind, &default);
                return Ok(vec![CoreStmt::Eval(self.late_member_call(
                    &self.extern_dispatch_name(&recv.ty, member),
                    kind,
                    recv.value,
                    args,
                ))]);
            }
            _ => {}
        }
        self.bind_call_result_default_let(target, kind, rhs)?
            .ok_or(BindError::InvalidUseOfProperty)
    }

    /// `recv!key` on a typed COM object, bound early as VBA does: the default member
    /// called with the key, or, when the default member takes no argument (DAO's
    /// `Recordset.Fields`), the key applied to its result (`rs!Name` is
    /// `rs.Fields.Item("Name")`). `None` when the chain leaves the typed surface.
    fn bind_com_bang_member(
        &mut self,
        recv: &Bound,
        key: &str,
    ) -> Result<Option<Bound>, BindError> {
        let mut value = recv.value.clone();
        let mut ty = recv.ty.clone();
        // A default member taking no argument may itself return such an object; VBA
        // follows the chain, which ends at a member that takes the key.
        for _ in 0..4 {
            let VarTypeRef::Object(_) = &ty else {
                return Ok(None);
            };
            let Some(default) = self.resolve_default_member(&ty) else {
                return Ok(None);
            };
            let DispatchRoute::ComMember {
                member_name,
                member_kind,
                interface_name,
                member,
                ..
            } = default.route
            else {
                return Ok(None);
            };
            let kind = match member_kind {
                ProjectMemberKind::Method => ProjectMemberKind::Method,
                _ => ProjectMemberKind::PropertyGet,
            };
            let visible = visible_com_param_indices(&member);
            let selector = ComCallSelector::Default {
                receiver: key,
                name: &member_name,
            };
            match visible.first() {
                None => {
                    value = self.early_com_call(
                        selector,
                        kind,
                        &interface_name,
                        &member,
                        value,
                        Vec::new(),
                    );
                    ty = com_member_return_type(&member);
                }
                Some(&first)
                    if matches!(
                        member.parameter_types.get(first),
                        Some(TypeLibParamType::Variant | TypeLibParamType::String)
                    ) && visible[1..]
                        .iter()
                        .all(|&i| com_param_is_optional(&member, i)) =>
                {
                    let args = vec![CoreArg::ByVal(CoreValue::Const(CoreConst::Str(
                        key.to_string(),
                    )))];
                    let ret = com_member_return_type(&member);
                    return Ok(Some(value_bound(
                        self.early_com_call(selector, kind, &interface_name, &member, value, args),
                        ret,
                    )));
                }
                Some(_) => return Ok(None),
            }
        }
        Ok(None)
    }

    /// `Module.Member(args)` or `Enum.Member` where the receiver is a bare
    /// namespace qualifier. Module-qualified calls — emitted by the project
    /// startup shim as `Call Module.Proc()` — and enum-qualified constants both
    /// resolve the member as a qualified project/library name. Binding the
    /// qualifier as a value would fail, or recurse when a procedure has the same
    /// name as its module. Returns `None` when the receiver is not a qualifier (a
    /// leading-dot `With` member, an object receiver, …).
    pub(crate) fn try_module_qualified(
        &mut self,
        node: SyntaxNode<'_>,
        member: &str,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Option<Bound>, BindError> {
        if node.member_has_leading_dot() {
            return Ok(None);
        }
        let Some(parts) = self.qualified_namespace_member_parts(node, member) else {
            return Ok(None);
        };
        match self.resolve_qualified_scoped(&parts) {
            // A qualified member can be a proc (call), a `Const`/`Enum` value, or a
            // module variable (place) — lower it the same way a bare name resolves.
            Some(binding) => Ok(Some(self.finish_value_or_call(member, &binding, arglist)?)),
            // `Excel.ThisWorkbook.[A1]`: a member of a qualified value, bound on that value.
            None if self.is_member_of_qualified(&parts) => Ok(None),
            None if self.is_namespace_qualifier(parts[0]) => Err(self.unresolved(member, "member")),
            None => Ok(None),
        }
    }

    fn try_module_qualified_statement(
        &mut self,
        node: SyntaxNode<'_>,
        member: &str,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Option<Bound>, BindError> {
        if node.member_has_leading_dot() {
            return Ok(None);
        }
        let Some(parts) = self.qualified_namespace_member_parts(node, member) else {
            return Ok(None);
        };
        match self.resolve_qualified_scoped(&parts) {
            Some(binding) => Ok(Some(
                self.finish_value_or_call_statement(member, &binding, arglist)?,
            )),
            // `Excel.ThisWorkbook.[A1]`: a member of a qualified value, bound on that value.
            None if self.is_member_of_qualified(&parts) => Ok(None),
            None if self.is_namespace_qualifier(parts[0]) => Err(self.unresolved(member, "member")),
            None => Ok(None),
        }
    }

    pub(crate) fn qualified_namespace_member_binding(
        &self,
        node: SyntaxNode<'_>,
        member: &str,
    ) -> Option<Binding> {
        let parts = self.qualified_namespace_member_parts(node, member)?;
        self.resolve_qualified_scoped(&parts)
    }

    /// `env.resolve_qualified` sees only public members. `EnumName.Member` of an Enum the
    /// caller's own module declares Private (VBA-Web's `web_WinHttpRequestOption` in a class)
    /// is visible from that module: resolve the owner and the member through the scope chain.
    fn resolve_qualified_scoped(&self, parts: &[&str]) -> Option<Binding> {
        let binding = self.resolve_qualified_scoped_in(parts)?;
        // An analysis links the member and each qualifier to what it names.
        if self.g.collector.is_some()
            && let Some((member, qualifiers)) = parts.split_last()
        {
            self.note_binding(member, &binding);
            for end in 1..=qualifiers.len() {
                let prefix = &qualifiers[..end];
                if let Some(qualifier) = self.g.env.resolve_qualified(prefix) {
                    self.note_binding(prefix[end - 1], &qualifier);
                } else if let Some(target) = self.project_qualifier(prefix) {
                    self.note_link(prefix[end - 1], || target);
                } else if let [library] = prefix
                    && let Some(target) =
                        crate::semantic::LinkTarget::of_library_qualifier(self.g.env, library)
                {
                    self.note_link(library, || target);
                }
            }
        }
        Some(binding)
    }

    /// The project, or the module of a project, that a qualifier names when
    /// it is no value: `Lib` and `Lib.Util` in `Lib.Util.F`.
    fn project_qualifier(&self, prefix: &[&str]) -> Option<crate::semantic::LinkTarget> {
        use calcvba_symbol::model::{ScopeKind, SymbolNamespace, fold_identifier};
        let symbols = &self.g.env.symbols;
        let project_name = fold_identifier(crate::unbracket_identifier(prefix.first()?));
        let project = symbols.scopes().iter().find(|scope| {
            matches!(
                scope.kind,
                ScopeKind::Project | ScopeKind::ReferencedProject
            ) && scope
                .name
                .and_then(|name| symbols.name(name))
                .is_some_and(|name| name.folded == project_name)
        })?;
        match prefix {
            [_] => Some(crate::semantic::LinkTarget::Project(project.id)),
            [_, module] => symbols
                .find_in_scope(
                    project.id,
                    SymbolNamespace::Module,
                    crate::unbracket_identifier(module),
                )
                .ok()
                .flatten()
                .map(crate::semantic::LinkTarget::Symbol),
            _ => None,
        }
    }

    fn resolve_qualified_scoped_in(&self, parts: &[&str]) -> Option<Binding> {
        if let Some(binding) = self.g.env.resolve_qualified(parts) {
            return Some(binding);
        }
        let [owner, member] = parts else {
            return None;
        };
        let kind_of = |binding: &Binding| {
            binding
                .symbol
                .and_then(|id| self.g.env.symbols.symbol(id))
                .map(|symbol| (symbol.kind, symbol.scope))
        };
        let owner_binding = self.resolve(owner)?;
        let (owner_kind, enum_scope) = kind_of(&owner_binding)?;
        if owner_kind == SymbolKind::Module {
            // `Module1.Helper` from inside Module1: its own Private members are visible, so
            // the member must be declared in the procedure's module, called `owner`. It is
            // looked up from the module's scope: a local of the same name does not hide it
            // (the VBE, dap1 P2: `Shapes.n` reaches the module's `n` while a local `n` hides
            // it from the bare name).
            let symbols = &self.g.env.symbols;
            let mut scope = symbols.scope(self.info.proc_scope).ok();
            while let Some(at) = scope
                && at.kind != calcvba_symbol::model::ScopeKind::Module
            {
                scope = at.parent.and_then(|parent| symbols.scope(parent).ok());
            }
            let module = scope?;
            let name = module.name.and_then(|id| symbols.name(id))?;
            if name.folded != calcvba_symbol::model::fold_identifier(owner) {
                return None;
            }
            let member_binding = self.g.env.resolve(
                &calcvba_symbol::provider::ResolutionContext::at(module.id),
                crate::unbracket_identifier(member),
            )?;
            let (_, member_scope) = kind_of(&member_binding)?;
            return (member_scope == module.id).then_some(member_binding);
        }
        if owner_kind != SymbolKind::Enum {
            return None;
        }
        self.g.env.resolve_enum_member_in_scope(
            enum_scope,
            crate::unbracket_identifier(owner),
            crate::unbracket_identifier(member),
        )
    }

    fn qualified_namespace_member_parts<'n>(
        &self,
        node: SyntaxNode<'n>,
        member: &'n str,
    ) -> Option<Vec<&'n str>> {
        if node.member_has_leading_dot() {
            return None;
        }
        let recv = node.member_receiver()?;
        let mut parts = Vec::new();
        collect_qualified_member_parts(recv, &mut parts)?;
        if parts.is_empty() || self.resolves_to_local_value(parts[0]) {
            return None;
        }
        // `Module.Variable.Member` and longer: a member of a value, wherever the value stands in the chain.
        if (2..=parts.len()).any(|end| self.qualified_receiver_is_value(&parts[..end])) {
            return None;
        }
        let mut candidate = parts.clone();
        candidate.push(member);
        if !self.is_namespace_qualifier(parts[0])
            && !self
                .g
                .env
                .resolve_qualified(&candidate)
                .is_some_and(|binding| self.is_cross_surface_namespace_binding(&binding))
        {
            return None;
        }
        parts.push(member);
        Some(parts)
    }

    /// `Project.Class` naming a default instance of the project being compiled, as the bare
    /// class name does.
    fn is_own_default_instance(&self, parts: &[&str]) -> bool {
        let [project, class] = parts else {
            return false;
        };
        let folded = |name: &str| fold_identifier(crate::unbracket_identifier(name));
        folded(project) == fold_identifier(&self.g.manifest.project_name)
            && self.g.ids.predeclared_class_of.contains_key(&folded(class))
    }

    /// Whether a part of a qualified name before its last names something by itself.
    fn is_member_of_qualified(&self, parts: &[&str]) -> bool {
        (2..parts.len()).any(|end| self.resolve_qualified_scoped(&parts[..end]).is_some())
    }

    fn qualified_receiver_is_value(&self, parts: &[&str]) -> bool {
        if self.is_own_default_instance(parts) {
            return true;
        }
        let Some(binding) = self.g.env.resolve_qualified(parts) else {
            return false;
        };
        // `Module.EnumName` qualifies its members (`Module.EnumName.Member`).
        let is_enum = binding
            .symbol
            .and_then(|id| self.g.env.symbols.symbol(id))
            .is_some_and(|symbol| symbol.kind == SymbolKind::Enum);
        match binding.route {
            DispatchRoute::Value => !self.binding_is_module(&binding) && !is_enum,
            DispatchRoute::ConstValue(_)
            | DispatchRoute::PredeclaredObject(_)
            | DispatchRoute::ComObjectRoot { .. } => true,
            DispatchRoute::ProjectMember { kind } => kind == ProjectMemberKind::PropertyGet,
            DispatchRoute::ExternMember {
                kind, has_receiver, ..
            } => !has_receiver && kind == ProjectMemberKind::PropertyGet,
            _ => false,
        }
    }

    fn is_cross_surface_namespace_binding(&self, binding: &Binding) -> bool {
        match &binding.route {
            DispatchRoute::ConstValue(_) => true,
            DispatchRoute::ExternMember { has_receiver, .. } => !*has_receiver,
            _ => false,
        }
    }

    /// Lower an already-resolved name `binding` to a value or call, mirroring the
    /// tail of `bind_ident`: a referenced `ConstValue` or a folded `Const`/`Enum`
    /// member → its literal; a plain variable (`Value` route with a place) → a load;
    /// otherwise a call. Used by the qualified-member path so `Mod1.SomeConst` /
    /// `Mod1.gVar` bind correctly (not only `Mod1.Proc()`).
    fn finish_value_or_call(
        &mut self,
        name: &str,
        binding: &Binding,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Bound, BindError> {
        if let DispatchRoute::ConstValue(c) = &binding.route {
            return Ok(value_bound(
                CoreValue::Const(c.clone()),
                crate::expr::const_type(c),
            ));
        }
        if let Some(sym) = binding.symbol
            && let Some(c) = self.g.env.const_value(sym)
        {
            return Ok(value_bound(
                CoreValue::Const(c.clone()),
                crate::expr::const_type(c),
            ));
        }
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
        // A qualified VBA.Abs is the Variant library call, not the typed intrinsic.
        self.reject_sub_in_value_context(name, binding)?;
        self.bind_call_route_any(name, binding, arglist, false)
    }

    fn finish_value_or_call_statement(
        &mut self,
        name: &str,
        binding: &Binding,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Bound, BindError> {
        if let DispatchRoute::ConstValue(c) = &binding.route {
            return Ok(value_bound(
                CoreValue::Const(c.clone()),
                crate::expr::const_type(c),
            ));
        }
        if let Some(sym) = binding.symbol
            && let Some(c) = self.g.env.const_value(sym)
        {
            return Ok(value_bound(
                CoreValue::Const(c.clone()),
                crate::expr::const_type(c),
            ));
        }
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
        self.bind_call_route_any(name, binding, arglist, true)
    }

    /// True if `name` is a bare namespace qualifier for `name.Member`: either a
    /// **standard** (`Procedural`) module, the built-in `VBA` library namespace, or
    /// an enum type. Class / Document / Form modules need an instance, so they are
    /// excluded.
    ///
    /// Module-ness is read from the authoritative module list, **not** from `resolve`:
    /// a `Sub`/`Function` of the same name as a module must not block `Module.Member`
    /// (a procedure isn't a value receiver), and `resolve` prioritises the Procedure
    /// namespace over Module — so the entry shim's `Main.Main` (module `Main`, sub
    /// `Main`) would otherwise mis-bind as a self-call. Only a **local/parameter
    /// variable** of the same name shadows the qualifier (`x.Member` is then member
    /// access on that variable's value).
    fn is_namespace_qualifier(&self, name: &str) -> bool {
        let folded = fold_identifier(name);
        let is_vba_namespace = folded == "vba";
        let is_project_name = self.g.env.is_project_name(name);
        let is_proc_module = self.g.env.all_modules().any(|m| {
            fold_identifier(m.module_name) == folded
                && m.module_kind == calcvba_symbol::manifest::ModuleKind::Procedural
        });
        let is_enum = self
            .resolve(name)
            .and_then(|b| b.symbol)
            .and_then(|s| self.g.env.symbols.symbol(s))
            .is_some_and(|s| s.kind == SymbolKind::Enum);
        // A type library's name (`Excel`) qualifies its names, unless the name is itself bound
        // (a host-injected object named like its library).
        let is_library = self.g.env.is_library_name(name) && self.resolve(name).is_none();
        (is_vba_namespace || is_project_name || is_proc_module || is_enum || is_library)
            && !self.resolves_to_local_value(name)
    }

    /// True if `name` resolves to a local or parameter variable in the current scope, or to a
    /// variable of the procedure's own module (each shadows a same-named module qualifier:
    /// MS-VBAL §5.6.10 searches the enclosing module before the project). A sheet's control may
    /// be called as a standard module is.
    fn resolves_to_local_value(&self, name: &str) -> bool {
        let symbols = &self.g.env.symbols;
        self.resolve(name)
            .and_then(|b| b.symbol)
            .and_then(|s| symbols.symbol(s))
            .is_some_and(|s| {
                matches!(
                    s.namespace,
                    SymbolNamespace::Local | SymbolNamespace::Parameter
                ) || matches!(s.kind, SymbolKind::Field | SymbolKind::WithEventsField)
                    && symbols
                        .scope(self.info.proc_scope)
                        .is_ok_and(|own| own.parent == Some(s.scope))
            })
    }

    /// Lower `recv.member` (already-bound receiver, no args) to a value.
    pub(crate) fn bind_member_value(
        &mut self,
        recv: Bound,
        member: &str,
    ) -> Result<Bound, BindError> {
        if let Some(foreign) = self.foreign_member(&recv, member)? {
            return Ok(foreign);
        }
        let member = crate::unbracket_identifier(member);
        let recv = self.document_member_receiver(recv, member, None);
        match self.resolve_member(&recv.ty, member, None) {
            Some(binding) => match &binding.route {
                DispatchRoute::Value => {
                    let sym = binding
                        .symbol
                        .ok_or_else(|| self.unresolved(member, "member field"))?;
                    let (place, ty) = self.member_place(recv.value, sym)?;
                    Ok(Bound {
                        value: CoreValue::Load(place.clone()),
                        ty,
                        place: Some(place),
                    })
                }
                DispatchRoute::ProjectMember { kind } => {
                    let kind = *kind;
                    let signature = binding
                        .symbol
                        .and_then(|s| self.proc_signature_for(s, kind));
                    if kind == ProjectMemberKind::Method
                        && signature
                            .as_ref()
                            .is_some_and(|sig| sig.return_type.is_none())
                    {
                        return Err(BindError::ExpectedFunctionOrVariable {
                            name: member.to_string(),
                        });
                    }
                    // A read without an argument list passes each parameter as `recv.member()`
                    // does: its declared default, else a typed zero, else Missing.
                    let args = match (&signature, binding.symbol) {
                        (Some(sig), Some(sym))
                            if sig.params.iter().all(|p| p.optional || p.param_array) =>
                        {
                            self.bind_member_args(None, sig, sym)?
                        }
                        _ => Vec::new(),
                    };
                    let ty = self.g.resolve_udt_type(
                        signature
                            .and_then(|sig| sig.return_type)
                            .unwrap_or(VarTypeRef::Variant),
                    );
                    let dispatch = self.interface_dispatch_name(&recv.ty, member);
                    Ok(value_bound(
                        self.g.coerce_store(
                            self.late_member_call(&dispatch, kind, recv.value, args),
                            &ty,
                        ),
                        ty,
                    ))
                }
                DispatchRoute::ComMember {
                    member_kind,
                    interface_name,
                    member: com_member,
                    ..
                } => {
                    // A bare member read is a Property Get (or a parameterless
                    // method), never Let/Set: a get/put-sharing member can resolve
                    // to its Let/Set variant by typelib order, so coerce a property
                    // kind to Get for the read.
                    let member_kind = match member_kind {
                        ProjectMemberKind::Method => ProjectMemberKind::Method,
                        _ => ProjectMemberKind::PropertyGet,
                    };
                    let args = self.bind_com_args(None, com_member)?;
                    Ok(value_bound(
                        self.early_com_call(
                            ComCallSelector::Named(member),
                            member_kind,
                            interface_name,
                            com_member,
                            recv.value,
                            args,
                        ),
                        com_member_return_type(com_member),
                    ))
                }
                // A referenced coclass member: dispatch by name on the receiver,
                // whose `bundle_id` selects the class table in the object's bundle.
                DispatchRoute::ExternMember {
                    member: m,
                    kind,
                    declared_return_type,
                    ..
                } => {
                    let kind = match kind {
                        ProjectMemberKind::Method => ProjectMemberKind::Method,
                        _ => ProjectMemberKind::PropertyGet,
                    };
                    Ok(value_bound(
                        self.late_member_call(
                            &self.extern_dispatch_name(&recv.ty, m),
                            kind,
                            recv.value,
                            Vec::new(),
                        ),
                        self.extern_result_type(declared_return_type.as_ref()),
                    ))
                }
                other => Err(BindError::Unsupported(format!(
                    ".{member} ({other:?} pending)"
                ))),
            },
            // No declared member on an untyped/foreign receiver, or on an extensible
            // interface → late binding.
            None if self.binds_unknown_member_late(&recv.ty) => Ok(value_bound(
                self.late_member_call(
                    member,
                    ProjectMemberKind::PropertyGet,
                    recv.value,
                    Vec::new(),
                ),
                VarTypeRef::Variant,
            )),
            None => Err(self.unresolved(member, "member")),
        }
    }

    /// A member call `recv.member(args)` — a method/property call, or an index
    /// into a member array (`recv.arr(i)`), decided by resolving the member.
    pub(crate) fn bind_member_call(
        &mut self,
        member_node: SyntaxNode<'_>,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Bound, BindError> {
        self.bind_member_call_inner(member_node, arglist, false)
    }

    fn bind_member_call_statement(
        &mut self,
        member_node: SyntaxNode<'_>,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Bound, BindError> {
        self.bind_member_call_inner(member_node, arglist, true)
    }

    fn bind_member_call_inner(
        &mut self,
        member_node: SyntaxNode<'_>,
        arglist: Option<SyntaxNode<'_>>,
        allow_statement_only_sub: bool,
    ) -> Result<Bound, BindError> {
        let member = member_node
            .member_name_token()
            .ok_or_else(|| BindError::Malformed("member call without name".into()))?
            .text;
        // `recv!key(args)`: the default member of what `recv!key` returns, or an element of
        // the array it returns.
        if member_node.member_is_bang() {
            let recv = self.bind_member(member_node)?;
            let Some(arglist) = arglist else {
                return Ok(recv);
            };
            if matches!(recv.ty, VarTypeRef::Object(_)) {
                let args = self.bind_late_dispatch_args(Some(arglist))?;
                return Ok(value_bound(
                    self.late_default_member_call(
                        member,
                        ProjectMemberKind::PropertyGet,
                        recv.value,
                        args,
                    ),
                    VarTypeRef::Variant,
                ));
            }
            let indices = self.bind_positional_values(arglist)?;
            return Ok(value_bound(
                CoreValue::Index {
                    array: Box::new(recv.value),
                    indices,
                },
                VarTypeRef::Variant,
            ));
        }
        // `Module.Member(args)` — a qualified standard-module call (e.g. the startup
        // shim's `Call Module.Proc()`), not member access on a value.
        let qualified = if allow_statement_only_sub {
            self.try_module_qualified_statement(member_node, member, arglist)?
        } else {
            self.try_module_qualified(member_node, member, arglist)?
        };
        if let Some(bound) = qualified {
            return Ok(bound);
        }
        let recv = self.member_receiver_bound(member_node)?;
        self.bind_member_call_on(recv, member, arglist, allow_statement_only_sub)
    }

    /// `recv.member(args)` for a bound receiver: the member call, an index into a member
    /// array, or a foreign name `recv.[text]`.
    pub(crate) fn bind_member_call_on(
        &mut self,
        recv: Bound,
        member: &str,
        arglist: Option<SyntaxNode<'_>>,
        allow_statement_only_sub: bool,
    ) -> Result<Bound, BindError> {
        if let Some(foreign) = self.foreign_member(&recv, member)? {
            // The evaluation takes only the text. Excel 16.0.20625, dc-8bgdx: an index after
            // `sheet.[A1:B2]` does not compile on a type that declares the evaluation, and is
            // error 450 at run time on an untyped receiver.
            return match (arglist, foreign.value) {
                (Some(arglist), CoreValue::Call { callee, mut args })
                    if self.is_late_bound_receiver(&recv.ty) =>
                {
                    let index = self.bind_positional_values(arglist)?;
                    args.extend(index.into_iter().map(CoreArg::ByVal));
                    Ok(value_bound(CoreValue::Call { callee, args }, foreign.ty))
                }
                (Some(_), _) if self.declares_evaluate(&recv.ty) => {
                    Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment)
                }
                (Some(_), _) => Err(BindError::Unsupported(format!(
                    "arguments to the foreign name `{member}`"
                ))),
                (None, value) => Ok(Bound { value, ..foreign }),
            };
        }
        let member = crate::unbracket_identifier(member);
        let recv = self.document_member_receiver(recv, member, None);
        // A field of a UDT receiver (`o.Lines(i)` / `o.field`): a fixed-index
        // record element, optionally indexed when the field is an array. This
        // is the value/read counterpart of `udt_field_place`, and is what makes
        // nested UDT arrays (`o.Lines(i).Text`) resolve — the receiver of the
        // outer `.Text` is the typed element of the inner array index.
        if let VarTypeRef::Udt(udt) = &recv.ty
            && let Some((index, field_ty)) = self.udt_field_of(udt, member)
        {
            // A leading-dot member inside `With <udt place>` reads through the place the
            // With subject was bound to (`With m(h)` then `.buf(i)`).
            let base = match (&recv.value, &recv.place) {
                (CoreValue::Load(p), _) => p.clone(),
                (CoreValue::WithTemp(_), Some(p)) => p.clone(),
                _ => {
                    return Err(BindError::Unsupported(format!(
                        "UDT field `.{member}` on a non-place receiver"
                    )));
                }
            };
            let field_place = CorePlace::RecordField {
                base: Box::new(base),
                index,
            };
            let field_ty = self.g.resolve_udt_type(field_ty);
            return match arglist {
                Some(a) => {
                    let elem_ty = match field_ty {
                        VarTypeRef::Array(inner) => self.g.resolve_udt_type(*inner),
                        VarTypeRef::FixedArray { element, .. } => self.g.resolve_udt_type(*element),
                        VarTypeRef::Variant => VarTypeRef::Variant,
                        _ => {
                            return Err(BindError::ExpectedArray {
                                name: format!(".{member}"),
                            });
                        }
                    };
                    let indices = self.bind_positional_values(a)?;
                    let place = CorePlace::Index {
                        array: Box::new(field_place),
                        indices,
                    };
                    Ok(Bound {
                        value: CoreValue::Load(place.clone()),
                        ty: elem_ty,
                        place: Some(place),
                    })
                }
                None => Ok(Bound {
                    value: CoreValue::Load(field_place.clone()),
                    ty: field_ty,
                    place: Some(field_place),
                }),
            };
        }
        match self.resolve_member(&recv.ty, member, None) {
            Some(binding) => match &binding.route {
                DispatchRoute::ProjectMember { kind } => {
                    let kind = *kind;
                    let member_sym = binding.symbol;
                    // Use the method's signature so ByRef params alias the caller
                    // (and named args reorder into positional slots for dispatch).
                    let signature = member_sym.and_then(|s| self.proc_signature_for(s, kind));
                    if let Some(indices) = zero_param_index(signature.as_ref(), arglist) {
                        let result =
                            self.bind_member_call_on(recv, member, None, allow_statement_only_sub)?;
                        return self.index_call_result(
                            member,
                            result,
                            indices,
                            allow_statement_only_sub,
                        );
                    }
                    let method_args = match (&signature, member_sym) {
                        (Some(sig), Some(s)) => self.bind_member_args(arglist, sig, s)?,
                        _ => self.bind_args(arglist, None)?,
                    };
                    if !allow_statement_only_sub
                        && kind == ProjectMemberKind::Method
                        && signature
                            .as_ref()
                            .is_some_and(|sig| sig.return_type.is_none())
                    {
                        return Err(BindError::ExpectedFunctionOrVariable {
                            name: member.to_string(),
                        });
                    }
                    let ty = self.g.resolve_udt_type(
                        signature
                            .and_then(|s| s.return_type)
                            .unwrap_or(VarTypeRef::Variant),
                    );
                    let dispatch = self.interface_dispatch_name(&recv.ty, member);
                    Ok(value_bound(
                        self.g.coerce_store(
                            self.late_member_call(&dispatch, kind, recv.value, method_args),
                            &ty,
                        ),
                        ty,
                    ))
                }
                DispatchRoute::Value => {
                    // `recv.field(i)` — index into a member array.
                    let sym = binding
                        .symbol
                        .ok_or_else(|| self.unresolved(member, "member array"))?;
                    let (field_place, field_ty) = self.member_place(recv.value, sym)?;
                    // `recv.field(i)` on an Object-typed field is the DEFAULT-MEMBER call of that
                    // object (`Me.UrlSegments(key)`), not an array subscript.
                    if let ty @ VarTypeRef::Object(_) = self.g.resolve_udt_type(field_ty)
                        && let Some(arglist) = arglist
                        && let Some(default) = self.resolve_default_member(&ty)
                        && let DispatchRoute::ProjectMember { kind } = &default.route
                        && let Some(default_sym) = default.symbol
                    {
                        let kind = match kind {
                            ProjectMemberKind::Method => ProjectMemberKind::Method,
                            _ => ProjectMemberKind::PropertyGet,
                        };
                        let name = self
                            .symbol_display_name(default_sym)
                            .unwrap_or_else(|| member.to_string());
                        let signature =
                            self.project_property_accessor_signature(default_sym, kind, &name)?;
                        let args = self.bind_member_args(Some(arglist), &signature, default_sym)?;
                        let ret = self
                            .g
                            .resolve_udt_type(signature.return_type.unwrap_or(VarTypeRef::Variant));
                        let dispatch = self.interface_dispatch_name(&ty, &name);
                        let object = CoreValue::Load(field_place);
                        self.note_default_dispatch(member, kind, &default);
                        return Ok(value_bound(
                            self.g.coerce_store(
                                self.late_member_call(&dispatch, kind, object, args),
                                &ret,
                            ),
                            ret,
                        ));
                    }
                    let indices = match arglist {
                        Some(a) => self.bind_positional_values(a)?,
                        None => Vec::new(),
                    };
                    let place = CorePlace::Index {
                        array: Box::new(field_place),
                        indices,
                    };
                    Ok(Bound {
                        value: CoreValue::Load(place.clone()),
                        ty: VarTypeRef::Variant,
                        place: Some(place),
                    })
                }
                DispatchRoute::ComMember {
                    member_kind,
                    interface_name,
                    member: com_member,
                    ..
                } => {
                    // A member call in VALUE context is a read: a property is fetched
                    // through Property Get, never Let/Set. A get/put/putref-sharing
                    // member (e.g. a dictionary's `Item`) can resolve to its Let/Set
                    // variant by typelib order; coerce a property kind to Get so the
                    // read dispatches PROPERTYGET, not a (write) PROPERTYPUT(REF).
                    let member_kind = match member_kind {
                        ProjectMemberKind::Method => ProjectMemberKind::Method,
                        _ => ProjectMemberKind::PropertyGet,
                    };
                    // Emit descriptor-ordered args; typed COM named args are
                    // validated/reordered here, while ByRef still aliases from the
                    // typelib's [out]/[in,out] parameter type.
                    if let Some(indices) = com_result_index(com_member, arglist) {
                        let result =
                            self.bind_member_call_on(recv, member, None, allow_statement_only_sub)?;
                        return self.index_call_result(
                            member,
                            result,
                            indices,
                            allow_statement_only_sub,
                        );
                    }
                    let excel_range_sort = member.eq_ignore_ascii_case("Sort")
                        && is_excel_range(interface_name, com_member);
                    let method_args =
                        match self.bind_com_args_inner(arglist, com_member, None, excel_range_sort)
                        {
                            Ok(args) => args,
                            Err(
                                BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment
                                | BindError::NamedArgumentNotFound { .. },
                            ) if arglist.is_some()
                                && visible_com_param_indices(com_member).is_empty() =>
                            {
                                return self.bind_com_result_default_member_call(
                                    member,
                                    member_kind,
                                    interface_name,
                                    com_member,
                                    recv.value,
                                    arglist,
                                );
                            }
                            Err(err) => return Err(err),
                        };
                    Ok(value_bound(
                        self.early_com_call(
                            ComCallSelector::Named(member),
                            member_kind,
                            interface_name,
                            com_member,
                            recv.value,
                            method_args,
                        ),
                        com_member_return_type(com_member),
                    ))
                }
                // A referenced coclass member call: bind args to the published signature
                // (named args into their slots, an omitted optional as its default, typed zero
                // or Missing, as for a project member), dispatch by name in the object's bundle.
                // A member published without parameter names (the built-in `Collection`) keeps
                // its arguments as written; the callee resolves them.
                DispatchRoute::ExternMember {
                    member: m,
                    kind,
                    param_types,
                    param_names,
                    param_optional,
                    param_optional_defaults,
                    variadic,
                    declared_return_type,
                    ..
                } => {
                    // A value-context member call is a read: coerce a property
                    // Let/Set kind to Get (a get/put-sharing member could resolve
                    // to its writer variant by surface order).
                    let kind = match kind {
                        ProjectMemberKind::Method => ProjectMemberKind::Method,
                        _ => ProjectMemberKind::PropertyGet,
                    };
                    let published = !param_names.is_empty()
                        && param_names.len() == param_types.len()
                        && param_names.iter().all(|name| !name.is_empty());
                    let method_args = if published {
                        self.bind_extern_proc_args(
                            arglist,
                            param_types,
                            param_names,
                            param_optional,
                            param_optional_defaults,
                            RestArgs::of(*variadic, RestArgs::Each),
                        )?
                    } else {
                        self.bind_extern_args(arglist, param_types)?
                    };
                    Ok(value_bound(
                        self.late_member_call(
                            &self.extern_dispatch_name(&recv.ty, m),
                            kind,
                            recv.value,
                            method_args,
                        ),
                        self.extern_result_type(declared_return_type.as_ref()),
                    ))
                }
                other => Err(BindError::Unsupported(format!(
                    ".{member}(...) ({other:?} pending)"
                ))),
            },
            None if self.binds_unknown_member_late(&recv.ty) => {
                let method_args = self.bind_late_dispatch_args(arglist)?;
                Ok(value_bound(
                    self.late_member_call(
                        member,
                        ProjectMemberKind::Method,
                        recv.value,
                        method_args,
                    ),
                    VarTypeRef::Variant,
                ))
            }
            None => Err(self.unresolved(member, "member call")),
        }
    }

    /// `recv.member(args)` where the member takes no argument: the arguments go to the default
    /// member of the object it returns.
    fn bind_com_result_default_member_call(
        &mut self,
        property_name: &str,
        property_kind: ProjectMemberKind,
        interface_name: &str,
        property_member: &TypeLibMemberMetadata,
        recv: CoreValue,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Bound, BindError> {
        let property_args = self.bind_com_args(None, property_member)?;
        let property_value = self.early_com_call(
            ComCallSelector::Named(property_name),
            property_kind,
            interface_name,
            property_member,
            recv,
            property_args,
        );
        let property_ty = com_member_return_type(property_member);
        let Some(default_binding) = self.resolve_default_member(&property_ty) else {
            if matches!(property_ty, VarTypeRef::Object(_))
                && self.is_late_bound_receiver(&property_ty)
            {
                let args = self.bind_late_dispatch_args(arglist)?;
                return Ok(value_bound(
                    self.late_default_member_call(
                        property_name,
                        ProjectMemberKind::PropertyGet,
                        property_value,
                        args,
                    ),
                    VarTypeRef::Variant,
                ));
            }
            return Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment);
        };
        match default_binding.route {
            DispatchRoute::ComMember {
                member_name,
                member_kind,
                interface_name,
                member: default_member,
                ..
            } => {
                let member_kind = match member_kind {
                    ProjectMemberKind::Method => ProjectMemberKind::Method,
                    _ => ProjectMemberKind::PropertyGet,
                };
                let args = self.bind_com_args(arglist, &default_member)?;
                Ok(value_bound(
                    self.early_com_call(
                        ComCallSelector::Default {
                            receiver: property_name,
                            name: &member_name,
                        },
                        member_kind,
                        &interface_name,
                        &default_member,
                        property_value,
                        args,
                    ),
                    com_member_return_type(&default_member),
                ))
            }
            _ => Err(BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment),
        }
    }

    /// The `CorePlace` for an instance field / WithEvents field member symbol.
    pub(crate) fn member_place(
        &self,
        recv: CoreValue,
        sym: SymbolId,
    ) -> Result<(CorePlace, VarTypeRef), BindError> {
        if let Some(&field) = self.g.ids.field_token_of.get(&sym) {
            return Ok((
                CorePlace::Field {
                    object: Box::new(recv),
                    field,
                },
                self.symbol_type(sym),
            ));
        }
        if let Some(&binding) = self.g.ids.withevents_binding_of.get(&sym) {
            return Ok((
                CorePlace::WithEvents {
                    owner: Box::new(recv),
                    binding,
                },
                self.symbol_type(sym),
            ));
        }
        Err(BindError::Unsupported(
            "member field without an instance token".into(),
        ))
    }

    /// The member name to dispatch through. When the static receiver type is a
    /// project interface (some class `Implements` it — in **this** project or a
    /// **referenced** one), the call resolves to the mangled `Interface_Member`
    /// implementation — identical across every implementing class, so runtime name
    /// dispatch stays polymorphic (and routes by name in the object's own bundle).
    pub(crate) fn interface_dispatch_name(&self, recv_ty: &VarTypeRef, member: &str) -> String {
        if let VarTypeRef::Object(name) = recv_ty
            && self.is_project_interface(name)
        {
            // Mangle with the bare interface name (a referenced type may be dotted).
            let bare = name.rsplit('.').next().unwrap_or(name);
            return format!("{bare}_{member}");
        }
        member.to_string()
    }

    /// As [`Self::interface_dispatch_name`] for a member that a referenced project publishes.
    /// `Interface.Member` tells the runtime the receiver's declared type, which the calling
    /// program doesn't hold: see `calcvba_rt_abi::resolve_project_member_for_call`.
    pub(crate) fn extern_dispatch_name(&self, recv_ty: &VarTypeRef, member: &str) -> String {
        match recv_ty {
            VarTypeRef::Object(name) if self.is_project_interface(name) => {
                format!("{}.{member}", name.rsplit('.').next().unwrap_or(name))
            }
            _ => member.to_string(),
        }
    }

    /// The type of what a referenced project's member returns. Only an interface is kept: its
    /// members can't be found by their own names alone. Other results stay late bound.
    pub(crate) fn extern_result_type(&self, declared: Option<&VarTypeRef>) -> VarTypeRef {
        match declared {
            Some(ty @ VarTypeRef::Object(name)) if self.is_project_interface(name) => ty.clone(),
            _ => VarTypeRef::Variant,
        }
    }

    /// True if `name` is an interface type of the active project or any referenced
    /// project (a class some class `Implements`). A referenced type may be written
    /// project-qualified (`Lib.IShape`); only the trailing type name is matched.
    fn is_project_interface(&self, name: &str) -> bool {
        let bare = name.rsplit('.').next().unwrap_or(name);
        let folded = fold_identifier(bare);
        if self.g.ids.interfaces.contains(&folded) {
            return true;
        }
        self.g
            .env
            .export_surfaces()
            .iter()
            .any(|s| s.interfaces.iter().any(|i| fold_identifier(i) == folded))
    }

    /// Build a by-name member dispatch (`recv.name(args)`), receiver as `args[0]`.
    pub(crate) fn late_member_call(
        &self,
        name: &str,
        kind: ProjectMemberKind,
        recv: CoreValue,
        mut method_args: Vec<CoreArg>,
    ) -> CoreValue {
        if let Some(collector) = self.g.collector {
            collector.link_late_bound(name);
        }
        let mut args = vec![CoreArg::ByVal(recv)];
        args.append(&mut method_args);
        CoreValue::Call {
            callee: CoreCallee::LateDispatch {
                name: name.to_string(),
                kind: Some(kind),
                default_member: false,
                return_type: None,
            },
            args,
        }
    }

    pub(crate) fn note_default_dispatch(
        &self,
        source: &str,
        kind: ProjectMemberKind,
        binding: &Binding,
    ) {
        if let Some(collector) = self.g.collector
            && let Some(member) = crate::semantic::LinkTarget::of_binding(binding, source)
        {
            collector.default_dispatch(source, kind, Some(member));
        }
    }

    /// Build a default-member dispatch (`recv(args)`), receiver as `args[0]`.
    pub(crate) fn late_default_member_call(
        &self,
        source: &str,
        kind: ProjectMemberKind,
        recv: CoreValue,
        mut method_args: Vec<CoreArg>,
    ) -> CoreValue {
        if let Some(collector) = self.g.collector {
            collector.default_dispatch(source, kind, None);
        }
        let mut args = vec![CoreArg::ByVal(recv)];
        args.append(&mut method_args);
        CoreValue::Call {
            callee: CoreCallee::LateDispatch {
                name: String::new(),
                kind: Some(kind),
                default_member: true,
                return_type: None,
            },
            args,
        }
    }

    /// Build an early-bound COM dispatch, with the receiver as argument zero.
    /// Retain the canonical member descriptor for lowering to OxIR.
    pub(crate) fn early_com_call(
        &self,
        selector: ComCallSelector<'_>,
        kind: ProjectMemberKind,
        interface_name: &str,
        member: &TypeLibMemberMetadata,
        recv: CoreValue,
        mut method_args: Vec<CoreArg>,
    ) -> CoreValue {
        if let Some(collector) = self.g.collector {
            collector.com_call(&selector, kind, interface_name, member);
        }
        self.g
            .retained_object_names
            .borrow_mut()
            .insert(interface_name.to_string());
        if let Some(calcvba_com::TypeLibWireType::InterfacePointer { name }) =
            &member.return_wire_type
        {
            self.g
                .retained_object_names
                .borrow_mut()
                .insert(name.clone());
        }
        let mut member = Box::new(member.clone());
        // An application object's instance may be the host's own (Excel hands its `Application`
        // in for `Global`), and only the members' DISPIDs are its contract: it need not answer
        // `QueryInterface` for the interface. So it is called through `IDispatch` by DISPID. What
        // a variable of the class holds did answer, and is called as any dual object is.
        if matches!(
            &recv,
            CoreValue::Call {
                callee: CoreCallee::Native(NativeImplId::AppObject),
                ..
            }
        ) && self.g.env.is_app_object_type(interface_name)
        {
            member.is_dual = false;
        }
        let mut args = vec![CoreArg::ByVal(recv)];
        args.append(&mut method_args);
        CoreValue::Call {
            callee: CoreCallee::EarlyCom {
                name: selector.name().to_string(),
                kind: Some(kind),
                interface_name: interface_name.to_string(),
                member,
            },
            args,
        }
    }

    /// True if a receiver should fall back to late binding when a member doesn't
    /// resolve: an untyped `Variant`, or a plain `Object`. A missing member on a
    /// known project, referenced-project, host, or COM type stays an error.
    /// Whether a member `ty` does not declare is called late, by name: an untyped or foreign
    /// receiver, or an extensible interface (`Application.Sum`, as in VBA), as the engine's own
    /// `Scripting.Dictionary` has (Excel 16.0.20625, dc-jp0gj). Otherwise it is the compile
    /// error "Method or data member not found".
    pub(crate) fn binds_unknown_member_late(&self, ty: &VarTypeRef) -> bool {
        self.is_late_bound_receiver(ty)
            || matches!(ty, VarTypeRef::Object(name)
                if self.g.env.is_extensible_object_type(name)
                    || calcvba_symbol::scripting::is_engine_dictionary(self.g.manifest, name))
    }

    /// The receiver of an application object's member (`Range` is `AppObject(Global).Range`),
    /// typed as the application object so its members bind early.
    pub(crate) fn app_object_receiver(&self, type_name: &str, class: &str) -> Bound {
        if class == crate::HOST_DOCUMENT_CLASS
            && let Some(me) = self.me_value()
        {
            let place = CorePlace::Field {
                object: Box::new(me),
                field: calcvba_bundle::HOST_DOCUMENT_FIELD,
            };
            return Bound {
                value: CoreValue::Load(place.clone()),
                place: Some(place),
                ty: VarTypeRef::Object(type_name.to_string()),
            };
        }
        value_bound(
            CoreValue::Call {
                callee: CoreCallee::Native(NativeImplId::AppObject),
                args: vec![CoreArg::ByVal(CoreValue::Const(CoreConst::Str(
                    class.to_string(),
                )))],
            },
            VarTypeRef::Object(type_name.to_string()),
        )
    }

    /// The foreign name `[text]` evaluated by `recv`: `EvaluateForeign(recv, text)`.
    pub(crate) fn evaluate_foreign(&self, recv: CoreValue, text: &str) -> Bound {
        value_bound(
            CoreValue::Call {
                callee: CoreCallee::Native(NativeImplId::EvaluateForeign),
                args: vec![
                    CoreArg::ByVal(recv),
                    CoreArg::ByVal(CoreValue::Const(CoreConst::Str(text.to_string()))),
                ],
            },
            VarTypeRef::Variant,
        )
    }

    /// Whether the interface `ty` (a document module's host interface) has a `DISPID_EVALUATE`
    /// member.
    fn declares_evaluate(&self, ty: &VarTypeRef) -> bool {
        let VarTypeRef::Object(name) = ty else {
            return false;
        };
        let name = self.g.document_host_type(ty).unwrap_or(name);
        self.g.env.declares_evaluate_member(name)
    }

    /// `recv.[text]` as VBA binds it (probes global10, tw11): late bound, always the
    /// receiver's evaluation of `text`; early bound, the member named `text` when the
    /// interface has one, else the evaluation when the interface declares a `DISPID_EVALUATE`
    /// member (`Sheet1.[A1]`, a closed `Worksheet`) or is extensible (`wb.[A1]`, which then
    /// raises 438), else "Method or data member not found". A document module is the
    /// project's closed class: its host's declared or evaluate member, never a late call
    /// (`ThisWorkbook.[A1]` does not compile). `None` for an ordinary member name, or a
    /// bracketed one the interface declares.
    fn foreign_member(&self, recv: &Bound, member: &str) -> Result<Option<Bound>, BindError> {
        let Some(text) = crate::foreign_name_text(member) else {
            return Ok(None);
        };
        let untyped = match &recv.ty {
            VarTypeRef::Variant => true,
            VarTypeRef::Object(name) => fold_identifier(name) == "object",
            _ => false,
        };
        if untyped {
            return Ok(Some(self.evaluate_foreign(recv.value.clone(), text)));
        }
        // A declared type the binder has no members for (`c As VBA.Collection`) is still early
        // bound in VBA: `c.[_NewEnum]` names its member `_NewEnum`.
        if self.is_late_bound_receiver(&recv.ty) {
            return Ok(None);
        }
        if self.resolve_member(&recv.ty, member, None).is_some() {
            return Ok(None);
        }
        if let Some(host) = self.g.document_host_type(&recv.ty) {
            let host = VarTypeRef::Object(host.into());
            if self.resolve_member(&host, member, None).is_some() || !self.declares_evaluate(&host)
            {
                return Ok(None);
            }
            let document = CoreValue::Load(CorePlace::Field {
                object: Box::new(recv.value.clone()),
                field: calcvba_bundle::HOST_DOCUMENT_FIELD,
            });
            return Ok(Some(self.evaluate_foreign(document, text)));
        }
        if self.binds_unknown_member_late(&recv.ty) || self.declares_evaluate(&recv.ty) {
            return Ok(Some(self.evaluate_foreign(recv.value.clone(), text)));
        }
        Ok(None)
    }

    pub(crate) fn is_late_bound_receiver(&self, ty: &VarTypeRef) -> bool {
        match ty {
            VarTypeRef::Variant => true,
            VarTypeRef::Object(name) => {
                let folded = fold_identifier(name);
                folded == "object"
                    || (!self.g.ids.class_of.contains_key(&folded)
                        && !self.g.env.is_known_object_type(name))
            }
            _ => false,
        }
    }

    /// The declared return type of a project member (for inference); `Variant`
    /// when unknown.
    pub(crate) fn member_return_type(
        &self,
        sym: Option<SymbolId>,
        kind: ProjectMemberKind,
    ) -> VarTypeRef {
        let ty = sym
            .and_then(|s| self.proc_signature_for(s, kind))
            .and_then(|s| s.return_type)
            .unwrap_or(VarTypeRef::Variant);
        self.g.resolve_udt_type(ty)
    }

    /// True if `recv` denotes the predeclared `Err` object.
    pub(crate) fn is_err_receiver(&self, recv: SyntaxNode<'_>) -> bool {
        recv.kind() == SyntaxKind::IdentExpr
            && recv.ident_name_token().is_some_and(|t| {
                matches!(
                    self.resolve(t.text).map(|b| b.route),
                    Some(DispatchRoute::PredeclaredObject(PredeclaredObjectId::Err))
                )
            })
    }

    /// True if `recv` denotes the predeclared `Debug` object.
    pub(crate) fn is_debug_receiver(&self, recv: SyntaxNode<'_>) -> bool {
        recv.kind() == SyntaxKind::IdentExpr
            && recv.ident_name_token().is_some_and(|t| {
                matches!(
                    self.resolve(t.text).map(|b| b.route),
                    Some(DispatchRoute::PredeclaredObject(PredeclaredObjectId::Debug))
                )
            })
    }

    /// Lower a statement-position callee (`Inc x`, `Call Foo(a)`, `obj.M`) to its
    /// call value.
    pub(crate) fn bind_call_from_callee(
        &mut self,
        callee: SyntaxNode<'_>,
        arglist: Option<SyntaxNode<'_>>,
    ) -> Result<Bound, BindError> {
        match callee.kind() {
            SyntaxKind::IdentExpr => {
                let name = callee
                    .ident_name_token()
                    .ok_or_else(|| BindError::Malformed("call name".into()))?
                    .text;
                let binding = self
                    .resolve(name)
                    .ok_or_else(|| self.unresolved(name, "call statement"))?;
                self.bind_call_route_statement(name, &binding, arglist)
            }
            // `Call Foo(a, b)` — the whole `Foo(a, b)` is the callee (an IndexExpr).
            SyntaxKind::IndexExpr => self.bind_index_callee_statement(callee),
            // `obj.Method` / `.Method` in statement position (no parenthesised args).
            SyntaxKind::MemberExpr => self.bind_member_call_statement(callee, arglist),
            other => Err(BindError::Unsupported(format!("call statement {other:?}"))),
        }
    }

    fn bind_index_callee_statement(&mut self, node: SyntaxNode<'_>) -> Result<Bound, BindError> {
        let base = node
            .index_base()
            .ok_or_else(|| BindError::Malformed("call index without base".into()))?;
        if base.kind() == SyntaxKind::IdentExpr
            && let Some(tok) = base.ident_name_token()
            && let Some(binding) = self.resolve_suffixed(base, tok.text)
            && !matches!(binding.route, DispatchRoute::Value)
        {
            return self.bind_call_route_statement(tok.text, &binding, node.index_arg_list());
        }
        if base.kind() == SyntaxKind::MemberExpr {
            return self.bind_member_call_statement(base, node.index_arg_list());
        }
        self.bind_index_or_call(node)
    }
}

pub(crate) fn is_excel_range(interface: &str, member: &TypeLibMemberMetadata) -> bool {
    interface.eq_ignore_ascii_case("Excel.Range")
        || member.interface_iid.is_some_and(|iid| {
            Some(iid) == calcvba_com::ComInterfaceIid::parse("00020846-0000-0000-C000-000000000046")
        })
}

/// Canonicalize storage-equivalent declarations before enforcing exact ByRef
/// type matching.
fn canonical_byref_type(ty: VarTypeRef) -> VarTypeRef {
    match ty {
        VarTypeRef::FixedString(_) => VarTypeRef::Builtin(BuiltinType::String),
        VarTypeRef::Array(inner) => VarTypeRef::Array(Box::new(canonical_byref_type(*inner))),
        VarTypeRef::FixedArray { element, .. } => {
            VarTypeRef::Array(Box::new(canonical_byref_type(*element)))
        }
        other => other,
    }
}

/// A ByRef `Variant` parameter accepts a typed variable or array (as a `VT_BYREF` reference).
fn byref_variant_accepts(expected: &VarTypeRef, actual: &VarTypeRef) -> bool {
    matches!(expected, VarTypeRef::Variant)
        && matches!(
            actual,
            VarTypeRef::Array(_)
                | VarTypeRef::FixedArray { .. }
                | VarTypeRef::Builtin(_)
                | VarTypeRef::Object(_)
        )
}

fn ensure_byval_type_compatible(
    expected: &VarTypeRef,
    actual: &VarTypeRef,
) -> Result<(), BindError> {
    if matches!(expected, VarTypeRef::Object(_))
        && !matches!(actual, VarTypeRef::Object(_) | VarTypeRef::Variant)
    {
        return Err(BindError::TypeMismatch);
    }
    Ok(())
}

/// The arguments that index the Variant a type library's member without parameters returns
/// (`d.Keys(0)` on a typed `Scripting.Dictionary`; Excel 16.0.20625, dc-jp0gj).
fn com_result_index<'t>(
    member: &TypeLibMemberMetadata,
    arglist: Option<SyntaxNode<'t>>,
) -> Option<SyntaxNode<'t>> {
    let arglist = arglist?;
    (visible_com_param_indices(member).is_empty()
        && matches!(com_member_return_type(member), VarTypeRef::Variant)
        && member.return_type.is_some()
        && !arglist.arg_items().is_empty())
    .then_some(arglist)
}

/// Arguments supplied to a parameterless function are applied to its return value.
fn zero_param_index<'t>(
    signature: Option<&Signature>,
    arglist: Option<SyntaxNode<'t>>,
) -> Option<SyntaxNode<'t>> {
    let sig = signature?;
    let arglist = arglist?;
    (sig.params.is_empty() && sig.return_type.is_some() && !arglist.arg_items().is_empty())
        .then_some(arglist)
}

/// How the arguments from a ParamArray on go to a procedure of another project.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RestArgs {
    /// The procedure has no ParamArray.
    None,
    /// As one array, which a call that names the procedure makes, as [`ProcLower::bind_proc_args`].
    OneArray,
    /// One by one: the call finds the member at run time and makes the array then.
    Each,
}

impl RestArgs {
    fn of(param_array: bool, how: Self) -> Self {
        if param_array { how } else { Self::None }
    }
}

/// Convert one variadic-tail argument to its array-element value for a ParamArray
/// box. Tail args are always ByVal values or omitted slots (an omitted element is
/// Missing, as in Excel: `IsMissing(r(1))` is True for `PA(1, , 3)`); the other
/// variants cannot occur but are mapped sensibly.
fn paramarray_element(arg: CoreArg) -> CoreValue {
    match arg {
        CoreArg::ByVal(v) | CoreArg::ByValOverride(v) => v,
        CoreArg::Named { value, .. } => value,
        CoreArg::Omitted => CoreValue::Const(calcvba_bundle::coreir::CoreConst::Missing),
        CoreArg::ByRef(place) => CoreValue::Load(place),
    }
}

/// Place `val` at the native-call argument `index`, unless the caller already
/// supplied a real value there. Intermediate slots are padded with
/// `CoreArg::Omitted` — the lib's optional readers treat that Missing sentinel as
/// absent — so `val` lands exactly at `index` and omitted middles still default.
fn set_trailing_arg(args: &mut Vec<CoreArg>, index: usize, val: CoreArg) {
    while args.len() <= index {
        args.push(CoreArg::Omitted);
    }
    if matches!(args[index], CoreArg::Omitted) {
        args[index] = val;
    }
}

/// The zero/empty constant seed for a declared scalar type's default (an omitted
/// `Optional … As <type>` with no explicit default). The caller coerces it to `ty`
/// (`I32(0)` → `Long(0)`/`Boolean(False)`/`Currency(0)`/`Date(0)`; `""` for strings).
fn zero_const(ty: &VarTypeRef) -> CoreValue {
    let c = match ty {
        VarTypeRef::Builtin(BuiltinType::String) | VarTypeRef::FixedString(_) => {
            CoreConst::Str(String::new())
        }
        _ => CoreConst::I32(0),
    };
    CoreValue::Const(c)
}

/// The `PtrKind` for a pointer-helper over an operand of static type `ty`. `StrPtr`
/// and `ObjPtr` are fixed; `VarPtr` distinguishes a String/fixed-string variable
/// (the BSTR cell) and a Variant variable (the VARIANT cell) from scalar/array
/// storage.
fn pointer_kind(intrinsic: StructuralIntrinsic, ty: &VarTypeRef) -> PtrKind {
    match intrinsic {
        StructuralIntrinsic::StrPtr => PtrKind::Str,
        StructuralIntrinsic::ObjPtr => PtrKind::Obj,
        StructuralIntrinsic::VarPtr => match ty {
            VarTypeRef::Builtin(BuiltinType::String) | VarTypeRef::FixedString(_) => {
                PtrKind::VarString
            }
            VarTypeRef::Variant => PtrKind::VarVariant,
            _ => PtrKind::Var,
        },
        // Not a pointer helper — callers restrict to the three above; default to
        // scalar storage defensively.
        _ => PtrKind::Var,
    }
}

/// Whether a pointer helper addresses `place` in place: variables, array elements,
/// UDT fields and class fields (a default-instance or `WithEvents` slot is read as a
/// value).
fn addressable_place(place: &CorePlace) -> bool {
    match place {
        CorePlace::Local(_) | CorePlace::Global(_) | CorePlace::Field { .. } => true,
        CorePlace::Index { array, .. } => addressable_place(array),
        CorePlace::RecordField { base, .. } => addressable_place(base),
        _ => false,
    }
}

/// Map a published typelib Automation type to the binder's `VarTypeRef`.
/// Scalars drive narrowing `Coerce` nodes for ByVal arguments; generic COM
/// object returns stay `Object`, which remains true late binding unless wire
/// metadata gives a specific interface name.
pub(crate) fn tlb_param_to_vartype(p: &TypeLibParamType) -> VarTypeRef {
    use TypeLibParamType as T;
    match p {
        T::Boolean | T::ByRefBoolean => VarTypeRef::Builtin(BuiltinType::Boolean),
        T::Byte | T::ByRefByte => VarTypeRef::Builtin(BuiltinType::Byte),
        T::Integer | T::ByRefInteger => VarTypeRef::Builtin(BuiltinType::Integer),
        T::Long | T::ByRefLong => VarTypeRef::Builtin(BuiltinType::Long),
        T::LongLong | T::ByRefLongLong => VarTypeRef::Builtin(BuiltinType::LongLong),
        T::LongPtr | T::ByRefLongPtr => VarTypeRef::Builtin(BuiltinType::LongPtr),
        T::Single | T::ByRefSingle => VarTypeRef::Builtin(BuiltinType::Single),
        T::Double | T::ByRefDouble => VarTypeRef::Builtin(BuiltinType::Double),
        T::Currency | T::ByRefCurrency => VarTypeRef::Builtin(BuiltinType::Currency),
        T::Date | T::ByRefDate => VarTypeRef::Builtin(BuiltinType::Date),
        T::String | T::ByRefString => VarTypeRef::Builtin(BuiltinType::String),
        T::Object | T::ByRefObject => VarTypeRef::Object("Object".to_string()),
        _ => VarTypeRef::Variant,
    }
}

/// The type a type-library member's call gives: its returned interface, else
/// its Automation type.
pub fn com_member_return_type(member: &TypeLibMemberMetadata) -> VarTypeRef {
    if let Some(TypeLibWireType::InterfacePointer { name }) = &member.return_wire_type
        && !name.is_empty()
    {
        return VarTypeRef::Object(name.clone());
    }
    member
        .return_type
        .as_ref()
        .map(tlb_param_to_vartype)
        .unwrap_or(VarTypeRef::Variant)
}

fn visible_com_param_indices(member: &TypeLibMemberMetadata) -> Vec<usize> {
    (0..member.parameter_types.len())
        .filter(|&i| !com_param_is_lcid(member, i))
        .collect()
}

fn com_member_paramarray_index(member: &TypeLibMemberMetadata) -> Option<usize> {
    member
        .parameter_optional_defaults
        .len()
        .checked_sub(1)
        .filter(|&index| {
            matches!(
                member.parameter_optional_defaults.get(index),
                Some(OptionalParamDefault::ParamArray)
            )
        })
}

fn com_param_is_lcid(member: &TypeLibMemberMetadata, index: usize) -> bool {
    member.parameter_optional_defaults.len() == member.parameter_types.len()
        && matches!(
            member.parameter_optional_defaults.get(index),
            Some(OptionalParamDefault::Lcid)
        )
}

fn com_param_is_optional(member: &TypeLibMemberMetadata, index: usize) -> bool {
    if member
        .parameter_optional
        .get(index)
        .copied()
        .unwrap_or(false)
    {
        return true;
    }
    if member.parameter_optional_defaults.len() != member.parameter_types.len() {
        return false;
    }
    matches!(
        member.parameter_optional_defaults.get(index),
        Some(
            OptionalParamDefault::HasDefault(_)
                | OptionalParamDefault::OptionalVariant
                | OptionalParamDefault::OptionalNoDefault
                | OptionalParamDefault::ParamArray
        )
    )
}

fn com_param_display_name(member: &TypeLibMemberMetadata, index: usize) -> String {
    member
        .parameter_names
        .get(index)
        .filter(|name| !name.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("arg{}", index + 1))
}

/// The `ErrField` (and its type) for an `Err.<member>` read.
pub(crate) fn err_field(member: &str) -> Option<(ErrField, VarTypeRef)> {
    match fold_identifier(member).as_str() {
        "number" => Some((ErrField::Number, builtin(BuiltinType::Long))),
        "description" => Some((ErrField::Description, builtin(BuiltinType::String))),
        "source" => Some((ErrField::Source, builtin(BuiltinType::String))),
        "helpfile" => Some((ErrField::HelpFile, builtin(BuiltinType::String))),
        "helpcontext" => Some((ErrField::HelpContext, builtin(BuiltinType::Long))),
        "lastdllerror" => Some((ErrField::LastDllError, builtin(BuiltinType::Long))),
        _ => None,
    }
}

/// The names of a qualifier chain (`Project.Module`), as the slices of the
/// syntax tree's text they are (so an analysis can trace each to its token).
fn collect_qualified_member_parts<'n>(node: SyntaxNode<'n>, out: &mut Vec<&'n str>) -> Option<()> {
    match node.kind() {
        SyntaxKind::IdentExpr => {
            out.push(node.ident_name_token()?.text);
            Some(())
        }
        SyntaxKind::MemberExpr if !node.member_has_leading_dot() => {
            collect_qualified_member_parts(node.member_receiver()?, out)?;
            out.push(node.member_name_token()?.text);
            Some(())
        }
        _ => None,
    }
}

fn missing_project_property_accessor(member: &str, kind: ProjectMemberKind) -> BindError {
    let accessor = match kind {
        ProjectMemberKind::PropertyGet => "Property Get",
        ProjectMemberKind::PropertyLet => "Property Let",
        ProjectMemberKind::PropertySet => "Property Set",
        ProjectMemberKind::Method => "method",
    };
    BindError::InvalidAssignment(format!("property `{member}` has no {accessor} accessor"))
}

/// The value a COM property takes from `obj.Member = value`: an object itself where the property's
/// value parameter is a Variant, else its default member's value.
pub(crate) fn com_put_value(
    member: &calcvba_com::TypeLibMemberMetadata,
    value: &CoreValue,
    passed: &CoreValue,
) -> CoreValue {
    match member.parameter_types.last() {
        Some(calcvba_com::TypeLibParamType::Variant) => passed.clone(),
        _ => value.clone(),
    }
}
