---
name: calcvba-skills
description: Compiler-backed VBA navigation, references, rename, edits and compile diagnostics with CalcVBASkills (vbacli). Use when the user asks to understand, refactor, rename or fix VBA code in a .basproj/.vbp project, a folder of exported .bas/.cls/.frm files, or the VBA project inside an Office file (.xlsm, .xlam, .xlsb, .xls, .docm, ...). Not for worksheet data or non-VBA code.
license: MIT
compatibility: Claude Code or any agent with a shell; Rust toolchain to build vbacli from the CalcVBA checkout, or the calcvba-skills MCP server.
metadata:
  author: DNA Kode
  mcp-server: calcvba-skills
allowed-tools: "Bash Read Write Edit Grep Glob"
---

# CalcVBASkills (vbacli)

vbacli answers from the CalcVBA compiler itself: its parser and its binder.
References are the names the binder binds to a symbol (not text matches;
each symbol has a stable `key` such as `orders.pricing.lineprice`), renames
are checked by binding the renamed code again, and diagnostics are the
compile errors the compiler reports.

## Run it

- In the CalcVBA checkout: `scripts/vbacli <command> ...` (builds
  `target/release/vbacli` once). Elsewhere: `vbacli` on PATH.
- Workspace: `--workspace <.basproj|.vbp|folder|Office file>`; default
  `CALCVBA_WORKSPACE` or the current folder (one project file there, its
  .bas/.cls/.frm files, or its one Office file).
- An Office file's modules have paths inside it (`Book.xlsm/Module1.bas`,
  lines as an exported file without the class header). Edits are written back
  into the file (close it in Office first); a module's `Attribute` lines
  cannot be changed there. Writing drops the file's compiled VBA cache, so
  the file gets smaller and Office recompiles the project from its source. Office's own object library is not available, so
  an error marked `possible_library_name` (see `unavailable_libraries`) may
  compile in Office: judge an edit by `new_errors`.
- Calls run in calcvba-service, which vbacli starts next to itself and
  which keeps the workspace loaded between calls (`transport.mode`
  `service`); without it they run in process (`transport.fallback` says
  why). `vbacli service stop` stops it.
- MCP: `vbacli mcp` serves 11 tools plus `vba_run` over stdio; the server's
  instructions carry a parameter cheat-sheet, so call tools directly.
  Claude Code: `claude mcp add calcvba-skills -- /path/to/vbacli mcp`.

## Rules

- Every call prints one JSON envelope: check `ok`, read `data`, branch on
  `errors[0].code`; `timings` has `load_ms`, `execute_ms`, `total_ms`.
- Address declarations by symbol (first argument, or `--symbol`):
  `Module.Member`, `Module.Type.Field`, `Module.Proc.LocalOrParam`,
  `Project.Module.Member`, or a bare member name when it is unique (else
  `symbol_ambiguous` lists candidates). Or give `file line column` (1-based,
  as the file reads: class header lines count).
- A module is named by its name (`Main`) or its file: as output shows it
  (paths are relative to the current folder), relative to the workspace,
  or a bare file name (`Main.bas`).
- VBA is case-insensitive; so is search, unless `--case-sensitive`.
- Use `nav.find_references` / `edit.rename_symbol` rather than text search
  and replace: VBA reuses names (`Total` the property vs `FormatTotal`, a
  local vs a member) and only resolution tells them apart.
