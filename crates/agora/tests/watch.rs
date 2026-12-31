//! `agora watch`, by its real output.

mod fake;

use agora::{
    link::Link,
    server::Caller,
    watch::{End, Watch},
};
use agora_contract::ids::Session;
use fake::{Home, Program, question, until};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write, pipe},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{Receiver, channel},
    thread,
    time::{Duration, Instant},
};

daemon!();

fn note(number: u32) -> Value {
    json!({"event": "message", "session": "release-7k3q", "message": format!("release-room#{number}"), "kind": "note"})
}

fn watch(home: &Home, args: &[&str]) -> Program {
    Program::start(home.agora(&[&["watch"], args].concat()))
}

fn number(line: &str) -> u64 {
    let event: Value = serde_json::from_str(line).unwrap();
    event["message"].as_str().unwrap().split_once('#').unwrap().1.parse().unwrap()
}

#[test]
fn every_event_of_the_contract() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../agora-contract/vectors/events.json");
    let cases: Vec<Value> = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let home = Home::new();
    home.serve();
    let (lines, documents) = (watch(&home, &[]), watch(&home, &["--json"]));
    for case in &cases {
        // Each line comes at once, while the watch goes on.
        home.event(&case["event"]);
        assert_eq!(lines.line(), case["line"].as_str().unwrap());
        assert_eq!(serde_json::from_str::<Value>(&documents.line()).unwrap(), case["event"]);
    }
    assert_eq!(cases.len(), 11);
}

#[test]
fn it_asks_for_its_session() {
    let home = Home::new();
    let daemon = home.serve();
    let _one = watch(&home, &["--session", "release-7k3q", "--program", "codex"]);
    until("the question", || !daemon.asked.lock().unwrap().is_empty());
    let asked = daemon.last();
    let session = "release-7k3q";
    assert_eq!(asked.request, json!({"session": session, "after": null, "kept": null}));
    assert_eq!(asked.caller.program.unwrap().as_str(), "codex");
    assert_eq!(asked.caller.folder, home.path().canonicalize().unwrap());
    // It says back what the answer said that it keeps.
    home.event(&note(1));
    until("the next question", || !daemon.asked.lock().unwrap().is_empty());
    let next = daemon.last().request;
    assert_eq!(next, json!({"session": session, "after": 1, "kept": session}));

    let mut gone = watch(&home, &["--session", "gone-0000"]);
    let (code, said) = gone.end();
    assert_eq!(code, Some(1));
    assert!(said.contains("Call agora_join"), "{said}");
    assert_eq!(gone.rest(), [""; 0]);
}

/// The daemon is killed three times while the watch listens. Events come before,
/// during and after.
#[test]
fn a_daemon_that_starts_again_repeats_and_loses_nothing() {
    let home = Home::new();
    let mut daemon = home.daemon();
    let watch = watch(&home, &["--json"]);
    let mut last = 0;
    let mut one = || {
        last += 1;
        home.event(&note(last));
    };
    let mut seen = vec![];
    for _ in 0..3 {
        one();
        one();
        seen.extend([number(&watch.line()), number(&watch.line())]);
        drop(daemon);
        one();
        daemon = home.daemon();
        one();
        seen.extend([number(&watch.line()), number(&watch.line())]);
    }
    assert_eq!(seen, (1..=12).collect::<Vec<_>>());
    drop(daemon);
}

/// The answer is cut in its middle: the watch asks from the same place, and prints
/// an event once.
#[test]
fn it_goes_on_from_the_last_event_it_printed() {
    let home = Home::new();
    let daemon = home.listen();
    let watch = watch(&home, &["--json"]);
    let reply = |after: Value, reply: &str| {
        let (mut stream, _) = daemon.accept().unwrap();
        assert_eq!(question(&stream)["arguments"].get("after").unwrap_or(&Value::Null), &after);
        stream.write_all(reply.as_bytes()).unwrap();
    };
    let heard = |position: u32, event: Value| {
        format!("{}\n", json!({"done": {"position": position, "event": event}}))
    };
    // Nothing came yet, and it has a place to go on from all the same.
    reply(Value::Null, "{\"done\":{\"position\":4}}\n");
    let five = heard(5, note(5));
    reply(json!(4), &five[..five.len() / 2]);
    reply(json!(4), &five[..five.len() - 1]);
    reply(json!(4), &five);
    // A daemon with a defect gives it again, then something older, then no event.
    reply(json!(5), &five);
    reply(json!(5), &heard(3, note(3)));
    reply(json!(5), "{\"done\":{\"position\":2}}\n");
    reply(json!(5), &heard(9, json!({"event": "later", "session": "release-7k3q"})));
    reply(json!(5), &heard(6, note(6)));
    reply(json!(6), &heard(7, note(7)));
    assert_eq!([(); 3].map(|()| number(&watch.line())), [5, 6, 7]);
}

