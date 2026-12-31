//! What a device keeps before it is in a channel: the key packages by which others let
//! it in, and where it stands in front of each one.
use crate::{Error, Provider, Storage, Transport, call, connect, enter::Door, store::Store};
use agora_contract::{
    Fields,
    ids::{DeviceId, LogId, Number, Payload},
    relay::{KeyPackage, PUBLISH_PACKAGES, Publish, Stock},
};
use agora_core::group::{self, Identity};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

const PATH: &str = "/v0/key-packages";
const DAY: u64 = 24 * 3600;
/// How many packages that serve once the relay should have.
const STOCK: usize = 16;
/// The most of them that this device keeps. A relay that always asks for more gets no more.
const KEPT: usize = 64;
/// How long the relay may hand a package out. One taken on the last day serves for 56 more:
/// whoever took it has to use it, and the welcome has to be read.
const OFFERED: u64 = 28 * DAY;
/// After that long, a new package of last resort takes the place of the one before.
const RENEWED: u64 = 14 * DAY;

#[derive(Serialize, Deserialize)]
pub(crate) struct Kept {
    pub offer: KeyPackage,
    /// The private half opens a welcome until then.
    until: u64,
    pub storage: Storage,
    published: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct State {
    pub kept: Vec<Kept>,
    pub doors: BTreeMap<LogId, Door>,
}
impl State {
    fn make(&mut self, id: &Identity<'_>, now: u64, last_resort: bool) -> Result<(), Error> {
        let p = Provider::default();
        let package = id.package(&p, now, last_resort)?;
        let package = Payload::try_from(package).map_err(|_| Error::Protocol)?;
        let expires = Number::try_from(now + OFFERED).map_err(|_| Error::Protocol)?;
        let offer = KeyPackage { package, expires, last_resort };
        let until = now + group::LIFE;
        self.kept.push(Kept { offer, until, storage: p.save()?, published: false });
        Ok(())
    }
    fn seen(&self) -> BTreeMap<LogId, Seen> {
        let seen = |door: &Door| Seen { after: door.after, refused: door.refused };
        self.doors.iter().map(|(log, door)| (log.clone(), seen(door))).collect()
    }
}
/// What a host asks of each log, without the rest of the store.
#[derive(Clone, Copy, Default)]
struct Seen {
    /// How far this device looked for a welcome.
    after: Number,
    refused: bool,
}

/// The store of one device, beside those of its channels.
pub struct Arrivals {
    pub(crate) store: Store<State>,
    pub(crate) device: DeviceId,
    seen: BTreeMap<LogId, Seen>,
    /// The store does not know yet how far this device looked.
    ahead: bool,
}
impl Arrivals {
    fn lock(root: &Path, key: [u8; 32], device: &DeviceId) -> Result<Store<State>, Error> {
        let aad = Fields::new("agora.arrivals/0 AES-256-GCM").bytes(device.as_str().as_bytes());
        Store::lock(root, key, aad.done())
    }
    pub fn create(root: &Path, key: [u8; 32], device: DeviceId) -> Result<Self, Error> {
        let store = Self::lock(root, key, &device)?;
        if store.exists()? {
            return Err(Error::Exists);
        }
        let mut arrivals = Self { store, device, seen: BTreeMap::new(), ahead: false };
        arrivals.commit(&mut State::default())?;
        Ok(arrivals)
    }
    pub fn open(root: &Path, key: [u8; 32], device: DeviceId) -> Result<Self, Error> {
        let store = Self::lock(root, key, &device)?;
        let seen = store.read()?.seen();
        Ok(Self { store, device, seen, ahead: false })
    }
    /// Every write also says how far this device looked meanwhile.
    pub(crate) fn commit(&mut self, state: &mut State) -> Result<(), Error> {
        for (log, seen) in &self.seen {
            let door = state.doors.entry(log.clone()).or_default();
            door.after = door.after.max(seen.after);
        }
        self.store.commit(state)?;
        (self.seen, self.ahead) = (state.seen(), false);
        Ok(())
    }
    /// How far this device looked for a welcome in this log: nothing there is for it any more.
    pub fn looked(&self, log: &LogId) -> Number {
        self.seen.get(log).map(|seen| seen.after).unwrap_or_default()
    }
    /// Whether a welcome that named this device there was refused. It stays so until another one
    /// lets it in: a member has to take it out of the group first.
    pub fn refused(&self, log: &LogId) -> bool {
        self.seen.get(log).is_some_and(|seen| seen.refused)
    }
    pub(crate) fn passed(&mut self, log: &LogId, number: Number) {
        self.seen.entry(log.clone()).or_default().after = number;
        self.ahead = true;
    }
    /// Write down how far this device looked. Without it, the next start looks there again.
    pub fn keep(&mut self) -> Result<(), Error> {
        if self.ahead {
            let mut state = self.store.read()?;
            self.commit(&mut state)?;
        }
        Ok(())
    }
    /// Keep enough key packages at the relay for others to let this device in, and one of
    /// last resort. `now` is in seconds since 1970. Each private half is stored before its
    /// package leaves: a welcome that nobody can open would shut this device out.
    pub fn publish(
        &mut self,
        t: &impl Transport,
        id: &Identity<'_>,
        now: u64,
    ) -> Result<Stock, Error> {
        if id.device != &self.device {
            return Err(Error::WrongDevice);
        }
        let relay = connect(t, &self.device)?;
        let mut stock: Stock = call(t, PATH, None)?;
        let mut state = self.store.read()?;
        state.kept.retain(|kept| now < kept.until);

        let good = |kept: &&mut Kept| {
            kept.offer.last_resort && now + OFFERED - RENEWED < kept.offer.expires.get()
        };
        match state.kept.iter_mut().rev().find(good) {
            // A relay that lost it gets the same one again.
            Some(last) => last.published &= stock.last_resort,
            None => state.make(id, now, true)?,
        }
        let once = |kept: &&Kept| !kept.offer.last_resort;
        // The relay takes no package that is out of its time.
        let unsent = |kept: &&Kept| !kept.published && now < kept.offer.expires.get();
        let waiting = state.kept.iter().filter(once).filter(unsent).count();
        let there = usize::try_from(stock.available.get()).unwrap_or(STOCK);
        let missing = STOCK.saturating_sub(there.saturating_add(waiting));
        let room = KEPT.saturating_sub(state.kept.iter().filter(once).count());
        for _ in 0..missing.min(room) {
            state.make(id, now, false)?;
        }
        self.commit(&mut state)?;

        // The answer to an earlier attempt may be lost: the relay counts each one once.
        let unsent = state.kept.iter().enumerate().filter(|(_, kept)| unsent(kept));
        let sizes = unsent.map(|(i, kept)| (i, kept.offer.package.as_bytes().len()));
        let (unsent, sizes): (Vec<_>, Vec<_>) = sizes.unzip();
        let largest = sizes.into_iter().max().unwrap_or(1);
        let most = usize::try_from(relay.limits.entry_bytes.get()).unwrap_or(usize::MAX);
        for some in unsent.chunks((most / largest).clamp(1, PUBLISH_PACKAGES)) {
            let packages = some.iter().map(|i| state.kept[*i].offer.clone()).collect();
            let body =
                serde_json::to_vec(&Publish { packages }).map_err(|_| Error::StorageFormat)?;
            stock = call(t, PATH, Some(&body))?;
            some.iter().for_each(|i| state.kept[*i].published = true);
            self.commit(&mut state)?;
        }
        Ok(stock)
    }
}
