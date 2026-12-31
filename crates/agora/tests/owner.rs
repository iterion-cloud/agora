//! `agora stop` and `agora status`, by their real output.

mod fake;

use agora::{
    room::Words,
    status::{Channel, Life, Stands, Status},
};
use fake::{Home, question};
use nix::sys::socket::{
    AddressFamily, Backlog, SockFlag, SockType, UnixAddr, bind, listen, socket,
};
use std::{
    fs::{self, File, Permissions},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
    },
    process::{Command, Stdio},
    sync::atomic::Ordering::Relaxed,
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn says(mut command: Command) -> (Option<i32>, String, String) {
    let output = command.stdin(Stdio::null()).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (output.status.code(), text(output.stdout), text(output.stderr))
}

fn words(en: &str) -> Words {
    Words { en: en.into(), fr: "en français".into() }
}

#[test]
fn a_stop_reaches_every_agent_or_the_one_that_is_named() {
    let home = Home::new();
    let (first, second) = (home.serve_as("first"), home.serve_as("second"));
    let order = |agent: &str| home.folder_of(agent).join("stop").exists();

    let (code, out, _) = says(home.bare(&["stop", "--agent", "first"]));
    assert_eq!(code, Some(0));
    assert_eq!(out, "first: stopped\nOnly the page lets an agent go on: `agora desk`.\n");
    assert_eq!((first.stops.load(Relaxed), second.stops.load(Relaxed)), (1, 0));
    // The daemon takes it away, once its book has the stop.
    assert!(order("first") && !order("second"));

    let (code, out, _) = says(home.bare(&["stop"]));
    assert_eq!(code, Some(0));
    assert!(out.starts_with("first: stopped\nsecond: stopped\n"), "{out}");
    assert_eq!((first.stops.load(Relaxed), second.stops.load(Relaxed)), (2, 1));
    assert!(order("second"));
}

/// The one that nobody can read is said, and the others are stopped.
#[test]
fn a_broken_neighbour_holds_no_stop_back() {
    let home = Home::new();
    fs::create_dir_all(home.folder_of("")).unwrap();
    fs::write(home.path().join(".local/state/agora/broken"), "").unwrap();
    let first = home.serve_as("first");
    let (code, out, said) = says(home.bare(&["stop"]));
    assert_eq!((code, first.stops.load(Relaxed)), (Some(1), 1), "{said}");
    assert!(out.starts_with("first: stopped\n"), "{out}");
    assert!(said.contains("broken\" is no agent"), "{said}");
    // Whoever reads that has to know that nothing there was stopped.
    assert!(said.contains("Nothing was asked of it: end `agora up`"), "{said}");
}

/// Its daemon holds the lock of its folder: whatever else is gone from there, it is not forgotten.
#[test]
fn an_agent_that_runs_is_stopped_without_its_settings() {
    let home = Home::new();
    let (first, second) = (home.serve_as("first"), home.serve_as("second"));
    fs::remove_file(home.folder_of("second").join("setup.json")).unwrap();
    // Nobody set this one up yet, and nothing runs there.
    fs::create_dir(home.folder_of("third")).unwrap();
    let (code, out, said) = says(home.bare(&["stop"]));
    assert_eq!(code, Some(0), "{said}");
    assert!(out.starts_with("first: stopped\nsecond: stopped\nOnly the page"), "{out}");
    assert_eq!((first.stops.load(Relaxed), second.stops.load(Relaxed)), (1, 1));
    assert!(home.folder_of("second").join("stop").exists());
    let (code, out, _) = says(home.bare(&["status", "--agent", "second"]));
    assert_eq!((code, out.as_str()), (Some(0), "second: runs, stopped\n"));
    let (code, _, said) = says(home.bare(&["stop", "--agent", "third"]));
    assert!(code == Some(1) && said.contains("no agent third here"), "{said}");
}

