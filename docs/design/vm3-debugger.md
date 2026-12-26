# Source-level VBA debugging in VM3

A host selects `BackendPolicy::Debugging` before loading the project and
starts a fresh invocation on VM3. The proposed debugger pauses at a source
statement and retains the invocation, including the original host read view.
[Engine selection](../ARCHITECTURE.md#embedding-and-project-state)

## Runtime hooks

### Source locations and breakpoints

The syntax tree exposes byte ranges, and conditional compilation preserves
offsets in the active source. CalcVBA IR has procedure names, local names and types,
and `StmtBoundary` markers for temporary cleanup and event delivery. Its
statement index comes from lowering a statement list. Numeric line labels
feed `Erl`. A source debugger needs a map across these layers.
[Syntax ranges](../../crates/calcvba-syntax/src/red.rs),
[conditional compilation](../../crates/calcvba-symbol/src/cond_comp.rs),
[statement lowering](../../crates/calcvba-ir/src/elaborate/lower.rs)

Capture each executable statement's span before binding expands it into Core
IR. Carry that source identity through elaboration to a breakable CalcVBA IR entry
location (unit, procedure, block and instruction). Record the original module
and source revision alongside the span. Use the same map for call sites and
for source-visible locals, including `Static` storage and the function result.
Generated cleanup, error landing pads and scaffolding can have no breakable
location. Compilations with source maps should keep them with their code
generation, keyed to the exact source bytes. Source-less images can report
that source breakpoints are unavailable.

A breakpoint request names a project, module revision and line or statement range.
Return the resolved statement and its actual span, or an unbound breakpoint
with a reason. This gives the editor a placement for the marker and handles
continued lines, several statements on one line and inactive `#If` branches.
Resolve pending breakpoints again after a successfully compiled edit.

`calcvba_bind::bind_program_with_source_map` and
`calcvba_ir::elaborate::elaborate_with_source_map` produce this map
(`calcvba_ir::source_map`). The binder marks each bound statement list with
the span of the statement's first line, and elaboration records each
statement's `StmtBoundary` block and the statement of every block. The
lowered program equals an ordinary compilation's. Each procedure lists its
parameters, `Me`, locals, implicit locals, Statics and result variable with
their slots; standard modules list their variables. Module revisions are
FNV-1a hashes of the source; lines blanked by conditional compilation are
reported as inactive.

A debug compilation stops where Excel's VBE stops (observed on Excel 16.0
build 20625). Besides each statement, it stops on the procedure's declaration
line on entry and on its `End` line, on `End If`, `End Select`, `End With`,
on a taken `ElseIf`, `Else` or `Case` clause, on `Next` after each pass, on
`Loop`/`Loop Until …`/`Wend` after each pass, and on a pre-test loop's
`Do While`/`While` line before each test. A `For` line and a post-test `Do`
line stop once. These lines are `StatementKind::Line` entries: a source mark
and an effect-free statement, so the debug program differs from an ordinary
one only by those statements. A pre-test loop's two entries share a span, and
a breakpoint on one is set on both. A statement's span is the VBE's highlight:
from the colon before it on its line (`: y = 2`), or from the line label
(`10  y = 8`); a single-line `If`'s then-part runs to its `Else`. A
continued statement's span covers its lines; the VBE does not highlight the
continuation lines' indentation. Declarations (`Dim`, `Static`, module-level
lines) take no breakpoint: the VBE says "Breakpoint not allowed on this line".

### Pause, continue and step

VM3's general dispatch loop already retains each frame's next block and
instruction, live aliases and saved error continuation. It runs to completion
and its host entry unwinds afterward. The host's sliced typed entry already
retains an owning `TypedStack`, a session lease, a read view and a budget.
That continuation counts operations and uses a separate physical PC. Scalar
value calls can also enter `TypedInterpreter` directly.
[VM3 dispatch](../../crates/calcvba-vm3/src/lib.rs),
[typed execution](../../crates/calcvba-vm3/src/typed.rs),
[host continuation](../../crates/calcvba-host/src/invocation.rs)

Start with a retained invocation for the general VM3 stack and a debug host
entry that routes through it, including calls that would normally use the
scalar path. Reuse the host's continuation lifecycle and read-view scope.
Expose a distinct stop result containing a reason, source position and pause
identifier. A later typed debug entry would use the same stop rules with a
physical-PC translation and typed-slot inspection.

At a source entry, complete the ordinary boundary cleanup and then offer a
stop before the next statement's effects. Persist the continuation after any
completed cleanup. A resume executes the stopped statement once and may stop
again on a later visit to the same location. Step Into stops at the next
reachable source statement, including a VBA callee. Step Over waits for the
next statement in the selected activation or a surviving caller. Step Out
waits for a statement in a surviving caller once the selected activation has
left. If the invocation completes first, report its ordinary outcome.
Identify an activation separately from its procedure or stack depth, so
recursion, error unwinding and sibling calls preserve the meaning of the step.
A breakpoint can stop inside a callee while an Over or Out is pending. Keep
the ordinary execution budget across pauses. Represent a debugger stop
separately from a VBA fault or budget error.

