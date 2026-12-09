//! Workspace loading, outline, member source, windows, search and
//! diagnostics on the sample project.

use crate::common;

use calcvba_skills::Sessions;
use common::*;
use serde_json::json;

#[test]
fn workspace_info_maps_every_module_to_its_file() {
    let mut sessions = Sessions::default();
    let data = ok(run(&mut sessions, &sample(), "workspace.info", json!({})));
    assert_eq!(data["kind"], "project_file");
    assert_eq!(data["error_count"], 0);
    let modules = data["projects"][0]["modules"].as_array().unwrap();
    let names: Vec<_> = modules
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Main", "Pricing", "Order"]);
    for module in modules {
        assert!(module["file"].is_string(), "{module}");
        assert_eq!(module["sha256"].as_str().unwrap().len(), 64);
    }
    assert_eq!(file_name(&modules[2]["file"]), "Order.cls");
    assert_eq!(modules[2]["kind"], "class");
}

#[test]
fn a_second_call_reuses_the_loaded_workspace_until_a_file_changes() {
    let dir = sample_copy("warm");
    let mut sessions = Sessions::default();
    let first = run(
        &mut sessions,
        &dir,
        "ctx.outline",
        json!({"module": "Main"}),
    );
    assert_eq!(first["transport"]["workspace"], "cold");
    let second = run(
        &mut sessions,
        &dir,
        "ctx.outline",
        json!({"module": "Main"}),
    );
    assert_eq!(second["transport"]["workspace"], "warm");
    let main = dir.join("Main.bas");
    let text = std::fs::read_to_string(&main).unwrap();
    std::fs::write(&main, text.replace("FormatTotal", "FormatAmount")).unwrap();
    let third = run(
        &mut sessions,
        &dir,
        "ctx.outline",
        json!({"module": "Main"}),
    );
    assert_eq!(third["transport"]["workspace"], "reloaded");
    let names: Vec<_> = third["data"]["modules"][0]["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["Main", "FormatAmount"]);
}

#[test]
fn outline_lines_are_file_lines_past_a_class_header() {
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &sample(),
        "ctx.outline",
        json!({"module": "Order"}),
    ));
    let members = data["modules"][0]["members"].as_array().unwrap();
    let total = members.iter().find(|m| m["name"] == "Total").unwrap();
    assert_eq!(total["kind"], "property_get");
    assert_eq!(total["symbol"], "Order.Total");
    // Order.cls line 24 is `Public Property Get Total() As Currency`.
    assert_eq!(total["line"], 24);
    assert_eq!(total["end_line"], 26);
    let filtered = ok(run(
        &mut sessions,
        &sample(),
        "ctx.outline",
        json!({"kinds": ["function"], "name_contains": "price"}),
    ));
    let found: Vec<_> = filtered["modules"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|m| m["members"].as_array().unwrap().clone())
        .map(|m| m["symbol"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(found, ["Pricing.LinePrice"]);
}

#[test]
fn member_source_by_symbol_unique_name_and_file_line() {
    let mut sessions = Sessions::default();
    let by_symbol = ok(run(
        &mut sessions,
        &sample(),
        "ctx.member_source",
        json!({"symbol": "Pricing.LinePrice"}),
    ));
    let by_name = ok(run(
        &mut sessions,
        &sample(),
        "ctx.member_source",
        json!({"symbol": "lineprice"}),
    ));
    let pricing = sample().join("Pricing.bas");
    let by_line = ok(run(
        &mut sessions,
        &sample(),
        "ctx.member_source",
        json!({"file_path": pricing.to_string_lossy(), "line": 9}),
    ));
    for data in [&by_symbol, &by_name, &by_line] {
        assert_eq!(data["symbol"], "Pricing.LinePrice");
        assert_eq!(data["members"][0]["line"], 8);
        assert_eq!(data["members"][0]["end_line"], 10);
        assert_eq!(
            data["members"][0]["text"],
            "Public Function LinePrice(ByVal quantity As Long, ByVal unitPrice As Currency) As Currency\n    LinePrice = quantity * unitPrice\nEnd Function"
        );
    }
    let body = ok(run(
        &mut sessions,
        &sample(),
        "ctx.member_source",
        json!({"symbol": "Pricing.LinePrice", "mode": "body"}),
    ));
    assert_eq!(
        body["members"][0]["text"],
        "    LinePrice = quantity * unitPrice"
    );
    assert_eq!(body["members"][0]["line"], 9);
}

#[test]
fn member_source_returns_every_accessor_of_a_property() {
    let dir = scratch("accessors");
    std::fs::write(
        dir.join("Counter.cls"),
        "Attribute VB_Name = \"Counter\"\nOption Explicit\nPrivate n As Long\nPublic Property Get Value() As Long\n    Value = n\nEnd Property\nPublic Property Let Value(ByVal v As Long)\n    n = v\nEnd Property\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &dir,
        "ctx.member_source",
        json!({"symbol": "Counter.Value"}),
    ));
    let kinds: Vec<_> = data["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["property_get", "property_let"]);
}

#[test]
fn symbols_reach_locals_and_report_ambiguity_and_absence() {
    let mut sessions = Sessions::default();
    let local = ok(run(
        &mut sessions,
        &sample(),
        "ctx.member_source",
        json!({"symbol": "Main.Main.second"}),
    ));
    assert_eq!(local["members"][0]["kind"], "local");
    assert_eq!(local["members"][0]["text"], "    Dim second As New Order");
    let parameter = ok(run(
        &mut sessions,
        &sample(),
        "ctx.member_source",
        json!({"symbol": "Order.AddLine.quantity"}),
    ));
    assert_eq!(parameter["members"][0]["kind"], "parameter");
    // A local is reached through its procedure only.
    let bare = run(
        &mut sessions,
        &sample(),
        "ctx.member_source",
        json!({"symbol": "quantity"}),
    );
    assert_eq!(error_code(&bare), "symbol_not_found");
    let missing = run(
        &mut sessions,
        &sample(),
        "ctx.member_source",
        json!({"symbol": "Nothing"}),
    );
    assert_eq!(error_code(&missing), "symbol_not_found");
}

#[test]
fn a_name_declared_in_two_modules_is_ambiguous() {
    let dir = scratch("ambiguous");
    std::fs::write(
        dir.join("A.bas"),
        "Attribute VB_Name = \"A\"\nPrivate Sub Helper()\nEnd Sub\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("B.bas"),
        "Attribute VB_Name = \"B\"\nPrivate Sub Helper()\nEnd Sub\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let envelope = run(
        &mut sessions,
        &dir,
        "ctx.member_source",
        json!({"symbol": "Helper"}),
    );
    assert_eq!(error_code(&envelope), "symbol_ambiguous");
    let candidates = envelope["errors"][0]["details"]["candidates"]
        .as_array()
        .unwrap();
    let symbols: Vec<_> = candidates
        .iter()
        .map(|c| c["symbol"].as_str().unwrap())
        .collect();
    assert_eq!(symbols, ["A.Helper", "B.Helper"]);
    let data = ok(run(
        &mut sessions,
        &dir,
        "ctx.member_source",
        json!({"symbol": "B.Helper"}),
    ));
    assert_eq!(data["symbol"], "B.Helper");
}

#[test]
fn read_window_counts_file_lines_and_lists_members() {
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &sample(),
        "ctx.read_window",
        json!({"file_path": "Order", "start_line": 15, "end_line": 16}),
    ));
    assert_eq!(
        data["text"],
        "15: Public Sub AddLine(ByVal item As String, ByVal quantity As Long, ByVal unitPrice As Currency)\n16:     mNet = mNet + LinePrice(quantity, unitPrice)"
    );
    assert_eq!(data["total_lines"], 26);
    assert_eq!(data["members"][0]["symbol"], "Order.AddLine");
}

