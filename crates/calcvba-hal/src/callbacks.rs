//! Host callback trait for interactive and host-supplied project operations.

use crate::project::{
    HostExtensionModuleChange, ProjectCallbackError, ProjectCallbackResult, ProjectDescriptor,
    ProjectReferenceDescriptor, ResolvedProjectReference,
};

/// Trait implemented by host embeddings to handle interactive operations.
pub trait HostCallbacks {
    /// Called when VBA executes `MsgBox`. Returns the button code.
    fn on_msg_box(&self, prompt: &str, style: i32) -> i32;
    /// Called when VBA shows a `WScript.Shell` `Popup`, a message box with a title that answers -1
    /// when nobody has in `seconds` (0: it waits). Without this it is a message box that waits.
    fn on_popup(&self, prompt: &str, _title: &str, style: i32, _seconds: i32) -> i32 {
        self.on_msg_box(prompt, style)
    }
    /// Called when VBA executes `InputBox`. Returns the user input string.
    fn on_input_box(&self, prompt: &str, default: &str) -> String;
    /// Local date and time as a VBA serial for browser hosts.
    fn on_local_time_serial(&self) -> Option<f64> {
        None
    }
    /// Fill the entire buffer with cryptographically secure random bytes.
    /// Returns false when the host cannot provide them.
    fn fill_secure_random(&self, _bytes: &mut [u8]) -> bool {
        false
    }
    /// Consume a pending user request for a catchable VBA interrupt. The
    /// application decides when its cancel-key policy permits this request.
    fn take_user_interrupt(&self) -> bool {
        false
    }
    /// Whether this host supplies the text clipboard callbacks. Hosts without these callbacks
    /// use a clipboard owned by the engine for the run.
    fn has_clipboard(&self) -> bool {
        false
    }
    /// The text on the host's clipboard, when there is any.
    fn on_clipboard_text(&self) -> Option<String> {
        None
    }
    /// Puts text on the host's clipboard.
    fn on_set_clipboard_text(&self, _text: &str) {}
    /// Called when VBA sets `Application.StatusBar`.
    fn on_status_bar(&self, text: &str);
    /// Called when VBA executes plain console `Print` on a stdio host.
    fn on_console_print(&self, _text: &str) -> bool {
        false
    }
    /// Called when VBA executes plain console `Input` / `Line Input` on a stdio host.
    fn on_console_input_line(&self) -> Option<String> {
        None
    }
    /// Called when VBA executes `Debug.Print`.
    fn on_debug_print(&self, text: &str);

    /// Whether the host exposes project discovery operations.
    fn supports_project_catalog(&self) -> bool {
        false
    }

    /// Whether the host exposes project reference queries.
    fn supports_project_references(&self) -> bool {
        false
    }

    /// Whether the host exposes host-project mutation operations.
    fn supports_project_mutation(&self) -> bool {
        false
    }

    fn on_list_projects(&self) -> ProjectCallbackResult<Vec<ProjectDescriptor>> {
        Err(ProjectCallbackError::AdapterFault {
            message: "project catalog callbacks unsupported".to_string(),
        })
    }

    fn on_get_project(&self, project_name: &str) -> ProjectCallbackResult<ProjectDescriptor> {
        Err(ProjectCallbackError::ProjectNotFound {
            project_name: project_name.to_string(),
        })
    }

    fn on_list_project_references(
        &self,
        project_name: &str,
    ) -> ProjectCallbackResult<Vec<ProjectReferenceDescriptor>> {
        Err(ProjectCallbackError::ProjectNotFound {
            project_name: project_name.to_string(),
        })
    }

    fn on_resolve_project_reference(
        &self,
        reference: &ProjectReferenceDescriptor,
    ) -> ProjectCallbackResult<ResolvedProjectReference> {
        Err(ProjectCallbackError::ReferenceUnresolved {
            referenced_name: reference.referenced_name.clone(),
        })
    }

    fn on_attach_host_extension_module(
        &self,
        change: &HostExtensionModuleChange,
    ) -> ProjectCallbackResult<()> {
        Err(ProjectCallbackError::AdapterFault {
            message: format!(
                "host project mutation unsupported for `{}` / `{}`",
                change.project_name, change.module_name
            ),
        })
    }
}

/// The button `MsgBox` returns when Enter is pressed: the `vbDefaultButton`
/// one of the `buttons` group, or the first when the group has fewer.
pub fn default_button(style: i32) -> i32 {
    const OK: i32 = 1;
    const CANCEL: i32 = 2;
    const ABORT: i32 = 3;
    const RETRY: i32 = 4;
    const IGNORE: i32 = 5;
    const YES: i32 = 6;
    const NO: i32 = 7;
    let buttons: &[i32] = match style & 7 {
        1 => &[OK, CANCEL],
        2 => &[ABORT, RETRY, IGNORE],
        3 => &[YES, NO, CANCEL],
        4 => &[YES, NO],
        5 => &[RETRY, CANCEL],
        _ => &[OK],
    };
    let index = ((style >> 8) & 3) as usize;
    if index < buttons.len() {
        buttons[index]
    } else {
        buttons[0]
    }
}

/// Default callbacks: the default button for MsgBox, `default` for InputBox.
pub struct DefaultHostCallbacks;

impl HostCallbacks for DefaultHostCallbacks {
    fn on_msg_box(&self, _prompt: &str, style: i32) -> i32 {
        default_button(style)
    }

    fn on_input_box(&self, _prompt: &str, default: &str) -> String {
        default.to_string()
    }

    fn on_status_bar(&self, _text: &str) {}

    fn on_console_print(&self, _text: &str) -> bool {
        false
    }

    fn on_console_input_line(&self) -> Option<String> {
        None
    }

    fn on_debug_print(&self, text: &str) {
        eprintln!("[calcvba-hal] debug.print: {text}");
    }
}
