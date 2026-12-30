//! What the client accepts of a server before it sends anything.
#![cfg(unix)]
mod server;
use agora_client::Transport;
use agora_transport::{Failure, Https, NamedGroup, Settings, Token};
use rcgen::{PKCS_ECDSA_P256_SHA256, PKCS_ED25519};
use rustls::crypto::aws_lc_rs::kx_group;
use server::{Plan, Reply, Server, TOKEN, reply};
use std::{
    io::Read,
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};

fn fine(_: &server::Seen) -> Reply {
    reply(200, "", b"{}")
}
/// Why no connection was made, once it is sure that nothing was sent.
fn refused(server: &Server, settings: &Settings) -> String {
    let https = server.https(settings);
    https.request("GET", "/versions", None).unwrap_err();
    assert_eq!(server.count(), 0, "the token left");
    match https.last_failure() {
        Some(Failure::Tls(why)) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_strongest_group_of_both_is_agreed_on() {
    let both = vec![kx_group::X25519MLKEM768, kx_group::SECP384R1MLKEM1024];
    for (groups, expected) in [
        (both, NamedGroup::secp384r1MLKEM1024),
        (vec![kx_group::X25519MLKEM768, kx_group::X25519], NamedGroup::X25519MLKEM768),
    ] {
        let server = Server::of(Plan { groups, ..Plan::default() }, fine);
        let https = server.https(&server.settings());
        assert_eq!(https.key_exchange(), None);
        https.request("GET", "/versions", None).unwrap();
        // Both ends say it, from the handshake.
        assert_eq!(https.key_exchange(), Some(expected));
        assert_eq!(server.seen()[0].group, expected);
    }
}

#[test]
fn a_server_without_a_hybrid_group_is_refused_unless_the_host_accepts_it() {
    let groups = vec![kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1];
    let server = Server::of(Plan { groups, ..Plan::default() }, fine);
    let settings = server.settings();
    assert!(refused(&server, &settings).contains("no key exchange"));
    let settings = Settings { accept_classical_key_exchange: true, ..settings };
    let https = server.https(&settings);
    https.request("GET", "/versions", None).unwrap();
    // The one classical curve that still stands.
    assert_eq!(https.key_exchange(), Some(NamedGroup::secp384r1));
    assert_eq!(server.seen()[0].group, NamedGroup::secp384r1);
}

/// The extension of this kind in the first message of a client.
fn extension(hello: &[u8], kind: u16) -> Vec<u8> {
    let number = |at: usize| usize::from(u16::from_be_bytes([hello[at], hello[at + 1]]));
    // The headers of the record and of the message, the version, 32 random bytes.
    let mut at = 5 + 4 + 2 + 32;
    at += 1 + usize::from(hello[at]);
    at += 2 + number(at);
    at += 1 + usize::from(hello[at]);
    at += 2;
    loop {
        let (found, length) = (number(at), number(at + 2));
        at += 4;
        if found == usize::from(kind) {
            return hello[at..at + length].to_vec();
        }
        at += length;
    }
}

/// A server may take any group that came with a share: only the strongest has one, even
/// when a classical group is accepted. No version is offered but TLS 1.3.
#[test]
fn the_first_message_lets_no_server_settle_for_less() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        let mut head = [0; 5];
        tcp.read_exact(&mut head).unwrap();
        let mut rest = vec![0; usize::from(u16::from_be_bytes([head[3], head[4]]))];
        tcp.read_exact(&mut rest).unwrap();
        [&head[..], &rest].concat()
    });
    let settings = Settings { accept_classical_key_exchange: true, ..Settings::default() };
    let token = Token::new(TOKEN.to_owned()).unwrap();
    let https = Https::new(&format!("https://127.0.0.1:{port}"), &token, &settings).unwrap();
    https.request("GET", "/versions", None).unwrap_err();
    let hello = server.join().unwrap();

    let shares = extension(&hello, 51);
    let (mut at, mut groups) = (2, vec![]);
    while at < shares.len() {
        groups.push(u16::from_be_bytes([shares[at], shares[at + 1]]));
        at += 4 + usize::from(u16::from_be_bytes([shares[at + 2], shares[at + 3]]));
    }
    assert_eq!(groups, [u16::from(NamedGroup::secp384r1MLKEM1024)]);
    assert_eq!(extension(&hello, 43), [2, 3, 4], "TLS 1.3 alone");
}

#[test]
fn a_false_certificate_gets_nothing() {
    let server = Server::start(fine);
    assert!(refused(&server, &Settings::default()).contains("UnknownIssuer"));
    // Another authority of the same name, which signed nothing here.
    let other = Server::start(fine);
    let why = refused(&server, &other.settings());
    assert!(why.contains("certificate"), "{why}");

    let server = Server::of(Plan { names: vec!["other.test".into()], ..Plan::default() }, fine);
    assert!(refused(&server, &server.settings()).contains("not valid for name"));
    let server = Server::of(Plan { expired: true, ..Plan::default() }, fine);
    assert!(refused(&server, &server.settings()).contains("expired"));
}

/// In the handshake, by the key of the server, or in the certificate, by its authority.
#[test]
fn a_weak_signature_counts_only_if_the_host_accepts_it() {
    let of_server = |key| Plan { key, ..Plan::default() };
    let of_authority = |authority| Plan { authority, ..Plan::default() };
    for plan in [of_server(&PKCS_ECDSA_P256_SHA256), of_authority(&PKCS_ECDSA_P256_SHA256)] {
        let server = Server::of(plan, fine);
        let settings = server.settings();
        refused(&server, &settings);
        let settings = Settings { accept_p256_certificates: true, ..settings };
        server.https(&settings).request("GET", "/versions", None).unwrap();
    }
    // No setting accepts this one.
    for plan in [of_server(&PKCS_ED25519), of_authority(&PKCS_ED25519)] {
        let server = Server::of(plan, fine);
        let settings = Settings { accept_p256_certificates: true, ..server.settings() };
        refused(&server, &settings);
    }
}

#[test]
fn a_server_that_never_agrees_on_keys_is_left() {
    // The system takes the connection, and nobody reads it.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("https://{}", listener.local_addr().unwrap());
    let token = Token::new(TOKEN.to_owned()).unwrap();
    let settings = Settings { connect: Duration::from_millis(300), ..Settings::default() };
    let https = Https::new(&address, &token, &settings).unwrap();
    let start = Instant::now();
    https.request("GET", "/versions", None).unwrap_err();
    assert!(matches!(https.last_failure(), Some(Failure::Network(_))));
    assert!(start.elapsed() < Duration::from_secs(3));
}
