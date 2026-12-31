//! What the owner asks of the daemon over its socket, beside what the programs ask: to stop, and
//! where the agent stands. See `docs/daemon.md`, "Stopping, and looking".

use crate::room::Words;
use agora_contract::ids::{ChannelLabel, Number};
use serde::{Deserialize, Serialize};

/// Where one agent stands on this machine, as its daemon knows it without asking the relay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub life: Life,
    /// Nothing leaves before the owner lets the agent go on, in the page.
    pub stopped: bool,
    /// The stop is not on the disk yet: it holds as long as the daemon runs.
    pub unsaved: bool,
    /// When the token of this device ends, in seconds since 1970. Nothing when it never does.
    pub token_ends: Option<Number>,
    pub channels: Vec<Channel>,
    /// One line each: what keeps this machine out of a channel or of all of them, and what the
    /// daemon met that its owner may ask about.
    pub troubles: Vec<Words>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Life {
    Runs,
    /// It needs something of the owner first.
    Waits(Words),
    /// It fell, for this reason, and tries again by itself.
    Fell(Words),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub label: ChannelLabel,
    /// The one where the owner and this agent speak of its settings.
    pub is_home: bool,
    pub stands: Stands,
    /// Why it is paused or over, or what its owner has to know while it goes on.
    pub why: Option<Words>,
}

/// [`crate::room::Standing`], without its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stands {
    Follows,
    Away,
    Paused,
    Over,
}

/// What the owner asks of a daemon. Both answer at once: they wait for no disk, no relay and no
/// other call.
pub trait Owner: Sync {
    /// Once it returns nothing leaves, but a note that a keeper had begun to send.
    fn stop(&self);
    fn status(&self) -> Status;
}
