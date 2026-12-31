//! The socket, by the side of the daemon.
//!
//! No test starts a program here: until it runs, a process that begins holds the files of this
//! one, and the lock of a daemon that ended with them.

mod fake;

use agora::server::Server;
use fake::{Home, SOON, question};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    os::unix::{
        fs::{PermissionsExt, symlink},
        net::UnixStream,
    },
    thread,
    time::{Duration, Instant},
};

fn ask(home: &Home, line: &str) -> Value {
    let mut stream = UnixStream::connect(home.socket()).unwrap();
    stream.set_read_timeout(Some(SOON)).unwrap();
    stream.write_all(line.as_bytes()).unwrap();
    question(&stream)
}

fn inbox() -> String {
    let ask = json!({"format": "agora.daemon/0", "ask": "agora_inbox", "arguments": {"session": "a-0000"}});
    format!("{ask}\n")
}

#[test]
fn a_question_that_is_not_one_is_told() {
    let home = Home::new();
    let daemon = home.serve();
    let failed = |line: &str| ask(&home, line)["failed"].as_str().unwrap().to_owned();
    assert!(failed("hello\n").contains("not a question"));
    assert!(failed("{\"format\":\"agora.daemon/0\"}\n").contains("not a question"));
    let more = inbox().replacen('{', "{\"later\":1,", 1);
    assert!(failed(&more).contains("not a question"));
    assert!(failed(&inbox().replace("agora_inbox", "agora_decide")).contains("does not know"));
    let next = inbox().replace("agora_inbox", "next").replace("\"a-0000\"", "7");
    assert!(!failed(&next).is_empty());
    // Another version may ask in another shape: only its name is read.
    let later = "{\"format\":\"agora.daemon/1\",\"question\":[]}\n";
    assert!(failed(later).contains("agora.daemon/0"));
    assert!(daemon.asked.lock().unwrap().is_empty());
    assert!(ask(&home, &inbox())["done"].is_object());
}

/// Programs that are slow, silent, too long or gone, all at once.
#[test]
fn a_bad_program_does_not_hold_the_others() {
    let home = Home::new();
    home.serve();
    let start = Instant::now();
    let connect = || UnixStream::connect(home.socket()).unwrap();
    let mut silent: Vec<_> = (0..40).map(|_| connect()).collect();
    let mut dribble = connect();
    let slow = thread::spawn(move || {
        // A byte at a time, well within any limit on one read.
        while start.elapsed() < Duration::from_secs(15) && dribble.write_all(b" ").is_ok() {
            thread::sleep(Duration::from_millis(200));
        }
    });
    let mut long = connect();
    let long = thread::spawn(move || {
        // The daemon stops reading before the end.
        _ = long.write_all(&vec![b'a'; 8 * 1024 * 1024]);
        question(&long)
    });
    for _ in 0..20 {
        let mut gone = connect();
        gone.write_all(inbox().as_bytes()).unwrap();
        drop(gone);
        assert!(ask(&home, &inbox())["done"].is_object());
    }
    assert!(start.elapsed() < Duration::from_secs(4), "the others waited");
    assert!(long.join().unwrap()["failed"].as_str().unwrap().contains("too long"));
    // Each of them is let go in the end.
    for stream in &mut silent {
        stream.set_read_timeout(Some(SOON)).unwrap();
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    }
    slow.join().unwrap();
    assert!(start.elapsed() < Duration::from_secs(12), "a slow program was not let go");
}

#[test]
fn programs_are_counted() {
    let home = Home::new();
    home.serve();
    let silent: Vec<_> = (0..256).map(|_| UnixStream::connect(home.socket()).unwrap()).collect();
    let refused = ask(&home, &inbox());
    assert!(refused["failed"].as_str().unwrap().contains("too many"), "{refused}");
    drop(silent);
    fake::until("a free place", || ask(&home, &inbox())["done"].is_object());
}

#[test]
fn the_folder_belongs_to_the_account() {
    let kind = |home: &Home| Server::open(&home.socket()).err().map(|e| e.kind());
    let home = Home::new();
    let folder = home.socket().parent().unwrap().to_owned();
    let server = Server::open(&home.socket()).unwrap();
    assert_eq!(fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(kind(&home), Some(ErrorKind::AddrInUse));
    // The socket of a daemon that ended is still there.
    drop(server);
    assert!(home.socket().exists());
    assert_eq!(kind(&home), None);

    fs::set_permissions(&folder, PermissionsExt::from_mode(0o750)).unwrap();
    assert_eq!(kind(&home), Some(ErrorKind::PermissionDenied));

    let linked = Home::new();
    let target = linked.path().join("elsewhere");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, PermissionsExt::from_mode(0o700)).unwrap();
    let folder = linked.socket().parent().unwrap().to_owned();
    fs::create_dir_all(folder.parent().unwrap()).unwrap();
    symlink(&target, &folder).unwrap();
    assert_eq!(kind(&linked), Some(ErrorKind::PermissionDenied));
}

/// `agora stop` and `agora status` take the lock for an instant, to know whether a daemon runs.
#[test]
fn a_start_waits_for_a_command_that_looks() {
    let home = Home::new();
    home.agent("helper");
    let folder = File::open(home.folder_of("helper")).unwrap();
    folder.try_lock_shared().unwrap();
    let looks = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        drop(folder);
    });
    Server::open(&home.socket()).unwrap();
    looks.join().unwrap();
}

#[test]
fn only_a_socket_is_replaced() {
    let home = Home::new();
    drop(Server::open(&home.socket()).unwrap());
    fs::remove_file(home.socket()).unwrap();
    fs::write(home.socket(), "someone's").unwrap();
    assert_eq!(Server::open(&home.socket()).err().unwrap().kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read(home.socket()).unwrap(), b"someone's");
    // A second daemon leaves the socket of the first alone.
    fs::remove_file(home.socket()).unwrap();
    let first = Server::open(&home.socket()).unwrap();
    assert!(Server::open(&home.socket()).is_err());
    UnixStream::connect(home.socket()).unwrap();
    drop(first);
}
