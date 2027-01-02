//! Waiting for something new.
#![cfg(unix)]
mod server;
use agora_conformance::{
    bench::{entry, fresh},
    reference::{Holder, Reference},
    wire::{Request, Wire},
};
use agora_contract::{
    ids::{LogId, Number},
    relay::{Audience, Code, CreateLog, Kind, Limits, Log, Ready, WAIT_LOGS, Wait},
};
use agora_transport::{Failure, Settings};
use server::{Reply, Seen, Server, TOKEN, reply};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, OnceLock},
    thread::{scope, sleep},
    time::{Duration, Instant},
};

const HELD: Duration = Duration::from_secs(2);
fn number(n: u64) -> Number {
    n.try_into().unwrap()
}
fn soon(seconds: f64) -> Instant {
    Instant::now() + Duration::from_secs_f64(seconds)
}
fn send(relay: &Reference, method: &str, path: &str, body: &[u8]) -> Vec<u8> {
    let authorization = format!("Bearer {TOKEN}");
    let authorization = Some(&authorization[..]);
    let answer = relay.send(&Request { method, path, authorization, body: Some(body) }).unwrap();
    assert_eq!(answer.status, 200);
    answer.body
}
/// A relay that holds a wait for two seconds, and one log.
fn relay() -> (Arc<Reference>, Server, LogId) {
    let holder = Holder {
        organisation: "exemple",
        account: "account".try_into().unwrap(),
        device: "00".repeat(16).try_into().unwrap(),
        administrator: false,
        enabled: true,
    };
    let limits = Limits {
        entry_bytes: number(1 << 20),
        wait_seconds: number(HELD.as_secs()),
        retention_days: number(45),
    };
    let relay = Arc::new(Reference::new(BTreeMap::from([(TOKEN.to_owned(), holder)]), limits));
    let behind = relay.clone();
    let server = Server::start(move |seen| {
        let path = seen.path.strip_prefix("/api/agora").unwrap();
        let authorization = seen.header("authorization");
        let body = Some(&seen.body[..]);
        let request = Request { method: &seen.method, path, authorization, body };
        let answer = behind.send(&request).unwrap();
        reply(answer.status, "", &answer.body)
    });
    let new = CreateLog { request: fresh(), audience: Audience::Members };
    let new = send(&relay, "POST", "/v0/logs", &serde_json::to_vec(&new).unwrap());
    let log = serde_json::from_slice::<Log>(&new).unwrap().log;
    (relay, server, log)
}

#[test]
fn a_wait_outlasts_the_limit_of_an_answer_and_ends_with_the_news() {
    let (relay, server, log) = relay();
    // The relay holds a wait for longer than any other answer may take.
    let settings = Settings { answer: Duration::from_millis(500), ..server.settings() };
    let https = server.https(&settings);
    let wait = Wait { after: [(log.clone(), number(0))].into() };

    let start = Instant::now();
    assert_eq!(https.wait(&wait, soon(0.1)), Ok(Ready::default()));
    assert!((HELD..HELD * 2).contains(&start.elapsed()), "{:?}", start.elapsed());
    assert_eq!(server.count(), 1);

    // The news come during the second request of one wait.
    scope(|scope| {
        let waiting = scope.spawn(|| (https.wait(&wait, soon(20.0)), Instant::now()));
        sleep(HELD + Duration::from_millis(500));
        let note = serde_json::to_vec(&entry(Kind::Note, 0)).unwrap();
        let posted = Instant::now();
        send(&relay, "POST", &format!("/v0/logs/{log}/entries"), &note);
        let (ready, came) = waiting.join().unwrap();
        assert_eq!(ready.unwrap().logs, [(log.clone(), number(1))].into());
        assert!(came - posted < Duration::from_secs(1));
    });
    assert_eq!(server.count(), 3);

    let nowhere = LogId::try_from("ff".repeat(16)).unwrap();
    let wait = Wait { after: [(log, number(1)), (nowhere.clone(), number(0))].into() };
    assert_eq!(https.wait(&wait, soon(20.0)).unwrap().unavailable, [nowhere]);
}

