//! The two lines that people send each other: `agora-invite:…` and `agora-request:…`. They
//! hold no secret, and they carry a check, since they are pasted by hand.

use crate::{
    settings::Address,
    signs::{self, blank},
};
use agora_awslc::AwsLc;
use agora_contract::{
    Fields,
    ids::{AccountId, Digest, LogId, PersonId},
    relay,
};
use openmls_traits::{crypto::OpenMlsCrypto, types::HashType};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fmt;

const INVITE: &str = "agora-invite:";
const REQUEST: &str = "agora-request:";
/// The first sign after the name.
const VERSION: char = '0';
const CHECK_BYTES: usize = 5;

/// What a newcomer needs to find the relay and to know the organisation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    pub relay: Address,
    /// The fingerprint of the key of the organisation.
    pub organisation: Digest,
    /// The log of the directory.
    pub directory: LogId,
    /// Of the person who invites: they alone read what the newcomer deposits.
    pub account: AccountId,
    /// The person who invites, as the directory names them: the owner of the agent, for a machine.
    pub person: PersonId,
}

/// Where a newcomer left their public keys, and what these are.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub log: LogId,
    pub deposit: Digest,
}

/// Why a text is not the line that is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Misread {
    /// There is no line of Agora in it.
    Absent,
    /// An invitation, where the answer to one goes.
    Invitation,
    /// The answer to an invitation, where an invitation goes.
    Request,
    /// Two places begin like the line that is awaited, and differ.
    Several,
    /// Another version of Agora wrote it.
    Version,
    /// A part is missing, was changed, or was added.
    Damaged,
}

impl fmt::Display for Misread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Absent => "there is no Agora line in this text",
            Self::Invitation => "this is an invitation, not the answer to one",
            Self::Request => "this is the answer to an invitation, not an invitation",
            Self::Several => "there are several Agora lines here: paste only the one you expect",
            Self::Version => "this line comes from another version of Agora",
            Self::Damaged => "this line is incomplete or was changed: copy all of it again",
        })
    }
}

impl std::error::Error for Misread {}

impl Misread {
    /// The same words, in French.
    pub fn french(&self) -> &'static str {
        match self {
            Self::Absent => "il n'y a pas de ligne Agora dans ce texte",
            Self::Invitation => "ceci est une invitation, pas la réponse à une invitation",
            Self::Request => "ceci est la réponse à une invitation, pas une invitation",
            Self::Several => {
                "il y a plusieurs lignes Agora ici : ne colle que celle que tu attends"
            }
            Self::Version => "cette ligne vient d'une autre version d'Agora",
            Self::Damaged => {
                "cette ligne est incomplète ou a été modifiée : copie-la de nouveau en entier"
            }
        }
    }
}

impl Invitation {
    pub fn write(&self) -> String {
        write(INVITE, self)
    }
    pub fn read(text: &str) -> Result<Self, Misread> {
        read(INVITE, text)
    }
}

impl Request {
    pub fn write(&self) -> String {
        write(REQUEST, self)
    }
    pub fn read(text: &str) -> Result<Self, Misread> {
        read(REQUEST, text)
    }
}

pub(crate) fn sha384(bytes: &[u8]) -> [u8; 48] {
    let digest = AwsLc.hash(HashType::Sha2_384, bytes).expect("AWS-LC has SHA-384");
    digest.try_into().expect("48 bytes")
}

fn check(name: &str, body: &[u8]) -> [u8; CHECK_BYTES] {
    let signed = Fields::new("agora.line/0").bytes(name.as_bytes()).bytes(body).done();
    *sha384(&signed).first_chunk().expect("a digest is longer")
}

/// In small letters: nothing in them is a mark for a messenger, and a double click takes much.
fn write(name: &str, line: &impl Serialize) -> String {
    let mut bytes = serde_json::to_vec(line).expect("a line is JSON");
    bytes.extend(check(name, &bytes));
    let signs: String = signs::write(&bytes).collect();
    format!("{name}{VERSION}{}", signs.to_lowercase())
}

fn read<T: DeserializeOwned + Serialize>(name: &str, text: &str) -> Result<T, Misread> {
    let text: String = text.chars().filter(|c| !blank(*c)).collect();
    let text = text.to_ascii_lowercase();
    // A sentence may hold the name too, and a quote or a bracket stand around the line. No line
    // has this word in its signs.
    let places = text.split(name).skip(1).filter_map(|after| after.split("agora").next());
    let mut places: Vec<_> =
        places.map(|place| place.trim_end_matches(|c: char| !c.is_alphanumeric())).collect();
    // A line of any version begins with its number.
    let numbered = |place: &&str| place.starts_with(|c: char| c.is_ascii_digit());
    if places.iter().any(numbered) {
        places.retain(numbered);
        places.dedup();
        // Good or not, one of them may come from someone else, and nobody tells which one is meant.
        if places.len() > 1 {
            return Err(Misread::Several);
        }
    }
    match places.first() {
        Some(place) => one(name, place),
        None if text.contains(INVITE) => Err(Misread::Invitation),
        None if text.contains(REQUEST) => Err(Misread::Request),
        None => Err(Misread::Absent),
    }
}

/// What follows the name of a line.
fn one<T: DeserializeOwned + Serialize>(name: &str, line: &str) -> Result<T, Misread> {
    let mut signs = line.chars();
    match signs.next() {
        Some(VERSION) => (),
        Some(other) if other.is_ascii_alphanumeric() => return Err(Misread::Version),
        _ => return Err(Misread::Damaged),
    }
    let signs = signs.as_str();
    let mut bytes = vec![0; signs.len() * 5 / 8 + 1];
    let count = signs::read(signs, &mut bytes).map_err(|_| Misread::Damaged)?;
    let filling = bytes.split_off(count * 5 / 8);
    let body = bytes.len().checked_sub(CHECK_BYTES).ok_or(Misread::Damaged)?;
    let (body, sum) = bytes.split_at(body);
    if check(name, body) != sum || filling.iter().any(|byte| *byte != 0) {
        return Err(Misread::Damaged);
    }
    relay::read(body).map_err(|_| Misread::Version)
}
