//! The two lines that people send each other: `agora-invite:…` and `agora-request:…`. They
//! hold no secret, and they carry a check, since they are pasted by hand.

use crate::{
    settings::Address,
    signs::{self, blank},
};
use agora_awslc::AwsLc;
use agora_contract::{
    Fields,
    ids::{AccountId, Digest, LogId},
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
    let after = |name| text.split_once(name).map(|(_, after)| after);
    let Some(line) = after(name) else {
        return Err(match (after(INVITE), after(REQUEST)) {
            (Some(_), _) => Misread::Invitation,
            (_, Some(_)) => Misread::Request,
            _ => Misread::Absent,
        });
    };
    let mut signs = line.chars();
    match signs.next() {
        Some(VERSION) => (),
        Some(other) if other.is_ascii_alphanumeric() => return Err(Misread::Version),
        _ => return Err(Misread::Damaged),
    }
    // The quote, the bracket or the full stop around the line.
    let signs = signs.as_str().trim_end_matches(|c: char| !c.is_alphanumeric());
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
