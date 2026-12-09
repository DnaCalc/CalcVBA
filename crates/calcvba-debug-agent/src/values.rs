//! Display text for stored values, as the VBE's Locals window shows them (RUN-ON-WINDOWS Q6).
//! Reads only what the cell holds: no default member runs and no `As New` object is created.

use calcvba_ir::{CalcProgram, CalcTy, ObjClass};
use calcvba_runtime::{ObjectRefExt, VarType, Variant};

/// The declared type of a variable, as VBA spells it.
pub fn declared_type_name(program: &CalcProgram, ty: &CalcTy) -> String {
    match ty {
        CalcTy::Bool => "Boolean".into(),
        CalcTy::Byte => "Byte".into(),
        CalcTy::Integer => "Integer".into(),
        CalcTy::Long => "Long".into(),
        CalcTy::LongLong => "LongLong".into(),
        CalcTy::Single => "Single".into(),
        CalcTy::Double => "Double".into(),
        CalcTy::Currency => "Currency".into(),
        CalcTy::Date => "Date".into(),
        CalcTy::Decimal => "Decimal".into(),
        CalcTy::Str => "String".into(),
        CalcTy::FixedStr(length) => format!("String * {length}"),
        CalcTy::Object(ObjClass::Class(id)) => program
            .classes
            .get(id.0)
            .map_or_else(|| "Object".into(), |class| class.name.clone()),
        CalcTy::Object(_) => "Object".into(),
        CalcTy::Record(id) => program
            .record_names
            .get(id.0)
            .cloned()
            .unwrap_or_else(|| "UDT".into()),
        CalcTy::Array(element, _) => format!("{}()", declared_type_name(program, element)),
        CalcTy::ProcRef => "LongPtr".into(),
        CalcTy::Variant => "Variant".into(),
    }
}

fn runtime_type_name(value: &Variant) -> &'static str {
    match value.vtype() {
        VarType::Empty => "Empty",
        VarType::Null => "Null",
        VarType::Integer => "Integer",
        VarType::Long | VarType::Int => "Long",
        VarType::Single => "Single",
        VarType::Double => "Double",
        VarType::Currency => "Currency",
        VarType::Date => "Date",
        VarType::String => "String",
        VarType::Object => "Object",
        VarType::Error => "Error",
        VarType::Boolean => "Boolean",
        VarType::Decimal => "Decimal",
        VarType::Byte => "Byte",
        VarType::LongLong => "LongLong",
        _ => "Variant",
    }
}

fn bounds_text(value: &Variant) -> String {
    match value.safearray_bounds_len() {
        Some((bounds, _)) if !bounds.is_empty() => {
            let dims: Vec<String> = bounds
                .iter()
                .map(|bound| {
                    let upper = i64::from(bound.lower) + i64::from(bound.count) - 1;
                    format!("{} to {upper}", bound.lower)
                })
                .collect();
            format!("({})", dims.join(", "))
        }
        _ => "()".into(),
    }
}

/// The value text and the type text of a stored cell, as the VBE's Locals window shows them
/// (RUN-ON-WINDOWS Q6b-c). `declared` is the variable's declared type ("" for an evaluated
/// value); a Variant shows the type it holds as `Variant/Long`. `class` is the class of the
/// object the cell holds: a set object variable's type is `Declared/Class`.
pub fn describe(value: &Variant, declared: &str, class: Option<&str>) -> (String, String) {
    if value.vtype() == VarType::ByRef {
        // Cloning a ByRef cell copies its target.
        return describe(&value.clone(), declared, class);
    }
    if value.holds_array() {
        let element = declared
            .strip_suffix("()")
            .filter(|element| !element.is_empty())
            .unwrap_or("Variant");
        let text = format!("{element}{}", bounds_text(value));
        return (text.clone(), text);
    }
    let text = match value.vtype() {
        VarType::Empty => "Empty".to_string(),
        VarType::String => {
            let text = calcvba_runtime::print_display_text(value);
            format!("\"{}\"", text.replace('"', "\"\""))
        }
        VarType::Date => format!("#{}#", calcvba_runtime::print_display_text(value)),
        // A set object shows no value, only its type.
        VarType::Object
            if value
                .as_object_ref()
                .is_none_or(|object| object.is_nothing_placeholder()) =>
        {
            "Nothing".to_string()
        }
        VarType::Object => String::new(),
        _ => calcvba_runtime::print_display_text(value),
    };
    let type_name = if declared.is_empty() {
        match class {
            Some(class) if value.vtype() == VarType::Object => format!("{class}/{class}"),
            _ => runtime_type_name(value).to_string(),
        }
    } else if declared == "Variant" {
        format!("Variant/{}", runtime_type_name(value))
    } else {
        match class {
            Some(class) if value.vtype() == VarType::Object => format!("{declared}/{class}"),
            _ => declared.to_string(),
        }
    };
    (text, type_name)
}
