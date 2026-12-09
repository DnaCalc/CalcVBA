//! `--shared`: an IDE's way into this user's service. DNA Kode starts
//! `calcvba-service --shared` on stdio, as it starts a private `--stdio`
//! service; this process finds the service vbacli uses (vbacli's own
//! discovery, [`calcvba_skills::service::reach`]: the endpoint named after
//! this calcvba-service, or `CALCVBA_SERVICE_ENDPOINT`), starts it there
//! when none answers, and moves lines both ways. The IDE and vbacli then
//! work on one workspace: vbacli reads the IDE's unsaved text (cvr1 0249
//! finding 8).
//!
//! The IDE's `shutdown` ends its own connection, not the service other
//! clients share: once every earlier response has come through, this
//! process answers it and exits. The service exits by itself after its idle
//! time with no client connected. When no shared service can be reached
//! (`CALCVBA_SERVICE=off`, no endpoint), the IDE is served alone, as by
//! `--stdio`, and stderr says why.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use calcvba_skills::service::{ServiceConfig, reach};
use serde_json::{Value, json};

use crate::protocol::PROTOCOL_VERSION;

pub(crate) type Reader = Box<dyn Read + Send>;
pub(crate) type Writer = Box<dyn Write + Send>;

/// How long `shutdown` waits for the responses to the requests before it.
const FLUSH_WAIT: Duration = Duration::from_secs(5);

/// Relay stdio to this user's shared service; `Err` is why there is none
/// (the caller serves the IDE alone).
pub fn bridge() -> Result<ExitCode, String> {
    let me =
        std::env::current_exe().map_err(|e| format!("cannot find this program's path: {e}"))?;
    let config = ServiceConfig::from_env_for(&me)?;
    let (reader, writer) = reach(&config, &connect)?;
    Ok(relay(reader, writer, &config.endpoint))
}

#[cfg(unix)]
fn connect(endpoint: &str) -> io::Result<(Reader, Writer)> {
    let stream = std::os::unix::net::UnixStream::connect(endpoint)?;
    Ok((Box::new(stream.try_clone()?), Box::new(stream)))
}

#[cfg(windows)]
fn connect(endpoint: &str) -> io::Result<(Reader, Writer)> {
    crate::listen::client(endpoint)
}

fn relay(reader: Reader, mut writer: Writer, endpoint: &str) -> ExitCode {
    let stdout = Arc::new(Mutex::new(io::stdout()));
    let flush_id = format!("calcvba-service-shared-{}", std::process::id());
    let (flushed, flush_reply) = mpsc::channel::<Value>();
    {
        let stdout = Arc::clone(&stdout);
        let flush_id = flush_id.clone();
        let endpoint = endpoint.to_string();
        std::thread::spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                if line.contains(&flush_id)
                    && let Ok(reply) = serde_json::from_str::<Value>(&line)
                    && reply["id"] == json!(flush_id)
                {
                    let _ = flushed.send(reply);
                    continue;
                }
                let mut out = stdout.lock().unwrap_or_else(|e| e.into_inner());
                if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
                    // The IDE is gone.
                    std::process::exit(0);
                }
            }
            eprintln!("calcvba-service --shared: the service at {endpoint} closed the connection");
            std::process::exit(1);
        });
    }
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(request) = serde_json::from_str::<Value>(&line)
            && request.get("command").and_then(Value::as_str) == Some("shutdown")
        {
            let received = Instant::now();
            // Every earlier response comes before the answer to a ping
            // sent after them.
            let ping = json!({"id": flush_id, "command": "ping"});
            let reply = writeln!(writer, "{ping}")
                .and_then(|()| writer.flush())
                .ok()
                .and_then(|()| flush_reply.recv_timeout(FLUSH_WAIT).ok())
                .unwrap_or(Value::Null);
            let mut response = json!({
                "id": request.get("id").cloned().unwrap_or(Value::Null),
                "ok": true,
                "command": "shutdown",
                "protocol": reply.get("protocol").cloned().unwrap_or(json!(PROTOCOL_VERSION)),
                "data": {},
                "errors": [],
            });
            if let Some(snapshot) = reply.get("snapshot") {
                response["snapshot"] = snapshot.clone();
            }
            let total = (received.elapsed().as_secs_f64() * 100_000.0).round() / 100.0;
            response["timings"] = json!({"execute_ms": 0.0, "total_ms": total});
            let mut out = stdout.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(out, "{response}").and_then(|()| out.flush());
            return ExitCode::SUCCESS;
        }
        if writeln!(writer, "{line}")
            .and_then(|()| writer.flush())
            .is_err()
        {
            eprintln!("calcvba-service --shared: the service at {endpoint} closed the connection");
            return ExitCode::FAILURE;
        }
    }
    // stdin closed: the IDE is gone, and its connection with this process.
    ExitCode::SUCCESS
}