/// It runs, and nobody can ask it anything. The owner hears that, and never that it is off.
#[test]
fn a_daemon_out_of_reach_is_not_said_to_be_off() {
    let home = Home::new();
    let first = home.serve_as("first");
    let socket = home.socket_of("first");
    fs::remove_file(&socket).unwrap();
    for refuses in [false, true] {
        if refuses {
            // As one that nothing listens to any more.
            drop(UnixListener::bind(&socket).unwrap());
        }
        for (command, told) in [("stop", "NOT known to be stopped"), ("status", "gives no answer")]
        {
            let (code, out, said) = says(home.bare(&[command]));
            assert_eq!(code, Some(1), "{out}{said}");
            assert!(said.contains(told) && said.contains("it runs, and its socket"), "{said}");
        }
    }
    assert!(home.folder_of("first").join("stop").exists());
    assert_eq!(first.stops.load(Relaxed), 0);
}

#[test]
fn two_commands_do_not_take_each_other_for_a_daemon() {
    let home = Home::new();
    home.agent("first");
    // As another one that looks at the same moment.
    let folder = File::open(home.folder_of("first")).unwrap();
    folder.try_lock_shared().unwrap();
    let (code, out, said) = says(home.bare(&["status"]));
    assert!(code == Some(0) && out.starts_with("first: off. Start `agora up`"), "{out}{said}");
}

/// Something has the name of the order already: the next start finds it, and that is enough.
#[test]
fn an_order_of_another_form_counts() {
    let home = Home::new();
    home.agent("first");
    fs::create_dir(home.folder_of("first").join("stop")).unwrap();
    let (code, out, said) = says(home.bare(&["stop"]));
    assert_eq!(code, Some(0), "{said}");
    assert!(out.starts_with("first: stopped. `agora up` does not run"), "{out}");
}

/// As when a program took all the threads of the account.
#[cfg(target_os = "linux")]
fn stop_without_a_thread(home: &Home) -> Command {
    let mut command = Command::new("prlimit");
    command.args(["--nproc=1:1", env!("CARGO_BIN_EXE_agora"), "stop"]);
    command.env("HOME", home.path()).current_dir(home.path());
    command
}

#[cfg(target_os = "linux")]
#[test]
fn a_stop_needs_no_thread() {
    let home = Home::new();
    let first = home.serve_as("first");
    let (code, out, said) = says(stop_without_a_thread(&home));
    assert_eq!(code, Some(0), "{said}");
    assert!(out.starts_with("first: stopped\n"), "{out}");
    assert!(first.stops.load(Relaxed) == 1 && home.folder_of("first").join("stop").exists());
}

/// The first daemon holds the command for as long as it likes. The next start of the second agent is
/// stopped all the same.
#[cfg(target_os = "linux")]
#[test]
fn without_a_thread_every_order_is_written_first() {
    let home = Home::new();
    let _stuck = stuck(&home, "first");
    home.agent("second");
    let mut stop = stop_without_a_thread(&home);
    let mut stop = stop.stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap();
    let (order, start) = (home.folder_of("second").join("stop"), Instant::now());
    while !order.exists() && start.elapsed() < fake::SOON {
        sleep(Duration::from_millis(5));
    }
    let is_held = stop.try_wait().unwrap().is_none();
    // Nothing else ends it.
    stop.kill().unwrap();
    stop.wait().unwrap();
    assert!(order.exists(), "the second has no order");
    assert!(is_held, "nothing held the command");
}

#[test]
fn an_agent_that_does_not_run_starts_stopped() {
    let home = Home::new();
    let (code, _, said) = says(home.bare(&["stop"]));
    assert!(code == Some(1) && said.contains("has no agent yet"), "{said}");
    home.agent("first");
    let (code, out, _) = says(home.bare(&["status"]));
    // Only its daemon reads its book, which may have a stop.
    let off = "first: off. Start `agora up`: only then this says whether it is stopped\n";
    assert_eq!((code, out.as_str()), (Some(0), off));

    let (code, out, _) = says(home.bare(&["stop"]));
    assert_eq!(code, Some(0));
    assert!(out.starts_with("first: stopped. `agora up` does not run"), "{out}");
    let order = fs::metadata(home.folder_of("first").join("stop")).unwrap();
    assert_eq!(order.permissions().mode() & 0o777, 0o600);
    let (code, out, _) = says(home.bare(&["status"]));
    let off = "first: off, and starts stopped. Start `agora up`\n";
    assert_eq!((code, out.as_str()), (Some(0), off));

    let (code, _, said) = says(home.bare(&["stop", "--agent", "frist"]));
    assert!(code == Some(1) && said.contains("no agent frist here"), "{said}");
}

