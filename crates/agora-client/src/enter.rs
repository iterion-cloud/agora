//! Coming in: the request to be let in, and the way from a welcome to a client.
use crate::{Arrivals, Client, Error, Provider, Storage, Transport, call, connect};
use agora_awslc::AwsLc;
use agora_contract::{
    frame::{Detail, Envelope, Frame, Header, Point},
    ids::{DeviceId, EntryNumber, LogId, Number, RequestId},
    relay::{Append, Appended, Chain, Cursor, Entry, Kind, Page, Position, Progress, Slot},
};
use agora_core::{
    directory::{Ledger, Sight},
    frame::{self, Author},
    group::{self, Group, Identity, Snapshot, Verdict},
    ids,
    keys::Key,
};
use serde::{Deserialize, Serialize};
use std::{io::ErrorKind, path::Path};

/// Where this device stands in front of one channel.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Door {
    /// The request to come in, until the log shows it.
    ask: Option<Append>,
    /// Nothing for this device up to there. It stays once the device is in: an old welcome
    /// could still be opened by the package of last resort.
    after: Number,
    /// Where the last call that let this device in put its client, and who let it in. The host
    /// may have stopped before it knew.
    came_in: Option<(Position, DeviceId)>,
}

/// What `enter` found.
pub enum Arrival {
    /// No welcome for this device so far.
    Waits(Progress),
    /// It cannot be judged yet: read the directory to its end, or `skip` it.
    Unjudged {
        number: EntryNumber,
        by: DeviceId,
        why: group::Error,
    },
    /// It lets nobody in. The next call goes on after it.
    Refused {
        by: DeviceId,
        why: group::Error,
    },
    In {
        client: Box<Client>,
        by: DeviceId,
    },
}

/// What the relay gives twice alike after this number: neither the place of an entry nor
/// its time is signed.
fn twice(t: &impl Transport, log: &LogId, after: Number) -> Result<(Vec<Slot>, Progress), Error> {
    let path = format!("/v0/logs/{log}/entries?after={}", after.get());
    let once: Page = call(t, &path, None)?;
    Cursor::new(after).page(&once).map_err(Error::BadPage)?;
    let again: Page = call(t, &path, None)?;
    let mut cursor = Cursor::new(after);
    cursor.saw(once.last);
    let mut progress = cursor.page(&again).map_err(Error::BadPage)?;
    let mut entries = again.entries;
    let same = once.entries.iter().zip(&entries).take_while(|(a, b)| a == b).count();
    if same < entries.len() {
        entries.truncate(same);
        progress = Progress::More;
    }
    Ok((entries, progress))
}

/// The change that a welcome names, that lets this device in.
fn change(entry: &Entry, log: &LogId, device: &DeviceId) -> Option<Point> {
    if entry.kind != Kind::Welcome {
        return None;
    }
    match Frame::read(log, entry).ok()?.header.detail {
        Detail::Welcome { to, change } if to.contains(device) => Some(change),
        _ => None,
    }
}

/// Whether its author did not sign it. Anyone who can write in the log can post such an entry:
/// nothing is fetched for it, and it makes nobody wait.
fn is_forged(entry: &Entry, log: &LogId, ledger: &Ledger) -> bool {
    let Ok(read) = Frame::read(log, entry) else { return true };
    let point = read.header.directory;
    let known = ledger.sight(point) == Sight::There;
    // A device keeps its key for good: the lines that are read tell it, whatever it cites.
    let last = EntryNumber::try_from(ledger.position().number.get()).unwrap_or(point.number);
    match ledger.key(&entry.device, last.min(point.number)).map(Key::from_bytes) {
        Some(Ok(key)) => frame::open(&AwsLc, log, entry, &key).is_err(),
        // Nobody that this directory names, as far as it is read.
        _ => known,
    }
}

