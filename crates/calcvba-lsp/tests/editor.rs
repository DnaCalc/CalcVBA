//! An editor's session with the language server, over its real framing.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;

use calcvba_lsp::{Backend, serve, uri};
use serde_json::{Value, json};

struct Editor {
    to: PipeWriter,
    from: BufReader<PipeReader>,
    /// Messages of the server that no test step has looked at.
    seen: VecDeque<Value>,
    next: u64,
    server: Option<JoinHandle<i32>>,
}

impl Editor {
    fn start(folder: Option<&Path>, backend: Backend) -> Editor {
        Editor::start_watching(folder, backend, false)
    }

    /// An editor that says whether it watches files.
    fn start_watching(folder: Option<&Path>, backend: Backend, watches: bool) -> Editor {
        let (server_in, to) = std::io::pipe().unwrap();
        let (from, server_out) = std::io::pipe().unwrap();
        let server = std::thread::spawn(move || serve(server_in, server_out, backend));
        let mut editor = Editor {
            to,
            from: BufReader::new(from),
            seen: VecDeque::new(),
            next: 0,
            server: Some(server),
        };
        let folders: Vec<Value> = folder
            .iter()
            .map(|f| json!({"uri": uri::from_path(f), "name": "test"}))
            .collect();
        let answer = editor.request(
            "initialize",
            json!({
                "processId": null,
                "capabilities": {"workspace": {
                    "applyEdit": true,
                    "didChangeWatchedFiles": {"dynamicRegistration": watches},
                }},
                "workspaceFolders": folders,
            }),
        );
        assert_eq!(answer["capabilities"]["hoverProvider"], true);
        editor.notify("initialized", json!({}));
        editor
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        write!(self.to, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn read(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert!(
                self.from.read_line(&mut line).unwrap() > 0,
                "the server closed"
            );
            match line.trim().split_once(':') {
                Some((_, value)) => length = value.trim().parse().unwrap(),
                None => break,
            }
        }
        let mut body = vec![0; length];
        self.from.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    fn reply(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let message = self.read();
            if message["id"] == id && message.get("method").is_none() {
                return message;
            }
            self.seen.push_back(message);
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let mut reply = self.reply(method, params);
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["result"].take()
    }

    /// The next message of the server with this method that `wanted` takes.
    fn wait(&mut self, method: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let message = match self.seen.pop_front() {
                Some(message) => message,
                None => self.read(),
            };
            if message["method"] == method && wanted(&message["params"]) {
                return message;
            }
        }
    }

    fn open(&mut self, path: &Path, text: &str) -> String {
        let uri = uri::from_path(path);
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": "vba", "version": 1, "text": text}}),
        );
        uri
    }

    /// Wait for the diagnostics of a document that `wanted` takes: their
    /// messages.
    fn diagnostics(&mut self, uri: &str, wanted: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let message = self.wait("textDocument/publishDiagnostics", |params| {
            params["uri"] == uri && wanted(params["diagnostics"].as_array().unwrap())
        });
        message["params"]["diagnostics"].as_array().unwrap().clone()
    }

    fn exit(mut self) {
        self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        assert_eq!(self.server.take().unwrap().join().unwrap(), 0);
    }
}

fn at(uri: &str, line: u32, character: u32) -> Value {
    json!({"textDocument": {"uri": uri}, "position": {"line": line, "character": character}})
}

fn folder() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "calcvba-lsp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::canonicalize(path).unwrap()
}

const MAIN: &str = "Attribute VB_Name = \"Main\"\r\nOption Explicit\r\n' Größe 😀\r\nPublic Sub Run()\r\n    Dim total As Long\r\n    total = Twice(21)\r\n    Debug.Print total\r\nEnd Sub\r\n";
const MATHS: &str = "Attribute VB_Name = \"Maths\"\r\nOption Explicit\r\nPublic Function Twice(ByVal x As Long) As Long\r\n    Twice = x * 2\r\nEnd Function\r\n";

/// A project of two modules.
fn project() -> PathBuf {
    let folder = folder();
    std::fs::write(
        folder.join("Demo.basproj"),
        "<Project Sdk=\"CalcVBA.Sdk\">\n  <PropertyGroup>\n    <OutputType>HostModule</OutputType>\n    <ProjectName>Demo</ProjectName>\n  </PropertyGroup>\n  <ItemGroup>\n    <Module Include=\"Main.bas\" />\n    <Module Include=\"Maths.bas\" />\n  </ItemGroup>\n</Project>\n",
    )
    .unwrap();
    std::fs::write(folder.join("Main.bas"), MAIN).unwrap();
    std::fs::write(folder.join("Maths.bas"), MATHS).unwrap();
    folder
}

