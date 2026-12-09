//! Rename and transactions: checked in memory, written atomically, with the
//! compiler's diagnostics after the edit.

use crate::common;

use std::path::Path;

use calcvba_skills::Sessions;
use calcvba_skills::sha256::sha256_hex;
use common::*;
use serde_json::{Value, json};

fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap()
}

#[test]
fn rename_is_a_dry_run_until_applied_and_then_writes_every_file() {
    let dir = sample_copy("rename");
    let before_pricing = read(&dir, "Pricing.bas");
    let before_order = read(&dir, "Order.cls");
    let mut sessions = Sessions::default();
    let preview = ok(run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Pricing.LinePrice", "new_name": "LineAmount"}),
    ));
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["edit_count"], 3);
    assert_eq!(preview["old_name"], "LinePrice");
    assert_eq!(read(&dir, "Pricing.bas"), before_pricing);
    // The dry run left the loaded workspace as it was.
    let still = ok(run(
        &mut sessions,
        &dir,
        "ctx.outline",
        json!({"module": "Pricing"}),
    ));
    assert_eq!(still["modules"][0]["members"][1]["name"], "LinePrice");

    let applied = ok(run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Pricing.LinePrice", "new_name": "LineAmount", "apply": true}),
    ));
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["diagnostics_after"]["error_count"], 0);
    let pricing = read(&dir, "Pricing.bas");
    let order = read(&dir, "Order.cls");
    assert_eq!(pricing, before_pricing.replace("LinePrice", "LineAmount"));
    assert_eq!(order, before_order.replace("LinePrice", "LineAmount"));
    // The class header is untouched and the reported hashes are the files'.
    assert!(order.starts_with("VERSION 1.0 CLASS\nBEGIN\n"));
    for file in applied["files"].as_array().unwrap() {
        let name = file_name(&file["file"]);
        assert_eq!(
            file["sha256_after"],
            sha256_hex(read(&dir, &name).as_bytes())
        );
    }
    // The session wrote the files, so the next call reuses it.
    let next = run(
        &mut sessions,
        &dir,
        "nav.find_references",
        json!({"symbol": "LineAmount"}),
    );
    assert_eq!(next["transport"]["workspace"], "warm");
    assert_eq!(next["data"]["total"], 2);
}

#[test]
fn rename_refusals_say_why() {
    let dir = sample_copy("rename-refused");
    let mut sessions = Sessions::default();
    let invalid = run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Pricing.LinePrice", "new_name": "2nd"}),
    );
    assert_eq!(error_code(&invalid), "rename_refused");
    assert_eq!(invalid["errors"][0]["details"]["reason"], "invalid_name");
    let clash = run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Order.AddLine.quantity", "new_name": "unitPrice", "apply": true}),
    );
    assert_eq!(error_code(&clash), "rename_refused");
    let library = run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"file_path": dir.join("Main.bas").to_string_lossy(), "line": 18, "column": 20, "new_name": "Fmt"}),
    );
    assert_eq!(error_code(&library), "rename_refused");
    assert_eq!(library["errors"][0]["details"]["reason"], "not_renamable");
    assert_eq!(read(&dir, "Order.cls"), read(&sample(), "Order.cls"));
}

#[test]
fn rename_a_local_and_every_accessor_of_a_property() {
    let dir = scratch("rename-property");
    std::fs::write(
        dir.join("Counter.cls"),
        "Attribute VB_Name = \"Counter\"\nOption Explicit\nPrivate n As Long\nPublic Property Get Value() As Long\n    Value = n\nEnd Property\nPublic Property Let Value(ByVal v As Long)\n    n = v\nEnd Property\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Module1.bas"),
        "Attribute VB_Name = \"Module1\"\nSub Main()\n    Dim c As New Counter\n    c.Value = 3\n    Debug.Print c.Value\nEnd Sub\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Counter.Value", "new_name": "Amount", "apply": true}),
    ));
    assert_eq!(data["diagnostics_after"]["error_count"], 0, "{data:#}");
    let counter = read(&dir, "Counter.cls");
    assert!(
        counter.contains("Property Get Amount() As Long\n    Amount = n"),
        "{counter}"
    );
    assert!(
        counter.contains("Property Let Amount(ByVal v As Long)"),
        "{counter}"
    );
    let module = read(&dir, "Module1.bas");
    assert!(
        module.contains("c.Amount = 3\n    Debug.Print c.Amount"),
        "{module}"
    );
    ok(run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Module1.Main.c", "new_name": "counter", "apply": true}),
    ));
    assert!(
        read(&dir, "Module1.bas").contains("Dim counter As New Counter\n    counter.Amount = 3")
    );
}

