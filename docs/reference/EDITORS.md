# VBA in the editor of your choice

`calcvba-cli` connects VBA to any editor that speaks two open protocols:

- `calcvba-cli lsp`: the Language Server Protocol. Errors as you type,
  completion, the declaration under the cursor, parameters of the call you are
  in, go to definition, references, rename, an outline, names in the whole
  project, colors by meaning, and the VBA editor's own formatting of a line.
- `calcvba-cli dap`: the Debug Adapter Protocol. Breakpoints, stepping,
  variables, watches and the Immediate window.

Both use standard input and output, so an editor needs only the command. Keep
`calcvba-service` in the same folder as `calcvba-cli` (or name it in the
environment variable `CALCVBA_SERVICE`).

## What it opens

- **A project folder**: a `.basproj` or `.vbp` file with its `.bas`, `.cls` and
  `.frm` files. The language server finds the project file in the folder you
  opened, or beside or above the file.
- **The macros of a workbook**: `calcvba-cli export-vba Book.xlsm --out-dir
  Book.vba` writes them as a project folder, and `calcvba-cli write-vba
  Book.xlsm --project Book.vba/VBAProject.basproj --out Book2.xlsm` puts them in
  a new workbook.
- **A single file** that no project includes: it is checked by itself, with
  Excel's and Office's object models.

**Two workbooks at a time.** Most workbooks call their project `VBAProject`.
Projects of one name can be open side by side, in one editor or in several, and
each keeps its own modules. Only a project that references another of its own
name, or two of one name, directly or not, is not opened: its code could not
tell them apart. The editor then says `Cannot open …`, and checks each file of
that folder by itself. Give one of the projects another name: change
`<ProjectName>` in its `.basproj` file, and any code that spells the old name
out.

Source files are UTF-8.

## Neovim 0.11 or later

Tried with Neovim 0.11.5 on Linux. In `init.lua`:

```lua
vim.filetype.add({ extension = { bas = "vb", cls = "vb", frm = "vb" } })

vim.lsp.config("calcvba", {
  cmd = { "calcvba-cli", "lsp" },
  filetypes = { "vb" },
  root_dir = function(buffer, use)
    use(vim.fs.root(buffer, function(name)
      return name:match("%.basproj$") ~= nil
    end))
  end,
})
vim.lsp.enable("calcvba")
```

Debugging, with the plugin [nvim-dap](https://github.com/mfussenegger/nvim-dap):

```lua
local dap = require("dap")
dap.adapters.calcvba = {
  type = "executable",
  command = "calcvba-cli",
  args = { "dap" },
}
dap.configurations.vb = {
  {
    type = "calcvba",
    request = "launch",
    name = "Run Main in this file",
    program = "${file}", -- or the project's .basproj file
    entry = "Main", -- or "Module1.Main"
  },
}
```

A `.cls` or `.bas` file can also be LaTeX or another BASIC. Give the file type
only in your VBA folders if you use those too.

## VS Code

[tools/calcvba-vscode](../../tools/calcvba-vscode/README.md) is a small extension with the
language and the debugger. It isn't in the marketplace: build the `.vsix` there and install it.
If `calcvba-cli` isn't on the PATH, name it in the setting `calcvba.path`. F5 runs the open
module's `Main`.

## Other editors

Not tried yet. An editor that lets you name a language server's command needs
`calcvba-cli lsp`, the file extensions `bas`, `cls` and `frm`, and the folder of
the `.basproj` file as the root.

## Attach to a running program

`calcvba-cli dap` attaches by process id (`"request": "attach"`, `"processId"`) to a program that
waits for a debugger, such as DNA Calc or `calcvba-cli debug --listen`. If it answers that the
process is not a CalcVBA host waiting for a debugger although it is:

- Take `calcvba-cli` and the program from the same version of CalcVBA. On Linux and Mac the file
  through which they meet moved on 26 December 2026.
- On Linux and Mac both need the same `XDG_RUNTIME_DIR`. An editor in a container or started over
  ssh may have another.

## With DNA Calc, DNA Kode or vbacli open on the same files

The language server joins your user's shared `calcvba-service`, which those
programs use too. All of them then work on one text: an edit you have not saved
is seen by the others, and theirs arrives in your editor as a change you can
undo. When you close a file without saving, your edits go and the text from
before them returns. If two programs change the same module at the same moment,
the later change wins.

Set `CALCVBA_SERVICE=off` to keep an editor's text to itself.

## Limits

- The controls of a UserForm are not known to the checks, so code that names
  them shows errors.
- There is no completion after `Worksheets(1).`, which Excel declares as
  `Object`; a variable declared `As Worksheet` has it.
- Files changed by another program are read again only if the editor reports
  them (LSP's `workspace/didChangeWatchedFiles`). A project file is also read
  again without that, as in Neovim on Linux: at your next edit, or the next
  thing the editor asks. So is a new one, for the files you have open that are
  in no project yet.
