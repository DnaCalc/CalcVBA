//! calcvba-service: JSON Lines over stdio (`--stdio`, the default).
//! See docs/design/calcvba-service-protocol.md.

use std::io::{BufRead, Write};
use std::process::ExitCode;

use calcvba_service::Server;

fn main() -> ExitCode {
    for arg in std::env::args().skip(1) {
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
            "--listen" => {
                eprintln!("calcvba-service: --listen is not implemented yet; use --stdio");
                return ExitCode::from(2);
            }
            other => {
                eprintln!("calcvba-service: unknown argument `{other}`");
                eprintln!("usage: calcvba-service [--stdio] [--version]");
                return ExitCode::from(2);
            }
        }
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
