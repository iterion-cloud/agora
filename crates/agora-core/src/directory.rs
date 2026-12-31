//! The directory as one client has read it, and the lines it signs.

use std::fmt;

use agora_contract::{
    directory::{self, Checkpoint, Device, Directory, Line, Person, Statement, Target},
    frame::Point,
    ids::{AgentId, DeviceId, Digest, EntryNumber, LogId, Number, Payload, PersonId},
    relay::{Append, Chain, Entry, Kind, Position},
};
use openmls_traits::{crypto::OpenMlsCrypto, random::OpenMlsRand, types::CryptoError};

use crate::{
    Source, ids,
    keys::{self, Code, Key, Machine, Organisation, PersonDevice},
};

/// The directory as one client has read it.
///
/// It keeps what a client needs and could not get again once the log is gone:
/// the digest of the log at every number, since a frame cites one; the directory
/// itself, to answer about a device at a number; and the lines that counted, to
/// post them again after a restore.
#[derive(Clone, Debug)]
pub struct Ledger {
    organisation: Digest,
    log: LogId,
    chain: Chain,
    /// The digest of the log at each number, from 0.
    seen: Vec<Digest>,
    directory: Directory,
    /// The lines that counted in this log, as they came.
    earlier: Vec<Payload>,
}

/// Who signs a line, and with which key.
#[derive(Clone, Copy, Debug)]
pub enum By<'a> {
    Organisation(&'a Organisation),
    /// The code a person wrote down. It serves once.
    Code(&'a Code),
    /// A person's device, with its key `authority`.
    Device(&'a PersonDevice),
}

impl By<'_> {
    /// As the line names it.
    fn named(&self) -> directory::Signer {
        match self {
            Self::Organisation(_) => directory::Signer::Organisation,
            Self::Code(_) => directory::Signer::Recovery,
            Self::Device(device) => directory::Signer::Device(device.id.clone()),
        }
    }

    fn sign(&self, p: &impl OpenMlsCrypto, signed: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let seed = match self {
            Self::Organisation(pair) => &pair.0.seed,
            Self::Code(code) => &code.0.seed,
            Self::Device(device) => &device.authority.seed,
        };
        seed.sign(p, signed)
    }
}

/// Where a point of the directory stands for a ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sight {
    /// This is the directory it read, as far as that.
    There,
    /// Not read that far. A verdict waits: the client reads on.
    Ahead,
    /// Another directory was read, or is shown. Both digests are kept.
    Another { mine: Digest },
}

