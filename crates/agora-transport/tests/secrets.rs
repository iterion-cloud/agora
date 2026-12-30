//! The token and the codes show nowhere. The journal belongs to the whole process.
#![cfg(unix)]
mod server;
use agora_client::Transport;
use agora_transport::{Code, Device, SignIn, Token};
use server::{Server, TOKEN, reply};
use std::sync::Mutex;

struct Journal(Mutex<String>);
impl log::Log for Journal {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        self.0.lock().unwrap().push_str(&format!("{}\n", record.args()));
    }
    fn flush(&self) {}
}
static JOURNAL: Journal = Journal(Mutex::new(String::new()));
/// `ureq` writes the bytes it carries by rows of 16: no line holds a secret whole.
fn carried(journal: &str) -> String {
    let rows = journal.lines().filter(|line| line.len() == 57 && line.is_char_boundary(41));
    rows.map(|line| &line[41..]).collect()
}

#[test]
fn neither_a_token_nor_a_code_shows_in_a_journal_or_an_error() {
    log::set_logger(&JOURNAL).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    const CODE: &str = "iagc_the-code-of-the-owner";
    let mut shown = String::new();

    let server = Server::start(|seen| match seen.path.as_str() {
        "/api/agora/versions" => reply(200, "", b"{}"),
        // The server repeats what it got, in fields of the wrong kind.
        "/api/auth/agora/exchange" => {
            let body = String::from_utf8(seen.body.clone()).unwrap();
            let device = format!(r#"{{"token":"{TOKEN}","device":"{TOKEN}","was":{body}}}"#);
            reply(201, "", device.as_bytes())
        }
        _ => server::Reply::Cut(TOKEN.as_bytes().to_vec()),
    });
    let https = server.https(&server.settings());
    https.request("GET", "/versions", None).unwrap();
    shown += &format!("{https:?}");
    let error = https.request("GET", "/cut", None).unwrap_err();
    let failure = https.last_failure().unwrap();
    shown += &format!("{error:?} {failure:?} {failure}");

    let token = Token::new(TOKEN.to_owned()).unwrap();
    shown += &format!("{token:?}");
    shown += &format!("{:?}", Token::new(format!("{TOKEN}\n")).unwrap_err());
    let code = Code::new(CODE).unwrap();
    shown += &format!("{code:?}");
    let sign_in = SignIn::new(&server.origin(), &server.settings()).unwrap();
    let approval = sign_in.ask(&Device::New("laptop"), None).unwrap();
    let error = approval.redeem(&code).unwrap_err();
    shown += &format!("{} {error:?} {error}", approval.page());

    let journal = JOURNAL.0.lock().unwrap();
    assert!(journal.contains("HEADERS ARE REDACTED"), "the journal holds the requests");
    assert_eq!(carried(&journal), "", "the bytes of the connection");
    let seen = server.seen();
    let sent: serde_json::Value = serde_json::from_slice(&seen.last().unwrap().body).unwrap();
    for secret in [TOKEN, CODE, sent["code_verifier"].as_str().unwrap()] {
        assert!(!journal.contains(secret), "in the journal: {secret}");
        assert!(!shown.contains(secret), "shown: {secret}");
    }
}

#[test]
fn only_the_token_of_a_device_is_one() {
    for text in ["", "iag_", "iagc_code", "pat_abc", "iag_a b", "iag_é", "iag_a\r\nX: y"] {
        assert!(Token::new(text.to_owned()).is_err(), "{text:?}");
    }
    assert!(Token::new(format!("iag_{}", "a".repeat(257))).is_err());
    assert_eq!(Token::new(TOKEN.to_owned()).unwrap().expose(), TOKEN);
}
