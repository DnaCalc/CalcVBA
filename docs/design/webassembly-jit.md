# The JIT on WebAssembly

CalcVBA's JIT also produces WebAssembly, in a program that is WebAssembly itself: a browser worker,
or a WASI program in a host that supplies the three functions below. This note says how it works,
what was decided and why, what it does not do, and what comes next.

## What it does

VBA compiles as on the desktop: the same optimized IR, the same plan, inlining and frameless calls,
the same runtime helpers. Only the last step differs. `calcvba-wasm-code` takes Cranelift's IR
and writes WebAssembly instead of machine code. Everything above it is
shared, so a mistake fixed or a shape made faster in the JIT counts on every platform.

```
VBA source -> OxIR -> plan, lowering -> Cranelift IR -+-> optimize -> machine code (cranelift-jit)
                                                      +-> WebAssembly  (calcvba-wasm-code)
```

`WasmModule` implements `cranelift_module::Module`, so `calcvba-jit` uses it under the name
`JITModule`. Functions defined together become one WebAssembly module. The page instantiates it at
once, with **the memory and the function table of the running program**. A compiled function's address
is its place in that table. That is what a Rust function pointer is on WebAssembly too, so Rust calls
compiled code and compiled code calls the runtime helpers through ordinary pointers, and pointers to
strings, arrays and Variants mean the same on both sides.

The program needs three things from its host: add places to the function table, instantiate a
module, empty places. A program built with wasm-bindgen turns on the feature `bindgen-host` and
needs no more; it is linked with `--growable-table`. With the feature `imported-host` they are
imports named `calcvba_code` ([code.mjs](../../examples/browser/code.mjs) supplies them), and
`set_host` takes any other; then `--export-table` is needed as well. Without a host `BackendPolicy::Automatic` selects VM3 as before, and an explicit
request for the JIT fails.

## Decisions

**Translate Cranelift's IR, not OxIR.** A second lowering from OxIR would produce nicer
WebAssembly (locals per variable, structured loops) but would repeat most of the 60,000 lines of `calcvba-jit`, where nearly
every mistake so far was a VBA rule, not a machine rule. The translation is about 2,300 lines, knows no
VBA, and gets the JIT's test suites as its own.

**Compile while running, not ahead of time.** NetWasm (.NET code to WebAssembly) was the model to
consider. It compiles a closed program ahead of time and links in only the runtime it reaches. Its
documentation was read, not its code, whose compiler licence is not permissive. Its form fits
DNA Calc's own forms, whose VBA is known when DNA Calc is built: no compiler in the download and no
compile time at the start. It does not fit a workbook's VBA, which exists only when the person opens
it. The second needs the first version; the first can reuse its translator, with one addition: the
JIT writes addresses of metadata, literals and helpers into code as numbers, and a module made
ahead of time needs those as relocations. It would also give Windows machines without permission to
make code a fast path. It is the largest of the next steps.

**Loops stay loops.** WebAssembly has no jump, only blocks and loops. `flow.rs` rebuilds them from
the control flow graph with the dominator tree method (N. Ramsey, "Beyond Relooper", ICFP 2022).
Jumps into the middle of a loop need more. `Resume` and `On Error GoTo` make them from code that
rarely runs, to any statement. An innermost loop gets a copy of its body for them, which does the
rest of one pass and goes on to the loop, so the loop itself is entered at its start only. Loops
around it are entered through their headers, which look at a number first. The handler is reached
through a loop with a jump table around the procedure. A `GoTo` into a loop puts the loop's start
behind that table too, and such a loop is slow. A counting loop takes 1.3 times as long in a
procedure with an error handler as in one without; before the copies it was 2.2.

**Cranelift does not optimize.** The engine does that itself. With Cranelift's optimizer in front of it
the 25 programs below took 23% more time, first calls 11% more, and compiling 350 small
procedures about a quarter more.

**Rarely used branches are marked** in the standard section `metadata.code.branch_hint`, so that the
engine keeps values in registers on the usual path. Chrome reads it; Node 22 needs
`--experimental-wasm-branch-hinting`.

**Locals are shared.** V8 gives every local a place in the frame of a call, so values that cross
blocks share locals when they don't live at the same time. Without that, deep recursion ended the
program.

**Stack slots live in memory of their own.** Compiled code gives helpers addresses of stack slots, and WebAssembly's own stack has no
addresses. So `stack.rs` keeps 2.2 MB. The engine doesn't tell how much of its own stack is left, so
each call also takes room there for its locals, by a measured estimate of V8's frames, and calls
through Rust count too. Error 28 ("Out of stack space") then comes from the same check as on the
desktop, before the engine's default stack of about 1 MB is full.