#[test]
fn a_rename_in_a_crlf_file_keeps_its_line_breaks() {
    let dir = scratch("rename-crlf");
    std::fs::write(
        dir.join("Module1.bas"),
        "Attribute VB_Name = \"Module1\"\r\nFunction Twice(ByVal x As Long) As Long\r\n    Twice = x * 2\r\nEnd Function\r\nSub Main()\r\n    Debug.Print Twice(2)\r\nEnd Sub\r\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    ok(run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Twice", "new_name": "Doubled", "apply": true}),
    ));
    assert_eq!(
        read(&dir, "Module1.bas"),
        "Attribute VB_Name = \"Module1\"\r\nFunction Doubled(ByVal x As Long) As Long\r\n    Doubled = x * 2\r\nEnd Function\r\nSub Main()\r\n    Debug.Print Doubled(2)\r\nEnd Sub\r\n"
    );
}

#[test]
fn a_transaction_fixes_a_compile_error_and_reports_the_diagnostics_after() {
    let dir = sample_copy("fix");
    let order = dir.join("Order.cls");
    std::fs::write(
        &order,
        read(&dir, "Order.cls").replace("WithVat(mNet)", "WithVatt(mNet)"),
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let broken = ok(run(&mut sessions, &dir, "diag.get_diagnostics", json!({})));
    assert_eq!(broken["error_count"], 1);
    let line = broken["diagnostics"][0]["line"].as_i64().unwrap();
    let window = ok(run(
        &mut sessions,
        &dir,
        "ctx.read_window",
        json!({"file_path": "Order", "start_line": line, "end_line": line}),
    ));
    let fixed = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({
            "operations": [{"kind": "replace_text", "file_path": "Order", "old_text": "WithVatt(mNet)", "new_text": "WithVat(mNet)"}],
            "expected_file_hashes": {"Order": window["sha256"]},
        }),
    ));
    assert_eq!(fixed["applied"], true);
    assert_eq!(fixed["error_count_before"], 1);
    assert_eq!(fixed["diagnostics_after"]["error_count"], 0);
    assert_eq!(fixed["operations"][0]["line"], 25);
    assert_eq!(read(&dir, "Order.cls"), read(&sample(), "Order.cls"));
}

#[test]
fn a_stale_hash_or_a_failed_operation_writes_nothing() {
    let dir = sample_copy("atomic");
    let mut sessions = Sessions::default();
    let stale = run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({
            "operations": [{"kind": "replace_text", "file_path": "Pricing", "old_text": "0.2", "new_text": "0.21", "expected_sha256": "00"}],
        }),
    );
    assert_eq!(error_code(&stale), "hash_mismatch");
    assert_eq!(stale["errors"][0]["details"]["operation"], 0);
    let second_fails = run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({
            "operations": [
                {"kind": "replace_text", "file_path": "Pricing", "old_text": "0.2", "new_text": "0.21"},
                {"kind": "replace_text", "file_path": "Main", "old_text": "no such text", "new_text": "x"},
            ],
        }),
    );
    assert_eq!(error_code(&second_fails), "text_not_found");
    assert_eq!(second_fails["errors"][0]["details"]["operation"], 1);
    let ambiguous = run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"operations": [{"kind": "replace_text", "file_path": "Main", "old_text": "AddLine", "new_text": "Add"}]}),
    );
    assert_eq!(error_code(&ambiguous), "text_ambiguous");
    assert_eq!(
        ambiguous["errors"][0]["details"]["lines"],
        json!([8, 9, 13])
    );
    for name in ["Pricing.bas", "Main.bas", "Order.cls"] {
        assert_eq!(read(&dir, name), read(&sample(), name), "{name}");
    }
    let dry = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"apply": false, "operations": [{"kind": "replace_text", "file_path": "Main", "old_text": "AddLine", "new_text": "Add", "replace_all": true}]}),
    ));
    assert_eq!(dry["applied"], false);
    assert_eq!(dry["operations"][0]["replacements"], 3);
    // Main calls Order.Add, which does not exist.
    assert_eq!(dry["diagnostics_after"]["error_count"], 1, "{dry:#}");
    assert_eq!(read(&dir, "Main.bas"), read(&sample(), "Main.bas"));
}