The UI posts a pause request, which VM3 observes cooperatively at a safe
boundary. Runtime execution, inspection and callbacks all run on the owning
VBA thread.
Native calls and synchronous callbacks finish on that thread, including their
return values and ByRef writebacks. Defer a requested pause there until control
reaches a resumable boundary. A retained stop inside a VBA callback will need
resumable call state for the entire chain. For explicit VBA breaks, preserve
`Stop` during binding and retain the already evaluated `Debug.Assert`
condition so a break decision can use it. [Statement binding](../../crates/calcvba-bind/src/stmt.rs)

Built so far ([debug runtime](../../crates/calcvba-vm3/src/debug.rs)): each
frame has an activation id, and Over and Out watch a list of live
activations. A debug compilation binds `Stop` to an effect-free statement
whose entry is a stop site. It binds `Debug.Assert x` to `If IIf(x, True,
False) Then Else <assert stop>`: the VBE reads the argument as `IIf` reads its
condition (Null, Empty, 0 and "False" stop, "abc" is error 13, `Nothing` does
not compile). The assert stop entry is inside the statement (same span; not a
statement for breakpoints), so the run suspends at the Assert line and goes on
after it; an ordinary compilation evaluates the argument and never stops. A pause also stops at a loop's back
edge when the loop body runs no statement; that stop is in the loop's statement
but not at its entry. A front end handles stops in one of two ways. An
in-place `DebugHost` is called at the stop in whatever dispatch loop reached
it (host entry, event handler, callback, `Class_Initialize`); it answers
`Step` or `Terminate`, and `Terminate` ends the run as `End` does. Without a
host, a `debug_call` invocation parks: its loop returns and `debug_resume`
continues it. A pause request first asks the host's `attention`, so the owner
thread can apply commands without stopping. Error stops follow the VBE's
documented Error Trapping options. At the stop `Err` holds the error and no
handler has run; a resume runs the statement again, as the VBE does, even
when a handler would catch it (Break on All Errors). Typed scalar entries are switched off while debugging, so every call
runs in frames.

### Call stack and locals

Return source-qualified stack frames with opaque identities, the suspended
statement for the top frame and the call site for each ancestor. Use source
symbols to show arguments, locals, the return variable, `Me` and applicable
Static and module state. The existing `Vm3::slot` reads a result snapshot of
globals and entry locals. Add a pause-scoped read path for a particular frame.
Follow ByRef aliases to their live backing storage and use the selected
frame's project to resolve names. [VM3 frame and slot storage](../../crates/calcvba-vm3/src/lib.rs)

Inspect raw storage. Ordinary VBA value reads can instantiate `As New` objects
or run default getters. Show the stored type and value without activating
those paths. Copy scalar, string and error display data and expose aggregates
through bounded, lazy views. For foreign objects show identity/type metadata
available from storage. Keep object owners and addresses inside the session.
Bind all frame and value handles to the session, code revision and current
pause. Invalidate them on resume, replacement or cancellation.

Today `debug_frames` lists the stopped frames top first, and `debug_local`
reads one frame's slot through its ByRef alias. Both stop working at the next
resume. `object_fields` lists a project class instance's fields raw: a field
never written shows its declared type's zero, as a late-bound read of it
does. `record_fields` lists a UDT value's elements, named from the source
map's `records`.

### Immediate window

Connect `Debug.Print` to the host's existing diagnostics stream. For an input
such as `? name + 1`, use the VBA parser and binder with the selected frame's
lexical scope and bind the debugger input to its live slots. Start with scalar
expressions over stored values. Explicit commands that call procedures, set
variables or access properties need execution in a separate debugger
activation with the same owning thread, coercions, error handling, budget and
host capability checks as the suspended invocation. Preserve that activation's
distinction from the parked stack, in particular its error mode and `Resume`
targets. Measure visibility and the effect of a failed command on `Err` in
Excel before defining those rules. Make expression evaluation a user command
so expanding Locals never has the effects of running Immediate input.

Today ([frame code](../../crates/calcvba-bind/src/frame_code.rs)), an
Immediate line or watch expression compiles as the first statements of a copy
of the paused procedure, followed by its `Exit`. The project is bound again
with only that procedure's text changed, and the copy is kept only if every
other function and table is unchanged, except that library functions and typed
library interfaces and members only the input calls are numbered after the
project's own (dc-k7ic2: a watch may name `Application.CalculationState` in a
project that never does). `Vm3::debug_execute` appends the copy
to the unit for the run and aliases its variables to the paused frame's by
name. The run starts past the prologue and is a separate activation. A watch
stores `VBA.Array(expression)`, so an object result stays an object. A break
watch (`add_break_watch`) follows the VBE's documented Add Watch options. With
a procedure context, it is evaluated after each statement in the newest
activation of its procedure, while that procedure is on the call stack. It
stops at the next statement entry when the value is true or nonzero (never
for a string), or when the value has changed.

