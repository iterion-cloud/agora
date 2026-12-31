//! The Secret Service of the desktop, over the session bus of D-Bus.
//!
//! It runs no prompt: a keyring that wants one to open answers `KeyringLocked`, and one that
//! wants one to change answers `KeyringAsks`. The key crosses the bus as it is. The only other
//! session the service knows encrypts with a 1024-bit Diffie-Hellman, and whoever can watch
//! this bus can also ask the service for the key.
use super::Keyring;
use crate::Error;
use std::{
    collections::HashMap,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};
use zbus::{
    Connection, DBusError, Dict, Message, OwnedObjectPath, OwnedVariant, Variant, connection, fdo,
};
use zeroize::Zeroizing;

const SERVICE: &str = "/org/freedesktop/secrets";
const NONE: &str = "/";
/// One exchange, from the connection to the last answer.
const WITHIN: Duration = Duration::from_secs(30);
/// KWallet writes its file five seconds after the last change, and answers from memory until
/// then. Nothing tells which keyring answers. A change by any program starts the five seconds
/// again: this covers a wallet that nothing else changes meanwhile.
const SETTLES: Duration = Duration::from_secs(6);
/// The session, parameters that a plain session leaves empty, the key and its type.
type Held<Bytes> = (OwnedObjectPath, Bytes, Bytes, String);

pub struct System;
impl Keyring for System {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        let entry = entry.to_owned();
        exchange(connection::Builder::session(), WITHIN, async move |s| s.get(&entry).await)
    }
    fn set(&self, entry: &str, key: &[u8; 32]) -> Result<(), Error> {
        let (entry, key) = (entry.to_owned(), crate::secret(key));
        exchange(connection::Builder::session(), WITHIN, async move |s| s.set(&entry, &key).await)
    }
    fn remove(&self, entry: &str) -> Result<(), Error> {
        let entry = entry.to_owned();
        exchange(connection::Builder::session(), WITHIN, async move |s| s.remove(&entry).await)
    }
    fn settles(&self) -> Duration {
        SETTLES
    }
}
/// Connect and run this, on a thread of its own: `zbus` puts a bound on a call, and none on
/// the connection. When the time is over the thread is left behind, until the bus answers or
/// closes.
fn exchange<T: Send + 'static>(
    bus: connection::Builder<'static>,
    within: Duration,
    run: impl AsyncFnOnce(Session) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let (tell, told) = mpsc::channel();
    thread::Builder::new().name("agora-vault".into()).spawn(move || {
        let answer = zbus::block_on(async {
            let bus = bus.method_timeout(within).build().await;
            run(Session::open(bus.map_err(|_| Error::KeyringAbsent)?).await?).await
        });
        // Nobody listens once the time is over.
        _ = tell.send(answer);
    })?;
    told.recv_timeout(within).unwrap_or_else(|e| {
        Err(Error::KeyringRefused(match e {
            RecvTimeoutError::Timeout => "TimedOut".into(),
            RecvTimeoutError::Disconnected => "the exchange stopped".into(),
        }))
    })
}