#[test]
fn member_operations_replace_insert_and_delete_whole_members() {
    let dir = sample_copy("members");
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"operations": [
            {"kind": "replace_member", "symbol": "Pricing.WithVat", "new_text": "Public Function WithVat(ByVal net As Currency) As Currency\n    WithVat = net + net * VatRate\nEnd Function\n"},
            {"kind": "insert_member", "file_path": "Pricing", "after": "Pricing.LinePrice", "new_text": "Public Function Discounted(ByVal amount As Currency) As Currency\n    Discounted = amount * 0.9\nEnd Function"},
            {"kind": "insert_member", "file_path": "Order", "new_text": "Public Sub Clear()\n    mNet = 0\n    mLines = 0\nEnd Sub"},
            {"kind": "delete_member", "symbol": "Order.LineCount"},
        ]}),
    ));
    assert_eq!(data["diagnostics_after"]["error_count"], 0, "{data:#}");
    let pricing = read(&dir, "Pricing.bas");
    assert!(pricing.contains("    LinePrice = quantity * unitPrice\nEnd Function\n\nPublic Function Discounted(ByVal amount As Currency) As Currency\n    Discounted = amount * 0.9\nEnd Function\n\n' A net amount"), "{pricing}");
    assert!(
        pricing.ends_with("    WithVat = net + net * VatRate\nEnd Function\n"),
        "{pricing}"
    );
    let order = read(&dir, "Order.cls");
    assert!(!order.contains("LineCount"), "{order}");
    assert!(
        order.ends_with(
            "End Property\n\nPublic Sub Clear()\n    mNet = 0\n    mLines = 0\nEnd Sub\n"
        ),
        "{order}"
    );
    let outline = ok(run(
        &mut sessions,
        &dir,
        "ctx.outline",
        json!({"module": "Order"}),
    ));
    let names: Vec<_> = outline["modules"][0]["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["mNet", "mLines", "AddLine", "Total", "Clear"]);
}

#[test]
fn lf_text_matches_a_crlf_file_and_spans_use_file_lines() {
    let dir = scratch("crlf-edit");
    std::fs::write(
        dir.join("Module1.bas"),
        "Attribute VB_Name = \"Module1\"\r\nSub Main()\r\n    Debug.Print 1\r\n    Debug.Print 2\r\nEnd Sub\r\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"operations": [
            {"kind": "replace_text", "file_path": "Module1", "old_text": "    Debug.Print 1\n    Debug.Print 2", "new_text": "    Debug.Print 3\n    Debug.Print 4"},
            {"kind": "replace_span", "file_path": "Module1", "start_line": 3, "start_column": 17, "end_line": 3, "end_column": 18, "new_text": "5", "expected_text": "3"},
            {"kind": "insert_text", "file_path": "Module1", "anchor_text": "End Sub", "position": "before", "insert_text": "    Debug.Print 6\n"},
        ]}),
    ));
    assert_eq!(
        read(&dir, "Module1.bas"),
        "Attribute VB_Name = \"Module1\"\r\nSub Main()\r\n    Debug.Print 5\r\n    Debug.Print 4\r\n    Debug.Print 6\r\nEnd Sub\r\n"
    );
}