/// A device can rotate the ordinary logs without dropping the two control
/// positions or asking for a second simultaneous wait.
#[test]
fn ten_thousand_watched_logs_fit_in_successive_waits() {
    let id = |i: usize| LogId::try_from(format!("{i:032x}")).unwrap();
    let server = Server::start(move |seen| {
        assert_eq!(seen.path, "/api/agora/v0/wait");
        let wait: Wait = agora_contract::relay::read(&seen.body).unwrap();
        assert_eq!(wait.after[&id(0)], number(2));
        assert_eq!(wait.after[&id(1)], number(3));
        let logs = wait.after.into_iter().skip(2).map(|(log, _)| (log, number(4))).collect();
        let answer = Ready { logs, unavailable: vec![] };
        reply(200, "", &serde_json::to_vec(&answer).unwrap())
    });
    let https = server.https(&server.settings());
    let ordinary: Vec<_> = (2..10_000).map(id).collect();
    let mut advanced = BTreeSet::new();
    for batch in ordinary.chunks(WAIT_LOGS - 2) {
        let mut after = BTreeMap::from([(id(0), number(2)), (id(1), number(3))]);
        after.extend(batch.iter().cloned().map(|log| (log, number(0))));
        let answer = https.wait(&Wait { after }, soon(20.0)).unwrap();
        assert_eq!(answer.logs.len(), batch.len());
        advanced.extend(answer.logs.into_keys());
    }
    assert_eq!(server.count(), 40);
    assert!(advanced.into_iter().eq(ordinary));
}

