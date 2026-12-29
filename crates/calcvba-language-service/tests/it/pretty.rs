//! Pretty listing as the VBE does it. Every expected text here is what Excel
//! 365's VBE (16.0 build 20625, VBE 7.01) made of the same input on
//! 2026-12-09 (lane vbe1, pretty-listing.json in ~/codex-runs/jzl1/
//! windows-answers/): code given through `CodeModule.AddFromString`,
//! `ReplaceLine` and `InsertLines`, read back with `CodeModule.Lines`, and
//! lines typed into a code pane.

use calcvba_language_service::pretty::changed_ranges;
use calcvba_language_service::{ModuleId, ModuleKind, ProjectId, TextRange, Workspace};

use crate::common::*;

const PROBE1_GIVEN: &str = "option explicit\r\ndim  counter   as long\r\npublic function TWICE(byval x as long) as long\r\ntwice=x*2\r\nif x>1 then x=x-1 else x=0\r\nif x then\r\nx = 1\r\nendif\r\nend function\r\nsub main()\r\ndim s as string:s=\"a\"&\"b\"\r\ndebug.print twice(2);s,\r\ns = left$(s,1)\r\n#if vba7 then\r\ns=\"7\"\r\n#end if\r\nend sub";

const PROBE1_LISTED: &str = "Option Explicit\r\nDim counter    As Long\r\nPublic Function TWICE(ByVal x As Long) As Long\r\nTWICE = x * 2\r\nIf x > 1 Then x = x - 1 Else x = 0\r\nIf x Then\r\nx = 1\r\nEnd If\r\nEnd Function\r\nSub main()\r\nDim s As String: s = \"a\" & \"b\"\r\nDebug.Print TWICE(2); s,\r\ns = Left$(s, 1)\r\n#If VBA7 Then\r\ns = \"7\"\r\n#End If\r\nEnd Sub";

const PROBE2_GIVEN: &str = "Sub other()\r\nCOUNTER = 2\r\nTwice 3\r\nend sub";

/// A new module given its text, as `VBComponents.Add` then
/// `CodeModule.AddFromString` do.
fn add_from_string(ws: &mut Workspace, project: ProjectId, name: &str, text: &str) -> ModuleId {
    let module = ws
        .add_module(project, name, ModuleKind::Procedural, text)
        .unwrap();
    list(ws, module, TextRange::new(0, text.len() as u32));
    module
}

/// Pretty-list the lines `range` touches and make the edits current.
fn list(ws: &mut Workspace, module: ModuleId, range: TextRange) {
    let base = ws.snapshot();
    let (next, _) = ws.with_pretty_listing(module, &[range]);
    ws.try_apply(base, next).unwrap();
}

/// The byte range of 1-based line `line`, without its line break.
fn line_range(ws: &Workspace, module: ModuleId, line: usize) -> TextRange {
    let text = ws.module_text(module).unwrap();
    let start: usize = text
        .split_inclusive('\n')
        .take(line - 1)
        .map(str::len)
        .sum();
    let end = text[start..].find("\r\n").map_or(text.len(), |i| start + i);
    TextRange::new(start as u32, end as u32)
}

/// `CodeModule.ReplaceLine`.
fn replace_line(ws: &mut Workspace, module: ModuleId, line: usize, text: &str) {
    let range = line_range(ws, module, line);
    ws.edit_module_text(module, range, text, 0).unwrap();
    list(
        ws,
        module,
        TextRange::new(range.start, range.start + text.len() as u32),
    );
}

/// `CodeModule.InsertLines`, or a line typed in before line `line`.
fn insert_line(ws: &mut Workspace, module: ModuleId, line: usize, text: &str) {
    let start = line_range(ws, module, line).start;
    let inserted = format!("{text}\r\n");
    ws.edit_module_text(module, TextRange::new(start, start), &inserted, 0)
        .unwrap();
    list(
        ws,
        module,
        TextRange::new(start, start + inserted.len() as u32),
    );
}

fn text(ws: &Workspace, module: ModuleId) -> &str {
    ws.module_text(module).unwrap()
}