The Immediate window follows the VBE's rules (RUN-ON-WINDOWS Q7a-b): a `?`
starts a print statement wherever a statement starts (`? n: ? n + 1`);
`Option Explicit` does not apply, so a name not in scope (another procedure's
local, another module's `Private`) is an implicit Empty; a `Dim` or
`Debug.Assert` is the compile error "Invalid in Immediate pane"; a failed line
prints nothing and leaves its error in `Err`, which the paused procedure then
sees; `End` ends the run (`Vm3Error::Halted`; the agent answers the stop with
Terminate and asks the host for the Reset). Watches keep `Option Explicit`: a
watch that names what its procedure or module does not define (or that compiles
a name as an implicit variable) reads `<Expression not defined in context>`
(Q6d, Q7f). The agent answers such a watch with the error code
`notDefinedInContext` and that text as its message (DAP: `success: false`,
`body.error.variables.code`), so an IDE shows the text as the watch's value
without reading messages; a watch that does not compile is `evaluation`
(cvr1 06:00 finding 12).

An Immediate line that calls a procedure with a breakpoint breaks there (Q7c),
nested in the stop it was typed at: `Vm3::debug_execute_nested` installs the
agent as the host for the line's run and puts the current stop back when it is
over. The Call Stack shows the line as `[<Debug Window>]` below the procedure it
called. F5 finishes the line, its reply comes, and the agent announces the first
stop again. Watches and further Immediate lines work at the nested break: the
VM appends their code after the running line's. They compile against the import
and library interface tables the unit runs with there (`Vm3::debug_input_base`),
so a procedure of another project or a library member that neither the project
nor the line uses comes after the line's (cvr1 12:19 finding 8). Break watches
are not evaluated and edits are refused while such a line runs.

### Edit-and-continue

`OwnedSession::reload` prepares a new session, advances its generation and
publishes it on success. The old continuation retains its old code and state.
Continuing an edited program in the same invocation needs a different
operation. [Session reload](../../crates/calcvba-host/src/cache.rs)

Compile edits against a source revision and validate a complete replacement
before publishing anything. For a first increment, investigate body edits to
inactive procedures with compatible signatures and unchanged global, Static,
class and record layouts. Future calls can then target replacement bodies in
the same session through stable procedure identities. Treat live `AddressOf`
callbacks, event routes and project-object methods as code owners when deciding
if a replacement is safe. Parked frames must keep their original code, storage
and copyback targets. A change to an active body requires a verified map for its
next statement, call return sites and live error or loop continuations, plus
compatible local and temporary storage. Require a restart when the edit fails
those checks. A rejected edit leaves the previous continuation resumable.
Check VBA's permitted edits and exact resume locations against the VBE before
expanding the supported edit shapes.

Today `Vm3::debug_replace_programs` accepts a debug compilation of the edited
projects when only procedure bodies changed and every other table compares
equal, but for the library functions and typed library interfaces and members
only the edit calls, which come after the project's own (rvf4 W2 asks the VBE
about such an edit). A procedure without an activation runs its new code from its next call.
The stopped procedure itself may change too, as in the VBE (jzs1 Windows Q8a-d,
j): the agent follows the stop's line through the text edit (an unchanged line
keeps its column; an edited line stops at its first statement), the stop moves
to that statement in the new code, and the next step runs it as edited.
Variables keep their values by name; one the edit declares starts as a fresh
frame's does. A new module-level variable is usable at once (Q8g): module
variables and Statics keep their values by name, wherever the new compilation
places them. A `Dim` added to a procedure paused in a call goes on too (Q8e):
`calcvba_ir::align::added_variables` pairs the old code with the new when the
edit only declares variables, and the frame moves to the same place in the same
statement with its temporaries, `GoSub` returns and error handling. There the
variable exists at once, 0 for a `Long`, and the Locals window lists it last
(J11; `Vm3::debug_added`). A frame
whose callee runs in a nested dispatch loop (a call through a COM object, a
callback) is not moved, and the edit needs a reset. Refused as
needing a reset, as the VBE asks for one: new or removed procedures (Q8i),
changed parameters (Q8f), a Static's or module variable's layout (Q8k), and any
other edit to a caller's procedure on the stack (Q8l).
The stop may be inside a `For`, `For Each` or `With` (J10: no prompt, the loop
and the receiver go on). The frame holds their state in compiler temporaries;
the source map records each such block's statements and temporaries
(`FuncSource::held_blocks`), and the edit moves them to the same blocks in the
new code, with a `For Each`'s lock. An edit that changes which blocks the stop
is inside, or the temporaries one holds its state in, needs a reset (J10f asks
the VBE), as do a `GoSub` return or an `On Error GoTo` handler in the frame and
a new array, record, fixed-length string or `As New` variable. A refused edit
leaves the run resumable. Break watches stay set
across an edit: the VM drops the watches of a unit it replaces (their code
holds the old program), and the agent compiles them again under the ids the
adapter has, with a `breakpoint` event for one that no longer binds. The run goes on without the
variables an edit declares in the stopped procedure: Immediate and watch input
that names one gets "Variable not yet created in this context" (Q8d).

Set Next Statement (`SetNextStatement`, Q8m) moves the stop to a statement of
the stopped procedure, as a `GoTo` there would; the next step runs it, again if
it had run. A line elsewhere gets the VBE's message "Set Next Statement can only
apply to executable lines within current procedure." and the stop stays. The
agent replies, then sends a `Stopped` event with reason `Goto`. The adapter
serves it as DAP's `gotoTargets` and `goto` (see the table below).

