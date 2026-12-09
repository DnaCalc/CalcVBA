# CalcVBASkills

Agent tooling over the CalcVBA compiler, modelled on RoslynSkills: the
`vbacli` command line and a slim stdio MCP server (`vbacli mcp`). The agent
instructions are in [skills/calcvba-skills/SKILL.md](skills/calcvba-skills/SKILL.md).

What it copies from RoslynSkills:

- Dotted command families: `workspace.info`, `ctx.*` (outline, member source,
  windows, search with a syntax filter, symbol context, completions),
  `nav.*` (symbol, references, call hierarchy), `diag.get_diagnostics`,
  `edit.*` (rename, transaction) and `query.batch`.
- One flat envelope: `ok`, `command_id`, `version`, `data`,
  `errors[{code, message, details?}]`, `timings` (`load_ms`, `execute_ms`,
  `total_ms`) and `transport` (`service`, `cli` or `mcp`, with `fallback`
  saying why a call did not run in the service; workspace `cold`, `warm`,
  `reloaded` or `shared`). Error codes shared with calcvba-service are spelled as
  [its protocol](../../docs/design/calcvba-service-protocol.md) spells them.
- `--symbol Module.Member` addressing (also `Project.Module.Member`,
  `Module.Type.Field`, `Module.Proc.Local`, unique bare names and
  calcvba-service `kind:Project.Module.Member` ids).
- Edits checked by SHA-256, all-or-none, dry-run capable, with the
  compiler's diagnostics after the edit and the errors the edit added. An
  applied edit takes this user's write lock (`edit.lock` in the service's
  private folder, an OS file lock that another writer, such as an editor's
  save, can take too), reads every file again and writes nothing if one
  changed since it was read (`hash_mismatch`), stages each in a temporary
  file of its own and checks each file again as it replaces it (on Linux
  by exchanging the files and checking the one exchanged out; if another
  program saved twice meanwhile, the file keeps one save and
  `details.recovery` names the file beside it that holds the other). A
  symlinked module file is written through to the file it names, the one
  it named when the edit began: if the link names another file by the
  time a file is replaced or the edit is done, the files are put back and
  the edit is `path_changed`. Modules
  of two projects backed by one file must get the same text
  (`conflicting_edits`), and that file is written once; the path of each
  module it backs must still name it, as the path written through must.
- `list-commands`, `describe-command`, `quickstart`; the catalog in
  `src/catalog.rs` is the one source for CLI parsing, validation and the MCP
  tools' schemas. The MCP server shows 11 tools plus `vba_run`, with a
  parameter cheat-sheet in its instructions.

Names come from the binder's semantic model (`calcvba_bind::analyze_program`:
every bound name linked to a symbol with a stable key), so references, call
hierarchies and rename agree with what the compiler compiles. The rename is
`calcvba-language-service`'s, the one calcvba-service's `edit.rename` uses:
it is bound again before it is written and refused if any name would bind
differently or a compile error is added. Outlines, completions and the Debug > Compile view of
diagnostics come from `calcvba-language-service`. Positions are file lines and
columns: a class file's `VERSION`/`BEGIN … END` header lines count, as an
agent reads the file, though the compiler does not see them.

A workspace can also be an Office file: its VBA project is read with
`calcvba-office` (nothing runs, and Office is never started), each module
gets a path inside the file (`Book.xlsm/Module1.bas`), and applied edits go
back through `Project::put_module` and `OfficeFile::to_bytes`, the file
replaced the same way, if its bytes are still those the project was read
from. Type libraries the catalog cannot load
(Office's own object library among them) are listed as
`unavailable_libraries`, and errors that may name their members are marked.

The CLI and the MCP server run commands in calcvba-service, the warm
process, the way RoslynSkills' CLI uses its WorkspaceHost daemon
(`src/service.rs`): each finds the service at this user's endpoint (a Unix
socket in `$XDG_RUNTIME_DIR/calcvba` or `<temp>/calcvba-<uid>`, mode 0700;
a named pipe on Windows), named after the `calcvba-service` executable next
to vbacli, or starts it there, and sends the command as `skills.call` with
the caller's folder, so relative paths read and show as in process. The
service keeps each workspace loaded between calls and reloads it when a
file changes on disk. A project an IDE has open in the service (through
`workspace.open`) is read from the service's snapshot, the IDE's unsaved
text included (workspace `shared`); an edit writes only modules whose text
their files hold (else `unsaved_changes`, nothing written), and the service
then holds what it wrote. The service exits after 15 minutes without a call
(`CALCVBA_SERVICE_IDLE_SECONDS`). When it cannot start (no executable,
`CALCVBA_SERVICE=off`) the command runs in process and `transport.fallback`
says why; a lost connection during an edit is an `io_error`, not a second
try. `vbacli service status|stop` shows or stops it (on Windows a running
service holds its executable, so stop it before rebuilding). On a generated
60-module project (13,400 lines, release build), `diag.get_diagnostics` took
714 ms per in-process call and 7 ms on the warm service;
`nav.find_references` 452 ms and 9 ms.

Tests: `cargo test -p calcvba-skills` (sample project
`examples/skills/Orders`, copied to a scratch folder for edits); routing
through a service process: `cargo test -p calcvba-service --test it skills::`.
