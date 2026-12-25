//! The l-value binder: `bind_place` classifies an assignable expression into a
//! `CorePlace` (local/global slot, array element, …) and reports its type.

use calcvba_bundle::AssignmentIntent;
use calcvba_bundle::coreir::{CoreLocal, CorePlace, CoreStmt, CoreValue, LocalId};
use calcvba_symbol::binding::DispatchRoute;
use calcvba_symbol::signature::{BuiltinType, VarTypeRef};
use calcvba_syntax::{SyntaxKind, SyntaxNode};

use crate::ProcLower;
use crate::error::BindError;

impl<'a> ProcLower<'a> {
    /// Whether `place` is a variable of a scalar type, which takes no subscript (the VBE's
    /// "Expected array"). A function's own name is not one: `F(n - 1)` calls it.
    fn is_scalar_variable(&self, place: &CorePlace, ty: &VarTypeRef) -> bool {
        let variable = match place {
            CorePlace::Local(local) => Some(*local) != self.info.return_local,
            CorePlace::Global(_) => true,
            _ => false,
        };
        variable && matches!(ty, VarTypeRef::Builtin(_))
    }

    pub(crate) fn bind_place(
        &mut self,
        node: SyntaxNode<'_>,
    ) -> Result<(CorePlace, VarTypeRef), BindError> {
        self.g.sites.clear();
        self.bind_place_node(node)
            .inspect_err(|error| self.g.sites.note_node(node, error))
    }

    /// The variable an argument names. In a function, its own name with arguments is a call of
    /// it (`Append text, ToJson(item)` in `ToJson`), so that is not an element of its result.
    pub(crate) fn bind_argument_place(
        &mut self,
        node: SyntaxNode<'_>,
    ) -> Result<(CorePlace, VarTypeRef), BindError> {
        let mut base = node;
        while base.kind() == SyntaxKind::IndexExpr
            && let Some(inner) = base.index_base()
        {
            base = inner;
        }
        if node.kind() == SyntaxKind::IndexExpr
            && base.kind() == SyntaxKind::IdentExpr
            && let Some(name) = base.ident_name_token()
            && self.return_target(name.text).is_some()
        {
            return Err(BindError::VariableRequired);
        }
        self.bind_place(node)
    }

