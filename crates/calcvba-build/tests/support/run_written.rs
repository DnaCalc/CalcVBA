//! Launching a program a test has just written. A thread that forks while the file is still
//! open for writing keeps it open until that child execs, and Linux refuses to run it
//! meanwhile ("Text file busy"); these try again.
use std::{
    io,
    process::{Child, Command, Output},
    time::{Duration, Instant},
};

fn retry<T>(mut launch: impl FnMut() -> io::Result<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match launch() {
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result.unwrap(),
        }
    }
}

pub fn output(command: &mut Command) -> Output {
    retry(|| command.output())
}

pub fn spawn(command: &mut Command) -> Child {
    retry(|| command.spawn())
}
