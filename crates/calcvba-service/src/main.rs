//! calcvba-service: JSON Lines over stdio (`--stdio`, the default) or local
//! connections (`--listen <endpoint>`).
//! See docs/design/calcvba-service-protocol.md.

use std::io::{BufRead, Write};
use std::process::ExitCode;

use calcvba_service::Server;

fn main() -> ExitCode {
    const USAGE: &str = "usage: calcvba-service [--stdio | --listen <endpoint>] [--version]";
    let mut listen = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--stdio" => {}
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
            other => {
                eprintln!("calcvba-service: unknown argument `{other}`");
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    if let Some(endpoint) = listen {
        return match calcvba_service::listen(&endpoint, Server::new()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("calcvba-service: {endpoint}: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let mut server = Server::new();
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
