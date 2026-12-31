//! A device, from its folder to its keepers, and the approval of its owner.
#![cfg(feature = "daemon")]
mod bench;
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/crowd/mod.rs"]
mod crowd;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
#[path = "../../agora-transport/tests/server/mod.rs"]
mod server;
use agora::{
    host::{Asking, Host, Line, NotGranted, Secret, approve, vault_of},
    room::Standing,
    up::{Down, Setup, keep_token},
};
use agora_contract::ids::{DeviceId, LogId, Nickname};
use agora_setup::settings::{Address, Error as Unset, Settings, Way};
use agora_transport::{Device, Failure, NoToken, SignIn, Token};
use agora_vault::{Key, Vault};
use bench::{
    TestDesk, homes, inside,
    whole::{GIVEN, Machine, NAME, enrol, until},
};
use crowd::{AGENT, Crowd};
use server::{Reply, Server, TOKEN, reply};
use std::{
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

const SHORT: (Duration, Duration) = (Duration::from_millis(20), Duration::from_millis(80));
const LONG: (Duration, Duration) = (Duration::from_secs(60), Duration::from_secs(60));

fn given(byte: u8) -> Secret {
    Secret::Given([byte; 32].into())
}
fn open(folder: &Path) -> Result<Host, Down> {
    Host::open(folder, NAME.into(), given(GIVEN[0]))
}
/// Whatever ends a test, the device ends too: its scope waits for it.
struct Ends<'a>(&'a Line);
impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.0.stop();
        self.0.control().stop();
    }
}
/// What the page leaves last, for the device of this vault.
fn settle(setup: &Setup) {
    let settings = Settings {
        relay: "https://iterion.example.org/api/agora".to_owned().try_into().unwrap(),
        account: "account".to_owned().try_into().unwrap(),
        device: setup.device.clone(),
        organisation: setup.organisation,
        directory: setup.directory.clone(),
        vault: Way::Keyring,
        token_ends: None,
    };
    settings.write(&setup.state).unwrap();
}

#[test]
fn a_device_opens_by_its_settings_its_name_and_its_secret() {
    let crowd = Crowd::new();
    let state = tempfile::tempdir().unwrap();
    let folder = state.path().join("helper");
    let setup = enrol(&crowd, AGENT, &folder);
    assert!(matches!(open(&folder), Err(Down::Settings(Unset::Absent))));
    settle(&setup);
    let helper = Nickname::try_from("helper").unwrap();
    assert_eq!(vault_of(&helper), NAME);
    let host = open(&folder).unwrap();
    assert_eq!(host.settings().device, setup.device);

    // The key of a store is drawn once, and is there at the next opening.
    let book = host.key("book").unwrap();
    assert_eq!(*book, *open(&folder).unwrap().key("book").unwrap());
    assert_ne!(*book, *host.key("another").unwrap());

    let other = |name: &str, secret| Host::open(&folder, name.into(), secret);
    let shut = |opened| matches!(opened, Err(Down::Vault(agora_vault::Error::Authentication)));
    assert!(shut(other(NAME, given(8))));
    // The vault of another agent does not pass for this one.
    assert!(shut(other("agent other", given(GIVEN[0]))));
    let mut vault = Vault::open(&folder.join("vault"), NAME, Key::Given(&GIVEN)).unwrap();
    let token = Token::new("iag_test".to_owned()).unwrap();
    keep_token(&mut vault, crowd.id(0).device, &token).unwrap();
    drop(vault);
    assert!(matches!(open(&folder), Err(Down::Device)));
    assert_eq!(format!("{:?}", given(GIVEN[0])), "Secret(hidden)");
}

/// It falls by an error, then by a panic, then runs. What wakes its keepers reaches the start of
/// now, and a stop ends it.
#[test]
fn a_device_that_falls_starts_again() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let log = a.place.log.clone();
    let mut alice = inside(&crowd.g, &a);
    alice.settle();
    let state = tempfile::tempdir().unwrap();
    let folder = state.path().join("helper");
    let setup = enrol(&crowd, AGENT, &folder);
    settle(&setup);
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    let (host, line) = (open(&folder).unwrap(), Arc::new(Line::new()));
    let (first, stir) = (line.control(), line.stir());
    let starts = AtomicUsize::new(0);
    thread::scope(|scope| {
        let _ends = Ends(&line);
        let runs = scope.spawn(|| {
            let connect = |_: &Token| match starts.fetch_add(1, SeqCst) {
                0 => Err(Token::new(String::new()).unwrap_err()),
                1 => panic!("as a program with a defect does"),
                _ => Ok(agent.direct()),
            };
            host.run_by(&agent.desk, &line, connect, SHORT);
        });
        until("the key packages", || bench::whole::stock(&agent).last_resort);
        assert!(line.why().is_none() && starts.load(SeqCst) == 3);
        assert!(!Arc::ptr_eq(&first, &line.control()), "it asks a start that has ended");
        let to = std::slice::from_ref(&agent.setup.device);
        alice.keeper.as_mut().unwrap().invite(&alice.way, to).unwrap().unwrap();
        alice.settle();
        stir(&log);
        agent.until("it is in", |book| book.standing() == Some(&Standing::Follows));
        line.stop();
        until("the stop reaches it", || runs.is_finished());
        runs.join().unwrap();
        assert_eq!(starts.load(SeqCst), 3);
    });
}

