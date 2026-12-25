// CalcVBA in VS Code: starts `calcvba-cli lsp` for the language and `calcvba-cli dap` for the
// debugger. Everything about VBA is theirs.
const vscode = require("vscode");
const { LanguageClient } = require("vscode-languageclient/node");

let client;

const program = () => vscode.workspace.getConfiguration("calcvba").get("path") || "calcvba-cli";

async function start() {
  const run = { command: program(), args: ["lsp"] };
  client = new LanguageClient("calcvba", "CalcVBA", { run, debug: run }, {
    documentSelector: [{ scheme: "file", language: "vba" }],
  });
  try {
    await client.start();
  } catch (error) {
    client = undefined;
    const choice = await vscode.window.showErrorMessage(
      `CalcVBA did not start (${error.message}). Is calcvba-cli installed? The setting calcvba.path says where it is.`,
      "Open the setting",
    );
    if (choice) {
      await vscode.commands.executeCommand("workbench.action.openSettings", "calcvba.path");
    }
  }
}

async function stop() {
  const running = client;
  client = undefined;
  await running?.stop();
}

exports.activate = async (context) => {
  context.subscriptions.push(
    vscode.commands.registerCommand("calcvba.restart", async () => {
      await stop();
      await start();
    }),
    vscode.workspace.onDidChangeConfiguration(async (change) => {
      if (change.affectsConfiguration("calcvba.path")) {
        await stop();
        await start();
      }
    }),
    vscode.debug.registerDebugAdapterDescriptorFactory("calcvba", {
      createDebugAdapterDescriptor() {
        if (!vscode.workspace.isTrusted) {
          throw new Error("Trust this folder to run its code.");
        }
        return new vscode.DebugAdapterExecutable(program(), ["dap"]);
      },
    }),
    // F5 in a module without a launch.json runs its Main.
    vscode.debug.registerDebugConfigurationProvider("calcvba", {
      resolveDebugConfiguration(folder, config) {
        if (config.type || config.request) {
          return config;
        }
        const editor = vscode.window.activeTextEditor;
        if (editor?.document.languageId !== "vba") {
          return undefined;
        }
        return { type: "calcvba", request: "launch", name: "Run Main", program: editor.document.fileName, entry: "Main" };
      },
    }),
  );
  await start();
};

exports.deactivate = stop;
