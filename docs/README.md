# Documentation

Start with the [README](../README.md), [charter](../CHARTER.md) and
[architecture](ARCHITECTURE.md).

- [Project files](spec/BASPROJ_SPEC_V1.md)
- [Embedding and early binding](spec/HOSTING_AND_EARLY_BINDING.md)
- [VBA grammar](spec/VBA_GRAMMAR_V1.md)
- [VBA types](spec/VBA_TYPE_SYSTEM_V1.md)
- [Expressions and calls](spec/VBA_EXPRESSION_CALL_SEMANTICS_V1.md)
- [Projects and references](spec/PROJECT_MODULE_REFERENCE_SPEC_V1.md)
- [Value layout](spec/CALCVBA_REPRESENTATION_LAYOUT_DOCTRINE_V1.md)
- [Pointer helpers](spec/CALCVBA_POINTER_HELPERS_CONTRACT_V1.md)
- [VBA in the editor of your choice](reference/EDITORS.md): the language server and
  the debug adapter
- [The JIT on WebAssembly](design/webassembly-jit.md)
- [Runtime errors](OXIR_VM3_ERROR_MODEL.md), [diagnostics](DIAGNOSTICS.md),
  [error codes](ERROR_CODES.md)

Run `./scripts/check.ps1` for fmt, strict Clippy and workspace tests.
