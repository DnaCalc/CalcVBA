//! Generated VBA that calls every procedure of a project with chosen arguments.
//!
//! A driver is appended to the module of the procedure it calls, so it reaches private ones, and
//! keeps the arguments and the result in module-level storage, which the comparison reads. A
//! class or document module's driver is called by a second one in the added module `CvParity`.

use std::collections::{BTreeMap, BTreeSet};

use calcvba_symbol::manifest::{ModuleKind, ModuleUnit, SymbolProjectManifest};

pub const LAUNCHER: &str = "CvParity";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Sub,
    Function,
    Get,
    Let,
    Set,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub optional: bool,
    pub param_array: bool,
    pub array: bool,
    /// Declared type, lower case; empty when the declaration names none.
    pub ty: String,
}

#[derive(Clone, Debug)]
pub struct Procedure {
    pub kind: Kind,
    pub name: String,
    pub params: Vec<Param>,
    pub result: String,
    /// First and last source line of the procedure, and the last line of its declaration.
    pub first: usize,
    pub declared: usize,
    pub last: usize,
}

/// `text` without its comment.
fn code(text: &str) -> &str {
    let mut quoted = false;
    for (at, character) in text.char_indices() {
        match character {
            '"' => quoted = !quoted,
            '\'' if !quoted => return &text[..at],
            _ => {}
        }
    }
    text
}

fn word<'a>(text: &mut &'a str) -> &'a str {
    let trimmed = text.trim_start();
    let end = trimmed
        .find(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | '=' | ':'))
        .unwrap_or(trimmed.len());
    let (word, rest) = trimmed.split_at(end);
    *text = rest;
    word
}

fn eat(text: &mut &str, expected: &str) -> bool {
    let mut rest = *text;
    if word(&mut rest).eq_ignore_ascii_case(expected) {
        *text = rest;
        true
    } else {
        false
    }
}

fn suffix_type(name: &str) -> Option<&'static str> {
    Some(match name.chars().last()? {
        '%' => "integer",
        '&' => "long",
        '^' => "longlong",
        '!' => "single",
        '#' => "double",
        '@' => "currency",
        '$' => "string",
        _ => return None,
    })
}

