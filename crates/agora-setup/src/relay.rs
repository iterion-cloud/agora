//! What the enrolment asks of the relay.

use crate::enrol::Error;
use agora_client::{Error as Client, Transport};
use agora_contract::{
    ids::{DeviceId, LogId, Number},
    relay::{Cursor, Entry, FORMAT, Page, Refusal, Relay, Slot, Versions, read},
};
use serde::{Serialize, de::DeserializeOwned};
use std::ops::ControlFlow;

/// How many times in a row the relay may say two different things.
const UNSTEADY: usize = 3;

pub(crate) fn exchange(
    t: &impl Transport,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    done: u16,
) -> Result<Vec<u8>, Client> {
    let (status, bytes) = t.request(method, path, body)?;
    if status == done {
        return Ok(bytes);
    }
    // A server on the way answers for a relay that is down.
    let unread = if status >= 500 { Client::Transport } else { Client::Protocol };
    let refusal: Refusal = read(&bytes).map_err(|_| unread)?;
    if refusal.error_code.status() != status {
        return Err(Client::Protocol);
    }
    Err(Client::Refused(Box::new(refusal)))
}

fn get<T: DeserializeOwned + Serialize>(t: &impl Transport, path: &str) -> Result<T, Client> {
    read(&exchange(t, "GET", path, None, 200)?).map_err(|_| Client::Protocol)
}

pub(crate) fn post<T: DeserializeOwned + Serialize>(
    t: &impl Transport,
    path: &str,
    body: &impl Serialize,
) -> Result<T, Client> {
    let body = serde_json::to_vec(body).map_err(|_| Client::StorageFormat)?;
    read(&exchange(t, "POST", path, Some(&body), 200)?).map_err(|_| Client::Protocol)
}

/// Checks the version of the relay and the device it knows, before anything else.
pub fn connect(t: &impl Transport, device: &DeviceId) -> Result<Relay, Client> {
    let versions: Versions = get(t, "/versions")?;
    if !versions.relay.iter().any(|version| version == FORMAT) {
        return Err(Client::Version(versions.relay));
    }
    let relay: Relay = get(t, "/v0/relay")?;
    if relay.device == *device { Ok(relay) } else { Err(Client::WrongDevice) }
}

fn page(t: &impl Transport, log: &LogId, after: Number) -> Result<Page, Client> {
    let page = get(t, &format!("/v0/logs/{log}/entries?after={}", after.get()))?;
    Cursor::new(after).page(&page).map_err(Client::BadPage)?;
    Ok(page)
}

/// Gives the entries of a log from the first one, until `each` says to stop or the log ends. Each
/// part is asked twice, and only what comes twice alike is taken: neither the time of an entry nor
/// its place is signed.
pub(crate) fn walk(
    t: &impl Transport,
    log: &LogId,
    mut each: impl FnMut(Entry) -> Result<ControlFlow<()>, Error>,
) -> Result<(), Error> {
    let (mut after, mut unsteady) = (Number::default(), 0);
    loop {
        let (once, again) = (page(t, log, after)?, page(t, log, after)?);
        if once.last == after && again.last == after {
            return Ok(());
        }
        let alike = once.entries.into_iter().zip(again.entries);
        let before = after;
        for (slot, _) in alike.take_while(|(one, other)| one == other) {
            after = slot.number().into();
            match slot {
                Slot::Entry(entry) => {
                    if each(entry)?.is_break() {
                        return Ok(());
                    }
                }
                Slot::Emptied(_) => return Err(Error::Emptied),
            }
        }
        unsteady = if after == before { unsteady + 1 } else { 0 };
        if unsteady == UNSTEADY {
            return Err(Error::Unsteady);
        }
    }
}
