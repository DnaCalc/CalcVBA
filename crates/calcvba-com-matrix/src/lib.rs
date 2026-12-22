//! The COM call matrix: how the source binds a call, times what the call carries. Each cell is
//! one small VBA module; a test runs it on every engine and in every host and gives the answers
//! to [`judge`]. CalcVBA runs the cells in `calcvba-host`'s tests, and an embedding host runs
//! the same ones in its own.
//!
//! [`Server::Dictionary`] is `Scripting.Dictionary`: registered on Windows, a portable class
//! elsewhere. [`Server::TestServer`] is `tools/CalcVba.TestEventServer`, which only a Windows
//! machine that registered it has.
//!
//! A cell's expected value comes from VBA without COM (a value put in and read back is the value
//! a plain Variant holds), from an answer Excel has already given, or, where neither settles it,
//! is [`Expected::AskExcel`]: every run must then agree, and the answer is a question for Excel.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Server {
    Dictionary,
    TestServer,
}

impl Server {
    pub fn prog_id(self) -> &'static str {
        match self {
            Self::Dictionary => "Scripting.Dictionary",
            Self::TestServer => "OxVba.TestEventServer",
        }
    }
    /// The reference the early-bound cells need: its name, LIBID, major and minor version.
    pub fn library(self) -> (&'static str, &'static str, u16, u16) {
        match self {
            Self::Dictionary => ("Scripting", "{420B2830-E718-11CF-893D-00A0C9054228}", 1, 0),
            Self::TestServer => (
                "CalcVba_TestEventServer",
                "{E2A30001-0001-0001-0001-000000000001}",
                1,
                0,
            ),
        }
    }
    fn typed(self) -> String {
        match self {
            Self::Dictionary => "Scripting.Dictionary".into(),
            Self::TestServer => format!("{}.TestEventServer", self.library().0),
        }
    }
}

/// How the source names the member and holds the object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Binding {
    Early,
    Object,
    Variant,
    CallByName,
    DefaultEarly,
    DefaultObject,
    DefaultVariant,
    BangEarly,
    BangObject,
}

