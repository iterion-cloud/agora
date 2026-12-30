//! What passes between the keeper of a channel and the desk. A keeper holds the keys of one
//! channel, reads its log and writes in it, on a thread of its own. The desk holds all the
//! rest of what an agent has in hand, for every channel and every session, and decides what
//! leaves. It knows no key and no network.

use agora_contract::{
    directory::{Device, Owner},
    ids::{DeviceId, Digest, EntryNumber, LogId, Number, RequestId},
    policy::Policy,
    relay::{Kind, Position},
};
use std::io;

/// A channel, once the last entry that was read has done its work.
#[derive(Clone, Copy, Debug)]
pub struct Room<'a> {
    pub log: &'a LogId,
    pub policy: &'a Policy,
    /// Every device of the group, and whose it is. One that the directory revokes is there
    /// until a change takes it out: it can still read.
    pub members: &'a [(DeviceId, Owner)],
}

/// One entry of the log. Each one is given, in its order, without a gap.
#[derive(Clone, Copy, Debug)]
pub struct Came<'a> {
    pub number: EntryNumber,
    /// The digest of the log there, which a configuration of the home cites.
    pub digest: Digest,
    /// As the relay gives it.
    pub time: Number,
    pub what: What<'a>,
}

#[derive(Clone, Copy, Debug)]
pub enum What<'a> {
    /// What a note of another device holds, as its author wrote it. The key proves the author,
    /// and nobody has looked at the bytes.
    Note { by: By<'a>, bytes: &'a [u8] },
    /// A note of this device, that it queued under this request.
    Sent(&'a RequestId),
    /// An entry that counts for the group: the room is what it made of it.
    Control { by: By<'a>, kind: Kind },
    /// An entry that counts for nothing. Its author may not even be in the directory.
    Nothing,
}

/// The device that signed an entry, and what the directory says of it: whose it is, and the
/// key by which its owner confirms.
#[derive(Clone, Copy, Debug)]
pub struct By<'a> {
    pub device: &'a DeviceId,
    pub enrolled: &'a Device,
}

/// What a keeper does next for the desk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    /// Encrypt this for the members that the room names, keep it until the log shows it, and
    /// answer with [`Desk::queued`]. No entry is read in between.
    Write(Vec<u8>),
    /// Let go of this note, which has not left as far as anyone knows, and answer with
    /// [`Desk::dropped`].
    Recall(RequestId),
    /// Send nothing in this channel for now, not even what is queued: the desk does not know yet
    /// whether it may leave. Ask again when it stirs this channel, and once a minute.
    Wait,
    Nothing,
}

/// Where a channel stands for this device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It is read to its end, or was a moment ago.
    Follows,
    /// The relay does not answer.
    Away,
    /// It cannot go on without the owner. In a few words of this program, and never of
    /// someone else.
    Paused(String),
    /// This device is no longer in it, or nobody can write there any more.
    Over(String),
}

/// Each call is one transaction: when it returns, a crash loses nothing of it. An error means
/// that nothing was stored, and that the keeper has to ask again. Several keepers call at once,
/// each for its own channel.
pub trait Desk: Send + Sync {
    /// This device came in this channel, let in by that one: its owner has to see who. The room
    /// starts at the change that did it: nothing before can be read. The same change can be said
    /// again after a crash. A later one means that this device was out, and came back.
    /// When `by` is this very device, it opened the channel itself: `at` is then the start of the
    /// log, number 0, and every entry is to come.
    fn entered(&self, room: Room<'_>, by: &DeviceId, at: Position) -> io::Result<()>;

    /// The keeper has read this entry, and settles it after this call. After a crash, the same
    /// entry can come again: a number that is not above the last one stored changes nothing.
    fn came(&self, room: Room<'_>, came: Came<'_>) -> io::Result<()>;

    /// The log is read to its end: what to do next in this channel. `waiting` are the notes that
    /// this device has queued and that the log has not shown, the oldest first. One that the
    /// desk does not know is the last [`Order::Write`], whose answer a crash took away. One that
    /// it knows, that is not there and that the log has not shown, was dropped.
    ///
    /// Ask again when the desk stirs this channel, after each answer, and once a minute: a limit
    /// for an hour passes with time.
    ///
    /// Every note of `waiting` was judged before [`Order::Write`] or [`Order::Nothing`]: what may
    /// not leave any more is recalled first. Send only after one of these two.
    fn next(&self, room: Room<'_>, waiting: &[RequestId]) -> io::Result<Order>;

    /// The last [`Order::Write`] is encrypted and kept under this request. Without this answer,
    /// and without a note that the desk does not know in `waiting`, that text was never queued:
    /// `next` judges it again.
    fn queued(&self, log: &LogId, request: &RequestId) -> io::Result<()>;

    /// This note will not leave: it was recalled, a change left it behind, or the relay refused
    /// it for good. The log has not shown it. It can still come, and [`What::Sent`] then says so.
    /// The desk judges its text again. It can come without a [`Order::Recall`], and again after a
    /// crash.
    fn dropped(&self, log: &LogId, request: &RequestId) -> io::Result<()>;

    fn stands(&self, log: &LogId, standing: Standing) -> io::Result<()>;
}