    fn bind_place_node(
        &mut self,
        node: SyntaxNode<'_>,
    ) -> Result<(CorePlace, VarTypeRef), BindError> {
        match node.kind() {
            SyntaxKind::IdentExpr => {
                let tok = node
                    .ident_name_token()
                    .ok_or_else(|| BindError::Malformed("place identifier".into()))?;
                let name = tok.text;
                // `Me` is a value, never a variable: passed ByRef it is a copy of the
                // reference (and without Option Explicit it must not become a local).
                if node.ident_is_me() {
                    return Err(BindError::InvalidAssignment(
                        "Invalid use of Me keyword".into(),
                    ));
                }
                if let Some(rl) = self.return_target(name) {
                    return Ok((CorePlace::Local(rl), self.info.return_type.clone()));
                }
                let binding = match self.resolve(name) {
                    Some(binding) => binding,
                    None => {
                        if let Some(bound) = self.bind_predeclared_instance(name)?
                            && let Some(place) = bound.place
                        {
                            return Ok((place, bound.ty));
                        }
                        return self.implicit_local(name);
                    }
                };
                match binding.symbol.and_then(|s| self.place_for_symbol(s)) {
                    Some(place_ty) => Ok(place_ty),
                    None => {
                        if let Some(bound) = self.bind_predeclared_instance(name)?
                            && let Some(place) = bound.place
                        {
                            return Ok((place, bound.ty));
                        }
                        if self.binding_is_module(&binding) {
                            return Err(self.module_as_value_error(name));
                        }
                        Err(BindError::InvalidAssignment(format!(
                            "`{name}` is not an assignable variable"
                        )))
                    }
                }
            }
            SyntaxKind::IndexExpr => {
                let base = node
                    .index_base()
                    .ok_or_else(|| BindError::Malformed("index base".into()))?;
                let (base_place, base_ty) = self.bind_place(base)?;
                // `arr()` with an empty index list names the whole array (`SumArr la()`).
                if node
                    .index_arg_list()
                    .is_none_or(|a| a.arg_items().is_empty())
                    && matches!(
                        base_ty,
                        VarTypeRef::Array(_) | VarTypeRef::FixedArray { .. }
                    )
                {
                    return Ok((base_place, base_ty));
                }
                let base_is_record_field = matches!(base_place, CorePlace::RecordField { .. });
                // Track the array's element type so a nested UDT-array element
                // (`o.Lines(i).Text`) can resolve its sub-fields; a non-array
                // base (e.g. a default-member index) stays Variant.
                let elem_ty = match base_ty {
                    VarTypeRef::Array(inner) => self.g.resolve_udt_type(*inner),
                    VarTypeRef::FixedArray { element, .. } => self.g.resolve_udt_type(*element),
                    // A Variant field holds whatever array it is given (`d.items(i) = v`).
                    VarTypeRef::Variant => VarTypeRef::Variant,
                    _ if base_is_record_field || self.is_scalar_variable(&base_place, &base_ty) => {
                        return Err(BindError::ExpectedArray {
                            name: base.text().trim().to_string(),
                        });
                    }
                    _ => VarTypeRef::Variant,
                };
                let indices = self.bind_index_values(node)?;
                let place = CorePlace::Index {
                    array: Box::new(base_place),
                    indices,
                };
                Ok((place, elem_ty))
            }
            SyntaxKind::ParenExpr => {
                let inner = node
                    .paren_inner()
                    .ok_or_else(|| BindError::Malformed("empty () place".into()))?;
                self.bind_place(inner)
            }
            SyntaxKind::MemberExpr => {
                // A field of a UDT value (`p.X`) is a fixed-index element of the record.
                if let Some(place) = self.udt_field_place(node)? {
                    return Ok(place);
                }
                let member = node
                    .member_name_token()
                    .ok_or_else(|| BindError::Malformed("member target without name".into()))?
                    .text;
                if let Some(binding) = self.qualified_namespace_member_binding(node, member) {
                    match binding.symbol.and_then(|s| self.place_for_symbol(s)) {
                        Some(place_ty) => return Ok(place_ty),
                        None => {
                            return Err(BindError::InvalidAssignment(format!(
                                "`{}` is not an assignable variable",
                                node.text().trim()
                            )));
                        }
                    }
                }
                let recv = self.member_receiver_bound(node)?;
                let binding = self
                    .resolve_member(&recv.ty, member, None)
                    .ok_or_else(|| self.unresolved(member, "member assignment target"))?;
                match &binding.route {
                    // A field / WithEvents field is an assignable place. (A property
                    // target is handled as a setter call upstream in `bind_assign`.)
                    DispatchRoute::Value => {
                        let sym = binding
                            .symbol
                            .ok_or_else(|| self.unresolved(member, "member field"))?;
                        self.member_place(recv.value, sym)
                    }
                    other => Err(BindError::InvalidAssignment(format!(
                        "`.{member}` is not an assignable field ({other:?})"
                    ))),
                }
            }
            other => Err(BindError::InvalidAssignment(format!(
                "{other:?} is not an l-value"
            ))),
        }
    }

    /// If `node` is `<udt>.<field>` (a member access on a UDT value), the field place:
    /// a fixed-index element of the record (a `SafeArray`), with the field's type.
    /// `None` when the receiver is not a UDT place (the caller falls back to object /
    /// property member resolution).
    pub(crate) fn udt_field_place(
        &mut self,
        node: SyntaxNode<'_>,
    ) -> Result<Option<(CorePlace, VarTypeRef)>, BindError> {
        let Some(member) = node.member_name_token().map(|t| t.text) else {
            return Ok(None);
        };
        // The receiver place + UDT type: an explicit `recv.field`, or — for a
        // leading-dot `.field` inside `With <udt>` — the active With receiver
        // (whose `place`/`ty` were captured when the `With` object was bound).
        let Some((base_place, udt)) = self.udt_receiver_place(node)? else {
            return Ok(None);
        };
        let Some((index, field_ty)) = self.udt_field_of(&udt, member) else {
            return Ok(None);
        };
        let place = CorePlace::RecordField {
            base: Box::new(base_place),
            index,
        };
        Ok(Some((place, self.g.resolve_udt_type(field_ty))))
    }

