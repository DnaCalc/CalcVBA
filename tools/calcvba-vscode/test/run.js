// Runs test/suite.js in a real VS Code. CALCVBA_CLI names the calcvba-cli to try.
const fs = require("fs");
const os = require("os");
const path = require("path");
const { runTests } = require("@vscode/test-electron");

const folder = fs.mkdtempSync(path.join(os.tmpdir(), "calcvba-vscode-"));
const user = path.join(folder, "user");
const project = path.join(folder, "project");
fs.mkdirSync(path.join(user, "User"), { recursive: true });
fs.mkdirSync(project);
fs.writeFileSync(path.join(user, "User", "settings.json"), JSON.stringify({ "calcvba.path": process.env.CALCVBA_CLI }));
fs.writeFileSync(path.join(project, "Demo.basproj"), `<Project Sdk="CalcVBA.Sdk">
  <PropertyGroup><OutputType>HostModule</OutputType><ProjectName>VsCodeTest${process.pid}</ProjectName></PropertyGroup>
  <ItemGroup><Module Include="Main.bas" /></ItemGroup>
</Project>
`);
fs.writeFileSync(path.join(project, "Main.bas"), [
  'Attribute VB_Name = "Main"', "Option Explicit", "Public Sub Main()", "    Dim total As Long",
  "    total = Twice(21)", "    Debug.Print total", "End Sub", "",
  "Public Function Twice(ByVal x As Long) As Long", "    Twice = x * 2", "End Function", "",
].join("\r\n"));

const args = ["--no-sandbox", "--disable-gpu", "--disable-workspace-trust", `--user-data-dir=${user}`, project];
runTests({
  extensionDevelopmentPath: path.join(__dirname, ".."),
  extensionTestsPath: path.join(__dirname, "suite.js"),
  launchArgs: args,
}).then(
  () => fs.rmSync(folder, { recursive: true, force: true }),
  (error) => {
    console.error(String(error));
    process.exit(1);
  },
);
