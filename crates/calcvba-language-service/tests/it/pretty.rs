//! Pretty listing as the VBE does it. Every expected text here is what Excel
//! 365's VBE (16.0 build 20625, VBE 7.01) made of the same input on
//! 2026-12-09 (lane vbe1, pretty-listing.json in ~/codex-runs/jzl1/
//! windows-answers/): code given through `CodeModule.AddFromString`,
//! `ReplaceLine` and `InsertLines`, read back with `CodeModule.Lines`, and
//! lines typed into a code pane.

use calcvba_language_service::pretty::changed_range;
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
    let (next, _) = ws.with_pretty_listing(module, range);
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
    let edits = ws.pretty_list(m, line2);
    let shown: Vec<_> = edits
        .iter()
        .map(|e| (e.range.start, e.range.end, e.new_text.as_str()))
        .collect();
    assert_eq!(shown, vec![(10, 10, " "), (11, 11, " ")]);
    let (next, _) = ws.with_pretty_listing(m, line2);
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
    let (next, _) = ws.with_pretty_listing(m, find(source, "2", 0));
    assert_eq!(
        next.module_text(m).unwrap(),
        "Sub a()\r\nx = 1 + _\r\n    2\r\nEnd Sub\r\n"
    );
}

#[test]
fn changed_range_is_the_new_text_between_common_ends() {
    assert_eq!(
        changed_range("ab\r\ncd", "ab\r\nXY\r\ncd"),
        TextRange::new(4, 8)
    );
    assert_eq!(changed_range("abc", "abc"), TextRange::new(3, 3));
    assert_eq!(changed_range("aXc", "ac"), TextRange::new(1, 1));
    assert_eq!(changed_range("aé", "aè"), TextRange::new(1, 3));
}

/// What the VBE was not seen to change stays as written: comments, strings,
/// literals, a space before `(` in a call statement, a sign, named
/// arguments, tabs and indentation.
#[test]
fn what_was_not_observed_stays_as_written() {
    let source = "Sub a()\r\n    debug.print -1 ' keep  THIS\r\n\tfoo (1)\r\n    foo a:=1, b := 2\r\n    x = \"dim  y\" & 1.0\r\n    print #1, x\r\n    x = name - 1\r\nEnd Sub\r\n";
    let (ws, project) = workspace(&[("M", source)]);
    let m = module_id(&ws, project, "M");
    let (next, _) = ws.with_pretty_listing(m, TextRange::new(0, source.len() as u32));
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
    let (next, _) = ws.with_pretty_listing(m, TextRange::new(0, source.len() as u32));
    assert_eq!(
        next.module_text(m).unwrap(),
        "Sub a()\r\ny = 2 * -1\r\nFor i = -1 To -3 Step -1\r\nNext\r\ny = foo(-1)\r\nEnd Sub\r\n"
    );
}