#[test]
fn an_editor_reads_and_navigates_a_project() {
    let folder = project();
    let mut editor = Editor::start(Some(&folder), Backend::Private);
    let main = editor.open(&folder.join("Main.bas"), MAIN);
    let maths = uri::from_path(&folder.join("Maths.bas"));

    let hover = editor.request("textDocument/hover", at(&main, 5, 14));
    let text = hover["contents"]["value"].as_str().unwrap();
    assert!(text.contains("Function Twice(ByVal x As Long)"), "{text}");

    let definition = editor.request("textDocument/definition", at(&main, 5, 14));
    assert_eq!(definition["uri"], maths);
    assert_eq!(
        definition["range"]["start"],
        json!({"line": 2, "character": 16})
    );

    let mut query = at(&main, 5, 14);
    query["context"] = json!({"includeDeclaration": false});
    let references = editor.request("textDocument/references", query);
    let files: Vec<&Value> = references
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["uri"])
        .collect();
    assert_eq!(files.iter().filter(|f| ***f == json!(main)).count(), 1);
    assert_eq!(files.iter().filter(|f| ***f == json!(maths)).count(), 1);

    let marks = editor.request("textDocument/documentHighlight", at(&main, 6, 18));
    assert_eq!(marks.as_array().unwrap().len(), 3, "{marks}");

    let outline = editor.request(
        "textDocument/documentSymbol",
        json!({"textDocument": {"uri": main}}),
    );
    assert_eq!(outline[0]["name"], "Run");
    assert_eq!(outline[0]["kind"], 12);

    let found = editor.request("workspace/symbol", json!({"query": "twi"}));
    assert_eq!(found[0]["location"]["uri"], maths, "{found}");

    let help = editor.request("textDocument/signatureHelp", at(&main, 5, 18));
    assert_eq!(help["activeParameter"], 0);
    assert_eq!(
        help["signatures"][0]["parameters"][0]["label"],
        "ByVal x As Long"
    );

    let tokens = editor.request(
        "textDocument/semanticTokens/full",
        json!({"textDocument": {"uri": main}}),
    );
    let tokens = tokens["data"].as_array().unwrap();
    assert!(tokens.len() > 50 && tokens.len().is_multiple_of(5));

    // Nothing at a place is an answer.
    assert_eq!(
        editor.request("textDocument/hover", at(&main, 1, 3)),
        Value::Null
    );
    let unknown = editor.reply("textDocument/moniker", at(&main, 1, 3));
    assert_eq!(unknown["error"]["code"], -32601);
    editor.exit();
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn edits_are_checked_as_they_are_typed_and_dropped_with_the_document() {
    let folder = project();
    let mut editor = Editor::start(Some(&folder), Backend::Private);
    let main = editor.open(&folder.join("Main.bas"), MAIN);

    // Two changes in one message, the second where the first left the text,
    // after a line with characters outside ASCII.
    editor.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": main, "version": 2},
            "contentChanges": [
                {"range": {"start": {"line": 2, "character": 10}, "end": {"line": 2, "character": 10}}, "text": "\r\n' more"},
                {"range": {"start": {"line": 7, "character": 16}, "end": {"line": 7, "character": 21}}, "text": "totl"},
            ],
        }),
    );
    let errors = editor.diagnostics(&main, |all| !all.is_empty());
    assert_eq!(
        errors[0]["range"],
        json!({"start": {"line": 7, "character": 16}, "end": {"line": 7, "character": 20}}),
        "{errors:?}"
    );

    let items = editor.request("textDocument/completion", at(&main, 6, 12));
    let names: Vec<&str> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(names.contains(&"Twice") && names.contains(&"total"));

    // Closed without saving: the file's text counts again.
    editor.notify(
        "textDocument/didClose",
        json!({"textDocument": {"uri": main}}),
    );
    editor.diagnostics(&main, <[Value]>::is_empty);
    editor.exit();
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_rename_changes_every_module_and_says_why_it_cannot() {
    let folder = project();
    let mut editor = Editor::start(Some(&folder), Backend::Private);
    let main = editor.open(&folder.join("Main.bas"), MAIN);
    let maths = uri::from_path(&folder.join("Maths.bas"));

    let prepared = editor.request("textDocument/prepareRename", at(&main, 5, 14));
    assert_eq!(prepared["placeholder"], "Twice");
    assert_eq!(
        editor.request("textDocument/prepareRename", at(&main, 6, 11)),
        Value::Null,
        "Debug.Print is not the project's"
    );

    let mut rename = at(&main, 5, 14);
    rename["newName"] = json!("Doubled");
    let changes = editor.request("textDocument/rename", rename.clone());
    assert_eq!(changes["changes"][&main].as_array().unwrap().len(), 1);
    assert_eq!(changes["changes"][&maths].as_array().unwrap().len(), 2);

    rename["newName"] = json!("End");
    let refused = editor.reply("textDocument/rename", rename);
    assert_eq!(refused["error"]["code"], -32803);
    editor.exit();
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_line_is_listed_as_the_vbe_does_when_the_caret_leaves_it() {
    let folder = project();
    let mut editor = Editor::start(Some(&folder), Backend::Private);
    let text = MAIN.replace(
        "    Debug.Print total\r\n",
        "    debug.print TOTAL+1\r\n\r\n",
    );
    let main = editor.open(&folder.join("Main.bas"), &text);
    let mut left = at(&main, 7, 0);
    left["ch"] = json!("\n");
    left["options"] = json!({"tabSize": 4, "insertSpaces": true});
    let edits = editor.request("textDocument/onTypeFormatting", left);
    let mut line = "    debug.print TOTAL+1".to_string();
    for edit in edits.as_array().unwrap().iter().rev() {
        assert_eq!(edit["range"]["start"]["line"], 6);
        let place = |end: &str| edit["range"][end]["character"].as_u64().unwrap() as usize;
        line.replace_range(
            place("start")..place("end"),
            edit["newText"].as_str().unwrap(),
        );
    }
    assert_eq!(line, "    Debug.Print total + 1");
    editor.exit();
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_file_in_no_project_is_checked_against_excel() {
    let folder = folder();
    let text = "Attribute VB_Name = \"Loose\"\nOption Explicit\nSub Go()\n    Dim r As Range\n    r.\n    x = 1\nEnd Sub\n";
    let path = folder.join("Loose.bas");
    std::fs::write(&path, text).unwrap();
    let mut editor = Editor::start(None, Backend::Private);
    let loose = editor.open(&path, text);
    editor.diagnostics(&loose, |all| !all.is_empty());
    let items = editor.request("textDocument/completion", at(&loose, 4, 6));
    let items = items["items"].as_array().unwrap();
    assert!(items.iter().any(|i| i["label"] == "Address"), "{items:?}");
    // An editor puts a library's names after the project's own.
    let items = editor.request("textDocument/completion", at(&loose, 5, 4));
    let order = |label: &str| {
        let items = items["items"].as_array().unwrap();
        let item = items.iter().find(|i| i["label"] == label);
        item.unwrap_or_else(|| panic!("no {label}"))["sortText"].clone()
    };
    let (own, library) = (order("r"), order("Excel"));
    assert!(own.as_str() < library.as_str(), "{own} {library}");
    editor.exit();
    std::fs::remove_dir_all(folder).unwrap();
}

/// Another client of the same service: DNA Calc or DNA Kode.
struct Other {
    to: Box<dyn Write + Send>,
    from: BufReader<Box<dyn Read + Send>>,
    next: u64,
}

impl Other {
    fn connect(endpoint: &str) -> Other {
        let (from, to) = calcvba_service::connect(endpoint).unwrap();
        let mut other = Other {
            to,
            from: BufReader::new(from),
            next: 0,
        };
        other.call(
            "initialize",
            json!({"protocol": "1.8", "client": {"name": "other", "version": "0"}}),
        );
        other
    }

    fn call(&mut self, command: &str, args: Value) -> Value {
        self.next += 1;
        let request = json!({"id": self.next, "command": command, "args": args});
        writeln!(self.to, "{request}").unwrap();
        self.to.flush().unwrap();
        let mut line = String::new();
        self.from.read_line(&mut line).unwrap();
        let mut reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        reply["data"].take()
    }
}

#[test]
fn an_editor_and_another_program_work_on_one_text() {
    let folder = project();
    let endpoint = if cfg!(windows) {
        format!(r"\\.\pipe\calcvba-lsp-test-{}", std::process::id())
    } else {
        folder.join("service").to_string_lossy().into_owned()
    };
    {
        let endpoint = endpoint.clone();
        std::thread::spawn(move || {
            calcvba_service::listen(&endpoint, calcvba_service::Server::new()).unwrap();
        });
    }
    while calcvba_service::connect(&endpoint).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut other = Other::connect(&endpoint);
    other.call(
        "workspace.open",
        json!({"path": folder.join("Demo.basproj").to_string_lossy()}),
    );
    // Unsaved there before this editor starts.
    let theirs = MAIN.replace("Twice(21)", "Twice(22)");
    other.call("module.set_text", json!({"module": "Main", "text": theirs}));

    let mut editor = Editor::start(Some(&folder), Backend::Endpoint(endpoint));
    let main = editor.open(&folder.join("Main.bas"), MAIN);
    let change = editor.wait("workspace/applyEdit", |_| true);
    let change = &change["params"]["edit"]["documentChanges"][0];
    assert_eq!(change["textDocument"], json!({"uri": main, "version": 1}));
    assert_eq!(change["edits"][0]["newText"], "2");
    assert_eq!(
        change["edits"][0]["range"]["start"],
        json!({"line": 5, "character": 19})
    );
    // The editor takes it in, and says so as it does for typing.
    editor.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": main, "version": 2},
            "contentChanges": [{"range": change["edits"][0]["range"], "text": "2"}],
        }),
    );

    // Typing here reaches the other program.
    editor.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": main, "version": 3},
            "contentChanges": [{
                "range": {"start": {"line": 1, "character": 15}, "end": {"line": 1, "character": 15}},
                "text": "\r\nOption Base 1",
            }],
        }),
    );
    editor.request("textDocument/hover", at(&main, 6, 14));
    let now = other.call("module.text", json!({"module": "Main"}));
    let ours = theirs.replace("Option Explicit", "Option Explicit\r\nOption Base 1");
    assert_eq!(now["text"], ours);

    // And a later edit there reaches this editor, once.
    let theirs = ours.replace("Debug.Print total", "Debug.Print total + 1");
    other.call("module.set_text", json!({"module": "Main", "text": theirs}));
    let change = editor.wait("workspace/applyEdit", |_| true);
    let change = &change["params"]["edit"]["documentChanges"][0];
    assert_eq!(change["textDocument"]["version"], 3);
    assert_eq!(change["edits"][0]["newText"], " + 1");

    // The editor closes without saving: the other program's text stays.
    editor.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": main, "version": 4},
            "contentChanges": [{"text": theirs}],
        }),
    );
    editor.notify(
        "textDocument/didClose",
        json!({"textDocument": {"uri": main}}),
    );
    editor.exit();
    let now = other.call("module.text", json!({"module": "Main"}));
    assert_eq!(now["text"], theirs);
    std::fs::remove_dir_all(folder).unwrap();
}

