//! The connection to calcvba-service.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::mpsc::{self, Sender};

use calcvba_skills::service::{ServiceConfig, reach};

use crate::Incoming;

/// Which calcvba-service answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    /// This user's shared service (the one DNA Kode and vbacli use), started
    /// when none runs; a private workspace when it cannot be reached.
    Shared,
    /// A workspace of this server's own.
    Private,
    /// The service that listens at this endpoint, and no other.
    Endpoint(String),
}

/// A started connection: lines go in here, answers and events come out of the
/// channel given to [`Backend::start`].
pub(crate) struct Service {
    write: Box<dyn FnMut(&str) -> bool>,
}

impl Service {
    /// Send one request line; `false` when the service is gone.
    pub(crate) fn send(&mut self, line: &str) -> bool {
        (self.write)(line)
    }
}

impl Backend {
    pub(crate) fn start(self, incoming: Sender<Incoming>) -> Result<Service, String> {
        let why = match self {
            Backend::Private => None,
            Backend::Endpoint(endpoint) => {
                let (reader, writer) = calcvba_service::connect(&endpoint)
                    .map_err(|e| format!("cannot reach {endpoint}: {e}"))?;
                return Ok(connected(reader, writer, incoming));
            }
            Backend::Shared => match shared() {
                Ok((reader, writer)) => return Ok(connected(reader, writer, incoming)),
                Err(reason) => Some(reason),
            },
        };
        private(incoming, why)
    }
}

type Reader = Box<dyn Read + Send>;
type Writer = Box<dyn Write + Send>;

fn shared() -> Result<(Reader, Writer), String> {
    let me =
        std::env::current_exe().map_err(|e| format!("cannot find this program's path: {e}"))?;
    let config = ServiceConfig::from_env_for(&me)?;
    reach(&config, &calcvba_service::connect)
}

fn connected(reader: Reader, mut writer: Writer, incoming: Sender<Incoming>) -> Service {
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            if incoming.send(Incoming::Service(line)).is_err() {
                return;
            }
        }
        let _ = incoming.send(Incoming::ServiceClosed);
    });
    Service {
        write: Box::new(move |line| {
            writeln!(writer, "{line}")
                .and_then(|()| writer.flush())
                .is_ok()
        }),
    }
}

/// The service in this process, on a thread of its own.
fn private(incoming: Sender<Incoming>, why: Option<String>) -> Result<Service, String> {
    let (send, requests) = mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("calcvba-service".to_string())
        // The stack a program's main thread has: the compiler recurses.
        .stack_size(8 << 20)
        .spawn(move || {
            let mut server = calcvba_service::Server::new();
            if let Some(why) = why {
                server.serve_alone_because(format!(
                    "this user's shared service could not be reached ({why}): this workspace is this editor's alone"
                ));
            }
            for line in requests {
                let reply = server.handle(&line);
                let lines = std::iter::once(reply.line).chain(server.events());
                for line in lines {
                    if incoming.send(Incoming::Service(line)).is_err() {
                        return;
                    }
                }
            }
        })
        .map_err(|e| format!("cannot start the service: {e}"))?;
    Ok(Service {
        write: Box::new(move |line| send.send(line.to_string()).is_ok()),
    })
}