#[test]
fn it_says_when_the_daemon_stays_away() {
    let home = Home::new();
    let link = Link { path: home.socket(), program: None };
    let patience = Duration::from_millis(300);
    let watch = Watch { session: None, json: false, once: false, patience };
    let (mut out, start) = (vec![], Instant::now());
    assert!(matches!(watch.run(&link, &mut out), End::Gone(_)));
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert_eq!(out, b"");
}

/// The daemon may forget an event once its line is out, and not when it gave it.
#[test]
fn an_event_is_heard_once_it_is_printed() {
    let home = Home::new();
    let daemon = home.serve();
    let watch = watch(&home, &["--json", "--session", "release-7k3q", "--program", "codex"]);
    for n in 1..=2 {
        home.event(&note(n));
        assert_eq!(number(&watch.line()), u64::from(n));
    }
    until("both", || daemon.heard.lock().unwrap().len() == 2);
    let caller = daemon.last().caller;
    let Caller { folder, program, above } = &caller;
    assert_eq!(*folder, home.path().canonicalize().unwrap());
    assert_eq!(program.as_ref().unwrap().as_str(), "codex");
    assert_eq!(above[0].id, std::process::id());
    let session: Session = "release-7k3q".to_owned().try_into().unwrap();
    let heard = |position| (caller.clone(), Some(session.clone()), position);
    assert_eq!(*daemon.heard.lock().unwrap(), [1, 2].map(heard));

    // It asks again once the daemon is done with it.
    let home = Home::new();
    let daemon = home.listen();
    let watch = self::watch(&home, &["--json"]);
    let (mut stream, _) = daemon.accept().unwrap();
    question(&stream);
    let event = json!({"done": {"position": 1, "event": note(1)}});
    stream.write_all(format!("{event}\n").as_bytes()).unwrap();
    assert_eq!(number(&watch.line()), 1);
    let mut said = [0; 6];
    stream.read_exact(&mut said).unwrap();
    assert_eq!(said, *b"\"got\"\n");
    daemon.set_nonblocking(true).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(daemon.accept().is_err());
    drop(stream);
    until("the next question", || daemon.accept().is_ok());

    // Nothing can be written there.
    let home = Home::new();
    let daemon = home.listen();
    let full = fs::File::options().write(true).open("/dev/full").unwrap();
    let mut watch = home.agora(&["watch"]);
    let watch = watch.stdout(full).stderr(Stdio::piped()).spawn().unwrap();
    let (mut stream, _) = daemon.accept().unwrap();
    question(&stream);
    let event = json!({"done": {"position": 1, "event": note(1)}});
    stream.write_all(format!("{event}\n").as_bytes()).unwrap();
    let mut said = String::new();
    stream.read_to_string(&mut said).unwrap();
    assert_eq!(said, "");
    let end = watch.wait_with_output().unwrap();
    assert_eq!(end.status.code(), Some(1));
    let errors = String::from_utf8(end.stderr).unwrap();
    assert!(errors.contains("its lines cannot be written"), "{errors}");
}

/// A program that the end of a command wakes reads all that waits, and nothing is said again.
#[test]
fn it_can_end_once_it_printed_what_waits() {
    let home = Home::new();
    let daemon = home.serve();
    let mut watch = watch(&home, &["--json", "--once"]);
    until("the question", || !daemon.asked.lock().unwrap().is_empty());
    assert!(watch.child.try_wait().unwrap().is_none());
    let all: String = (1..=3).map(|n| format!("{}\n", note(n))).collect();
    fs::write(home.path().join("events"), all).unwrap();
    let start = Instant::now();
    let (code, said) = watch.end();
    assert_eq!((code, said.as_str()), (Some(0), ""));
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    assert_eq!(numbers(&watch), [1, 2, 3]);
    let heard: Vec<_> = daemon.heard.lock().unwrap().iter().map(|(.., at)| *at).collect();
    assert_eq!(heard, [1, 2, 3]);
}