/// Split `text` at the commas outside parentheses and strings.
pub fn split_list(text: &str) -> Vec<&str> {
    let (mut depth, mut quoted, mut start) = (0, false, 0);
    let mut parts = Vec::new();
    for (at, character) in text.char_indices() {
        match character {
            '"' => quoted = !quoted,
            '(' | '{' if !quoted => depth += 1,
            ')' | '}' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                parts.push(text[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    let last = text[start..].trim();
    if !(parts.is_empty() && last.is_empty()) {
        parts.push(last);
    }
    parts
}

fn parameter(text: &str) -> Param {
    let mut rest = text;
    let mut param = Param {
        optional: false,
        param_array: false,
        array: false,
        ty: String::new(),
    };
    loop {
        if eat(&mut rest, "Optional") {
            param.optional = true;
        } else if eat(&mut rest, "ParamArray") {
            param.param_array = true;
        } else if !(eat(&mut rest, "ByVal") || eat(&mut rest, "ByRef")) {
            break;
        }
    }
    let name = word(&mut rest);
    param.ty = suffix_type(name).unwrap_or_default().to_owned();
    rest = rest.trim_start();
    if let Some(after) = rest.strip_prefix('(') {
        param.array = true;
        rest = after.trim_start().strip_prefix(')').unwrap_or(after);
    }
    if eat(&mut rest, "As") {
        eat(&mut rest, "New");
        param.ty = word(&mut rest).to_ascii_lowercase();
    }
    param
}

/// The procedure a declaration line starts: its kind, name, parameters and result type.
fn declaration(line: &str) -> Option<(Kind, String, Vec<Param>, String)> {
    let mut rest = code(line);
    while ["Public", "Private", "Friend", "Global", "Static"]
        .iter()
        .any(|modifier| eat(&mut rest, modifier))
    {}
    let kind = if eat(&mut rest, "Sub") {
        Kind::Sub
    } else if eat(&mut rest, "Function") {
        Kind::Function
    } else if eat(&mut rest, "Property") {
        if eat(&mut rest, "Get") {
            Kind::Get
        } else if eat(&mut rest, "Let") {
            Kind::Let
        } else if eat(&mut rest, "Set") {
            Kind::Set
        } else {
            return None;
        }
    } else {
        return None;
    };
    let name = word(&mut rest);
    let mut result = suffix_type(name).unwrap_or_default().to_owned();
    let name = name.trim_end_matches(['%', '&', '^', '!', '#', '@', '$']);
    if name.is_empty() {
        return None;
    }
    let mut params = Vec::new();
    rest = rest.trim_start();
    if rest.starts_with('(') {
        let mut depth = 0;
        let mut quoted = false;
        let end = rest.char_indices().find_map(|(at, character)| {
            match character {
                '"' => quoted = !quoted,
                '(' if !quoted => depth += 1,
                ')' if !quoted => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(at);
                    }
                }
                _ => {}
            }
            None
        })?;
        params = split_list(&rest[1..end])
            .into_iter()
            .map(parameter)
            .collect();
        rest = &rest[end + 1..];
    }
    if eat(&mut rest, "As") {
        result = word(&mut rest).to_ascii_lowercase();
        if rest.trim_start().starts_with('(') {
            result.push_str("()");
        }
    }
    Some((kind, name.to_owned(), params, result))
}

/// The logical line that starts at `first`, and its last physical line.
fn logical_line(lines: &[&str], first: usize) -> (String, usize) {
    let mut text = lines[first].trim_end().to_owned();
    let mut last = first;
    while (text.ends_with(" _") || text.ends_with("\t_")) && last + 1 < lines.len() {
        text.truncate(text.len() - 1);
        last += 1;
        text.push_str(lines[last].trim_end());
    }
    (text, last)
}

pub fn procedures(source: &str) -> Vec<Procedure> {
    let lines: Vec<&str> = source.lines().collect();
    let mut found: Vec<Procedure> = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let (text, declared) = logical_line(&lines, at);
        let Some((kind, name, params, result)) = declaration(&text) else {
            at = declared + 1;
            continue;
        };
        let mut last = declared;
        while last < lines.len() {
            let mut rest = if last == declared {
                // `Sub A(): End Sub`
                text.rsplit(':').next().unwrap_or_default()
            } else {
                lines[last]
            };
            if eat(&mut rest, "End")
                && ["Sub", "Function", "Property"]
                    .iter()
                    .any(|end| eat(&mut rest, end))
            {
                break;
            }
            last += 1;
        }
        let last = last.min(lines.len() - 1);
        found.push(Procedure {
            kind,
            name,
            params,
            result,
            first: at,
            declared,
            last,
        });
        at = last + 1;
    }
    found
}

/// Type names a project declares.
#[derive(Default)]
struct Types {
    records: BTreeSet<String>,
    enums: BTreeSet<String>,
    classes: BTreeMap<String, ModuleKind>,
}

fn declared_types(manifest: &SymbolProjectManifest) -> Types {
    let mut types = Types::default();
    for module in &manifest.modules {
        if module.module_kind != ModuleKind::Procedural {
            types
                .classes
                .insert(module.module_name.to_lowercase(), module.module_kind);
        }
        for line in module.source.lines() {
            let mut rest = code(line);
            let _ = eat(&mut rest, "Public") || eat(&mut rest, "Private");
            let names = if eat(&mut rest, "Type") {
                &mut types.records
            } else if eat(&mut rest, "Enum") {
                &mut types.enums
            } else {
                continue;
            };
            let name = word(&mut rest).to_lowercase();
            if !name.is_empty() {
                names.insert(name);
            }
        }
    }
    types
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inputs {
    /// Ordinary small values, in module-level storage; an error leaves the driver.
    Plain,
    /// Zero, empty and omitted, in locals; an error is handled in the driver.
    Empty,
    /// Values past the Integer range and text that is no number.
    Large,
    /// As `Plain`, with an array in each Variant.
    Array,
}

fn scalar(ty: &str, inputs: Inputs, position: usize) -> Option<String> {
    use Inputs::{Array, Empty, Large, Plain};
    let pick = |plain: &str, empty: &str, large: &str| {
        Some(
            match inputs {
                Plain | Array => plain,
                Empty => empty,
                Large => large,
            }
            .to_owned(),
        )
    };
    match ty {
        "byte" => pick("3", "0", "255"),
        "integer" => pick("3", "0", "-32768"),
        "long" => pick("5", "0", "40000"),
        "longlong" | "longptr" => pick("7", "0", "40000"),
        "single" => pick("1.5", "0", "-70000.25"),
        "double" => pick("2.5", "0", "-10000000000.75"),
        "currency" => pick("12.34", "0", "-98765.4321"),
        "date" => pick(
            "DateSerial(2024, 2, 29)",
            "0",
            "DateSerial(1999, 12, 31) + 0.75",
        ),
        "boolean" => pick("True", "False", "True"),
        "string" => pick("\"abc\"", "\"\"", "\"The quick, 12 brown;fox\""),
        "" | "variant" => match inputs {
            Plain => Some([" 4", "\"b2\"", "3.5"][position % 3].trim().to_owned()),
            Empty => Some("Empty".into()),
            Large => Some(["\"12.5 x\"", "40000"][position % 2].to_owned()),
            Array => Some("Array(3, \"b\", 1.5)".into()),
        },
        _ => None,
    }
}

fn is_scalar(ty: &str) -> bool {
    !matches!(ty, "" | "variant") && scalar(ty, Inputs::Plain, 0).is_some()
}

/// Declaration and assignment of one argument variable.
fn argument(
    name: &str,
    param: &Param,
    types: &Types,
    inputs: Inputs,
    position: usize,
) -> (String, String) {
    let ty = param.ty.as_str();
    let shown = if ty.is_empty() { "Variant" } else { ty };
    let bare = ty.rsplit('.').next().unwrap_or(ty);
    if param.array {
        let declared = format!("{name}() As {shown}");
        if inputs == Inputs::Empty {
            return (declared, String::new());
        }
        let mut fill = format!("ReDim {name}(1 To 3)\n");
        for index in 1..=3 {
            if let Some(value) = scalar(ty, inputs, position + index) {
                fill.push_str(&format!("{name}({index}) = {value}\n"));
            }
        }
        return (declared, fill);
    }
    let declared = format!("{name} As {shown}");
    if let Some(value) = scalar(ty, inputs, position) {
        return (declared, format!("{name} = {value}\n"));
    }
    if inputs == Inputs::Empty {
        return (declared, String::new());
    }
    let object = match bare {
        "object" | "collection" => "New Collection".to_owned(),
        "range" => "Application.Range(\"B2:C4\")".into(),
        "worksheet" => "Application.Worksheets(1)".into(),
        "workbook" => "Application.ActiveWorkbook".into(),
        "application" => "Application".into(),
        "dictionary" => "CreateObject(\"Scripting.Dictionary\")".into(),
        _ => match types.classes.get(bare) {
            Some(ModuleKind::Class) => format!("New {ty}"),
            Some(_) => ty.to_owned(),
            None => return (declared, String::new()),
        },
    };
    (declared, format!("Set {name} = {object}\n"))
}

/// What to store a result in, and the assignment of `call` to it.
fn result(name: &str, ty: &str, types: &Types, call: &str) -> (String, String) {
    let bare = ty.rsplit('.').next().unwrap_or(ty);
    if types.records.contains(bare) {
        return (format!("{name} As {ty}"), format!("{name} = {call}\n"));
    }
    let object = types.classes.contains_key(bare)
        || matches!(
            bare,
            "object" | "collection" | "dictionary" | "range" | "worksheet" | "workbook"
        );
    if object {
        (
            format!("{name} As Object"),
            format!("Set {name} = {call}\n"),
        )
    } else if matches!(bare, "" | "variant") {
        // The result may be an object: an array keeps either.
        (
            format!("{name} As Variant"),
            format!("{name} = Array({call})\n"),
        )
    } else {
        (format!("{name} As Variant"), format!("{name} = {call}\n"))
    }
}

/// One generated run: the driver to start and the procedure it is about.
#[derive(Clone, Debug)]
pub struct Driver {
    pub id: usize,
    pub procedure: String,
    pub inputs: usize,
    /// The procedure started by the run, `Module.Procedure`.
    pub entry: String,
}

struct Text {
    declarations: String,
    body: String,
}

/// `access` is the driver's: a Public one in a class would be a member that classes
/// implementing it lack.
fn driver_text(
    id: usize,
    procedure: &Procedure,
    types: &Types,
    inputs: Inputs,
    access: &str,
) -> Text {
    let mut declarations = String::new();
    let mut locals = String::new();
    let mut setup = String::new();
    let mut keep = String::new();
    let mut names = Vec::new();
    let local = matches!(inputs, Inputs::Empty | Inputs::Large);
    let mut params: Vec<&Param> = procedure.params.iter().collect();
    let assigned = matches!(procedure.kind, Kind::Let | Kind::Set)
        .then(|| params.pop())
        .flatten();
    for (position, param) in params.iter().copied().chain(assigned).enumerate() {
        if param.param_array {
            if inputs != Inputs::Empty {
                names.push("1".to_owned());
                names.push("\"two\"".to_owned());
            }
            continue;
        }
        if param.optional && inputs == Inputs::Empty && assigned.is_none() {
            continue;
        }
        let name = format!("CvD{id}A{position}");
        let (declared, assign) = argument(&name, param, types, inputs, position);
        setup.push_str(&assign);
        if local
            && (is_scalar(&param.ty) || matches!(param.ty.as_str(), "" | "variant"))
            && !param.array
        {
            locals.push_str(&format!("Dim {declared}\n"));
            declarations.push_str(&format!("Private CvD{id}K{position} As Variant\n"));
            keep.push_str(&format!("CvD{id}K{position} = {name}\n"));
        } else {
            declarations.push_str(&format!("Private {declared}\n"));
        }
        names.push(name);
    }
    let value = assigned.and_then(|_| names.pop());
    let list = names.join(", ");
    let called = if list.is_empty() {
        procedure.name.clone()
    } else {
        format!("{}({list})", procedure.name)
    };
    let call = match procedure.kind {
        Kind::Sub => format!("Call {called}\n"),
        Kind::Let => format!("{called} = {}\n", value.unwrap_or_default()),
        Kind::Set => format!("Set {called} = {}\n", value.unwrap_or_default()),
        Kind::Function | Kind::Get => {
            let (declared, assign) =
                result(&format!("CvD{id}R"), &procedure.result, types, &called);
            declarations.push_str(&format!("Private {declared}\n"));
            assign
        }
    };
    let body = if local {
        declarations.push_str(&format!(
            "Private CvD{id}N As Long, CvD{id}T As String, CvD{id}S As String\n"
        ));
        format!(
            "{access} Sub CvD{id}()\n{locals}{setup}On Error GoTo CvFailed\n{call}CvKeep:\n\
             On Error Resume Next\n{keep}Exit Sub\nCvFailed:\nCvD{id}N = Err.Number\n\
             CvD{id}T = Err.Description\nCvD{id}S = Err.Source\nResume CvKeep\nEnd Sub\n"
        )
    } else {
        format!("{access} Sub CvD{id}()\n{setup}{call}End Sub\n")
    };
    Text { declarations, body }
}

/// The line after a module's header, `Option` and `Def...` lines, where declarations may start.
fn declaration_line(lines: &[&str], first_procedure: usize) -> usize {
    let mut at = 0;
    let mut conditional = 0;
    let mut in_header = lines.first().is_some_and(|line| {
        line.trim_start()
            .to_ascii_uppercase()
            .starts_with("VERSION ")
    });
    for (index, line) in lines.iter().enumerate().take(first_procedure) {
        let lower = line.trim().to_ascii_lowercase();
        if in_header {
            // `BEGIN` ... `END` of a class file, before its attributes.
            if lower == "end" {
                in_header = false;
            }
            at = index + 1;
            continue;
        }
        if lower.starts_with("#if") {
            conditional += 1;
        } else if lower.starts_with("#end if") {
            conditional -= 1;
        } else if conditional == 0
            && (lower.starts_with("option ")
                || lower.starts_with("attribute ")
                || (lower.starts_with("def")
                    && lower
                        .split_whitespace()
                        .next()
                        .is_some_and(|word| word.len() <= 6)))
        {
            at = index + 1;
        }
    }
    at
}

/// Insert `declarations` and append `body` to a module.
fn extend(module: &mut ModuleUnit, declarations: &str, body: &str) {
    let lines: Vec<&str> = module.source.lines().collect();
    let first = procedures(&module.source)
        .first()
        .map_or(lines.len(), |procedure| procedure.first);
    let at = declaration_line(&lines, first);
    let mut source = String::with_capacity(module.source.len() + declarations.len() + body.len());
    for line in &lines[..at] {
        source.push_str(line);
        source.push('\n');
    }
    source.push_str(declarations);
    for line in &lines[at..] {
        source.push_str(line);
        source.push('\n');
    }
    source.push_str(body);
    module.source = source;
}

/// A recorded call of a sample project: a worksheet formula with literal arguments. Gives the
/// function's name and the call.
fn recorded_call(formula: &str) -> Option<(&str, String)> {
    let text = formula.strip_prefix('=')?;
    let open = text.find('(')?;
    let name = &text[..open];
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let arguments = split_list(text[open + 1..].strip_suffix(')')?)
        .into_iter()
        .map(|argument| {
            let literal = argument.parse::<f64>().is_ok()
                || (argument.len() > 1 && argument.starts_with('"') && argument.ends_with('"'))
                || argument.eq_ignore_ascii_case("TRUE")
                || argument.eq_ignore_ascii_case("FALSE");
            literal.then_some(argument)
        })
        .collect::<Option<Vec<_>>>()?;
    Some((name, format!("{name}({})", arguments.join(", "))))
}

/// Add drivers for every procedure of `manifest`, without those in `skipped`.
pub fn add_drivers(
    manifest: &mut SymbolProjectManifest,
    formulas: &[String],
    skipped: &BTreeSet<usize>,
) -> Vec<Driver> {
    let types = declared_types(manifest);
    let mut drivers = Vec::new();
    let mut launch = String::new();
    let mut id = 0;
    for module in &mut manifest.modules {
        if module.module_name.eq_ignore_ascii_case(LAUNCHER) {
            continue;
        }
        let (mut declarations, mut body) = (String::new(), String::new());
        let mut seen = BTreeSet::new();
        for procedure in procedures(&module.source) {
            if !seen.insert((procedure.name.to_lowercase(), procedure.kind)) {
                continue;
            }
            let variant = procedure.params.iter().any(|param| {
                !param.array && !param.param_array && matches!(param.ty.as_str(), "" | "variant")
            });
            let sets: &[Inputs] = if procedure.params.is_empty() {
                &[Inputs::Plain]
            } else if variant {
                &[Inputs::Plain, Inputs::Empty, Inputs::Large, Inputs::Array]
            } else {
                &[Inputs::Plain, Inputs::Empty, Inputs::Large]
            };
            for (number, inputs) in sets.iter().enumerate() {
                id += 1;
                if skipped.contains(&id) {
                    continue;
                }
                let access = if module.module_kind == ModuleKind::Class {
                    "Friend"
                } else {
                    "Public"
                };
                let text = driver_text(id, &procedure, &types, *inputs, access);
                declarations.push_str(&text.declarations);
                body.push_str(&text.body);
                let name = &module.module_name;
                let entry = if module.module_kind == ModuleKind::Procedural {
                    format!("{name}.CvD{id}")
                } else {
                    let object = if module.module_kind == ModuleKind::Class {
                        format!("New {name}")
                    } else {
                        name.clone()
                    };
                    launch.push_str(&format!(
                        "Public Sub CvR{id}()\nDim o As {name}\nSet o = {object}\n\
                         Set CvObject = o\no.CvD{id}\nEnd Sub\n"
                    ));
                    format!("{LAUNCHER}.CvR{id}")
                };
                drivers.push(Driver {
                    id,
                    procedure: format!("{}.{} {:?}", name, procedure.name, procedure.kind),
                    inputs: number,
                    entry,
                });
            }
        }
        extend(module, &declarations, &body);
    }
    for (number, formula) in formulas.iter().enumerate() {
        id += 1;
        let Some((name, call)) = recorded_call(formula).filter(|_| !skipped.contains(&id)) else {
            continue;
        };
        // In the module of the function, which can be private.
        let Some(module) = manifest.modules.iter_mut().find(|module| {
            module.module_kind == ModuleKind::Procedural
                && procedures(&module.source)
                    .iter()
                    .any(|procedure| procedure.name.eq_ignore_ascii_case(name))
        }) else {
            continue;
        };
        extend(
            module,
            &format!("Private CvD{id}R As Variant\n"),
            &format!("Public Sub CvD{id}()\nCvD{id}R = Array({call})\nEnd Sub\n"),
        );
        drivers.push(Driver {
            id,
            procedure: format!("recorded {name}"),
            inputs: number,
            entry: format!("{}.CvD{id}", module.module_name),
        });
    }
    if !launch.is_empty() {
        manifest.modules.push(ModuleUnit {
            module_name: LAUNCHER.into(),
            module_kind: ModuleKind::Procedural,
            attributes: calcvba_symbol::manifest::ModuleAttributes::named(LAUNCHER),
            source: format!("Public CvObject As Object\n{launch}"),
        });
    }
    drivers
}

/// The driver whose generated text holds byte `offset` of `source`.
pub fn driver_at(source: &str, offset: usize) -> Option<usize> {
    let number = |text: &str| -> Option<usize> {
        let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    };
    let line = source[..floor(source, offset)].matches('\n').count();
    if let Some(procedure) = procedures(source)
        .into_iter()
        .find(|procedure| (procedure.first..=procedure.last).contains(&line))
    {
        let name = procedure.name;
        return number(
            name.strip_prefix("CvD")
                .or_else(|| name.strip_prefix("CvR"))?,
        );
    }
    number(source.lines().nth(line)?.strip_prefix("Private CvD")?)
}

pub fn floor(text: &str, offset: usize) -> usize {
    let mut at = offset.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Take what holds byte `offset` out of `source`: a procedure's body, or for an error outside
/// bodies its block or line. Names what was taken; `None` when nothing is left to take there.
pub fn remove_at(source: &mut String, offset: usize) -> Option<String> {
    let at = source[..floor(source, offset)].matches('\n').count();
    let lines: Vec<&str> = source.lines().collect();
    let at = at.min(lines.len().checked_sub(1)?);
    let found = procedures(source);
    let holder = found
        .iter()
        .find(|procedure| (procedure.first..=procedure.last).contains(&at))
        // The parser reports a line after a procedure's end at the next token.
        .or_else(|| {
            found
                .iter()
                .rev()
                .find(|procedure| procedure.last < at)
                .filter(|_| lines[at].trim().is_empty())
        });
    let (range, label) = if let Some(procedure) = holder {
        let body = procedure.declared + 1..procedure.last;
        let empty = body.clone().all(|line| lines[line].trim().is_empty());
        if at <= procedure.declared || empty {
            (procedure.first..procedure.last + 1, procedure.name.clone())
        } else {
            (body, procedure.name.clone())
        }
    } else {
        let opens = |line: &str, block: &str| {
            let mut rest = code(line);
            let _ = eat(&mut rest, "Public") || eat(&mut rest, "Private");
            eat(&mut rest, block)
        };
        let block = ["Type", "Enum"].iter().find_map(|block| {
            let start = (0..=at).rev().find(|line| opens(lines[*line], block))?;
            let end = (start..lines.len()).find(|line| {
                let mut rest = lines[*line];
                eat(&mut rest, "End") && eat(&mut rest, block)
            })?;
            (end >= at).then_some(start..end + 1)
        });
        let range = block.unwrap_or_else(|| {
            let mut first = at;
            while first > 0 && lines[first - 1].trim_end().ends_with(" _") {
                first -= 1;
            }
            first..logical_line(&lines, first).1 + 1
        });
        (range, "(declarations)".to_owned())
    };
    if range.clone().all(|line| lines[line].trim().is_empty()) {
        return None;
    }
    let mut kept = String::with_capacity(source.len());
    for (index, line) in lines.iter().enumerate() {
        if !range.contains(&index) {
            kept.push_str(line);
        }
        kept.push('\n');
    }
    *source = kept;
    Some(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_symbol::manifest::ModuleAttributes;

    #[test]
    fn declarations_are_read_with_continuations_and_defaults() {
        let found = procedures(
            "Option Explicit\nPrivate Declare Sub Skip Lib \"x\" ()\n\
             Public Function F(ByVal a As Long, _\n    Optional b$ = \"x,)\", ParamArray c()) As String\n\
             F = 1\nEnd Function\nProperty Set P(i%, v As Object): End Property\n",
        );
        assert_eq!(found.len(), 2);
        let types: Vec<_> = found[0].params.iter().map(|p| p.ty.as_str()).collect();
        assert_eq!(types, ["long", "string", ""]);
        assert!(found[0].params[1].optional && found[0].params[2].param_array);
        assert_eq!(
            (found[0].first, found[0].declared, found[0].last),
            (2, 3, 5)
        );
        assert_eq!((found[1].kind, found[1].params.len()), (Kind::Set, 2));
        assert_eq!((found[1].first, found[1].last), (6, 6));
    }

    #[test]
    fn a_refused_place_is_taken_out_once() {
        let source = "Dim x As Missing.Type\nSub A()\nnonsense\nEnd Sub\nSub B()\nEnd Sub\n";
        let mut kept = source.to_owned();
        assert_eq!(remove_at(&mut kept, 5).as_deref(), Some("(declarations)"));
        assert_eq!(remove_at(&mut kept, 10).as_deref(), Some("A"));
        assert_eq!(kept, "\nSub A()\n\nEnd Sub\nSub B()\nEnd Sub\n");
        assert_eq!(remove_at(&mut String::from("\n\n"), 0), None);
    }

    #[test]
    fn every_procedure_gets_calls_with_arguments() {
        let module = |name: &str, module_kind, source: &str| ModuleUnit {
            module_name: name.into(),
            module_kind,
            attributes: ModuleAttributes::named(name),
            source: source.into(),
        };
        let mut manifest = SymbolProjectManifest {
            project_name: "VBAProject".into(),
            project_kind: calcvba_symbol::manifest::ProjectKind::Source,
            modules: vec![
                module(
                    "M",
                    ModuleKind::Procedural,
                    "Option Explicit\nPrivate Function Twice(ByRef n As Long) As Long\n\
                     n = n * 2\nTwice = n\nEnd Function\n",
                ),
                module(
                    "K",
                    ModuleKind::Class,
                    "Private Sub Hidden(c As Collection)\nEnd Sub\n",
                ),
            ],
            references: Vec::new(),
            reference_projects: Vec::new(),
            conditional_constants: BTreeMap::new(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        let drivers = add_drivers(
            &mut manifest,
            &["=Twice(4)".into(), "=Twice(A1)".into()],
            &BTreeSet::new(),
        );
        let entries: Vec<_> = drivers.iter().map(|driver| driver.entry.as_str()).collect();
        assert_eq!(
            entries,
            [
                "M.CvD1",
                "M.CvD2",
                "M.CvD3",
                "CvParity.CvR4",
                "CvParity.CvR5",
                "CvParity.CvR6",
                "M.CvD7"
            ]
        );
        let programs =
            calcvba_bind::bind_projects(&[manifest], &calcvba_symbol::CatalogTypeLibResolver)
                .unwrap();
        let programs: Vec<_> = programs
            .iter()
            .map(|program| calcvba_ir::elaborate::elaborate(program).unwrap())
            .collect();
        let linked = calcvba_differential::parity::LinkedProject::compile(&programs).unwrap();
        for entry in entries {
            let entry = programs[0]
                .funcs
                .iter()
                .position(|function| {
                    entry.ends_with(&format!(".{}", function.name.rsplit('.').next().unwrap()))
                })
                .unwrap();
            let comparison = linked.compare(calcvba_ir::FuncId(entry), &[], 100_000);
            assert_eq!(comparison.differences(), Vec::<&str>::new());
            assert!(comparison.vm3.outcome.result.is_ok(), "{comparison:?}");
            assert!(!comparison.vm3.state.is_empty());
        }
    }
}
