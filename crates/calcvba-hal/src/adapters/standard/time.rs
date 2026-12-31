use crate::{error::HalResult, model::CapabilityId, traits::TimeLocaleHal};
#[cfg(any(windows, unix))]
use calcvba_runtime::ymd_to_serial;
use calcvba_runtime::{Variant, date::DETERMINISTIC_DATE_SERIAL};

use super::StandardHostServices;

const DETERMINISTIC_SECONDS: f64 = 45_296.0;
const VBA_EPOCH_OFFSET_DAYS: f64 = 25_569.0;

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

fn utc_system_time_to_vba_serial(time: std::time::SystemTime) -> f64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64() / 86_400.0 + VBA_EPOCH_OFFSET_DAYS,
        Err(e) => VBA_EPOCH_OFFSET_DAYS - e.duration().as_secs_f64() / 86_400.0,
    }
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

#[cfg(target_os = "windows")]
pub(super) fn system_time_to_local_vba_serial(time: std::time::SystemTime) -> f64 {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
    use windows_sys::Win32::System::Time::FileTimeToSystemTime;

    const WINDOWS_TICKS_FROM_UNIX_EPOCH: i128 = 11_644_473_600_i128 * 10_000_000;

    let unix_relative_ticks = match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => {
            duration.as_secs() as i128 * 10_000_000 + i128::from(duration.subsec_nanos() / 100)
        }
        Err(err) => {
            let duration = err.duration();
            -(duration.as_secs() as i128 * 10_000_000 + i128::from(duration.subsec_nanos() / 100))
        }
    };
    let ticks = WINDOWS_TICKS_FROM_UNIX_EPOCH + unix_relative_ticks;
    let Ok(ticks) = u64::try_from(ticks) else {
        return utc_system_time_to_vba_serial(time);
    };
    let utc_filetime = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut local_filetime = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: Both pointers refer to live FILETIME values for the duration of
    // the call; the API only reads the UTC input and writes the local output.
    let local_ok = unsafe { FileTimeToLocalFileTime(&utc_filetime, &mut local_filetime) };
    if local_ok == 0 {
        return utc_system_time_to_vba_serial(time);
    }
    let mut local = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    // SAFETY: Both pointers refer to live initialized structs for the duration
    // of the call; the API only reads the FILETIME and writes the SYSTEMTIME.
    let system_ok = unsafe { FileTimeToSystemTime(&local_filetime, &mut local) };
    if system_ok == 0 {
        return utc_system_time_to_vba_serial(time);
    }
    ymd_to_serial(
        i64::from(local.wYear),
        i64::from(local.wMonth),
        i64::from(local.wDay),
    ) + (f64::from(local.wHour) * 3_600.0
        + f64::from(local.wMinute) * 60.0
        + f64::from(local.wSecond)
        + f64::from(local.wMilliseconds) / 1_000.0)
        / 86_400.0
}

#[cfg(unix)]
pub(super) fn system_time_to_local_vba_serial(time: std::time::SystemTime) -> f64 {
    let Ok(duration) = time.duration_since(std::time::UNIX_EPOCH) else {
        return utc_system_time_to_vba_serial(time);
    };
    let seconds = duration.as_secs() as libc::time_t;
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: both pointers remain live for the call; a non-null result means
    // localtime_r initialized the complete tm output before assume_init reads it.
    let local = unsafe {
        if libc::localtime_r(&seconds, local.as_mut_ptr()).is_null() {
            return utc_system_time_to_vba_serial(time);
        }
        local.assume_init()
    };
    ymd_to_serial(
        i64::from(local.tm_year + 1900),
        i64::from(local.tm_mon + 1),
        i64::from(local.tm_mday),
    ) + (f64::from(local.tm_hour) * 3_600.0
        + f64::from(local.tm_min) * 60.0
        + f64::from(local.tm_sec)
        + f64::from(duration.subsec_nanos()) / 1_000_000_000.0)
        / 86_400.0
}

#[cfg(target_os = "wasi")]
pub(super) fn system_time_to_local_vba_serial(time: std::time::SystemTime) -> f64 {
    let minutes = std::env::var("CALCVBA_WASI_UTC_OFFSET_MINUTES")
        .ok()
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|minutes| (-1439..=1439).contains(minutes));
    let seconds = minutes.map(|minutes| minutes * 60).or_else(|| {
        let name = std::env::var("TZ").ok()?;
        let zone = jiff::tz::TimeZone::get(&name).ok()?;
        let timestamp = jiff::Timestamp::try_from(time).ok()?;
        Some(zone.to_offset(timestamp).seconds())
    });
    utc_system_time_to_vba_serial(time) + f64::from(seconds.unwrap_or_default()) / 86_400.0
}

#[cfg(not(any(windows, unix, target_os = "wasi")))]
pub(super) fn system_time_to_local_vba_serial(time: std::time::SystemTime) -> f64 {
    utc_system_time_to_vba_serial(time)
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
