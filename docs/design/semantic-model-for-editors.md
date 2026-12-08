# The binder's semantic model as the editors' source of names

Agreed 2026-12-08 between the binder (`calcvba-bind`, dc-jz14k.8) and the
language service (`calcvba-language-service`, dc-jz14k.5). The language
service, `calcvba-service` and `vbacli` do not resolve names themselves:
they read what the compiler bound.

## What the binder publishes

`calcvba_bind::analyze_program(manifest, typelibs, mode) -> SemanticModel`
binds a project as the compiler does, recording an error instead of
stopping at it. The first error is the one an ordinary compile returns, at
the same place.

- `errors`: every compile error, located (module and span). A module that
  does not parse still binds as far as its tree recovered: its first parse
  error comes as the compile reports it, then one per further line that
  does not parse, and no binder error on such a line. A rejected
  declaration (a duplicate, a misplaced `WithEvents`) is reported at the
  declaration and left out; the analysis goes on.
- `symbols`: every symbol, each with a `SymbolKey`, its folded declaration
  path (`vbaproject.module1.main.total`), the same in every analysis of the
  same declarations, in every snapshot, and in the analysis of each
  project that references the declaring one. It does not depend on where
  the declaration is in the text.
- `references`: every name the binder bound, linked to its symbol's key:
  plain, qualified (`Lib.Util.F` links `Lib`, `Lib.Util` and `F`) and `With`
  member names, `For` and `Next` counters, named arguments (`x:=`), type
  names in `As` and `New`, labels, and late-bound members (`*.name`).
- `SourceLocation` is `{project, module, span}`: the project and the
  module's `VB_Name`, so equal module names in two projects stay apart.
- A referenced project's procedure bodies are not bound when its referrer
  is analysed; its references come from analysing it as its own project.

## How the language service reads it

- Each project's analysis in a snapshot holds one model, built on first
  use, over the module texts with unparsable lines blanked (offsets kept),
  so a module being edited still binds.
- Symbol ids are `<kind>:<SymbolKey>`; lookups fold case and ignore the
  kind. Definition is the symbol's declaration; references are the bound
  uses in every project's own modules; rename edits exactly those and is
  checked by binding the renamed copy.
- Editor diagnostics are the model's errors; `compile` stays fail-fast.
- Completion asks what could be written at a position, which the model
  does not record; it still walks the resolution environment's scopes.
  Each item carries the id navigation uses for what it names: the binder
  makes the key (`SymbolKey::of_symbol` for a symbol of the environment,
  `SymbolKey::of_binding` for a resolved library member), and an item keeps
  a source symbol's id only when a project's model has that key.

## Syntax

The compiler parses after conditional compilation (directive lines and
inactive code blanked to spaces). `Solution::document_tree` puts those lines
back as `Directive` and `InactiveText` tokens, so the editor has a lossless
tree of the module's own text beside the compiler's view, at the same
offsets.
