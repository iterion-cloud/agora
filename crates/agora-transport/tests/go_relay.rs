//! A real client and HTTPS transport against the Go relay.
//! The Go test supplies a private directory with the loopback address, device
//! token and temporary trust anchor. No sign-in service is involved.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;

use agora_awslc::AwsLc;
use agora_client::{Provider, Transport};
use agora_contract::{
    policy::{Class, Policy, Writers},
    relay::{Audience, Chain, CreateLog, Log, Progress},
};
use agora_transport::{Https, Settings, Token};
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "relay/scripts/test-http.sh supplies the running server"]
fn send_and_read_back() {
    let dir = PathBuf::from(env::var_os("AGORA_TEST_CLIENT_DIR").expect("missing fixture"));
    let address = fs::read_to_string(dir.join("address")).unwrap();
    let token = Token::new(fs::read_to_string(dir.join("token")).unwrap()).unwrap();
    let settings = Settings {
        authorities: vec![fs::read(dir.join("authority.der")).unwrap().into()],
        ..Settings::default()
    };
    let relay = Https::new(&address, &token, &settings).unwrap();

    // Only the device and its local directory are grown by the test helpers.
    // The Go server assigns the channel ID and stores every entry.
    let g = common::Grown::new();
    fs::write(dir.join("device"), g.admin.id.as_str()).unwrap();
    let create = CreateLog { request: common::request(), audience: Audience::Members };
    let body = serde_json::to_vec(&create).unwrap();
    let (status, reply) = relay.request("POST", "/v0/logs", Some(&body)).unwrap();
    assert_eq!(status, 200);
    let log = serde_json::from_slice::<Log>(&reply).unwrap().log;

    let (author, _) = pair::people(&g);
    let policy = Policy {
        channel: log.clone(),
        name: "standalone".to_owned().try_into().unwrap(),
        home: None,
        class: Class::Internal,
        writers: Writers::Everyone,
        admins: vec![g.admin_person.clone()],
        by: g.admin.id.clone(),
        replaces: None,
    };
    let signed = g.admin.authority().policy(&AwsLc, &policy.write().unwrap()).unwrap();
    let provider = Provider::default();
    let group = author.create(&provider, &log, pair::now(&g.ledger), &signed).unwrap();
    let chain = Chain::start(&log);
    let mut device = pair::host(&g, author, log, &chain, provider, group);

    assert_eq!(device.client().pull(&relay).unwrap(), Progress::CaughtUp);
    device.queue(b"one message through the shared relay").unwrap();
    let answer = device.flush_one(&relay).unwrap().unwrap();
    assert_eq!(answer.number.get(), 1);
    // The client settles an entry only after the relay gives it twice alike.
    assert_eq!(device.client().pull(&relay).unwrap(), Progress::More);
    assert_eq!(device.client().pull(&relay).unwrap(), Progress::CaughtUp);
    assert_eq!(device.consume().unwrap().as_deref(), Some("sent"));
    assert!(device.consume().unwrap().is_none());
    assert_eq!(device.client().position().unwrap().number.get(), 1);
    assert!(device.client().waiting().unwrap().is_empty());
}
