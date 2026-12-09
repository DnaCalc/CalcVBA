//! Providers populate the non-source scopes (VBA library, COM typelibs, sibling
//! /referenced projects, host) and answer member-resolution queries.

pub mod com;
pub mod declare;
pub mod host;
pub(crate) mod portable_library;
pub mod project;
pub mod surface_provider;
pub mod vba_library;