impl Binding {
    const NAMED: [Self; 4] = [Self::Early, Self::Object, Self::Variant, Self::CallByName];
    const ITEM: [Self; 9] = [
        Self::Early,
        Self::Object,
        Self::Variant,
        Self::CallByName,
        Self::DefaultEarly,
        Self::DefaultObject,
        Self::DefaultVariant,
        Self::BangEarly,
        Self::BangObject,
    ];
    /// Whether the cell needs the server's type library.
    pub fn is_early(self) -> bool {
        matches!(self, Self::Early | Self::DefaultEarly | Self::BangEarly)
    }
    /// `Dim d` without an object in it.
    fn declare(self, server: Server) -> String {
        match self {
            Self::Early | Self::DefaultEarly | Self::BangEarly => {
                format!("    Dim d As {}\n", server.typed())
            }
            Self::Object | Self::CallByName | Self::DefaultObject | Self::BangObject => {
                "    Dim d As Object\n".into()
            }
            Self::Variant | Self::DefaultVariant => "    Dim d As Variant\n".into(),
        }
    }
    fn make(self, server: Server) -> String {
        let new = if self.is_early() {
            format!("New {}", server.typed())
        } else {
            format!("CreateObject(\"{}\")", server.prog_id())
        };
        format!("{}    Set d = {new}\n", self.declare(server))
    }
    /// The item at key `k`, read.
    fn item(self) -> &'static str {
        match self {
            Self::Early | Self::Object | Self::Variant => "d.Item(\"k\")",
            Self::CallByName => "CallByName(d, \"Item\", VbGet, \"k\")",
            Self::DefaultEarly | Self::DefaultObject | Self::DefaultVariant => "d(\"k\")",
            Self::BangEarly | Self::BangObject => "d!k",
        }
    }
    /// The statement that puts `x` at key `k`.
    fn put_item(self, set: bool) -> String {
        match (self, set) {
            (Self::CallByName, false) => "CallByName d, \"Item\", VbLet, \"k\", x".into(),
            (Self::CallByName, true) => "CallByName d, \"Item\", VbSet, \"k\", x".into(),
            (_, false) => format!("{} = x", self.item()),
            (_, true) => format!("Set {} = x", self.item()),
        }
    }
    /// A method called for its effect.
    fn call(self, member: &str, args: &str) -> String {
        match (self, args.is_empty()) {
            (Self::CallByName, true) => format!("CallByName d, \"{member}\", VbMethod"),
            (Self::CallByName, false) => format!("CallByName d, \"{member}\", VbMethod, {args}"),
            (_, true) => format!("d.{member}"),
            (_, false) => format!("d.{member} {args}"),
        }
    }
    /// A method called for its value.
    fn value(self, member: &str, args: &str) -> String {
        match (self, args.is_empty()) {
            (Self::CallByName, true) => format!("CallByName(d, \"{member}\", VbMethod)"),
            (Self::CallByName, false) => format!("CallByName(d, \"{member}\", VbMethod, {args})"),
            (_, true) => format!("d.{member}"),
            (_, false) => format!("d.{member}({args})"),
        }
    }
    fn get(self, member: &str) -> String {
        match self {
            Self::CallByName => format!("CallByName(d, \"{member}\", VbGet)"),
            _ => format!("d.{member}"),
        }
    }
    fn put(self, member: &str, value: &str) -> String {
        match self {
            Self::CallByName => format!("CallByName d, \"{member}\", VbLet, {value}"),
            _ => format!("d.{member} = {value}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expected {
    /// The text the function returns, with `Err.Number` after the bar.
    Answer(String),
    /// The function returns `got|want|error`: the first two are equal and the error is 0.
    AsWithoutCom,
    /// VBA refuses the module at compile time.
    CompileError,
    AskExcel(&'static str),
}

#[derive(Debug, Clone)]
pub struct Cell {
    pub server: Server,
    pub binding: Binding,
    pub shape: &'static str,
    /// The body of a function `Go` that returns a String.
    pub body: String,
    /// The source of a class module named `Sink`.
    pub class: Option<String>,
    pub expected: Expected,
}

impl Cell {
    pub fn name(&self) -> String {
        format!("{:?} {:?} {}", self.server, self.binding, self.shape)
    }
}

/// A project that runs some cells: a standard module with one function for each cell.
pub struct Program {
    pub server: Server,
    /// The project refers to the server's type library.
    pub early: bool,
    pub source: String,
    /// The source of a class module named `Sink`.
    pub class: Option<String>,
    /// The cells, by their place in the matrix, each with its function's name.
    pub functions: Vec<(usize, String)>,
}

impl Program {
    fn new(cells: &[Cell], places: &[usize]) -> Self {
        let first = &cells[places[0]];
        let mut source = SHOW.to_string();
        let mut functions = Vec::new();
        for &at in places {
            let name = format!("Cell{at}");
            // The body's `Go` is its return variable.
            let _ = write!(
                source,
                "Public Function {name}() As String\n    Dim Go As String\n{}    {name} = Go\nEnd Function\n",
                cells[at].body
            );
            functions.push((at, name));
        }
        Self {
            server: first.server,
            early: first.binding.is_early(),
            source,
            class: first.class.clone(),
            functions,
        }
    }
}

/// Run every cell with `run`, which gives an outcome for each function of a program, or one
/// for the whole program when it does not start. Cells that share a binding share a program;
/// a cell that may not compile has its own.
pub fn run_all(
    cells: &[Cell],
    run: impl Fn(&Program) -> Result<Vec<Outcome>, Outcome> + Sync,
) -> Vec<Outcome> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut shared: BTreeMap<(Server, Binding), Vec<usize>> = BTreeMap::new();
    for (at, cell) in cells.iter().enumerate() {
        let alone = cell.class.is_some()
            || matches!(
                cell.expected,
                Expected::CompileError | Expected::AskExcel(_)
            );
        if alone {
            groups.push(vec![at]);
        } else {
            shared
                .entry((cell.server, cell.binding))
                .or_default()
                .push(at);
        }
    }
    // The large programs first, so that the threads finish together.
    groups.splice(0..0, shared.into_values());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let share = || {
        let mut answers = Vec::new();
        while let Some(places) = groups.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        {
            match run(&Program::new(cells, places)) {
                Ok(outcomes) => answers.extend(places.iter().copied().zip(outcomes)),
                Err(outcome) if places.len() == 1 => answers.push((places[0], outcome)),
                // One cell stops the others: find it.
                Err(_) => {
                    for &at in places {
                        let one = run(&Program::new(cells, &[at]));
                        answers.push((at, one.map_or_else(|why| why, |mut all| all.remove(0))));
                    }
                }
            }
        }
        answers
    };
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(4);
    let mut answers: Vec<(usize, Outcome)> = std::thread::scope(|scope| {
        let running: Vec<_> = (0..threads)
            .map(|_| {
                std::thread::Builder::new()
                    .stack_size(64 << 20)
                    .spawn_scoped(scope, share)
                    .expect("a thread for the matrix")
            })
            .collect();
        running
            .into_iter()
            .flat_map(|thread| thread.join().expect("the matrix thread"))
            .collect()
    });
    answers.sort_by_key(|(at, _)| *at);
    assert_eq!(answers.len(), cells.len(), "every cell has one outcome");
    answers.into_iter().map(|(_, outcome)| outcome).collect()
}

/// `Show` describes a value without asking its default member.
const SHOW: &str = "\
Option Explicit
Private Function Show(ByVal v As Variant) As String
    If IsObject(v) Then
        If v Is Nothing Then Show = \"Nothing\" Else Show = TypeName(v)
    ElseIf IsArray(v) Then
        Show = TypeName(v) & LBound(v) & \"..\" & UBound(v)
        If UBound(v) >= LBound(v) Then Show = Show & \"=\" & Show(v(LBound(v))) & \",\" & Show(v(UBound(v)))
    ElseIf IsEmpty(v) Or IsNull(v) Or IsError(v) Then
        Show = TypeName(v)
    Else
        Show = TypeName(v) & \":\" & CStr(v)
    End If
End Function
";

/// Values a property carries: a name, the statements that make `x`, and whether it takes `Set`.
const VALUES: &[(&str, &str, bool)] = &[
    ("Empty", "Dim x As Variant", false),
    ("Null", "Dim x As Variant: x = Null", false),
    ("Integer", "Dim x As Integer: x = -32768", false),
    ("Long", "Dim x As Long: x = 2147483647", false),
    ("Byte", "Dim x As Byte: x = 255", false),
    ("Boolean", "Dim x As Boolean: x = True", false),
    ("Single", "Dim x As Single: x = 1.5", false),
    ("Double", "Dim x As Double: x = -1234.0625", false),
    (
        "Currency",
        "Dim x As Currency: x = 922337203685477.5807@",
        false,
    ),
    (
        "Decimal",
        "Dim x As Variant: x = CDec(\"79228162514264337593543950335\")",
        false,
    ),
    ("Date", "Dim x As Date: x = #2/29/2024 6:30:00 PM#", false),
    ("String", "Dim x As String: x = \"text\"", false),
    ("empty String", "Dim x As String", false),
    (
        "String beyond ANSI",
        "Dim x As String: x = \"a\" & ChrW(&H4E2D) & ChrW(&HD83D) & ChrW(&HDE00) & ChrW(0) & \"z\"",
        false,
    ),
    (
        "fixed-length String",
        "Dim x As String * 4: x = \"ab\"",
        false,
    ),
    ("Error value", "Dim x As Variant: x = CVErr(2042)", false),
    (
        "Variant array",
        "Dim x As Variant: x = Array(1, \"two\", Null)",
        false,
    ),
    (
        "Long array",
        "Dim x() As Long: ReDim x(3 To 5): x(3) = 7: x(5) = 9",
        false,
    ),
    (
        "String array",
        "Dim x(1 To 2) As String: x(1) = \"a\": x(2) = \"b\"",
        false,
    ),
    (
        "two-dimensional array",
        "Dim x As Variant: ReDim x(1 To 2)",
        false,
    ),
    (
        "Object",
        "Dim x As Collection: Set x = New Collection",
        true,
    ),
    ("Nothing", "Dim x As Object", true),
    (
        "outside object",
        "Dim x As Object: Set x = CreateObject(\"Scripting.Dictionary\")",
        true,
    ),
];

/// Every cell of a server that this binding can write in VBA.
pub fn cells(server: Server) -> Vec<Cell> {
    let mut cells = Vec::new();
    match server {
        Server::Dictionary => {
            for binding in Binding::ITEM {
                value_cells(binding, &mut cells);
            }
            for binding in Binding::NAMED {
                dictionary_cells(binding, &mut cells);
            }
        }
        Server::TestServer => {
            for binding in Binding::NAMED {
                test_server_cells(binding, &mut cells);
            }
            event_cells(&mut cells);
        }
    }
    cells
}

fn value_cells(binding: Binding, cells: &mut Vec<Cell>) {
    for (shape, make, set) in VALUES {
        let make = make.replace(": ", "\n    ");
        let put = binding.put_item(*set);
        let assign = if *set { "Set " } else { "" };
        let item = binding.item();
        let new = binding.make(Server::Dictionary);
        cells.push(Cell {
            server: Server::Dictionary,
            binding,
            shape,
            body: format!(
                "{new}    Dim r As Variant\n    {make}\n    On Error Resume Next\n    \
                 {put}\n    {assign}r = {item}\n    \
                 Go = Show(r) & \"|\" & Show(x) & \"|\" & Err.Number\n"
            ),
            class: None,
            expected: Expected::AsWithoutCom,
        });
    }
}

struct Rows<'a> {
    server: Server,
    binding: Binding,
    cells: &'a mut Vec<Cell>,
}

impl Rows<'_> {
    /// Statements that leave an answer in `Go`; the harness adds the error number.
    fn row(&mut self, shape: &'static str, statements: &str, expected: Expected) {
        let new = self.binding.make(self.server);
        self.raw(shape, &format!("{new}{statements}"), expected);
    }
    fn raw(&mut self, shape: &'static str, statements: &str, expected: Expected) {
        let mut body = String::new();
        for line in statements.lines() {
            let _ = writeln!(body, "    {}", line.trim());
        }
        self.cells.push(Cell {
            server: self.server,
            binding: self.binding,
            shape,
            body: format!("    On Error Resume Next\n{body}    Go = Go & \"|\" & Err.Number\n"),
            class: None,
            expected,
        });
    }
}