struct Session {
    bus: Connection,
    path: OwnedObjectPath,
}
impl Session {
    async fn open(bus: Connection) -> Result<Self, Error> {
        let answer =
            call(&bus, SERVICE, "Service", "OpenSession", &("plain", Variant::from(""))).await?;
        let (_, path): (OwnedVariant, OwnedObjectPath) = body(&answer)?;
        Ok(Self { bus, path })
    }
    /// The items that hold this key: the open ones, then the locked ones. The entry is
    /// random, so several of them come from a copy of a keyring.
    async fn search(
        &self,
        entry: &str,
    ) -> Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>), Error> {
        let sought = &(attributes(entry),);
        body(&call(&self.bus, SERVICE, "Service", "SearchItems", sought).await?)
    }
    /// Some keyrings open without a question.
    async fn unlock(&self, path: &OwnedObjectPath) -> Result<(), Error> {
        let answer = call(&self.bus, SERVICE, "Service", "Unlock", &(vec![path],)).await?;
        let (unlocked, _): (Vec<OwnedObjectPath>, OwnedObjectPath) = body(&answer)?;
        if unlocked.contains(path) { Ok(()) } else { Err(Error::KeyringLocked) }
    }
    async fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        let (mut open, locked) = self.search(entry).await?;
        // One open item is enough. A locked copy next to it may never open.
        if open.is_empty() {
            let any = !locked.is_empty();
            for item in locked {
                match self.unlock(&item).await {
                    Ok(()) => open.push(item),
                    Err(Error::KeyringLocked) => {}
                    Err(e) => return Err(e),
                }
            }
            if any && open.is_empty() {
                return Err(Error::KeyringLocked);
            }
        }
        let mut key = None;
        for item in open {
            let found = self.secret(&item).await?;
            if key.as_ref().is_some_and(|key| *key != found) {
                return Err(Error::KeyringRefused("several keys for one vault".into()));
            }
            key = Some(found);
        }
        Ok(key)
    }
    async fn secret(&self, item: &OwnedObjectPath) -> Result<Zeroizing<Vec<u8>>, Error> {
        let answer = call(&self.bus, item.as_str(), "Item", "GetSecret", &(&self.path,)).await?;
        let body = answer.body();
        // Borrowed: a `Vec` would grow byte after byte, and leave parts of the key behind.
        let (held,): (Held<&[u8]>,) = body.deserialize().map_err(refusal)?;
        Ok(Zeroizing::new(held.2.to_vec()))
    }
    async fn set(&self, entry: &str, key: &[u8; 32]) -> Result<(), Error> {
        let answer = call(&self.bus, SERVICE, "Service", "ReadAlias", &("default",)).await?;
        let (keyring,): (OwnedObjectPath,) = body(&answer)?;
        if keyring.as_str() == NONE {
            return Err(Error::KeyringAbsent);
        }
        self.unlock(&keyring).await?;
        // The person who tidies the keyring has to tell this key from an old one.
        let label = format!("Agora vault {entry:.8}");
        let about = HashMap::from([
            ("org.freedesktop.Secret.Item.Label", Variant::from(label.as_str())),
            ("org.freedesktop.Secret.Item.Attributes", Dict::from(attributes(entry)).into()),
        ]);
        let held = (&self.path, &[0u8; 0][..], &key[..], "application/octet-stream");
        let args = &(about, held, true);
        let answer = call(&self.bus, keyring.as_str(), "Collection", "CreateItem", args).await?;
        let (item, _): (OwnedObjectPath, OwnedObjectPath) = body(&answer)?;
        if item.as_str() == NONE { Err(Error::KeyringAsks) } else { Ok(()) }
    }
    async fn remove(&self, entry: &str) -> Result<(), Error> {
        let (mut items, locked) = self.search(entry).await?;
        for item in locked {
            self.unlock(&item).await?;
            items.push(item);
        }
        // To remove one of several would say that the key is gone when it is not.
        if items.len() > 1 {
            return Err(Error::KeyringRefused("several keys for one vault".into()));
        }
        let Some(item) = items.pop() else { return Ok(()) };
        let answer = call(&self.bus, item.as_str(), "Item", "Delete", &()).await?;
        let (prompt,): (OwnedObjectPath,) = body(&answer)?;
        if prompt.as_str() == NONE { Ok(()) } else { Err(Error::KeyringAsks) }
    }
}
fn attributes(entry: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", "agora-vault"), ("vault", entry)])
}
async fn call<B>(
    bus: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    args: &B,
) -> Result<Message, Error>
where
    B: serde::Serialize + zbus::DynamicType,
{
    let interface = format!("org.freedesktop.Secret.{interface}");
    let to = Some("org.freedesktop.secrets");
    bus.call_method(to, path, Some(interface.as_str()), method, args).await.map_err(refusal)
}
fn body<T>(answer: &Message) -> Result<T, Error>
where
    T: for<'a> zbus::wire::DynamicDeserialize<'a>,
{
    answer.body().deserialize().map_err(refusal)
}
/// Keeps the name of an error and drops its text, which the other side wrote.
fn refusal(e: zbus::Error) -> Error {
    use fdo::Error as Fdo;
    let name = match e {
        zbus::Error::MethodError(name, ..) => name.to_string(),
        zbus::Error::FDO(e) => match *e {
            Fdo::ServiceUnknown(_)
            | Fdo::NameHasNoOwner(_)
            | Fdo::SpawnExecFailed(_)
            | Fdo::SpawnForkFailed(_)
            | Fdo::SpawnChildExited(_)
            | Fdo::SpawnChildSignaled(_)
            | Fdo::SpawnFailed(_)
            | Fdo::SpawnServiceNotFound(_) => return Error::KeyringAbsent,
            e => e.name().to_string(),
        },
        zbus::Error::InputOutput(e) => format!("{:?}", e.kind()),
        _ => "an answer out of the protocol".into(),
    };
    match name.as_str() {
        "org.freedesktop.Secret.Error.IsLocked" => Error::KeyringLocked,
        _ => Error::KeyringRefused(name),
    }
}

#[cfg(test)]
#[path = "linux_tests.rs"]
mod tests;