/// Why an entry of the directory is not taken, or a line not signed.
#[derive(Debug, PartialEq)]
pub enum Error {
    /// The entry does not carry the number that comes next.
    Hole,
    /// The entry cites itself or a later number.
    Position,
    /// The line counts for nothing, for this reason.
    Line(directory::Rejected),
    /// The provider did not sign.
    Signing(CryptoError),
    /// Those given do not sign the line, or not in the order it names them.
    Signers,
    /// No request could be drawn for the entry.
    Drawn(ids::Drawn),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Position => f.write_str("the directory entry does not cite an earlier position"),
            Self::Hole => f.write_str("the entry is not the next one of the directory"),
            Self::Line(why) => write!(f, "the line counts for nothing: {}", why.as_str()),
            Self::Signing(why) => write!(f, "the provider did not sign: {why:?}"),
            Self::Signers => f.write_str("those given do not sign the line as it names them"),
            Self::Drawn(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Error {}

impl Ledger {
    /// The directory of the organisation whose key has this fingerprint, in
    /// this log of the relay. The fingerprint comes from a person, never from
    /// the relay.
    pub fn new(organisation: Digest, log: LogId) -> Self {
        let start = Chain::start(&log).position();
        Self {
            organisation,
            log: log.clone(),
            chain: Chain::resume(start),
            seen: vec![start.digest],
            directory: Directory::new(organisation, log),
            earlier: Vec::new(),
        }
    }

    pub fn log(&self) -> &LogId {
        &self.log
    }

    pub fn organisation(&self) -> &Digest {
        &self.organisation
    }

    /// How far this ledger has read.
    pub fn position(&self) -> Position {
        let last = self.seen.len() - 1;
        let number = Number::try_from(last as u64).expect("fewer entries than a number holds");
        Position { number, digest: self.seen[last] }
    }

    /// Whether anyone can be let in on the word of this directory.
    pub fn settled(&self) -> bool {
        self.directory.settled()
    }

    /// Whether the lines of an earlier directory are being posted again.
    pub fn restoring(&self) -> bool {
        self.directory.restoring()
    }

    /// The digest after so many lines, to compare with a directory read before.
    pub fn digest_after(&self, lines: Number) -> Option<Digest> {
        self.directory.digest_after(lines)
    }

    /// How many lines counted after the first, and their digest.
    pub fn checkpoint(&self) -> Checkpoint {
        self.directory.checkpoint()
    }

    /// The lines that counted in this log, in their order. A restore posts them
    /// again, byte for byte.
    pub fn earlier(&self) -> &[Payload] {
        &self.earlier
    }

    /// Whether this ledger read the directory that a frame cites: the number is
    /// one of the directory's log, and the digest the one of that log there.
    pub fn sight(&self, point: Point) -> Sight {
        match self.seen.get(point.number.get() as usize) {
            Some(mine) if *mine == point.digest => Sight::There,
            Some(mine) => Sight::Another { mine: *mine },
            None => Sight::Ahead,
        }
    }

    /// A device as the directory had it at this number: enrolled, and not
    /// revoked yet.
    pub fn device(&self, id: &DeviceId, at: EntryNumber) -> Option<&Device> {
        self.directory.device(id, at)
    }

    /// A device that the directory had enrolled at this number, revoked or not.
    pub fn enrolled(&self, id: &DeviceId, at: EntryNumber) -> Option<&Device> {
        self.directory.enrolled(id, at)
    }

    /// A device that came in the directory, revoked since or not.
    pub fn known(&self, id: &DeviceId) -> Option<&Device> {
        let last = EntryNumber::try_from(self.position().number.get()).ok()?;
        self.directory.enrolled(id, last)
    }

    /// The line that revoked this device, among those read so far.
    pub fn revoked(&self, id: &DeviceId) -> Option<EntryNumber> {
        let last = EntryNumber::try_from(self.position().number.get()).ok()?;
        self.directory.enrolled(id, last)?.revoked
    }

    /// The key that signs the entries of this device at this number of the
    /// directory. None when the device is unknown there, or revoked.
    pub fn key(&self, id: &DeviceId, at: EntryNumber) -> Option<&[u8]> {
        self.directory.device(id, at).map(|device| device.key.as_slice())
    }

    pub fn person(&self, id: &PersonId) -> Option<&Person> {
        self.directory.person(id)
    }

    /// The devices of a person and the machines of their agents, revoked or not.
    pub fn devices(&self, of: &PersonId) -> impl Iterator<Item = (&DeviceId, &Device)> {
        self.directory.devices(of)
    }

    /// The devices that stopped counting with this line of the directory.
    pub fn revoked_by(&self, line: EntryNumber) -> impl Iterator<Item = &DeviceId> {
        self.directory.revoked_by(line)
    }

    /// Takes the next entry of the directory's log, with its signatures
    /// checked. A line that counts for nothing moves the position all the
    /// same, and says why.
    pub fn read(&mut self, entry: &Entry, p: &impl OpenMlsCrypto) -> Result<Statement, Error> {
        self.chain.read(entry).map_err(|_| Error::Hole)?;
        self.seen.push(self.chain.position().digest);
        if entry.cites.number.get() >= entry.number.get() {
            return Err(Error::Position);
        }
        let read = self
            .directory
            .read(entry, |key, signed, signature| keys::holds(p, key, signed, signature));
        match read {
            Ok(statement) => {
                if !statement.of_one_log() {
                    self.earlier.push(entry.payload.clone());
                }
                Ok(statement)
            }
            Err(why) => Err(Error::Line(why)),
        }
    }

    /// Signs a line for this directory with the keys given, and answers the
    /// entry to post. The line counts as this ledger stands, or nothing is
    /// answered: the reader's own reason comes back instead.
    ///
    /// `keys` are the public keys that travel beside the line, in the order of
    /// `docs/directory.md`. `poster` is the device whose token posts it. Any
    /// may. Between the lines of an earlier directory, only those that name this log are signed:
    /// a new one would change every digest after it. `again` posts the earlier ones.
    pub fn post<P: Source>(
        &self,
        p: &P,
        poster: &DeviceId,
        line: &Line,
        keys: &[&Key],
        by: &[By<'_>],
    ) -> Result<Append, Error> {
        let named: Vec<directory::Signer> = by.iter().map(By::named).collect();
        if line.by != named {
            return Err(Error::Signers);
        }
        if self.restoring() && !line.statement.of_one_log() {
            return Err(Error::Line(directory::Rejected::Early));
        }
        let bytes = line.write();
        let signed = Line::to_sign(&self.organisation, &bytes);
        let signatures: Vec<Vec<u8>> = by
            .iter()
            .map(|by| by.sign(p, &signed))
            .collect::<Result<_, _>>()
            .map_err(Error::Signing)?;
        let request = ids::request(p).map_err(Error::Drawn)?;
        let attached: Vec<&[u8]> = keys.iter().map(|key| key.as_bytes()).collect();
        let signatures: Vec<&[u8]> = signatures.iter().map(Vec::as_slice).collect();
        let append = Append {
            request,
            kind: Kind::Statement,
            cites: self.position(),
            payload: Line::seal(&bytes, &attached, &signatures),
        };
        let next = self.position().number.get() + 1;
        let number = EntryNumber::try_from(next).map_err(|_| Error::Hole)?;
        let entry = Entry {
            number,
            time: Number::default(),
            device: poster.clone(),
            request: append.request.clone(),
            kind: Kind::Statement,
            cites: append.cites,
            payload: append.payload.clone(),
        };
        self.clone().read(&entry, p).map(|_| append)
    }

    /// The first line that counts. `restorers` is empty, unless the relay was
    /// restored: then it names the devices that post the lines of the earlier
    /// directory, and the last of them does.
    pub fn start<P: Source>(
        &self,
        p: &P,
        poster: &DeviceId,
        organisation: &Organisation,
        restorers: Vec<DeviceId>,
    ) -> Result<Append, Error> {
        let line = Line {
            statement: Statement::Organisation {
                key: organisation.0.key.fingerprint(),
                log: self.log.clone(),
                restorers,
            },
            by: vec![directory::Signer::Organisation],
        };
        let keys = [&organisation.0.key];
        self.post(p, poster, &line, &keys, &[By::Organisation(organisation)])
    }

    /// A person joins, with their first device and their recovery code.
    pub fn enrol<P: Source>(
        &self,
        p: &P,
        poster: &DeviceId,
        organisation: &Organisation,
        person: &PersonId,
        own: &PersonDevice,
        code: &Code,
    ) -> Result<Append, Error> {
        let line = Line {
            statement: Statement::Person {
                person: person.clone(),
                own: own.own(),
                recovery: code.0.key.fingerprint(),
            },
            by: vec![directory::Signer::Organisation],
        };
        let keys = [&own.key.key, &own.authority.key];
        self.post(p, poster, &line, &keys, &[By::Organisation(organisation)])
    }

    /// One more device of a person, let in by one of their devices that stands
    /// apart, so `level` is `separate`. With a code, the line replaces the
    /// recovery code.
    pub fn add_device<P: Source>(
        &self,
        p: &P,
        poster: &DeviceId,
        by: &PersonDevice,
        person: &PersonId,
        own: &PersonDevice,
        code: Option<&Code>,
    ) -> Result<Append, Error> {
        let line = Line {
            statement: Statement::Device {
                person: person.clone(),
                own: own.own(),
                recovery: code.map(|code| code.0.key.fingerprint()),
            },
            by: vec![directory::Signer::Device(by.id.clone())],
        };
        let keys = [&own.key.key, &own.authority.key];
        self.post(p, poster, &line, &keys, &[By::Device(by)])
    }

    /// One more device of a person, let in by their recovery code. The code
    /// serves once: the line names the next one.
    pub fn recover<P: Source>(
        &self,
        p: &P,
        poster: &DeviceId,
        person: &PersonId,
        own: &PersonDevice,
        code: &Code,
        next: &Code,
    ) -> Result<Append, Error> {
        let line = Line {
            statement: Statement::Device {
                person: person.clone(),
                own: own.own(),
                recovery: Some(next.0.key.fingerprint()),
            },
            by: vec![directory::Signer::Recovery],
        };
        // The key of the code comes after the others: nobody has seen it.
        let keys = [&own.key.key, &own.authority.key, &code.0.key];
        self.post(p, poster, &line, &keys, &[By::Code(code)])
    }

    /// One more device of a person, let in by two other people. Both were in
    /// the directory before the person, or the line counts for nothing.
    pub fn vouch<P: Source>(
        &self,
        p: &P,
        poster: &DeviceId,
        person: &PersonId,
        own: &PersonDevice,
        [one, two]: [&PersonDevice; 2],
        next: &Code,
    ) -> Result<Append, Error> {
        let line = Line {
            statement: Statement::Device {
                person: person.clone(),
                own: own.own(),
                recovery: Some(next.0.key.fingerprint()),
            },
            by: vec![
                directory::Signer::Device(one.id.clone()),
                directory::Signer::Device(two.id.clone()),
            ],
        };
        let keys = [&own.key.key, &own.authority.key];
        self.post(p, poster, &line, &keys, &[By::Device(one), By::Device(two)])
    }

    /// A machine where an agent of a person runs, let in by one of their
    /// devices. An agent may run on several machines: one line each.
    pub fn add_machine<P: Source>(
        &self,
        p: &P,
        poster: &DeviceId,
        by: &PersonDevice,
        person: &PersonId,
        agent: &AgentId,
        machine: &Machine,
    ) -> Result<Append, Error> {
        let line = Line {
            statement: Statement::Agent {
                agent: agent.clone(),
                person: person.clone(),
                device: machine.id.clone(),
                key: machine.key.key.fingerprint(),
            },
            by: vec![directory::Signer::Device(by.id.clone())],
        };
        let keys = [&machine.key.key];
        self.post(p, poster, &line, &keys, &[By::Device(by)])
    }

    /// Takes a person, an agent or a device out, for good. The organisation may
    /// take out anyone; a person's device, what belongs to that person.
    pub fn revoke<P: Source>(
        &self,
        p: &P,
        poster: &DeviceId,
        by: By<'_>,
        target: Target,
    ) -> Result<Append, Error> {
        let line = Line { statement: Statement::Revocation(target), by: vec![by.named()] };
        self.post(p, poster, &line, &[], &[by])
    }

    /// The checkpoint that closes a restore, for the organisation to sign. It
    /// counts only when every line that counted before is back. From then on,
    /// people can be let in again.
    pub fn close<P: Source>(
        &self,
        p: &P,
        poster: &DeviceId,
        organisation: &Organisation,
    ) -> Result<Append, Error> {
        let line = Line {
            statement: Statement::Checkpoint { log: self.log.clone(), read: self.checkpoint() },
            by: vec![directory::Signer::Organisation],
        };
        self.post(p, poster, &line, &[], &[By::Organisation(organisation)])
    }

    /// A line of an earlier directory, as it was, to post again in a restored
    /// one. Its signatures hold as they did: they name no log.
    pub fn again<P: OpenMlsRand>(&self, p: &P, line: &Payload) -> Result<Append, Error> {
        let request = ids::request(p).map_err(Error::Drawn)?;
        Ok(Append { request, kind: Kind::Statement, cites: self.position(), payload: line.clone() })
    }

    /// A line that counts for nothing. Its request is drawn at random, and each digest goes by all
    /// that came before: once it is there, no line that someone prepared in advance can have the
    /// digest that they foretold.
    pub fn blank<P: OpenMlsRand>(&self, p: &P) -> Result<Append, Error> {
        // Too short for a list of fields, in any version of the format.
        self.again(p, &vec![0].try_into().expect("one byte is a payload"))
    }
}
