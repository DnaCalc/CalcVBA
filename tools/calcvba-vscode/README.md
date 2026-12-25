# CalcVBA for VS Code

VBA in `.bas`, `.cls` and `.frm` files: errors as you type, completion, signatures, go to
definition, references, rename, and debugging with breakpoints. The work is done by `calcvba-cli`
and `calcvba-service`, which you install separately; keep them in one folder and on the PATH, or
name `calcvba-cli` in the setting `calcvba.path`.

- Open the folder that holds the `.basproj`. A module outside any project is checked on its own.
- F5 runs the open module's `Main`. A `launch.json` can name another procedure (`entry`) or attach
  to a running program by `processId`.
- "CalcVBA: Restart the language server" starts it again after you replace the programs.

[Editors](../../docs/reference/EDITORS.md) says what the server offers and how other editors use it.

## Build and test

```
npm ci
npm run package
code --install-extension calcvba-0.1.0.vsix
CALCVBA_CLI=/full/path/to/calcvba-cli npm test
```

The test runs in a VS Code of its own, which it downloads. On Linux without a screen, use
`xvfb-run -a npm test`.