    /// The receiver place + folded UDT name for a `MemberExpr` whose receiver is a
    /// UDT value: an explicit `recv.field` (binds `recv` as a place) or a leading-dot
    /// `.field` inside a `With <udt-value>` block (reuses the active `With` receiver's
    /// captured place). `None` when the receiver is absent or not a UDT place.
    fn udt_receiver_place(
        &mut self,
        node: SyntaxNode<'_>,
    ) -> Result<Option<(CorePlace, String)>, BindError> {
        if node.member_has_leading_dot() {
            let Some(recv) = self.with_stack.last() else {
                return Ok(None);
            };
            return match (&recv.ty, &recv.place) {
                (VarTypeRef::Udt(udt), Some(place)) => Ok(Some((place.clone(), udt.clone()))),
                _ => Ok(None),
            };
        }
        let Some(recv_node) = node.member_receiver() else {
            return Ok(None);
        };
        match self.bind_place(recv_node) {
            Ok((place, VarTypeRef::Udt(udt))) => Ok(Some((place, udt))),
            _ => Ok(None),
        }
    }

    /// Bind the index expressions of an `IndexExpr` to a list of values.
    pub(crate) fn bind_index_values(
        &mut self,
        index_node: SyntaxNode<'_>,
    ) -> Result<Vec<CoreValue>, BindError> {
        let arglist = index_node
            .index_arg_list()
            .ok_or_else(|| BindError::Malformed("index without arguments".into()))?;
        self.bind_positional_values(arglist)
    }

    /// Bind each positional argument of an `ArgList` to a value (used for array
    /// indices, `Array(...)` items, etc.). Omitted/named slots become an error.
    /// `place` with every non-constant subscript evaluated once, up front: each is stored in
    /// a hidden local by a statement appended to `prelude`, and the place reads that local
    /// (`With pts(i)` names the element `i` selects on entry, whatever `i` becomes later).
    pub(crate) fn snapshot_place_indices(
        &mut self,
        place: CorePlace,
        prelude: &mut Vec<CoreStmt>,
    ) -> CorePlace {
        match place {
            CorePlace::Index { array, indices } => {
                let array = Box::new(self.snapshot_place_indices(*array, prelude));
                let indices = indices
                    .into_iter()
                    .map(|index| {
                        if matches!(index, CoreValue::Const(_)) {
                            return index;
                        }
                        let local = LocalId(self.info.param_count + self.locals.len());
                        // An array subscript is a Long.
                        let long = VarTypeRef::Builtin(BuiltinType::Long);
                        self.locals.push(CoreLocal {
                            name: format!("With Index {}", local.0),
                            ty: long.clone(),
                            array_element: None,
                        });
                        prelude.push(CoreStmt::Assign {
                            place: CorePlace::Local(local),
                            value: self.g.coerce_store(index, &long),
                            intent: AssignmentIntent::Let,
                            target_kind: crate::types::assignment_target_kind(&long),
                            target_name: String::new(),
                            target_type_name: crate::types::type_name(&long),
                        });
                        CoreValue::Load(CorePlace::Local(local))
                    })
                    .collect();
                CorePlace::Index { array, indices }
            }
            CorePlace::RecordField { base, index } => CorePlace::RecordField {
                base: Box::new(self.snapshot_place_indices(*base, prelude)),
                index,
            },
            other => other,
        }
    }

    pub(crate) fn bind_positional_values(
        &mut self,
        arglist: SyntaxNode<'_>,
    ) -> Result<Vec<CoreValue>, BindError> {
        let mut values = Vec::new();
        for item in arglist.arg_items() {
            match item {
                calcvba_syntax::red::ArgItem::Positional(expr, _) => {
                    values.push(self.bind_expr(expr)?.value)
                }
                calcvba_syntax::red::ArgItem::Named { value, .. } => {
                    values.push(self.bind_expr(value)?.value)
                }
                calcvba_syntax::red::ArgItem::Omitted => {
                    return Err(BindError::Malformed("omitted index/element".into()));
                }
            }
        }
        Ok(values)
    }
}