#[test]
fn an_edit_reports_the_errors_it_adds_even_past_an_existing_one() {
    let dir = sample_copy("new-errors");
    let main = dir.join("Main.bas");
    std::fs::write(
        &main,
        read(&dir, "Main.bas").replace("first.AddLine \"Pens\"", "first.AddLin \"Pens\""),
    )
    .unwrap();
    let mut sessions = Sessions::default();
    // Main.Main already fails to compile; breaking Order.Total as well is
    // invisible to the first-error view but not to new_errors.
    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"apply": false, "operations": [{"kind": "replace_text", "file_path": "Order", "old_text": "WithVat(mNet)", "new_text": "WithVatt(mNet)"}]}),
    ));
    assert_eq!(data["error_count_before"], 1);
    assert_eq!(data["diagnostics_after"]["error_count"], 1);
    let new_errors = data["new_errors"].as_array().unwrap();
    assert_eq!(new_errors.len(), 1, "{data:#}");
    assert_eq!(new_errors[0]["module"], "Order");
    assert_eq!(new_errors[0]["line"], 25);
    let clean = ok(run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Pricing.LinePrice", "new_name": "LineAmount"}),
    ));
    assert_eq!(clean["new_errors"], json!([]));
    assert_eq!(
        clean["changes"][1]["edits"][0]["after"],
        "mNet = mNet + LineAmount(quantity, unitPrice)"
    );
}

#[test]
fn rename_a_for_loop_counter_with_its_declaration() {
    let dir = scratch("rename-for-counter");
    std::fs::write(
        dir.join("Loops.bas"),
        "Attribute VB_Name = \"Loops\"\nSub Count()\n    Dim i As Long\n    For i = 1 To 3\n        Debug.Print i\n    Next i\nEnd Sub\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Loops.Count.i", "new_name": "n", "apply": true}),
    ));
    assert_eq!(data["edit_count"], 4, "{data:#}");
    assert_eq!(
        read(&dir, "Loops.bas"),
        "Attribute VB_Name = \"Loops\"\nSub Count()\n    Dim n As Long\n    For n = 1 To 3\n        Debug.Print n\n    Next n\nEnd Sub\n"
    );
}

#[test]
fn rename_refuses_to_change_what_other_names_bind_to() {
    let dir = scratch("rename-capture");
    let module1 = "Attribute VB_Name = \"Module1\"\nOption Explicit\nPrivate total As Long\nSub Main()\n    Dim count As Long\n    count = 2\n    total = total + count\nEnd Sub\n";
    let module2 = "Attribute VB_Name = \"Module2\"\nSub Other()\n    a = 1\n    b = 2\n    Debug.Print a + b\nEnd Sub\n";
    std::fs::write(dir.join("Module1.bas"), module1).unwrap();
    std::fs::write(dir.join("Module2.bas"), module2).unwrap();
    let mut sessions = Sessions::default();
    let module2_path = dir.join("Module2.bas").to_string_lossy().to_string();
    let mut refusal = |anchor: Value, new_name: &str| {
        let mut input = anchor;
        input["new_name"] = json!(new_name);
        input["apply"] = json!(true);
        let envelope = run(&mut sessions, &dir, "edit.rename_symbol", input);
        assert_eq!(error_code(&envelope), "rename_refused", "{envelope:#}");
        let error = &envelope["errors"][0];
        (
            error["details"]["reason"].as_str().unwrap().to_string(),
            error["message"].as_str().unwrap().to_string(),
        )
    };
    // The local would hide the module's `total` in `total = total + count`.
    let count = json!({"symbol": "Module1.Main.count"});
    let (reason, message) = refusal(count.clone(), "total");
    assert_eq!(reason, "conflict");
    assert!(message.contains("Module1:7:"), "{message}");
    // A keyword does not parse as a name.
    assert_eq!(refusal(count, "Next").0, "invalid_name");
    // Two implicit variables would become one.
    let a = json!({"file_path": module2_path, "line": 3, "column": 5});
    let (reason, message) = refusal(a, "b");
    assert_eq!(reason, "conflict");
    assert!(message.contains("already declared"), "{message}");
    assert_eq!(read(&dir, "Module1.bas"), module1);
    assert_eq!(read(&dir, "Module2.bas"), module2);
}