- Edit through `edit.transaction` with the `sha256` that `ctx.member_source`
  or `ctx.read_window` returned (the whole file's hash); a `hash_mismatch`
  means re-read. Text is matched exactly; LF in your text matches a CRLF
  file. With the project open in an IDE (DNA Kode) through calcvba-service,
  `transport.workspace` is `shared`: you read the IDE's text, unsaved edits
  included, and `unsaved_changes` means the user has edits in that module
  they have not saved; ask them to save, then re-read. One file can be a
  module of two open projects (`App.Util` and `Lib.Util`): edit it through
  one of them (`conflicting_edits` means two different texts for one
  file); the other project gets the same text. `ctx.read_window` prefixes lines with `N: ` (pass
  `--include-line-numbers false` to copy text); `ctx.member_source` does not.
- After an edit or rename, `new_errors` lists the compile errors the change
  added (empty: it broke nothing, even if the project had errors before).
  `diagnostics_after` is the VBE's view: Debug > Compile stops at the first
  compile error per project. `diag.get_diagnostics --all` lists every one.
- Mutating commands: `edit.rename_symbol` is a dry run unless `--apply`;
  `edit.transaction` applies unless `"apply": false`.
- `edit.transaction` pretty-lists the lines it changes as the VBE lists code
  given to it (`dim x as long` -> `Dim x As Long`, `x=x+1` -> `x = x + 1`).
  A name you use takes the spelling the project has; a name you declare
  re-cases every use of it in every module (`pretty_listed` names the
  modules the listing changed). `"pretty_list": false` writes text as given.

## Start

```bash
scripts/vbacli quickstart
scripts/vbacli workspace.info --workspace examples/skills/Orders
scripts/vbacli ctx.outline Order --workspace examples/skills/Orders
```

## Workflows

Find references (1 call; the declaration itself only with `--include-declaration`):

```bash
vbacli nav.find_references Pricing.LinePrice
```

Understand a member (1 call: source, references, callers, callees, module errors):

```bash
vbacli ctx.symbol_context Order.AddLine
```

Callers and callees, several levels:

```bash
vbacli nav.call_hierarchy Pricing.LinePrice --direction incoming --max-depth 3
```

Rename (preview, then apply; 2 calls):

```bash
vbacli edit.rename_symbol Pricing.LinePrice LineAmount
vbacli edit.rename_symbol Pricing.LinePrice LineAmount --apply
```

The preview lists each edited line once: `text` (before), `after` and the
edited `columns`.
Success: `applied: true` and `new_errors` empty.
`rename_refused` carries `details.reason`: `not_renamable` (library or
module name), `invalid_name`, `conflict` (a name would bind to something
else, or the new name is already declared in that scope) or
`breaks_compile`. `late_bound_uses` lists calls by name on `Object` or
`Variant` values that may mean the member; they are not renamed.

Fix a compile error (3 calls):

```bash
vbacli diag.get_diagnostics                    # file, line, column, message, line_text (--all: every error)
vbacli ctx.read_window Order.cls 23 27         # text and sha256
vbacli edit.transaction --input '{"operations":[{"kind":"replace_text","file_path":"Order","old_text":"WithVatt(mNet)","new_text":"WithVat(mNet)","expected_sha256":"<sha256>"}]}'
```

Replace or add a whole procedure:

```bash
vbacli edit.transaction --input @ops.json      # {"operations":[{"kind":"replace_member","symbol":"Pricing.WithVat","new_text":"Public Function WithVat(...)\n...\nEnd Function"}]}
```

Operation kinds: `replace_text {file_path, old_text, new_text, replace_all?}`,
`insert_text {file_path, anchor_text, insert_text, position}`,
`replace_span {file_path, start_line, start_column, end_line, end_column, new_text, expected_text?}`,
`set_content {file_path, new_content}`, `replace_member {symbol, new_text, member_kind?}`,
`insert_member {file_path, new_text, after?|before?}`, `delete_member {symbol, member_kind?}`.
`file_path` takes a module name too. All operations apply or none do.

Members at a caret (what the compiler accepts after `first.`, including VBA
library and type-library members):

```bash
vbacli ctx.completions Main.bas 8 11 --prefix Add
```

Several read-only questions in one call (`input` as each command's
parameters, see `describe-command`; each result has its own `ok`, and
`failed` counts the failures):

```bash
vbacli query.batch --input '{"queries":[{"command_id":"ctx.outline","input":{"module":"Pricing"}},{"command_id":"diag.get_diagnostics"}]}'
```

Run the code after an applied edit, in a CalcVBA checkout (VM3;
`Debug.Print` lines on stdout):

```bash
cargo run -q -p calcvba-cli -- run-project examples/skills/Orders/Orders.basproj --entry Main.Main
```

Search with a syntax filter:

```bash
vbacli ctx.search_text LinePrice --syntax-filter invocations   # also: code, comments, strings, identifiers, declarations
vbacli ctx.search_text "m(Net|Lines)" --mode regex --whole-word
```

## Troubleshooting

- `invalid_args`: run `vbacli describe-command <id>` once, fix the input.
- `workspace_not_found` / `load_failed`: pass `--workspace` with the
  project file; a folder with two project files is ambiguous.
- `not_editable`: the module has no source file (a loader-generated module),
  or the edit changes an `Attribute` line of a module inside an Office file,
  or the Office file's VBA project is signed.
- `symbol_not_found` at a position: point the column at a name, not at
  whitespace or a keyword.
- If you fall back to plain text edits, say so and why.