fn answer(text: &str) -> Expected {
    Expected::Answer(text.into())
}

/// Late binding finds a mistake when the call is made; early binding when the module compiles.
fn late(binding: Binding, text: &str) -> Expected {
    if binding.is_early() {
        Expected::CompileError
    } else {
        answer(text)
    }
}

fn dictionary_cells(binding: Binding, cells: &mut Vec<Cell>) {
    let b = binding;
    let by_name = b == Binding::CallByName;
    let mut rows = Rows {
        server: Server::Dictionary,
        binding,
        cells,
    };
    let has = b.value("Exists", "\"a\"");
    let count = b.get("Count");
    let add = b.call("Add", "\"a\", 1");
    // Methods and their arguments.
    rows.row(
        "method, positional",
        &format!("{add}\nGo = {has} & {count}"),
        answer("True1|0"),
    );
    if !by_name {
        let named = b.call("Add", "Key:=\"a\", Item:=1");
        rows.row(
            "method, named",
            &format!("{named}\nGo = {has} & {count}"),
            answer("True1|0"),
        );
        let turned = b.call("Add", "Item:=1, Key:=\"a\"");
        rows.row(
            "method, named out of order",
            &format!("{turned}\nGo = {has} & {count}"),
            answer("True1|0"),
        );
        rows.row(
            "method, unknown name",
            &b.call("Add", "Key:=\"a\", Thing:=1"),
            late(b, "|448"),
        );
        rows.row(
            "method with Call",
            &format!("Call d.Add(\"a\", 1)\nGo = {has}"),
            answer("True|0"),
        );
    }
    rows.row(
        "method without arguments",
        &format!("{add}\n{}\nGo = {count}", b.call("RemoveAll", "")),
        answer("0|0"),
    );
    rows.row(
        "method, one argument missing",
        &b.call("Add", "\"a\""),
        late(b, "|449"),
    );
    rows.row(
        "method, one argument too many",
        &b.call("Add", "\"a\", 1, 2"),
        late(b, "|450"),
    );
    rows.row(
        "method, an argument left out",
        &b.call("Add", "\"a\", "),
        match b {
            Binding::CallByName => Expected::CompileError,
            _ => Expected::AskExcel(
                "d.Add \"a\", with the second argument left empty after the comma",
            ),
        },
    );
    // A method takes a variable by reference and Dictionary does not change it.
    rows.row(
        "method, variables",
        &format!(
            "Dim k As String, v As Double\nk = \"a\"\nv = 2.5\n{}\nGo = k & v & {}",
            b.call("Add", "k, v"),
            b.value("Exists", "k")
        ),
        answer("a2.5True|0"),
    );
    rows.row(
        "method, value forced by brackets",
        &format!(
            "Dim k As String\nk = \"a\"\n{}\nGo = {has}",
            b.call("Add", "(k), (1)")
        ),
        answer("True|0"),
    );
    rows.row(
        "method called for its value as a statement",
        &format!("{}\nGo = {count}", b.call("Exists", "\"a\"")),
        answer("0|0"),
    );
    // Properties.
    rows.row(
        "property Get and Let",
        &format!(
            "{}\nGo = {}",
            b.put("CompareMode", "1"),
            b.get("CompareMode")
        ),
        answer("1|0"),
    );
    rows.row(
        "property Let of a read-only property",
        &b.put("Count", "3"),
        match b {
            Binding::Early => Expected::CompileError,
            _ => Expected::AskExcel(
                "d.Count = 3, Count being read-only, on Object, Variant and CallByName",
            ),
        },
    );
    rows.row(
        "property Let, write-only, with an argument",
        &format!(
            "{add}\n{}\nGo = {has} & {}",
            if by_name {
                "CallByName d, \"Key\", VbLet, \"a\", \"b\""
            } else {
                "d.Key(\"a\") = \"b\""
            },
            b.value("Exists", "\"b\"")
        ),
        answer("FalseTrue|0"),
    );
    rows.row(
        "property Get of an absent item",
        &format!("Dim r As Variant\nr = {}\nGo = Show(r) & {count}", b.item()),
        answer("Empty1|0"),
    );
    // Arrays and loops.
    rows.row(
        "array result",
        &format!(
            "{add}\nGo = Show({}) & Show({})",
            b.value("Keys", ""),
            b.value("Items", "")
        ),
        answer("Variant()0..0=String:a,String:aVariant()0..0=Integer:1,Integer:1|0"),
    );
    rows.row(
        "empty array result",
        &format!("Go = Show({})", b.value("Keys", "")),
        answer("Variant()0..-1|0"),
    );
    if !by_name {
        rows.row(
            "array result indexed without parentheses",
            &format!("{add}\nGo = d.Keys(0)"),
            Expected::AskExcel("d.Keys(0), Keys taking no argument"),
        );
        rows.row(
            "method, the first argument left out",
            "d.Add , 1",
            Expected::AskExcel("d.Add , 1"),
        );
        rows.row(
            "array result indexed at once",
            &format!("{add}\nGo = d.Keys()(0)"),
            if b.is_early() {
                answer("a|0")
            } else {
                Expected::AskExcel("d.Keys()(0) through Object and Variant")
            },
        );
        rows.row(
            "For Each",
            &format!(
                "Dim k As Variant\n{add}\nd.Add 2, 3\nFor Each k In d\nGo = Go & Show(k)\nNext k"
            ),
            answer("String:aInteger:2|0"),
        );
        rows.row(
            "With block, item named after a bang",
            "With d\n!a = 1\n!a = !a + 1\nSet ![b c] = New Collection\nGo = Show(!a) & Show(![b c]) & .Count\nEnd With",
            answer("Integer:2Collection2|0"),
        );
        rows.row(
            "With block",
            "With d\n.Add \"a\", 1\n.Item(\"a\") = .Item(\"a\") + 1\nGo = .Item(\"a\") & .Count\nEnd With",
            answer("21|0"),
        );
    }
    rows.row(
        "For Each over an array result",
        &format!(
            "Dim k As Variant\n{add}\nFor Each k In {}\nGo = Go & Show(k)\nNext k",
            b.value("Items", "")
        ),
        answer("Integer:1|0"),
    );
    // Errors.
    rows.row(
        "server error 457",
        &format!("{add}\n{add}\nGo = {count}"),
        answer("1|457"),
    );
    rows.row(
        "server error 32811",
        &b.call("Remove", "\"ghost\""),
        answer("|32811"),
    );
    rows.row(
        "error text and source",
        &format!("{add}\n{add}\nGo = Err.Description"),
        answer("This key is already associated with an element of this collection|457"),
    );
    rows.row(
        "an error does not stay for the next call",
        &format!("{add}\n{add}\nErr.Clear\n{}", b.call("Add", "\"b\", 1")),
        answer("|0"),
    );
    rows.row(
        "unknown member",
        &b.call("NoSuchMember", ""),
        late(b, "|438"),
    );
    rows.row(
        "unknown property Get",
        &format!("Go = {}", b.get("NoSuchMember")),
        late(b, "|438"),
    );
    rows.row(
        "unknown property Let",
        &b.put("NoSuchMember", "1"),
        late(b, "|438"),
    );
    let declare = b.declare(Server::Dictionary);
    if b != Binding::Variant {
        // Excel's CallByName on Nothing raises 5 (dc-q6brh.20).
        let number = if by_name { "|5" } else { "|91" };
        rows.raw(
            "call on Nothing",
            &format!("{declare}{add}"),
            answer(number),
        );
    } else {
        rows.raw("call on Empty", &format!("{declare}{add}"), answer("|424"));
        rows.raw(
            "call on Nothing",
            &format!("{declare}Set d = Nothing\n{add}"),
            answer("|91"),
        );
        rows.raw(
            "call on a number",
            &format!("{declare}d = 5\n{add}"),
            answer("|424"),
        );
    }
    // Identity.
    rows.row(
        "the same object after a round trip",
        &format!(
            "Dim o As Object\nSet o = d\n{}\nGo = ({} Is d)\n{}",
            b.call("Add", "\"a\", o"),
            if by_name {
                "CallByName(d, \"Item\", VbGet, \"a\")"
            } else {
                "d.Item(\"a\")"
            },
            b.call("RemoveAll", "")
        ),
        answer("True|0"),
    );
    rows.row(
        "TypeName and TypeOf",
        "Go = TypeName(d) & (TypeOf d Is Object)",
        answer("DictionaryTrue|0"),
    );
}