/// A daemon that takes this long for each question, and answers them in turn. Unless it holds
/// them, it ends each connection once the watch has said that it printed the event.
fn script(
    home: &Home,
    pace: Duration,
    holds: bool,
    reply: impl Fn(u32) -> Value + Send + 'static,
) -> Receiver<Instant> {
    let daemon = home.listen();
    let (tell, asked) = channel();
    thread::spawn(move || {
        let mut held = vec![];
        for turn in 1.. {
            let mut stream = daemon.accept().unwrap().0;
            question(&stream);
            if tell.send(Instant::now()).is_err() {
                return;
            }
            thread::sleep(pace);
            // The watch may be gone.
            _ = stream.write_all(format!("{}\n", reply(turn)).as_bytes());
            if holds {
                held.push(stream);
            } else {
                // One line: the watch goes on once this end is closed.
                _ = BufReader::new(stream).read_line(&mut String::new());
            }
        }
    });
    asked
}
fn gives(number: u32) -> Value {
    json!({"done": {"position": number, "event": note(number)}})
}
fn numbers(watch: &Program) -> Vec<u64> {
    watch.rest().iter().map(|line| number(line)).collect()
}

#[test]
fn it_gives_a_slow_daemon_its_time() {
    let home = Home::new();
    let last = |turn| if turn > 3 { json!({"done": {"position": 3}}) } else { gives(turn) };
    let _asked = script(&home, Duration::from_millis(500), false, last);
    let mut watch = watch(&home, &["--json", "--once"]);
    assert_eq!(watch.end().0, Some(0));
    assert_eq!(numbers(&watch), [1, 2, 3]);
}

/// The program sleeps until it ends, and a stop of its owner may be among them.
#[test]
fn it_ends_although_events_never_stop() {
    let home = Home::new();
    let _asked = script(&home, Duration::from_millis(100), false, gives);
    let mut watch = watch(&home, &["--json", "--once"]);
    let start = Instant::now();
    assert_eq!(watch.end().0, Some(0));
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert!(numbers(&watch).len() > 5);
}

/// What it printed counts as heard. A program may read the output of a success only.
#[test]
fn a_refusal_after_a_line_is_no_failure() {
    let home = Home::new();
    let refusal = json!({"refused": {"error": "unknown_session", "hint": "Call agora_join."}});
    let then = move |turn| if turn > 1 { refusal.clone() } else { gives(turn) };
    let _asked = script(&home, Duration::ZERO, false, then);
    let mut watch = watch(&home, &["--json", "--once"]);
    let (code, said) = watch.end();
    assert_eq!((code, said.as_str()), (Some(0), ""));
    assert_eq!(numbers(&watch), [1]);
}

#[test]
fn it_waits_for_a_daemon_that_is_not_there_yet() {
    let home = Home::new();
    let mut watch = watch(&home, &["--json", "--once"]);
    let mut said = [0];
    watch.child.stderr.as_mut().unwrap().read_exact(&mut said).unwrap();
    home.event(&note(1));
    home.serve();
    assert_eq!(watch.end().0, Some(0));
    assert_eq!(numbers(&watch), [1]);
}

/// The daemon has the word of the watch, and never ends the connection.
#[test]
fn it_goes_on_when_the_daemon_never_notes_what_it_printed() {
    let home = Home::new();
    let asked = script(&home, Duration::ZERO, true, gives);
    let watch = watch(&home, &["--json"]);
    let wait = Duration::from_secs(9);
    let [first, second] = [(); 2].map(|()| asked.recv_timeout(wait).expect("a question"));
    assert!(second - first < Duration::from_secs(8), "{:?}", second - first);
    assert_eq!(number(&watch.line()), 1);
}