/// A folder with a project named VBAProject, whose Module1 has `procedure`.
fn same_named(procedure: &str) -> (PathBuf, String) {
    let folder = folder();
    std::fs::write(
        folder.join("Book.basproj"),
        "<Project><PropertyGroup><ProjectName>VBAProject</ProjectName><OutputType>Library</OutputType></PropertyGroup><ItemGroup><Module Include=\"Module1.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let text = format!(
        "Attribute VB_Name = \"Module1\"\r\nOption Explicit\r\nPublic Function {procedure}() As Long\r\n    {procedure} = 1\r\nEnd Function\r\nPublic Sub Main()\r\n    Debug.Print {procedure}()\r\nEnd Sub\r\n"
    );
    std::fs::write(folder.join("Module1.bas"), &text).unwrap();
    (folder, text)
}

/// Break the document's call, wait for its error, and put it back.
fn is_checked(editor: &mut Editor, uri: &str, text: &str) {
    for (version, text, errors) in [
        (2, text.replace("Debug.Print ", "Debug.Print Missing + "), 1),
        (3, text.to_string(), 0),
    ] {
        editor.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": text}]}),
        );
        editor.diagnostics(uri, |found| found.len() == errors);
    }
}

#[test]
fn two_folders_with_projects_of_one_name_are_apart_in_one_editor() {
    let (one, one_text) = same_named("Total");
    let (two, two_text) = same_named("Total");
    let mut editor = Editor::start(Some(&one), Backend::Private);
    let first = editor.open(&one.join("Module1.bas"), &one_text);
    // Its project file is found beside it.
    let second = editor.open(&two.join("Module1.bas"), &two_text);
    for uri in [&first, &second] {
        let mut place = at(uri, 6, 17);
        let definition = editor.request("textDocument/definition", place.clone());
        assert_eq!(definition["uri"], **uri);
        let uses = editor.request("textDocument/references", place.clone());
        let uses = uses.as_array().unwrap();
        assert_eq!(uses.len(), 3, "{uses:?}");
        assert!(uses.iter().all(|found| found["uri"] == **uri), "{uses:?}");
        place["newName"] = json!("Sum");
        let renamed = editor.request("textDocument/rename", place);
        let changes = renamed["changes"].as_object().unwrap();
        assert_eq!(changes.keys().collect::<Vec<_>>(), [uri]);
        assert_eq!(changes[uri].as_array().unwrap().len(), 3);
    }
    is_checked(&mut editor, &first, &one_text);
    is_checked(&mut editor, &second, &two_text);
    editor.exit();
    std::fs::remove_dir_all(one).unwrap();
    std::fs::remove_dir_all(two).unwrap();
}