#[test]
fn rename_lists_late_bound_calls_it_leaves_alone() {
    let dir = scratch("rename-late-bound");
    std::fs::write(
        dir.join("Counter.cls"),
        "Attribute VB_Name = \"Counter\"\nOption Explicit\nPublic Count As Long\nPublic Sub Bump()\n    Count = Count + 1\nEnd Sub\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Module1.bas"),
        "Attribute VB_Name = \"Module1\"\nOption Explicit\nSub Main()\n    Dim c As New Counter\n    c.Bump\n    Dim o As Object\n    Set o = c\n    o.Bump\nEnd Sub\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "Counter.Bump", "new_name": "Increment"}),
    ));
    assert_eq!(data["edit_count"], 2, "{data:#}");
    assert_eq!(data["applied"], false);
    let late = data["late_bound_uses"].as_array().unwrap();
    assert_eq!(late.len(), 1, "{data:#}");
    assert_eq!(late[0]["line"], 8);
    assert_eq!(late[0]["text"], "o.Bump");
}

/// Put `text` in `path` keeping its length and modification time, as a save
/// can that lands after the session last looked at the file: the session's
/// fingerprint of the folder does not move.
fn save_unseen(path: &Path, text: &str) {
    let modified = std::fs::metadata(path).unwrap().modified().unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), text.len() as u64);
    std::fs::write(path, text).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(modified).unwrap();
}

#[test]
fn a_checked_edit_does_not_overwrite_a_save_it_did_not_read() {
    let dir = sample_copy("unseen-save");
    let pricing = dir.join("Pricing.bas");
    let mut sessions = Sessions::default();
    let window = ok(run(
        &mut sessions,
        &dir,
        "ctx.read_window",
        json!({"file_path": "Pricing", "start_line": 4, "end_line": 4}),
    ));
    let read_sha = window["sha256"].as_str().unwrap().to_string();
    // The user saves while the tool's edit is under way.
    let saved = read(&dir, "Pricing.bas").replace("= 0.2", "= 0.3");
    save_unseen(&pricing, &saved);
    let edit = run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({
            "operations": [{"kind": "replace_text", "file_path": "Pricing", "old_text": "' A net amount", "new_text": "' The net amount"}],
            "expected_file_hashes": {"Pricing": read_sha},
        }),
    );
    assert_eq!(error_code(&edit), "hash_mismatch", "{edit:#}");
    assert_eq!(
        edit["errors"][0]["details"]["actual"],
        json!(sha256_hex(saved.as_bytes()))
    );
    assert_eq!(read(&dir, "Pricing.bas"), saved);
    // The next call reads the file again and edits the saved text.
    let again = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({
            "operations": [{"kind": "replace_text", "file_path": "Pricing", "old_text": "' A net amount", "new_text": "' The net amount"}],
            "expected_file_hashes": {"Pricing": sha256_hex(saved.as_bytes())},
        }),
    ));
    assert_eq!(again["applied"], true);
    assert_eq!(
        read(&dir, "Pricing.bas"),
        saved.replace("' A net amount", "' The net amount")
    );
}

#[test]
fn an_edit_stages_its_own_temporary_files_and_leaves_none_behind() {
    let dir = sample_copy("own-temp");
    // Another writer's staged text, at the name a single shared temporary
    // file would have.
    let other = dir.join("Pricing.bas.vbacli-tmp");
    std::fs::write(&other, "another writer's text").unwrap();
    let mut sessions = Sessions::default();
    let edit = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"operations": [
            {"kind": "replace_text", "file_path": "Pricing", "old_text": "' A net amount", "new_text": "' The net amount"},
            {"kind": "replace_text", "file_path": "Main", "old_text": "' Builds two", "new_text": "' Makes two"},
        ]}),
    ));
    assert_eq!(edit["applied"], true);
    assert!(read(&dir, "Pricing.bas").contains("' The net amount"));
    assert_eq!(
        std::fs::read_to_string(&other).unwrap(),
        "another writer's text"
    );
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "Main.bas",
            "Order.cls",
            "Orders.basproj",
            "Pricing.bas",
            "Pricing.bas.vbacli-tmp"
        ]
    );
}

