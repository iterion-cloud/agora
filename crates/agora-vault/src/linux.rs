//! The Secret Service of the desktop, over the session bus of D-Bus.
//!
//! It runs no prompt: a keyring that wants one answers `KeyringLocked`. The key crosses the
//! bus as it is. The only other session the service knows encrypts with a 1024-bit
//! Diffie-Hellman, and whoever can watch this bus can also ask the service for the key.
use super::Keyring;
use crate::Error;
use std::{collections::HashMap, time::Duration};
use zbus::{
    Connection, DBusError, Dict, Message, OwnedObjectPath, OwnedVariant, Variant, connection, fdo,
};
use zeroize::Zeroizing;

const SERVICE: &str = "/org/freedesktop/secrets";
const NONE: &str = "/";
/// The session, parameters that a plain session leaves empty, the key and its type.
type Held = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

pub struct System;
impl Keyring for System {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        zbus::block_on(async { session().await?.get(entry).await })
    }
    fn set(&self, entry: &str, key: &[u8; 32]) -> Result<(), Error> {
        zbus::block_on(async { session().await?.set(entry, key).await })
    }
    fn remove(&self, entry: &str) -> Result<(), Error> {
        zbus::block_on(async { session().await?.remove(entry).await })
    }
}
async fn session() -> Result<Session, Error> {
    let bus = connection::Builder::session().method_timeout(Duration::from_secs(30));
    Session::open(bus.build().await.map_err(|_| Error::KeyringAbsent)?).await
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
    /// The unlocked item that holds this key.
    async fn find(&self, entry: &str) -> Result<Option<OwnedObjectPath>, Error> {
        let sought = &(attributes(entry),);
        let answer = call(&self.bus, SERVICE, "Service", "SearchItems", sought).await?;
        let (mut found, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = body(&answer)?;
        for item in locked {
            self.unlock(&item).await?;
            found.push(item);
        }
        // The entry is random. Two of them are the work of another program.
        if found.len() > 1 {
            return Err(Error::KeyringRefused("several keys for one vault".into()));
        }
        Ok(found.pop())
    }
    /// Some keyrings open without a question.
    async fn unlock(&self, path: &OwnedObjectPath) -> Result<(), Error> {
        let answer = call(&self.bus, SERVICE, "Service", "Unlock", &(vec![path],)).await?;
        let (unlocked, _): (Vec<OwnedObjectPath>, OwnedObjectPath) = body(&answer)?;
        if unlocked.contains(path) { Ok(()) } else { Err(Error::KeyringLocked) }
    }
    async fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        let Some(item) = self.find(entry).await? else { return Ok(None) };
        let answer = call(&self.bus, item.as_str(), "Item", "GetSecret", &(&self.path,)).await?;
        let (held,): (Held,) = body(&answer)?;
        Ok(Some(Zeroizing::new(held.2)))
    }
    async fn set(&self, entry: &str, key: &[u8; 32]) -> Result<(), Error> {
        let answer = call(&self.bus, SERVICE, "Service", "ReadAlias", &("default",)).await?;
        let (keyring,): (OwnedObjectPath,) = body(&answer)?;
        if keyring.as_str() == NONE {
            return Err(Error::KeyringAbsent);
        }
        self.unlock(&keyring).await?;
        let about = HashMap::from([
            ("org.freedesktop.Secret.Item.Label", Variant::from("Agora vault")),
            ("org.freedesktop.Secret.Item.Attributes", Dict::from(attributes(entry)).into()),
        ]);
        let held = (&self.path, &[0u8; 0][..], &key[..], "application/octet-stream");
        let args = &(about, held, true);
        let answer = call(&self.bus, keyring.as_str(), "Collection", "CreateItem", args).await?;
        let (item, _): (OwnedObjectPath, OwnedObjectPath) = body(&answer)?;
        if item.as_str() == NONE { Err(Error::KeyringLocked) } else { Ok(()) }
    }
    async fn remove(&self, entry: &str) -> Result<(), Error> {
        let Some(item) = self.find(entry).await? else { return Ok(()) };
        let answer = call(&self.bus, item.as_str(), "Item", "Delete", &()).await?;
        let (prompt,): (OwnedObjectPath,) = body(&answer)?;
        if prompt.as_str() == NONE { Ok(()) } else { Err(Error::KeyringLocked) }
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