fn test_server_cells(binding: Binding, cells: &mut Vec<Cell>) {
    let b = binding;
    let by_name = b == Binding::CallByName;
    let mut rows = Rows {
        server: Server::TestServer,
        binding,
        cells,
    };
    rows.row(
        "no arguments",
        &format!("Go = Show({})", b.value("Ping", "")),
        answer("Long:42|0"),
    );
    rows.row(
        "two Longs",
        &format!("Go = Show({})", b.value("SumPair", "2, 3")),
        answer("Long:5|0"),
    );
    rows.row(
        "arguments that need converting",
        &format!("Go = Show({})", b.value("SumPair", "\"2\", 3.0")),
        answer("Long:5|0"),
    );
    rows.row(
        "an argument that does not convert",
        &format!("Go = Show({})", b.value("SumPair", "\"two\", 3")),
        answer("|13"),
    );
    if !by_name {
        rows.row(
            "named out of order",
            "Go = Show(d.SumPair(rhs:=3, lhs:=2))",
            answer("Long:5|0"),
        );
    }
    rows.row(
        "ByRef Long",
        &format!(
            "Dim n As Long\nn = 41\n{}\nGo = Show(n)",
            b.call("Increment", "n")
        ),
        answer("Long:42|0"),
    );
    rows.row(
        "ByRef, value forced by brackets",
        &format!(
            "Dim n As Long\nn = 41\n{}\nGo = Show(n)",
            b.call("Increment", "(n)")
        ),
        answer("Long:41|0"),
    );
    rows.row(
        "ByRef Long, a Variant variable",
        &format!(
            "Dim n As Variant\nn = 41&\n{}\nGo = Show(n)",
            b.call("Increment", "n")
        ),
        match b {
            Binding::Early => Expected::CompileError,
            _ => Expected::AskExcel("a ByRef Long parameter given a Variant that holds a Long"),
        },
    );
    rows.row(
        "ByRef Long, an Integer variable",
        &format!(
            "Dim n As Integer\nn = 41\n{}\nGo = Show(n)",
            b.call("Increment", "n")
        ),
        match b {
            Binding::Early => Expected::CompileError,
            _ => Expected::AskExcel("a ByRef Long parameter given an Integer variable"),
        },
    );
    rows.row(
        "ParamArray",
        &format!("Go = Show({})", b.value("SumParamArray", "1, 2, 3")),
        Expected::AskExcel("SumParamArray(1, 2, 3) of the test server"),
    );
    rows.row(
        "array argument",
        &format!(
            "Dim a(2 To 4) As Long\na(2) = 7\nGo = {}",
            b.value("DescribeArrayShape", "a")
        ),
        answer("rank=1;len=3;lb=2;ub=4;first=7|0"),
    );
    rows.row(
        "object argument",
        &format!(
            "Go = {} & {}",
            b.value("IsSelf", "d"),
            b.value("IsSelf", "Nothing")
        ),
        answer("TrueFalse|0"),
    );
    rows.row(
        "object result",
        &format!("Go = ({} Is d)", b.value("ReturnSelfObject", "")),
        answer("True|0"),
    );
    rows.row(
        "array result",
        &format!("Go = Show({})", b.value("ReturnLongArray", "")),
        answer("Variant()0..2=Long:4,Long:6|0"),
    );
    rows.row(
        "Decimal result",
        &format!("Go = Show({})", b.value("ReturnDecimalObject", "")),
        answer("Decimal:-123.45|0"),
    );
}

