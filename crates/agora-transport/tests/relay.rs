//! `agora-client` through this transport, to the relay of reference.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
mod server;
use agora_client::{Error, Transport};
use agora_contract::{ids::DeviceId, relay::Progress};
use agora_transport::{Failure, Https, NamedGroup, Settings};
use common::Grown;
use pair::Host;
use server::{Reply, Seen, Server, TOKEN, reply};
use std::{
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

/// The relay behind TLS. Each token is the one of a device.
fn relay(g: &'static Grown, tokens: Vec<(&'static str, &'static DeviceId)>) -> (Server, Instead) {
    let instead = Instead::default();
    let once = instead.clone();
    let server = Server::start(move |seen| {
        if let Some(reply) = once.lock().unwrap().take() {
            return reply;
        }
        let known = tokens.iter().find(|(token, _)| seen.token() == Some(*token));
        let Some((_, device)) = known else { return reply(401, "", b"no such token") };
        let body = (!seen.body.is_empty()).then_some(&seen.body[..]);
        let path = seen.path.strip_prefix("/api/agora").unwrap();
        let answer = g.world.send(device, &seen.method, path, body).unwrap();
        reply(answer.status, "", &answer.body)
    });
    (server, instead)
}
/// Given once, in place of the next answer.
type Instead = Arc<Mutex<Option<Reply>>>;

fn grown() -> &'static Grown {
    Box::leak(Box::new(Grown::new()))
}
/// Reads the log to its end, as `docs/client.md` says.
fn read(host: &mut Host, https: &Https) -> Vec<String> {
    let mut all = vec![];
    for _ in 0..20 {
        let progress = host.client().pull(https).unwrap();
        while let Some(one) = host.consume().unwrap() {
            all.push(one);
        }
        if progress == Progress::CaughtUp {
            return all;
        }
    }
    panic!("the end never comes");
}

#[test]
fn two_devices_exchange_a_note_and_its_answer() {
    let g = grown();
    let (first, second) = ("iag_first", "iag_second");
    let (server, _) = relay(g, vec![(first, &g.admin.id), (second, &g.member.id)]);
    let settings = server.settings();
    let (to_alice, to_bob) = (server.device(first, &settings), server.device(second, &settings));
    let pair::Pair { log, chain, a, first, b, second } = pair::pair(g);
    let (alice, bob) = pair::people(g);
    let mut alice = pair::host(g, alice, log.clone(), &chain, a, first);
    let mut bob = pair::host(g, bob, log, &chain, b, second);

    read(&mut alice, &to_alice);
    read(&mut bob, &to_bob);
    alice.queue(b"Can you take this over?").unwrap();
    alice.flush_one(&to_alice).unwrap().unwrap();
    assert_eq!(read(&mut bob, &to_bob), ["Can you take this over?"]);
    bob.queue("Yes, I am on it.".as_bytes()).unwrap();
    bob.flush_one(&to_bob).unwrap().unwrap();
    assert_eq!(read(&mut alice, &to_alice), ["sent", "Yes, I am on it."]);
    assert_eq!(read(&mut bob, &to_bob), ["sent"]);

    for https in [&to_alice, &to_bob] {
        assert_eq!(https.key_exchange(), Some(NamedGroup::secp384r1MLKEM1024));
    }
    let seen = server.seen();
    assert!(seen.iter().all(|r| r.group == NamedGroup::secp384r1MLKEM1024));
    // No cache may answer, and the token is nowhere but in its header.
    assert!(seen.iter().all(|r| r.header("cache-control") == Some("no-cache, no-store")));
    assert!(seen.iter().all(|r| !r.path.contains("iag_")));
    // The connections are kept from one request to the next.
    assert!(server.connections.load(Relaxed) < seen.len() / 2);
}

