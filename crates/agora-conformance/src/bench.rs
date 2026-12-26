//! What a check works with: who is there, and requests whose answer must be the
//! one expected.

use crate::wire::{Request, Wire};
use agora_contract::{
    ids::{Digest, EntryNumber, LogId, Payload, RequestId},
    relay::{
        Append, Appended, Audience, Code, CreateLog, Kind, Log, Page, Position, Refusal, Relay,
        Slot, read,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, thread::sleep, time::Duration};

/// How often a refusal for the rate is waited out, for one request.
const PATIENCE: usize = 5;

/// The device tokens of an organisation made for one run, and of another one.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tokens {
    /// An administrator of the organisation.
    pub administrator: String,
    /// Two devices of one ordinary account.
    pub first: String,
    pub first_again: String,
    /// Two other ordinary accounts.
    pub second: String,
    pub third: String,
    /// An administrator of another organisation.
    pub outsider: String,
    /// Someone of an organisation where Agora is off.
    pub off: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seat {
    Administrator,
    First,
    FirstAgain,
    Second,
    Third,
    Outsider,
}

pub struct Bench<'a> {
    wire: &'a dyn Wire,
    tokens: &'a Tokens,
    seats: BTreeMap<Seat, Relay>,
}

/// 32 random hexadecimal digits.
pub(crate) fn random() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("the system gives random bytes");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A request whose identifier is new.
pub fn fresh() -> RequestId {
    RequestId::try_from(random()).expect("32 hexadecimal digits")
}

pub fn payload(bytes: usize) -> Payload {
    let text = random();
    Payload::try_from(text.bytes().cycle().take(bytes).collect::<Vec<_>>()).expect("not empty")
}

/// What to append, after having read up to this number.
pub fn entry(kind: Kind, read: u64) -> Append {
    let digest = Digest::try_from(random().repeat(3)).expect("96 hexadecimal digits");
    let cites = Position { number: read.try_into().expect("a number"), digest };
    Append { request: fresh(), kind, cites, payload: payload(16) }
}

pub fn same<T: PartialEq + std::fmt::Debug>(what: &str, got: T, want: T) -> Result<(), String> {
    if got == want { Ok(()) } else { Err(format!("{what}: got {got:?}, expected {want:?}")) }
}

fn json(body: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(body).expect("a request is JSON")
}

/// What came back, once its form was checked.
enum Reply {
    Body(Vec<u8>),
    Nothing,
    Refused(Refusal),
}

impl<'a> Bench<'a> {
    /// Asks the relay who holds each token.
    pub fn new(wire: &'a dyn Wire, tokens: &'a Tokens) -> Result<Self, String> {
        let mut bench = Self { wire, tokens, seats: BTreeMap::new() };
        for seat in [
            Seat::Administrator,
            Seat::First,
            Seat::FirstAgain,
            Seat::Second,
            Seat::Third,
            Seat::Outsider,
        ] {
            let relay = bench.get(seat, "/v0/relay").map_err(|e| format!("{seat:?}: {e}"))?;
            bench.seats.insert(seat, relay);
        }
        Ok(bench)
    }

    pub fn seat(&self, seat: Seat) -> &Relay {
        &self.seats[&seat]
    }

    pub fn off(&self) -> Option<&str> {
        self.tokens.off.as_deref()
    }

    pub fn token(&self, seat: Seat) -> &str {
        match seat {
            Seat::Administrator => &self.tokens.administrator,
            Seat::First => &self.tokens.first,
            Seat::FirstAgain => &self.tokens.first_again,
            Seat::Second => &self.tokens.second,
            Seat::Third => &self.tokens.third,
            Seat::Outsider => &self.tokens.outsider,
        }
    }

    /// Sends a request and checks what holds for every answer.
    fn send(&self, r: &Request) -> Result<Reply, String> {
        let fault = |what: String| format!("{} {}: {what}", r.method, r.path);
        let mut tries = 0;
        loop {
            let answer = self.wire.send(r)?;
            let reply = match answer.status {
                200 => Reply::Body(answer.body),
                204 if answer.body.is_empty() => Reply::Nothing,
                204 => return Err(fault("a 204 with a body".into())),
                status => {
                    let refusal: Refusal = read(&answer.body)
                        .map_err(|e| fault(format!("status {status}, and no refusal: {e}")))?;
                    let want = refusal.error_code.status();
                    if status != want {
                        let code = refusal.error_code;
                        return Err(fault(format!("{code:?} with status {status}, not {want}")));
                    }
                    Reply::Refused(refusal)
                }
            };
            let Reply::Refused(Refusal { error_code: Code::RateExceeded, .. }) = &reply else {
                return Ok(reply);
            };
            let delay = answer.retry_after.and_then(|s| s.parse().ok());
            let delay = delay.ok_or_else(|| fault("rate_exceeded without Retry-After".into()))?;
            tries += 1;
            if tries > PATIENCE {
                return Err(fault(format!("still too fast after {PATIENCE} waits")));
            }
            sleep(Duration::from_secs(delay));
        }
    }

