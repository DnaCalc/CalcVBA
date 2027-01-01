# calcvba-service protocol

calcvba-service is a long-lived process that holds a CalcVBA language-service
workspace (`crates/calcvba-language-service`) and answers requests about it:
syntax, symbols, diagnostics, references, edits, compile. DNA Kode (C#/WPF)
and CalcVBASkills (the agent CLI) are its clients. It speaks this protocol,
our own; an LSP server can be a thin adapter over it later.

Bead: dc-jz14k.9 (epic dc-jz14k). Written before the code (2026-12-08) and
kept current with it: the catalogue is what the service serves, and the
section "Not yet implemented" lists what it does not serve yet.

## Shape

- The service is warm: projects stay loaded and analysed between requests.
- Inside, a `Workspace` holds the current `Solution`, an immutable snapshot
  of every open project and module (Roslyn's shape). An edit makes a new
  snapshot; queries read one. Every response names the snapshot it read
  (`snapshot`), so a client can tell whether two answers agree.
- Requests are answered in arrival order, one at a time, on one thread,
  across all connections; `run` executes on that thread. Compiler work
  inside a request may run in parallel.
- Positions and ranges name module text; every result position comes with
  its line, column and offset (see Positions).

## Transport

- JSON Lines: one UTF-8 JSON object per line, no BOM, `\n` after each
  message. A message never contains a raw newline (JSON escapes them).
- `calcvba-service --stdio` (the default) reads requests on stdin and writes
  responses on stdout. Logging goes to stderr.
- `calcvba-service --listen <endpoint>` accepts local connections: a Unix
  domain socket path on Linux and macOS, a named pipe
  (`\\.\pipe\<name>`, or a bare name put under `\\.\pipe\`) on Windows.
  Every connection is a session over the same workspace with its own
  `initialize` settings (position encoding, events); each must `initialize`
  first. An edit on one connection is an event on every connection that
  asked for events. A project stays open while a connection that opened it
  (`workspace.open`, `workspace.open_inline`, with the projects it
  references) is connected: when the last of them closes, the project
  closes as by `workspace.close` (with its `diagnostics` events), so an
  IDE's unsaved text does not outlive it. `workspace.close` from one
  connection lets go of a project another connected client opened without
  closing it (`closed: false`).
- `calcvba-service --shared` is an IDE's way into the service vbacli uses
  (cvr1 0249 finding 8): started on stdio as `--stdio` is, it finds this
  user's service the way vbacli does (the endpoint named after this
  calcvba-service executable, or `CALCVBA_SERVICE_ENDPOINT`), starts it
  there when none answers (`--listen <endpoint> --idle-exit
  <CALCVBA_SERVICE_IDLE_SECONDS, default 900>`), and moves lines between
  its stdio and that connection. The service it (or vbacli) starts holds
  nothing of its starter but stdin and stdout on the null device and
  stderr on the service log (dk3, dk4): not the bridge's stdio pipes, nor
  a handle the IDE or a test runner let the bridge inherit, so whoever
  reads those sees them close when the bridge exits (on Windows the
  process is created with `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, on Unix
  every other descriptor is close-on-exec). So DNA Kode and vbacli (and `vbacli mcp`)
  from one installation folder, or with `CALCVBA_SERVICE` naming the same
  executable, work on one workspace: vbacli reads the IDE's unsaved text.
  The IDE's `shutdown` ends only its own connection: the bridge answers it
  after every earlier response and exits; the service goes on for the
  other clients and exits after its idle time with none connected. With no
  shared service to reach (`CALCVBA_SERVICE=off`), `--shared` serves its
  client alone, as `--stdio`, says why on stderr, and its `initialize`
  answers `workspace: private` with the reason.
- Each connection's responses and events wait in a queue of its own (1024
  lines) that a thread of its own writes, so a client that stops reading
  never holds up the others. A client that lets its queue fill has stopped
  reading: the service closes that connection.
- The socket is made readable and writable by its user only, and a path
  that exists already is an error (the service removes only the socket it
  made, when it stops). The pipe refuses remote clients, every instance has
  a DACL whose one entry lets the service's user open it (the default DACL
  also lets Everyone and Anonymous read), and a name another process serves
  is an error.
- The process exits after answering `shutdown` (on any connection, with
  `--listen`), or when stdin closes (stdio mode). With `--listen` and
  `--idle-exit <seconds>` it also exits once it has had no connection and
  no request for that long: it stops taking connections first, then serves
  any that came in meanwhile until they close.

## Messages

A request:

```json
{"id": 7, "command": "symbol.at", "args": {"module": "Module1", "position": {"line": 12, "column": 9}}}
```

- `id`: a number or string, echoed in the response. Required.
- `command`: a command id from the catalogue below.
- `args`: an object; omitted means `{}`. Unknown fields are ignored.

The response envelope (modelled on RoslynSkills' `CommandEnvelope`, with
snake_case keys):

```json
{
  "id": 7,
  "ok": true,
  "command": "symbol.at",
  "protocol": "1.10",
  "snapshot": 12,
  "data": { },
  "errors": [],
  "timings": {"execute_ms": 0.41, "total_ms": 0.47}
}
```

- `ok`: `true` when `errors` is empty. A compile that finds errors is a
  successful command (`ok: true`) whose `data` lists the diagnostics.