#[test]
fn search_filters_by_syntax() {
    let mut sessions = Sessions::default();
    let mut search = |input: serde_json::Value| {
        let data = ok(run(&mut sessions, &sample(), "ctx.search_text", input));
        data["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                format!(
                    "{}:{}:{}",
                    m["module"].as_str().unwrap(),
                    m["line"],
                    m["column"]
                )
            })
            .collect::<Vec<_>>()
    };
    // Case-insensitive by default, as VBA names are.
    assert_eq!(
        search(json!({"pattern": "lineprice"})),
        ["Pricing:8:17", "Pricing:9:5", "Order:16:19"]
    );
    assert_eq!(
        search(json!({"pattern": "LinePrice", "syntax_filter": "invocations"})),
        ["Order:16:19"]
    );
    assert_eq!(
        search(json!({"pattern": "LinePrice", "syntax_filter": "declarations"})),
        ["Pricing:8:17"]
    );
    assert_eq!(
        search(json!({"pattern": "order", "syntax_filter": "comments"})),
        ["Main:4:14"]
    );
    assert_eq!(
        search(json!({"pattern": "order", "syntax_filter": "strings"})),
        ["Main:10:24", "Main:14:25", "Order:5:22"]
    );
    assert_eq!(
        search(json!({"pattern": "Total", "whole_word": true, "syntax_filter": "declarations"})),
        ["Order:24:21"]
    );
    assert_eq!(
        search(json!({"pattern": "m(Net|Lines) =", "mode": "regex", "case_sensitive": true})),
        ["Order:16:5", "Order:17:5"]
    );
}

