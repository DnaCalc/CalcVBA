//! calcvba-service: a warm process holding a CalcVBA language-service
//! workspace and answering requests in our own protocol, JSON Lines over
//! stdio. The protocol is `docs/design/calcvba-service-protocol.md`.
//!
//! [`Server`] is the whole service without its transport: it takes one
//! request line and returns one response line, so tests drive it directly
//! and the binary only moves lines.

mod bridge;
mod convert;
mod listen;
pub mod protocol;
mod run;
mod server;

pub use bridge::bridge;
pub use listen::{connect, listen, listen_until_idle};
pub use server::{Client, Reply, Server};
