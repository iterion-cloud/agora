//! `setup.json`: what a program has to know of its device before it opens the vault. It holds
//! no secret.

use agora_contract::{
    ids::{AccountId, DeviceId, Digest, LogId, Number},
    relay,
};
use nix::unistd::geteuid;
use serde::{Deserialize, Serialize, Serializer, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::{
    fmt,
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub const FORMAT: &str = "agora.setup/0";
const NAME: &str = "setup.json";
/// What was written before its name was given. Nothing reads it.
const NEXT: &str = "setup.next";
/// In place of the end of a token that has none.
const NEVER: &str = "never";
/// Far more than the settings take.
const MAX: u64 = 64 * 1024;

/// Where the relay is: `https://`, a server and a path. No name, no question, no slash at the
/// end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Address(String);

impl Address {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Address {
    type Error = &'static str;
    fn try_from(text: String) -> Result<Self, Self::Error> {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~/%:[]".contains(&b);
        let text = text.trim_end_matches('/');
        let rest = text.strip_prefix("https://").unwrap_or_default();
        if !rest.is_empty()
            && !rest.starts_with('/')
            && text.len() <= 256
            && rest.bytes().all(plain)
        {
            Ok(Self(text.to_owned()))
        } else {
            Err("expected `https://`, a server and a path, nothing more")
        }
    }
}

impl From<Address> for String {
    fn from(address: Address) -> Self {
        address.0
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How the vault of this device opens. The vault says it too, but nothing proves what it says
/// before it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    /// With the keyring of the system.
    Keyring,
    /// With a passphrase that the person types.
    Passphrase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Settings {
    pub relay: Address,
    /// The account that the token of this device belongs to.
    pub account: AccountId,
    pub device: DeviceId,
    /// The fingerprint of the key of the organisation, that a person gave.
    pub organisation: Digest,
    /// The log of the directory.
    pub directory: LogId,
    pub vault: Way,
    /// When the token ends, in seconds since 1970. Nothing when it never does.
    #[serde(serialize_with = "ends")]
    pub token_ends: Option<Number>,
}

/// Why the settings are not read, or not written.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Nothing was set up in this folder.
    Absent,
    /// Another account has it or can use it, or it is not a plain folder or file.
    Open(PathBuf),
    /// Not one JSON object as Agora reads them: the reason, and the line.
    Json(String),
    /// Another version of the file.
    Format(String),
    Missing(&'static str),
    /// This field does not hold what it should.
    Wrong(&'static str, String),
    Unknown(String),
    /// The folder belongs to a different device or organisation. Nothing else names its vault.
    Taken(DeviceId),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(why) => write!(f, "{NAME} cannot be read or written: {why}"),
            Self::Absent => write!(f, "there is no {NAME} here"),
            Self::Open(path) => {
                write!(
                    f,
                    "{} has to be yours alone: a folder in 0700, a file in 0600, and no link",
                    path.display()
                )
            }
            Self::Json(why) => write!(f, "{NAME} is not valid: {why}"),
            Self::Format(found) => write!(f, "{NAME} is written as {found:?}, not as {FORMAT:?}"),
            Self::Missing(name) => write!(f, "{NAME} lacks `{name}`"),
            Self::Wrong(name, why) => write!(f, "`{name}` of {NAME} is wrong: {why}"),
            Self::Unknown(name) => write!(f, "{NAME} has an unknown field: {name:?}"),
            Self::Taken(device) => {
                write!(f, "{NAME} belongs to another device or organisation (device {device})")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl Settings {
    pub fn read(folder: &Path) -> Result<Self, Error> {
        let absent = |e| match e {
            Error::Io(e) if e.kind() == ErrorKind::NotFound => Error::Absent,
            e => e,
        };
        let folder = &plain(folder);
        private(folder, Metadata::is_dir).map_err(absent)?;
        let path = folder.join(NAME);
        private(&path, Metadata::is_file).map_err(absent)?;
        let mut bytes = Vec::new();
        File::open(path)?.take(MAX).read_to_end(&mut bytes)?;
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let mut fields: Map<String, Value> =
            relay::read(bytes).map_err(|e| Error::Json(e.to_string()))?;
        let format: String = take(&mut fields, "format")?;
        if format != FORMAT {
            return Err(Error::Format(format));
        }
        let settings = Self {
            relay: take(&mut fields, "relay")?,
            account: take(&mut fields, "account")?,
            device: take(&mut fields, "device")?,
            organisation: take(&mut fields, "organisation")?,
            directory: take(&mut fields, "directory")?,
            vault: take(&mut fields, "vault")?,
            token_ends: match fields.get("token_ends") {
                Some(Value::String(never)) if never == NEVER => {
                    fields.remove("token_ends");
                    None
                }
                _ => Some(take(&mut fields, "token_ends")?),
            },
        };
        match fields.into_iter().next() {
            Some((name, _)) => Err(Error::Unknown(name)),
            None => Ok(settings),
        }
    }

    /// Puts the settings in this folder, which is made when it is not there. Whoever reads finds
    /// the old ones or the new ones, whole. One program writes at a time: the one that holds the
    /// vault. After an error of the disk, write again: the new ones may be in place and not last.
    ///
    /// Those of another device or organisation stay, and those that cannot be read.
    pub fn write(&self, folder: &Path) -> Result<(), Error> {
        let folder = &plain(folder);
        DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        match Self::read(folder) {
            Ok(there) if there.device != self.device || there.organisation != self.organisation => {
                return Err(Error::Taken(there.device));
            }
            Ok(_) | Err(Error::Absent) => (),
            Err(why) => return Err(why),
        }
        let place = File::open(folder)?;
        let mut fields = serde_json::to_value(self).map_err(|e| Error::Json(e.to_string()))?;
        fields["format"] = FORMAT.into();
        let text = serde_json::to_vec_pretty(&fields).map_err(|e| Error::Json(e.to_string()))?;
        let next = folder.join(NEXT);
        // An interrupted writing leaves one.
        match fs::remove_file(&next) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
        let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&next)?;
        file.write_all(&text)?;
        file.sync_all()?;
        fs::rename(next, folder.join(NAME))?;
        Ok(place.sync_all()?)
    }
}

fn ends<S: Serializer>(ends: &Option<Number>, s: S) -> Result<S::Ok, S::Error> {
    match ends {
        Some(ends) => ends.serialize(s),
        None => s.serialize_str(NEVER),
    }
}

fn take<T: DeserializeOwned + Serialize>(
    fields: &mut Map<String, Value>,
    name: &'static str,
) -> Result<T, Error> {
    let value = fields.remove(name).ok_or(Error::Missing(name))?;
    let wrong = |e: serde_json::Error| Error::Wrong(name, e.to_string());
    let read = T::deserialize(&value).map_err(wrong)?;
    if serde_json::to_value(&read).map_err(wrong)? == value {
        Ok(read)
    } else {
        Err(Error::Wrong(name, "another spelling".into()))
    }
}

/// Without a slash or a dot at the end, which would lead through a link.
fn plain(folder: &Path) -> PathBuf {
    folder.components().collect()
}

/// The rule of the folder of the daemon, for a folder and for a file.
fn private(path: &Path, plain: fn(&Metadata) -> bool) -> Result<(), Error> {
    let found = path.symlink_metadata()?;
    if plain(&found) && closed(&found, geteuid().as_raw()) {
        Ok(())
    } else {
        Err(Error::Open(path.to_owned()))
    }
}

fn closed(found: &Metadata, account: u32) -> bool {
    found.uid() == account && found.mode() & 0o077 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_another_account_has_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let file = tempfile::NamedTempFile::new_in(&folder).unwrap();
        let found = file.path().symlink_metadata().unwrap();
        assert!(closed(&found, geteuid().as_raw()));
        assert!(!closed(&found, geteuid().as_raw() + 1));
    }
}