/// `WithEvents` has one form: a class with a typed variable.
fn event_cells(cells: &mut Vec<Cell>) {
    let typed = Server::TestServer.typed();
    let class = format!(
        "Option Explicit\nPublic WithEvents Source As {typed}\nPublic Log As String\n\
         Private Sub Source_OnSimpleEvent()\n    Log = Log & \"simple;\"\nEnd Sub\n\
         Private Sub Source_OnValueChanged(ByVal value As Long)\n    Log = Log & value & \";\"\nEnd Sub\n\
         Private Sub Source_OnPairChanged(ByVal a As Long, ByVal b As Long)\n    Log = Log & a & \",\" & b & \";\"\nEnd Sub\n"
    );
    let start = format!(
        "    Dim d As {typed}\n    Dim s As Sink\n    Set d = New {typed}\n    Set s = New Sink\n    \
         On Error Resume Next\n    Set s.Source = d\n"
    );
    for (shape, statements, expected) in [
        (
            "events without arguments",
            "d.FireSimpleEvent\n    d.FireSimpleEvent\n",
            "simple;simple;|0",
        ),
        (
            "event arguments",
            "d.FireValueChanged 7\n    d.FirePairChanged 1\n",
            "7;1,2;|0",
        ),
        (
            "events stop after Set Nothing",
            "d.FireValueChanged 7\n    Set s.Source = Nothing\n    d.FireValueChanged 8\n",
            "7;|0",
        ),
    ] {
        cells.push(Cell {
            server: Server::TestServer,
            binding: Binding::Early,
            shape,
            body: format!("{start}    {statements}    Go = s.Log & \"|\" & Err.Number\n"),
            class: Some(class.clone()),
            expected: answer(expected),
        });
    }
}

