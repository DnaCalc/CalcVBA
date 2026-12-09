use crate::{
    error::HalResult,
    model::CapabilityId,
    output_tap::{HostOutputChannel, emit_thread_output_tap},
    traits::DiagnosticsHal,
};
use calcvba_runtime::Variant;

use super::StandardHostServices;

impl DiagnosticsHal for StandardHostServices {
    fn emit_variant(&self, code: Variant, payload: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::DiagnosticsTelemetry;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "emit"));
        }
        let code = self.variant_to_i32(&code, capability, "emit", "code")?;
        let payload = self.variant_to_i32(&payload, capability, "emit", "payload")?;
        if self.native_diagnostics_enabled() {
            eprintln!(
                "[calcvba-hal] profile={:?} code={} payload={}",
                self.profile, code, payload
            );
        }
        Ok(Variant::from_i32(code.saturating_add(payload)))
    }

    fn debug_print_variant(&self, text: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::DiagnosticsTelemetry;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "debug_print"));
        }
        let text = self.variant_to_display_text(&text);
        self.show_immediate_line(&text);
        Ok(Variant::from_i32(0))
    }

    fn debug_print_column(&self) -> usize {
        self.immediate_line.borrow().chars().count()
    }

    fn debug_write_variant(&self, text: Variant) -> HalResult<Variant> {
        let capability = CapabilityId::DiagnosticsTelemetry;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "debug_print"));
        }
        let text = self.variant_to_display_text(&text);
        // The text after the last line end continues the open line; every earlier piece
        // ends a line.
        let (ended, open) = text.rsplit_once("\r\n").unwrap_or(("", &text));
        let ended = text.contains("\r\n").then(|| ended.split("\r\n"));
        for piece in ended.into_iter().flatten() {
            let mut line = std::mem::take(&mut *self.immediate_line.borrow_mut());
            line.push_str(piece);
            self.show_immediate_line(&line);
        }
        self.immediate_line.borrow_mut().push_str(open);
        Ok(Variant::from_i32(0))
    }
}

impl StandardHostServices {
    /// Show one Immediate line: the thread's output tap, then the host callbacks or
    /// standard error.
    pub(super) fn show_immediate_line(&self, text: &str) {
        emit_thread_output_tap(HostOutputChannel::Host, text);
        if let Some(callbacks) = self.callbacks.as_ref() {
            callbacks.on_debug_print(text);
            return;
        }
        eprintln!("{text}");
    }
}