/// A try can take long, as with a keyring that does not answer. Its owner still sees why it does not
/// run.
#[test]
fn a_device_that_tries_again_does_not_run_yet() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let folder = state.path().join("helper");
    let setup = enrol(&crowd, AGENT, &folder);
    settle(&setup);
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    let (host, line) = (open(&folder).unwrap(), Line::new());
    let (tries, opens) = (AtomicUsize::new(0), Mutex::new(()));
    let connect = |_: &Token| match tries.fetch_add(1, SeqCst) {
        0 => Err(Token::new(String::new()).unwrap_err()),
        _ => {
            drop(opens.lock().unwrap());
            Ok(agent.direct())
        }
    };
    thread::scope(|scope| {
        let _ends = Ends(&line);
        let late = opens.lock().unwrap();
        scope.spawn(|| host.run_by(&agent.desk, &line, connect, SHORT));
        until("a second try", || tries.load(SeqCst) == 2);
        assert!(line.why().is_some_and(|why| why.en.contains("the relay cannot be used")));
        drop(late);
        until("it runs", || line.why().is_none());
        line.stop();
    });
}

#[test]
fn a_stop_ends_a_rest_and_comes_before_a_start() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let folder = state.path().join("helper");
    let setup = enrol(&crowd, AGENT, &folder);
    settle(&setup);
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    let host = open(&folder).unwrap();
    let refuse = |_: &Token| Err::<bench::whole::Direct, _>(Token::new(String::new()).unwrap_err());
    let line = Line::new();
    thread::scope(|scope| {
        let _ends = Ends(&line);
        let runs = scope.spawn(|| host.run_by(&agent.desk, &line, refuse, LONG));
        until("it fell", || {
            line.why().is_some_and(|why| why.en.contains("the relay cannot be used"))
        });
        let start = Instant::now();
        line.stop();
        runs.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(5), "the stop waited for the rest");
    });
    // Nothing began on this one.
    let line = Line::new();
    line.stop();
    let starts = AtomicUsize::new(0);
    let counts = |token: &Token| {
        starts.fetch_add(1, SeqCst);
        refuse(token)
    };
    host.run_by(&agent.desk, &line, counts, SHORT);
    assert_eq!(starts.load(SeqCst), 0, "it started after its stop");
}

/// What was asked before the first start is for that start.
#[test]
fn the_first_start_answers_what_was_asked_before() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let folder = state.path().join("helper");
    let setup = enrol(&crowd, AGENT, &folder);
    settle(&setup);
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    let (host, line) = (open(&folder).unwrap(), Line::new());
    let nowhere = LogId::try_from("0".repeat(32)).unwrap();
    let asked = line.control().decide(&nowhere, agora::keeper::Decision::Forget);
    thread::scope(|scope| {
        let _ends = Ends(&line);
        scope.spawn(|| host.run_by(&agent.desk, &line, |_: &Token| Ok(agent.direct()), LONG));
        let answer = asked.recv_timeout(Duration::from_secs(20));
        line.stop();
        assert!(answer.expect("an answer").is_err());
    });
}

// The approval.

const PATH: &str = "/api/auth/agora/exchange";

