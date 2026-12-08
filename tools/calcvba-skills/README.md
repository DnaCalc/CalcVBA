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
  `total_ms`) and `transport` (`cli` or `mcp`; workspace `cold`, `warm` or
  `reloaded`). Error codes shared with calcvba-service are spelled as
  [its protocol](../../docs/design/calcvba-service-protocol.md) spells them.
- `--symbol Module.Member` addressing (also `Project.Module.Member`,
  `Module.Type.Field`, `Module.Proc.Local`, unique bare names and
  calcvba-service `kind:Project.Module.Member` ids).
- Edits checked by SHA-256, all-or-none, dry-run capable, with the
  compiler's diagnostics after the edit and the errors the edit added.
- `list-commands`, `describe-command`, `quickstart`; the catalog in
  `src/catalog.rs` is the one source for CLI parsing, validation and the MCP
  tools' schemas. The MCP server shows 11 tools plus `vba_run`, with a
  parameter cheat-sheet in its instructions.

Names come from the binder's semantic model (`calcvba_bind::analyze_program`:
every bound name linked to a symbol with a stable key), so references, call
hierarchies and rename agree with what the compiler compiles; a rename is
bound again before it is written and refused if any name would bind
differently. Outlines, completions and the Debug > Compile view of
diagnostics come from `calcvba-language-service`. Positions are file lines and
columns: a class file's `VERSION`/`BEGIN … END` header lines count, as an
agent reads the file, though the compiler does not see them.

A workspace can also be an Office file: its VBA project is read with
`calcvba-office` (nothing runs, and Office is never started), each module
gets a path inside the file (`Book.xlsm/Module1.bas`), and applied edits go
back through `Project::put_module` and `OfficeFile::to_bytes`, the file
replaced through a temporary file. Type libraries the catalog cannot load
(Office's own object library among them) are listed as
`unavailable_libraries`, and errors that may name their members are marked.

The CLI loads the workspace per call (about 0.3 ms for the sample in a
release build); the MCP server keeps it loaded and reloads it when a file
changes on disk. Once calcvba-service (dc-jz14k.9) serves these queries,
both can reach it instead of loading the workspace themselves.

Tests: `cargo test -p calcvba-skills` (sample project
`examples/skills/Orders`, copied to a scratch folder for edits).
