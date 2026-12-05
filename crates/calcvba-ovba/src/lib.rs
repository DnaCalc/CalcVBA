//! Reading and writing the VBA project container of an Office file (`vbaProject.bin`, the same
//! compound file in `.docm`, `.xlsm` and `.pptm`) as MS-CFB and MS-OVBA describe it.
//!
//! * [`read_project`] lists a project's modules (name, kind, source offset, source length) and
//!   decodes a module's source on request. It never compiles or runs anything.
//! * [`write_project`] authors a deterministic project from module source.
//! * [`cfb`], [`cfb_write`], [`compress`] and [`directory`] expose the compound file,
//!   MS-OVBA compression and complete project directory records.
//!
//! The crate has no file, process or thread access, so it builds for `wasm32-unknown-unknown`.
#![forbid(unsafe_code)]

pub mod cfb;
pub mod cfb_write;
pub mod compress;
pub mod directory;
mod project;
mod write;

pub use project::{
    Limits, Module, ModuleKind, Project, ReadError, read_project, read_project_with_limits,
};
pub use write::{SourceModule, SourceModuleKind, WriteError, write_project};
