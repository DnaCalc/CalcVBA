# Run CalcVBA in a browser worker

Build the WebAssembly module and place it beside the JavaScript modules.

```sh
cargo rustc --release -p calcvba-host --features browser-worker \
  --target wasm32-unknown-unknown --lib --crate-type cdylib -- \
  -Clink-arg=--export-table -Clink-arg=--growable-table
cp target/wasm32-unknown-unknown/release/calcvba_host.wasm examples/browser/
```

VBA is compiled to WebAssembly in the worker
([design](../../docs/design/webassembly-jit.md)). Add `--no-default-features` for a smaller module
that runs VBA on VM3, the interpreter. A page whose security policy forbids making code needs that
one.

Serve the directory over HTTPS or loopback HTTP. For modal dialogs, send
`Cross-Origin-Opener-Policy: same-origin` and
`Cross-Origin-Embedder-Policy: require-corp` and supply an `onDialog` handler.
Open `probe.html` to check arithmetic, the local clock, dialog replies, file
operations, settings, and call-time refusals. The page can also run without
cross-origin isolation.

```js
import { runVba } from "./runner.mjs";

const text = await runVba(source, {
    onPrint: console.log,
    onDialog: async dialog => replyFromPage(dialog),
    locale: "en-ZA",
    timeZone: "Africa/Johannesburg",
    settingsKey: "my-project",
});
```

The source contains a parameterless public `Main` procedure. Supply sibling
modules with `modules`, an array of `{ name, source, class }` records. Omit
`class` for standard modules. The worker checks the project in Windows-faithful
mode. `runVba` resolves to the text of a function result or
an empty string after a Sub. Pass an `AbortSignal` as `signal` to cancel the
worker.

Each run starts with a fresh virtual C drive. Pass `files` with absolute C drive
paths as keys and `Uint8Array` contents or `null` for empty directories.
`onFiles` receives the resulting files and directories in the same format.

`CreateObject` makes CalcVBA's own classes: `Scripting.Dictionary` and
`Scripting.FileSystemObject`, `VBScript.RegExp`, `ADODB.Stream`, MSXML's DOM,
the .NET hash, text and list classes, and MSForms's `DataObject`. Files are
those of the virtual drive.

A dialog handler receives a `message` with prompt and VBA style, or an `input`
with prompt and default value. Return the selected VBA button number for a
message and the entered text for input. An optional time zone takes an IANA
name. Without a time zone the clock follows the browser's local zone. Locale
formatting uses the en-ZA model when requested explicitly or through the
browser's language, otherwise en-US.

Supply a nonempty `settingsKey` to enable VBA settings. Workers with the same
key on the same origin share an IndexedDB store. Runs with that key execute
serially and report their result after the settings transaction completes.
A dialog handler must reply before starting another run with the same key.
