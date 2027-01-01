use crate::{error::HalResult, model::CapabilityId, traits::TimeLocaleHal};
pub(super) use calcvba_runtime::local_time::system_time_to_local_vba_serial;
#[cfg(test)]
use calcvba_runtime::local_time::utc_system_time_to_vba_serial;
use calcvba_runtime::{Variant, date::DETERMINISTIC_DATE_SERIAL};

use super::StandardHostServices;

const DETERMINISTIC_SECONDS: f64 = 45_296.0;

fn deterministic_date_variant() -> Variant {
    Variant::from_date_f64(DETERMINISTIC_DATE_SERIAL)
}

fn deterministic_time_variant() -> Variant {
    Variant::from_date_f64(DETERMINISTIC_SECONDS / 86_400.0)
}

fn deterministic_timer_variant() -> Variant {
    Variant::from_f32(DETERMINISTIC_SECONDS as f32)
}

#[derive(Debug, Clone, Copy)]
struct ClockComponents {
    date_serial: f64,
    seconds_today: f64,
}

fn clock_components_from_vba_serial(serial: f64) -> ClockComponents {
    let date_serial = serial.floor();
    ClockComponents {
        date_serial,
        seconds_today: (serial - date_serial) * 86_400.0,
    }
}

#[cfg(test)]
fn utc_clock_components() -> ClockComponents {
    clock_components_from_vba_serial(utc_system_time_to_vba_serial(std::time::SystemTime::now()))
}

/// A file time as VBA reads it: FileDateTime and the FileSystemObject's dates carry whole
/// seconds (Excel, portable-host-shm1 fso2 and fso4).
pub(super) fn file_time_to_local_vba_serial(time: std::time::SystemTime) -> f64 {
    let whole = time
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| {
            std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(since.as_secs()))
        })
        .unwrap_or(time);
    system_time_to_local_vba_serial(whole)
}

fn local_clock_components() -> ClockComponents {
    clock_components_from_vba_serial(system_time_to_local_vba_serial(std::time::SystemTime::now()))
}

impl StandardHostServices {
    fn clock_components(&self) -> Option<ClockComponents> {
        if self.runtime_class() == crate::model::HalRuntimeClass::WasmBrowserSandbox {
            return self.callbacks.as_ref().and_then(|callbacks| {
                callbacks
                    .on_local_time_serial()
                    .filter(|serial| serial.is_finite())
                    .map(clock_components_from_vba_serial)
            });
        }
        self.native_time_enabled().then(local_clock_components)
    }
}