    fn from(
        &self,
        seat: Seat,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<Reply, String> {
        let authorization = format!("Bearer {}", self.token(seat));
        self.send(&Request { method, path, authorization: Some(&authorization), body })
    }

    /// Expects an answer of this type.
    fn body<T: DeserializeOwned + Serialize>(&self, reply: Reply, what: &str) -> Result<T, String> {
        match reply {
            Reply::Body(body) => read(&body).map_err(|e| format!("{what}: {e}")),
            Reply::Nothing => Err(format!("{what}: got no answer")),
            Reply::Refused(r) => Err(format!("{what}: refused, {:?}: {}", r.error_code, r.error)),
        }
    }

    pub fn get<T: DeserializeOwned + Serialize>(
        &self,
        seat: Seat,
        path: &str,
    ) -> Result<T, String> {
        self.body(self.from(seat, "GET", path, None)?, &format!("GET {path}"))
    }

    pub fn post<T: DeserializeOwned + Serialize>(
        &self,
        seat: Seat,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, String> {
        self.body(self.from(seat, "POST", path, Some(&json(body)))?, &format!("POST {path}"))
    }

    /// Expects the request to be done, with nothing to answer.
    pub fn done(
        &self,
        seat: Seat,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(), String> {
        match self.from(seat, method, path, body)? {
            Reply::Nothing => Ok(()),
            Reply::Body(_) => Err(format!("{method} {path}: got a body, expected a 204")),
            Reply::Refused(r) => Err(format!("{method} {path}: refused, {:?}", r.error_code)),
        }
    }

    /// Expects this refusal.
    pub fn refused(
        &self,
        seat: Seat,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        code: Code,
    ) -> Result<Refusal, String> {
        let authorization = format!("Bearer {}", self.token(seat));
        self.refuses(&Request { method, path, authorization: Some(&authorization), body }, code)
    }

    pub fn refuses(&self, r: &Request, code: Code) -> Result<Refusal, String> {
        match self.send(r)? {
            Reply::Refused(refusal) if refusal.error_code == code => Ok(refusal),
            Reply::Refused(other) => {
                Err(format!("{} {}: {:?}, expected {code:?}", r.method, r.path, other.error_code))
            }
            _ => Err(format!("{} {}: accepted, expected {code:?}", r.method, r.path)),
        }
    }

    // What most checks begin with.

    pub fn log(&self, by: Seat, audience: Audience) -> Result<LogId, String> {
        let new = CreateLog { request: fresh(), audience };
        self.post::<Log>(by, "/v0/logs", &new).map(|log| log.log)
    }

    pub fn append(&self, by: Seat, log: &LogId, entry: &Append) -> Result<Appended, String> {
        self.post(by, &entries(log), entry)
    }

    pub fn append_refused(
        &self,
        by: Seat,
        log: &LogId,
        entry: &Append,
        code: Code,
    ) -> Result<Refusal, String> {
        self.refused(by, "POST", &entries(log), Some(&json(entry)), code)
    }

    /// Appends entries of these kinds, each citing number 0.
    pub fn fill(&self, by: Seat, log: &LogId, kinds: &[Kind]) -> Result<(), String> {
        kinds.iter().try_for_each(|kind| self.append(by, log, &entry(*kind, 0)).map(drop))
    }

    pub fn page(&self, by: Seat, log: &LogId, after: u64) -> Result<Page, String> {
        self.get(by, &format!("{}?after={after}", entries(log)))
    }

    /// Every entry of a log that nothing emptied.
    pub fn whole(
        &self,
        by: Seat,
        log: &LogId,
    ) -> Result<Vec<agora_contract::relay::Entry>, String> {
        let mut out = vec![];
        loop {
            let page = self.page(by, log, out.len() as u64)?;
            let before = out.len();
            for slot in page.entries {
                match slot {
                    Slot::Entry(e) => out.push(e),
                    Slot::Emptied(n) => return Err(format!("entry {n:?} is already emptied")),
                }
            }
            if out.len() as u64 >= page.last.get() || out.len() == before {
                return Ok(out);
            }
        }
    }

    pub fn grant(&self, by: Seat, log: &LogId, to: Seat, role: &str) -> Result<(), String> {
        self.done(by, "PUT", &self.place(log, to), Some(&role_of(role)))
    }

    pub fn grant_refused(
        &self,
        by: Seat,
        log: &LogId,
        to: Seat,
        role: &str,
        code: Code,
    ) -> Result<(), String> {
        self.refused(by, "PUT", &self.place(log, to), Some(&role_of(role)), code).map(drop)
    }

    pub fn remove(&self, by: Seat, log: &LogId, who: Seat) -> Result<(), String> {
        self.done(by, "DELETE", &self.place(log, who), None)
    }

    /// The place of an account on the list of a log.
    pub fn place(&self, log: &LogId, who: Seat) -> String {
        format!("/v0/logs/{log}/access/{}", self.seat(who).account)
    }

    pub fn unreadable(&self, by: Seat, log: &LogId) -> Result<(), String> {
        self.refused(by, "GET", &entries(log), None, Code::UnknownLog).map(drop)
    }
}

pub fn entries(log: &LogId) -> String {
    format!("/v0/logs/{log}/entries")
}

pub fn role_of(role: &str) -> Vec<u8> {
    format!(r#"{{"role":"{role}"}}"#).into_bytes()
}

pub fn numbers(from: u64, to: u64) -> Vec<EntryNumber> {
    (from..=to).map(|n| EntryNumber::try_from(n).expect("from 1")).collect()
}
