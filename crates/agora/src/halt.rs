//! The stop of the owner, in front of the desk. It holds at once, whatever the book or the disk
//! does; the book writes it down meanwhile. See `docs/daemon.md`, "Stopping, and looking".

use crate::{
    link::{forget_order, is_ordered},
    room::{Came, Desk, Dropped, Order, Room, Standing},
};
use agora_contract::{
    ids::{DeviceId, LogId, RequestId},
    relay::Position,
};
use std::{
    collections::BTreeSet,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
    time::Duration,
};

/// Between two tries to write the stop down: from the first to the second, twice as long each
/// time.
const RESTS: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));

/// A desk that can write down that the agent is stopped.
pub trait Halts: Desk {
    /// When it returns, a crash loses nothing of it: the desk itself lets nothing leave until the
    /// owner lets the agent go on. It can wait for the disk.
    fn halt(&self) -> io::Result<()>;
}

/// Tells a keeper that the desk has something new for its channel.
type Stir = Box<dyn Fn(&LogId) + Send + Sync>;

/// A desk, and the stop before it.
pub struct Guard<D> {
    desk: D,
    /// Of the agent, where the order of the owner waits.
    folder: PathBuf,
    stir: Stir,
    held: Mutex<Held>,
    /// Itself, for the thread that writes the stop down.
    me: Weak<Self>,
}

#[derive(Default)]
struct Held {
    /// Nothing leaves: the desk does not know of the stop yet.
    raised: bool,
    /// How many orders came. One that comes while the last is written down is written too.
    orders: u64,
    /// Reaches the thread that writes the stop down, when there is one: a word ends its rest.
    works: Option<SyncSender<()>>,
    /// The channels that were told to wait. Their keepers have to ask again.
    waits: BTreeSet<LogId>,
}

impl<D: Halts + 'static> Guard<D> {
    /// Stopped from the start when an order waits in this folder, or when nobody can tell.
    /// **Listen on the socket first**: an order that comes meanwhile is in one place or the other.
    pub fn new(
        desk: D,
        folder: PathBuf,
        stir: impl Fn(&LogId) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let (stir, held) = (Box::new(stir), Mutex::default());
        let guard = Arc::new_cyclic(|me| Self { desk, folder, stir, held, me: me.clone() });
        if is_ordered(&guard.folder).unwrap_or(true) {
            guard.stop();
        }
        guard
    }

    pub fn desk(&self) -> &D {
        &self.desk
    }

    // What it holds is changed in one step, and never during a call.
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// It returns at once. From then on nothing leaves, but a note that a keeper had begun to send.
    pub fn stop(&self) {
        let mut held = self.held();
        held.raised = true;
        held.orders += 1;
        match &held.works {
            // One word is enough: it reads the count again.
            Some(works) => _ = works.try_send(()),
            None => self.begins(&mut held),
        }
    }

    /// Has a thread write the stop down. When the account has none left, the stop holds all the
    /// same, and the next keeper that asks tries again.
    fn begins(&self, held: &mut Held) {
        let ((tells, hears), guard) = (sync_channel(1), self.me.clone());
        let works = thread::Builder::new().spawn(move || Self::writes(&guard, &hears));
        held.works = works.is_ok().then_some(tells);
    }

    /// Whether the stop holds here, and not in the desk yet: it refuses, or is still at it. Until
    /// then, the stop lasts as long as this program runs.
    pub fn is_raised(&self) -> bool {
        self.held().raised
    }

    /// Has the desk write the stop down, then takes the order away. It keeps the desk open only
    /// while it works.
    fn writes(guard: &Weak<Self>, hears: &Receiver<()>) {
        let (mut rest, mut written) = (RESTS.0, None);
        while let Some(this) = guard.upgrade() {
            let order = this.held().orders;
            if written != Some(order) {
                let halt = || this.desk.halt().is_ok();
                if catch_unwind(AssertUnwindSafe(halt)).unwrap_or(false) {
                    written = Some(order);
                }
            }
            // The order goes last: until then, a start finds it.
            let gone = written == Some(order) && forget_order(&this.folder).is_ok();
            let mut held = this.held();
            if held.orders != order {
                continue;
            }
            if gone {
                held.works = None;
            }
            let mut waits = BTreeSet::new();
            if written == Some(order) {
                held.raised = false;
                waits = std::mem::take(&mut held.waits);
            }
            drop(held);
            waits.iter().for_each(&this.stir);
            if gone {
                return;
            }
            drop(this);
            // The owner may ask again because the disk serves again: that order does not wait.
            _ = hears.recv_timeout(rest);
            rest = RESTS.1.min(rest * 2);
        }
    }

    /// How many orders came, when none holds now. The keeper of this channel waits otherwise.
    fn passes(&self, log: Option<&LogId>) -> Option<u64> {
        let mut held = self.held();
        if !held.raised {
            return Some(held.orders);
        }
        held.waits.extend(log.cloned());
        if held.works.is_none() {
            self.begins(&mut held);
        }
        None
    }
}

impl<D: Halts + 'static> Desk for Guard<D> {
    fn entered(&self, room: Room<'_>, by: &DeviceId, at: Position) -> io::Result<()> {
        self.desk.entered(room, by, at)
    }
    fn came(&self, room: Room<'_>, came: Came<'_>) -> io::Result<()> {
        self.desk.came(room, came)
    }
    fn next(&self, room: Room<'_>, waiting: &[RequestId]) -> io::Result<Order> {
        if self.passes(Some(room.log)).is_none() {
            return Ok(Order::Wait);
        }
        // A stop that comes now finds the note before it leaves: see `may_leave`.
        self.desk.next(room, waiting)
    }
    fn has_work(&self, log: &LogId) -> io::Result<bool> {
        if self.passes(None).is_none() { Ok(false) } else { self.desk.has_work(log) }
    }
    fn may_leave(&self, log: &LogId, request: &RequestId) -> io::Result<bool> {
        let Some(orders) = self.passes(Some(log)) else { return Ok(false) };
        let may = self.desk.may_leave(log, request)?;
        // The desk can take its time, and a whole stop comes and is written meanwhile.
        Ok(self.passes(Some(log)) == Some(orders) && may)
    }
    fn queued(&self, log: &LogId, request: &RequestId) -> io::Result<()> {
        self.desk.queued(log, request)
    }
    fn dropped(&self, log: &LogId, request: &RequestId, why: Dropped) -> io::Result<()> {
        self.desk.dropped(log, request, why)
    }
    fn stands(&self, log: &LogId, standing: Standing) -> io::Result<()> {
        self.desk.stands(log, standing)
    }
}