#[test]
fn add_from_string_lists_keywords_spacing_and_names() {
    let (mut ws, project) = workspace(&[]);
    let probe1 = add_from_string(&mut ws, project, "Probe1", PROBE1_GIVEN);
    assert_eq!(text(&ws, probe1), PROBE1_LISTED);
}

#[test]
fn a_use_takes_the_spelling_the_project_has() {
    let (mut ws, project) = workspace(&[]);
    let probe1 = add_from_string(&mut ws, project, "Probe1", PROBE1_GIVEN);
    let probe2 = add_from_string(&mut ws, project, "Probe2", PROBE2_GIVEN);
    assert_eq!(
        text(&ws, probe2),
        "Sub other()\r\ncounter = 2\r\nTWICE 3\r\nEnd Sub"
    );
    assert_eq!(text(&ws, probe1), PROBE1_LISTED);
}

#[test]
fn a_declaration_recases_its_name_across_the_project() {
    let (mut ws, project) = workspace(&[]);
    let probe1 = add_from_string(&mut ws, project, "Probe1", PROBE1_GIVEN);
    let probe2 = add_from_string(&mut ws, project, "Probe2", PROBE2_GIVEN);
    replace_line(&mut ws, probe1, 2, "Dim COUNTER As Long");
    assert_eq!(
        text(&ws, probe1),
        PROBE1_LISTED.replace("Dim counter    As Long", "Dim COUNTER As Long")
    );
    assert_eq!(
        text(&ws, probe2),
        "Sub other()\r\nCOUNTER = 2\r\nTWICE 3\r\nEnd Sub"
    );

    insert_line(&mut ws, probe2, 2, "dim Value as integer");
    assert_eq!(
        text(&ws, probe2),
        "Sub other()\r\nDim Value As Integer\r\nCOUNTER = 2\r\nTWICE 3\r\nEnd Sub"
    );
    assert_eq!(
        text(&ws, probe1),
        PROBE1_LISTED.replace("Dim counter    As Long", "Dim COUNTER As Long")
    );
}

/// Typed into a code pane (vbe1 posted the keystrokes): module Typed1 holds
/// `Dim counter As Long` and `counter = 1`; the lines were typed in Typed2.
#[test]
fn typed_lines_follow_the_same_rules() {
    let (mut ws, project) = workspace(&[
        (
            "Typed1",
            "Dim counter As Long\r\nSub t1()\r\ncounter = 1\r\nEnd Sub\r\n",
        ),
        ("Typed2", "Sub t2()\r\nEnd Sub\r\n"),
    ]);
    let typed1 = module_id(&ws, project, "Typed1");
    let typed2 = module_id(&ws, project, "Typed2");

    insert_line(&mut ws, typed2, 2, "COUNTER=2");
    assert_eq!(text(&ws, typed2), "Sub t2()\r\ncounter = 2\r\nEnd Sub\r\n");
    assert_eq!(
        text(&ws, typed1),
        "Dim counter As Long\r\nSub t1()\r\ncounter = 1\r\nEnd Sub\r\n"
    );

    insert_line(&mut ws, typed2, 2, "Dim COUNTER As Long");
    assert_eq!(
        text(&ws, typed2),
        "Sub t2()\r\nDim COUNTER As Long\r\nCOUNTER = 2\r\nEnd Sub\r\n"
    );
    assert_eq!(
        text(&ws, typed1),
        "Dim COUNTER As Long\r\nSub t1()\r\nCOUNTER = 1\r\nEnd Sub\r\n"
    );

    insert_line(&mut ws, typed2, 2, "dim  total   as long");
    assert_eq!(
        text(&ws, typed2),
        "Sub t2()\r\nDim total    As Long\r\nDim COUNTER As Long\r\nCOUNTER = 2\r\nEnd Sub\r\n"
    );
}

