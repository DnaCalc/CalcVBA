# CalcVBA

CalcVBA, in the DnaCalc/CalcVBA repository, is a Rust implementation of Office VBA,
especially Excel VBA. It supports embedding in DNA Calc and compiling VBA into
other useful forms. The runtime is single threaded. Cross-platform support is
practical where the host services exist; native COM interop is Windows specific.
VBA UserForms belong in CalcForms/OxForms; VB6 forms and old VB6 projects are
outside the project scope.

The implementation is substantial and still incomplete. See the
[current architecture](docs/ARCHITECTURE.md) for the code layout and limits.

## Build and check

Install stable Rust, Git and PowerShell 7. Windows COM/native tests also use
the Windows SDK; opt-in Excel comparisons need an installed Excel.

```powershell
cargo build --workspace
./scripts/check.ps1
```

The check runs fmt, strict Clippy and workspace tests. Four optional COM record
fixtures register type libraries and are excluded, so ordinary checks leave
COM registrations alone. Live Office tests are opt-in. Tests cover compiler and
runtime behaviour, VM3/JIT comparisons, captured VBA observations and controlled
native COM fixtures. Test inputs live with their tests, in `conformance/`, or
in `oracle/`; generated observations go under `temp/`.

A crate's integration tests are one test binary, to keep `target/` and link time
small: add a test file as a module of `tests/it/` and list it in
`tests/it/main.rs` (or, while a crate has a single test file, in that file). Run
one module with `cargo test -p <crate> --test it <module>::`. A file stays its own
binary only when it needs its own process, and says why at its top.

Before each commit: `git pull --no-rebase`, run the check, review the diff,
commit and push. Use [AGENTS.md](AGENTS.md) and the [charter](CHARTER.md) for
contributor guidance. Track real behaviour gaps in beads.

## Run VBA

Create `hello.bas`:

```vb
Sub Main()
    Debug.Print "Hello from CalcVBA"
End Sub
```

```powershell
cargo run -p calcvba-cli -- run hello.bas --backend vm3
cargo run -p calcvba-cli -- run hello.bas --backend jit
cargo run -p calcvba-cli -- run-project project.basproj --backend vm3
```

Both backends consume typed CalcVBA IR. The JIT compiles with Cranelift and refuses
unsupported programs before execution; it never silently falls back to VM3.
Use `--help` for current CLI options and `--diagnostic-format json` for tools.

## Packages and hosts

```powershell
cargo run -p calcvba-cli -- build project.basproj --target OxImage --out-dir out
cargo run -p calcvba-cli -- run-image out/ProjectName.oxi --backend jit
cargo run -p calcvba-cli -- build project.basproj --target ComServer --out-dir out
```

