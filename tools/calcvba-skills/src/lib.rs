//! CalcVBASkills: agent tooling over the CalcVBA compiler, modelled on
//! RoslynSkills. One catalog of dotted commands (`workspace.*`, `ctx.*`,
//! `nav.*`, `edit.*`, `diag.*`) answered from the compiler's own syntax tree,
//! resolution environment and binder (through `calcvba-language-service`),
//! returned in one flat envelope with coded errors and timings. Reached
//! through the `vbacli` command line or its slim stdio MCP server, which run
//! commands in calcvba-service, the warm process, when it can start
//! ([`service`]).

pub mod catalog;
pub mod cli;
pub mod commands;
pub mod envelope;
pub mod mcp;
pub mod semantic;
pub mod service;
pub mod session;
pub mod sha256;
pub mod symbols;

pub use commands::run;
pub use session::Sessions;

/// The `quickstart` text: the shortest useful workflow.
pub const QUICKSTART: &str = "vbacli works on a VBA project: a .basproj/.vbp, a folder of exported .bas/.cls/.frm files, or an Office file such as .xlsm (--workspace PATH, default the current folder).
1. vbacli workspace.info                       projects, modules, files, error count
2. vbacli ctx.outline [Module]                 members with symbols (Module.Member) and lines
3. vbacli ctx.member_source Module.Member      a member's source and the file's sha256
4. vbacli ctx.search_text NAME --syntax-filter invocations|declarations|code|comments|strings
5. vbacli diag.get_diagnostics                 syntax errors and the first compile error, with file/line/column
Lines and columns are 1-based file positions. VBA is case-insensitive and so is search by default.
Every result is one JSON envelope: check ok, read data, branch on errors[].code.";