#[test]
fn diagnostics_locate_a_compile_error_in_file_coordinates() {
    let dir = sample_copy("diagnostics");
    let order = dir.join("Order.cls");
    let text = std::fs::read_to_string(&order).unwrap();
    std::fs::write(&order, text.replace("WithVat(mNet)", "WithVatt(mNet)")).unwrap();
    let mut sessions = Sessions::default();
    let data = ok(run(&mut sessions, &dir, "diag.get_diagnostics", json!({})));
    assert_eq!(data["error_count"], 1, "{data:#}");
    let diagnostic = &data["diagnostics"][0];
    assert_eq!(diagnostic["module"], "Order");
    assert_eq!(diagnostic["line"], 25);
    assert_eq!(diagnostic["column"], 13);
    assert_eq!(diagnostic["line_text"], "Total = WithVatt(mNet)");
    let only_main = ok(run(
        &mut sessions,
        &dir,
        "diag.get_diagnostics",
        json!({"module": "Main"}),
    ));
    assert_eq!(only_main["error_count"], 0);
}

#[test]
fn a_folder_of_module_files_is_a_project() {
    let dir = scratch("folder");
    std::fs::write(
        dir.join("Module1.bas"),
        "Attribute VB_Name = \"Module1\"\nPublic Function Twice(ByVal x As Long) As Long\n    Twice = x * 2\nEnd Function\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Thing.cls"),
        "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1  'True\nEND\nAttribute VB_Name = \"Thing\"\nPublic Function Four() As Long\n    Four = Twice(2)\nEnd Function\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let data = ok(run(&mut sessions, &dir, "workspace.info", json!({})));
    assert_eq!(data["kind"], "folder");
    assert_eq!(data["error_count"], 0);
    let outline = ok(run(
        &mut sessions,
        &dir,
        "ctx.outline",
        json!({"module": "Thing"}),
    ));
    assert_eq!(outline["modules"][0]["members"][0]["line"], 6);
}