#[test]
fn two_editors_of_one_service_have_projects_of_one_name() {
    let (one, one_text) = same_named("First");
    let (two, two_text) = same_named("Second");
    let endpoint = if cfg!(windows) {
        format!(r"\\.\pipe\calcvba-lsp-names-{}", std::process::id())
    } else {
        one.join("service").to_string_lossy().into_owned()
    };
    {
        let endpoint = endpoint.clone();
        std::thread::spawn(move || {
            calcvba_service::listen(&endpoint, calcvba_service::Server::new()).unwrap();
        });
    }
    while calcvba_service::connect(&endpoint).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut left = Editor::start(Some(&one), Backend::Endpoint(endpoint.clone()));
    let mut right = Editor::start(Some(&two), Backend::Endpoint(endpoint));
    let first = left.open(&one.join("Module1.bas"), &one_text);
    let second = right.open(&two.join("Module1.bas"), &two_text);
    for (editor, uri) in [(&mut left, &first), (&mut right, &second)] {
        let uses = editor.request("textDocument/references", at(uri, 6, 17));
        let uses = uses.as_array().unwrap();
        assert_eq!(uses.len(), 3, "{uses:?}");
        assert!(uses.iter().all(|found| found["uri"] == **uri), "{uses:?}");
    }
    is_checked(&mut left, &first, &one_text);
    is_checked(&mut right, &second, &two_text);
    left.exit();
    // The first editor's project went with it; the second's is still there.
    let uses = right.request("textDocument/references", at(&second, 6, 17));
    assert_eq!(uses.as_array().unwrap().len(), 3);
    right.exit();
    std::fs::remove_dir_all(one).unwrap();
    std::fs::remove_dir_all(two).unwrap();
}

