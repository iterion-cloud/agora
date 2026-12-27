//! What a check works with: who is there, and requests whose answer must be the
//! one expected.

use crate::wire::{Request, Wire};
use agora_contract::{
    ids::{Digest, EntryNumber, LogId, Payload, RequestId},
    relay::{
        Append, Appended, Audience, Code, CreateLog, Kind, Log, Page, Position, Ready, Refusal,
        Relay, Slot, Wait, read,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::Mutex,
    thread::sleep,
    time::{Duration, Instant, SystemTime},
};

/// How often a refusal for the rate is waited out, for one request, and how often
/// a server that lags is asked again.
pub const PATIENCE: usize = 5;

/// The time during which the relay had one request in hand, up to its answer. One
/// that it refuses for the rate is sent again: neither that trip nor the time
/// before the next one is here, since no answer was due yet.
#[derive(Clone, Copy)]
pub struct Trip {
    left: Instant,
    came: Instant,
}

impl Trip {
    pub fn took(&self) -> Duration {
        self.came - self.left
    }

    /// The part of it that comes after this moment.
    pub fn after(&self, moment: Instant) -> Duration {
        self.came.saturating_duration_since(self.left.max(moment))
    }
}

thread_local! {
    static TRIPS: RefCell<Vec<Trip>> = const { RefCell::new(Vec::new()) };
}

/// Runs this, and gives the trips of the requests that it sent.
pub fn trips<T>(run: impl FnOnce() -> T) -> (T, Vec<Trip>) {
    let before = TRIPS.with_borrow(Vec::len);
    let result = run();
    (result, TRIPS.with_borrow(|all| all[before..].to_vec()))
}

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

impl Tokens {
    /// A text from the relay, without the tokens that it may repeat.
    pub fn hide(&self, text: &str) -> String {
        let Self { administrator, first, first_again, second, third, outsider, off } = self;
        let mut all = vec![administrator, first, first_again, second, third, outsider];
        all.extend(off);
        // One token can be the start of another.
        all.sort_by_key(|token| std::cmp::Reverse(token.len()));
        all.into_iter().fold(text.to_owned(), |text, token| text.replace(&token[..], "(a token)"))
    }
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
    /// The highest number that the relay gave in each log.
    given: Mutex<BTreeMap<LogId, u64>>,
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

/// The seconds that a `Retry-After` asks for: a number, or a date of HTTP.
fn delay(header: &str) -> Option<u64> {
    let now = || SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).ok();
    header.parse().ok().or_else(|| Some(date(header)?.saturating_sub(now()?.as_secs())))
}

/// The seconds since 1970 of a date like `Sun, 06 Nov 1994 08:49:37 GMT`.
fn date(text: &str) -> Option<u64> {
    let words: Vec<_> = text.split([' ', ':']).collect();
    let [_, day, month, year, hour, minute, second, "GMT"] = words[..] else { return None };
    let number = |s: &str| s.parse::<u64>().ok();
    let months = "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec";
    let month = months.split(' ').position(|m| m == month)? as u64;
    // Days since 1 March of year 0, so that a leap day ends its year.
    let (year, month) = if month < 2 {
        (number(year)?.checked_sub(1)?, month + 10)
    } else {
        (number(year)?, month - 2)
    };
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5;
    let days = (days + number(day)?).checked_sub(719_469)?;
    Some(days * 86_400 + number(hour)? * 3600 + number(minute)? * 60 + number(second)?)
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
        let mut bench = Self { wire, tokens, seats: BTreeMap::new(), given: Mutex::default() };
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
            let left = Instant::now();
            let answer = self.wire.send(r)?;
            let came = Instant::now();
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
                TRIPS.with_borrow_mut(|all| all.push(Trip { left, came }));
                return Ok(reply);
            };
            let delay = answer.retry_after.as_deref().and_then(delay);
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
        let appended: Appended = self.post(by, &entries(log), entry)?;
        let mut given = self.given.lock().expect("no check panics");
        let highest = given.entry(log.clone()).or_default();
        *highest = appended.number.get().max(*highest);
        Ok(appended)
    }

    /// Asks again for a moment while the answer is not `right`: a server may lag
    /// behind the one that took the entry. Gives the last answer.
    pub fn settled<T>(
        &self,
        ask: impl Fn() -> Result<T, String>,
        right: impl Fn(&T) -> bool,
    ) -> Result<T, String> {
        let mut answer = ask()?;
        for _ in 0..PATIENCE {
            if right(&answer) {
                break;
            }
            sleep(Duration::from_millis(200));
            answer = ask()?;
        }
        Ok(answer)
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

    /// A page that knows every entry the relay took.
    pub fn page(&self, by: Seat, log: &LogId, after: u64) -> Result<Page, String> {
        let given = self.given.lock().expect("no check panics").get(log).copied();
        let ask = || self.get(by, &format!("{}?after={after}", entries(log)));
        let page = self.settled(ask, |page: &Page| Some(page.last.get()) >= given)?;
        if Some(page.last.get()) < given {
            return Err(format!(
                "its last number stays {:?}, after {given:?} was given",
                page.last
            ));
        }
        Ok(page)
    }

    /// Waits like a client that knows every entry the relay took: an answer that
    /// does not count them all comes from a server that lags. One with nothing to
    /// say has to come at the end of the wait.
    pub fn wait(&self, by: Seat, wait: &Wait) -> Result<Ready, String> {
        let up_to_date = |ready: &Ready| {
            let given = self.given.lock().expect("no check panics");
            wait.after.iter().all(|(log, after)| {
                // A log that is not named still has the number that was asked about.
                let last = ready.logs.get(log).unwrap_or(after).get();
                ready.unavailable.contains(log) || given.get(log).is_none_or(|g| last >= *g)
            })
        };
        let least = self.seat(by).limits.wait_seconds.get() as f64 * 0.9;
        let ask = || {
            let (ready, trips) = trips(|| self.post::<Ready>(by, "/v0/wait", wait));
            let took = trips.last().map_or(0.0, |trip| trip.took().as_secs_f64());
            if ready == Ok(Ready::default()) && took < least {
                // A server about to stop does it too.
                return Err(format!(
                    "a wait ended after {took:.1} s with nothing to say, before {least:.1} s"
                ));
            }
            ready
        };
        self.settled(ask, up_to_date)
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

    /// Whether this account can read the log.
    pub fn reads(&self, by: Seat, log: &LogId) -> Result<bool, String> {
        let path = entries(log);
        match self.from(by, "GET", &path, None)? {
            Reply::Refused(Refusal { error_code: Code::UnknownLog, .. }) => Ok(false),
            reply => self.body::<Page>(reply, &format!("GET {path}")).map(|_| true),
        }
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

#[cfg(test)]
mod tests {
    use super::{date, delay};

    #[test]
    fn a_retry_after_is_a_number_or_a_date() {
        assert_eq!(date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(date("Tue, 29 Feb 2000 00:00:00 GMT"), Some(951_782_400));
        assert_eq!(date("Sat, 01 Jan 2028 00:00:01 GMT"), Some(1_830_297_601));
        assert_eq!(delay("7"), Some(7));
        assert_eq!(delay("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
        assert!(delay("Sat, 01 Jan 2200 00:00:00 GMT") > Some(1_000_000));
        for wrong in
            ["", "soon", "-1", "Sun, 06 Nov 1994 08:49:37", "Sun, 06 Nov 1994 08:49:37 CET"]
        {
            assert_eq!(delay(wrong), None, "{wrong}");
        }
    }
}
