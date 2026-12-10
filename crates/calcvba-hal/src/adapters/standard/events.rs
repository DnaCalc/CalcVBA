use crate::{
    error::{HalError, HalResult},
    model::CapabilityId,
    traits::EventPumpHal,
};
use calcvba_runtime::Variant;
use std::thread;

use super::StandardHostServices;

impl EventPumpHal for StandardHostServices {
    fn do_events_variant(&self) -> HalResult<Variant> {
        let capability = CapabilityId::EventPump;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "do_events"));
        }
        #[cfg(not(target_os = "windows"))]
        self.last_dll_error.set(0);
        if self.native_mode_enabled() {
            if self.profile == crate::model::HalProfileId::Windows {
                self.pump_windows_messages_once();
            }
            thread::yield_now();
        }
        if self
            .callbacks
            .as_ref()
            .is_some_and(|host| host.take_user_interrupt())
        {
            return Err(HalError::adapter_fault(
                self.profile,
                capability,
                "do_events",
                "User interrupt occurred",
            )
            .with_host_error_code(18));
        }
        #[cfg(target_os = "windows")]
        if self.native_com_enabled() {
            let callback = self
                .com_bridge
                .mark_next_callback_pumped()
                .map_err(|message| {
                    HalError::adapter_fault(self.profile, capability, "do_events", message)
                })?;
            if let Some(callback) = callback {
                return Ok(Variant::from_i32(callback.into()));
            }
        }
        Ok(Variant::from_i32(0))
    }
}