fn device() -> DeviceId {
    DeviceId::try_from("ab".repeat(16)).unwrap()
}
fn asking(server: &Server, account: &str) -> Asking {
    let sign_in = SignIn::new(&server.origin(), &server.settings()).unwrap();
    let account = Some(account.to_owned().try_into().unwrap());
    Asking::new(&sign_in, &Device::Known(&device()), account).unwrap()
}
/// The browser of the owner, that approves on this page.
fn browse(page: &str) -> String {
    let (_, query) = page.split_once('?').unwrap();
    let field = |name: &str| {
        let value = query.split('&').find_map(|f| f.strip_prefix(name)?.strip_prefix('='));
        let plain = [("%3A", ":"), ("%2F", "/"), ("%2E", "."), ("%2D", "-"), ("%5F", "_")];
        plain.iter().fold(value.unwrap().to_owned(), |text, (code, sign)| text.replace(code, sign))
    };
    let place = field("redirect_uri");
    let place = place.strip_prefix("http://").unwrap().trim_end_matches('/');
    let mut tcp = TcpStream::connect(place).unwrap();
    let state = field("state");
    write!(tcp, "GET /?code=iagc_a-code&state={state} HTTP/1.1\r\n\r\n").unwrap();
    let mut answer = String::new();
    tcp.read_to_string(&mut answer).unwrap();
    answer
}
fn granted() -> String {
    let device = device();
    format!(
        r#"{{"token":"{TOKEN}","device":"{device}","account":"camille","org_id":"exemple","expires_at":null}}"#
    )
}
fn soon() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

#[test]
fn an_approval_gives_the_token_of_the_account_that_was_expected() {
    // The server is busy once, and the same code still counts.
    let calls = AtomicUsize::new(0);
    let server = Server::start(move |seen| {
        assert_eq!(seen.path, PATH);
        match calls.fetch_add(1, SeqCst) {
            0 => reply(429, "Retry-After: 1\r\n", br#"{"error":"rate limit"}"#),
            _ => reply(201, "", granted().as_bytes()),
        }
    });
    let asking = asking(&server, "camille");
    // Nobody has come yet, and the page still counts.
    let early = asking.wait(Instant::now(), "Merci.");
    assert!(matches!(early, Err(NotGranted::Token(NoToken::TooLate))));
    thread::scope(|scope| {
        let waits = scope.spawn(|| asking.wait(soon(), "Merci."));
        assert!(browse(asking.page()).ends_with("Merci."));
        let granted = waits.join().unwrap().unwrap();
        assert_eq!((granted.token.expose(), granted.device), (TOKEN, device()));
    });
    assert_eq!(server.count(), 2);
}

fn fails_once(how: fn() -> Reply) -> Server {
    let calls = AtomicUsize::new(0);
    Server::start(move |_| match calls.fetch_add(1, SeqCst) {
        0 => how(),
        _ => reply(201, "", granted().as_bytes()),
    })
}
/// The browser of the owner said that all is well: they are not asked again.
#[test]
fn an_approval_outlives_a_server_that_fails() {
    let server = fails_once(|| reply(503, "", b"{}"));
    let asking = asking(&server, "camille");
    thread::scope(|scope| {
        let waits = scope.spawn(|| asking.wait(soon(), "Merci."));
        assert!(browse(asking.page()).ends_with("Merci."));
        assert_eq!(waits.join().unwrap().unwrap().token.expose(), TOKEN);
    });
    assert_eq!(server.count(), 2);
}

#[test]
fn an_approval_outlives_the_time_that_was_given() {
    let server = fails_once(|| reply(429, "Retry-After: 6\r\n", br#"{"error":"rate limit"}"#));
    let asking = asking(&server, "camille");
    thread::scope(|scope| {
        let waits = scope.spawn(|| asking.wait(Instant::now() + Duration::from_secs(5), "Merci."));
        assert!(browse(asking.page()).ends_with("Merci."));
        let answer = waits.join().unwrap();
        let paused =
            |why: &_| matches!(why, NotGranted::Token(NoToken::Failed(Failure::Paused(_))));
        assert!(answer.as_ref().is_err_and(paused), "{answer:?}");
    });
    // The same code still counts.
    assert_eq!(asking.wait(soon(), "Merci.").unwrap().token.expose(), TOKEN);
    assert_eq!(server.count(), 2);
}

#[test]
fn an_approval_by_another_account_gives_nothing() {
    let server = Server::start(|_| reply(201, "", granted().as_bytes()));
    let asking = asking(&server, "robin");
    thread::scope(|scope| {
        let waits = scope.spawn(|| asking.wait(soon(), "Merci."));
        browse(asking.page());
        let answer = waits.join().unwrap();
        assert!(matches!(answer, Err(NotGranted::Account(who)) if who.as_str() == "camille"));
    });
}

#[test]
fn only_an_iterion_can_be_asked() {
    let relay = |address: &str| Address::try_from(address.to_owned()).unwrap();
    let ask = |address: &str| approve(&relay(address), &Device::New("laptop"), None);
    assert!(matches!(ask("https://relay.example.org/agora"), Err(NotGranted::Address)));
    let asking = ask("https://iterion.example.org/api/agora").unwrap();
    assert!(asking.page().starts_with("https://iterion.example.org/agora-auth?"));
}
