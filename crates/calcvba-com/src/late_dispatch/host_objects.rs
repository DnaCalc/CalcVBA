//! A host object called as an outside COM object is called: through its `IDispatch`.
use super::{Enumerator, invoke};
use calcvba_host_api::{
    HostObject, TypedContext, TypedFault, Value,
    object::{
        DynamicArgument, DynamicMemberCall, DynamicMemberKind as Kind, EarlyMemberCall,
        HostEnumerator, HostObjectServices,
    },
};
use calcvba_runtime::Variant;
use std::{cell::RefCell, rc::Rc};

/// A cell with a value: `Value`, its default member; `Offset(Row, Column)`; `Swap` of two
/// references; `Fail`; member 42 by its number; and three items.
struct Cell(RefCell<Variant>);
impl HostObjectServices for Cell {
    fn has_member(&self, name: &str) -> bool {
        ["Value", "Offset", "Swap", "Fail"]
            .iter()
            .any(|own| own.eq_ignore_ascii_case(name))
    }
    fn invoke_dynamic(
        &self,
        call: &DynamicMemberCall,
        values: &mut [Variant],
        context: &mut TypedContext,
    ) -> Result<Variant, TypedFault> {
        context.step().map_err(super::fault)?;
        let name = call.name.as_deref().unwrap_or("Value").to_lowercase();
        match (name.as_str(), call.kind) {
            ("value", Kind::Get | Kind::Method) => Ok(self.0.borrow().clone()),
            ("value", Kind::Let) => {
                self.0.replace(values[0].clone());
                Ok(Variant::empty())
            }
            ("offset", _) => {
                let part = |at: usize| {
                    let named = |argument: &DynamicArgument| {
                        argument.name.as_deref().map(str::to_lowercase)
                            == Some(["row", "column"][at].into())
                    };
                    let place = call.arguments.iter().position(named).unwrap_or(at);
                    values[place].as_i32().unwrap()
                };
                Ok(Variant::from_i32(part(0) * 100 + part(1)))
            }
            ("swap", _) => {
                assert!(call.arguments.iter().all(|argument| argument.by_ref));
                if call.arguments[1].alias == 0 {
                    return Ok(Variant::from_string("one"));
                }
                values.swap(0, 1);
                Ok(Variant::from_string("two"))
            }
            _ => Err(TypedFault {
                number: 1004,
                description: "No such cell".into(),
                source: Some("Host".into()),
                help_file: None,
                help_context: None,
            }),
        }
    }
    fn invoke_early(
        &self,
        call: &EarlyMemberCall<'_>,
        _: &mut [Variant],
        _: &mut TypedContext,
    ) -> Result<Variant, TypedFault> {
        assert_eq!(call.member_id, 42);
        Ok(Variant::from_i32(42))
    }
    fn enumerator(&self, _: &mut TypedContext) -> Result<HostEnumerator, i32> {
        let mut items = (1..=3).map(Value::Long);
        Ok(HostEnumerator::new(move |_| Ok(items.next())))
    }
}
fn cell(value: Variant) -> (HostObject, Rc<Cell>) {
    let cell = Rc::new(Cell(RefCell::new(value)));
    // SAFETY: no slots, so none of a wrong payload.
    let object = unsafe {
        HostObject::new_with_services(
            [7; 16],
            Vec::new(),
            cell.clone(),
            Rc::as_ptr(&cell).cast(),
            cell.clone(),
        )
    };
    (object, cell)
}
fn context() -> TypedContext {
    TypedContext {
        remaining_blocks: 1000,
    }
}

#[test]
fn an_outside_caller_reaches_every_kind_of_member_of_a_host_object() {
    let (object, own) = cell(Variant::from_f64(3.5));
    let native = object.object_ref();
    let mut context = context();
    let mut call = |name: Option<&str>, kind, names: &[Option<&str>], values: &mut [Variant]| {
        let arguments = names
            .iter()
            .enumerate()
            .map(|(alias, name)| DynamicArgument {
                name: name.map(str::to_owned),
                by_ref: name.is_none() && values[alias].as_bstr().is_some(),
                alias,
            })
            .collect();
        let call = DynamicMemberCall {
            name: name.map(str::to_owned),
            kind,
            arguments,
        };
        // SAFETY: a live object of this thread.
        unsafe { invoke(&native, &call, values, &mut context) }
    };
    assert_eq!(
        call(None, Kind::Get, &[], &mut []).unwrap().as_f64(),
        Some(3.5)
    );
    assert_eq!(
        call(Some("VALUE"), Kind::Get, &[], &mut [])
            .unwrap()
            .as_f64(),
        Some(3.5)
    );
    call(None, Kind::Let, &[None], &mut [Variant::from_i32(8)]).unwrap();
    assert_eq!(own.0.borrow().as_i32(), Some(8));

    let mut pair = [Variant::from_i32(2), Variant::from_i32(5)];
    let offset = call(Some("Offset"), Kind::Get, &[None, None], &mut pair).unwrap();
    assert_eq!(offset.as_i32(), Some(205));
    let names = [Some("Column"), Some("Row")];
    let offset = call(Some("Offset"), Kind::Method, &names, &mut pair).unwrap();
    assert_eq!(offset.as_i32(), Some(502));

    let mut texts = [Variant::from_string("a"), Variant::from_string("b")];
    let swapped = call(Some("Swap"), Kind::Method, &[None, None], &mut texts).unwrap();
    assert_eq!(swapped.as_bstr().unwrap().to_string(), "two");
    assert_eq!(texts[0].as_bstr().unwrap().to_string(), "b");
    assert_eq!(texts[1].as_bstr().unwrap().to_string(), "a");

    let failure = call(Some("Fail"), Kind::Method, &[], &mut []).unwrap_err();
    assert_eq!(
        (failure.number, failure.description.as_str()),
        (1004, "No such cell")
    );
    assert_eq!(failure.source.as_deref(), Some("Host"));
    assert_eq!(
        call(Some("Absent"), Kind::Get, &[], &mut [])
            .unwrap_err()
            .number,
        438
    );
}

#[test]
fn an_outside_caller_walks_the_items_of_a_host_object() {
    let (object, _) = cell(Variant::empty());
    let native = object.object_ref();
    drop(object);
    let mut context = context();
    // SAFETY: a live object of this thread.
    let mut items = unsafe { Enumerator::of(&native, &mut context) }.unwrap();
    drop(native);
    for expected in [Some(1), Some(2), Some(3), None] {
        let item = items.next_item(&mut context).unwrap();
        assert_eq!(item.and_then(|item| item.as_i32()), expected);
    }
}

#[test]
fn a_host_object_goes_to_an_outside_object_and_comes_back_the_same() {
    let (keeper, kept) = cell(Variant::empty());
    let (object, _) = cell(Variant::from_i32(1));
    let mut context = context();
    let mut call = |kind, values: &mut [Variant]| {
        let call = DynamicMemberCall {
            name: None,
            kind,
            arguments: (0..values.len())
                .map(|alias| DynamicArgument {
                    name: None,
                    by_ref: false,
                    alias,
                })
                .collect(),
        };
        // SAFETY: a live object of this thread.
        unsafe { invoke(&keeper.object_ref(), &call, values, &mut context) }
    };
    call(
        Kind::Let,
        &mut [Variant::from_object_ref(object.object_ref())],
    )
    .unwrap();
    let back = call(Kind::Get, &mut []).unwrap().as_object_ref().unwrap();
    assert!(
        HostObject::from_object_ref(&back)
            .unwrap()
            .same_identity(&object)
    );
    kept.0.replace(Variant::empty());
}