#[test]
fn a_file_of_two_projects_stays_in_one_when_a_project_file_changes() {
    for (first, second) in [
        ("Alpha", "Beta"),
        ("VBAProject", "VBAProject"),
        // A name as the server gives a project of one file.
        ("File_1_1", "VBAProject"),
    ] {
        let folder = folder();
        let project = |file: &str, name: &str, module: &str, more: &str| {
            std::fs::write(
                folder.join(file),
                format!("<Project><PropertyGroup><ProjectName>{name}</ProjectName><OutputType>Library</OutputType>{more}</PropertyGroup><ItemGroup><Module Include=\"Shared.bas\"/><Module Include=\"{module}\"/></ItemGroup></Project>"),
            )
            .unwrap();
        };
        // Each project has an Extra of its own, in another file.
        for module in ["One", "Two"] {
            std::fs::write(
                folder.join(format!("{module}.bas")),
                format!("Attribute VB_Name = \"{module}\"\r\nPublic Sub Extra()\r\nEnd Sub\r\n"),
            )
            .unwrap();
        }
        let shared =
            "Attribute VB_Name = \"Shared\"\r\nPublic Sub Main()\r\n    Extra\r\nEnd Sub\r\n";
        std::fs::write(folder.join("Shared.bas"), shared).unwrap();
        project("A.basproj", first, "One.bas", "");
        project("B.basproj", second, "Two.bas", "");

        let mut editor = Editor::start_watching(Some(&folder), Backend::Private, true);
        let uri = editor.open(&folder.join("Shared.bas"), shared);
        let one = uri::from_path(&folder.join("One.bas"));
        let definition = editor.request("textDocument/definition", at(&uri, 2, 6));
        assert_eq!(definition["uri"], *one);
        for (file, name, module) in [
            ("A.basproj", first, "One.bas"),
            ("B.basproj", second, "Two.bas"),
            ("A.basproj", first, "One.bas"),
        ] {
            project(file, name, module, "<!-- changed -->");
            editor.notify(
                "workspace/didChangeWatchedFiles",
                json!({"changes": [{"uri": uri::from_path(&folder.join(file)), "type": 2}]}),
            );
            let definition = editor.request("textDocument/definition", at(&uri, 2, 6));
            assert_eq!(definition["uri"], *one, "after a change of {file}");
        }
        editor.exit();
        std::fs::remove_dir_all(folder).unwrap();
    }
}

