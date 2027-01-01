//! Where in the project's files a build's error is.

use crate::{BuildError, BuildTypes};
use calcvba_diagnostics::{DiagnosticSource, SourceSpan};
use calcvba_project::ClosureProject;
use calcvba_symbol::manifest::ModuleKind;
use std::path::Path;

/// The file, module, line and column of `error`, which building the project at `project_path`
/// gave: where the binder raised it, or the procedure the native compiler refused. `None` when
/// the error is about no place in the code. Lines are the file's own, a class's export header
/// included. The project is read and bound again for this, so ask only after a failure.
pub fn error_place(project_path: &Path, error: &BuildError) -> Option<DiagnosticSource> {
    match error {
        BuildError::Bind(_) => {
            let closure = calcvba_project::load_project_closure_files(project_path).ok()?;
            let types = BuildTypes(calcvba_symbol::DictionarySource::platform_default());
            closure.iter().find_map(|project| {
                let located = calcvba_bind::bind_program_located(
                    &project.manifest,
                    &types,
                    calcvba_symbol::portability::Mode::Native,
                )
                .err()?;
                // Another error than the build's is no place for it.
                if located.error.to_string() != error.to_string() {
                    return None;
                }
                let source = located.to_diagnostic().source?;
                in_file(project, &source.module?, source.span?)
            })
        }
        BuildError::NativeExport(message) => {
            // `Module:line:1: message`, or `Project.Module:…` for a referenced project, with the
            // line in the text the compiler read. Line 1 is the module's attribute, and stands
            // for "somewhere in the project".
            let mut parts = message.splitn(4, ':');
            let (module, line) = (parts.next()?, parts.next()?.parse::<usize>().ok()?);
            parts.next()?.parse::<u32>().ok()?;
            if line < 2 {
                return None;
            }
            let closure = calcvba_project::load_project_closure_files(project_path).ok()?;
            let (project, module) = match module.rsplit_once('.') {
                Some((name, module)) => (
                    closure
                        .iter()
                        .find(|project| project.manifest.project_name.eq_ignore_ascii_case(name))?,
                    module,
                ),
                None => (closure.last()?, module),
            };
            let source = &compiled(project, module)?.source;
            let start: usize = source
                .split_inclusive('\n')
                .take(line - 1)
                .map(str::len)
                .sum();
            let start = u32::try_from(start).ok()?;
            in_file(project, module, SourceSpan::point(start))
        }
        _ => None,
    }
}

fn compiled<'a>(
    project: &'a ClosureProject,
    module: &str,
) -> Option<&'a calcvba_symbol::manifest::ModuleUnit> {
    project
        .manifest
        .modules
        .iter()
        .find(|m| m.module_name.eq_ignore_ascii_case(module))
}

/// `span` of the text the compiler read for `module`, as a place in the module's file.
fn in_file(project: &ClosureProject, module: &str, span: SourceSpan) -> Option<DiagnosticSource> {
    let unit = compiled(project, module)?;
    let file = project
        .module_files
        .iter()
        .find(|file| file.module_name.eq_ignore_ascii_case(module))?;
    let mut place = DiagnosticSource::module(unit.module_name.clone())
        .with_file(plain(&file.path))
        .with_span(span)
        .with_source_text(&unit.source);
    // The compiler reads a class, document or form from below its export header.
    if matches!(
        unit.module_kind,
        ModuleKind::Class | ModuleKind::Document | ModuleKind::Form
    ) {
        let header = &file.text[..calcvba_project::export_header_len(&file.text)];
        let lines = u32::try_from(header.lines().count()).ok()?;
        place.line = place.line.map(|line| line + lines);
        place.end_line = place.end_line.map(|line| line + lines);
    }
    // The span is of the compiled text, which the reader of the file does not have.
    place.span = None;
    Some(place)
}

/// The path as people write it: without the prefix a canonical path has on Windows.
fn plain(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => text,
        },
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_shown_as_people_write_it() {
        for (path, shown) in [
            (r"\\?\C:\Code\Main.bas", r"C:\Code\Main.bas"),
            (r"\\?\UNC\server\share\Main.bas", r"\\server\share\Main.bas"),
            (r"\\server\share\Main.bas", r"\\server\share\Main.bas"),
            (r"\\?\Volume{1}\Main.bas", r"\\?\Volume{1}\Main.bas"),
            ("/home/code/Main.bas", "/home/code/Main.bas"),
        ] {
            assert_eq!(plain(Path::new(path)), shown);
        }
    }
}
