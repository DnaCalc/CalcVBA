use std::{io, path::PathBuf};

use super::{
    StandardHostServices,
    windows_paths::{mapped_root, matching_entry},
};
use crate::{
    error::{HalError, HalResult},
    model::CapabilityId,
};

impl StandardHostServices {
    pub(super) fn uses_mac_paths(&self) -> bool {
        self.file_storage_enabled() && self.policy.mac_posix_root.is_some()
    }

    pub(super) fn mac_cur_dir(&self) -> String {
        let directory = self.mac_directory.borrow();
        let components: Vec<_> = directory
            .iter()
            .map(|part| part.to_string_lossy())
            .collect();
        format!("/{}", components.join("/"))
    }

    pub(super) fn mac_ch_dir(&self, text: &str) -> HalResult<()> {
        let capability = CapabilityId::FileSystemIo;
        if text.is_empty() {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "chdir",
                "directory not found",
            )
            .with_host_error_code(76));
        }
        let (directory, path) = self.mac_path(text, capability, "chdir")?;
        if !self.files.is_dir(&path) {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "chdir",
                "directory not found",
            )
            .with_host_error_code(76));
        }
        *self.mac_directory.borrow_mut() = directory;
        Ok(())
    }

    pub(super) fn mac_path(
        &self,
        text: &str,
        capability: CapabilityId,
        operation: &'static str,
    ) -> HalResult<(PathBuf, PathBuf)> {
        let error = |err: io::Error| self.windows_path_error(capability, operation, err);
        let root = mapped_root(
            self.policy
                .mac_posix_root
                .as_deref()
                .expect("Mac root configured"),
            &self.files,
        )
        .map_err(error)?;
        let mut components = if text.starts_with('/') {
            Vec::new()
        } else {
            self.mac_directory
                .borrow()
                .iter()
                .map(|part| part.to_string_lossy().into_owned())
                .collect()
        };
        for component in text.split('/') {
            match component {
                "" | "." => {}
                ".." => {
                    components.pop();
                }
                part if part.contains('\0') || (cfg!(windows) && part.contains(['\\', ':'])) => {
                    return Err(error(io::ErrorKind::InvalidInput.into()));
                }
                part => components.push(part.into()),
            }
        }
        let mut path = root.clone();
        let mut directory = PathBuf::new();
        for (index, part) in components.iter().enumerate() {
            let wildcard = matches!(operation, "dir" | "kill") && part.contains(['*', '?']);
            if wildcard && index + 1 != components.len() {
                return Err(error(io::ErrorKind::InvalidInput.into()));
            }
            let name = if wildcard {
                part.into()
            } else {
                matching_entry(&path, part, &self.files).map_err(error)?
            };
            path.push(&name);
            directory.push(name);
            if !cfg!(target_os = "wasi") && !wildcard {
                match self.files.canonicalize(&path) {
                    Ok(resolved) if !resolved.starts_with(&root) => {
                        return Err(error(io::ErrorKind::PermissionDenied.into()));
                    }
                    Err(err)
                        if err.kind() != io::ErrorKind::NotFound
                            || self.files.entry_exists(&path) =>
                    {
                        return Err(error(err));
                    }
                    _ => {}
                }
            }
        }
        if path == root && matches!(operation, "rmdir" | "name" | "kill") {
            return Err(error(io::ErrorKind::PermissionDenied.into()));
        }
        Ok((directory, path))
    }
}