/// What one run of a cell gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Answer(String),
    CompileError(String),
    /// The host or engine does not run it: a named gap.
    Gap(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Right,
    /// The runs agree; Excel has not been asked.
    Agree,
    Gap,
    RunsDiffer,
    Wrong,
}

/// Judge the runs of one cell, each named for its host and engine.
pub fn judge(cell: &Cell, runs: &[(String, Outcome)]) -> Verdict {
    let kind = |outcome: &Outcome| match outcome {
        // The compiler's words may differ with the host's libraries; that it refuses may not.
        Outcome::CompileError(_) => Outcome::CompileError(String::new()),
        other => other.clone(),
    };
    if runs.iter().any(|(_, run)| matches!(run, Outcome::Gap(_))) {
        return Verdict::Gap;
    }
    if runs
        .windows(2)
        .any(|two| kind(&two[0].1) != kind(&two[1].1))
    {
        return Verdict::RunsDiffer;
    }
    let Some((_, first)) = runs.first() else {
        return Verdict::Gap;
    };
    let right = match (&cell.expected, first) {
        (Expected::AskExcel(_), _) => return Verdict::Agree,
        (Expected::CompileError, Outcome::CompileError(_)) => true,
        (Expected::Answer(want), Outcome::Answer(got)) => want == got,
        (Expected::AsWithoutCom, Outcome::Answer(got)) => {
            let parts: Vec<&str> = got.split('|').collect();
            matches!(parts[..], [got, want, "0"] if got == want && !got.is_empty())
        }
        _ => false,
    };
    if right {
        Verdict::Right
    } else {
        Verdict::Wrong
    }
}

