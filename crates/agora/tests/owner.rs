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
        fd::AsRawFd,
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
    assert_eq!((code, out.as_str()), (Some(0), "first: off. Start `agora up`\n"), "{said}");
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
#[test]
fn a_stop_needs_no_thread() {
    let home = Home::new();
    let first = home.serve_as("first");
    let mut command = Command::new("prlimit");
    command.args(["--nproc=1:1", env!("CARGO_BIN_EXE_agora"), "stop"]);
    command.env("HOME", home.path()).current_dir(home.path());
    let (code, out, said) = says(command);
    assert_eq!(code, Some(0), "{said}");
    assert!(out.starts_with("first: stopped\n"), "{out}");
    assert!(first.stops.load(Relaxed) == 1 && home.folder_of("first").join("stop").exists());
}

#[test]
fn an_agent_that_does_not_run_starts_stopped() {
    let home = Home::new();
    let (code, _, said) = says(home.bare(&["stop"]));
    assert!(code == Some(1) && said.contains("has no agent yet"), "{said}");
    home.agent("first");
    let (code, out, _) = says(home.bare(&["status"]));
    assert_eq!((code, out.as_str()), (Some(0), "first: off. Start `agora up`\n"));

    let (code, out, _) = says(home.bare(&["stop"]));
    assert_eq!(code, Some(0));
    assert!(out.starts_with("first: stopped. `agora up` does not run"), "{out}");
    let order = fs::metadata(home.folder_of("first").join("stop")).unwrap();
    assert_eq!(order.permissions().mode() & 0o777, 0o600);
    let (_, out, _) = says(home.bare(&["status"]));
    assert_eq!(out, "first: off, and stopped. Start `agora up`\n");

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
#[test]
fn a_daemon_that_takes_no_connection_is_not_waited_for() {
    let home = Home::new();
    home.agent("helper");
    let place = home.folder_of("helper").join("daemon.sock");
    let socket = socket(AddressFamily::Unix, SockType::Stream, SockFlag::empty(), None).unwrap();
    bind(socket.as_raw_fd(), &UnixAddr::new(&place).unwrap()).unwrap();
    listen(&socket, Backlog::new(0).unwrap()).unwrap();
    let _first = UnixStream::connect(&place).unwrap();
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
        assert_eq!(code, Some(0), "{said}");
        out
    };
    let lines = [
        "first: runs, stopped",
        "  the stop is not on the disk: it holds as long as `agora up` runs",
        "  its token ends in 3 days",
        "  a welcome does not open",
        "  helper-home (home): follows",
        "  release-room: paused: the relay refuses it",
    ];
    assert_eq!(told(&status), lines.join("\n") + "\n");

    let life = Life::Fell(words("the vault is locked"));
    let plain = Status { life, stopped: false, unsaved: false, channels: vec![], ..status };
    let plain = Status { troubles: vec![], token_ends: ends(now - 1), ..plain };
    let out = told(&plain);
    assert!(out.starts_with("first: fell, and tries again: the vault is locked\n"), "{out}");
    assert!(out.contains("its token has ended"), "{out}");
    // Nothing is said of one that lasts.
    for token_ends in [None, ends(now + 90 * 86_400)] {
        assert_eq!(told(&Status { token_ends, ..plain.clone() }).lines().count(), 1);
    }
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
