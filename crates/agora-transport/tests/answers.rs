//! What the client makes of an answer, and of one that comes early or half.
#![cfg(unix)]
mod server;
use agora_client::{Error, Transport};
use agora_transport::Failure;
use httpdate::fmt_http_date;
use rustls::crypto::aws_lc_rs::kx_group;
use server::{Plan, Reply, Server, reply};
use std::{
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
    thread::{scope, sleep},
    time::{Duration, SystemTime},
};

const LARGE: usize = 8 << 20;

/// iterion refuses a body that is too large without reading it.
#[test]
fn a_refusal_that_comes_before_the_end_of_a_body_is_read() {
    let early = |seen: &server::Seen| {
        let large = seen.header("content-length")?.parse::<usize>().unwrap() >= LARGE;
        large.then(|| reply(413, "Connection: close\r\n", b"{}"))
    };
    let server = Server::of(Plan { early, ..Plan::default() }, |_| reply(200, "", b"{}"));
    let https = server.https(&server.settings());
    for _ in 0..3 {
        let refused = https.request("POST", "/entries", Some(&vec![b' '; LARGE]));
        assert_eq!(refused.unwrap().0, 413);
    }
    // A server that knows nothing of it gets the body all the same.
    assert_eq!(https.request("POST", "/entries", Some(&vec![b' '; 300 << 10])).unwrap().0, 200);
    assert_eq!(server.seen().last().unwrap().body.len(), 300 << 10);
    https.request("POST", "/entries", Some(b"{}")).unwrap();
    assert_eq!(server.seen().last().unwrap().header("expect"), None);
}

#[test]
fn a_429_that_breaks_off_is_obeyed_all_the_same() {
    let head = "HTTP/1.1 429 Slow\r\nRetry-After: 60\r\nContent-Length: 90\r\n\r\n{";
    let large = |_: &server::Seen| reply(429, "Retry-After: 60\r\n", &[b' '; 3000]);
    let old = |_: &server::Seen| reply(429, "Retry-After: 60\r\nAge: 3\r\n", b"{}");
    let cut = move |_: &server::Seen| Reply::Cut(head.as_bytes().to_vec());
    for server in [Server::start(cut), Server::start(large), Server::start(old)] {
        let settings = agora_transport::Settings { answer_bytes: 2000, ..server.settings() };
        let https = server.https(&settings);
        _ = https.request("GET", "/versions", None);
        assert!(matches!(https.request("GET", "/versions", None), Err(Error::Transport)));
        assert!(matches!(https.last_failure(), Some(Failure::Paused(_))));
        assert_eq!(server.count(), 1);
    }
}

/// Some proxies date all that they pass on, the time that the relay took included. And no
/// cache answers a `POST`.
#[test]
fn an_answer_that_a_cache_kept_is_refused() {
    for (method, status, age, kept) in [
        ("GET", 200, "4", true),
        ("GET", 404, "86400", true),
        ("GET", 200, "old", true),
        ("GET", 200, "0", false),
        ("GET", 404, "2", false),
        ("POST", 200, "30", false),
    ] {
        let old = format!("Age: {age}\r\n");
        let server = Server::start(move |_| reply(status, &old, b"{}"));
        let https = server.https(&server.settings());
        let body = (method == "POST").then_some(&b"{}"[..]);
        let answer = https.request(method, "/versions", body);
        assert_eq!(answer.is_err(), kept, "{method} {age}");
        assert_eq!(server.seen()[0].header("accept-encoding"), Some("identity"));
    }
}

/// It took two seconds to come, so it may be as old as four. The time that a body takes makes
/// no answer younger.
#[test]
fn an_answer_may_be_as_old_as_its_request() {
    let (two, old) = (Duration::from_millis(2_100), "Age: 4\r\n");
    let late = Server::start(move |_| {
        sleep(two);
        reply(200, old, b"{}")
    });
    let slow = Server::start(move |_| {
        let Reply::Whole(mut head) = reply(200, old, b"{}") else { unreachable!() };
        let body = head.split_off(head.len() - 2);
        Reply::Slow(head, two, body)
    });
    assert_eq!(late.https(&late.settings()).request("GET", "/versions", None).unwrap().0, 200);
    assert!(slow.https(&slow.settings()).request("GET", "/versions", None).is_err());
}

/// A relay far away, or busy, has five seconds to say no.
#[test]
fn a_refusal_that_takes_two_seconds_is_read() {
    let early = |seen: &server::Seen| {
        seen.header("expect")?;
        sleep(Duration::from_secs(2));
        Some(reply(413, "Connection: close\r\n", b"{}"))
    };
    let server = Server::of(Plan { early, ..Plan::default() }, |_| reply(200, "", b"{}"));
    let refused =
        server.https(&server.settings()).request("POST", "/entries", Some(&vec![b' '; LARGE]));
    assert_eq!(refused.unwrap().0, 413);
}

/// An old intermediary knows no `Expect`. That says nothing of the request itself.
#[test]
fn a_large_body_leaves_when_nobody_can_say_yes_first() {
    let early = |seen: &server::Seen| seen.header("expect").map(|_| reply(417, "", b""));
    let server = Server::of(Plan { early, ..Plan::default() }, |_| reply(200, "", b"{}"));
    let https = server.https(&server.settings());
    assert_eq!(https.request("POST", "/entries", Some(&vec![b' '; 300 << 10])).unwrap().0, 200);
    let seen = server.seen();
    assert_eq!((seen.len(), seen[1].body.len()), (2, 300 << 10));
}

