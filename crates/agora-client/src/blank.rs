//! What tells whether a line of the directory that an entry cites can still come. See
//! `docs/client.md`.
use crate::{Error, Transport, call, connect};
use agora_contract::{
    frame::Point,
    ids::{DeviceId, EntryNumber, LogId},
    relay::{Append, Appended, Chain, Entry, Position},
};
use agora_core::directory::{Ledger, Sight};

/// Post this line, that `Ledger::blank` made, in the directory. The relay gives the same place
/// for the same line, however often it is posted.
pub fn post_blank(
    t: &impl Transport,
    device: &DeviceId,
    directory: &LogId,
    line: &Append,
) -> Result<Entry, Error> {
    connect(t, device)?;
    let body = serde_json::to_vec(line).map_err(|_| Error::StorageFormat)?;
    let ack: Appended = call(t, &format!("/v0/logs/{directory}/entries"), Some(&body))?;
    let Append { request, kind, cites, payload } = line.clone();
    let time = ack.time.ok_or(Error::Protocol)?;
    Ok(Entry { number: ack.number, time, device: device.clone(), request, kind, cites, payload })
}

/// Whether this directory was read with this very entry in it. The number that the relay gave
/// does not say so.
pub fn holds(ledger: &Ledger, entry: &Entry) -> bool {
    let number = entry.number.get() - 1;
    let mut before = Chain::start(ledger.log()).position();
    if let Ok(last) = EntryNumber::try_from(number) {
        let digest = match ledger.sight(Point { number: last, digest: before.digest }) {
            Sight::Another { mine } => mine,
            Sight::There | Sight::Ahead => return false,
        };
        before = Position { number: last.into(), digest };
    }
    Chain::resume(before).read(entry).is_ok_and(|at| {
        ledger.sight(Point { number: entry.number, digest: at.digest }) == Sight::There
    })
}
