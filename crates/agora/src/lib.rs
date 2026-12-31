//! What stands between a program that runs an agent and the daemon that holds the
//! keys: the MCP server, the watch, and the socket they share with the daemon. Then the half
//! of the daemon that holds the keys: a keeper for each channel, and what surrounds them.
//! See `docs/daemon.md` and `docs/harness.md`.

pub mod connect;
#[cfg(feature = "daemon")]
pub mod follow;
pub mod halt;
#[cfg(feature = "daemon")]
pub mod host;
#[cfg(feature = "daemon")]
pub mod keeper;
pub mod link;
pub mod mcp;
pub mod owner;
mod peer;
pub mod room;
pub mod say;
pub mod server;
pub mod status;
#[cfg(feature = "daemon")]
pub mod up;
pub mod watch;
mod wire;
pub mod yaml;

pub use wire::FORMAT;
