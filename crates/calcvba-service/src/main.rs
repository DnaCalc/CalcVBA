//! calcvba-service: JSON Lines over stdio (`--stdio`, the default) or local
//! connections (`--listen <endpoint>`, with `--idle-exit <seconds>` to exit
//! after that long without a connection or a request). `--shared` is an
//! IDE's stdio into this user's service, the one vbacli uses.
//! See docs/design/calcvba-service-protocol.md.

use std::io::{BufRead, Write};
use std::process::ExitCode;

use calcvba_service::Server;

fn main() -> ExitCode {
    const USAGE: &str = "usage: calcvba-service [--stdio | --shared | --listen <endpoint> [--idle-exit <seconds>]] [--version]";
    let mut listen = None;
    let mut idle = None;
    let mut shared = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--stdio" => {}
            "--shared" => shared = true,
            "--version" => {
                println!(
                    "calcvba-service {} (protocol {})",
                    env!("CARGO_PKG_VERSION"),
                    calcvba_service::protocol::PROTOCOL_VERSION
                );
                return ExitCode::SUCCESS;
            }
            "--listen" => match args.next() {
                Some(endpoint) => listen = Some(endpoint),
                None => {
                    eprintln!("calcvba-service: --listen needs an endpoint");
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            },
            "--idle-exit" => match args.next().and_then(|s| s.parse::<u64>().ok()) {
                Some(seconds) => idle = Some(std::time::Duration::from_secs(seconds)),
                None => {
                    eprintln!("calcvba-service: --idle-exit needs a number of seconds");
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            },
            other => {
                eprintln!("calcvba-service: unknown argument `{other}`");
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    if let Some(endpoint) = listen {
        return match calcvba_service::listen_until_idle(&endpoint, Server::new(), idle) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("calcvba-service: {endpoint}: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let mut server = Server::new();
    if shared {
        match calcvba_service::bridge() {
            Ok(code) => return code,
            Err(reason) => {
                eprintln!("calcvba-service --shared: {reason}; serving this client alone on stdio");
                // The client hears it from `initialize` too (cvr1 06:00 finding 8).
                server.serve_alone_because(format!(
                    "--shared could not reach this user's service ({reason}): this workspace is this client's alone, and vbacli does not see its unsaved text"
                ));
            }
        }
    }
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let reply = server.handle(&line);
        if writeln!(stdout, "{}", reply.line)
            .and_then(|()| stdout.flush())
            .is_err()
        {
            break;
        }
        // Events follow the response that caused them.
        for event in server.events() {
            if writeln!(stdout, "{event}")
                .and_then(|()| stdout.flush())
                .is_err()
            {
                return ExitCode::SUCCESS;
            }
        }
        if reply.shutdown {
            break;
        }
    }
    ExitCode::SUCCESS
}
