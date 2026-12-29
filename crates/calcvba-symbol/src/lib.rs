//! `calcvba-symbol` — the uniform VBA symbol model.
//!
//! One `Symbol` notion; a scope chain
//! `local → proc → module → sibling project modules → referenced projects →
//! VBA library → host → COM typelibs`; non-source scopes filled by `Provider`s;
//! a source-agnostic `resolve` (it never branches on source kind). It produces a
//! resolved `Binding`/`DispatchRoute` carrying exactly what the downstream binder
//! needs to emit a `calcvba_bundle::coreir::CoreCallee` — full native + COM interop
//! (early/late + events), cross-module/referenced projects, and every VBA
//! intrinsic including the quirky-syntax forms.

pub mod binding;
pub mod catalog;
pub mod cond_comp;
pub mod const_eval;
pub mod manifest;
pub mod model;
pub mod portability;
pub mod predeclared;
pub mod provider;
pub mod providers;
pub mod scanner;
pub mod scripting;
pub mod signature;
mod solver_surface;
pub mod structural;
pub mod surface;

#[cfg(test)]
mod tests;

pub use binding::{Binding, DispatchRoute};
pub use model::{SymbolKind, SymbolModelError, SymbolTable};
pub use provider::{
    CatalogTypeLibResolver, DictionarySource, LocatedSymbolError, Provider, ResolutionContext,
    ResolutionEnvironment, TypeLibResolver, build_resolution_environment,
    build_resolution_environment_located, build_resolution_environment_with_project_surfaces,
};
pub use providers::com::SharedTypeLib;
