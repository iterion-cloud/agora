//! The checks, against the relay in memory. A failure names its check on a line
//! that starts with `VECTOR`: `scripts/mutants.py` breaks the relay one rule at a
//! time and reads it.

use agora_conformance::{
    bench::{Bench, Tokens},
    checks::{CHECKS, run},
    reference::{Holder, Reference},
    wire::{Answer, Request, Wire},
};
use agora_contract::{
    ids::{AccountId, DeviceId, LogId, Number},
    relay::{Limits, Wait},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::{Arc, Mutex},
};

fn tokens() -> Tokens {
    let token = |name: &str| format!("iag_{name}");
    Tokens {
        administrator: token("administrator"),
        first: token("first"),
        first_again: token("first-again"),
        second: token("second"),
        third: token("third"),
        outsider: token("outsider"),
        off: Some(token("off")),
    }
}

fn reference() -> Reference {
    let holder = |n: u8, organisation, account: &str, administrator| Holder {
        organisation,
        account: AccountId::try_from(account).unwrap(),
        device: DeviceId::try_from(format!("{n:02x}").repeat(16)).unwrap(),
        administrator,
        enabled: organisation != "off",
    };
    let t = tokens();
    let holders = BTreeMap::from([
        (t.administrator, holder(1, "one", "administrator", true)),
        (t.first, holder(2, "one", "first", false)),
        (t.first_again, holder(3, "one", "first", false)),
        (t.second, holder(4, "one", "second", false)),
        (t.third, holder(5, "one", "third", false)),
        (t.outsider, holder(6, "two", "outsider", true)),
        (t.off.unwrap(), holder(7, "off", "off", true)),
    ]);
    let limits = Limits {
        entry_bytes: (1024 * 1024_u64).try_into().unwrap(),
        wait_seconds: 3u8.into(),
        retention_days: 45u8.into(),
    };
    Reference::new(holders, limits)
}

#[test]
fn the_reference_passes() {
    let failed = match run(&reference(), &tokens()) {
        Ok(results) => {
            let failed =
                results.into_iter().filter_map(|(name, result)| Some((name, result.err()?)));
            failed.collect()
        }
        Err(why) => vec![("start", why)],
    };
    for (name, why) in &failed {
        println!("VECTOR {name}: {why}");
    }
    assert!(failed.is_empty(), "checks that fail");
}

fn too_fast(retry_after: Option<&str>) -> Answer {
    let refusal = json!({ "error_code": "rate_exceeded", "error": "Wait.", "setting": "rate" });
    let retry_after = retry_after.map(str::to_owned);
    Answer { status: 429, retry_after, body: refusal.to_string().into() }
}

/// A relay that answers a request the second time it comes, and says so or not.
struct Hurried {
    relay: Reference,
    retry_after: Option<&'static str>,
    seen: Mutex<BTreeSet<String>>,
}

impl Wire for Hurried {
    fn send(&self, request: &Request) -> Result<Answer, String> {
        if self.seen.lock().unwrap().insert(format!("{request:?}")) {
            return Ok(too_fast(self.retry_after));
        }
        self.relay.send(request)
    }
}

#[test]
fn a_ceiling_on_the_rate_is_waited_out() {
    let hurried = |retry_after| Hurried { relay: reference(), retry_after, seen: Mutex::default() };
    std::thread::scope(|s| {
        // A date of the past: now.
        for retry_after in ["0", "Sun, 06 Nov 1994 08:49:37 GMT"] {
            s.spawn(move || passes(&hurried(Some(retry_after))));
        }
    });
    let why = run(&hurried(None), &tokens()).unwrap_err();
    assert!(why.contains("without Retry-After"), "{why}");
}

fn passes(wire: &dyn Wire) {
    let results = run(wire, &tokens()).unwrap();
    let failed: Vec<_> = results.iter().filter(|(_, result)| result.is_err()).collect();
    assert!(failed.is_empty(), "{failed:?}");
}