## DNA Calc and Formula Explorer

The DNA Calc views (`dc-etcxb`) and Formula Explorer can share a debugger
surface over their host's session commands. From a formula's VBA call or a
procedure in the project view, start a debug invocation with its original
arguments and read view. Send breakpoint, continue, pause, step, inspect,
Immediate and apply-edit commands to the owner thread. Return stop events,
source spans and value views to the editor, stack and locals panes. Keep the
spreadsheet formula trace alongside the VBA call entry, and publish a formula
result only after the invocation returns. Queue competing execution in the
leased VBA session until the invocation completes or is cancelled. Drop the
continuation on reset or close through the owning thread.

Validate the first breakpoint/step/inspect slice with authored probes for
recursion, ByRef, same-line statements, linked projects, error handlers and
native callback boundaries. Compile authored VBA probes through the VBE's
Debug > Compile command in an owned Excel session to compare stop locations,
visible values, Immediate effects and accepted edits.
Runtime work belongs to the VM3 epic `dc-17aqo`. Shared view work belongs to
`dc-etcxb`, with Formula Explorer hosting under `dc-0f1k`.

## Debugger process architecture

The code being debugged is the code executing in its host process: standalone
CalcVBA, DNA Calc, and later Excel through the XLL. Three processes take part,
and VBA runs only in the host.

```text
IDE (DNA Kode, VS Code)   calcvba-dap (adapter)            host process
DAP client  <-- stdio -->  DAP server; launch/attach;  <-- loopback TCP -->  agent reader/writer threads
            DAP            ids, sources, host output       wire protocol      (bytes only)
                                                                                 | queue + attention flag
                                                                                 v
                                                                          owner VBA thread:
                                                                          VM3 + agent Session
                                                                          (DebugHost::attention/stopped)
```

[Agent](../../crates/calcvba-debug-agent/src/session.rs),
[wire protocol](../../crates/calcvba-debug-wire/src/lib.rs),
[adapter](../../crates/calcvba-dap/src/lib.rs),
[standalone host](../../crates/calcvba-cli/src/debug.rs),
[end-to-end tests](../../crates/calcvba-cli/tests/it/debug_adapter.rs)

### The agent and the stopped thread

The host links the agent. It selects `BackendPolicy::Debugging` (VM3 with
typed entries off), compiles with a source map, calls `enable_debugging` and
installs the agent's `Session` as VM3's in-place `DebugHost`. A stop happens
inside whatever dispatch loop reached it: a host entry, a UDF called by a
recalculation, an event handler, a callback or `Class_Terminate`. VM3 calls
`stopped` there, after the statement boundary's cleanup and before the
statement's effects. The agent sends `stopped` and runs a nested command loop
on the owner thread until a continue, step or terminate. No native frame
unwinds and a UDF does not return, so this is the VBE's break mode during a
recalculation: the calculation that called the UDF waits on the stack below
the stop. Stack, scopes and variables come from raw frame reads, which never
run VBA: they run no default members and create no `As New` objects. The
stack and the one Locals scope show the rows of the VBE's Call Stack and
Locals windows (RUN-ON-WINDOWS Q6): `Project.Module.Procedure` with a
`[<Non-Basic Code>]` row (frame id 0) below each, and the Statics, a standard
module's row, the parameters and variables, the function result. Arrays open
to their elements (`arr(0)`, first dimension fastest, at most 1000 shown),
`Collection`s to `Item 1`..., class instances and records to their fields; a
row that opens shows no value and an object's type is `Declared/Class`
(`Collection/Collection`). Evaluate does run VBA. A
watch or Immediate line goes to a compiler the host provides
(`DebugCompiler`; the host holds the project manifests), and `debug_execute`
runs the result in the stopped frame. The same compiler compiles edits.
Frame ids and variable references carry the pause id, and an id from an
earlier pause is refused as stale.

The transport threads never touch VBA state. The reader queues each request
and calls the host's waker. That waker sets VM3's `DebugPauseHandle`, an
atomic flag read at statement entries. A host with a message loop also posts
a wake-up, so an idle owner thread drains the queue. While VBA runs,
`attention` applies breakpoint changes and turns a pause or terminate request
into a stop. A host that is between calls lets its idle handler call
`Session::attention`.

A host with a UI thread must keep that thread alive while stopped. It gives
the session a pump (`Session::set_pump`), which the agent runs between waits.
The host also refuses to start new VBA on the stopped session: no
recalculation into it, no new macro and no VBA event handler. DNA Calc queues that work on the session lease.
Excel with the VBE stopped in a recalculation (dba1 D1, D3, D4; xll1 X3-X5)
paints, answers UI Automation, takes a click into the grid, ignores typing and
the mouse wheel, and refuses every external COM call (its message filter
answers `SERVERCALL_RETRYLATER`, so a caller gets `RPC_E_CALL_REJECTED`); the
cell keeps its old value until F5, and Reset gives `#VALUE!`. A host that stays loaded and calls into a `calcvba-host` session
gets all of this from `calcvba_debug_agent::hosted::SessionDebugger`: the
agent in the session, its attach point and rendezvous file, the waker, the
pump, and refusal of calls into the stopped session (`Error::Reentry`).

