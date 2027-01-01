//! This machine's local time. `Now`, `Date` and the dates that VBA reads without a year use the
//! same clock: around New Year, UTC is in another year than most of the world.

#[cfg(any(windows, unix))]
use crate::ymd_to_serial;

const VBA_EPOCH_OFFSET_DAYS: f64 = 25_569.0;

/// `time` in UTC, as a VBA date.
pub fn utc_system_time_to_vba_serial(time: std::time::SystemTime) -> f64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64() / 86_400.0 + VBA_EPOCH_OFFSET_DAYS,
        Err(e) => VBA_EPOCH_OFFSET_DAYS - e.duration().as_secs_f64() / 86_400.0,
    }
}

/// `time` in the time zone of this machine, as a VBA date.
#[cfg(target_os = "windows")]
pub fn system_time_to_local_vba_serial(time: std::time::SystemTime) -> f64 {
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
pub fn system_time_to_local_vba_serial(time: std::time::SystemTime) -> f64 {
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
pub fn system_time_to_local_vba_serial(time: std::time::SystemTime) -> f64 {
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
pub fn system_time_to_local_vba_serial(time: std::time::SystemTime) -> f64 {
    utc_system_time_to_vba_serial(time)
}

#[cfg(all(test, unix))]
mod tests {
    /// UTC-12 and UTC+14 never have the same day, so one of them differs from UTC whenever this runs.
    /// Each zone gets a process of its own, because the C library reads TZ once.
    #[test]
    fn a_date_without_a_year_follows_the_time_zone() {
        const CHILD: &str = "CALCVBA_TEST_LOCAL_DATE";
        if std::env::var_os(CHILD).is_some() {
            println!("day={}", crate::date::current_date_serial().floor());
            return;
        }
        let day = |zone: &str| {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "local_time::tests::a_date_without_a_year_follows_the_time_zone",
                ])
                .args(["--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .env("TZ", zone)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let (_, rest) = text.split_once("day=").unwrap_or_else(|| panic!("{text}"));
            rest.lines().next().unwrap().parse::<f64>().unwrap()
        };
        // POSIX writes the zones east of Greenwich with a minus.
        let (west, east) = (day("WEST12"), day("EAST-14"));
        assert!(east > west, "{east} in UTC+14, {west} in UTC-12");
    }
}