/// Gives these answers in turn, then the last one for ever.
fn script(replies: Vec<fn() -> Reply>) -> Server {
    let at = Mutex::new(0);
    Server::start(move |_| {
        let mut at = at.lock().unwrap();
        *at += 1;
        replies[(*at - 1).min(replies.len() - 1)]()
    })
}
fn one_log() -> Wait {
    Wait { after: [(LogId::try_from("ab".repeat(16)).unwrap(), number(7))].into() }
}
fn at(last: u64) -> Reply {
    let log = "ab".repeat(16);
    reply(200, "", format!(r#"{{"logs":{{"{log}":{last}}},"unavailable":[]}}"#).as_bytes())
}
fn stopping() -> Reply {
    reply(503, "", br#"{"error_code":"draining","error":""}"#)
}
/// Where the client says that the log ends.
fn from(seen: &Seen) -> u64 {
    let asked: Wait = serde_json::from_slice(&seen.body).unwrap();
    asked.after.into_values().next().unwrap().get()
}
fn nothing() -> Reply {
    reply(200, "", br#"{"logs":{},"unavailable":[]}"#)
}

#[test]
fn a_relay_that_stops_is_asked_again_more_and_more_rarely() {
    let server =
        script(vec![stopping, nothing, || reply(502, "", b"<html>starting</html>"), || at(9)]);
    let ready = server.https(&server.settings()).wait(&one_log(), soon(60.0)).unwrap();
    assert_eq!(ready.logs.into_values().collect::<Vec<_>>(), [number(9)]);
    let seen = server.seen();
    let gaps: Vec<_> = seen.windows(2).map(|w| (w[1].at - w[0].at).as_secs_f64()).collect();
    assert_eq!(gaps.len(), 3);
    for (gap, most) in gaps.iter().zip([1.0, 2.0, 4.0]) {
        assert!((most / 2.0..most + 0.5).contains(gap), "{gaps:?}");
    }
}

#[test]
fn a_wait_stays_away_as_long_as_it_is_told() {
    let server = script(vec![
        || {
            let body = br#"{"error_code":"rate_exceeded","error":"","setting":"waits_per_device"}"#;
            reply(429, "Retry-After: 3\r\n", body)
        },
        || at(8),
    ]);
    server.https(&server.settings()).wait(&one_log(), soon(60.0)).unwrap();
    let seen = server.seen();
    assert_eq!(seen.len(), 2);
    assert!(seen[1].at - seen[0].at >= Duration::from_secs(3));
}

#[test]
fn a_wait_ends_on_what_time_does_not_mend() {
    let ends = |answer: fn() -> Reply| {
        let server = script(vec![answer]);
        let failure = server.https(&server.settings()).wait(&one_log(), soon(20.0)).unwrap_err();
        assert_eq!(server.count(), 1);
        failure
    };
    let refused = ends(|| reply(401, "", br#"{"error_code":"token_refused","error":""}"#));
    assert!(matches!(refused, Failure::Refused(r) if r.error_code == Code::TokenRefused));
    let foreign: [fn() -> Reply; 5] = [
        || reply(200, "", b"<html>hello</html>"),
        || reply(302, "Location: /\r\n", b""),
        // A code with the status of another.
        || reply(403, "", br#"{"error_code":"token_refused","error":""}"#),
        // It says that the log moved to where the client already is.
        || at(7),
        || {
            let other = r#"{"logs":{},"unavailable":["cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd"]}"#;
            reply(200, "", other.as_bytes())
        },
    ];
    for answer in foreign {
        assert!(matches!(ends(answer), Failure::Foreign(_)));
    }
}

/// A lower end may come from a server that lags. It is told only if it lasts.
#[test]
fn a_log_that_goes_back_is_asked_again_then_told() {
    let server = script(vec![|| at(3), || at(8)]);
    let ready = server.https(&server.settings()).wait(&one_log(), soon(20.0)).unwrap();
    assert_eq!(ready.logs.into_values().collect::<Vec<_>>(), [number(8)]);
    // From then on, the relay is asked from where it is, and has nothing to say.
    let server = script(vec![|| at(3), nothing]);
    let ready = server.https(&server.settings()).wait(&one_log(), soon(3.0)).unwrap();
    assert_eq!(ready.logs.into_values().collect::<Vec<_>>(), [number(3)]);
    let seen = server.seen();
    assert_eq!(seen[1..].iter().map(from).collect::<BTreeSet<_>>(), [3].into());
}

/// Others write in a log that is lower than this client knows. The news of the other logs do
/// not wait longer and longer for all that, and one failure does not cost them a minute.
#[test]
fn a_relay_that_answers_is_asked_again_soon() {
    let down = || reply(502, "", b"<html>starting</html>");
    let moves: [fn() -> Reply; 7] =
        [|| at(3), || at(4), || at(3), || at(4), || at(3), down, || at(9)];
    let server = script(moves.to_vec());
    server.https(&server.settings()).wait(&one_log(), soon(60.0)).unwrap();
    let seen = server.seen();
    let gaps: Vec<_> = seen.windows(2).map(|w| (w[1].at - w[0].at).as_secs_f64()).collect();
    assert!(gaps[4] < 6.0 && gaps[5] < 12.0, "{gaps:?}");
}

/// Two servers answer in turn, and one of them lags. The other one tells the news at once.
#[test]
fn a_server_that_lags_does_not_hide_the_news_of_the_other() {
    let news = Duration::from_secs(8);
    // The clock starts with the first request.
    let clock = Arc::new(OnceLock::new());
    let (start, turn) = (clock.clone(), Mutex::new(0));
    let server = Server::start(move |seen| {
        let start = *start.get_or_init(Instant::now);
        let lags = {
            let mut turn = turn.lock().unwrap();
            *turn += 1;
            *turn % 2 == 1
        };
        let last = |now: Instant| if lags { 3 } else { 7 + 2 * u64::from(now - start >= news) };
        let asked = from(seen);
        // As the relay does: it holds the request for as long as it has nothing to say.
        let until = Instant::now() + HELD;
        while last(Instant::now()) == asked && Instant::now() < until {
            sleep(Duration::from_millis(20));
        }
        let last = last(Instant::now());
        if last == asked { nothing() } else { at(last) }
    });
    let ready = server.https(&server.settings()).wait(&one_log(), soon(60.0)).unwrap();
    assert_eq!(ready.logs.into_values().collect::<Vec<_>>(), [number(9)]);
    let late = clock.get().unwrap().elapsed() - news;
    assert!(late < Duration::from_secs(4), "{late:?} late, {} requests", server.count());
    // It never answers at once again: it holds what is asked from where it is.
    let ahead = server.seen().iter().skip(3).step_by(2).map(from).collect::<BTreeSet<_>>();
    assert_eq!(ahead, [7].into());
}

#[test]
fn a_relay_out_of_reach_is_said_at_the_end() {
    let server = script(vec![|| Reply::Cut(vec![])]);
    let start = Instant::now();
    let failure = server.https(&server.settings()).wait(&one_log(), soon(1.5)).unwrap_err();
    assert!(matches!(failure, Failure::Network(_)));
    assert!(start.elapsed() >= Duration::from_millis(1500), "it returned early");
    assert!((2..=3).contains(&server.count()));
}