- `snapshot`: the solution snapshot the command read, or for an edit the
  snapshot it made. Absent before `initialize`.
- `data`: the command's result; `null` when `ok` is false.
- `errors`: `[{"code": "...", "message": "...", "details": {...}}]`;
  `details` is optional.
- `timings`: `execute_ms` (the command itself) and `total_ms` (from reading
  the request line to making the response), in milliseconds. A query that
  is the first on a new snapshot includes building that snapshot's project
  analysis.

A malformed line gets a response with `id: null`, `ok: false` and code
`invalid_request`.

### Events

A client that asks for them in `initialize` (`"events": ["diagnostics"]`)
also gets event lines, which have `event` and no `id`. After the response
to a request that made a new snapshot (an edit, an open or a close), the
service writes one `diagnostics` event for each open project whose
diagnostics are not the ones it last sent, and an empty list for a project
that closed:

```json
{"event": "diagnostics", "protocol": "1.10", "snapshot": 13, "data": {"project": "VBAProject", "project_id": "project-0", "diagnostics": [ ]}}
```

`diagnostics` is what the `diagnostics` command returns for the project at
that snapshot. A query makes no event. Of several open projects with one
name, a client that did not ask for `same_project_names` gets events only
for the one it opened (see [Projects of one name](#projects-of-one-name)).

A client that asks for `module_text` events (1.3) gets one, before any
`diagnostics` events, for each module of a project it opened (with the
projects that one references) whose text is not the text the client has:
a change another connection made, or a file a `skills.call` command wrote
(vbacli on the shared service, cvr1 0249 finding 8), with the module's
whole text and version; a module the client had that is gone (removed, or
its project closed) has `text: null` and `removed: true`. A client that
opens a project another client already has open gets one, right after its
`workspace.open` response, for each module whose text is not what its file
held when this service last read or wrote it (the other client's unsaved
edit): the client read the file. So does a client that opens a project
beside another client's unsaved text of a file both projects include (cvr1
15:29 finding 7). A client's own edits (`module.set_text`,
`module.change`, `module.add`, and the listing changes their responses
carry) make no `module_text` event for it. An IDE on the shared service
uses it to replace the text of a document another client changed:

```json
{"event": "module_text", "protocol": "1.10", "snapshot": 21, "data": {"project": "Shared", "project_id": "project-2", "module": "Module2", "text": "Attribute VB_Name = ...", "version": 3}}
```

A rename from another connection includes `previous_module` with the old
name and `module` with the new name, along with the updated text.

### Error codes

| code | meaning |
|---|---|
| `invalid_request` | the line is not a JSON object with `id` and `command` |
| `not_initialized` | a command other than `initialize` before `initialize` |
| `protocol_mismatch` | `initialize` asked for another major version |
| `unknown_command` | the command id is not in the catalogue |
| `invalid_args` | a required argument is missing or has the wrong type |
| `project_not_found` | no open project has that name or `project_id` |
| `ambiguous_project` (1.10) | several open projects have that name; `details.projects` lists each with its `project_id` and `path` |
| `module_not_found` | no module has that name, or the name is ambiguous |
| `position_out_of_range` | the position is past the end of the module, or an edit range is reversed or splits a character |
| `symbol_not_found` | nothing resolves at the position, or the symbol id is unknown |
| `library_not_found` | the project references no library with that name and identity |
| `library_unavailable` | the library cannot be read; the message says why |
| `stale_snapshot` | `if_snapshot` names a snapshot the workspace has moved on from |
| `load_failed` | the project file could not be read or loaded |
| `duplicate_project`, `duplicate_module` | the name is already open |
| `rename_refused` | the rename is not valid; `details.reason` says why |
| `compile_failed` | `run`: the project does not compile; the message is the compiler's |
| `run_failed` | `run`: the backend could not run the procedure (budget spent, construct it does not run) |
| `not_editable` | `module.save`: the module has no file of its own |
| `hash_mismatch` | `module.save`: the file changed on disk since it was read or saved |
| `path_changed` | `module.save`: the file path (a symlink), or the path of another module read from the same file, names another file than when the save began |
| `conflicting_edits` | `module.save`: another open module read from the same file has other unsaved text |
| `io_error` | `module.save`: the file could not be read or written |
| `internal_error` | a fault in the service; the message says where |

## Handshake

The first request on a session is `initialize`:

```json
{"id": 1, "command": "initialize", "args": {"protocol": "1.10", "client": {"name": "dnakode", "version": "0.1"}, "position_encoding": "utf-16", "events": ["diagnostics"], "same_project_names": true}}
```

The response data:

```json
{
  "protocol": "1.10",
  "server": {"name": "calcvba-service", "version": "0.1.0"},
  "position_encoding": "utf-16",
  "commands": ["initialize", "shutdown", "ping", "workspace.open", "..."],
  "capabilities": ["class_headers", "same_project_names"],
  "events": ["diagnostics"],
  "workspace": "shared"
}
```