// A new module is written first, and the project file that includes it last.
#[test]
fn a_file_opened_alone_moves_to_the_project_that_comes_to_include_it() {
    moves_to_its_project("watched", true);
}

// As in Neovim on Linux.
#[test]
fn it_moves_in_an_editor_that_does_not_watch_files_too() {
    moves_to_its_project("unwatched", false);
}

fn moves_to_its_project(name: &str, watched: bool) {
    let (folder, _) = same_named("Total");
    let endpoint = if cfg!(windows) {
        format!(r"\\.\pipe\calcvba-lsp-{name}-{}", std::process::id())
    } else {
        folder.join("service").to_string_lossy().into_owned()
    };
    {
        let endpoint = endpoint.clone();
        std::thread::spawn(move || {
            calcvba_service::listen(&endpoint, calcvba_service::Server::new()).unwrap();
        });
    }
    while calcvba_service::connect(&endpoint).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut editor =
        Editor::start_watching(Some(&folder), Backend::Endpoint(endpoint.clone()), watched);
    let added = "Attribute VB_Name = \"Added\"\r\nOption Explicit\r\nPublic Sub Use()\r\n    Debug.Print Total()\r\nEnd Sub\r\n";
    let path = folder.join("Added.bas");
    std::fs::write(&path, added).unwrap();
    let uri = editor.open(&path, added);
    editor.diagnostics(&uri, |found| !found.is_empty());
    let mut other = Other::connect(&endpoint);
    let mut projects = || -> Vec<String> {
        let status = other.call("workspace.status", json!({}));
        let all = status["projects"].as_array().unwrap();
        all.iter()
            .map(|p| p["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(projects().len(), 2);

    let file = folder.join("Book.basproj");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        text.replace(
            "</ItemGroup>",
            "<Module Include=\"Added.bas\"/></ItemGroup>",
        ),
    )
    .unwrap();
    if watched {
        editor.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes": [{"uri": uri::from_path(&file), "type": 2}]}),
        );
    }
    let definition = editor.request("textDocument/definition", at(&uri, 3, 17));
    assert_eq!(
        definition["uri"],
        uri::from_path(&folder.join("Module1.bas"))
    );
    editor.diagnostics(&uri, <[Value]>::is_empty);
    // The project it was alone in is closed.
    assert_eq!(projects(), ["VBAProject"]);
    is_checked(&mut editor, &uri, added);
    editor.exit();
    std::fs::remove_dir_all(folder).unwrap();
}

/// A service of its own for a test, that another client can join.
fn listening(folder: &Path, name: &str) -> String {
    let endpoint = if cfg!(windows) {
        format!(r"\\.\pipe\calcvba-lsp-{name}-{}", std::process::id())
    } else {
        folder.join("service").to_string_lossy().into_owned()
    };
    {
        let endpoint = endpoint.clone();
        std::thread::spawn(move || {
            calcvba_service::listen(&endpoint, calcvba_service::Server::new()).unwrap();
        });
    }
    while calcvba_service::connect(&endpoint).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    endpoint
}

impl Other {
    fn projects(&mut self) -> Vec<String> {
        let status = self.call("workspace.status", json!({}));
        let all = status["projects"].as_array().unwrap();
        all.iter()
            .map(|p| p["name"].as_str().unwrap().to_string())
            .collect()
    }
}

const ADDED: &str = "Attribute VB_Name = \"Added\"\r\nOption Explicit\r\nPublic Function Own() As Long\r\n    Own = 2\r\nEnd Function\r\nPublic Sub Use()\r\n    Debug.Print Total()\r\nEnd Sub\r\n";

/// Write VBAProject's file with these modules, and tell an editor that watches.
fn write_project(editor: Option<&mut Editor>, file: &Path, modules: &[&str]) {
    let modules: String = modules
        .iter()
        .map(|module| format!("<Module Include=\"{module}\"/>"))
        .collect();
    let text = format!(
        "<Project><PropertyGroup><ProjectName>VBAProject</ProjectName><OutputType>Library</OutputType></PropertyGroup><ItemGroup>{modules}</ItemGroup></Project>"
    );
    std::fs::write(file, text).unwrap();
    if let Some(editor) = editor {
        editor.file_changed(file);
    }
}

impl Editor {
    fn file_changed(&mut self, file: &Path) {
        self.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes": [{"uri": uri::from_path(file), "type": 2}]}),
        );
    }

    fn change(&mut self, uri: &str, version: u32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": text}]}),
        );
    }

    fn outline(&mut self, uri: &str) -> Vec<String> {
        let found = self.request(
            "textDocument/documentSymbol",
            json!({"textDocument": {"uri": uri}}),
        );
        let found = found.as_array().cloned().unwrap_or_default();
        found
            .iter()
            .map(|symbol| symbol["name"].as_str().unwrap().to_string())
            .collect()
    }
}

