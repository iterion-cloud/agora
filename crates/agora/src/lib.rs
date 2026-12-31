//! What stands between a program that runs an agent and the daemon that holds the
//! keys: the MCP server, the watch, and the socket they share with the daemon.
//! See `docs/daemon.md` and `docs/harness.md`.

pub mod book;
pub mod connect;
pub mod daemon;
pub mod link;
pub mod mail;
pub mod mcp;
pub mod names;
mod peer;
pub mod room;
pub mod say;
pub mod server;
pub mod watch;
mod wire;
pub mod yaml;

pub use wire::FORMAT;