/// Only the lines asked for are listed; the edits are as small as the
/// changes, so an editor keeps its caret.
#[test]
fn only_the_given_lines_are_listed() {
    let source = "sub a()\r\nx=1\r\ny=2\r\nend sub\r\n";
    let (ws, project) = workspace(&[("M", source)]);
    let m = module_id(&ws, project, "M");
    let line2 = find(source, "x=1", 0);
    let edits = ws.pretty_list(m, &[line2]);
    let shown: Vec<_> = edits
        .iter()
        .map(|e| (e.range.start, e.range.end, e.new_text.as_str()))
        .collect();
    assert_eq!(shown, vec![(10, 10, " "), (11, 11, " ")]);
    let (next, _) = ws.with_pretty_listing(m, &[line2]);
    assert_eq!(
        next.module_text(m).unwrap(),
        "sub a()\r\nx = 1\r\ny=2\r\nend sub\r\n"
    );
}

/// A line continued with ` _` is listed whole, whichever of its lines the
/// range touches; the continuation and the next line's indentation stay.
#[test]
fn a_continued_line_is_listed_whole() {
    let source = "Sub a()\r\nx=1+ _\r\n    2\r\nEnd Sub\r\n";
    let (ws, project) = workspace(&[("M", source)]);
    let m = module_id(&ws, project, "M");
    let (next, _) = ws.with_pretty_listing(m, &[find(source, "2", 0)]);
    assert_eq!(
        next.module_text(m).unwrap(),
        "Sub a()\r\nx = 1 + _\r\n    2\r\nEnd Sub\r\n"
    );
}

/// Two changes with a line between them list their own lines; the line
/// between was not given, so it stays as written.
#[test]
fn only_the_changed_lines_are_listed() {
    let before = "sub a()\r\nx=1\r\ny=2\r\nz=3\r\nend sub\r\n";
    let after = "sub a()\r\nx=10\r\ny=2\r\nz=30\r\nend sub\r\n";
    let (ws, project) = workspace(&[("M", before)]);
    let m = module_id(&ws, project, "M");
    let changed = changed_ranges(before, after);
    let next = ws.with_module_text(m, after, 2).unwrap();
    let (next, _) = next.with_pretty_listing(m, &changed);
    assert_eq!(
        next.module_text(m).unwrap(),
        "sub a()\r\nx = 10\r\ny=2\r\nz = 30\r\nend sub\r\n"
    );
}

/// Pretty listing finds the changed lines and the lines it lists at CRLF,
/// LF and CR alike: in a CR-only module one change listed every line
/// (cvr1 12:19 finding 10's family).
#[test]
fn only_the_changed_lines_are_listed_at_any_line_break() {
    for eol in ["\r\n", "\n", "\r"] {
        let before = "sub a()\r\nx=1\r\ny=2\r\nz=3+ _\r\n4\r\nend sub\r\n".replace("\r\n", eol);
        let after = "sub a()\r\nx=10\r\ny=2\r\nz=3+ _\r\n40\r\nend sub\r\n".replace("\r\n", eol);
        let (ws, project) = workspace(&[("M", &before)]);
        let m = module_id(&ws, project, "M");
        let changed = changed_ranges(&before, &after);
        assert_eq!(changed.len(), 2, "{eol:?}: {changed:?}");
        let next = ws.with_module_text(m, &after, 2).unwrap();
        let (next, _) = next.with_pretty_listing(m, &changed);
        assert_eq!(
            next.module_text(m).unwrap(),
            "sub a()\r\nx = 10\r\ny=2\r\nz = 3 + _\r\n40\r\nend sub\r\n".replace("\r\n", eol),
            "{eol:?}"
        );
    }
}

/// A run of spaces keeps the column of the token after it on its own line,
/// at CRLF, LF and CR alike: in a CR-only module the column ran on from the
/// lines before, which listing had made longer.
#[test]
fn a_kept_column_is_on_its_own_line_at_any_line_break() {
    for eol in ["\r\n", "\n", "\r"] {
        let source = ["sub a()", "x=1", "dim  counter   as long", "end sub", ""].join(eol);
        let (ws, project) = workspace(&[("M", &source)]);
        let m = module_id(&ws, project, "M");
        let (next, _) = ws.with_pretty_listing(m, &[TextRange::new(0, source.len() as u32)]);
        assert_eq!(
            next.module_text(m).unwrap(),
            ["Sub a()", "x = 1", "Dim counter    As Long", "End Sub", ""].join(eol),
            "{eol:?}"
        );
    }
}

