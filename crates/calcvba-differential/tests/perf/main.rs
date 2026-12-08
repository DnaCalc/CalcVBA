//! Tests with wall-clock bounds, as their own binary: every run takes the harness's
//! process-wide run lock, so in `it` the timer would include queueing behind other tests.
//! Each timed section holds `timing_lock` so these do not queue on each other either.

mod array_access_perf_vm3;
mod field_array_access_vm3;
mod record_array_access_vm3;

fn timing_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