#[test]
fn input_errors_are_coded() {
    let mut sessions = Sessions::default();
    let unknown = run(&mut sessions, &sample(), "ctx.nothing", json!({}));
    assert_eq!(error_code(&unknown), "unknown_command");
    let bad_param = run(
        &mut sessions,
        &sample(),
        "ctx.outline",
        json!({"modul": "Main"}),
    );
    assert_eq!(error_code(&bad_param), "invalid_args");
    let bad_enum = run(
        &mut sessions,
        &sample(),
        "ctx.search_text",
        json!({"pattern": "x", "syntax_filter": "everything"}),
    );
    assert_eq!(error_code(&bad_enum), "invalid_args");
    let no_module = run(
        &mut sessions,
        &sample(),
        "ctx.outline",
        json!({"module": "Missing"}),
    );
    assert_eq!(error_code(&no_module), "module_not_found");
    let no_workspace = calcvba_skills::run(
        &mut sessions,
        "workspace.info",
        &json!({"workspace_path": "/nonexistent/project"}),
        "test",
    );
    assert_eq!(error_code(&no_workspace), "workspace_not_found");
}

#[test]
fn command_ids_accept_underscores_and_dashes() {
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &sample(),
        "ctx_outline",
        json!({"module": "Main"}),
    ));
    assert_eq!(data["modules"][0]["module"], "Main");
    let envelope = run(
        &mut sessions,
        &sample(),
        "ctx-outline",
        json!({"module": "Main"}),
    );
    assert_eq!(envelope["command_id"], "ctx.outline");
}

#[test]
fn all_diagnostics_list_every_compile_error_past_the_first() {
    let dir = sample_copy("all-errors");
    let order = dir.join("Order.cls");
    std::fs::write(
        &order,
        std::fs::read_to_string(&order)
            .unwrap()
            .replace("WithVat(mNet)", "WithVatt(mNet)"),
    )
    .unwrap();
    let main = dir.join("Main.bas");
    std::fs::write(
        &main,
        std::fs::read_to_string(&main)
            .unwrap()
            .replace("FormatTotal(second.Total)", "FormatTotl(second.Total)"),
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let first = ok(run(&mut sessions, &dir, "diag.get_diagnostics", json!({})));
    assert_eq!(first["error_count"], 1, "{first:#}");
    let all = ok(run(
        &mut sessions,
        &dir,
        "diag.get_diagnostics",
        json!({"all": true}),
    ));
    assert_eq!(all["error_count"], 2, "{all:#}");
    let places: Vec<_> = all["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            format!(
                "{}:{}:{}",
                d["module"].as_str().unwrap(),
                d["line"],
                d["column"]
            )
        })
        .collect();
    assert!(places.contains(&"Order:25:13".to_string()), "{places:?}");
    assert!(places.contains(&"Main:14:35".to_string()), "{places:?}");
    // The first of all is the one Debug > Compile reports.
    assert_eq!(
        all["diagnostics"][0]["message"],
        first["diagnostics"][0]["message"]
    );
}

#[test]
fn all_diagnostics_include_binding_errors_beside_syntax_errors() {
    let dir = scratch("mixed-diagnostics");
    std::fs::write(
        dir.join("Broken.bas"),
        "Attribute VB_Name = \"Broken\"\nSub Unfinished()\n    Dim result As Long\n    result = (2 + 3\nEnd Sub\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Calls.bas"),
        "Attribute VB_Name = \"Calls\"\nOption Explicit\nSub Check()\n    MissingProcedure\nEnd Sub\n",
    )
    .unwrap();
    let mut sessions = Sessions::default();
    let first = ok(run(&mut sessions, &dir, "diag.get_diagnostics", json!({})));
    assert_eq!(first["error_count"], 1, "{first:#}");
    assert_eq!(first["diagnostics"][0]["code"], "SYN-E-PARSE");

    let all = ok(run(
        &mut sessions,
        &dir,
        "diag.get_diagnostics",
        json!({"all": true}),
    ));
    assert_eq!(all["error_count"], 2, "{all:#}");
    assert_eq!(all["diagnostics"][0], first["diagnostics"][0]);
    assert_eq!(
        all["diagnostics"][1]["code"],
        "BIND-E-SUB-OR-FUNCTION-NOT-DEFINED"
    );
    assert_eq!(all["diagnostics"][1]["module"], "Calls");
    assert_eq!(all["diagnostics"][1]["line"], 4);
    assert_eq!(all["diagnostics"][1]["column"], 5);
}