### Transport and handshake

The transport is loopback TCP with one adapter per connection and one JSON
object per line. The connecting side speaks first.

- **Launch.** The adapter listens on an ephemeral port. It starts the host
  with `--connect 127.0.0.1:<port>` and a fresh 128-bit token in
  `CALCVBA_DEBUG_TOKEN`, not on the command line. It accepts only a hello
  that carries that token.
- **Attach.** The host listens with `--listen` and writes
  `<pid>.json` with the port and token in `<temp>\calcvba-debug` on Windows
  and, on Unix, in `$XDG_RUNTIME_DIR/calcvba-debug` or
  `<temp>/calcvba-debug-<uid>` (folder 0700, file 0600; a folder that another
  user owns or can open is refused). It waits for the first adapter that presents the token, and removes
  the file when it exits. The adapter attaches by process id through that
  file, or by port and token.
- **Attach to running VBA.** With `--no-wait` the host runs at once. A
  background thread accepts adapters, and the session adopts each one at the
  next statement boundary (`Session::adopt_from`). The adapter can then pause
  the running code. A detach clears breakpoints and error trapping and lets
  the run go on, and a later adapter can attach again.

A connection must present its attach within 10 s or it is dropped, so a
silent client cannot hold up the next adapter. A wire frame past 16 MiB
closes the connection. The adapter limits DAP headers to 4 KiB and bodies to
64 MiB. Agents accept loopback addresses only. Named pipes and Unix domain sockets
can replace TCP later with the same framing, for operating-system access
control.

### Why an adapter process and a wire protocol of our own

- The adapter outlives the host. It reports the launched process's exit code,
  output and crash as DAP `exited`/`terminated`; an agent that spoke DAP from
  inside the host could not report its own death.
- DAP details stay out of the host process:
  - sequence numbers;
  - the 31-bit ids DAP clients expect;
  - source paths, and source references for modules without a file (workbook
    modules);
  - launch arguments and the host's stdout/stderr. Debug.Print reaches the
    IDE once, through the agent: the host's stderr copy is dropped, also a
    copy read after the agent closed. `exited` follows the host's last
    events and output lines;
  - client quirks. DNA Kode's client counts `Content-Length` in UTF-16 units,
    so the adapter reads leniently and writes ASCII-only JSON.
- The wire protocol is the agent's Rust API in JSON:
  - opaque handles per pause;
  - modules named by an id the hello assigns, never by name: linked projects
    can each have a `Module1`;
  - breakpoints carry the revision of the text their lines are in, and bind
    only to a module compiled from that text (a file that differs on disk
    binds nothing and says why);
  - error codes.

  DNA Calc's own VBA views can use the same agent without DAP.
- This is netcoredbg's split for .NET. The runtime has an in-process debugger
  half, the two halves talk over a private channel, and a debugger process
  speaks DAP to the IDE. debugpy and V8's inspector with js-debug have the
  same shape. In V8 the embedder runs a nested message loop on the paused
  thread, as the agent does here.

### Alternatives considered

1. **The agent speaks DAP and the IDE connects to the host directly** (a DAP
   "debugServer"). Not now, for the reasons above. The adapter is a library
   (`calcvba_dap::serve`), so a host can still embed it if a direct DAP socket
   is ever wanted.
2. **Return-stop only.** VM3 returns a `Stopped` outcome (`debug_call`,
   `debug_resume`) and the host's own loop resumes it. This stays for DNA
   Calc's sliced scheduler. It is not the main path: it cannot stop inside a
   nested dispatch loop, and a UDF must return synchronously.
3. **Inspection off the owner thread**, as ICorDebug's helper thread reads a
   suspended thread, or as the transport thread reading VM state. Rejected:
   VBA values belong to the single VBA thread (`Rc`, not `Send`). Reading on
   the stopped thread itself is simpler and keeps every callback on that
   thread.
4. **Running the debuggee in a separate CalcVBA process** and forwarding the
   host's object model. Rejected: the code debugged must be the code the host
   executes, and object-model calls, ByRef arguments and callbacks would cross
   processes.
5. **The IDE inside the host process.** OxIde linked the engine into its
   Tauri app. Rejected: the host is DNA Calc or Excel, so an IDE fault or a
   blocked IDE thread would take the host down, and DNA Kode is a .NET
   process.
6. **The adapter inside `calcvba-service`** (`dc-jz14k.9`). Possible later,
   since the adapter is a library. Today `calcvba-cli dap` runs it, and DNA
   Kode starts it as it starts `netcoredbg --interpreter=vscode`.
7. **Other transports.** The host's stdio belongs to the program. Shared
   memory gains nothing at these message sizes. Named pipes come later (see
   above).

### Hosts

