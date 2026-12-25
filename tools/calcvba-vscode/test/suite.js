const assert = require("assert");
const path = require("path");
const vscode = require("vscode");

async function until(what, look) {
  for (let turn = 0; turn < 300; turn++) {
    const found = await look();
    if (found) return found;
    await new Promise((resume) => setTimeout(resume, 50));
  }
  throw new Error(`no ${what}`);
}

exports.run = async () => {
  const folder = vscode.workspace.workspaceFolders[0].uri.fsPath;
  const document = await vscode.workspace.openTextDocument(path.join(folder, "Main.bas"));
  const editor = await vscode.window.showTextDocument(document);
  assert.strictEqual(document.languageId, "vba");
  await vscode.extensions.getExtension("DnaCalc.calcvba").activate();

  const at = new vscode.Position(4, 14);
  const [hover] = await until("hover", async () => {
    const all = await vscode.commands.executeCommand("vscode.executeHoverProvider", document.uri, at);
    return all.length && all;
  });
  assert.match(hover.contents[0].value, /Function Twice\(ByVal x As Long\)/);

  // Typing makes an error, and taking it back clears it.
  const errors = () => vscode.languages.getDiagnostics(document.uri);
  await editor.edit((edit) => edit.insert(new vscode.Position(5, 0), "    nope = 1\r\n"));
  await until("error", () => errors().some((e) => e.message.includes("nope") && e.range.start.line === 5));
  await vscode.commands.executeCommand("undo");
  await until("end of the error", () => errors().length === 0);

  const renamed = await vscode.commands.executeCommand("vscode.executeDocumentRenameProvider", document.uri, at, "Doubled");
  assert.strictEqual(renamed.get(document.uri).length, 3);

  // F5 with a breakpoint on Debug.Print.
  vscode.debug.addBreakpoints([new vscode.SourceBreakpoint(new vscode.Location(document.uri, new vscode.Position(5, 0)))]);
  const output = [];
  const messages = [];
  vscode.debug.registerDebugAdapterTrackerFactory("calcvba", {
    createDebugAdapterTracker: () => ({
      onDidSendMessage(message) {
        messages.push(message);
        if (message.event === "output") output.push(message.body.output);
      },
    }),
  });
  await document.save();
  await vscode.debug.startDebugging(undefined, {
    type: "calcvba", request: "launch", name: "test", program: document.fileName, entry: "Main",
  });
  await until("stop", () => messages.some((m) => m.event === "stopped"));
  const session = await until("session", () => vscode.debug.activeDebugSession);
  const stack = await session.customRequest("stackTrace", { threadId: 1 });
  assert.strictEqual(stack.stackFrames[0].line, 6);
  const total = await session.customRequest("evaluate", { expression: "total", frameId: stack.stackFrames[0].id, context: "watch" });
  assert.strictEqual(total.result, "42");
  await session.customRequest("continue", { threadId: 1 });
  await until("output", () => output.join("").includes("42"));
};