#[test]
fn a_file_taken_out_of_its_project_is_checked_by_itself() {
    for watched in [true, false] {
        let (folder, _) = same_named("Total");
        let endpoint = listening(&folder, if watched { "out-watched" } else { "out" });
        let file = folder.join("Book.basproj");
        let path = folder.join("Added.bas");
        std::fs::write(&path, ADDED).unwrap();
        write_project(None, &file, &["Module1.bas", "Added.bas"]);
        let mut editor =
            Editor::start_watching(Some(&folder), Backend::Endpoint(endpoint.clone()), watched);
        let uri = editor.open(&path, ADDED);
        assert_eq!(editor.outline(&uri), ["Own", "Use"]);
        let mut other = Other::connect(&endpoint);
        assert_eq!(other.projects(), ["VBAProject"]);

        write_project(watched.then_some(&mut editor), &file, &["Module1.bas"]);
        assert_eq!(editor.outline(&uri), ["Own", "Use"]);
        let errors = editor.diagnostics(&uri, |found| !found.is_empty());
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0]["message"]
                .as_str()
                .unwrap()
                .contains("not defined")
        );
        assert_eq!(other.projects().len(), 2);

        // Its edits are checked.
        let own = ADDED.replace("Print Total()", "Print Own()");
        editor.change(&uri, 2, &own);
        editor.diagnostics(&uri, <[Value]>::is_empty);
        let missing = ADDED.replace("Print Total()", "Print Total() + Missing");
        editor.change(&uri, 3, &missing);
        editor.diagnostics(&uri, |found| !found.is_empty());

        // Put back, it is the project's again, with the text not saved yet.
        write_project(
            watched.then_some(&mut editor),
            &file,
            &["Module1.bas", "Added.bas"],
        );
        let definition = editor.request("textDocument/definition", at(&uri, 6, 17));
        assert_eq!(
            definition["uri"],
            uri::from_path(&folder.join("Module1.bas"))
        );
        editor.diagnostics(&uri, |found| {
            found.len() == 1 && found[0]["message"].as_str().unwrap().contains("Missing")
        });
        assert_eq!(other.projects(), ["VBAProject"]);
        editor.change(&uri, 4, ADDED);
        editor.diagnostics(&uri, <[Value]>::is_empty);
        editor.exit();
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[test]
fn a_module_another_program_removes_is_checked_by_itself() {
    let (folder, _) = same_named("Total");
    let endpoint = listening(&folder, "removed");
    let file = folder.join("Book.basproj");
    let path = folder.join("Added.bas");
    std::fs::write(&path, ADDED).unwrap();
    write_project(None, &file, &["Module1.bas", "Added.bas"]);
    let mut editor =
        Editor::start_watching(Some(&folder), Backend::Endpoint(endpoint.clone()), true);
    let uri = editor.open(&path, ADDED);
    assert_eq!(editor.outline(&uri), ["Own", "Use"]);
    let mut other = Other::connect(&endpoint);
    other.call(
        "module.remove",
        json!({"project": "VBAProject", "module": "Added"}),
    );
    // The server hears of it between two requests.
    let outline = json!({"textDocument": {"uri": uri}});
    let start = std::time::Instant::now();
    while editor.reply("textDocument/documentSymbol", outline.clone())["result"][0]["name"] != "Own"
        || other.projects().len() != 2
    {
        assert!(start.elapsed().as_secs() < 20, "it has no outline");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let errors = editor.diagnostics(&uri, |found| !found.is_empty());
    assert!(
        errors[0]["message"]
            .as_str()
            .unwrap()
            .contains("not defined")
    );
    assert_eq!(editor.outline(&uri), ["Own", "Use"]);
    editor.change(&uri, 2, &ADDED.replace("Print Total()", "Print Own()"));
    editor.diagnostics(&uri, <[Value]>::is_empty);
    editor.change(&uri, 3, ADDED);
    editor.diagnostics(&uri, |found| !found.is_empty());

    // The project read again from its file has it.
    editor.file_changed(&file);
    editor.diagnostics(&uri, <[Value]>::is_empty);
    assert_eq!(editor.outline(&uri), ["Own", "Use"]);
    assert_eq!(other.projects(), ["VBAProject"]);
    editor.exit();
    std::fs::remove_dir_all(folder).unwrap();
}

// The module is in a folder of the folder the editor has open, or in none that it has open,
// where an editor that watches files reports nothing.
#[test]
fn a_new_project_file_takes_in_the_files_already_open() {
    for (name, opened, watches) in [
        ("new-watched", true, true),
        ("new-unwatched", true, false),
        ("new-outside", false, true),
    ] {
        let top = folder();
        let folder = top.join("Code");
        std::fs::create_dir(&folder).unwrap();
        let endpoint = listening(&top, name);
        let total = folder.join("Module1.bas");
        std::fs::write(
            &total,
            "Attribute VB_Name = \"Module1\"\r\nPublic Function Total() As Long\r\nEnd Function\r\n",
        )
        .unwrap();
        let path = folder.join("Added.bas");
        std::fs::write(&path, ADDED).unwrap();
        let mut editor = Editor::start_watching(
            opened.then_some(top.as_path()),
            Backend::Endpoint(endpoint.clone()),
            watches,
        );
        let reported = opened && watches;
        let uri = editor.open(&path, ADDED);
        editor.diagnostics(&uri, |found| !found.is_empty());
        let mut other = Other::connect(&endpoint);
        assert_eq!(other.projects().len(), 1);

        let file = folder.join("Book.basproj");
        let joins = |editor: &mut Editor, other: &mut Other| {
            let start = std::time::Instant::now();
            loop {
                let found = editor.request("textDocument/definition", at(&uri, 6, 17));
                if found["uri"] == uri::from_path(&total) {
                    break;
                }
                // Without a report the server looks for new files once a second.
                let waited = start.elapsed().as_secs();
                assert!(!reported && waited < 20, "{name}: {found}");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            editor.diagnostics(&uri, <[Value]>::is_empty);
            assert_eq!(other.projects(), ["VBAProject"], "{name}");
        };
        let both = ["Module1.bas", "Added.bas"];
        write_project(reported.then_some(&mut editor), &file, &both);
        joins(&mut editor, &mut other);

        // The project found this way is read again when its file changes.
        write_project(reported.then_some(&mut editor), &file, &["Module1.bas"]);
        assert_eq!(editor.outline(&uri), ["Own", "Use"]);
        editor.diagnostics(&uri, |found| !found.is_empty());
        write_project(reported.then_some(&mut editor), &file, &both);
        joins(&mut editor, &mut other);

        // Deleted and made again, it is new again.
        std::fs::remove_file(&file).unwrap();
        if reported {
            editor.file_changed(&file);
        }
        assert_eq!(editor.outline(&uri), ["Own", "Use"]);
        editor.diagnostics(&uri, |found| !found.is_empty());
        write_project(reported.then_some(&mut editor), &file, &both);
        joins(&mut editor, &mut other);
        editor.exit();
        std::fs::remove_dir_all(top).unwrap();
    }
}