/// Each breakdown gives the error that `docs/client.md` expects, and the next `pull` works.
#[test]
fn a_breakdown_says_what_it_is_and_loses_nothing() {
    let g = grown();
    let (server, instead) = relay(g, vec![(TOKEN, &g.member.id)]);
    let settings = Settings {
        answer: Duration::from_secs(2),
        transfer: Duration::from_secs(2),
        answer_bytes: 100_000,
        ..server.settings()
    };
    let https = server.https(&settings);
    let (mut alice, mut bob) = pair::both(g);
    read(&mut bob, &https);
    alice.say(b"still here");

    let page = b"<html>down for a moment</html>";
    let half = |length: usize| {
        let mut bytes = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
        bytes.push_str(r#"{"entries":["#);
        bytes.into_bytes()
    };
    let chunks = |ends: bool| {
        let mut bytes = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for _ in 0..30 {
            bytes.extend_from_slice(b"1000\r\n");
            bytes.extend_from_slice(&[b' '; 0x1000]);
            bytes.extend_from_slice(b"\r\n");
            if !ends {
                return bytes;
            }
        }
        bytes.extend_from_slice(b"0\r\n\r\n");
        bytes
    };
    let network = |f: &Failure| matches!(f, Failure::Network(_));
    let foreign = |f: &Failure| matches!(f, Failure::Foreign(_));
    let long = |f: &Failure| *f == Failure::Foreign("it is too long");
    type Check<'a> = &'a dyn Fn(&Failure) -> bool;
    let cases: Vec<(&str, Reply, bool, Option<Check>)> = vec![
        ("cut in the middle", Reply::Cut(half(5000)), true, Some(&network)),
        ("cut between two chunks", Reply::Cut(chunks(false)), true, Some(&network)),
        (
            "cut without a length",
            Reply::Cut(b"HTTP/1.1 200 OK\r\n\r\n{".to_vec()),
            true,
            Some(&network),
        ),
        ("cut before anything", Reply::Cut(vec![]), true, Some(&network)),
        ("silent", Reply::Silent(Duration::from_secs(5)), true, Some(&network)),
        ("stopped in the middle", Reply::Whole(half(5000)), true, Some(&network)),
        // Judged on its length: nothing of it ever comes.
        ("announced too long", Reply::Whole(half(100_001)), false, Some(&long)),
        ("too long", Reply::Whole(chunks(true)), false, Some(&long)),
        ("not HTTP", Reply::Cut(b"SSH-2.0-server\r\n\r\n".to_vec()), false, Some(&foreign)),
        (
            "from a cache",
            reply(200, "Age: 4\r\n", br#"{"entries":[],"last":1}"#),
            false,
            Some(&foreign),
        ),
        ("a page of an intermediary", reply(502, "", page), true, None),
        ("a page in place of an answer", reply(200, "", page), false, None),
    ];
    for (name, reply, transport, failure) in cases {
        *instead.lock().unwrap() = Some(reply);
        let start = Instant::now();
        let error = bob.client().pull(&https).unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(4), "{name}: {:?}", start.elapsed());
        let right = match error {
            Error::Transport => transport,
            Error::Protocol => !transport,
            _ => false,
        };
        assert!(right, "{name}: {error:?} {:?}", https.last_failure());
        let last = https.last_failure();
        let same = match failure {
            Some(check) => last.as_ref().is_some_and(check),
            None => last.is_none(),
        };
        assert!(same, "{name}: {last:?}");
    }
    assert_eq!(read(&mut bob, &https), ["still here"]);
    assert_eq!(https.last_failure(), None);
}

#[test]
fn a_redirection_is_an_answer_and_takes_the_token_nowhere() {
    let elsewhere = Server::start(|_| reply(200, "", b"{}"));
    let target = elsewhere.origin();
    let server = Server::start(move |seen: &Seen| {
        let status = seen.path.rsplit('/').next().unwrap().parse().unwrap();
        reply(status, &format!("Location: {target}/v0/relay\r\n"), b"")
    });
    let mut settings = server.settings();
    settings.authorities.push(elsewhere.root.clone());
    let https = server.https(&settings);
    for status in [301, 302, 303, 307, 308] {
        let path = format!("/{status}");
        for (method, body) in [("GET", None), ("POST", Some(&b"{}"[..]))] {
            assert_eq!(https.request(method, &path, body).unwrap().0, status, "{method}");
        }
    }
    assert_eq!((server.count(), elsewhere.count()), (10, 0));
}

#[test]
fn a_server_that_asks_for_time_gets_it() {
    let rate = |setting: &str| {
        format!(r#"{{"error_code":"rate_exceeded","error":"","setting":"{setting}"}}"#)
    };
    let next = Arc::new(Mutex::new(None));
    let once = next.clone();
    let server = Server::start(move |_| {
        once.lock().unwrap().take().unwrap_or_else(|| reply(200, "", b"{}"))
    });
    let https = server.https(&server.settings());
    let get = || https.request("GET", "/versions", None).map(|(status, _)| status);
    let wait = || https.request("POST", "/v0/wait", Some(b"{}")).map(|(status, _)| status);
    let refuse = |headers: &str, body: &str| {
        *next.lock().unwrap() = Some(reply(429, headers, body.as_bytes()));
    };

    refuse("Retry-After: 1\r\n", &rate("requests_per_minute"));
    assert_eq!(get().unwrap(), 429, "the client reads the refusal itself");
    let until = Instant::now() + Duration::from_secs(1);
    assert!(matches!(get(), Err(Error::Transport)));
    assert!(matches!(wait(), Err(Error::Transport)));
    assert!(matches!(https.last_failure(), Some(Failure::Paused(d)) if d.as_secs() == 0));
    assert_eq!(server.count(), 1, "nothing leaves meanwhile");
    std::thread::sleep(until - Instant::now());
    assert_eq!(get().unwrap(), 200);

    // The ceiling on waits holds back nothing else.
    refuse("Retry-After: 3600\r\n", &rate("waits_per_device"));
    assert_eq!(wait().unwrap(), 429);
    assert!(matches!(wait(), Err(Error::Transport)));
    assert_eq!(get().unwrap(), 200);

    // As a date, far ahead: an hour is the most.
    refuse("Retry-After: Fri, 01 Jan 2100 00:00:00 GMT\r\n", "<html>slow down</html>");
    assert_eq!(get().unwrap(), 429);
    get().unwrap_err();
    let Some(Failure::Paused(left)) = https.last_failure() else { panic!("not paused") };
    assert!((3590..=3600).contains(&left.as_secs()), "{left:?}");

    // Without the header, or with one that says nothing.
    let https = server.https(&server.settings());
    refuse("Retry-After: soon\r\n", "");
    https.request("GET", "/versions", None).unwrap();
    https.request("GET", "/versions", None).unwrap_err();
    let Some(Failure::Paused(left)) = https.last_failure() else { panic!("not paused") };
    assert!((9..=10).contains(&left.as_secs()), "{left:?}");
}

#[test]
fn only_the_address_of_a_server_and_a_path_under_it_are_taken() {
    let server = Server::start(|_| reply(200, "", b"{}"));
    let token = agora_transport::Token::new(TOKEN.to_owned()).unwrap();
    for address in [
        "http://relay.example.org",
        "relay.example.org",
        "https://",
        "https://:8443",
        "https://[]",
        "https://.:8443",
        "https://-",
        "https://someone@relay.example.org",
        "https://relay.example.org/?a=b",
        "https://relay.example.org/#a",
        "https://127.0.0.1:99999",
        "https://127.0.0.1:44x",
        "https://[::1]8443",
        "https://[::1]x:8443",
        "https://[::1].example.org:8443",
    ] {
        assert!(Https::new(address, &token, &server.settings()).is_err(), "{address}");
    }
    for address in
        ["https://[::1]", "https://[::1]:8443/api/agora", "https://relay.example.org:8443"]
    {
        assert!(Https::new(address, &token, &server.settings()).is_ok(), "{address}");
    }
    let https = server.https(&server.settings());
    for path in ["", "0/versions", "@127.0.0.1/", ".example.org/", "/a b"] {
        assert!(matches!(https.request("GET", path, None), Err(Error::Protocol)), "{path:?}");
    }
    assert_eq!(server.count(), 0);
}