**The target is described as `pulley32`.** Cranelift's optimizer and builder want a target. This is
its only one with 32-bit addresses. Nothing is compiled for it.

**Pointers are 32 bits, slots 64.** Cells keep the Windows x64 sizes on wasm32
([portability.md](portability.md)), so `calcvba-jit` has `POINTER`, the type of an address. A slot holds an address in its
low half. A 64-bit load of an address is a mistake which only this target shows.

**Signatures are checked in debug builds.** A machine doesn't notice a helper called with another
signature than it has. WebAssembly stops, saying only that some signature is wrong. In a debug build
each call to a constant address is compared with the function there when the module is made, and a
test does the same for every declared helper.

## Runs that wait

A MsgBox or a form on a page has its answer only later, so the run parks at the call
(`calcvba_hal::wait`). VM3 leaves its loop and keeps its frames. The JIT's frames are on the stack,
so a run that may wait gets a stack of its own and leaves that (`calcvba-jit/src/waiting.rs`). On
the desktop the `corosensei` crate changes stacks. In a browser that is what JSPI does
(`WebAssembly.promising` and `WebAssembly.Suspending`; Chrome and Edge since version 137), with the
stack in memory changed along (`calcvba-wasm-code/src/coroutine.rs`).

- **The host's frames are never on a parked stack.** The host asks to wait and returns an error, as
  on VM3; then the run parks, and makes the call again when it is resumed. A handler or a nested
  procedure that the host delivers runs on another stack, for the same reason.
- **What a run entered on its thread goes with it**: its policies, its event executor and what its
  calls may do. While it is parked the thread is as it was before the run.
- **Giving a run up resumes it with an end**, so that its frames let go of what they hold. No
  handler and no `Class_Terminate` runs, as on VM3. The same happens to a handler that the host
  leaves parked when it answers the call that raised the event.
- **A page enters the program with `coroutine::enter`** where macros start or go on, for example in
  its message handler. No JavaScript may be on the stack between that and the run. The program
  is linked with `-Clink-arg=--export=__stack_pointer` as well. While a run is on its own stack the
  entry waits for it; only microtasks can come in between. Outside `enter`, and in one inside
  another, a run cannot wait, go on or be given up: it stays parked, and one that is dropped
  there leaks its stack.
- **After a trap the page starts the program anew.** A Rust panic is one, because the program is
  built without unwinding. Nothing on any stack was dropped, so nothing in that memory can be
  relied on.
- **A run in slices parks between two instructions** (`wait::slices`), so that the host can look for
  a person who wants to stop it. Compiled code asks for more at the start and the end of a procedure
  and before each pass of a loop, when it has fewer steps left than the blocks up to the next such
  place can use (`calcvba-jit/src/slices.rs`). The call is in a cold block outside of the loop:
  engines make better code for a loop without calls. The code goes on with its variables in
  registers: until then nothing else runs in its session. The error of an interrupt comes at the
  start of a statement, for which a frameless body gives up first.

One pause with its answer takes about a microsecond. The tests are VM3's own, run on every engine:
`waiting_calls.rs` and `slices.rs` in `calcvba-host`, and `browser.rs` for Chrome.

## What was checked

The commit of this note, Node 22 and Chrome, both V8:

- `calcvba-jit`, `calcvba-host` and `calcvba-differential` tests as WebAssembly, run by
  [run-wasm.mjs](../../scripts/run-wasm.mjs). They pass except tests that need threads, a
  temporary folder or a caught panic, which WebAssembly lacks, and one VM3 mistake listed below.
- Excel's answers in Chrome through the browser worker (`scripts/host-probes.py --host chromium`):
  333 of 333 language rows and 5,987 of 5,987 library rows, on the JIT.
- The 25 programs of [VBA_PERFORMANCE.md](../plan/VBA_PERFORMANCE.md) that need no worksheet: both engines
  give the same checksums and the JIT takes less time in all of them, 1.5 to 44 times less, 6 times
  in the geometric mean. Release build, Node, cloud machine, warm calls:

| Program | VM3 ms | JIT ms | times faster |
| --- | --- | --- | --- |
| SelectCases | 113.7 | 2.6 | 43.6 |
| Recursion | 41.3 | 1.1 | 36.8 |
| ClassCalls | 94.6 | 3.2 | 29.6 |
| LateClassCalls | 55.7 | 3.3 | 16.9 |
| CharScan | 167.5 | 10.3 | 16.3 |
| ArrayScan | 7.2 | 0.6 | 13.2 |
| LoopLong | 58.7 | 5.0 | 11.6 |
| RecordBuffer | 61.4 | 6.6 | 9.3 |
| MatrixMultiply | 233.5 | 28.2 | 8.3 |
| ArraySort | 35.9 | 4.4 | 8.2 |
| SampleLoads | 57.1 | 8.2 | 7.0 |
| VariantGrid | 124.1 | 18.8 | 6.6 |
| ModuleState | 69.5 | 12.0 | 5.8 |
| Dict | 239.5 | 44.3 | 5.4 |
| VariantMix | 86.8 | 22.2 | 3.9 |
| ErrorResume | 36.0 | 9.7 | 3.7 |
| UdtArray | 56.5 | 15.8 | 3.6 |
| StrBuild | 20.4 | 6.2 | 3.3 |
| StrFuncs | 64.4 | 20.6 | 3.1 |
| SampleInvoices | 73.4 | 24.0 | 3.1 |
| WorksheetSum | 21.5 | 10.7 | 2.0 |
| Amort | 82.3 | 42.9 | 1.9 |
| LoopDouble | 198.6 | 106.2 | 1.9 |
| FileLines | 5.4 | 3.3 | 1.6 |
| Coll | 11.4 | 7.5 | 1.5 |

The work found mistakes that were there before: on WebAssembly both engines lost half the elements
of a copied String array, and on every platform an unhandled event error that nobody took stayed behind for
a later run on the same thread.

### Comparing projects

On Linux, build the WASI worker with the table flags above and run the native survey with Node
and Bubblewrap on the path.

```sh
RUSTFLAGS="-Clink-arg=--export-table -Clink-arg=--growable-table" \
  cargo build --release --target wasm32-wasip1 -p calcvba-differential --example source_parity
cargo run --release -p calcvba-differential --example source_parity -- survey \
  --wasm target/wasm32-wasip1/release/examples/source_parity.wasm --out temp/wasm-survey
```

Run the same survey without `--wasm` in a second output folder to compare with native execution.
Match the runs in `rows.jsonl` by `suite`, `input` and `run`. The `digest` covers the full VM3
observation, including saved module state and recorded host requests. Check `step_limit` too, since
a run that went silent can have retried with a smaller budget on only one platform.

The worker uses Node's default stack and compiler tiers. Thousands of branches to one error or
budget exit exhausted V8's memory while optimizing a large project initializer. On WebAssembly the
JIT now emits fresh exits after each group of about 512 Cranelift blocks. A frameless procedure
still has one shared exit for undoing writes, which needs the complete list of writes.

## Limits

- **Some Double expressions need a helper.** WebAssembly uses Dekker's product with
  Veltkamp splitting to recover the rounding error of a multiplication or the remainder
  of a division inline. If a factor is too large to split, a product is outside the safe
  range, or the final rounding is uncertain, the shared helper evaluates the expression
  with 64 significant bits.
- **Every helper call is an indirect call**, with a signature check, and calls between procedures
  pay for the memory stack.
- **Asking for steps costs compile time, not speed.** Against the version that could not park, the
  benchmark programs run as fast, on the desktop and in Node, and their first calls take a few
  percent longer. With a call for more steps in each block, tight loops took up to 36% longer in
  Node.
- **Compiling takes longer than VM3's preparation**: Cranelift, the translation, then the engine's
  own compiler. In 23 of the 25 programs the first call, compiling included, is still faster than
  VM3's (2.2 times in the geometric mean), since that starts slowly too. Code that runs once and
  little pays. There is no quick code for large procedures, since that needs a second thread to
  replace it.
- **The browser compiles on the thread that runs VBA.** In a worker that is allowed for any size.
  On a page's main thread some browsers refuse large modules at once, so VBA belongs in a worker.
- A page whose security policy forbids making code (`script-src` without `wasm-unsafe-eval`) cannot
  use it. Such a host selects `BackendPolicy::NoCodeGeneration`.
- V8 allows 50,000 locals and 7.6 MB in a function. A procedure over that is a compile error, as with
  the JIT's other limits.
- One thread only: compiled code belongs to the thread that made it.
- Only V8 was tried. Firefox and Safari have the features used.
- VM3 gives `CLngLng("&HFFFFFFFF")` as -1 on WebAssembly and 4294967295 elsewhere.
- A run can park for a page's answer only in a program built with wasm-bindgen, in a browser with
  JSPI, and entered as described above. Elsewhere `waiting::available()` is false, a JIT run
  finishes its call and none of its host calls may wait. A host that needs them to selects VM3.