/// A transaction pretty-lists the text it gives as the VBE lists text given
/// through `CodeModule` (dc-jz14k.5): keyword case and spacing on the lines
/// it changed, a use spelled as the project spells the name, and a
/// declaration re-casing the name in every module file, a class file's
/// header and CRLF line ends kept. `pretty_list: false` writes the text as
/// given.
#[test]
fn a_transaction_pretty_lists_the_text_it_gives() {
    let dir = scratch("pretty-list");
    std::fs::write(
        dir.join("Module1.bas"),
        "Attribute VB_Name = \"Module1\"\r\nDim counter As Long\r\nSub Main()\r\n    counter = 1\r\nEnd Sub\r\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Class1.cls"),
        "VERSION 1.0 CLASS\r\nBEGIN\r\n  MultiUse = -1  'True\r\nEND\r\nAttribute VB_Name = \"Class1\"\r\nPublic Sub Bump()\r\n    counter = counter + 1\r\nEnd Sub\r\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"operations": [
            {"kind": "insert_text", "file_path": "Module1", "anchor_text": "End Sub", "position": "before", "insert_text": "    debug.print COUNTER*2\n"},
        ]}),
    ));
    assert_eq!(data["pretty_listed"], json!(["Module1"]), "{data:#}");
    assert_eq!(
        read(&dir, "Module1.bas"),
        "Attribute VB_Name = \"Module1\"\r\nDim counter As Long\r\nSub Main()\r\n    counter = 1\r\n    Debug.Print counter * 2\r\nEnd Sub\r\n"
    );

    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"operations": [
            {"kind": "replace_text", "file_path": "Module1", "old_text": "Dim counter As Long", "new_text": "dim COUNTER as long"},
        ]}),
    ));
    assert_eq!(
        data["pretty_listed"],
        json!(["Class1", "Module1"]),
        "{data:#}"
    );
    assert_eq!(
        read(&dir, "Module1.bas"),
        "Attribute VB_Name = \"Module1\"\r\nDim COUNTER As Long\r\nSub Main()\r\n    COUNTER = 1\r\n    Debug.Print COUNTER * 2\r\nEnd Sub\r\n"
    );
    assert_eq!(
        read(&dir, "Class1.cls"),
        "VERSION 1.0 CLASS\r\nBEGIN\r\n  MultiUse = -1  'True\r\nEND\r\nAttribute VB_Name = \"Class1\"\r\nPublic Sub Bump()\r\n    COUNTER = COUNTER + 1\r\nEnd Sub\r\n"
    );

    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"pretty_list": false, "operations": [
            {"kind": "replace_text", "file_path": "Module1", "old_text": "Dim COUNTER As Long", "new_text": "dim counter as long"},
        ]}),
    ));
    assert!(data.get("pretty_listed").is_none(), "{data:#}");
    assert!(read(&dir, "Module1.bas").contains("\r\ndim counter as long\r\n"));
    assert!(read(&dir, "Class1.cls").contains("COUNTER = COUNTER + 1"));
}

/// Files whose lines end at CR alone, as the lexer reads them (cvr1 12:19
/// finding 10's family): a class file is its module's file, its header
/// found; lines are counted and read at CR; a declaration's re-casing is
/// written into both files with their CRs kept, and text given with LF is
/// written with CR.
#[test]
fn cr_only_module_files_are_read_and_edited_in_place() {
    let dir = scratch("pretty-list-cr");
    std::fs::write(
        dir.join("Module1.bas"),
        "Attribute VB_Name = \"Module1\"\rDim counter As Long\rSub Main()\r    counter = 1\rEnd Sub\r",
    )
    .unwrap();
    std::fs::write(
        dir.join("Class1.cls"),
        "VERSION 1.0 CLASS\rBEGIN\r  MultiUse = -1  'True\rEND\rAttribute VB_Name = \"Class1\"\rPublic Sub Bump()\r    counter = counter + 1\rEnd Sub\r",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let outline = ok(run(
        &mut sessions,
        &dir,
        "ctx.outline",
        json!({"module": "Class1"}),
    ));
    assert_eq!(
        outline["modules"][0]["members"][0]["line"], 6,
        "{outline:#}"
    );
    let window = ok(run(
        &mut sessions,
        &dir,
        "ctx.read_window",
        json!({"file_path": "Class1", "start_line": 6, "end_line": 7}),
    ));
    assert_eq!(
        window["text"],
        "6: Public Sub Bump()\n7:     counter = counter + 1"
    );
    assert_eq!(window["total_lines"], 8);

    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"operations": [
            {"kind": "replace_text", "file_path": "Module1", "old_text": "Dim counter As Long", "new_text": "dim COUNTER as long"},
        ]}),
    ));
    assert_eq!(
        data["pretty_listed"],
        json!(["Class1", "Module1"]),
        "{data:#}"
    );
    assert_eq!(
        read(&dir, "Module1.bas"),
        "Attribute VB_Name = \"Module1\"\rDim COUNTER As Long\rSub Main()\r    COUNTER = 1\rEnd Sub\r"
    );
    assert_eq!(
        read(&dir, "Class1.cls"),
        "VERSION 1.0 CLASS\rBEGIN\r  MultiUse = -1  'True\rEND\rAttribute VB_Name = \"Class1\"\rPublic Sub Bump()\r    COUNTER = COUNTER + 1\rEnd Sub\r"
    );

    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"operations": [
            {"kind": "insert_text", "file_path": "Class1", "anchor_text": "End Sub", "position": "before", "insert_text": "    debug.print COUNTER*2\n"},
        ]}),
    ));
    assert_eq!(data["operations"][0]["line"], 8, "{data:#}");
    assert_eq!(
        read(&dir, "Class1.cls"),
        "VERSION 1.0 CLASS\rBEGIN\r  MultiUse = -1  'True\rEND\rAttribute VB_Name = \"Class1\"\rPublic Sub Bump()\r    COUNTER = COUNTER + 1\r    Debug.Print COUNTER * 2\rEnd Sub\r"
    );
}

