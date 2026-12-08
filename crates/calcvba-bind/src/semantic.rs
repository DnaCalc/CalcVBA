//! The semantic model: an error-tolerant binding of a whole project for
//! editors and tools.
//!
//! [`analyze_program`] binds a project exactly as the compiler does, except
//! that a compile error does not stop it: the error is recorded with its
//! module and span, the statement (or declaration) that raised it is left out
//! and binding goes on with the next one. The first error recorded is the
//! error an ordinary compile ([`crate::bind_program_located`]) returns, at the
//! same place; the ordinary compile paths do not collect and are unchanged.

use std::cell::RefCell;

use calcvba_diagnostics::SourceSpan;
use calcvba_symbol::manifest::SymbolProjectManifest;
use calcvba_symbol::portability::Mode;
use calcvba_symbol::{SymbolModelError, TypeLibResolver, build_resolution_environment};

use crate::error::{BindError, BindErrorSite, LocatedBindError};
use crate::{ErrorSites, bind_one_with};

/// One project's semantic model.
#[derive(Debug, Default)]
pub struct SemanticModel {
    /// Every compile error, in the order the compiler meets them: project
    /// order of modules, then text order within each procedure.
    pub errors: Vec<LocatedBindError>,
}

/// Bind `manifest`'s project, collecting every compile error instead of
/// stopping at the first.
///
/// An error building the resolution environment (a module that does not
/// parse, a duplicate declaration) stops the analysis there, as it stops the
/// compiler, and is the only error reported.
pub fn analyze_program(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
) -> SemanticModel {
    let manifest =
        &*calcvba_symbol::scripting::with_builtin_scripting(manifest, typelibs.dictionary_source());
    let env = match build_resolution_environment(manifest, typelibs) {
        Ok(env) => env,
        Err(error) => {
            return SemanticModel {
                errors: vec![symbol_model_error(error)],
            };
        }
    };
    let sites = ErrorSites::default();
    let collector = Collector::default();
    if let Err(error) = bind_one_with(&env, manifest, mode, &sites, false, Some(&collector)) {
        let site = sites.take(&error);
        collector.push(LocatedBindError { error, site });
    }
    SemanticModel {
        errors: collector.errors.into_inner(),
    }
}

/// A symbol-model error, placed at its first parse error when it has one.
pub(crate) fn symbol_model_error(error: SymbolModelError) -> LocatedBindError {
    let site = match &error {
        SymbolModelError::Parse { module, errors, .. } => {
            errors.first().map(|first| BindErrorSite {
                module: module.clone(),
                span: SourceSpan::point(first.offset),
            })
        }
        _ => None,
    };
    LocatedBindError {
        error: BindError::Symbol(error),
        site,
    }
}

/// The errors an analysis has collected so far.
#[derive(Default)]
pub(crate) struct Collector {
    errors: RefCell<Vec<LocatedBindError>>,
}

impl Collector {
    pub(crate) fn push(&self, error: LocatedBindError) {
        self.errors.borrow_mut().push(error);
    }
}