impl Arrivals {
    /// Sign a request to come in, and keep it until the log shows it. `enter` sends it. The
    /// same one is given again until then.
    pub fn ask(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        log: &LogId,
    ) -> Result<RequestId, Error> {
        if id.device != &self.device {
            return Err(Error::WrongDevice);
        }
        let mut state = self.store.read()?;
        let door = state.doors.entry(log.clone()).or_default();
        if let Some(ask) = &door.ask {
            return Ok(ask.request.clone());
        }
        let request = ids::request(&AwsLc).map_err(|_| Error::Random)?;
        let cites = Chain::start(log).position();
        let env = Envelope { log, device: id.device, request: &request, cites };
        let header = Header { directory: snapshot.point(), detail: Detail::Join };
        let author = Author { device: id.device, key: &id.pair.seed };
        let ask = author.sign(&AwsLc, env, &header, vec![]).map_err(group::Error::Frame)?;
        door.ask = Some(ask);
        self.store.commit(&state)?;
        Ok(request)
    }
    /// Look in the log for a welcome of this device, and come in by it. `ledger` is the
    /// directory, read to its end. The client gets a store of its own in `root`, under
    /// `key`. Interrupted at any moment, the next call goes on.
    pub fn enter(
        &mut self,
        t: &impl Transport,
        id: &Identity<'_>,
        ledger: &Ledger,
        log: &LogId,
        root: &Path,
        key: [u8; 32],
    ) -> Result<Arrival, Error> {
        if id.device != &self.device {
            return Err(Error::WrongDevice);
        }
        connect(t, &self.device)?;
        let mut state = self.store.read()?;
        let door = state.doors.entry(log.clone()).or_default();
        if let Some((at, by)) = &door.came_in {
            match Client::open(root, key, self.device.clone(), log.clone()) {
                Ok(mut client) if client.position()? == *at => {
                    client.follow(Snapshot::last(ledger)?)?;
                    return Ok(Arrival::In { client: client.into(), by: by.clone() });
                }
                // It went on from there, or the host has it, or this is a place for another
                // stay.
                Ok(_) => (),
                Err(Error::Io(why))
                    if matches!(why.kind(), ErrorKind::NotFound | ErrorKind::WouldBlock) => {}
                Err(why) => return Err(why),
            }
        }
        let (entries, progress) = twice(t, log, door.after)?;
        let mut found = None;
        let mut moved = false;
        for slot in entries {
            let number = slot.number();
            if let Slot::Entry(entry) = slot {
                if let Some(change) = change(&entry, log, &self.device)
                    && !is_forged(&entry, log, ledger)
                {
                    found = Some((entry, change));
                    break;
                }
                let ours =
                    |ask: &Append| entry.device == self.device && ask.request == entry.request;
                if door.ask.as_ref().is_some_and(ours) {
                    door.ask = None;
                }
            }
            door.after = number.into();
            moved = true;
        }
        let ask = door.ask.clone();
        if moved {
            self.store.commit(&state)?;
        }
        let Some((welcome, change)) = found else {
            if let Some(ask) = ask.filter(|_| progress == Progress::CaughtUp) {
                let body = serde_json::to_vec(&ask).map_err(|_| Error::StorageFormat)?;
                // Whatever it answers, the log will show the request, or it leaves again.
                let _: Appended = call(t, &format!("/v0/logs/{log}/entries"), Some(&body))?;
            }
            return Ok(Arrival::Waits(progress));
        };

        let by = welcome.device.clone();
        if ledger.revoked(&by).is_some() {
            // Whatever it cites: a device shut out makes nobody wait.
            self.pass(log, welcome.number)?;
            return Ok(Arrival::Refused { by, why: group::Error::Revoked });
        }
        let (entry, at) = match self.find(t, log, change) {
            Ok(Some(found)) => found,
            Ok(None) => return Ok(Arrival::Waits(Progress::More)),
            Err(Error::Emptied(_)) => {
                // What it needs does not come back.
                self.pass(log, welcome.number)?;
                return Ok(Arrival::Refused { by, why: group::Error::Invitation });
            }
            Err(why) => return Err(why),
        };
        let mut why = group::Error::Mls("stage welcome");
        if at.digest != change.digest {
            // Its author saw another log, or lies.
            why = group::Error::Invitation;
        } else {
            for (i, kept) in state.kept.iter().enumerate() {
                let p = Provider::restore(kept.storage.clone())?;
                match id.join(&p, log, ledger, &entry, at, &welcome) {
                    Ok(group) => {
                        let (p, group) = alone(p, &kept.storage, log, &group)?;
                        let mut client = self.settle(root, key, log, at, p, group)?;
                        // It may go further than the change that let this device in.
                        client.follow(Snapshot::last(ledger)?)?;
                        if !kept.offer.last_resort {
                            state.kept.remove(i);
                        }
                        let after = welcome.number.into();
                        let came_in = Some((at, by.clone()));
                        state.doors.insert(log.clone(), Door { ask: None, after, came_in });
                        self.store.commit(&state)?;
                        return Ok(Arrival::In { client: client.into(), by });
                    }
                    // Made with another package.
                    Err(group::Error::Mls("stage welcome")) => (),
                    Err(other) => {
                        why = other;
                        break;
                    }
                }
            }
        }
        if why.verdict(Kind::Welcome) != Verdict::Worthless {
            return Ok(Arrival::Unjudged { number: welcome.number, by, why });
        }
        self.pass(log, welcome.number)?;
        Ok(Arrival::Refused { by, why })
    }
    /// Go past a welcome that stays `Unjudged`. For the owner to decide: if it was a good
    /// one, this device is in the group and cannot read, until a member removes it and
    /// invites it again.
    pub fn skip(&mut self, log: &LogId, number: EntryNumber) -> Result<(), Error> {
        let state = self.store.read()?;
        let after = state.doors.get(log).map(|door| door.after.get()).unwrap_or_default();
        if number.get() != after + 1 {
            return Err(Error::NotWaiting);
        }
        self.pass(log, number)
    }
    fn pass(&mut self, log: &LogId, number: EntryNumber) -> Result<(), Error> {
        let mut state = self.store.read()?;
        state.doors.entry(log.clone()).or_default().after = number.into();
        self.store.commit(&state)
    }
    /// The change at that place, and the digest of the log there. It is computed from the
    /// position that the change cites, which its author signed: `join` checks that. Nothing
    /// while the relay does not give the same twice.
    fn find(
        &self,
        t: &impl Transport,
        log: &LogId,
        change: Point,
    ) -> Result<Option<(Entry, Position)>, Error> {
        let number = Number::from(change.number);
        let before = Number::try_from(number.get() - 1).map_err(|_| Error::Protocol)?;
        let entry = match twice(t, log, before)?.0.into_iter().next() {
            Some(Slot::Entry(entry)) => entry,
            Some(Slot::Emptied(n)) => return Err(Error::Emptied(n)),
            None => return Ok(None),
        };
        let mut chain = Chain::resume(entry.cites);
        while chain.position().number < before {
            let entries = twice(t, log, chain.position().number)?.0;
            if entries.is_empty() {
                return Ok(None);
            }
            for slot in entries.into_iter().take_while(|slot| slot.number() < change.number) {
                match slot {
                    Slot::Entry(entry) => chain.read(&entry).map_err(|_| Error::Protocol)?,
                    Slot::Emptied(n) => return Err(Error::Emptied(n)),
                };
            }
        }
        // One that cites itself or a later entry has no place here: `join` refuses it.
        let at = chain.read(&entry).unwrap_or(chain.position());
        Ok(Some((entry, at)))
    }
    /// The store of the new client. An earlier call may have made it, and stopped before it
    /// could be written here.
    fn settle(
        &self,
        root: &Path,
        key: [u8; 32],
        log: &LogId,
        at: Position,
        p: Provider,
        group: Group,
    ) -> Result<Client, Error> {
        let mut client = match Client::create(root, key, self.device.clone(), at, p, group) {
            Ok(client) => client,
            Err(no) if matches!(no.error, Error::Exists) => {
                let client = Client::open(root, key, self.device.clone(), log.clone())?;
                if client.position()? != at {
                    return Err(Error::Exists);
                }
                client
            }
            Err(no) => return Err(no.error),
        };
        // It has not read what follows.
        client.until = None;
        Ok(client)
    }
}

/// The group in a storage without the private half of the package, which stays with
/// `Arrivals` alone.
fn alone(
    p: Provider,
    package: &Storage,
    log: &LogId,
    group: &Group,
) -> Result<(Provider, Group), Error> {
    let p = Provider::restore(without(p.save()?, package))?;
    let group = Group::restore(&p, log, group.save())?;
    Ok((p, group))
}
fn without(mut storage: Storage, package: &Storage) -> Storage {
    storage.retain(|one| !package.contains(one));
    storage
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_private_half_of_a_package_stays_out() {
        let one = |k: &[u8], v: &[u8]| (k.to_vec(), v.to_vec());
        let package = vec![one(b"init key", b"private"), one(b"leaf", b"before")];
        // What the group wrote in the same place is its own.
        let group = [one(b"leaf", b"after"), one(b"epoch", b"secret")];
        let mut all = package.clone();
        all[1] = group[0].clone();
        all.push(group[1].clone());
        assert_eq!(without(all, &package), group);
    }
}