- **Standalone CalcVBA (built).**
  `calcvba-cli debug <module.bas>... [--entry [Module.]Procedure] [--stop-on-entry] (--listen [addr] [--no-wait] | --connect addr)`
  compiles the modules with a source map
  (`Engine::compile_with_source_map`). The process's main thread owns the VM,
  runs `Sub Main` or the entry, streams `Debug.Print` as output events and
  exits after the run. `calcvba-cli dap` is the adapter.
  `calcvba-cli debug <project.basproj> [--entry ...] [--texts texts.json|-] --connect addr`
  loads the project and the projects it references through the language
  service's workspace, as calcvba-service does, and runs the entry in a
  `calcvba-host` session with `hosted::LaunchedDebugger`: the agent connects
  back, answers until `configurationDone`, and reports how the call ended.
- **DNA Calc.** The session selects `Debugging` when the user turns debugging
  on. The host then enables debugging on the session's VM, installs the agent
  and listens. A recalculation calling a UDF, or a macro run, stops in place
  on the owner thread. The formula result is published only after the
  invocation returns. Competing VBA work queues on the session lease, and the
  UI keeps painting through the host's pump.
- **Excel through the XLL (built, Windows run pending).** `tools/calcvba-excel`
  loads the project `CALCVBA_XLL_PROJECT` names and registers its public
  functions as worksheet functions that are not thread-safe, so the owner
  thread is Excel's calculation (main) thread (`udf::UdfHost`, `xll`).
  `CALCVBA_XLL_DEBUG=1` installs `SessionDebugger`, host `excel-xll`, and the
  IDE attaches to Excel's process id. A UDF stop is the agent's loop inside the
  XLL call. It pumps Excel's messages every 10 ms and drops keyboard and mouse
  wheel input, which Excel ignored with the VBE stopped there (dba1 D1 b, xll1
  X5). It disables Excel's main windows until the call returns, as they were with
  the VBE stopped there (xll1 X9, rvs1 R3). A UI Automation client's Invoke or
  Toggle of a ribbon button still acts by the time the call returns; with the VBE
  stopped the buttons are disabled too (dc-9e3pm). A message filter of
  the XLL's own answers incoming COM calls `SERVERCALL_RETRYLATER` until the
  call returns, as the VBE stopped in a recalculation does (xll1 X4). A call
  into the stopped project from the pump gives `#VALUE!` and runs no VBA; Excel
  does not evaluate conditional formats when it repaints (xll1 X3), so no such
  call is known. Between recalculations a message-only window takes the agent's
  wake-up. Continue gives the cell its value, and Reset gives `#VALUE!`.

### DAP mapping