/// The matrix as text: the counts, then every cell that is not right.
#[derive(Default)]
pub struct Report {
    counts: BTreeMap<Verdict, usize>,
    lines: Vec<String>,
}

impl Report {
    pub fn add(&mut self, cell: &Cell, runs: &[(String, Outcome)]) -> Verdict {
        let verdict = judge(cell, runs);
        *self.counts.entry(verdict.clone()).or_default() += 1;
        if verdict != Verdict::Right {
            let mut line = format!("{verdict:?}: {}: expected {:?}", cell.name(), cell.expected);
            for (who, outcome) in runs {
                let _ = write!(line, "\n    {who}: ");
                let _ = match outcome {
                    Outcome::Answer(text) => write!(line, "{text}"),
                    Outcome::CompileError(why) => {
                        write!(line, "compile error, {}", why.lines().next().unwrap_or(""))
                    }
                    Outcome::Gap(why) => write!(line, "not run, {why}"),
                };
            }
            self.lines.push(line);
        }
        verdict
    }
    pub fn count(&self, verdict: Verdict) -> usize {
        self.counts.get(&verdict).copied().unwrap_or(0)
    }
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let total: usize = self.counts.values().sum();
        write!(f, "COM matrix: {total} cells")?;
        for (verdict, count) in &self.counts {
            write!(f, ", {count} {verdict:?}")?;
        }
        writeln!(f)?;
        for line in &self.lines {
            writeln!(f, "{line}")?;
        }
        Ok(())
    }
}
