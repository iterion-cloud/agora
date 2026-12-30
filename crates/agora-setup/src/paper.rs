//! A private key on paper: 14 groups of 4 signs.

use crate::signs::{self, Foreign, GROUP};
use agora_awslc::AwsLc;
use agora_contract::Fields;
use agora_core::keys::{SEED_BYTES, Seed};
use openmls_traits::{crypto::OpenMlsCrypto, types::HashType};
use std::fmt;
use zeroize::Zeroizing;

const SIGNS: usize = 56;
const CHECK_BYTES: usize = 3;
/// They fill the 56 signs to the last bit.
const BYTES: usize = SEED_BYTES + CHECK_BYTES;

/// Which key a code holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The key of the organisation: it lets people in.
    Organisation,
    /// The recovery code of one person.
    Recovery,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Organisation => "organisation",
            Self::Recovery => "recovery",
        }
    }
    fn other(self) -> Self {
        match self {
            Self::Organisation => Self::Recovery,
            Self::Recovery => Self::Organisation,
        }
    }
    /// The start of the SHA-384 of the kind and the seed.
    fn check(self, seed: &[u8]) -> [u8; CHECK_BYTES] {
        let head = Fields::new("agora.code/0").bytes(self.as_str().as_bytes()).done();
        // Sized at once: a vector that grows leaves a copy of the seed behind.
        let mut signed = Zeroizing::new(Vec::with_capacity(head.len() + 8 + SEED_BYTES));
        signed.extend_from_slice(&head);
        signed.extend_from_slice(&(SEED_BYTES as u64).to_be_bytes());
        signed.extend_from_slice(seed);
        let digest = AwsLc.hash(HashType::Sha2_384, &signed).expect("AWS-LC has SHA-384");
        digest[..CHECK_BYTES].try_into().expect("a digest is longer")
    }
}

/// Why a text is not the code that is asked for. It never repeats a sign of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// The first sign that no code has is in this group, counted from 1.
    Sign { group: usize },
    /// The 56 signs are there, and something else follows them.
    After,
    /// It has this many signs, and a code has 56.
    Length(usize),
    /// A good code, of this other kind.
    Other(Kind),
    /// One sign at least is not the right one, or two are swapped.
    Check,
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sign { group } => write!(f, "group {group} has a sign that no code has"),
            Self::After => f.write_str("something follows the code: leave the code alone"),
            Self::Length(count) => write!(f, "a code has {SIGNS} signs, and this one has {count}"),
            Self::Other(Kind::Organisation) => {
                f.write_str("this is the code of the organisation, not your recovery code")
            }
            Self::Other(Kind::Recovery) => {
                f.write_str("this is a recovery code, not the code of the organisation")
            }
            Self::Check => f.write_str("a sign is wrong: compare each group with your paper"),
        }
    }
}

impl std::error::Error for Unread {}

impl Unread {
    /// The same words, in French.
    pub fn french(&self) -> String {
        match self {
            Self::Sign { group } => {
                format!("le groupe {group} contient un signe qu'aucun code n'utilise")
            }
            Self::After => "il y a autre chose après le code : ne laisse que le code".into(),
            Self::Length(count) => format!("un code a {SIGNS} signes, celui-ci en a {count}"),
            Self::Other(Kind::Organisation) => {
                "ceci est le code de l'organisation, pas ton code de secours".into()
            }
            Self::Other(Kind::Recovery) => {
                "ceci est un code de secours, pas le code de l'organisation".into()
            }
            Self::Check => "un signe est faux : compare chaque groupe avec ta feuille".into(),
        }
    }
}

/// The code of a seed, as a person writes it down.
pub fn write(kind: Kind, seed: &Seed) -> Zeroizing<String> {
    let mut bytes = Zeroizing::new([0; BYTES]);
    bytes[..SEED_BYTES].copy_from_slice(seed.as_bytes());
    bytes[SEED_BYTES..].copy_from_slice(&kind.check(seed.as_bytes()));
    let mut text = Zeroizing::new(String::with_capacity(SIGNS + SIGNS / GROUP - 1));
    signs::groups(&bytes[..], &mut text);
    text
}

/// The seed of a code of this kind, as a person typed or pasted it. The caller erases `text`.
pub fn read(kind: Kind, text: &str) -> Result<Seed, Unread> {
    let mut bytes = Zeroizing::new([0; BYTES]);
    // The quotes or the full stop around the code.
    let text = text.trim_matches(|c: char| !c.is_alphanumeric());
    let count = signs::read(text, &mut bytes[..]).map_err(|Foreign(before)| match before {
        SIGNS.. => Unread::After,
        _ => Unread::Sign { group: before / GROUP + 1 },
    })?;
    if count != SIGNS {
        return Err(Unread::Length(count));
    }
    let (seed, check) = bytes.split_at(SEED_BYTES);
    if kind.check(seed) == check {
        Ok(Seed::from_bytes(seed).expect("a seed has this length"))
    } else if kind.other().check(seed) == check {
        Err(Unread::Other(kind.other()))
    } else {
        Err(Unread::Check)
    }
}