#[test]
fn changed_ranges_are_the_lines_a_line_diff_finds_new() {
    let r = TextRange::new;
    assert_eq!(changed_ranges("ab\r\ncd", "ab\r\nXY\r\ncd"), vec![r(4, 6)]);
    assert_eq!(changed_ranges("abc", "abc"), vec![]);
    assert_eq!(changed_ranges("aXc", "ac"), vec![r(0, 2)]);
    assert_eq!(changed_ranges("aé", "aè"), vec![r(0, 3)]);
    assert_eq!(
        changed_ranges("a\nb\nc\nd", "a\nB\nc\nD"),
        vec![r(2, 3), r(6, 7)]
    );
    assert_eq!(changed_ranges("a\nb\nc", "a\nc"), vec![]);
    assert_eq!(changed_ranges("a\nb", "a\nX\nY\nb"), vec![r(2, 5)]);
    assert_eq!(changed_ranges("x\ny\nx", "y\nx\ny"), vec![r(4, 5)]);
}

/// What the VBE was not seen to change stays as written: comments, strings,
/// literals, a space before `(` in a call statement, a sign, named
/// arguments, tabs and indentation.
#[test]
fn what_was_not_observed_stays_as_written() {
    let source = "Sub a()\r\n    debug.print -1 ' keep  THIS\r\n\tfoo (1)\r\n    foo a:=1, b := 2\r\n    x = \"dim  y\" & 1.0\r\n    print #1, x\r\n    x = name - 1\r\nEnd Sub\r\n";
    let (ws, project) = workspace(&[("M", source)]);
    let m = module_id(&ws, project, "M");
    let (next, _) = ws.with_pretty_listing(m, &[TextRange::new(0, source.len() as u32)]);
    assert_eq!(
        next.module_text(m).unwrap(),
        "Sub a()\r\n    Debug.Print -1 ' keep  THIS\r\n\tfoo (1)\r\n    foo a:=1, b := 2\r\n    x = \"dim  y\" & 1.0\r\n    Print #1, x\r\n    x = Name - 1\r\nEnd Sub\r\n"
    );
}

/// A sign after an operator, a keyword or `(` is not an operator.
#[test]
fn a_sign_is_not_spaced_like_an_operator() {
    let source = "Sub a()\r\ny=2*-1\r\nfor i=-1 to -3 step -1\r\nnext\r\ny=foo(-1)\r\nEnd Sub\r\n";
    let (ws, project) = workspace(&[("M", source)]);
    let m = module_id(&ws, project, "M");
    let (next, _) = ws.with_pretty_listing(m, &[TextRange::new(0, source.len() as u32)]);
    assert_eq!(
        next.module_text(m).unwrap(),
        "Sub a()\r\ny = 2 * -1\r\nFor i = -1 To -3 Step -1\r\nNext\r\ny = foo(-1)\r\nEnd Sub\r\n"
    );
}

/// A referenced type library's names are spelled as the library spells them:
/// its name, its classes and their members.
mod type_library_names {
    use super::*;
    use calcvba_com::{
        TypeLibMemberInvokeKind as Kind, TypeLibMemberMetadata, TypeLibMetadataBlob,
        TypeLibResolveRequest, TypeLibResolvedIdentity,
    };
    use calcvba_symbol::TypeLibResolver;
    use calcvba_symbol::manifest::ProjectReference;
    use std::sync::Arc;

    struct Widgets;

    fn member(name: &str, token: i32, invoke_kind: Kind) -> TypeLibMemberMetadata {
        TypeLibMemberMetadata {
            name: name.into(),
            token,
            vtable_slot: None,
            requires_argument: false,
            invoke_kind,
            parameter_names: Vec::new(),
            parameter_optional: Vec::new(),
            parameter_optional_defaults: Vec::new(),
            is_default_member: false,
            parameter_wire_types: Vec::new(),
            parameter_iids: Vec::new(),
            parameter_types: Vec::new(),
            return_type: None,
            return_wire_type: None,
            callconv_is_stdcall: false,
            is_dual: false,
            interface_iid: None,
            source_typekind: None,
            vtable_slot_bound: None,
        }
    }