| DAP | Wire / agent |
| --- | --- |
| `initialize` | Adapter capabilities (see Capabilities) |
| `launch {program, modules, entry, stopOnEntry, cwd, hostPath, designMode, sourceTexts}` | Start the host, accept its connect-back hello. A `program` that is a `.basproj` (cvr1 2339 finding 7, dk3) runs with the projects it references and its `DefineConstants`, compiled as calcvba-service compiles it, in a `calcvba-host` session under the agent (`hosted::LaunchedDebugger`); a class file's lines are the file's, export header included, and an edit may give the whole file. `entry` is `[Module.]Procedure`, a Sub or Function of a standard module with no parameters, Private or not (the VBE's Run Sub runs the procedure the caret is in; of procedures with one bare name the public one runs); without it the project file's startup procedure runs (its `EntryPoint`, or the `Sub Main` an `OutputType=Exe` project starts in), else `Sub Main`. `sourceTexts: [{path, text}]` is the editor's text of those files (the host gets it on its stdin, `--texts -`, never in a file): the host runs it and breakpoints by path bind in it, until an edit the run takes or a later save of the file replaces it. With `designMode: true` (dk3, jzs2 J12) the host (`calcvba-cli debug --design`) runs nothing at `configurationDone` and stays in the VBE's design mode for the Immediate window and watches (`evaluate` with no frame, as below; module variables keep their values from line to line, a line stops in what it calls, a failed line fails alone) until `terminate`, the VBE's Reset, ends it (`exited`, `terminated`) |
| `attach {processId}` or `{port, token}` | `attach` message, then the agent's hello; the rendezvous file names the port and token |
| `setBreakpoints {source}` | `setBreakpoints {module id, revision, lines}`, resolved by the source map; a bare name binds only when one module has it. DAP breakpoint ids are the adapter's. A source names its module by its `adapterData` (`{project, module}`, as the adapter's sources carry it), else by its path, `origin` naming the project when several linked projects include the file (a path they share names no module without it), else by its reference or name. Breakpoints are kept per module. The lines are in the text the client last gave for the file (`sourceTexts`, an accepted `applyEdits`), or in what the file holds once it has been saved since; lines in a text the module was not compiled from bind to nothing, as do lines sent with `sourceModified: true` (an edited buffer) |
| `breakpointLocations {source, line, endLine}` | `breakpointLocations`: per line, the statement a line breakpoint there binds to when it starts on the line |
| `gotoTargets {source, line}`, `goto {targetId}` | The VBE's Set Next Statement (dk3): a line's target is the statement that starts on it, as `breakpointLocations` finds it in the compiled text (none on a line without one; label the line's text); `goto` is `setNextStatement {module id, line, column}`, refused with the VBE's message outside the stopped procedure; a `stopped` event with reason `goto` follows. Targets are valid for one stop and until an edit of their module; a target id is never used again, so ask for the targets after each edit |
| `setExceptionBreakpoints {filters}` | `setErrorTrapping`: `all` is Break on All Errors, `classModule` is Break in Class Module, `unhandled` is Break on Unhandled Errors, none is off; with several, the widest |
| `exceptionInfo` | The adapter's copy of the stop's error: number, description, the VBE dialog's message; for a failed request about an object outside the project the description's second line says what was asked, the route, who decided and what the COM server answered |
| `dataBreakpointInfo`, `setDataBreakpoints` | `watchTarget`, `setBreakWatches`: the VBE's break watches. dataId `changes:<context>:expression` (Break When Value Changes) or `true:<context>:expression` (Break When Value Is True); the context is the Watch dialog's: `Module.Procedure`, `Module` for (All Procedures), empty for (All Modules) (`true::x > 3`), each optionally after its project (`Project.Module.Procedure`, `Project.Module`, as `dataBreakpointInfo` gives it from a frame); `Module.Size(Get)` and `Module.Size(Let)` are a property's procedures, as the dialog spells them (rvf7 Q3), and `Module.Size` all of them; a context without its project that more than one linked project has is refused |
| `configurationDone` | `configurationDone`; the host's run starts |
| `threads` | One thread, `VBA`, answered by the adapter |
| `stackTrace`, `scopes`, `variables {start, count}` | Raw frame reads; ids remapped to small integers per stop. Arrays page by storage index |
| `setVariable`, `setExpression` | `setVariable`/`setExpression`: `<evaluateName> = <value>` compiled as an Immediate statement in the frame and run there |
| `evaluate {context}` | `watch`: an expression compiled in the frame (`compile_in_frame`, then `debug_execute`); `repl`: an Immediate line (a statement, or `?` and a print list), or an expression when it is no statement; `hover`: the VBE's Auto Data Tips, a variable or a field/element path read from storage, no VBA run. Object and record results expand. While no VBA runs (the VBE's design mode: before `configurationDone`, or a host between calls) `repl` and `watch` without a frame still run: `compile_in_project` compiles the input as a procedure of its own in the host's project, so it sees what the project makes public, and `Vm3::debug_execute_idle` runs it on an empty stack; a `repl` line can stop in a procedure it calls, over `[<Debug Window>]`; `hover` needs a stop. With `watchContext` (CalcVBA's own, with or without a stop; no `frameId`) the watch is evaluated in the Watch dialog's context, named as in a data breakpoint's id: `Project.Module.Procedure` is that procedure's newest activation, or fails with code `outOfContext` (`<Out of context>`) when it has none; `Project.Module` (All Procedures) is what the module sees, its Private variables too, whatever VBA is stopped in and in design mode (a class module's needs one of its procedures on the stack); empty (All Modules) is what the project makes public, at a stop as in design mode: neither the stopped procedure's variables nor a module's Private ones (rvf7 Q1). A context without its project is refused when two linked projects have it |
| `continue`, `next`, `stepIn`, `stepOut`, `pause` | `DebugStep::{Continue, Over, Into, Out}`; pause through the attention flag |
| `applyEdits {edits: [{source, text?}]}` (CalcVBA's own; DAP has none) | `applyEdits {module id, text}`. The host compiles the edited project, keeping the running program's import numbering, and `debug_replace_program` takes it. The reply names the changed procedures and a `loadedSource` changed event follows per module. The stopped procedure goes on with its edit from its stop line; an edit to a caller on the stack, or to anything but bodies, fails as needing a reset and leaves the run as it was. Allowed while no VBA runs: stopped, before `configurationDone`, or in a host between calls (the VBE's design mode, where a body edit runs from the next call and module variables keep their values); the client then sets the edited sources' breakpoints again, at their lines in the new text. An edit without `text` is what the file holds (after a save); one with `text` is the client's buffer, saved or not |
| `terminate` | The VBE's Reset: a stopped or running run ends as `End` ends it; a host between calls ends no run. `Session::take_reset` tells the host to reset module-level and Static state; a host that links a fresh VM for that hands the debugger over (`Vm3::debug_hand_over`: breakpoints, watches, Error Trapping, front end, pause flag and edits move). A launched host then exits (`exited`, `terminated`); an attached host that stays loaded stays attached (`continued`) |
| `restart` | Launch sessions: Reset, start the host again on the files as saved, with the accepted edits no save has replaced (the VBE's Reset keeps the code in its editor), replay the exception filter, breakpoints and data breakpoints under the DAP ids the client has, run. Refused in attach sessions |
| `disconnect` | Launch: ends the host. Attach: detach clears breakpoints, watches and error trapping and lets the host run on (`terminateDebuggee` resets first) |
| `source {sourceReference}`, `loadedSources` | `source` returns the compiled module's `content` and `revision`. Every source has `origin`, its project, and `adapterData`, its module (`{project, module}`); `applyEdits`, `source` and `breakpointLocations` find a source's module as `setBreakpoints` does. For positions mapped into that compiled content, add `positionRevision` to the source's `adapterData` with the returned revision on `setBreakpoints`, `breakpointLocations` and `gotoTargets`. The agent checks that revision against the loaded module. |
| Events | `stopped` (entry, breakpoint, data breakpoint, step, pause, Stop statement, Debug.Assert, exception, goto); `output` (`Debug.Print`); `continued`; `breakpoint` (changed, after a restart); `loadedSource`; `exited`/`terminated` from the host process or the closed connection |

The wire tolerates peers of other revisions (DNA Calc pins CalcVBA by revision): a request an
agent does not know is refused as unsupported, and a reply or event an adapter does not know
fails that one request or is skipped; the link stays.

### Capabilities

What DNA Kode (and any DAP client) can rely on from `calcvba-cli dap`. Each row has an adapter
test in `crates/calcvba-cli/tests/it/debug_adapter.rs` or, for hosts that stay loaded,
`crates/calcvba-debug-agent/tests/agent.rs`.

| Capability | Value | Meaning here |
| --- | --- | --- |
| `supportsConfigurationDoneRequest` | true | The run starts at `configurationDone` |
| `supportsTerminateRequest` | true | `terminate` is the VBE's Reset |
| `supportsRestartRequest` | true | Launch sessions only |
| `supportsEvaluateForHovers` | true | Hovers are Auto Data Tips: variables, fields, elements; no VBA runs |
| `supportsSetVariable`, `supportsSetExpression` | true | The value is a VBA expression; objects, arrays and records are set through their fields and elements |
| `supportsBreakpointLocationsRequest` | true | Line granularity, from the source map |
| `supportsLoadedSourcesRequest` | true | Every compiled module; `loadedSource` changed after edits |
| `supportsExceptionInfoRequest` | true | The stop's run-time error |
| `supportsGotoTargetsRequest` | true | Set Next Statement (`gotoTargets`, `goto`) |
| `supportsDataBreakpoints` | true | Break watches in a procedure's, module's or all modules' context |
| `supportsWatchContext` (CalcVBA's own) | advertised in the `capabilities` event after the agent handshake | When true, `evaluate` takes the Watch dialog's context as `watchContext`. An agent that omits the capability cannot receive a scoped evaluation. |
| `exceptionBreakpointFilters` | `all`, `classModule`, `unhandled` (default) | The three Error Trapping options, with the Options dialog's documented wording |
| `supportsConditionalBreakpoints`, `supportsHitConditionalBreakpoints` | false | The VBE has neither; its break watches are the data breakpoints |
| `supportsStepBack` | false | |
| Variable paging | `indexedVariables` + `start`/`count` | Arrays; at most 1000 elements a request |
| `evaluateName` | on variables and children | `a(2)`, `p.x`; none for a module variable a local hides |

Not offered: `stepInTargets`, `completions` (the language service, `calcvba-service`, has them),
`modules`, `readMemory`, `disassemble`, `cancel`, function breakpoints.

### Measured

These are the end-to-end tests on dna-gcp1 (Linux x64), debug build, median
of 50. A round trip goes IDE → adapter → agent → adapter → IDE over stdio
pipes and loopback TCP.

| Measurement | Time |
| --- | --- |
| `threads` (adapter only) | 0.21 ms |
| `stackTrace` | 0.63 ms |
| `variables` | 0.56 ms |
| `stepOut` to `stopped` | 0.35 ms |
| `pause` of running VBA to `stopped` (median of 10) | 0.51 ms |
| Host listening after start | 6 ms |
| Attach | 1 ms |

### Open

- Breakpoint conditions and hit counts (`dc-jz14k.2`): the VBE has none and the adapter does not
  offer them; a client that sends one anyway gets a breakpoint that says it stops every time.
- The Watch window's display of contexts (`<Out of context>`) and `Debug.Print`'s item
  formatting (numbers with sign and trailing spaces, `;` adjacent, `,` print zones; today items
  are joined by tabs) (`dc-jz14k.3`, jzs1 Windows Q7).
- Offering the reset when an edit needs one (`dc-jz14k.4`, the adapter's prompt).
- `End`'s own reset of module-level state in a host that stays loaded (`dc-gp951`); after a DAP
  Reset the host calls `calcvba_host::Session::reset`, which links a fresh VM and, while an IDE
  is attached, hands it the debugger (`dc-jz14k.16`).
- The DNA Kode DAP client (`dc-jz14k.13`); DNA Calc's host (`dc-jz14k.16`); the LSP adapter over
  `calcvba-service` (`dc-jz14k.6`, later). The Excel XLL host has no bead
  yet.
- The Watch window's display of contexts (`<Out of context>`, the Context column)
  (`dc-jz14k.3`). A Module context watch (`BreakWatch.procedure` naming a module; empty for
  (All Modules), which sees the project's Public names only) is evaluated after each statement of
  any procedure with no frame's variables; a name its context does not define is
  `<Expression not defined in context>` (Q7f, rvf7 Q1).
- VBE behaviour the adapter follows until the visible VBE answers: F9 extents (jzs1 Q3), the
  initial Error Trapping option (jzs1 Q5e), a module variable a local hides, Locals edits and data
  tips (dap1 P2, P3, P4).
- What Excel does while the VBE is in break mode during a recalculation (repainting, Esc, events,
  new VBA). This needs the visible VBE on Windows.
