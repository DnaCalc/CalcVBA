//! Symbols, references and symbol context from the compiler's resolution.

use crate::common;

use calcvba_skills::Sessions;
use common::*;
use serde_json::{Value, json};

fn sites(data: &Value) -> Vec<String> {
    data["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            format!(
                "{}:{}:{}",
                r["module"].as_str().unwrap(),
                r["line"],
                r["column"]
            )
        })
        .collect()
}

#[test]
fn references_by_symbol_cross_modules_and_name_the_member_using_them() {
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_references",
        json!({"symbol": "Pricing.LinePrice"}),
    ));
    assert_eq!(data["symbol"], "Pricing.LinePrice");
    assert_eq!(sites(&data), ["Pricing:9:5", "Order:16:19"]);
    assert_eq!(data["references"][1]["in"], "Order.AddLine");
    assert_eq!(
        data["references"][1]["text"],
        "mNet = mNet + LinePrice(quantity, unitPrice)"
    );
    let with_declaration = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_references",
        json!({"symbol": "VatRate", "include_declaration": true}),
    ));
    assert_eq!(sites(&with_declaration), ["Pricing:4:14", "Pricing:14:26"]);
}

#[test]
fn references_of_a_member_go_through_the_receiver_type() {
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_references",
        json!({"symbol": "Order.AddLine"}),
    ));
    assert_eq!(sites(&data), ["Main:8:11", "Main:9:11", "Main:13:12"]);
    // A text search for AddLine also finds the declaration; references do not.
}

#[test]
fn references_of_locals_parameters_and_classes() {
    let mut sessions = Sessions::default();
    let local = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_references",
        json!({"symbol": "Main.Main.second"}),
    ));
    assert_eq!(sites(&local), ["Main:13:5", "Main:14:47"]);
    let parameter = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_references",
        json!({"symbol": "Order.AddLine.quantity"}),
    ));
    assert_eq!(sites(&parameter), ["Order:16:29"]);
    let class = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_references",
        json!({"symbol": "Order"}),
    ));
    assert_eq!(sites(&class), ["Main:6:18", "Main:7:21", "Main:12:23"]);
}

#[test]
fn references_from_a_position_match_references_by_symbol() {
    let mut sessions = Sessions::default();
    let order = sample().join("Order.cls");
    let data = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_references",
        json!({"file_path": order.to_string_lossy(), "line": 16, "column": 22}),
    ));
    assert_eq!(data["symbol"], "Pricing.LinePrice");
    assert_eq!(sites(&data), ["Pricing:9:5", "Order:16:19"]);
}

#[test]
fn find_symbol_names_the_declaration_or_the_library_member() {
    let mut sessions = Sessions::default();
    let main = sample().join("Main.bas").to_string_lossy().to_string();
    let local = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_symbol",
        json!({"file_path": main, "line": 10, "column": 49}),
    ));
    assert_eq!(local["symbol"], "Main.Main.first");
    assert_eq!(local["key"], "orders.main.main.first");
    assert_eq!(local["kind"], "local");
    assert_eq!(local["type"], "Order");
    assert_eq!(local["declaration"], "Dim first As Order");
    assert_eq!(local["definition"]["line"], 6);
    let class = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_symbol",
        json!({"file_path": main, "line": 6, "column": 20}),
    ));
    assert_eq!(class["symbol"], "Order");
    assert_eq!(class["kind"], "class");
    let library = ok(run(
        &mut sessions,
        &sample(),
        "nav.find_symbol",
        json!({"file_path": main, "line": 18, "column": 20}),
    ));
    assert_eq!(library["kind"], "library_member");
    assert_eq!(library["key"], "vba.strings.format$");
    assert_eq!(library["external"], true);
    let nothing = run(
        &mut sessions,
        &sample(),
        "nav.find_symbol",
        json!({"file_path": main, "line": 19, "column": 2}),
    );
    assert_eq!(error_code(&nothing), "symbol_not_found");
}

#[test]
fn symbol_context_gathers_source_references_calls_and_diagnostics() {
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &sample(),
        "ctx.symbol_context",
        json!({"symbol": "Order.AddLine"}),
    ));
    assert_eq!(data["kind"], "sub");
    assert_eq!(data["definitions"][0]["line"], 15);
    assert_eq!(data["definitions"][0]["end_line"], 18);
    assert_eq!(data["reference_count"], 3);
    assert_eq!(data["used_in"], json!(["Main.Main"]));
    assert_eq!(data["calls"], json!(["Pricing.LinePrice"]));
    assert_eq!(data["module_diagnostics"]["error_count"], 0);
    let main = ok(run(
        &mut sessions,
        &sample(),
        "ctx.symbol_context",
        json!({"symbol": "Main.Main", "max_definition_lines": 2}),
    ));
    assert_eq!(
        main["calls"],
        json!(["Main.FormatTotal", "Order.AddLine", "vba.debug.print"])
    );
    assert_eq!(main["definitions"][0]["truncated"], true);
    assert_eq!(
        main["definitions"][0]["text"],
        "Public Sub Main()\n    Dim first As Order"
    );
}