/// While the large one was on its way, another request was told to stay away.
#[test]
fn a_large_body_does_not_leave_again_during_a_pause() {
    static STEP: AtomicUsize = AtomicUsize::new(0);
    let reach = |step| {
        while STEP.load(SeqCst) < step {
            sleep(Duration::from_millis(5));
        }
    };
    let early = |seen: &server::Seen| {
        seen.header("expect")?;
        STEP.store(1, SeqCst);
        while STEP.load(SeqCst) < 2 {
            sleep(Duration::from_millis(5));
        }
        Some(reply(417, "", b""))
    };
    let slow = |_: &server::Seen| reply(429, "Retry-After: 60\r\n", b"{}");
    let server = Server::of(Plan { early, ..Plan::default() }, slow);
    let https = server.https(&server.settings());
    scope(|scope| {
        let body = vec![b' '; 300 << 10];
        let large = scope.spawn(|| https.request("POST", "/entries", Some(&{ body })));
        reach(1);
        assert_eq!(https.request("GET", "/versions", None).unwrap().0, 429);
        STEP.store(2, SeqCst);
        assert!(matches!(large.join().unwrap(), Err(Error::Transport)));
    });
    assert!(matches!(https.last_failure(), Some(Failure::Paused(_))));
    assert_eq!(server.count(), 2);
}

/// It would be given to the next request.
#[test]
fn an_answer_that_nobody_asked_for_is_dropped() {
    let server = Server::start(|seen| {
        let [Reply::Whole(mut bytes), Reply::Whole(more)] =
            [seen.path.as_bytes(), b"for nobody"].map(|body| reply(200, "", body))
        else {
            unreachable!()
        };
        bytes.extend(more);
        Reply::Whole(bytes)
    });
    let https = server.https(&server.settings());
    for path in ["/one", "/two"] {
        let (_, body) = https.request("GET", path, None).unwrap();
        assert_eq!(body, format!("/api/agora{path}").as_bytes());
    }
}

/// `rustls` takes 4096 bytes at a time. The first answer ends just before that, and what came of
/// the second one waits below TLS.
#[test]
fn the_start_of_an_answer_that_nobody_asked_for_is_dropped_too() {
    let padded = |text: &str, size: usize| {
        let whole = |length: usize| match reply(200, "", format!("{text:length$}").as_bytes()) {
            Reply::Whole(bytes) => bytes,
            _ => unreachable!(),
        };
        whole(1000 + size - whole(1000).len())
    };
    let server = Server::start(move |seen| match &seen.path[..] {
        // A record adds 22 bytes. The tickets of the server leave with the first answer.
        "/api/agora/two" => {
            let own = padded(&seen.path, 4096 - 22 - 20);
            Reply::Records(vec![own, padded("for nobody", 1200)])
        }
        path => Reply::Whole(padded(path, 1200)),
    });
    let https = server.https(&server.settings());
    for path in ["/one", "/two", "/three"] {
        let (_, body) = https.request("GET", path, None).unwrap();
        assert_eq!(String::from_utf8_lossy(&body).trim_end(), format!("/api/agora{path}"));
    }
}

/// The clock of the server is an hour late, and its delay is a date.
#[test]
fn a_date_is_read_by_the_clock_of_the_server() {
    let server = Server::start(|_| {
        let there = SystemTime::now() - Duration::from_secs(3600);
        let date = |after| fmt_http_date(there + Duration::from_secs(after));
        reply(429, &format!("Date: {}\r\nRetry-After: {}\r\n", date(0), date(30)), b"{}")
    });
    let https = server.https(&server.settings());
    https.request("GET", "/versions", None).unwrap();
    assert!(https.request("GET", "/versions", None).is_err());
    let Some(Failure::Paused(left)) = https.last_failure() else { panic!("it does not wait") };
    assert!((25..=30).contains(&left.as_secs()), "{left:?}");
}

#[test]
fn what_is_not_a_request_is_not_sent() {
    let server = Server::start(|_| reply(200, "", b"{}"));
    let https = server.https(&server.settings());
    for (method, path) in [("get", "/versions"), ("PROPFIND", "/versions"), ("GET", "versions")] {
        assert!(matches!(https.request(method, path, None), Err(Error::Protocol)));
        assert_eq!(https.last_failure(), Some(Failure::Unsendable), "{method} {path}");
    }
    assert_eq!(server.count(), 0);
}

/// A session that resumes would not look at the certificate again.
#[test]
fn each_connection_looks_at_the_certificate() {
    let server = Server::start(|_| reply(200, "Connection: close\r\n", b"{}"));
    let https = server.https(&server.settings());
    for _ in 0..3 {
        https.request("GET", "/versions", None).unwrap();
    }
    assert_eq!(server.connections.load(std::sync::atomic::Ordering::Relaxed), 3);
    assert!(server.seen().iter().all(|seen| !seen.resumed));
}

/// Two servers behind one address, and two connections that stay open.
#[test]
fn the_group_shown_is_the_one_of_the_last_request() {
    let plan = Plan { later: Some(vec![kx_group::X25519MLKEM768]), ..Plan::default() };
    let server = Server::of(plan, |seen| {
        if seen.path.ends_with("slow") {
            sleep(Duration::from_millis(700));
        }
        reply(200, "", b"{}")
    });
    let https = server.https(&server.settings());
    scope(|scope| {
        scope.spawn(|| https.request("GET", "/slow", None).unwrap());
        sleep(Duration::from_millis(300));
        https.request("GET", "/versions", None).unwrap();
    });
    for _ in 0..4 {
        https.request("GET", "/versions", None).unwrap();
        assert_eq!(https.key_exchange(), Some(server.seen().last().unwrap().group));
        let both = || {
            scope(|scope| {
                scope.spawn(|| https.request("GET", "/slow", None).unwrap());
                https.request("GET", "/versions", None).unwrap();
            })
        };
        both();
    }
}
