//! The relay: an append-only numbered log. It never judges a group change.

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha384};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::PathBuf,
};

pub type Id = String;

/// A position in the log: how far the author had read, and what it read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Head {
    pub seq: u64,
    #[serde(with = "serde_bytes_vec")]
    pub digest: Vec<u8>,
}

mod serde_bytes_vec {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(v)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E>(self, v: &[u8]) -> Result<Vec<u8>, E> {
                Ok(v.to_vec())
            }
            fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Vec<u8>, E> {
                Ok(v)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<Vec<u8>, A::Error> {
                let mut out = Vec::new();
                while let Some(b) = a.next_element()? {
                    out.push(b);
                }
                Ok(out)
            }
        }
        let _ = Vec::<u8>::deserialize::<D>;
        d.deserialize_byte_buf(V)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Body {
    /// An MLS commit.
    Commit(#[serde(with = "serde_bytes_vec")] Vec<u8>),
    /// An MLS application message.
    App(#[serde(with = "serde_bytes_vec")] Vec<u8>),
    /// Published only once the commit that adds `to` has won its epoch. One
    /// entry for all of them: it holds the whole tree.
    Welcome {
        to: Vec<Id>,
        at: Head,
        #[serde(with = "serde_bytes_vec")]
        bytes: Vec<u8>,
    },
    /// Readable without any group key, so that newcomers see it too.
    Revoke(Id),
    /// "This is the log I have read", signed outside the group.
    Checkpoint,
}

/// What a client sends. `sig` covers everything else, except for `App`, which
/// MLS already signs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub uid: String,
    pub author: Id,
    pub cited: Head,
    pub body: Body,
    #[serde(with = "serde_bytes_vec")]
    pub sig: Vec<u8>,
}

impl Draft {
    pub fn to_sign(&self) -> Vec<u8> {
        cbor(&("agora proof draft", &self.uid, &self.author, &self.cited, &self.body))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    pub time: u64,
    pub draft: Draft,
}

impl Entry {
    pub fn chain(&self, previous: &[u8]) -> Vec<u8> {
        let mut h = Sha384::new();
        h.update(previous);
        h.update(cbor(self));
        h.finalize().to_vec()
    }
}

pub fn cbor<T: Serialize>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(v, &mut out).expect("in-memory CBOR");
    out
}

pub fn uncbor<T: serde::de::DeserializeOwned>(b: &[u8]) -> Option<T> {
    ciborium::from_reader(b).ok()
}

/// The note was encrypted before its author had read the latest commit.
#[derive(Debug, PartialEq, Eq)]
pub struct Stale;

pub trait Relay {
    fn append(&mut self, draft: Draft) -> Result<u64, Stale>;
    fn since(&self, seq: u64) -> Vec<Entry>;
}

#[derive(Clone, Debug)]
pub struct MemRelay {
    pub log: Vec<Entry>,
    /// Refuse a note whose author has not read the last commit in the log.
    pub refuse_stale: bool,
    pub now: u64,
}

impl MemRelay {
    pub fn new() -> Self {
        Self { log: Vec::new(), refuse_stale: true, now: unix_now() }
    }
}

impl Default for MemRelay {
    fn default() -> Self {
        Self::new()
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after 1970")
        .as_secs()
}

fn admit(log: &[Entry], draft: &Draft, refuse_stale: bool) -> Result<Option<u64>, Stale> {
    if let Some(e) = log.iter().find(|e| e.draft.uid == draft.uid && e.draft.author == draft.author)
    {
        return Ok(Some(e.seq));
    }
    let last_commit = log
        .iter()
        .rev()
        .find(|e| matches!(e.draft.body, Body::Commit(_)))
        .map_or(0, |e| e.seq);
    if refuse_stale
        && !crate::client::without("stale")
        && matches!(draft.body, Body::App(_))
        && draft.cited.seq < last_commit
    {
        return Err(Stale);
    }
    Ok(None)
}

impl Relay for MemRelay {
    fn append(&mut self, draft: Draft) -> Result<u64, Stale> {
        if let Some(seq) = admit(&self.log, &draft, self.refuse_stale)? {
            return Ok(seq);
        }
        let seq = self.log.len() as u64 + 1;
        self.log.push(Entry { seq, time: self.now, draft });
        Ok(seq)
    }
    fn since(&self, seq: u64) -> Vec<Entry> {
        self.log.iter().filter(|e| e.seq > seq).cloned().collect()
    }
}

/// The same relay on a file, so that it survives the death of a client process.
pub struct FileRelay {
    path: PathBuf,
    mem: MemRelay,
}

impl FileRelay {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut mem = MemRelay::new();
        if let Ok(f) = File::open(&path) {
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                // A torn last line is an append that never happened.
                if let Ok(e) = serde_json::from_str(&line) {
                    mem.log.push(e);
                }
            }
        }
        Self { path, mem }
    }
    pub fn log(&self) -> &[Entry] {
        &self.mem.log
    }
}

impl Relay for FileRelay {
    fn append(&mut self, draft: Draft) -> Result<u64, Stale> {
        let before = self.mem.log.len();
        let seq = self.mem.append(draft)?;
        if self.mem.log.len() > before {
            let mut line = serde_json::to_vec(self.mem.log.last().expect("just pushed")).unwrap();
            line.push(b'\n');
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .expect("relay file");
            f.write_all(&line).expect("relay write");
        }
        Ok(seq)
    }
    fn since(&self, seq: u64) -> Vec<Entry> {
        self.mem.since(seq)
    }
}