- `protocol` is `major.minor`. A client asking for another major version
  gets `protocol_mismatch`; minor versions only add commands and fields
  (1.1 added `skills.call`, 1.2 `edit.pretty_list` and `pretty_list` on
  the module commands, 1.3 the `module_text` event and `module.save`, 1.4
  `workspace`, 1.5 `linked` on `module.set_text` and `module.change`, 1.6
  `watch.check`, 1.7 a disk `path` on `module.add` and `module.rename`,
  1.8 `project.set_references` and `reference.available`, 1.9
  `declaration_errors` on `symbol.declared`, `library.types`,
  `library.members`, `project.members` and `symbol.search`, and the symbol
  kind `library`, and 1.10 `capabilities`, `same_project_names` and
  `project_id`).
- `capabilities` (1.10) names what the service can do beside its
  `commands`. A client asks whether a name is there and compares no
  versions. `class_headers`: a class or form module's text is its file's,
  export header included (since 1.3). `same_project_names`: see [Projects
  of one name](#projects-of-one-name). A later change that adds no command
  adds a name.
- `same_project_names` (1.10, default `false`) says that the client tells
  projects of one name apart by `project_id`.
- `position_encoding` is `utf-16` (the default: C# strings, Roslyn offsets)
  or `utf-8` (byte offsets). It sets what `column` and `offset` count.
- `events` lists the events the client wants (`diagnostics`,
  `module_text`, see Events); none by default. An unknown event is
  `invalid_args`.
- `workspace` (1.4, cvr1 06:00 finding 8) says whose workspace the client
  works in: `shared` on a `--listen` service, the one `--shared` and
  vbacli reach, where vbacli reads the client's unsaved text; `private` on
  `--stdio`, where no other client sees it. When `--shared` could not reach
  the service it serves its client alone: `private`, and `workspace_note`
  says why. An IDE shows that, so it never takes its private workspace for
  the shared one.

## Positions and names

A position in `args` is either

- `{"line": L, "column": C}`: 1-based line and 1-based column, as editors
  and RoslynSkills show them; or
- `{"offset": N}`: 0-based offset from the start of the module text.

Columns and offsets count UTF-16 code units, or bytes under
`position_encoding: "utf-8"`. `\r\n` counts as two units (as Roslyn and
DNA Kode's service positions do).

A position or range in a result carries all three:

```json
{"start": {"line": 3, "column": 5, "offset": 41}, "end": {"line": 3, "column": 10, "offset": 46}}
```

Names:

- `project`: a project name, case-insensitive (`"VBAProject"`). Optional
  when one project is open.
- `project_id` (1.10): an open project, as results name it. It goes beside
  `project`, `module` or `symbol_id` in any command, and wins over the
  project they name.
- `module`: a module name (`"Module1"`), or `"Project.Module"` when two open
  projects have a module of that name. Case-insensitive.
- `symbol_id`: a symbol's stable id (see Symbols).

Any command may carry `"if_snapshot": N`: the command fails with
`stale_snapshot` unless the current snapshot is `N`. Edits use it for
optimistic concurrency (Roslyn's `TryApplyChanges`).

### Projects of one name

Many workbooks' projects are named `VBAProject`. From 1.10 two such projects
can be open side by side, for a client that sends `"same_project_names":
true` in `initialize`. For another client the second open is
`duplicate_project`, as before.

- `project_id` is an opaque string, valid while the service runs and never
  given to another project. It is returned wherever a project's name is: in
  `ProjectInfo`, `ModuleInfo`, declarations, references, changes,
  diagnostics, symbols, search results, `module.save` and both events. Every
  client gets it.
- A plain project or module name is looked up among the projects the client
  opened, then among all. When several match the command fails with
  `ambiguous_project`; it never takes the first.
- A `project_id` whose project is closed is `project_not_found`.
- A `symbol_id` starts with its project's name, so it needs the `project_id`
  beside it where names are equal. The project it is read from may also be
  one that references the symbol's.
- A project and the projects it references, directly or not, must still have
  different names: the open, or the `project.set_references`, is
  `duplicate_project`. An Office file opens all the same when a workbook it
  references has the name of one already there; that reference is then not
  found.
- What other open projects reference is no reason to refuse an open, whoever
  opened them. A project opened this way can have the name of one that
  another project already sees through its references: for that other one
  the reference is not found, and for the project that has it, it is.
- A reference with a file is found by that file, not by its name.
- A reference without one (`workspace.open_inline`) keeps the project it
  found, whatever else of the name opens. When that one closes it is not
  found, though another of the name may be open, until a project of the
  name opens again: it then takes that one.
- `project.set_references` is also `duplicate_project` when another open
  project, which references this one, would come to see two projects of one
  name. The message names that project, and its file.

## Symbols

A symbol is something a name in the code refers to: a project, module or
class, a procedure or property, an event, a `Declare`, a `Type`, an `Enum`
and its members, a `Type` field, a variable, parameter, constant or label,
or a library member (a VBA library function, object or constant, or a
member of a referenced type library).

```json
{
  "symbol_id": "function:vbaproject.module1.twice",
  "name": "Twice",
  "kind": "function",
  "project_id": "project-0",
  "container": "VBAProject.Module1",
  "declaration": {"project": "VBAProject", "project_id": "project-0", "module": "Module1", "range": {"start": {}, "end": {}}},
  "type": "Long",
  "signature": "Public Function Twice(ByVal x As Long) As Long"
}
```

- `symbol_id` is `<kind>:<key>`. The key is the compiler's own identity
  for the symbol (`calcvba_bind::SymbolKey`): its declaration path, folded
  to lower case, with segments separated by `.`. For a source declaration
  that is the project, module, procedure and `Type` that contain it, then
  its name (`variable:vbaproject.module1.main.total`,
  `field:vbaproject.module1.pair.a`); an `Enum` member is a module-level
  name (`enum_member:vbaproject.module1.red`), a property accessor's
  parameter sits under `<property> get|let|set`
  (`parameter:vbaproject.counter.value let.v`) and a label's last segment
  ends in `:`. A library member is keyed by its library path
  (`library_function:vba.interaction.msgbox`), a member called late-bound
  on an `Object` or `Variant` by `*.<name>`. The id does not depend on
  where the declaration is in the text: it is stable across edits and
  sessions while the declaration keeps its name and container. It is
  matched case-insensitively, and the `<kind>:` prefix may be left out
  (it is not checked, so an id still finds a `Sub` made a `Function`).
  Every name answers from the binder's error-tolerant semantic model, so
  a name refers to exactly what the compiler binds it to.
- `project_id` (1.10) is the open project that declares the symbol, absent
  for a library member.
- `container` is the containing path as declared
  (`VBAProject.Module1.Main`), for display.
- `kind` is one of `project`, `module`, `class`, `sub`, `function`,
  `property`, `event`, `declare`, `type`, `enum`, `enum_member`, `field`,
  `variable`, `parameter`, `const`, `label`, `library_function`,
  `library_object`, `library_const`, `library` (a referenced library where
  it qualifies a name, `Excel` in `Excel.Range`; its id is `library:excel`).
- `declaration` is absent for library members (they have no source).
- `type` is the declared type (`Variant` when none is written), absent for
  modules, projects, types and labels.

## Command catalogue

`initialize` lists exactly these commands. A session on a sample project
(`crates/calcvba-service/tests/it/process.rs`, examples/native/classes, debug
build, 2026-12-08): initialize 0.03 ms, workspace.open 0.7, diagnostics 9.6
(the snapshot's first analysis and compile), symbol.at 0.2, symbol.references
0.9, edit.rename with apply 10.8 (the rename is checked by compiling the
renamed copy), compile 6.1, run 8.0 (compiling the session) then 0.6 for
the next run on it; 73 ms from process start to exit.

### Session

| command | args | data |
|---|---|---|
| `initialize` | `protocol`, `client`, `position_encoding` | see Handshake |
| `shutdown` | | `{}`; the process exits after the response |
| `ping` | | `{"pong": true}` |

### Workspace and modules

| command | args | data |
|---|---|---|
| `workspace.open` | `path`: a `.basproj` or `.vbp`, or an Office file (`.xlsm`, `.xlam`, `.xlsb`, `.xls`, `.docm`, `.pptm`, ...) | `{projects: [ProjectInfo]}`, the requested project last; `duplicate_project` (nothing opened) when a project of the closure has the name of an open project read from another file or made in memory, unless the client sent `same_project_names` |
| `workspace.close` | `project` | `{closed}`; its modules leave the workspace and projects referencing it no longer find it. On a listening service, a project another connected client opened stays open for it: `closed: false` (1.3) |
| `workspace.open_inline` | `project: {name, modules: [{name, kind, text}], references?: [name]}` | `{projects: [ProjectInfo]}` |
| `workspace.status` | | `{projects: [ProjectInfo]}` |
| `project.set_references` | `project`, `references: [Reference]` | `{projects: [ProjectInfo]}`, the project last, after the open projects it references, directly or not |
| `reference.available` | | `{libraries: [Library]}` |

A project is known by the file it was read from: opening a file whose
project is already open (by any spelling of its path) answers that project
and changes nothing. A project file's module text is its file's text as
read: a class or form file keeps its export header (`VERSION`, the `BEGIN
... END` designer block) and line breaks, and every position is a position
in that file. The compiler compiles the text with the header blanked to
spaces; a module the loader rewrites (a top-level mainline) keeps the
loader's text. An Office file's project is read through `calcvba-office`;
each module's text is its stream's source as the compiler compiles it,
`Attribute` lines included (the VBE's code pane hides them). Edits stay in
the workspace; the file is not written.
| `module.text` | `module` | `{module, text, version}` |
| `module.add` | `project`, `name`, `kind`, `text?`, `pretty_list?`, `path?` | `ModuleInfo` |
| `module.rename` | `module`, `new_name` | `ModuleInfo` (with `linked` when the file is shared) |
| `module.remove` | `module` | `{}` |
| `module.set_text` | `module`, `text`, `version?`, `pretty_list?`, `linked?` | `ModuleInfo` |
| `module.change` | `module`, `changes: [{range, text}]`, `version?`, `pretty_list?`, `linked?` | `ModuleInfo` |
| `module.save` | `module`, `expected_sha256?` | `{module, project, project_id, file, sha256}` |

- `ProjectInfo` is `{name, project_id, path?, modules: [ModuleInfo],
  references: [name]}`; `path` (1.10) is the file the project was read from.
  `ModuleInfo` is `{name, project, project_id, kind, version, line_count,
  file?}`.
- `kind` is `standard`, `class`, `document` or `form`.
- `project.set_references` (1.8) gives an open project the references listed,
  in place of the ones it has, in one snapshot. Every module keeps its text,
  unsaved edits included. It replaces closing and reopening the project,
  which a project another client has open does not take part in. A
  `Reference` is one of
  `{kind: "project", include}` (a `.basproj` or `.vbp`, absolute or from the
  project file's folder), `{kind: "host", include}` (a host object model),
  `{kind: "type_library", include, guid?, version_major?, version_minor?,
  lcid?, import_lib?}` and `{kind: "native", include, path?}`: a project
  file's reference items, meaning what they mean there. As there, names are
  looked up in projects first, then type libraries, then native libraries,
  each in the order given. A project that is not open is opened, with the
  projects it references, and stays open as if each client that opened the
  referring project had opened it. A project no longer referenced stays open
  until its clients close it. Refused with nothing changed: `load_failed`
  (a project file that cannot be read, or that is or references the project
  itself), `duplicate_project`, `conflicting_edits` (as `workspace.open`) and
  `invalid_args` (a malformed reference, or the project of an Office file). A
  library that cannot be found is not refused, as in a project file. The
  project system owns the project file and writes its reference items.
- `reference.available` (1.8) lists the type libraries registered on the
  computer, sorted by description, for a list as in the VBE's Tools >
  References. A `Library` is `{description, guid, version_major,
  version_minor, lcid, path, platforms}`, one for each id, version and
  language. `description` is what the library is registered as and can be
  empty. Windows keeps one registration for 32-bit and 64-bit programs, with
  a path for each: `platforms` holds `win32`, `win64` or both, those whose
  file exists, and `path` is the one for the service's own kind, or the other
  where there is only that. A library registered for one kind only is listed,
  since its types can be read, though its components may not run in programs
  of the other kind. Left out: libraries whose files are gone, and those
  registered as hidden or restricted, which are not for users. The list is
  empty where there is no Windows registry.
- `module.add` with `path` (1.7) inserts a file-backed module. Give an absolute
  path or a path relative to the project file. For a new file the service
  creates it with the module text under the edit lock. For an existing file
  the service reads its bytes as the checked-save baseline and uses supplied
  `text` as the editor buffer. If `text` is omitted, the buffer starts with
  the file text or is empty for a new file. `module.add` updates the open
  workspace. The project system owns the project file and its Includes.
- `module.rename` changes the component name and its `Attribute VB_Name` in
  the workspace. Its file path stays the same, and `module.save` writes the
  renamed document. The command edits the component's name only. If multiple
  projects include the file, the command renames all copies together and
  refuses when the copies have different text (`conflicting_edits`).
- `module.save` (1.3) writes the module's text to its file, as an IDE's
  save, under the write lock vbacli's edits take (cvr1 0249 findings 2 and
  8): the file is checked again as it is replaced (on Linux by exchanging
  the files), and only replaced if it still holds the bytes this service
  last read or wrote there, or those with `expected_sha256`; else
  `hash_mismatch` (`details.actual` is the SHA-256 the file holds) and
  nothing is written. When another program saves twice as the file is
  replaced (cvr1 06:00 finding 3), neither save is deleted: the file holds
  one and `details.recovery` names the file beside it with the other. A module with no file of its own (made in memory,
  or inside an Office file) is `not_editable`. An IDE that saves this way
  never interleaves with a vbacli edit; a program that writes the file
  directly can still race the replace where the filesystem has no
  exchange (Windows). Two projects can include one file (cvr1 0249
  finding 5): every other open module read from it takes the saved text
  (a `module_text` event, the saving client's included), unless it holds
  other unsaved text of its own: then `conflicting_edits`
  (`details.module` names it) and nothing is written. An Include that is
  a symlink is the file it names (cvr1 06:00 finding 2): the save writes
  that file and the link stays a link, as vbacli's edits do. The file the
  Include names is found once, for the modules it backs and for the write;
  if the Include names another file when the write starts, just before the
  replace or once it is done (a checkout retargeted the link meanwhile,
  cvr1 09:09 finding 4), the file is put back and the save is
  `path_changed` (`details.file`, `details.expected_target`,
  `details.actual_target`). So is the Include of every other module that
  takes the saved text (cvr1 12:19 finding 4): one retargeted meanwhile
  would take the text and digest of a file it no longer reads.
- With `linked: true` (1.5, default `false`; dk4, cvr1 06:00 finding 6 and
  12:19 finding 7) `module.set_text` and `module.change` also give every
  other open module read from the module's file (a file two projects
  include, Roslyn's linked documents) the text the command leaves in
  `module`, with the same `version`, in the same snapshot: no snapshot has
  the file's new text in one project and its old text in another. An
  editor of such a file sends its text once this way, not once per
  project, for a revert to the file's text too. `ModuleInfo` then has
  `linked: [ModuleInfo]`, the other modules written. A module with no file
  of its own has none. A service before 1.5 ignores `linked`: it writes the
  one module, and its answer has no `linked`. There an editor can only
  write each module in a request of its own, which another client sees as
  two snapshots, and a refusal of the second leaves the file with two
  texts; so an editor that shares a file between projects asks for 1.5
  (`initialize`'s `protocol`) and refuses an older service.
- Opening a project reconciles its files with their copies in open projects
  in one snapshot. Clean copies take the new disk text and digest. A common
  unsaved text keeps its original save digest and is shared with the new
  project. The service sends `module_text` events for affected clients.
  Different unsaved copies return `conflicting_edits` and leave the
  workspace at its existing snapshot.
- `module.change` applies its changes in order, each `range` naming the
  text left by the changes before it (as LSP's incremental sync does).
  `version` is the client's document version, echoed in `ModuleInfo`.
- With `pretty_list: true` (default `false`) the text the command gives is
  pretty-listed as the VBE does text given through
  `CodeModule.AddFromString`, `InsertLines` or `ReplaceLine` (see
  `edit.pretty_list`): the lines its text went into (for `module.add` the
  whole module, for `module.change` the lines of each change, for
  `module.set_text` the lines a line diff finds new or changed; lines
  between them are not listed) and, for a name they declare, every use of
  it in the project.
  `ModuleInfo` then has `changes: [ModuleChange]`, the edits the listing
  made, with ranges in the text the command itself left (what the client
  has after making its own change). The command makes one snapshot more.

### Syntax

| command | args | data |
|---|---|---|
| `syntax.tree` | `module`, `trivia?` (default `false`), `view?` (`document`, the default, or `compiler`) | `{root: Node}`; the compiler view adds `excluded: [{range, kind}]` |
| `syntax.classify` | `module`, `range?` | `{spans: [{range, class}]}` |
| `outline` | `module` | `{items: [OutlineItem]}` |
| `watch.check` | `expression` | `{valid: true}`, or `{valid: false, message: "Invalid watch expression"}` |

- `Node` is `{kind, range, children: [Node | Token]}`; `Token` is
  `{kind, text, range}`. The `document` view is the module's own text: the
  compiler's parse with each line conditional compilation leaves out as a
  token of its own, `Directive` for a `#Const`/`#If`/`#ElseIf`/`#Else`/
  `#End If` line (or a line it continues onto) and `InactiveText` for code
  in a branch that is not compiled, each without its indentation and line
  break. With `trivia: true` whitespace, line breaks, line continuations
  and comments are included too and the tokens' texts concatenate to the
  module text exactly (the tree is lossless). A class or form file's export
  header lines are `ExportHeader` tokens. `Directive`, `InactiveText` and
  `ExportHeader` tokens are included either way.
- The `compiler` view is the tree the compiler parses: the same text with
  the excluded lines blanked to spaces (offsets are the module text's), and
  `excluded` lists those lines (`kind` is `directive`, `inactive`, or
  `header` for an export header line).
- `class` is a lexical class (`keyword`, `identifier`, `comment`, `string`,
  `number`, `date`, `operator`, `punctuation`, `preprocessor` for a
  directive line, `inactive` for a line conditional compilation leaves out
  or an export header line),
  or for a name the kind of the symbol it resolves to (as in Symbols);
  `identifier` is a name that resolves to nothing. Spans are in text order;
  whitespace is not classified.
- `OutlineItem` is `{name, kind, range, selection_range, children}`.
- `watch.check` (1.6) is the VBE's Add Watch check: text that is not one
  expression (`1 +`, `x y`, `Dim x`, a line break, nothing) is refused with
  the VBE's message (dk3 Q1). Names are not looked up: a watch of a name the
  project does not define is added and shows `<Out of context>`.

### Diagnostics

| command | args | data |
|---|---|---|
| `diagnostics` | `project?` or `module?` | `{diagnostics: [Diagnostic]}` |

`Diagnostic` is `{code, severity, message, module, range}`. `diagnostics`
is the editor's list: the compiler's own error first (its first syntax
error, or its compile error), each other module's first syntax error, then
further syntax and compile errors from the binder's error-tolerant analysis
of the original text. `message` and `code` are the compiler's own.

### Symbols and navigation

| command | args | data |
|---|---|---|
| `symbol.at` | `module`, `position` | `{symbol: Symbol, range}`: the name at the position and what it refers to |
| `symbol.declared` | `module` | `{symbols: [Symbol], declaration_errors: [Diagnostic]}`: every declaration in the module; `declaration_errors` (1.9) are the declarations the compiler rejects, which are not among the symbols, and the lines that do not parse |
| `symbol.find` | `name`, `kind?`, `project?` | `{symbols: [Symbol]}`: declarations with that name |
| `symbol.search` (1.9) | `text`, `project?`, `scope?`, `library?`, `whole_word?` | see [Libraries](#libraries-and-the-object-browser) |
| `symbol.definition` | `symbol_id` or `module` + `position` | `{symbol: Symbol}` |
| `symbol.references` | `symbol_id` or `module` + `position`, `include_declaration?` (default `true`) | `{symbol: Symbol, references: [{module, range, is_declaration}]}` |
| `completion` | `module`, `position` | `{items: [{label, kind, symbol_id?}]}`: after `x.` the members of `x`, after `As`/`New` the types, else every name in scope, then the names of the referenced libraries and of the members of their application objects (`Excel`, `Range`; the members once the library has been read); `symbol_id` is the id `symbol.at` and `symbol.definition` use for what the item names, when the binder knows it |
| `hover` | `module`, `position` | `{range, kind, text}` |
| `type.info` | `module`, `position` | `{range, type}`: the innermost expression the compiler typed at the position, or a declared name's type |
| `type.members` | `type` (+ `project?`) or `module` + `position` | `{type, members: [{label, kind, symbol_id?}]}`: a class's public members, a `Type`'s fields, an `Enum`'s members, a module's public members, a library object's or type-library interface's members; `[]` for a built-in type |
| `signature.help` | `module`, `position` | `{label, parameters: [{name, label, optional, param_array}], active_parameter}`: the call the position is in (`symbol_not_found` outside a call) |

### Libraries and the object browser

| command | args | data |
|---|---|---|
| `library.types` (1.9) | `library`, `project?`, `guid?`, `version?` | `{library: Library, types: [{name, kind, creatable?, help?, hidden?}]}` |
| `library.members` (1.9) | `library`, `type`, `project?`, `guid?`, `version?` | `{library: Library, type, kind, members: [Member]}` |
| `project.members` (1.9) | `project?` | `{modules: [{name, kind, symbols: [Symbol], declaration_errors?}]}` |
| `symbol.search` (1.9) | `text`, `project?`, `scope?`, `library?`, `whole_word?` | `{matches, pending: [name], unavailable: [{library, message}]}` |

- `library` is the name code qualifies with, looked up in the project's
  references, or `VBA`, whose list is the compiler's own. Two references
  with one name are `invalid_args` until `guid`, and `version` (`"1.9"`)
  where that is not enough, say which.
- `Library` is `{name, description, guid?, version?, path?, platforms?}`.
  `VBA` has only the first two. `path` and `platforms` are those of the
  registered library: without one (always so on Linux and macOS) the answer
  comes from the descriptions CalcVBA ships, of Excel, Office, VBIDE and
  stdole.
- A library is read whole, once, on a thread of its own; Excel takes some
  seconds. Until then `library.types` and `library.members` answer
  `{library: {name, guid?}, pending: true}`, and `symbol.search` names it in
  `pending`: ask again. What was read is kept by the library's id and
  version, for every project. One that cannot be read is
  `library_unavailable`, or in the search's `unavailable`; it is tried again
  when it is asked for half a minute later.
- A type's `kind` is `class`, `interface`, `module`, `enum`, `type` or
  `alias`. `Member` is `{name, kind, signature, type?, accessors?, value?,
  default?, help?, hidden?}` with `kind` one of `sub`, `function`,
  `property`, `event`, `const`, `enum_member` and `field`. `accessors` are
  those a property has of `get`, `let` and `set`. `value` is a constant's,
  as VBA writes it, and `type` then the type of that value. Hidden and
  restricted types and members are left out without `include_hidden: true`.
- `project.members` has the modules in project order, with the symbols of
  `symbol.declared` but for parameters, local names and labels.
- `symbol.search` finds names that contain `text` (two characters or more;
  `whole_word` for equal names), ignoring case, in the `scope`: `project`
  (with the projects it references), `libraries`, or `all`, the default. A
  match in a library is `{library, type?, name, kind}`, one in a project
  `{project, container?, name, kind, symbol_id}`.
- All four are in pages: `limit` (500, for a search 200; at most 2000)
  counts types, members, symbols or matches, and `next_cursor` is there when
  there are more, to give as `cursor` with the same arguments. A module
  whose symbols do not fit goes on in the next page. A cursor from before
  the project's references changed is `invalid_args`. A search's cursor
  covers only the libraries that were read at its first page.

### Edits

| command | args | data |
|---|---|---|
| `edit.rename` | `symbol_id` or `module` + `position`, `new_name`, `apply?` (default `false`) | `{changes: [ModuleChange], late_bound_uses?: [Location], snapshot_after?}` |

- `ModuleChange` is `{module, edits: [{range, new_text}]}`, ranges in the
  text of the snapshot the command read.
- The edits are the declaration, every name the compiler binds to it (a
  type-declaration character or `[...]` around a name is kept) and, for a
  module-level member, its `Attribute Name.VB_...` lines. A file two
  projects include (cvr1 12:19 finding 1) has one text: the edits to it
  are made in every open module read from it, each a `ModuleChange` of its
  own with the same edits, and the rename is checked in each project, so a
  name the file binds to another declaration in another project refuses
  it (`breaks_compile` or `conflict`). A module read from that file with
  other text refuses it too (`conflict`).
  `late_bound_uses` are calls of a member of the old name on an `Object`
  or `Variant` value, made by name at run time; they are not renamed.
  vbacli's `edit.rename_symbol` is the same rename.
- A rename is checked before it is returned, in a copy of the solution
  with the edits made. It fails with `rename_refused` and
  `details.reason`: `not_renamable` (no declaration in the workspace's
  source, or a module or project), `invalid_name` (not an identifier, or
  it does not parse there, as a keyword does), `conflict` (the name is
  already declared in the scope, or any name in the workspace would bind
  to something else) or `breaks_compile` (a project gains a compile
  error; `details.new_errors` lists them as `diagnostics` does, placed in
  the renamed texts).
- With `apply: true` the edits become the workspace's next snapshot
  (`snapshot_after`); the envelope's `snapshot` is the one read.

| command | args | data |
|---|---|---|
| `edit.pretty_list` | `module`, `range?` (default: the whole module), `apply?` (default `false`) | `{changes: [ModuleChange], snapshot_after?}` |

`edit.pretty_list` pretty-lists the lines `range` touches (each with the
lines it continues onto with ` _`) as the VBE does to a line it takes in, a
line typed into a code pane once the caret leaves it as much as text given
through `CodeModule`; an editor calls it when the caret leaves a line it
changed. The rules are what Excel 365's VBE was seen to do
(`crates/calcvba-language-service/src/pretty.rs`, tests in its
`tests/it/pretty.rs`):

- a keyword takes its own case (`dim` -> `Dim`, `#end if` -> `#End If`) and
  `endif` becomes `End If`;
- spaces go around a binary operator and after `,`, `;` and a `:` that ends
  a statement, none after `(` or around `.`; a run of spaces after a
  declaration's keyword becomes one, and a run before a later token keeps
  that token's column (`Dim counter    As Long`); indentation stays;
- one spelling per name across the project: a name declared on the lines
  (`Dim`, `Const`, a procedure, a parameter, a `Type`, `Enum`, field, member
  or label) gives its spelling to every use of that name in the project,
  also where it names something else; any other name takes the spelling the
  project has (its declaration's, else the VBA library's, else its uses'),
  and a name new to the project keeps its own.
- a file two projects include (cvr1 15:29 finding 7) has one text: the
  edits to it are made in every open module read from it that has the text
  listed, each a `ModuleChange` of its own with the same edits (also in a
  module command's `changes` with `pretty_list: true`).

Spacing the VBE was not seen to change (literals, comments, the space
before a comment or `(`, named arguments, tabs) is left as written.

### Compile

| command | args | data |
|---|---|---|
| `compile` | `project` | `{ok, diagnostics: [Diagnostic]}` |

`compile` compiles what `run` compiles, as the host does when it loads the
project: each open project it references, referenced projects first, then
the project, up to the first that fails. For each it reports what the VBE's
Debug > Compile does: every module that does not parse, then the compiler's
first compile error once the project parses (the compile stops at the
first). Each diagnostic names its own project and module. `ok` is `false`
when there is an error. `diagnostics` stays per project.

### Run

| command | args | data |
|---|---|---|
| `run` | `module`, `procedure`, `arguments?`, `backend?`, `max_steps?` | `{output: [string], result, error, backend}` |

`run` calls a public Sub or Function of a standard module on the thread
that handles requests, with the current texts of its project and of the
open projects it references. `arguments` is an array of JSON values passed
as `Application.Run` passes Variants: a whole number in Long's range is a
Long, another number a Double, a string a String, `true`/`false` a Boolean,
`null` Null; give every parameter. `backend` is `vm3` (the default) or
`jit`; a construct the JIT does not run is `run_failed`, never a silent run
on VM3. `max_steps` bounds the run (no bound by default).

- `output` is each Immediate line the run's `Debug.Print`s print, in order,
  laid out as the Print method lays out an output list (`;` adjacent, `,` to
  the next 14-column zone, numbers with a sign space and a trailing space); the
  service writes nothing of a run to stdout or stderr. `MsgBox` returns its default
  button (`vbDefaultButton1` to `3`) and `InputBox` its default text.
- `result` is a Function's value as `{vartype, text}` (`text` as
  `Debug.Print` shows it), `null` for a Sub.
- `error` is `{number, description, source}` when the procedure ended with an
  untrapped VBA error (the output before it is kept), else `null`.

Module-level variables keep their values from one `run` to the next while
the workspace snapshot and the backend stay the same, as in the VBE until
an edit; any edit, or the other backend, starts on a fresh session.

### vbacli (CalcVBASkills)

| command | args | data |
|---|---|---|
| `skills.call` | `command_id`, `input?`, `cwd?` | vbacli's envelope |

`skills.call` runs a vbacli command (`tools/calcvba-skills`, its catalogue
is `vbacli list-commands`) and answers its envelope, `{ok, command_id,
version, data, errors, timings, transport}`, with `transport.mode`
`service`; a failed command is an envelope with `ok: false` in a response
with `ok: true`. A workspace whose project (`.basproj`, `.vbp` or Office
file) is open through `workspace.open` is the service's own: the command
reads the current snapshot, an IDE's unsaved text included
(`transport.workspace` is `shared`, positions are in that text). Its
writes go to the files of modules whose text the files hold, through
vbacli's checked transaction, and the service then holds the written text
(a new snapshot, with `diagnostics` events); a module with text a file
does not have (an editor's unsaved changes) is not written
(`unsaved_changes`, nothing written). A file behind a module of two open
projects is written once with one text (two texts: `conflicting_edits`,
nothing written), which every module it backs then holds. The service keeps each other
workspace these commands name loaded between calls and reloads it when its
files change on disk (`transport.workspace` is `cold`, `warm` or
`reloaded`). `cwd` is the client's absolute folder: relative
paths in `input` are read from it and paths in the envelope are shown
against it. vbacli and `vbacli mcp` send every workspace command this way
(see `tools/calcvba-skills/README.md`).

## Not yet implemented

Nothing planned is missing; `edit.normalize_case`, planned in 1.1, is
`edit.pretty_list` (case normalisation is part of the VBE's pretty listing).