`.oxi` packages contain the compiled project closure. ComServer emits a
runtime-backed Windows COM DLL and type library. It uses VM3 by default and
uses the JIT when the project sets `<RuntimeFlavor>Jit</RuntimeFlavor>`. The
[COM DLL example](examples/comserver) checks source Instancing, class factories
and an early-bound client in an existing owned Excel, with temporary private
per-user registration.
NativeLibrary emits a Windows x64 DLL or a GNU/Linux x86-64 shared object. Exe
emits a standalone compiled executable for the same platform. ComExe emits a
compiled local COM server with class factories, a dual Automation interface and
an owning STA message loop. Started with `/regserver` it registers its classes and
type library for the current user, so that `CreateObject` finds them, and with
`/unregserver` it removes them. Keep the `.tlb` and `.native-com.json` beside it.
Its public boundaries support scalar numeric/Boolean values, BSTRs and Variants
(ByVal, ByRef, results and properties, including arrays), including ByRef
parameters, Optional Variant parameters (an omitted one arrives as Missing and the
member's own IsMissing decides), and Object parameters and results that are
foreign COM objects. Returning a project instance (`Set Self = Me`) fails with
E_NOINTERFACE, and passing a server's own object back into one of its Object
parameters keeps that instance alive until shutdown; both are open. Optional
parameters of other types, exported events and custom interfaces are refused.

ComLibrary emits a compiled in-process COM server: on GNU/Linux x86-64 a shared
object `<Project>.so`, with `<Project>.comserver.json` (class and interface
identities, ProgIDs and members) and `<Project>.idl` beside it. It exports
`DllGetClassObject` and `DllCanUnloadNow`, and needs no registry, type library
or system COM: a host loads it, asks for a class object by CLSID and calls
`IClassFactory::CreateInstance`. An instance is the project object itself, one
COM object: it answers `IUnknown`, `IDispatch` and its class's dual interface
with one pointer and one reference count, the vtable entries past `IDispatch`
are the compiled members, and its last `Release` runs `Class_Terminate`.
`IDispatch` is answered from the class's own metadata: `GetIDsOfNames` resolves
member and parameter names, `Invoke` converts each argument to the parameter's
type by VBA's conversions, writes ByRef parameters back, takes named and
omitted Optional arguments, and reports a VBA error in `EXCEPINFO`. A member
that returns `Me` or another of the server's objects gives the client that
object, a client's object passed back in is the instance itself, and a class
that is PublicNotCreatable is reached through such members. A public class
that another class `Implements` is a further COM interface of that class's
instances: `QueryInterface` by its IID gives a second vtable of the same
object, whose entries are the class's compiled `Interface_Member` procedures.
A member calls an object its client hands it as VBA calls any `Object`: late
bound on that object's own `IDispatch` (methods, property get and put, named
and ByRef arguments, its default member, `For Each` over its enumerator, the
object's error as the VBA error), and the object may call the server back
while the member waits. Where a value is wanted of such an object (an
operator, a conversion, a `Let`), its default member is read for it. Two
compiled libraries in one process work with each other's objects this way:
a string, an object or an array one of them made is used and freed by the
other.
The parameter and result types are ComExe's. The first thread to call the library owns it; other
threads' calls return `RPC_E_WRONG_THREAD`, and an object they release runs
its `Class_Terminate` when the owner next calls a class object, `Invoke` or
`DllCanUnloadNow`. The Windows DLL of the same target waits on rebuilt Windows
templates.

```powershell
cargo run -p calcvba-cli -- build examples/native/scalars/NativeScalars.basproj --target NativeLibrary --out-dir out
cargo run -p calcvba-cli -- build examples/native/comexe/NativeCounter.basproj --target ComExe --out-dir out
cargo run -p calcvba-cli -- build examples/native/comlibrary/Ledger.basproj --target ComLibrary --out-dir out
```

`scripts/test-native-com-exe-variant.ps1 -ServerDirectory out -Directory temp/comexe-variant-proof`
checks the private Boxer server (`examples/native/comexe/Boxer.basproj`:
Variant, Optional Variant and Object boundaries) with an early-bound C# client.
`scripts/test-native-com-exe.ps1 -ServerDirectory out -Directory temp/comexe-proof`
checks the private Counter server with early-bound C#, VM3, JIT and AOT clients,
then unregisters its HKCU entries. Add `-OracleSession <owned-session>` to check
the same server with Office in an existing owned Excel session.

On Windows a COM component can lie beside a program without being registered: name its
assembly in `<Program>.exe.manifest`, and `CreateObject` finds the ProgIDs that
assembly's manifest gives before the registered ones.

`Debug.Print` writes to standard error. A program reads its input and writes its
output with `FileSystemObject.GetStandardStream(StdIn)` and `(StdOut)`. On Windows
that is Microsoft's own class. Under `run` on other systems the streams are UTF-8,
or UTF-16 when `Unicode` is True; an Exe built there can't call a FileSystemObject's
members yet.

On GNU/Linux x86-64, NativeLibrary writes `<Project>.so` and Exe writes
`<Project>`. The shipped ELF templates require glibc 2.39 or later. Shared-library
calls use the System V AMD64 ABI and resolve exports by name. The map retains
descriptor ordinals. Numeric widths, BSTR and UTF-16 boundaries, and
`ErrorPolicy=HResult` use the same project descriptors. Free Linux BSTR results
and error strings with `CalcVbaFreeBstr` from the same shared object. The
[template design](docs/spec/NATIVE_EXPORT_PE_TEMPLATE_V1.md#linux-x86-64-elf)
lists the current ELF limits.

The installed CLI patches its embedded template without invoking Rust or a
linker. Each named export calls a compiled procedure directly. The initial
boundary supports ByVal/ByRef Byte, Integer, Long, LongLong/LongPtr, Single,
Double, Currency, Date and Boolean, with direct procedure calls
and typed Abs/Sqr library helpers. CLng/CDbl/CBool specialize numeric operands.
Long integer division/modulo and Boolean/Long bitwise operators are compiled.
Calls may cross standard modules, with up to 32 arguments and 128 active native
frames. Referenced source projects link into the same image, retaining separate
globals, class identities and error sources. The Windows template has owning
boundary operations for BSTR strings, terminated UTF-16/ANSI inputs, native UDTs,
typed SAFEARRAYs, Automation Variants and COM object references.
Module and Static state initialize on the first call, outside the loader lock.
The DLL binds to that calling thread; calls from other threads leave caller
storage alone and report error 1444. Unhandled errors return zero, or an HRESULT
with a trailing result pointer under ErrorPolicy=HResult. CalcVbaGetLastError
returns the number and optional caller-owned source/description BSTRs.
CalcVbaGetLastErrorHelp retrieves retained dynamic Err.Raise help file/context.
Call CalcVbaShutdown on that thread before unloading to release module owners.
Some reachable constructs are still refused; see the
[native design](docs/spec/NATIVE_EXPORT_PE_TEMPLATE_V1.md) for limits.
Generated code uses baseline
x64 instructions; unsupported reachable code is refused.
`scripts/build-native-template.ps1` rebuilds the shipped template for developers.
The execution census runs deterministic parameterless conformance procedures on
VM3, JIT and AOT, recording agreed/disagreed/not-run results with local values,
globals, returns and errors. It excludes host-dependent calls and bounds each
owned worker; missing project context remains explicit:

```powershell
cargo run -p calcvba-build --example native_execution_census -- conformance temp/execution-census
```

Projects with `OutputType=Exe` and a parameterless `Sub Main` build to a standalone
executable with `--target Exe`. This Windows example uses an early-bound COM reference.

```powershell
cargo run -p calcvba-cli -- build examples/native/exe/Hello.basproj --target Exe --out-dir out
./out/Hello.exe
```

The executable uses the same compiled procedure bodies and runtime helpers as
native DLL output, including early-bound COM references. Startup calls Main,
reports unhandled VBA errors to stderr, and releases project state on its owning
thread. Debug.Print also writes to stderr. User builds need no Rust toolchain,
linker, interpreter or JIT.

`scripts/run-native-export-clients.ps1 -Excel` compares a single batch through
C, CalcVBA Declare (both backends) and one owned Excel instance. CalcVBA has no
XLL-specific target or runtime support.
`scripts/run-native-interop-clients.ps1` checks the owning boundary cases. Its
`-OracleSession` option submits the entire batch to an existing owned Excel
started by `scripts/run-native-export-oracle-session.ps1`; a `stop` file closes it.
`scripts/run-native-wide-clients.ps1` also checks narrow storage, 64-bit integer
precision, floating/currency/date signatures, explicit casts and overflow.
The [plain VBA XLL example](examples/native/xll) uses general native pointer and
Declare support for its XLOPER12 UDT, registration table and callbacks.
`scripts/run-native-xll-clients.ps1 -OracleSession <session>` checks both
25 worksheet calls in that existing Excel and measures batch call costs.
The ordinary VBA library converts rich Variants, arrays, errors, missing/nil
and references; `-DnaCalcPath <dna-calc-desktop.exe>` also compares the shared
cases in DNA Calc's XLL host.

The [UDF wrapper generator](tools/calcvba-udf) reads bound signatures and writes
ordinary VBA shims, a registration table, NativeExport entries and a native XLL:
`cargo run -p calcvba-udf -- --project Functions.basproj --out generated`.
`scripts/run-udf-wrapper-oracle.ps1 -OracleSession <session> -Directory <new-directory>`
compares a COM-backed project with ordinary VBA in that existing Excel process.

Hosts use [`calcvba-host-api`](crates/calcvba-host-api) and
[`calcvba-host`](crates/calcvba-host). They supply application objects and type
information; Excel's Range/Application/WorksheetFunction model belongs to the
host. Bound procedures avoid repeated name lookup. Sessions retain globals,
Static variables, errors and objects. DNA Calc uses invocation slices, read
views, execution budgets, code ownership across reload and checked handles;
these remain part of the embedding API. See
[hosting](docs/spec/HOSTING_AND_EARLY_BINDING.md) and
[project files](docs/spec/BASPROJ_SPEC_V1.md).

Criterion benchmarks remain available with
`cargo bench -p calcvba-differential --bench jit_m4_baseline`.

## Excel comparisons

`oracle/` contains VBA probes and captured return values.
`crates/calcvba-host/tests/support/` contains source fixtures used by the native
hosting and saved-XLSM tests. The `run-typed-*-oracle.ps1`,
`run-automatic-events-oracle.ps1` and `run-xlsm-project-oracle.ps1` scripts compare
those tests with real Excel. Build the host's test executable with
`cargo test -p calcvba-host --test it --no-run`, then pass its path through
`-RuntimeTestExecutable`. The scripts record owned process identities, start a
PID-scoped UIA dialog handler before compiling/running, and compile through
VBE Debug -> Compile. They do not change Trust Center, macro security, Excel
COM registrations or HKLM. Cleanup must stay restricted to recorded processes.

VBA behaviour is decided by public specifications and reproducible black-box
Office observations. VM3 is the reference interpreter for the JIT; observed
Excel differences become regression tests. Existing engine behaviour is not a
substitute for VBA compatibility.

The source parity runner reports JSON lines. Use `inspect` for
source trees, project files and workbook VBA extraction. It binds and compiles
the inputs without executing VBA. Supply the owning project for a class or
form. Use `compare` for explicitly reviewed source or project files with a
parameterless entry. `procedures` runs each parameterless procedure in a fresh
instance of the entry project. Rows identify the procedure and return slot and
compare typed values, array bounds and elements, UDT fields, Err and host
output. Argument requirements, opaque values and denied host operations are
reported explicitly. On Linux, `files` additionally maps the C: drive to a
private scratch folder per run and compares directories and file bytes.
`cells` records typed writes to a portable sheet fixture exposed as
`CalcVBA.ParitySheet` with `WriteCell` taking a Long row, Long column and value.
`excel` binds against a portable in-memory Excel host stub (`ThisWorkbook`,
`Application`, `Worksheet`, `Range`, `WorksheetFunction`) per backend run.

```sh
cargo run -p calcvba-differential --example source_parity -- inspect examples
cargo run -p calcvba-differential --example source_parity -- compare reviewed-probe.bas
cargo run -p calcvba-differential --example source_parity -- procedures reviewed-project.basproj
cargo run -p calcvba-differential --example source_parity -- files reviewed-file-probe.bas
cargo run -p calcvba-differential --example source_parity -- cells reviewed-cell-probe.bas
cargo run -p calcvba-differential --example source_parity -- excel reviewed-excel-probe.bas
```


## Office files and source folders

`calcvba-office` reads VBA directly from `.xlsm`, `.xlsb`, `.xlam`, `.xls`
and standalone `vbaProject.bin` on supported Rust platforms. It preserves source
attributes, module roles, ordered references, project properties and forms.
Hosts can pass `project.to_manifest()` to `calcvba_host::Module::load_project`.
External referenced VBA projects require the host's project graph and host
object models still come from the host.

```powershell
cargo run -p calcvba-cli -- inspect-vba book.xlsm
cargo run -p calcvba-cli -- export-vba book.xlsm --out-dir source
# Edit the UTF-8 .bas/.cls/.frm files, retaining their Attribute lines.
cargo run -p calcvba-cli -- write-vba book.xlsm --project source/VBAProject.basproj --out changed.xlsm
```

The folder uses `CalcVBA.Sdk` and VBE source/form formats. Its Codepage controls
write-back conversion; characters that cannot round-trip are refused before
output is written. Saving replaces source streams and invalidates compiled
caches so Office recompiles. Locked projects, encrypted Office packages and signed
write-back are refused. Existing output paths are refused. See the
[project format](docs/spec/BASPROJ_SPEC_V1.md) for persistence details.

`scripts/run-office-project-oracle.ps1` runs all 33 saved round 14–15 projects
on VM3 and the JIT, then checks edited projects in all four Office formats and
VBE form import. Pass a new `-Directory`, calcvba-host's built `it` test
executable as `-RuntimeTestExecutable`, and the built CLI as `-CliPath`.
The complete batch reuses one recorded, owned Excel process.

## Using CalcVBA crates in another application

The crates are MIT and are not on crates.io; depend on them through git at a
commit you pin, or through a path in a checkout:

```toml
[dependencies]
calcvba-ovba = { git = "https://github.com/DnaCalc/CalcVBA.git", rev = "<commit>" }
```

Pick the smallest crate that does the job:

- `calcvba-ovba` reads and writes the VBA project container (`vbaProject.bin`
  in `.docm`, `.xlsm` and `.pptm`): the compound file, MS-OVBA compression, the
  `dir` stream and module source. It has no file, process or thread access, two
  small dependencies (`encoding_rs`, `codepage`) and builds for
  `wasm32-unknown-unknown`. `read_project` lists modules (name, kind, source
  offset, source length) and decodes a module's source on request; nothing is
  compiled or run. `write_project` authors a project from source.
- `calcvba-office` adds Office packages (zip), source folders and write-back,
  for tools that open files on disk.
- The compiler and runtime crates (`calcvba-syntax`, `calcvba-bind`,
  `calcvba-ir`, `calcvba-host`) are for hosts that run VBA. Run VBA only on
  the thread that owns the project; compilation may use other threads.

## License

[MIT](LICENSE).