/// Two operations with a line between them list their own lines; the line
/// between, written by hand, stays as written.
#[test]
fn a_transaction_lists_only_the_lines_it_changes() {
    let dir = scratch("pretty-list-lines");
    std::fs::write(
        dir.join("Module1.bas"),
        "Attribute VB_Name = \"Module1\"\r\nSub Main()\r\n    x=1\r\n    y=2\r\n    z=3\r\nEnd Sub\r\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &dir,
        "edit.transaction",
        json!({"operations": [
            {"kind": "replace_text", "file_path": "Module1", "old_text": "x=1", "new_text": "x=10"},
            {"kind": "replace_text", "file_path": "Module1", "old_text": "z=3", "new_text": "z=30"},
        ]}),
    ));
    assert_eq!(data["pretty_listed"], json!(["Module1"]), "{data:#}");
    assert_eq!(
        read(&dir, "Module1.bas"),
        "Attribute VB_Name = \"Module1\"\r\nSub Main()\r\n    x = 10\r\n    y=2\r\n    z = 30\r\nEnd Sub\r\n"
    );
}

#[test]
fn a_rename_that_adds_a_compile_error_is_refused_with_the_error_in_file_lines() {
    let dir = scratch("rename-breaks");
    let one = "Attribute VB_Name = \"One\"\nPublic Sub Foo()\nEnd Sub\n";
    let two = "Attribute VB_Name = \"Two\"\nPublic Sub Bar()\nEnd Sub\n";
    let caller = "Attribute VB_Name = \"Caller\"\nSub Main()\n    Foo\nEnd Sub\n";
    std::fs::write(dir.join("One.bas"), one).unwrap();
    std::fs::write(dir.join("Two.bas"), two).unwrap();
    std::fs::write(dir.join("Caller.bas"), caller).unwrap();
    let mut sessions = Sessions::default();
    let envelope = run(
        &mut sessions,
        &dir,
        "edit.rename_symbol",
        json!({"symbol": "One.Foo", "new_name": "Bar", "apply": true}),
    );
    // `Foo` in Caller becomes a second `Bar`, which Two also declares.
    assert_eq!(error_code(&envelope), "rename_refused", "{envelope:#}");
    let details = &envelope["errors"][0]["details"];
    assert_eq!(details["reason"], "breaks_compile", "{envelope:#}");
    let new_errors = details["new_errors"].as_array().unwrap();
    assert_eq!(new_errors.len(), 1, "{envelope:#}");
    assert_eq!(new_errors[0]["module"], "Caller");
    assert_eq!(new_errors[0]["line"], 3);
    assert_eq!(new_errors[0]["line_text"], "Bar");
    assert_eq!(read(&dir, "One.bas"), one);
    assert_eq!(read(&dir, "Caller.bas"), caller);
}
