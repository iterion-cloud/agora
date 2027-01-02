//! Every check, by the name that the report gives it.

use crate::{
    bench::{
        Bench, PATIENCE, Seat, Tokens, Trip, entries, entry, fresh, numbers, payload, role_of,
        same, trips,
    },
    wire::{Request, Wire},
};
use Seat::{Administrator, First, FirstAgain, Outsider, Second, Third};
use agora_contract::{
    ids::{AccountId, EntryNumber, LogId, Number, Payload},
    relay::{
        Access, Append, Appended, Audience, Code, CreateLog, Cursor, Entry, FORMAT, KeyPackage,
        Kind, Log, Logs, PAGE_BYTES, Page, Progress, Publish, ROUTES, Ready, Role, Slot, Stock,
        Take, Taken, Versions, Wait,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

/// What a check found wrong.
pub type Outcome = Result<(), String>;

#[derive(Clone, Copy)]
pub struct Check {
    pub name: &'static str,
    pub run: fn(&Bench) -> Outcome,
}

/// What this program cannot see from outside, or in the time of a run.
pub const NOT_CHECKED: [&str; 9] = [
    "that an entry is emptied after its retention, and what a retry gets then",
    "what a retry gets on another server after a lost reply",
    "that a list or wait fails as a whole when one backing store cannot answer",
    "the ceilings on rate, on volume and on the waits of a device",
    "what happens to a wait when the server stops",
    "that nothing accepted is lost when the server is killed",
    "that a token of another kind, expired or revoked, is refused",
    "that an account which leaves the organisation and comes back is on no list",
    "that a body which never comes whole is malformed",
];

/// How many of the last ones run alone: what the others do could end the wait that
/// one looks at, or change the list that the other compares.
const ALONE: usize = 2;

pub const CHECKS: [Check; 31] = [
    Check { name: "versions: the relay speaks agora.relay/0", run: versions },
    Check { name: "tokens: every route wants one that the relay knows", run: tokens },
    Check { name: "tokens: they say the account, the device and the organisation", run: seats },
    Check { name: "routes: what the page does not name is malformed", run: elsewhere },
    Check { name: "organisation: nothing works where Agora is off", run: off },
    Check { name: "logs: the same request creates one log", run: create },
    Check { name: "logs: each account lists what it can read", run: list },
    Check { name: "logs: closed for good, and still readable", run: close },
    Check { name: "logs: one that an account cannot read looks like none", run: hidden },
    Check { name: "append: numbers start at 1 and have no gap", run: append },
    Check { name: "append: a retry gets its first number", run: retry },
    Check { name: "append: the same request with another content is refused", run: reused },
    Check { name: "append: a note that a change overtook is refused", run: stale },
    Check { name: "append: the relay judges nothing else", run: judges_nothing },
    Check { name: "append: any bytes, from one up, come back the same", run: any_bytes },
    Check { name: "append: the ceiling on an entry is exact", run: ceiling },
    Check { name: "append: many at once each get a number of their own", run: at_once },
    Check { name: "read: pages follow each other to the last number", run: pages },
    Check { name: "read: a number that is not one is malformed", run: positions },
    Check { name: "wait: it ends empty when nothing comes", run: wait_ends },
    Check { name: "access: anyone on the list adds a member, and no more", run: members },
    Check { name: "access: an administrator removes, and takes effect at once", run: removal },
    Check { name: "access: a log open to the organisation, and who is shut out", run: shut_out },
    Check { name: "directory: open to the organisation, without a list or an end", run: directory },
    Check { name: "key packages: each once, then the last resort", run: packages },
    Check { name: "key packages: 64 at once, and each counts once", run: published_again },
    Check { name: "key packages: the ceiling on a request is exact", run: packages_ceiling },
    Check { name: "key packages: none after they expire", run: expiry },
    Check { name: "key packages: none left, and no such device", run: no_package },
    Check {
        name: "bodies: what the contract refuses is malformed, and changes nothing",
        run: bodies,
    },
    Check { name: "wait: it answers when another number is there", run: wait_answers },
];

/// Runs every check, several at a time. The report comes in their order, and
/// shows no token, even when the relay repeats one.
pub fn run(wire: &dyn Wire, tokens: &Tokens) -> Result<Vec<(&'static str, Outcome)>, String> {
    let bench = Bench::new(wire, tokens).map_err(|why| tokens.hide(&why))?;
    let (others, alone) = CHECKS.split_at(CHECKS.len() - ALONE);
    let next = Mutex::new(others.iter().enumerate());
    let results = Mutex::new(BTreeMap::new());
    let work = || {
        loop {
            // The lock ends with this line, before the check runs.
            let taken = next.lock().expect("no check panics").next();
            let Some((i, check)) = taken else { break };
            let result = (check.run)(&bench);
            results.lock().expect("no check panics").insert(i, (check.name, result));
        }
    };
    thread::scope(|s| (0..8).for_each(|_| _ = s.spawn(work)));
    let mut results: Vec<_> =
        results.into_inner().expect("no check panics").into_values().collect();
    results.extend(alone.iter().map(|check| (check.name, (check.run)(&bench))));
    let shown = |(name, result): (_, Outcome)| (name, result.map_err(|why| tokens.hide(&why)));
    Ok(results.into_iter().map(shown).collect())
}

fn versions(b: &Bench) -> Outcome {
    let versions: Versions = b.get(First, "/versions")?;
    let spoken = versions.relay.iter().any(|v| v == FORMAT);
    if spoken { Ok(()) } else { Err(format!("it speaks {:?}", versions.relay)) }
}

/// The path of a route, about something that does not exist.
fn somewhere(path: &str) -> String {
    path.replace("{log}", &"0".repeat(32)).replace("{account}", "nobody")
}

fn tokens(b: &Bench) -> Outcome {
    let token = b.token(First);
    let wrong = [
        None,
        Some(format!("Bearer {token}x")),
        Some(format!("Bearer iag_{}", fresh())),
        Some(format!("Basic {token}")),
        Some("Bearer ".into()),
    ];
    for route in ROUTES {
        let path = somewhere(route.path);
        for authorization in &wrong {
            let authorization = authorization.as_deref();
            let body = route.request.map(|_| &b"{}"[..]);
            let request = Request { method: route.method, path: &path, authorization, body };
            b.refuses(&request, Code::TokenRefused)?;
        }
    }
    Ok(())
}

fn seats(b: &Bench) -> Outcome {
    let accounts: BTreeSet<_> = [Administrator, First, Second, Third, Outsider]
        .map(|s| &b.seat(s).account)
        .into_iter()
        .collect();
    let devices: BTreeSet<_> = [Administrator, First, FirstAgain, Second, Third, Outsider]
        .map(|s| &b.seat(s).device)
        .into_iter()
        .collect();
    same("accounts of the tokens", accounts.len(), 5)?;
    same("devices of the tokens", devices.len(), 6)?;
    let (first, again) = (b.seat(First), b.seat(FirstAgain));
    same("the account of the second device", &again.account, &first.account)?;
    same("the directory of a colleague", &b.seat(Second).directory, &first.directory)?;
    if b.seat(Outsider).directory == first.directory {
        return Err("two organisations have the same directory".into());
    }
    if first.limits.entry_bytes.get() == 0 || first.limits.wait_seconds.get() == 0 {
        return Err(format!("limits that allow nothing: {:?}", first.limits));
    }
    Ok(())
}

fn elsewhere(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    for (method, path) in [
        ("GET", "/v0".to_owned()),
        ("GET", "/v0/nothing".to_owned()),
        ("GET", format!("/v0/logs/{log}")),
        ("GET", format!("{}/1", entries(&log))),
        ("POST", "/versions".to_owned()),
        ("DELETE", "/v0/relay".to_owned()),
        ("PUT", entries(&log)),
        ("GET", "/v0/wait".to_owned()),
    ] {
        let refused = b.refused(First, method, &path, None, Code::Malformed);
        refused.map_err(|e| format!("{method} {}: {e}", path.replace(log.as_str(), "{log}")))?;
    }
    Ok(())
}

fn off(b: &Bench) -> Outcome {
    let Some(token) = b.off() else { return Ok(()) };
    let authorization = format!("Bearer {token}");
    for route in ROUTES.iter().filter(|r| r.path != "/versions") {
        let path = somewhere(route.path);
        let body = route.request.map(|_| &b"{}"[..]);
        let authorization = Some(&authorization[..]);
        let request = Request { method: route.method, path: &path, authorization, body };
        b.refuses(&request, Code::NotEnabled)?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Vector {
    name: String,
    #[serde(rename = "type")]
    of: String,
    document: Option<Value>,
    text: Option<String>,
    base64: Option<String>,
    verdict: String,
}

impl Vector {
    fn bytes(self) -> Vec<u8> {
        match (self.document, self.text, self.base64) {
            (Some(document), ..) => document.to_string().into_bytes(),
            (_, Some(text), _) => text.into_bytes(),
            (.., base64) => {
                STANDARD.decode(base64.unwrap_or_default()).expect("a vector is base64")
            }
        }
    }
}

fn bodies(b: &Bench) -> Outcome {
    let vectors = include_str!("../../agora-contract/vectors/relay.json");
    let vectors: Vec<Vector> = serde_json::from_str(vectors).expect("the vectors are JSON");
    let log = b.log(First, Audience::Organisation)?;
    let place = b.place(&log, Second);
    let routes = BTreeMap::from([
        ("CreateLog", ("POST", "/v0/logs".to_owned())),
        ("Append", ("POST", entries(&log))),
        ("Wait", ("POST", "/v0/wait".to_owned())),
        ("Grant", ("PUT", place)),
        ("Publish", ("POST", "/v0/key-packages".to_owned())),
        ("Take", ("POST", "/v0/key-packages/take".to_owned())),
    ]);
    let logs = || -> Result<BTreeSet<LogId>, String> {
        let logs: Logs = b.get(FirstAgain, "/v0/logs")?;
        Ok(logs.logs.into_iter().map(|l| l.log).collect())
    };
    let before = logs()?;
    for vector in vectors.into_iter().filter(|v| v.verdict == "malformed") {
        let Some((method, path)) = routes.get(&vector.of[..]) else { continue };
        let name = vector.name.clone();
        let refused = b.refused(FirstAgain, method, path, Some(&vector.bytes()), Code::Malformed);
        refused.map_err(|e| format!("{name}: {e}"))?;
    }
    for (method, path) in routes.values() {
        b.refused(FirstAgain, method, path, Some(b""), Code::Malformed)?;
    }
    same("entries appended", b.whole(First, &log)?.len(), 0)?;
    let access: Access = b.get(First, &format!("/v0/logs/{log}/access"))?;
    same("places on the list", access.accounts.len(), 1)?;
    let stock: Stock = b.get(FirstAgain, "/v0/key-packages")?;
    same("packages published", stock, Stock { available: 0u8.into(), last_resort: false })?;
    same("the logs", logs()?, before)
}

fn create(b: &Bench) -> Outcome {
    let new = CreateLog { request: fresh(), audience: Audience::Members };
    let log: Log = b.post(First, "/v0/logs", &new)?;
    let want =
        Log { log: log.log.clone(), audience: new.audience, last: 0u8.into(), closed: false };
    same("a new log", &log, &want)?;
    b.fill(First, &log.log, &[Kind::Note])?;
    let want = Log { last: 1u8.into(), ..want };
    let again = b.settled(|| b.post::<Log>(First, "/v0/logs", &new), |log| *log == want)?;
    same("the same request", again, want)?;
    let other = CreateLog { audience: Audience::Organisation, ..new.clone() };
    let other = serde_json::to_vec(&other).expect("a request is JSON");
    b.refused(First, "POST", "/v0/logs", Some(&other), Code::RequestReused)?;
    let elsewhere: Log = b.post(FirstAgain, "/v0/logs", &new)?;
    if elsewhere.log == log.log {
        return Err("two devices that chose the same request got one log".into());
    }
    let access: Access = b.get(First, &format!("/v0/logs/{}/access", log.log))?;
    let places: Vec<_> = access.accounts.iter().map(|p| (&p.account, p.role)).collect();
    same("who is on the list", places, vec![(&b.seat(First).account, Role::Administrator)])?;
    b.grant(First, &log.log, Second, "administrator")?;
    b.remove(First, &log.log, First)?;
    let new = serde_json::to_vec(&new).expect("a request is JSON");
    b.refused(First, "POST", "/v0/logs", Some(&new), Code::UnknownLog).map(drop)
}

fn list(b: &Bench) -> Outcome {
    let (members, open) = (b.log(First, Audience::Members)?, b.log(First, Audience::Organisation)?);
    b.fill(First, &members, &[Kind::Note, Kind::Note])?;
    let sees = |who: Seat, path: &str, log: &LogId| -> Result<Option<Log>, String> {
        let logs: Logs = b.get(who, path)?;
        Ok(logs.logs.into_iter().find(|l| l.log == *log))
    };
    let want =
        Log { log: members.clone(), audience: Audience::Members, last: 2u8.into(), closed: false };
    let want = Some(want);
    let seen = b.settled(|| sees(FirstAgain, "/v0/logs", &members), |log| *log == want)?;
    same("the log of its members", &seen, &want)?;
    same("the same, for a colleague", sees(Second, "/v0/logs", &members)?, None)?;
    same("the same, for an administrator", sees(Administrator, "/v0/logs", &members)?, None)?;
    for who in [First, Administrator] {
        same("the directory", sees(who, "/v0/logs", &b.seat(who).directory)?, None)?;
    }
    let open_ = sees(Second, "/v0/logs", &open)?.map(|l| l.audience);
    same("an open log, for a colleague", open_, Some(Audience::Organisation))?;
    let all = "/v0/logs?all=true";
    let seen = b.settled(|| sees(Administrator, all, &members), |log| *log == want)?;
    same("every log, for an administrator", &seen, &want)?;
    let directory = sees(Administrator, all, &b.seat(Administrator).directory)?;
    same("the directory, among every log", directory, None)?;
    b.unreadable(Administrator, &members)?;
    for log in [&members, &open] {
        same("a log, from another organisation", sees(Outsider, "/v0/logs", log)?, None)?;
        same("every log, from another organisation", sees(Outsider, all, log)?, None)?;
    }
    b.refused(First, "GET", all, None, Code::NotAllowed).map(drop)
}

fn close(b: &Bench) -> Outcome {
    let new = CreateLog { request: fresh(), audience: Audience::Members };
    let log = b.post::<Log>(First, "/v0/logs", &new)?.log;
    let path = format!("/v0/logs/{log}");
    let accepted = entry(Kind::Note, 0);
    let first = b.append(First, &log, &accepted)?;
    b.grant(First, &log, Second, "member")?;
    b.refused(Second, "DELETE", &path, None, Code::NotAllowed)?;
    b.done(First, "DELETE", &path, None)?;
    b.append_refused(First, &log, &entry(Kind::Note, 1), Code::LogClosed)?;
    // Neither closing it again nor the request that created it opens it.
    b.done(First, "DELETE", &path, None)?;
    let again: Log = b.post(First, "/v0/logs", &new)?;
    same("the request that created it", (again.log, again.closed), (log.clone(), true))?;
    b.unreadable(Third, &log)?;
    b.append_refused(Second, &log, &entry(Kind::Change, 1), Code::LogClosed)?;
    same("a retry after the end", b.append(First, &log, &accepted)?, first)?;
    same("entries of a closed log", b.whole(Second, &log)?.len(), 1)?;
    let wait = Wait { after: BTreeMap::from([(log.clone(), 0u8.into())]) };
    let ready = b.wait(Second, &wait)?;
    same("a wait on a closed log", ready.logs.get(&log), Some(&1u8.into()))?;
    let logs: Logs = b.get(First, "/v0/logs")?;
    let closed = logs.logs.iter().find(|l| l.log == log).map(|l| l.closed);
    same("closed, in the list", closed, Some(true))?;
    // An administrator of the organisation closes what it cannot read.
    let other = b.log(First, Audience::Members)?;
    b.done(Administrator, "DELETE", &format!("/v0/logs/{other}"), None)?;
    b.append_refused(First, &other, &entry(Kind::Note, 0), Code::LogClosed).map(drop)
}

fn hidden(b: &Bench) -> Outcome {
    let (members, open) = (b.log(First, Audience::Members)?, b.log(First, Audience::Organisation)?);
    b.fill(First, &members, &[Kind::Note])?;
    let absent = LogId::try_from(fresh().as_str()).expect("32 hexadecimal digits");
    let append = serde_json::to_vec(&entry(Kind::Note, 0)).expect("a request is JSON");
    for (who, log) in [(Second, &members), (Outsider, &members), (Outsider, &open)] {
        for (method, end, body) in [
            ("GET", "/entries", None),
            ("POST", "/entries", Some(&append)),
            ("GET", "/access", None),
            ("PUT", "/access/", Some(&role_of("member"))),
            ("DELETE", "/access/", None),
            ("DELETE", "", None),
        ] {
            let account = if end == "/access/" { b.seat(who).account.as_str() } else { "" };
            let refusal = |log: &LogId| {
                let path = format!("/v0/logs/{log}{end}{account}");
                let body = body.map(|b| &b[..]);
                let refusal = b.refused(who, method, &path, body, Code::UnknownLog)?;
                Ok::<_, String>(refusal.error.replace(log.as_str(), "…"))
            };
            same("what the refusal says", refusal(log)?, refusal(&absent)?)?;
        }
        let wait = Wait { after: BTreeMap::from([(log.clone(), 0u8.into())]) };
        let ready: Ready = b.post(who, "/v0/wait", &wait)?;
        same("a wait", ready, Ready { unavailable: vec![log.clone()], ..Ready::default() })?;
    }
    same("entries appended", b.whole(First, &members)?.len(), 1)
}

/// What the author sent, from what a reader gets.
fn sent(read: &Entry) -> Append {
    let Entry { request, kind, cites, payload, .. } = read.clone();
    Append { request, kind, cites, payload }
}

fn append(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    let kinds = [
        Kind::Note,
        Kind::Change,
        Kind::Welcome,
        Kind::Revocation,
        Kind::Checkpoint,
        Kind::Statement,
        Kind::Join,
        Kind::Note,
    ];
    let mut all = vec![];
    for (i, kind) in kinds.into_iter().enumerate() {
        let by = if i % 2 == 0 { First } else { FirstAgain };
        let entry = entry(kind, i as u64);
        let appended = b.append(by, &log, &entry)?;
        all.push((by, entry, appended));
    }
    let read = b.whole(First, &log)?;
    same("entries read", read.len(), all.len())?;
    for ((by, entry, appended), read) in all.into_iter().zip(&read) {
        same("the number given and the number read", appended.number, read.number)?;
        same("the time given and the time read", appended.time, Some(read.time))?;
        same("the device", &read.device, &b.seat(by).device)?;
        same("the content", sent(read), entry)?;
    }
    let given: Vec<_> = read.iter().map(|e| e.number).collect();
    same("the numbers", given, numbers(1, 8))
}

fn retry(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    let sent = entry(Kind::Note, 0);
    let first = b.append(First, &log, &sent)?;
    same("a retry", b.append(First, &log, &sent)?, first)?;
    let other = b.append(FirstAgain, &log, &sent)?;
    same("the same request from another device", other.number, numbers(2, 2)[0])?;
    b.fill(FirstAgain, &log, &[Kind::Change])?;
    same("a retry after a change", b.append(First, &log, &sent)?, first)?;
    let elsewhere = b.log(First, Audience::Members)?;
    b.fill(First, &elsewhere, &[Kind::Checkpoint])?;
    let there = b.append(First, &elsewhere, &sent)?;
    same("the same request in another log", there.number, numbers(2, 2)[0])?;
    same("entries in all", b.whole(First, &log)?.len(), 3)
}

fn reused(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    let sent = entry(Kind::Note, 0);
    b.append(First, &log, &sent)?;
    let others = [
        Append { kind: Kind::Checkpoint, ..sent.clone() },
        Append { payload: payload(16), ..sent.clone() },
        Append { cites: entry(Kind::Note, 0).cites, ..sent.clone() },
        Append {
            cites: agora_contract::relay::Position { number: 1u8.into(), ..sent.cites },
            ..sent.clone()
        },
    ];
    for other in &others {
        b.append_refused(First, &log, other, Code::RequestReused)?;
    }
    same("entries in all", b.whole(First, &log)?.len(), 1)
}

fn stale(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    b.fill(First, &log, &[Kind::Note, Kind::Change, Kind::Welcome])?;
    for read in [0, 1] {
        let refusal = b.append_refused(First, &log, &entry(Kind::Note, read), Code::StaleNote)?;
        same("the change it names", refusal.last_change, Some(numbers(2, 2)[0]))?;
    }
    for read in [2, 3] {
        b.append(First, &log, &entry(Kind::Note, read))?;
    }
    b.fill(First, &log, &[Kind::Change])?;
    let refusal = b.append_refused(First, &log, &entry(Kind::Note, 5), Code::StaleNote)?;
    same("the later change", refusal.last_change, Some(numbers(6, 6)[0]))?;
    for kind in [
        Kind::Change,
        Kind::Welcome,
        Kind::Revocation,
        Kind::Checkpoint,
        Kind::Statement,
        Kind::Join,
    ] {
        b.append(First, &log, &entry(kind, 0))?;
    }
    same("entries in all", b.whole(First, &log)?.len(), 12)
}

fn judges_nothing(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    // Its own number, a later one, the last there can be.
    for read in [1, 40, Number::MAX] {
        b.append(First, &log, &entry(Kind::Note, read))?;
    }
    for kind in [Kind::Change, Kind::Change, Kind::Statement, Kind::Revocation, Kind::Join] {
        b.append(First, &log, &entry(kind, 1000))?;
    }
    same("entries in all", b.whole(First, &log)?.len(), 8)
}

fn any_bytes(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    let bytes = [vec![0], vec![255], (0..=255).collect(), b"{\"json\": null}\r\n".to_vec()];
    let all: Vec<_> = bytes
        .into_iter()
        .map(|bytes| Payload::try_from(bytes).expect("not empty"))
        .map(|payload| Append { payload, ..entry(Kind::Note, 0) })
        .collect();
    all.iter().try_for_each(|entry| b.append(First, &log, entry).map(drop))?;
    same("the entries", b.whole(First, &log)?.iter().map(sent).collect(), all)
}

fn ceiling(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    let most = b.seat(First).limits.entry_bytes.get() as usize;
    let whole = Append { payload: payload(most), ..entry(Kind::Note, 0) };
    b.append(First, &log, &whole)?;
    let read = b.whole(First, &log)?;
    same("the largest entry", read.first().map(|e| &e.payload), Some(&whole.payload))?;
    let more = Append { payload: payload(most + 1), ..entry(Kind::Note, 0) };
    let refusal = b.append_refused(First, &log, &more, Code::EntryTooLarge)?;
    same("the setting it names", refusal.setting.as_deref(), Some("entry_bytes"))?;
    same("entries in all", b.whole(First, &log)?.len(), 1)
}

fn at_once(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    let sent: Vec<Append> = (0..64).map(|_| entry(Kind::Checkpoint, 0)).collect();
    // Each one twice at the same time, as a client that lost the answer does.
    let given: Mutex<BTreeMap<usize, Vec<EntryNumber>>> = Mutex::default();
    thread::scope(|s| {
        let threads: Vec<_> = (0..16)
            .map(|t| {
                let (sent, given, log) = (&sent, &given, &log);
                s.spawn(move || {
                    for (i, entry) in sent.iter().enumerate().skip(t / 2).step_by(8) {
                        let by = if i % 2 == 0 { First } else { FirstAgain };
                        let appended: Appended = b.append(by, log, entry)?;
                        let mut given = given.lock().expect("no check panics");
                        given.entry(i).or_default().push(appended.number);
                    }
                    Ok::<_, String>(())
                })
            })
            .collect();
        threads.into_iter().try_for_each(|t| t.join().expect("no check panics"))
    })?;
    let given = given.into_inner().expect("no check panics");
    if let Some((_, two)) = given.iter().find(|(_, two)| two[0] != two[1]) {
        return Err(format!("the same request got two numbers: {two:?}"));
    }
    let mut all: Vec<_> = given.values().map(|two| two[0]).collect();
    all.sort();
    same("the numbers", all, numbers(1, 64))?;
    let read = b.whole(First, &log)?;
    same("the numbers read", read.iter().map(|e| e.number).collect(), numbers(1, 64))?;
    let right = given
        .iter()
        .all(|(i, two)| read[u64::from(two[0]) as usize - 1].request == sent[*i].request);
    if right { Ok(()) } else { Err("an entry is not at the number its author got".into()) }
}

fn pages(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    same("an empty log", b.page(First, &log, 0)?.last, 0u8.into())?;
    let all: Vec<_> = (0..260).map(|_| entry(Kind::Checkpoint, 0)).collect();
    all.iter().try_for_each(|entry| b.append(First, &log, entry).map(drop))?;
    let follow = |log: &LogId, after: Number| {
        let (mut cursor, mut read) = (Cursor::new(after), vec![]);
        for pages in 1.. {
            let page = b.page(First, log, cursor.after().get())?;
            let progress = cursor.page(&page);
            let entries = page.entries.iter().filter_map(|slot| match slot {
                Slot::Entry(entry) => Some(sent(entry)),
                Slot::Emptied(_) => None,
            });
            read.extend(entries);
            match progress.map_err(|e| format!("after {:?}: {e:?}", cursor.after()))? {
                Progress::CaughtUp => return Ok((pages, cursor.after(), read)),
                Progress::More => {}
                other => return Err(format!("a page that says {other:?}")),
            }
        }
        unreachable!("a relay cannot give pages for ever")
    };
    let (many, last, read) = follow(&log, 0u8.into())?;
    same("the last number", last, Number::try_from(260_u64).expect("a number"))?;
    if read != all {
        return Err("the entries read are not the ones that were sent, in their order".into());
    }
    if many < 2 {
        return Err("260 entries came in one page".into());
    }
    // How many come in one page is up to the relay.
    let from_start: Page = b.get(First, &entries(&log))?;
    let first = b.page(First, &log, 0)?;
    same("a page without a number", from_start.entries.first(), first.entries.first())?;
    let (_, _, read) = follow(&log, 255u8.into())?;
    same("the entries after 255", &read[..], &all[255..])?;
    for beyond in [260, 261, Number::MAX] {
        let page = b.page(First, &log, beyond)?;
        same("a page beyond the end", (page.entries.len(), page.last), (0, last))?;
    }
    // Enough bytes for more than one page, when an entry can be that large.
    let large = b.log(First, Audience::Members)?;
    let size = (b.seat(First).limits.entry_bytes.get() as usize).min(1024 * 1024);
    let count = PAGE_BYTES / size + 1;
    if count < 40 {
        for _ in 0..count {
            let entry = Append { payload: payload(size), ..entry(Kind::Checkpoint, 0) };
            b.append(First, &large, &entry)?;
        }
        same("the last large entry", follow(&large, 0u8.into())?.1.get(), count as u64)?;
    }
    Ok(())
}

fn positions(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    for after in ["", "x", "-1", "+1", "1.0", "1e0", "0x1", "%201", "9007199254740992"] {
        let path = format!("{}?after={after}", entries(&log));
        b.refused(First, "GET", &path, None, Code::Malformed)?;
    }
    Ok(())
}

/// What one measure of a wait shows. The clock runs here, so it also counts the
/// network, and what makes this program wait.
enum Timed {
    InTime,
    Late(f64),
    /// Nobody could see in time when there was something to say.
    Unknown,
}

/// Measures until two say the same: one pause of the network makes no fault, and
/// what nobody could time makes no pass.
fn timed(mut measure: impl FnMut() -> Result<Timed, String>) -> Outcome {
    let (mut in_time, mut late) = (0, 0);
    for _ in 0..PATIENCE {
        match measure()? {
            Timed::InTime => in_time += 1,
            Timed::Late(took) => {
                late += 1;
                if late == 2 {
                    return Err(format!(
                        "the wait answered {took:.1} s after there was something to say"
                    ));
                }
            }
            Timed::Unknown => {}
        }
        if in_time == 2 {
            return Ok(());
        }
    }
    Err(format!("not measured: of {PATIENCE} tries, no two show the same"))
}

/// Whether what a wait is there for can be read already.
type Seen<'a> = dyn Fn() -> Result<bool, String> + Sync + 'a;

fn wait_answers(b: &Bench) -> Outcome {
    let (log, quiet) = (b.log(First, Audience::Members)?, b.log(First, Audience::Members)?);
    b.grant(First, &log, Second, "member")?;
    b.fill(First, &log, &[Kind::Checkpoint])?;
    let wait = |after: u8| Wait {
        after: BTreeMap::from([(log.clone(), after.into()), (quiet.clone(), 0u8.into())]),
    };
    let one =
        |last: u8| Ready { logs: BTreeMap::from([(log.clone(), last.into())]), ..Ready::default() };
    for after in [0, 2] {
        let ready = b.wait(First, &wait(after))?;
        same(&format!("a wait after {after}, with 1 entry"), ready, one(1))?;
    }
    // Every log that has something to say is named, up to 256 of them.
    let other = b.log(First, Audience::Members)?;
    b.fill(First, &other, &[Kind::Checkpoint; 2])?;
    let mut both = wait(0);
    both.after.insert(other.clone(), 0u8.into());
    let want = BTreeMap::from([(log.clone(), 1u8.into()), (other, 2u8.into())]);
    same("two logs that have more", b.wait(First, &both)?.logs, want)?;
    let absent = || LogId::try_from(fresh().as_str()).expect("32 hexadecimal digits");
    let mut many = Wait { after: (0..255).map(|_| (absent(), 0u8.into())).collect() };
    let unavailable: BTreeSet<_> = many.after.keys().cloned().collect();
    many.after.insert(log.clone(), 0u8.into());
    let ready = b.wait(First, &many)?;
    same("a log that has more, among 256", ready.logs, one(1).logs)?;
    same("the logs that are not there", ready.unavailable.into_iter().collect(), unavailable)?;
    // Then what comes during the wait: an entry, and the end of an access. The
    // answer must not wait for the end. A relay may look only now and then, so a
    // wait of a second or two shows nothing.
    let most = (b.seat(First).limits.wait_seconds.get() as f64 / 2.0).max(2.0);
    let during = |who: Seat, wait: Wait, act: &dyn Fn() -> Outcome, seen: &Seen| {
        let acted = &AtomicBool::new(false);
        let ((ready, trips), done, shown) = thread::scope(|s| {
            let waiting = s.spawn(|| {
                trips(|| {
                    loop {
                        // When the relay holds the act back for longer than a
                        // wait, it takes another wait.
                        let last = acted.load(SeqCst);
                        let ready = b.wait(who, &wait);
                        if last || ready != Ok(Ready::default()) {
                            return ready;
                        }
                    }
                })
            });
            thread::sleep(Duration::from_millis(300));
            // A relay can do the act long before it says so. Whoever reads meanwhile
            // sees it done: after the last look that did not show it.
            let start = Instant::now();
            let witness = s.spawn(move || {
                let mut before = start;
                while !acted.load(SeqCst) {
                    let look = Instant::now();
                    if seen()? {
                        return Ok((before, Some(Instant::now())));
                    }
                    before = look;
                    thread::sleep(Duration::from_millis(100));
                }
                Ok::<_, String>((before, None))
            });
            let done = act().map(|()| Instant::now());
            acted.store(true, SeqCst);
            let shown = witness.join().expect("no check panics");
            (waiting.join().expect("no check panics"), done, shown)
        });
        // How long the relay had both in hand: the wait, and what it is there for.
        let (done, (before, shown)): (_, (_, Option<Instant>)) = (done?, shown?);
        let there = shown.map_or(done, |shown| shown.min(done));
        let since = |moment| trips.iter().map(|trip| trip.after(moment)).sum::<Duration>();
        let [least, highest] = [there, before].map(|moment| since(moment).as_secs_f64());
        let timed = match () {
            () if least > most => Timed::Late(least),
            () if highest <= most => Timed::InTime,
            () => Timed::Unknown,
        };
        Ok::<_, String>((ready?, timed))
    };
    let mut last = 1;
    timed(|| {
        let act = || b.fill(FirstAgain, &log, &[Kind::Checkpoint]);
        let seen = || Ok(b.page(First, &log, last.into())?.last.get() > last.into());
        let (ready, timed) = during(First, wait(last), &act, &seen)?;
        last += 1;
        same("an entry during the wait", ready, one(last))?;
        Ok(timed)
    })?;
    timed(|| {
        b.grant(First, &log, Second, "member")?;
        let alone = Wait { after: BTreeMap::from([(log.clone(), last.into())]) };
        let act = || b.remove(First, &log, Second);
        let seen = || b.reads(Second, &log).map(|reads| !reads);
        let (ready, timed) = during(Second, alone, &act, &seen)?;
        let gone = Ready { unavailable: vec![log.clone()], ..Ready::default() };
        same("removed during the wait", ready, gone)?;
        Ok(timed)
    })
}

fn wait_ends(b: &Bench) -> Outcome {
    let most = b.seat(First).limits.wait_seconds.get() + 10;
    let quiet = |entries: u8| {
        let log = b.log(First, Audience::Members)?;
        (0..entries).try_for_each(|_| b.fill(First, &log, &[Kind::Checkpoint]))?;
        let wait = Wait { after: BTreeMap::from([(log, entries.into())]) };
        let (ready, trips) = trips(|| b.wait(First, &wait));
        same("a wait on a quiet log", ready?, Ready::default())?;
        let took = trips.iter().map(Trip::took).max().unwrap_or_default().as_secs();
        if took > most { Err(format!("a wait ended after {took} s")) } else { Ok(()) }
    };
    thread::scope(|s| {
        let empty = s.spawn(|| quiet(0));
        quiet(1).and(empty.join().expect("no check panics"))
    })
}

/// The accounts on the list of a log, with their role.
fn places(b: &Bench, by: Seat, log: &LogId) -> Result<BTreeMap<AccountId, Role>, String> {
    let access: Access = b.get(by, &format!("/v0/logs/{log}/access"))?;
    Ok(access.accounts.into_iter().map(|p| (p.account, p.role)).collect())
}

fn members(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    let account = |s: Seat| b.seat(s).account.clone();
    b.grant(First, &log, Second, "member")?;
    b.grant(Second, &log, Third, "member")?;
    b.grant(Second, &log, Third, "member")?;
    let want = BTreeMap::from([
        (account(First), Role::Administrator),
        (account(Second), Role::Member),
        (account(Third), Role::Member),
    ]);
    same("the list", places(b, Third, &log)?, want.clone())?;
    b.append(Third, &log, &entry(Kind::Note, 0))?;
    for who in [Second, Third, First] {
        // Neither raise someone, nor take the place of an administrator.
        let role = if who == First { "member" } else { "administrator" };
        b.grant_refused(Second, &log, who, role, Code::NotAllowed)?;
    }
    b.refused(Second, "DELETE", &b.place(&log, Third), None, Code::NotAllowed)?;
    b.refused(Second, "DELETE", &b.place(&log, First), None, Code::NotAllowed)?;
    // Nobody of another organisation, and nobody unknown.
    let nobody = format!("/v0/logs/{log}/access/nobody-{}", fresh());
    for place in [&nobody, &b.place(&log, Outsider)] {
        b.refused(First, "PUT", place, Some(&role_of("member")), Code::NotAllowed)?;
        b.refused(First, "DELETE", place, None, Code::NotAllowed)?;
    }
    b.unreadable(Outsider, &log)?;
    for role in ["shut-out", "owner"] {
        b.grant_refused(First, &log, Second, role, Code::Malformed)?;
    }
    same("the list, unchanged", places(b, First, &log)?, want)
}

fn removal(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Members)?;
    b.grant(First, &log, Second, "administrator")?;
    b.grant(Second, &log, Third, "member")?;
    let accepted = entry(Kind::Note, 0);
    b.append(First, &log, &accepted)?;
    b.remove(Second, &log, First)?;
    b.append_refused(First, &log, &accepted, Code::UnknownLog)?;
    for by in [First, FirstAgain] {
        b.unreadable(by, &log)?;
        b.append_refused(by, &log, &entry(Kind::Note, 0), Code::UnknownLog)?;
    }
    b.remove(Second, &log, First)?;
    b.remove(Third, &log, Third)?;
    b.unreadable(Third, &log)?;
    let alone = BTreeMap::from([(b.seat(Second).account.clone(), Role::Administrator)]);
    same("who is left", places(b, Second, &log)?, alone)?;
    // An administrator of the organisation manages a list without being on it.
    b.grant(Administrator, &log, Third, "administrator")?;
    // Nor does their own place there change what they may do.
    for role in ["administrator", "member"] {
        b.grant(Administrator, &log, Administrator, role)?;
    }
    b.remove(Administrator, &log, Administrator)?;
    b.remove(Administrator, &log, Second)?;
    same("the list, for them", places(b, Administrator, &log)?.len(), 1)?;
    b.unreadable(Administrator, &log)?;
    b.unreadable(Second, &log)
}

fn shut_out(b: &Bench) -> Outcome {
    let log = b.log(First, Audience::Organisation)?;
    let note = entry(Kind::Note, 0);
    b.append(Second, &log, &note)?;
    // Someone who is on no list, and wrote nothing.
    let read = b.whole(Third, &log)?.iter().map(sent).collect();
    same("the entries, for a colleague", read, vec![note])?;
    same("the list, for a colleague", places(b, Third, &log)?, places(b, First, &log)?)?;
    b.unreadable(Outsider, &log)?;
    b.grant_refused(Second, &log, Third, "shut-out", Code::NotAllowed)?;
    for lift in ["delete", "member"] {
        b.grant(First, &log, Second, "shut-out")?;
        let place = places(b, First, &log)?.remove(&b.seat(Second).account);
        same("their place on the list", place, Some(Role::ShutOut))?;
        b.unreadable(Second, &log)?;
        b.append_refused(Second, &log, &entry(Kind::Note, 0), Code::UnknownLog)?;
        // Neither they nor another member lift it.
        b.refused(Second, "DELETE", &b.place(&log, Second), None, Code::UnknownLog)?;
        b.grant_refused(Second, &log, Second, "member", Code::UnknownLog)?;
        b.refused(Third, "DELETE", &b.place(&log, Second), None, Code::NotAllowed)?;
        b.grant_refused(Third, &log, Second, "member", Code::NotAllowed)?;
        b.unreadable(Second, &log)?;
        match lift {
            "delete" => b.remove(First, &log, Second)?,
            role => b.grant(First, &log, Second, role)?,
        }
        b.append(Second, &log, &entry(Kind::Note, 0))?;
    }
    Ok(())
}

fn directory(b: &Bench) -> Outcome {
    let log = &b.seat(First).directory;
    let line = entry(Kind::Statement, 0);
    let appended = b.append(First, log, &line)?;
    let next = b.append(Second, log, &entry(Kind::Statement, 0))?;
    if next.number <= appended.number {
        return Err("a later line has a lower number".into());
    }
    let read = b.page(Third, log, u64::from(appended.number) - 1)?;
    let Some(Slot::Entry(first)) = read.entries.first() else {
        return Err("the line is not there for a colleague".into());
    };
    same("the first line read", (first.number, sent(first)), (appended.number, line))?;
    b.unreadable(Outsider, log)?;
    b.append_refused(Outsider, log, &entry(Kind::Statement, 0), Code::UnknownLog)?;
    for by in [First, Administrator] {
        b.refused(by, "DELETE", &format!("/v0/logs/{log}"), None, Code::NotAllowed)?;
        b.refused(by, "GET", &format!("/v0/logs/{log}/access"), None, Code::NotAllowed)?;
        b.grant_refused(by, log, Second, "member", Code::NotAllowed)?;
        b.refused(by, "DELETE", &b.place(log, Second), None, Code::NotAllowed)?;
    }
    b.append(Second, log, &entry(Kind::Statement, 0))?;
    // It is one more log: the relay judges nothing there either.
    [Kind::Note, Kind::Checkpoint, Kind::Revocation, Kind::Welcome, Kind::Join]
        .into_iter()
        .try_for_each(|kind| b.append(First, log, &entry(kind, Number::MAX)).map(drop))
}

const PACKAGES: &str = "/v0/key-packages";

/// A package that is valid for this long after `now`.
fn package(now: u64, seconds: i64, last_resort: bool) -> KeyPackage {
    let expires = Number::try_from(now.saturating_add_signed(seconds)).expect("a time");
    KeyPackage { package: payload(32), expires, last_resort }
}

/// The time by the clock of the relay.
fn clock(b: &Bench) -> Result<u64, String> {
    let log = b.log(First, Audience::Members)?;
    let appended = b.append(First, &log, &entry(Kind::Note, 0))?;
    appended.time.map(Number::get).ok_or_else(|| "a new entry without its time".into())
}

fn unused(b: &Bench, by: Seat) -> Outcome {
    let stock: Stock = b.get(by, PACKAGES)?;
    let none = Stock { available: 0u8.into(), last_resort: false };
    same("the packages of a device made for this run", stock, none)
}

fn packages(b: &Bench) -> Outcome {
    unused(b, Second)?;
    let now = clock(b)?;
    let (one, two) = (package(now, 3600, false), package(now, 3600, false));
    let last = package(now, 3600, true);
    let new = Publish { packages: vec![one.clone(), last.clone()] };
    b.post::<Stock>(Second, PACKAGES, &new)?;
    let stock: Stock = b.post(Second, PACKAGES, &Publish { packages: vec![two.clone()] })?;
    same("the stock", stock, Stock { available: 2u8.into(), last_resort: true })?;

    let device = b.seat(Second).device.clone();
    let take = |by: Seat, request: &agora_contract::ids::RequestId| -> Result<Taken, String> {
        let take = Take { request: request.clone(), device: device.clone() };
        b.post(by, &format!("{PACKAGES}/take"), &take)
    };
    let request = fresh();
    let first = take(First, &request)?;
    same("the account behind it", &first.account, &b.seat(Second).account)?;
    same("the same request", take(First, &request)?, first.clone())?;
    let left: Stock = b.get(Second, PACKAGES)?;
    same("the stock after one", left, Stock { available: 1u8.into(), last_resort: true })?;
    // The same identifier from another device is another request, even when both
    // belong to one account.
    let second = take(FirstAgain, &request)?;
    let given: BTreeSet<_> = [&first, &second].map(|t| t.package.as_bytes()).into();
    let published = [&one, &two].map(|p| p.package.as_bytes()).into();
    same("the two packages", given, published)?;
    same("neither is of last resort", (first.last_resort, second.last_resort), (false, false))?;
    let late = fresh();
    for request in [&late, &fresh()] {
        let again = take(First, request)?;
        same("the last resort", (again.last_resort, &again.package), (true, &last.package))?;
    }
    // One that already expired does not take the place of the last resort.
    let other = package(now, 3600, true);
    let new = Publish { packages: vec![other.clone(), package(now, -1, true)] };
    let stock: Stock = b.post(Second, PACKAGES, &new)?;
    same("the stock at the end", stock, Stock { available: 0u8.into(), last_resort: true })?;
    same("the new last resort", take(First, &fresh())?.package, other.package)?;
    same("a request that got the one before", take(First, &late)?.package, last.package)?;
    same("the first request, later", take(First, &request)?, first)?;
    let elsewhere = Take { request, device: b.seat(Third).device.clone() };
    let elsewhere = serde_json::to_vec(&elsewhere).expect("a request is JSON");
    let path = format!("{PACKAGES}/take");
    b.refused(First, "POST", &path, Some(&elsewhere), Code::RequestReused).map(drop)
}

/// A client that lost the answer publishes again, before or after someone took a
/// package. One package given twice in a request is one package too.
fn published_again(b: &Bench) -> Outcome {
    unused(b, First)?;
    let now = clock(b)?;
    let mut packages: Vec<_> = (0..62).map(|_| package(now, 3600, false)).collect();
    packages.extend([packages[0].clone(), package(now, 3600, true)]);
    let new = Publish { packages };
    let stock = |available: u8| Stock { available: available.into(), last_resort: true };
    for _ in 0..2 {
        same("the stock", b.post(First, PACKAGES, &new)?, stock(62))?;
    }
    let mut given = BTreeSet::new();
    for taken in 1..=2 {
        let take = Take { request: fresh(), device: b.seat(First).device.clone() };
        let one: Taken = b.post(Second, &format!("{PACKAGES}/take"), &take)?;
        given.insert(one.package.as_bytes().to_vec());
        same("the stock, published again", b.post(First, PACKAGES, &new)?, stock(62 - taken))?;
    }
    same("the packages handed out", given.len(), 2)
}

fn packages_ceiling(b: &Bench) -> Outcome {
    unused(b, Outsider)?;
    let now = clock(b)?;
    let most = b.seat(Outsider).limits.entry_bytes.get() as usize;
    let of = |bytes| KeyPackage { package: payload(bytes), ..package(now, 3600, false) };
    let two = Stock { available: 2u8.into(), last_resort: false };
    let whole = Publish { packages: vec![of(most - most / 2), of(most / 2)] };
    same("the stock", b.post(Outsider, PACKAGES, &whole)?, two)?;
    let more = Publish { packages: vec![of(most - most / 2), of(most / 2 + 1)] };
    let more = serde_json::to_vec(&more).expect("a request is JSON");
    let refusal = b.refused(Outsider, "POST", PACKAGES, Some(&more), Code::EntryTooLarge)?;
    same("the setting it names", refusal.setting.as_deref(), Some("entry_bytes"))?;
    same("the stock, after the refusal", b.get(Outsider, PACKAGES)?, two)
}

fn expiry(b: &Bench) -> Outcome {
    unused(b, Third)?;
    let now = clock(b)?;
    let none = Stock { available: 0u8.into(), last_resort: false };
    let publish = |packages: &[KeyPackage]| -> Result<Stock, String> {
        b.post(Third, PACKAGES, &Publish { packages: packages.to_vec() })
    };
    let path = format!("{PACKAGES}/take");
    let device = &b.seat(Third).device;
    let empty = || {
        let take = Take { request: fresh(), device: device.clone() };
        let take = serde_json::to_vec(&take).expect("a request is JSON");
        b.refused(First, "POST", &path, Some(&take), Code::NoKeyPackage).map(drop)
    };
    let mut all = [package(now, -1, false), package(now, -1, false), package(now, -1, true)];
    same("the stock of packages that came too late", publish(&all)?, none)?;
    empty()?;
    let mut lasts = 3;
    for _ in 0..PATIENCE {
        let start = Instant::now();
        let expires = Number::try_from(clock(b)? + lasts).expect("a time");
        let read = Instant::now();
        all.iter_mut().for_each(|p| p.expires = expires);
        let stock = publish(&all);
        let take = Take { request: fresh(), device: device.clone() };
        let taken = b.post::<Taken>(First, &path, &take);
        let took = start.elapsed().as_secs() + 1;
        thread::sleep(Duration::from_secs(lasts + 1).saturating_sub(read.elapsed()));
        if took >= lasts {
            // The relay is slow, or asked to wait: the packages may have expired
            // before the request came. The next ones last longer.
            lasts = took * 2;
            continue;
        }
        same("the stock", stock?, Stock { available: 2u8.into(), last_resort: true })?;
        let taken = taken?.package;
        if !all[..2].iter().any(|p| p.package == taken) {
            return Err("the package handed out is not one of the two".into());
        }
        same("the stock, once they expired", b.get(Third, PACKAGES)?, none)?;
        empty()?;
        // The relay has forgotten the bytes and the request. That nothing is left
        // after it tells the new package from the memory of the one before.
        all[0].expires = package(now, 3600, false).expires;
        let one = Stock { available: 1u8.into(), last_resort: false };
        same("the same bytes, published again", publish(&all[..1])?, one)?;
        let taken: Taken = b.post(First, &path, &take)?;
        same("the same request, later", &taken.package, &all[0].package)?;
        return empty();
    }
    Err(format!("a package that lasts {lasts} s expires before the relay hands it out"))
}

fn no_package(b: &Bench) -> Outcome {
    unused(b, Administrator)?;
    let path = format!("{PACKAGES}/take");
    let unknown = agora_contract::ids::DeviceId::try_from(fresh().as_str()).expect("32 digits");
    for (device, code) in [
        (&b.seat(Administrator).device, Code::NoKeyPackage),
        (&b.seat(Outsider).device, Code::UnknownDevice),
        (&unknown, Code::UnknownDevice),
    ] {
        let take = Take { request: fresh(), device: device.clone() };
        let take = serde_json::to_vec(&take).expect("a request is JSON");
        b.refused(First, "POST", &path, Some(&take), code)?;
    }
    Ok(())
}