    impl TypeLibResolver for Widgets {
        fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
            if !request.reference_name.eq_ignore_ascii_case("Widgets") {
                return None;
            }
            let members = vec![
                member("Count", 1, Kind::PropertyGet),
                member("Caption", 2, Kind::PropertyGet),
                member("Refresh", 3, Kind::Method),
            ];
            Some(TypeLibMetadataBlob {
                constants: Default::default(),
                identity: TypeLibResolvedIdentity {
                    reference_name: request.reference_name.clone(),
                    requested_coclass: request.requested_coclass.clone(),
                    importlib: "descriptor".into(),
                    libid: request.libid_hint.clone(),
                    major_version: 1,
                    minor_version: 0,
                    lcid: None,
                    cache_key: "pretty-widgets".into(),
                },
                activation_prog_id: Some("Widgets.Widget".into()),
                member_name_to_token: members.iter().map(|m| (m.name.clone(), m.token)).collect(),
                members,
                events: Vec::new(),
                coclass_names: vec!["Widget".into()],
                enum_type_names: Vec::new(),
                coclass_prog_ids: vec![("Widget".into(), "Widgets.Widget".into())],
                app_objects: Vec::new(),
                extensible: false,
            })
        }
    }

    #[test]
    fn a_library_name_takes_the_library_spelling() {
        let text = "Sub Main(w As widgets.widget)\r\n    debug.print w.count, w.caption\r\n    w.REFRESH\r\nEnd Sub\r\n";
        let mut manifest = project(
            "VBAProject",
            vec![module("Module1", ModuleKind::Procedural, text)],
            &[],
        );
        manifest.references.push(ProjectReference::TypeLibrary {
            name: "Widgets".into(),
            guid: Some("{1967BEAC-A012-4000-8000-000000000003}".into()),
            version_major: Some(1),
            version_minor: Some(0),
            lcid: Some(0),
            import_lib: None,
        });
        let mut ws = Workspace::with_type_libraries(Arc::new(Widgets));
        let project = ws.add_project(manifest).unwrap();
        let m1 = module_id(&ws, project, "Module1");
        list(&mut ws, m1, TextRange::new(0, text.len() as u32));
        assert_eq!(
            text_of_module(&ws, m1),
            "Sub Main(w As Widgets.Widget)\r\n    Debug.Print w.Count, w.Caption\r\n    w.Refresh\r\nEnd Sub\r\n"
        );
    }

    fn text_of_module(ws: &Workspace, module: ModuleId) -> String {
        ws.module_text(module).unwrap().to_string()
    }
}

/// dc-64fro: Excel's VBE (vbe2, 16.0.20625, jzl2 step 2) keeps `Global` on a variable and a
/// constant and drops it from a Type, an Enum, a Sub, a Function and a Declare, both from
/// `CodeModule.AddFromString` text (read back with `CodeModule.Lines`) and from typed lines.
#[test]
fn global_stays_on_variables_and_constants_and_leaves_other_declarations() {
    let given = "Global g1 As Long\r\nGlobal Const G2 = 2\r\nGlobal Type GT\r\n    a As Long\r\nEnd Type\r\nGlobal Enum GE\r\n    ge1\r\nEnd Enum\r\nGlobal Sub GS()\r\nEnd Sub\r\nGlobal Function GF() As Long\r\nEnd Function";
    let listed = "Global g1 As Long\r\nGlobal Const G2 = 2\r\nType GT\r\n    a As Long\r\nEnd Type\r\nEnum GE\r\n    ge1\r\nEnd Enum\r\nSub GS()\r\nEnd Sub\r\nFunction GF() As Long\r\nEnd Function";
    let (mut ws, project) = workspace(&[]);
    let module = add_from_string(&mut ws, project, "Module1", given);
    assert_eq!(text(&ws, module), listed);
    insert_line(
        &mut ws,
        module,
        1,
        "Global Declare PtrSafe Function GetTickCount Lib \"kernel32\" () As Long",
    );
    assert_eq!(
        text(&ws, module).lines().next(),
        Some("Declare PtrSafe Function GetTickCount Lib \"kernel32\" () As Long")
    );
}