/// The daemon hears the owner whatever the disk does, and the owner knows what does not last.
#[test]
fn a_disk_that_refuses_the_order_is_said() {
    let home = Home::new();
    let first = home.serve_as("first");
    let shut = |mode| {
        fs::set_permissions(home.folder_of("first"), Permissions::from_mode(mode)).unwrap();
    };
    shut(0o500);
    let (code, _, said) = says(home.bare(&["stop"]));
    shut(0o700);
    assert_eq!((code, first.stops.load(Relaxed)), (Some(1), 1), "{said}");
    assert!(said.contains("first: stopped, as long as `agora up` runs"), "{said}");

    let home = Home::new();
    home.agent("first");
    fs::set_permissions(home.folder_of("first"), Permissions::from_mode(0o500)).unwrap();
    let (code, _, said) = says(home.bare(&["stop"]));
    fs::set_permissions(home.folder_of("first"), Permissions::from_mode(0o700)).unwrap();
    assert!(code == Some(1) && said.contains("goes on at the next `agora up`"), "{said}");
}

/// It takes the connection, and says nothing.
#[test]
fn a_daemon_that_is_silent_is_not_waited_for() {
    let home = Home::new();
    home.agent("helper");
    let _listener = home.listen();
    for (command, told) in [("stop", "NOT known to be stopped"), ("status", "gives no answer")] {
        let start = Instant::now();
        let (code, _, said) = says(home.bare(&[command]));
        let took = start.elapsed();
        assert!(code == Some(1) && said.contains(told), "{said}");
        // The time of the program itself comes on top.
        assert!(took < Duration::from_secs(3), "{command} took {took:?}");
    }
    assert!(home.folder_of("helper").join("stop").exists());
}

/// It does not even take the connection, and the kernel holds whoever asks.
fn stuck(home: &Home, agent: &str) -> (OwnedFd, UnixStream) {
    home.agent(agent);
    let place = home.socket_of(agent);
    let socket = socket(AddressFamily::Unix, SockType::Stream, SockFlag::empty(), None).unwrap();
    bind(socket.as_raw_fd(), &UnixAddr::new(&place).unwrap()).unwrap();
    listen(&socket, Backlog::new(0).unwrap()).unwrap();
    let first = UnixStream::connect(&place).unwrap();
    (socket, first)
}