#[test]
fn property_references_cover_every_accessor() {
    let dir = scratch("property-refs");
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
        "nav.find_references",
        json!({"symbol": "Counter.Value"}),
    ));
    let found = sites(&data);
    assert!(found.contains(&"Module1:4:7".to_string()), "{found:?}");
    assert!(found.contains(&"Module1:5:19".to_string()), "{found:?}");
}

#[test]
fn completions_after_a_dot_are_the_members_of_the_receiver_type() {
    let mut sessions = Sessions::default();
    let main = sample().join("Main.bas").to_string_lossy().to_string();
    // Main.bas line 8: `    first.AddLine "Pens", 3, 1.5`; the caret after `first.`.
    let data = ok(run(
        &mut sessions,
        &sample(),
        "ctx.completions",
        json!({"file_path": main, "line": 8, "column": 11}),
    ));
    let labels: Vec<_> = data["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap().to_string())
        .collect();
    assert!(labels.contains(&"AddLine".to_string()), "{labels:?}");
    assert!(labels.contains(&"Total".to_string()), "{labels:?}");
    assert!(!labels.contains(&"mNet".to_string()), "{labels:?}");
    let filtered = ok(run(
        &mut sessions,
        &sample(),
        "ctx.completions",
        json!({"file_path": main, "line": 8, "column": 11, "prefix": "line"}),
    ));
    assert_eq!(
        filtered["items"],
        json!([{"label": "LineCount", "kind": "property"}])
    );
}

#[test]
fn a_batch_runs_read_only_queries_on_one_workspace() {
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &sample(),
        "query.batch",
        json!({"queries": [
            {"command_id": "ctx.outline", "input": {"module": "Pricing"}},
            {"command_id": "nav.find_references", "input": {"symbol": "Pricing.WithVat"}},
            {"command_id": "edit.rename_symbol", "input": {"symbol": "WithVat", "new_name": "X"}},
            {"command_id": "diag.get_diagnostics"},
            {"command_id": "ctx.read_window", "input": {"file_path": "Main.bas", "start_line": 5, "end_line": 5}},
        ]}),
    ));
    let results = data["results"].as_array().unwrap();
    assert_eq!(results.len(), 5);
    assert_eq!(data["failed"], 1);
    // A module file named from the workspace's folder, whatever the current folder.
    assert_eq!(results[4]["data"]["text"], "5: Public Sub Main()");
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["data"]["total"], 2);
    assert_eq!(results[2]["ok"], false);
    assert_eq!(results[2]["errors"][0]["code"], "invalid_args");
    assert_eq!(results[3]["data"]["error_count"], 0);
}

#[test]
fn call_hierarchy_follows_callers_and_callees() {
    let mut sessions = Sessions::default();
    let up = ok(run(
        &mut sessions,
        &sample(),
        "nav.call_hierarchy",
        json!({"symbol": "Pricing.LinePrice", "direction": "incoming", "max_depth": 3}),
    ));
    // LinePrice <- Pricing.LinePrice (its own result) and Order.AddLine <- Main.Main.
    let incoming = up["incoming"].as_array().unwrap();
    let add_line = incoming
        .iter()
        .find(|c| c["symbol"] == "Order.AddLine")
        .unwrap();
    assert_eq!(add_line["sites"][0]["line"], 16);
    assert_eq!(add_line["callers"][0]["symbol"], "Main.Main");
    assert_eq!(add_line["callers"][0]["sites"].as_array().unwrap().len(), 3);
    assert!(up.get("outgoing").is_none());
    let down = ok(run(
        &mut sessions,
        &sample(),
        "nav.call_hierarchy",
        json!({"symbol": "Main.Main", "direction": "outgoing", "max_depth": 2}),
    ));
    let outgoing = down["outgoing"].as_array().unwrap();
    let names: Vec<_> = outgoing
        .iter()
        .map(|c| c["symbol"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["Order.AddLine", "vba.debug.print", "Main.FormatTotal"]
    );
    assert_eq!(outgoing[0]["calls"][0]["symbol"], "Pricing.LinePrice");
    assert_eq!(outgoing[1]["external"], true);
    assert_eq!(
        outgoing[2]["calls"][0],
        json!({"symbol": "vba.strings.format$", "kind": "library_member", "external": true})
    );
}

#[test]
fn references_include_a_for_loop_counter_and_the_name_after_next() {
    let dir = scratch("for-counter");
    std::fs::write(
        dir.join("Loops.bas"),
        "Attribute VB_Name = \"Loops\"\nSub Count()\n    Dim i As Long\n    For i = 1 To 3\n        Debug.Print i\n    Next i\nEnd Sub\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &dir,
        "nav.find_references",
        json!({"symbol": "Loops.Count.i"}),
    ));
    assert!(
        data["key"].as_str().unwrap().ends_with(".loops.count.i"),
        "{data:#}"
    );
    assert_eq!(sites(&data), ["Loops:4:9", "Loops:5:21", "Loops:6:10"]);
}