/// The error output is closed, or nobody reads it.
#[test]
fn it_goes_on_and_ends_when_nobody_hears_its_errors() {
    for closed in [true, false] {
        let home = Home::new();
        let daemon = home.listen();
        daemon.set_nonblocking(true).unwrap();
        let mut watch = watch(&home, &["--json"]);
        if closed {
            drop(watch.child.stderr.take());
        }
        let reply = |reply: Value| {
            let mut came = None;
            until("a question", || {
                came = daemon.accept().ok();
                came.is_some()
            });
            let (mut stream, _) = came.unwrap();
            stream.set_nonblocking(false).unwrap();
            question(&stream);
            stream.write_all(format!("{reply}\n").as_bytes()).unwrap();
        };
        // It says each time that it tries again: more than a pipe holds.
        for position in 1..=9 {
            reply(json!({"failed": "a".repeat(20_000)}));
            reply(json!({"done": {"position": position}}));
        }
        reply(json!({"done": {"position": 10, "event": note(10)}}));
        assert_eq!(number(&watch.line()), 10);
        reply(json!({"refused": {"error": "unknown_session", "hint": "Call agora_join."}}));
        let mut code = None;
        until("its end", || {
            code = watch.child.try_wait().unwrap();
            code.is_some()
        });
        assert_eq!(code.unwrap().code(), Some(1));
    }
}

/// No thread is left to say them, nobody reads, and the pipe has room for one page.
#[cfg(target_os = "linux")]
#[test]
fn its_last_words_do_not_hold_it_back() {
    let home = Home::new();
    let daemon = home.listen();
    let (mut reader, writer) = pipe().unwrap();
    let mut fill = writer.try_clone().unwrap();
    let fill = thread::spawn(move || fill.write_all(&[b'x'; 65536]).unwrap());
    until("a full pipe", || fill.is_finished());
    reader.read_exact(&mut [0; 4096]).unwrap();
    let mut command = home.agora(&["watch"]);
    command.stdout(fs::File::create(home.path().join("lines")).unwrap()).stderr(writer);
    let mut watch = command.spawn().unwrap();
    drop(command);
    let (mut stream, _) = daemon.accept().unwrap();
    question(&stream);
    let limited = Command::new("prlimit")
        .args(["--nproc=1:1", "--pid", &watch.id().to_string()])
        .status()
        .unwrap();
    assert!(limited.success());
    let refusal = json!({"refused": {"error": "unknown_session", "hint": "é".repeat(10_000)}});
    stream.write_all(format!("{refusal}\n").as_bytes()).unwrap();
    until("its end", || watch.try_wait().unwrap().is_some());
    let mut all = vec![];
    reader.read_to_end(&mut all).unwrap();
    let words = String::from_utf8(all).unwrap();
    let words = words.trim_start_matches('x');
    assert!(words.len() > 4000 && words.ends_with("é\n"), "{} bytes", words.len());
}

/// It writes to a file, so no reader leaves, and the shell that started it is gone.
#[test]
fn it_ends_with_the_program_that_it_is_told() {
    let home = Home::new();
    let daemon = home.serve();
    let mut program = Command::new("/bin/cat").stdin(Stdio::piped()).spawn().unwrap();
    let watch = home.agora(&[]);
    let line = "\"$0\" watch --until \"$1\" > lines 2> errors & echo $!";
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", line]).arg(watch.get_program()).arg(program.id().to_string());
    shell.env_clear().env("HOME", home.path()).current_dir(home.path());
    let id = String::from_utf8(shell.output().unwrap().stdout).unwrap();
    let runs = || Path::new("/proc").join(id.trim()).exists();
    until("the question", || !daemon.asked.lock().unwrap().is_empty());
    // Longer than it takes to look whether the program runs.
    std::thread::sleep(Duration::from_secs(3));
    assert!(runs());
    // It ends, and nobody asks for its code yet: its number is still taken.
    drop(program.stdin.take());
    until("its end", || !runs());
    program.wait().unwrap();
    let errors = fs::read_to_string(home.path().join("errors")).unwrap();
    assert!(errors.contains(&format!("process {} has ended", program.id())), "{errors}");
}

/// The program that started it is gone, and no event comes to show it.
#[test]
fn it_ends_with_its_reader() {
    let home = Home::new();
    let daemon = home.serve();
    let mut child = home.agora(&["watch"]).spawn().unwrap();
    until("the question", || !daemon.asked.lock().unwrap().is_empty());
    assert!(child.try_wait().unwrap().is_none());
    drop(child.stdout.take());
    until("its end", || child.try_wait().unwrap().is_some());
}