/// A relay that follows the page in other ways than the one in memory: a page
/// holds one entry, lists come in another order, answers have a field of a later
/// version, key packages take a second, and the first look at a log after an
/// append comes from a server that has not seen it yet. A wait too: it names a
/// number of before, or one log of two.
struct Other {
    relay: Reference,
    /// The last number that each reading path showed.
    shown: Mutex<BTreeMap<String, u64>>,
}

impl Other {
    /// What a server that lags shows of a last number: the one before, once.
    fn lags(&self, path: String, last: &mut Value) -> bool {
        let now = last.as_u64().unwrap();
        let before = self.shown.lock().unwrap().insert(path, now).unwrap_or(0);
        let lags = now > before;
        *last = json!(if lags { now - 1 } else { now });
        lags
    }
}

impl Wire for Other {
    fn send(&self, request: &Request) -> Result<Answer, String> {
        if request.method == "POST" && request.path.starts_with("/v0/key-packages") {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let mut answer = self.relay.send(request)?;
        if answer.status != 200 {
            return Ok(answer);
        }
        let mut body: Value = serde_json::from_slice(&answer.body).unwrap();
        body["later"] = json!({ "of": null });
        let seat = request.authorization.unwrap_or_default();
        if let Some((log, _)) = request.path.split_once("/entries")
            && request.method == "GET"
        {
            let lags = self.lags(format!("{seat} {log}"), &mut body["last"]);
            let last = body["last"].as_u64().unwrap();
            let entries = body["entries"].as_array_mut().unwrap();
            entries.retain(|entry| !lags || entry["number"].as_u64().unwrap() <= last);
            entries.truncate(1);
        }
        if request.path == "/v0/wait" {
            let asked: Wait = serde_json::from_slice(request.body.unwrap()).unwrap();
            let logs = body["logs"].as_object_mut().unwrap();
            let several = logs.len() > 1;
            logs.retain(|log, last| {
                let after = asked.after[&LogId::try_from(&log[..]).unwrap()].get();
                let now = last.as_u64().unwrap();
                // Without this entry, there was nothing to say of the log.
                let silent = after + 1 == now;
                if silent && !several {
                    return true;
                }
                !(self.lags(format!("{seat} wait {log}"), last) && silent)
            });
        }
        for list in ["logs", "accounts", "unavailable"] {
            let Some(list) = body.get_mut(list).and_then(Value::as_array_mut) else { continue };
            list.reverse();
            for log in list.iter_mut().filter(|log| log.get("last").is_some()) {
                let path = format!("{seat} {} {}", request.path, log["log"]);
                self.lags(path, &mut log["last"]);
            }
        }
        answer.body = body.to_string().into();
        Ok(answer)
    }
}

#[test]
fn another_relay_that_is_right_passes() {
    passes(&Other { relay: reference(), shown: Mutex::default() });
}

/// A relay that asks to wait for a while, once for each key that `held` gives.
struct Busy {
    relay: Reference,
    held: fn(&Request) -> Option<String>,
    seen: Mutex<BTreeSet<String>>,
}

impl Wire for Busy {
    fn send(&self, request: &Request) -> Result<Answer, String> {
        if let Some(key) = (self.held)(request)
            && self.seen.lock().unwrap().insert(key)
        {
            return Ok(too_fast(Some("4")));
        }
        self.relay.send(request)
    }
}

/// The delay is longer than a wait, and than the life of the package that a check
/// sees expire.
#[test]
fn a_delay_for_the_rate_is_no_fault() {
    let held: [fn(&Request) -> Option<String>; 3] = [
        |r| r.path.ends_with("/take").then(|| text(r)).filter(|t| t.contains(r#""device":"0505"#)),
        |r| (r.path == "/v0/wait").then(|| text(r)).filter(|t| t.contains(":1")),
        // What the wait is there to see.
        |r| {
            let again = r.authorization == Some("Bearer iag_first-again");
            (r.method == "POST" && again).then(|| r.path.to_owned())
        },
    ];
    std::thread::scope(|s| {
        for held in held {
            s.spawn(move || passes(&Busy { relay: reference(), held, seen: Mutex::default() }));
        }
    });
}

/// A relay that answers a wait before its time, with nothing to say, on a log that
/// has an entry already.
struct Hasty(Reference);

impl Wire for Hasty {
    fn send(&self, request: &Request) -> Result<Answer, String> {
        if request.path == "/v0/wait"
            && let Ok(asked) = serde_json::from_slice::<Wait>(request.body.unwrap_or_default())
        {
            let news = |(log, after): (&LogId, &Number)| {
                let path = format!("/v0/logs/{log}/entries?after={}", after.get());
                let page =
                    self.0.send(&Request { method: "GET", path: &path, body: None, ..*request });
                let page = page.unwrap();
                let body: Value = serde_json::from_slice(&page.body).unwrap();
                page.status != 200 || body["last"].as_u64() != Some(after.get())
            };
            if asked.after.values().any(|n| n.get() > 0) && !asked.after.iter().any(news) {
                std::thread::sleep(std::time::Duration::from_millis(10));
                let body = json!({ "logs": {}, "unavailable": [] }).to_string().into();
                return Ok(Answer { status: 200, retry_after: None, body });
            }
        }
        self.0.send(request)
    }
}

/// A relay that takes its time, in seconds, each time that a wait is measured.
#[derive(Default)]
struct Slow {
    /// Whose waits.
    who: &'static str,
    /// To refuse the wait for the rate.
    refuses: u64,
    /// To do what the wait is there to see.
    does: u64,
    /// To say that it did.
    says: u64,
    /// To answer the wait, once there is something to say.
    answers: u64,
    /// How many of these answers it keeps for so long.
    late: Mutex<usize>,
    /// How many times it asks whoever looks meanwhile to come back later.
    blinds: Mutex<usize>,
    /// What it just refused for the rate, and takes the next time.
    refused: Mutex<BTreeSet<String>>,
}

impl Slow {
    /// Whether it refuses this one: never twice in a row.
    fn refuses(&self, what: &str) -> bool {
        let mut refused = self.refused.lock().unwrap();
        !refused.remove(what) && refused.insert(what.to_owned())
    }
}

/// Whether there was one left.
fn takes_one(left: &Mutex<usize>) -> bool {
    let mut left = left.lock().unwrap();
    let one = *left > 0;
    *left -= usize::from(one);
    one
}

struct Slowly(Reference, Slow);

impl Wire for Slowly {
    fn send(&self, request: &Request) -> Result<Answer, String> {
        let Self(relay, slow) = self;
        let sleep = |seconds| std::thread::sleep(std::time::Duration::from_secs(seconds));
        let by = |who: &str| request.authorization == Some(&format!("Bearer iag_{who}"));
        let waits = request.path == "/v0/wait"
            && by(slow.who)
            && serde_json::from_slice::<Wait>(request.body.unwrap())
                .is_ok_and(|wait| wait.after.values().any(|after| after.get() > 0));
        if waits && slow.refuses > 0 && slow.refuses("wait") {
            sleep(slow.refuses);
            return Ok(too_fast(Some("0")));
        }
        let looks = request.method == "GET" && request.path.contains("/entries") && by(slow.who);
        if looks && slow.refuses("look") && takes_one(&slow.blinds) {
            return Ok(too_fast(Some("4")));
        }
        let acts = (by("first-again") && request.method == "POST")
            || (request.method == "DELETE" && request.path.contains("/access/"));
        if acts {
            sleep(slow.does);
        }
        let answer = relay.send(request)?;
        if acts {
            sleep(slow.says);
        }
        if waits
            && !text_of(&answer).contains(r#""logs":{},"unavailable":[]"#)
            && takes_one(&slow.late)
        {
            sleep(slow.answers);
        }
        Ok(answer)
    }
}

/// The checks on waits that fail, with what they say.
fn faults(wire: &dyn Wire) -> Vec<(&'static str, String)> {
    let tokens = tokens();
    let bench = Bench::new(wire, &tokens).unwrap();
    let waits = CHECKS.iter().filter(|check| check.name.starts_with("wait: "));
    waits.filter_map(|check| Some((check.name, (check.run)(&bench).err()?))).collect()
}

#[test]
fn a_wait_that_keeps_its_answer_or_comes_empty_is_a_fault() {
    let slow = |slow: Slow| faults(&Slowly(reference(), slow));
    // It does the act at once, says so four seconds later, and has kept the answer
    // to the wait for three of them.
    let silent = |who, times: usize| Slow {
        who,
        says: 4,
        answers: 3,
        late: times.into(),
        ..Slow::default()
    };
    let always = usize::MAX;
    let late = [
        silent("first", always),
        silent("second", always),
        // It asks to come back later, and takes its time to do the act too.
        Slow { refuses: 3, does: 3, says: 0, ..silent("first", always) },
        // Whoever looks meanwhile is asked to come back later, twice.
        Slow { blinds: 2.into(), ..silent("second", always) },
    ];
    let blind = Slow { blinds: always.into(), ..silent("second", always) };
    // Slow to refuse, to do the act, or to say that it did: none of these keeps an
    // answer that is due. Nor does the network, when it pauses once.
    let right = [
        Slow { who: "first", refuses: 3, ..Slow::default() },
        Slow { who: "second", refuses: 3, ..Slow::default() },
        Slow { who: "first", does: 3, ..Slow::default() },
        Slow { who: "first", says: 4, ..Slow::default() },
        silent("second", 1),
    ];
    let (hasty, late, blind, right) = std::thread::scope(|s| {
        let hasty = s.spawn(|| faults(&Hasty(reference())));
        let late = late.map(|relay| s.spawn(move || slow(relay)));
        let right = right.map(|relay| s.spawn(move || slow(relay)));
        let blind = slow(blind);
        let [late, right] = [late.map(joins).to_vec(), right.map(joins).to_vec()];
        (hasty.join().unwrap(), late, blind, right)
    });
    let names = |faults: &[(&'static str, String)]| faults.iter().map(|f| f.0).collect::<Vec<_>>();
    println!("{hasty:?}\n{late:?}\n{blind:?}\n{right:?}");
    let waits =
        ["wait: it ends empty when nothing comes", "wait: it answers when another number is there"];
    assert_eq!(names(&hasty), waits);
    for faults in &late {
        assert_eq!(names(faults), waits[1..], "{late:?}");
        assert!(faults[0].1.starts_with("the wait answered"), "{late:?}");
    }
    // Nobody could see: neither a pass nor a relay that is late.
    assert_eq!(names(&blind), waits[1..]);
    assert!(blind[0].1.starts_with("not measured"), "{blind:?}");
    assert!(right.iter().all(Vec::is_empty), "{right:?}");
}

fn joins<T>(thread: std::thread::ScopedJoinHandle<T>) -> T {
    thread.join().unwrap()
}

fn text_of(answer: &Answer) -> String {
    String::from_utf8_lossy(&answer.body).into_owned()
}

fn text(request: &Request) -> String {
    String::from_utf8_lossy(request.body.unwrap_or_default()).into_owned()
}

/// A relay that refuses everything past a first path, and repeats the token.
struct Echo {
    relay: Reference,
    answers: &'static str,
}

impl Wire for Echo {
    fn send(&self, request: &Request) -> Result<Answer, String> {
        if request.path == self.answers {
            return self.relay.send(request);
        }
        let error = format!("Nothing for {:?}.", request.authorization);
        let refusal = json!({ "error_code": "not_enabled", "error": error });
        Ok(Answer { status: 403, retry_after: None, body: refusal.to_string().into() })
    }
}

#[test]
fn no_report_shows_a_token() {
    let echo = |answers| run(&Echo { relay: reference(), answers }, &tokens());
    let mut reports = vec![echo("/versions").unwrap_err()];
    reports.extend(echo("/v0/relay").unwrap().into_iter().filter_map(|(_, result)| result.err()));
    assert!(reports.len() > CHECKS.len() / 2, "{reports:?}");
    assert!(reports.iter().any(|r| r.contains("Nothing for Some(\"Bearer (a token)\")")));
    for report in reports {
        assert!(!report.contains("iag_"), "{report}");
    }
    // One token is the start of another.
    let Tokens { first, first_again, .. } = tokens();
    let hidden = tokens().hide(&format!("{first} {first_again} {first}"));
    assert_eq!(hidden, "(a token) (a token) (a token)");
}

/// One request of HTTP/1.1, and the answer of the relay in memory.
fn serve(stream: TcpStream, relay: &Reference) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let words: Vec<_> = line.split(' ').map(str::to_owned).collect();
        let (mut authorization, mut length) = (None, None);
        let mut chunked = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header)?;
            let Some((name, value)) = header.trim_end().split_once(':') else { break };
            match &name.to_ascii_lowercase()[..] {
                "authorization" => authorization = Some(value.trim().to_owned()),
                "content-length" => length = value.trim().parse().ok(),
                "transfer-encoding" => chunked = value.trim().eq_ignore_ascii_case("chunked"),
                _ => {}
            }
        }
        // The checker sends every payload with a length. A POST or PUT without
        // one can still carry the empty final chunk. Consume it before reading
        // the next request on this connection.
        if chunked {
            let mut end = [0; 5];
            reader.read_exact(&mut end)?;
            assert!(length.is_none() && &end == b"0\r\n\r\n", "expected an empty chunked body");
        }
        let mut body = vec![0; length.unwrap_or(0)];
        reader.read_exact(&mut body)?;
        let request = Request {
            method: &words[0],
            path: &words[1],
            authorization: authorization.as_deref(),
            body: length.map(|_| &body[..]),
        };
        let answer = relay.send(&request).unwrap();
        let head = format!("HTTP/1.1 {} -\r\n", answer.status);
        let length = match answer.status {
            204 => String::new(),
            _ => format!("content-length: {}\r\n", answer.body.len()),
        };
        let stream = reader.get_mut();
        stream.write_all(format!("{head}{length}\r\n").as_bytes())?;
        stream.write_all(&answer.body)?;
    }
}

/// The program itself, over HTTP: once when all is right, once with two tokens
/// that say something else than they should.
#[test]
fn the_program_reports() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/", listener.local_addr().unwrap());
    let relay = Arc::new(reference());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let relay = Arc::clone(&relay);
            std::thread::spawn(move || serve(stream.unwrap(), &relay));
        }
    });
    let t = tokens();
    let folder = env!("CARGO_TARGET_TMPDIR");
    let program = |name: &str, address: &str, third: &str| {
        let path = format!("{folder}/{name}-{}.json", std::process::id());
        let file = json!({ "address": address, "tokens": {
            "administrator": t.administrator, "first": t.first, "first_again": t.first_again,
            "second": t.second, "third": third, "outsider": t.outsider, "off": t.off,
        }});
        fs::write(&path, file.to_string()).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_agora-conformance")).arg(&path).output();
        fs::remove_file(&path).unwrap();
        let out = out.unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap(),
        )
    };

    let (code, report) = program("right", &address, &t.third);
    assert_eq!(code, Some(0), "{report}");
    for check in CHECKS {
        assert!(report.contains(&format!("ok      {}\n", check.name)), "{}\n{report}", check.name);
    }
    let (code, report) = program("wrong", &address, &t.second);
    assert_eq!(code, Some(1), "{report}");
    assert!(report.contains("FAILED  tokens: they say the account"), "{report}");
    let (code, report) = program("unknown", &address, "iag_nobody");
    assert_eq!(code, Some(2), "{report}");
    let (code, report) = program("tls", "https://example.org", &t.third);
    assert_eq!((code, report.contains("http://")), (Some(2), true), "{report}");
    for token in [&t.administrator, &t.first, &t.outsider] {
        assert!(!report.contains(&token[..]), "a report shows a token");
    }
}