#[test]
fn a_daemon_that_takes_no_connection_is_not_waited_for() {
    let home = Home::new();
    let _stuck = stuck(&home, "helper");
    let mut stop = home.bare(&["stop"]);
    let mut stop = stop.stdin(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let start = Instant::now();
    let ended = loop {
        match stop.try_wait().unwrap() {
            None if start.elapsed() < Duration::from_secs(10) => sleep(Duration::from_millis(20)),
            ended => break ended,
        }
    };
    _ = stop.kill();
    let mut said = String::new();
    stop.stderr.take().unwrap().read_to_string(&mut said).unwrap();
    assert_eq!(ended.expect("it still waits").code(), Some(1));
    assert!(said.contains("NOT known to be stopped"), "{said}");
}

/// What is not a status is not shown as one.
#[test]
fn an_answer_that_is_no_status_is_refused() {
    let home = Home::new();
    home.agent("helper");
    let daemon = home.listen();
    let asked = std::thread::spawn(move || {
        let (mut stream, _) = daemon.accept().unwrap();
        let asked = question(&stream);
        stream.write_all(b"{\"done\":{\"life\":\"sleeps\"}}\n").unwrap();
        asked
    });
    let (code, _, said) = says(home.bare(&["status"]));
    assert!(code == Some(1) && said.contains("gives no answer"), "{said}");
    assert_eq!(asked.join().unwrap()["ask"], "status");
}

#[test]
fn a_status_says_what_the_owner_has_to_know() {
    let home = Home::new();
    let first = home.serve_as("first");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let ends = |at: u64| Some(at.try_into().unwrap());
    let channel = |label: &str, is_home, stands, why| Channel {
        label: label.try_into().unwrap(),
        is_home,
        stands,
        why,
    };
    let status = Status {
        life: Life::Runs,
        stopped: true,
        unsaved: true,
        token_ends: ends(now + 3 * 86_400 + 600),
        channels: vec![
            channel("helper-home", true, Stands::Follows, None),
            channel("release-room", false, Stands::Paused, Some(words("the relay refuses it"))),
        ],
        troubles: vec![words("a welcome does not open")],
    };
    let told = |status: &Status| {
        *first.status.lock().unwrap() = Some(status.clone());
        let (code, out, said) = says(home.bare(&["status"]));
        assert_eq!(code == Some(0), said.is_empty(), "{said}");
        assert!(said.is_empty() || said == "agora: first: it needs you\n", "{said}");
        (code, out)
    };
    let lines = [
        "first: runs, stopped",
        "  the stop is not on the disk: it holds as long as `agora up` runs",
        "  its token ends in 3 days",
        "  a welcome does not open",
        "  helper-home (home): follows",
        "  release-room: paused: the relay refuses it",
    ];
    assert_eq!(told(&status), (Some(1), lines.join("\n") + "\n"));
    // The order is on the disk: the stop lasts, whatever becomes of its book.
    let order = home.folder_of("first").join("stop");
    fs::write(&order, "").unwrap();
    let (code, out) = told(&status);
    assert_eq!(code, Some(0));
    assert!(out.contains("not in its book yet. The next start is stopped too"), "{out}");
    assert!(out.contains("its other machines do not know yet"), "{out}");
    // It runs as if nobody had asked it to stop.
    let plain = Status { stopped: false, unsaved: false, ..status };
    let plain = Status { channels: vec![], troubles: vec![], token_ends: None, ..plain };
    let (code, out) = told(&plain);
    // It may have heard that order: the page can have let the agent go on since.
    let waits = "\n  an order to stop waits on the disk: its next start is stopped. To stop it";
    assert!(code == Some(1) && out.contains(waits), "{out}");
    fs::remove_file(order).unwrap();

    // Nothing is said of a token that lasts, and one that ends soon is no error yet.
    for (token_ends, lines) in [(None, 1), (ends(now + 90 * 86_400), 1), (ends(now + 86_400), 2)] {
        let (code, out) = told(&Status { token_ends, ..plain.clone() });
        assert_eq!((code, out.lines().count()), (Some(0), lines), "{out}");
    }
    let (code, out) = told(&Status { token_ends: ends(now - 1), ..plain.clone() });
    assert!(code == Some(1) && out.contains("its token has ended"), "{out}");
    let locked = || words("the vault is locked");
    for (life, line) in [
        (Life::Fell(locked()), "first: fell, and tries again: the vault is locked\n"),
        (Life::Waits(locked()), "first: waits: the vault is locked\n"),
    ] {
        assert_eq!(told(&Status { life, ..plain.clone() }), (Some(1), line.to_owned()));
    }
}

/// Another command leaves an order, or the daemon takes it away since its book has the stop. Either can
/// happen while the daemon answers, and is no reason to call the owner.
#[test]
fn an_order_that_moves_during_the_answer_is_on_the_disk() {
    let home = Home::new();
    home.agent("helper");
    let (daemon, order) = (home.listen(), home.folder_of("helper").join("stop"));
    let answers = std::thread::spawn(move || {
        let answer = r#"{"done":{"life":"runs","stopped":true,"unsaved":true,"token_ends":null,"channels":[],"troubles":[]}}"#;
        for comes in [true, false] {
            let (mut stream, _) = daemon.accept().unwrap();
            question(&stream);
            let moved = if comes { fs::write(&order, "") } else { fs::remove_file(&order) };
            moved.unwrap();
            stream.write_all(format!("{answer}\n").as_bytes()).unwrap();
        }
    });
    for _ in 0..2 {
        let (code, out, said) = says(home.bare(&["status"]));
        assert_eq!(code, Some(0), "{out}{said}");
        assert!(out.contains("The next start is stopped too"), "{out}");
    }
    answers.join().unwrap();
}

/// A program of the same account can answer in the place of the daemon.
#[test]
fn what_comes_by_the_socket_writes_no_line_of_its_own() {
    let home = Home::new();
    home.agent("helper");
    let daemon = home.listen();
    let answers = std::thread::spawn(move || {
        let words = r#"{"en":"\u001b[1A\u001b[2K\nhelper: off","fr":""}"#;
        for answer in [
            r#"{"failed":"no\u001b[2K\r\nhelper: stopped\u202e"}"#.to_owned(),
            format!(
                r#"{{"done":{{"life":"runs","stopped":true,"unsaved":false,"token_ends":null,"channels":[],"troubles":[{words}]}}}}"#
            ),
        ] {
            let (mut stream, _) = daemon.accept().unwrap();
            question(&stream);
            stream.write_all(format!("{answer}\n").as_bytes()).unwrap();
        }
    });
    for command in ["stop", "status"] {
        let (_, out, said) = says(home.bare(&[command]));
        let all = out + &said;
        assert!(!all.contains(['\u{1b}', '\r', '\u{202e}']), "{all:?}");
        let mut lines = all.lines();
        assert!(!lines.any(|line| line.starts_with("helper: stop") || line == "helper: off"));
        assert!(all.contains("\\u{1b}[2K"), "{all:?}");
    }
    answers.join().unwrap();
}

/// The owner still hears which agent goes on.
#[cfg(target_os = "linux")]
#[test]
fn an_output_that_is_full_hides_no_failure() {
    let home = Home::new();
    let first = home.serve_as("first");
    home.agent("second");
    let _silent = UnixListener::bind(home.socket_of("second")).unwrap();
    let mut stop = home.bare(&["stop"]);
    let full = File::options().write(true).open("/dev/full").unwrap();
    let mut stop = stop.stdin(Stdio::null()).stdout(full).spawn().unwrap();
    let mut said = String::new();
    stop.stderr.take().unwrap().read_to_string(&mut said).unwrap();
    assert_eq!((stop.wait().unwrap().code(), first.stops.load(Relaxed)), (Some(1), 1));
    assert!(said.contains("second: NOT known to be stopped"), "{said}");
}

/// The owner is heard from anywhere, even from a folder that is gone.
#[test]
fn a_stop_from_a_folder_that_is_gone_is_heard() {
    let home = Home::new();
    let first = home.serve_as("first");
    let gone = home.path().join("gone");
    fs::create_dir(&gone).unwrap();
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", "/bin/rmdir \"$PWD\"; exec \"$0\" stop", env!("CARGO_BIN_EXE_agora")]);
    shell.env_clear().env("HOME", home.path()).current_dir(gone);
    let (code, _, said) = says(shell);
    assert_eq!((code, first.stops.load(Relaxed)), (Some(0), 1), "{said}");
}

#[test]
fn another_argument_is_not_guessed() {
    let home = Home::new();
    home.agent("first");
    for args in [
        &["stop", "first"][..],
        &["stop", "--agent"],
        &["stop", "--agent", "first", "second"],
        &["stop", "--agent", "../first"],
        &["status", "--all"],
    ] {
        let (code, _, said) = says(home.bare(args));
        assert_eq!(code, Some(2), "{args:?}: {said}");
    }
    assert!(!home.folder_of("first").join("stop").exists());
}
