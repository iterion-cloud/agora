//! What the client makes of an answer, and of one that comes early or half.
#![cfg(unix)]
mod server;
use agora_client::{Error, Transport};
use agora_transport::Failure;
use rustls::crypto::aws_lc_rs::kx_group;
use server::{Plan, Reply, Server, reply};
use std::{
    thread::{scope, sleep},
    time::Duration,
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
    let cut = move |_: &server::Seen| Reply::Cut(head.as_bytes().to_vec());
    for server in [Server::start(cut), Server::start(large)] {
        let settings = agora_transport::Settings { answer_bytes: 2000, ..server.settings() };
        let https = server.https(&settings);
        _ = https.request("GET", "/versions", None);
        assert!(matches!(https.request("GET", "/versions", None), Err(Error::Transport)));
        assert!(matches!(https.last_failure(), Some(Failure::Paused(_))));
        assert_eq!(server.count(), 1);
    }
}

#[test]
fn an_answer_that_a_cache_kept_is_refused() {
    for (status, age, kept) in
        [(200, "3", true), (404, "86400", true), (200, "0", false), (404, "0", false)]
    {
        let age = format!("Age: {age}\r\n");
        let server = Server::start(move |_| reply(status, &age, b"{}"));
        let https = server.https(&server.settings());
        let answer = https.request("GET", "/versions", None);
        assert_eq!(answer.is_err(), kept, "{status}");
        assert_eq!(server.seen()[0].header("accept-encoding"), Some("identity"));
    }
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