impl TimeLocaleHal for StandardHostServices {
    fn date_serial_now_variant(&self) -> HalResult<Variant> {
        let capability = CapabilityId::TimeLocale;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "date_serial_now"));
        }
        if let Some(clock) = self.clock_components() {
            return Ok(Variant::from_date_f64(clock.date_serial));
        }
        Ok(deterministic_date_variant())
    }

    fn time_serial_now_variant(&self) -> HalResult<Variant> {
        let capability = CapabilityId::TimeLocale;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "time_serial_now"));
        }
        if let Some(clock) = self.clock_components() {
            // A day serial can represent an exact second slightly below its
            // boundary. Account for one ULP of the serial when truncating Time.
            let resolution = clock.date_serial.next_up() - clock.date_serial;
            let seconds = (clock.seconds_today + resolution * 86_400.0)
                .floor()
                .min(86_399.0);
            return Ok(Variant::from_date_f64(seconds / 86_400.0));
        }
        Ok(deterministic_time_variant())
    }

    fn timer_ticks_variant(&self) -> HalResult<Variant> {
        let capability = CapabilityId::TimeLocale;
        if !self.supports(capability) {
            return Err(self.unsupported(capability, "timer_ticks"));
        }
        if let Some(clock) = self.clock_components() {
            return Ok(Variant::from_f32(clock.seconds_today as f32));
        }
        Ok(deterministic_timer_variant())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HalProfileId, HostPolicy};

    fn native_profile() -> HalProfileId {
        if cfg!(target_os = "windows") {
            HalProfileId::Windows
        } else if cfg!(target_os = "linux") {
            HalProfileId::Linux
        } else if cfg!(target_os = "macos") {
            HalProfileId::MacOs
        } else {
            HalProfileId::Null
        }
    }

    #[test]
    fn file_times_read_as_whole_seconds() {
        use std::time::{Duration, UNIX_EPOCH};
        let whole = UNIX_EPOCH + Duration::from_secs(1_765_303_200);
        for millis in [0, 1, 499, 999] {
            assert_eq!(
                super::file_time_to_local_vba_serial(whole + Duration::from_millis(millis)),
                super::system_time_to_local_vba_serial(whole),
                "{millis} ms"
            );
        }
    }

    #[test]
    fn deterministic_time_values_stay_stable() {
        let host = StandardHostServices::new(HalProfileId::Windows, HostPolicy::default());
        assert_eq!(
            host.date_serial_now_variant().expect("date"),
            deterministic_date_variant()
        );
        assert_eq!(
            host.time_serial_now_variant().expect("time"),
            deterministic_time_variant()
        );
        assert_eq!(
            host.timer_ticks_variant().expect("timer"),
            deterministic_timer_variant()
        );
    }

    #[test]
    fn vba_time_uses_whole_seconds_and_timer_keeps_the_fraction() {
        use crate::{callbacks::HostCallbacks, model::HalRuntimeClass};
        use std::sync::Arc;

        struct Clock(f64);
        impl HostCallbacks for Clock {
            fn on_local_time_serial(&self) -> Option<f64> {
                Some(DETERMINISTIC_DATE_SERIAL + self.0 / 86_400.0)
            }
            fn on_msg_box(&self, _prompt: &str, _style: i32) -> i32 {
                1
            }
            fn on_input_box(&self, _prompt: &str, default: &str) -> String {
                default.into()
            }
            fn on_status_bar(&self, _text: &str) {}
            fn on_debug_print(&self, _text: &str) {}
        }
        for sample in [59.0, 59.75] {
            let host = StandardHostServices::new_with_runtime_class(
                HalProfileId::Wasm,
                HalRuntimeClass::WasmBrowserSandbox,
                HostPolicy::native(),
            )
            .with_callbacks(Arc::new(Clock(sample)));
            assert_eq!(
                host.time_serial_now_variant().unwrap().as_date_f64(),
                Some(59.0 / 86_400.0)
            );
            assert_eq!(
                host.timer_ticks_variant().unwrap().as_f32(),
                Some(sample as f32)
            );
        }
    }

    fn seconds_apart_mod_day(lhs: f64, rhs: f64) -> f64 {
        let delta = (lhs - rhs).abs();
        delta.min(86_400.0 - delta)
    }

    #[test]
    fn native_time_uses_local_clock_components() {
        let host = StandardHostServices::new(native_profile(), HostPolicy::native());
        if !host.native_time_enabled() {
            return;
        }

        let local_before = local_clock_components();
        let utc = utc_clock_components();
        let observed_date = host
            .date_serial_now_variant()
            .expect("date")
            .as_date_f64()
            .expect("date serial");
        let observed_time = host
            .time_serial_now_variant()
            .expect("time")
            .as_date_f64()
            .expect("time serial")
            * 86_400.0;
        let observed_timer = host
            .timer_ticks_variant()
            .expect("timer")
            .as_f32()
            .expect("timer") as f64;
        let local_after = local_clock_components();

        assert!(
            observed_date == local_before.date_serial.floor()
                || observed_date == local_after.date_serial.floor()
        );
        assert!(
            seconds_apart_mod_day(observed_time, local_before.seconds_today) < 2.0
                || seconds_apart_mod_day(observed_time, local_after.seconds_today) < 2.0
        );
        assert!(
            seconds_apart_mod_day(observed_timer, local_before.seconds_today) < 2.0
                || seconds_apart_mod_day(observed_timer, local_after.seconds_today) < 2.0
        );

        let offset_seconds = ((local_after.date_serial - utc.date_serial) * 86_400.0
            + local_after.seconds_today
            - utc.seconds_today)
            .abs();
        if offset_seconds > 60.0 {
            let observed_serial = observed_date + observed_time / 86_400.0;
            let utc_serial = utc.date_serial.floor() + utc.seconds_today / 86_400.0;
            assert!(
                ((observed_serial - utc_serial) * 86_400.0).abs() > 60.0,
                "non-UTC local clock must not report UTC wall-clock serial"
            );
        }
    }

    #[cfg(target_os = "wasi")]
    #[test]
    #[ignore = "requires a WASI runtime with TZ=America/New_York"]
    fn wasi_clock_uses_named_timezone_across_dst() {
        use std::time::{Duration, UNIX_EPOCH};

        assert_eq!(std::env::var("TZ").as_deref(), Ok("America/New_York"));
        for (seconds, offset_hours) in [(1_705_320_000, -5), (1_721_044_800, -4)] {
            let utc = UNIX_EPOCH + Duration::from_secs(seconds);
            let offset = system_time_to_local_vba_serial(utc) - utc_system_time_to_vba_serial(utc);
            assert!((offset * 24.0 - f64::from(offset_hours)).abs() < 1e-8);
        }
    }
}
