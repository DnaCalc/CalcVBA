//! The VBA language server: the Language Server Protocol (LSP) in front,
//! calcvba-service's own protocol behind. An editor that speaks LSP (VS Code,
//! Neovim, Emacs, Helix, Zed and others) starts `calcvba-cli lsp` on
//! stdin/stdout.
//!
//! Nothing about VBA is decided here: every answer is the service's, so an
//! editor on LSP, DNA Kode and vbacli agree. The server joins this user's
//! shared service and works on the same unsaved text as its other clients; with
//! no shared service to reach it holds a workspace of its own.
//! How to set up an editor: `docs/reference/EDITORS.md`.

mod backend;
mod convert;
mod documents;
mod framing;
mod server;
pub mod uri;

use std::io::{BufReader, Read, Write};
use std::sync::mpsc;

pub use backend::Backend;

/// What the main loop waits for.
enum Incoming {
    Editor(serde_json::Value),
    EditorClosed,
    /// The editor sent something that is not a message.
    EditorBroken(String),
    Service(String),
    ServiceClosed,
}

/// Serve one editor until it exits. The exit code is LSP's: 0 when the editor
/// asked for the shutdown first.
pub fn serve(
    input: impl Read + Send + 'static,
    output: impl Write + 'static,
    backend: Backend,
) -> i32 {
    let (send, incoming) = mpsc::channel();
    let service = match backend.start(send.clone()) {
        Ok(service) => service,
        Err(error) => {
            eprintln!("calcvba-cli lsp: {error}");
            return 1;
        }
    };
    std::thread::spawn(move || {
        let mut input = BufReader::new(input);
        loop {
            let message = match framing::read(&mut input) {
                Ok(Some(message)) => Incoming::Editor(message),
                Ok(None) => Incoming::EditorClosed,
                Err(error) => Incoming::EditorBroken(error.to_string()),
            };
            let last = !matches!(message, Incoming::Editor(_));
            if send.send(message).is_err() || last {
                break;
            }
        }
    });
    server::Server::new(Box::new(output), service, incoming).run()
}

/// `calcvba-cli lsp`: serve the editor on stdin/stdout.
pub fn serve_stdio() -> i32 {
    serve(std::io::stdin(), std::io::stdout(), Backend::Shared)
}
