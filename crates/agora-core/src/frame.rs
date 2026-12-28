//! The signed entries of a channel's log, and what a note is bound to.

use std::fmt;

use agora_contract::{
    frame::{self, Envelope, Frame, Header, Point},
    ids::{DeviceId, LogId},
    relay::{Append, Entry},
};
use openmls_traits::{crypto::OpenMlsCrypto, types::CryptoError};

use crate::keys::{self, Key, Seed};

/// A device about to sign an entry of a log, with the key that does.
#[derive(Clone, Copy, Debug)]
pub struct Author<'a> {
    pub device: &'a DeviceId,
    pub key: &'a Seed,
}

/// Why a frame is not taken.
#[derive(Debug, PartialEq)]
pub enum Error {
    /// The envelope names a different device from the author.
    Device,
    /// The frame breaks a rule of `agora.frame/0`, for this reason.
    Frame(frame::Rejected),
    /// The signature does not hold under the key of the author.
    Signature,
    /// The provider did not sign.
    Signing(CryptoError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device => f.write_str("the envelope names another device"),
            Self::Frame(why) => write!(f, "the frame counts for nothing: {}", why.as_str()),
            Self::Signature => f.write_str("the signature of the frame does not hold"),
            Self::Signing(why) => write!(f, "the provider did not sign: {why:?}"),
        }
    }
}

impl std::error::Error for Error {}

impl Author<'_> {
    fn check(&self, envelope: Envelope<'_>) -> Result<(), Error> {
        if self.device != envelope.device {
            return Err(Error::Device);
        }
        Ok(())
    }

    /// What a note is bound to: the authenticated data of its MLS message, which
    /// MLS signs with the note. A relay can thus neither move the note to
    /// another log, nor give it to another device, nor change what it cites.
    pub fn bind(&self, envelope: Envelope<'_>, directory: Point) -> Result<Vec<u8>, Error> {
        self.check(envelope)?;
        Ok(envelope.note(directory))
    }

    /// Signs a change, a welcome, a revocation, a checkpoint or a request to
    /// come in, and answers the entry to post.
    ///
    /// ML-DSA draws randomness to sign, so two signatures of one frame differ.
    /// An entry is signed once: a retry posts the same `Append`.
    pub fn sign<P: OpenMlsCrypto>(
        &self,
        p: &P,
        envelope: Envelope<'_>,
        header: &Header,
        content: Vec<u8>,
    ) -> Result<Append, Error> {
        self.check(envelope)?;
        let draft = envelope.draft(header, content).map_err(Error::Frame)?;
        let signature = self.key.sign(p, draft.to_sign()).map_err(Error::Signing)?;
        draft.seal(&signature).map_err(Error::Frame)
    }
}

/// Takes a frame apart, once its signature holds under the key of its author.
/// That key is the one the directory gives to the device of the entry, at the
/// position the frame cites.
pub fn open<'a, P: OpenMlsCrypto>(
    p: &P,
    log: &LogId,
    entry: &'a Entry,
    key: &Key,
) -> Result<Frame<'a>, Error> {
    let frame = Frame::read(log, entry).map_err(Error::Frame)?;
    if keys::holds(p, key.as_bytes(), &frame.signed, frame.signature) {
        Ok(frame)
    } else {
        Err(Error::Signature)
    }
}

/// Reads what a note was bound to. `data` is the authenticated data of its MLS
/// message, which counts once MLS has checked the message.
pub fn bound(log: &LogId, entry: &Entry, data: &[u8]) -> Result<Header, Error> {
    frame::read_note(log, entry, data).map_err(Error::Frame)
}
