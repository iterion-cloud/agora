//! `agora connect` and `agora disconnect`, on home directories of their own. Codex is a script
//! that answers as Codex 0.180.0 does.

mod fake;

use fake::{Home, Program, SOON, until};
use nix::pty::openpty;
use serde_json::{Value, json};
use std::{
    fs::{self, File, Permissions},
    io::{Read, Write},
    net::Shutdown,
    os::{
        fd::OwnedFd,
        unix::{
            fs::{PermissionsExt, symlink},
            net::UnixStream,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::Instant,
};
use tempfile::TempDir;

const AGORA: &str = env!("CARGO_BIN_EXE_agora");

fn run(mut command: Command) -> Output {
    command.stdin(Stdio::null()).output().unwrap()
}

fn out(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn done(command: Command) -> String {
    let output = run(command);
    assert!(output.status.success(), "{output:?}");
    out(&output)
}

/// What it said when it failed.
fn refused(command: Command) -> String {
    let output = run(command);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn claude(home: &Home, verb: &str) -> Command {
    home.agora(&[verb, "claude-code", "--yes"])
}

fn plugin(home: &Home) -> PathBuf {
    home.path().join(".claude/skills/agora")
}

fn manifest(home: &Home) -> PathBuf {
    plugin(home).join(".claude-plugin/plugin.json")
}

/// Every path under this folder, with what the files hold, and without the agents.
fn tree(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut all = vec![];
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.ends_with(".local") {
            // The agents of this account.
            continue;
        }
        if path.is_dir() {
            all.push((path.clone(), vec![]));
            all.extend(tree(&path));
        } else {
            all.push((path.clone(), fs::read(&path).unwrap()));
        }
    }
    all.sort();
    all
}

/// The settings of the person, as they may be: comments, and keys that nobody knows.
fn settled() -> Home {
    let home = Home::new();
    fs::create_dir_all(home.path().join(".claude/skills/other")).unwrap();
    let settings = "{\n  // mine\n  \"unknownKey\": [1, 2],\n}\n";
    fs::write(home.path().join(".claude/settings.json"), settings).unwrap();
    fs::write(home.path().join(".claude.json"), "{not json").unwrap();
    fs::write(home.path().join(".claude/skills/other/SKILL.md"), "other").unwrap();
    home
}

#[test]
fn claude_code_gets_one_file_that_was_shown() {
    let home = settled();
    let before = tree(home.path());
    let shown = done(claude(&home, "connect"));
    let text = fs::read_to_string(manifest(&home)).unwrap();
    assert!(shown.contains(manifest(&home).to_str().unwrap()) && shown.contains(&text), "{shown}");
    assert_eq!(shown.matches("goes to the provider of its model").count(), 1);

    let added = [plugin(&home), plugin(&home).join(".claude-plugin"), manifest(&home)];
    let mut after = tree(home.path());
    after.retain(|(path, _)| !added.contains(path));
    assert_eq!(after, before);

    let shown = done(claude(&home, "disconnect"));
    assert!(shown.contains(manifest(&home).to_str().unwrap()), "{shown}");
    assert_eq!(tree(home.path()), before);
}

#[test]
fn a_new_home_and_a_second_time() {
    let home = Home::new();
    assert!(done(claude(&home, "disconnect")).contains("Not connected"));
    assert_eq!(tree(home.path()), []);
    done(claude(&home, "connect"));
    let once = tree(home.path());
    let again = done(claude(&home, "connect"));
    assert_eq!(again, "Already connected. Nothing changes.\n");
    assert_eq!(tree(home.path()), once);
    done(claude(&home, "disconnect"));
    assert!(!plugin(&home).exists());
}

/// The two commands of the plugin, as Claude Code starts them.
#[test]
fn what_claude_code_starts_works() {
    let home = Home::new();
    let daemon = home.serve();
    done(claude(&home, "connect"));
    let plugin: Value = serde_json::from_slice(&fs::read(manifest(&home)).unwrap()).unwrap();
    assert_eq!(plugin["name"], "agora");

    let server = &plugin["mcpServers"]["agora"];
    assert_eq!(server["command"], AGORA);
    let args: Vec<_> =
        server["args"].as_array().unwrap().iter().map(|arg| arg.as_str().unwrap()).collect();
    let mut mcp = Program::start(home.agora(&args));
    mcp.call("agora_inbox", r#"{"session":"release-7k3q"}"#);
    assert_eq!(daemon.last().caller.program.unwrap().as_str(), "claude-code");

    let monitors = plugin["experimental"]["monitors"].as_array().unwrap();
    let [monitor] = &monitors[..] else { panic!("one monitor") };
    // The first shell stands for Claude Code, and starts the monitor in a second one.
    let mut program = Command::new("/bin/sh");
    let line = "/bin/sh -c \"$1\" & read _";
    program.args(["-c", line, "sh", monitor["command"].as_str().unwrap()]);
    program.env_clear().env("HOME", home.path()).current_dir(home.path());
    program.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut program = Program::start(program);
    home.event(&json!({"event": "stopped", "session": "release-7k3q"}));
    assert!(program.line().starts_with("Agora: "));
    let caller = daemon.last().caller;
    assert_eq!(caller.program.unwrap().as_str(), "claude-code");
    // No shell stays between them.
    assert_eq!(caller.above[0].id, program.child.id());
    // Its reader is still there: only `--until` can end the watch.
    program.child.kill().unwrap();
    program.child.wait().unwrap();
    let killed = Instant::now();
    assert_eq!(program.rest(), [""; 0]);
    assert!(killed.elapsed() < SOON, "the watch outlived its program");
}

#[test]
fn what_someone_changed_stays() {
    let home = Home::new();
    done(claude(&home, "connect"));
    let mut text = fs::read_to_string(manifest(&home)).unwrap();
    text.push('\n');
    fs::write(manifest(&home), &text).unwrap();
    for verb in ["connect", "disconnect"] {
        assert!(refused(claude(&home, verb)).contains("is not what agora writes"));
        assert_eq!(fs::read_to_string(manifest(&home)).unwrap(), text);
    }
}

#[test]
fn a_folder_of_someone_else_stays() {
    let home = Home::new();
    fs::create_dir_all(plugin(&home)).unwrap();
    fs::write(plugin(&home).join("SKILL.md"), "mine").unwrap();
    let before = tree(home.path());
    assert!(refused(claude(&home, "connect")).contains("does not come from agora"));
    assert_eq!(tree(home.path()), before);

    // A file that came later keeps its place.
    fs::remove_file(plugin(&home).join("SKILL.md")).unwrap();
    done(claude(&home, "connect"));
    fs::write(plugin(&home).join("SKILL.md"), "mine").unwrap();
    done(claude(&home, "disconnect"));
    assert_eq!(tree(home.path()), before);
}

#[test]
fn a_link_is_not_followed() {
    let home = Home::new();
    let elsewhere = home.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::create_dir_all(home.path().join(".claude/skills")).unwrap();
    symlink(&elsewhere, plugin(&home)).unwrap();
    assert!(refused(claude(&home, "connect")).contains("is not a folder"));
    assert_eq!(tree(&elsewhere), []);

    // Nor the one that has the right words behind it.
    fs::remove_file(plugin(&home)).unwrap();
    done(claude(&home, "connect"));
    fs::rename(manifest(&home), elsewhere.join("plugin.json")).unwrap();
    symlink(elsewhere.join("plugin.json"), manifest(&home)).unwrap();
    assert!(refused(claude(&home, "disconnect")).contains("is not a plain file"));
    assert!(manifest(&home).is_symlink());
}

#[test]
fn what_cannot_be_shown_is_not_done() {
    let home = Home::new();
    // Shut, and not only closed: a process that another test starts holds what is open here for a
    // moment, and a pipe would still have a reader.
    let (reader, writer) = UnixStream::pair().unwrap();
    reader.shutdown(Shutdown::Both).unwrap();
    let mut command = claude(&home, "connect");
    command.stdin(Stdio::null()).stdout(OwnedFd::from(writer));
    let output = command.spawn().unwrap().wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("cannot be shown"), "{output:?}");
    assert_eq!(tree(home.path()), []);

    done(claude(&home, "connect"));
    let (reader, writer) = UnixStream::pair().unwrap();
    reader.shutdown(Shutdown::Both).unwrap();
    let mut command = claude(&home, "disconnect");
    command.stdin(Stdio::null()).stdout(OwnedFd::from(writer));
    let output = command.spawn().unwrap().wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(manifest(&home).exists(), "it was taken away, and nothing said so");
}

#[test]
fn a_file_that_cannot_be_read_stays() {
    let home = Home::new();
    done(claude(&home, "connect"));
    fs::set_permissions(manifest(&home), Permissions::from_mode(0o000)).unwrap();
    for verb in ["connect", "disconnect"] {
        assert!(refused(claude(&home, verb)).contains("cannot be read"));
        assert!(manifest(&home).exists());
    }
}

#[test]
fn a_folder_that_cannot_be_written_is_said() {
    let home = Home::new();
    let folder = home.path().join(".claude");
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&folder, Permissions::from_mode(0o500)).unwrap();
    let said = refused(claude(&home, "connect"));
    fs::set_permissions(&folder, Permissions::from_mode(0o700)).unwrap();
    assert!(said.contains("plugin.json\" cannot be written: Permission denied"), "{said}");
    assert_eq!(tree(&folder), []);
}

/// The system kills it at the first byte that it writes to a file.
#[test]
fn a_write_that_is_cut_leaves_no_manifest() {
    let home = Home::new();
    let mut cut = Command::new("/bin/sh");
    cut.args(["-c", "ulimit -c 0; ulimit -f 0; exec \"$0\" connect claude-code --yes", AGORA]);
    cut.env_clear().env("HOME", home.path());
    home.agent("helper");
    let output = run(cut);
    assert_eq!(output.status.code(), None, "{output:?}");
    assert!(plugin(&home).exists(), "it was cut too early");
    assert!(!manifest(&home).exists(), "half a manifest");

    assert!(done(claude(&home, "connect")).contains("Connected"));
    // Cut between the two names of the file.
    fs::hard_link(manifest(&home), manifest(&home).with_extension("json.new")).unwrap();
    done(claude(&home, "disconnect"));
    assert!(!plugin(&home).exists());
}

/// The side of the person, and the one of the program. A copy closes when a program starts: with
/// the ones of `openpty`, `agora` would hold its own terminal open and wait for ever.
fn terminal() -> (File, OwnedFd) {
    let both = openpty(None, None).unwrap();
    (both.master.try_clone().unwrap().into(), both.slave.try_clone().unwrap())
}

/// `agora` in a terminal of its own, up to its question.
struct Asked {
    child: Child,
    terminal: File,
    shown: String,
}

impl Asked {
    /// With this already typed when it starts.
    fn start(command: Command, typed: &str) -> Self {
        Self::meanwhile(command, typed, |_| {})
    }

    /// With something that happens after its start, and before its question.
    fn meanwhile(mut command: Command, typed: &str, then: impl FnOnce(&mut File)) -> Self {
        let (mut master, slave) = terminal();
        command.stdin(slave.try_clone().unwrap()).stdout(slave);
        master.write_all(typed.as_bytes()).unwrap();
        let child = command.spawn().unwrap();
        // The command holds the terminal open, and its end would not be seen.
        drop(command);
        then(&mut master);
        let mut asked = Self { child, terminal: master, shown: String::new() };
        let mut some = [0; 4096];
        while !asked.shown.contains("Do it? [y/N]") {
            let read = asked.terminal.read(&mut some).unwrap_or_default();
            assert!(read > 0, "it ended without a question: {}", asked.shown);
            asked.shown += str::from_utf8(&some[..read]).unwrap();
        }
        asked
    }

    /// What it showed. It ends, and leaves no process behind.
    fn leave(mut self) -> String {
        let shown = std::mem::take(&mut self.shown);
        self.answer("n\n");
        shown
    }

    /// Its code, and what it says on its error output.
    fn answer(mut self, word: &str) -> (Option<i32>, String) {
        self.terminal.write_all(word.as_bytes()).unwrap();
        let mut said = String::new();
        self.child.stderr.take().unwrap().read_to_string(&mut said).unwrap();
        (self.child.wait().unwrap().code(), said)
    }
}

#[test]
fn nothing_happens_without_a_yes() {
    let home = Home::new();
    let ask = || home.agora(&["connect", "claude-code"]);
    // A pipe that says yes is not the owner, even when a terminal shows the question.
    let (_master, slave) = terminal();
    let mut command = ask();
    command.stdout(slave);
    let mut piped = command.spawn().unwrap();
    _ = piped.stdin.take().unwrap().write_all(b"y\n");
    let output = piped.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("nobody can answer here"), "{said}");
    assert_eq!(tree(home.path()), []);

    for no in ["n\n", "\n", "yesterday\n"] {
        assert_eq!(Asked::start(ask(), "").answer(no).0, Some(1), "{no:?}");
        assert_eq!(tree(home.path()), []);
    }
    assert_eq!(Asked::start(ask(), "").answer("y\n").0, Some(0));
    assert!(manifest(&home).exists());
}

#[test]
fn a_yes_answers_a_question_that_was_seen() {
    let home = Home::new();
    // The question goes to a pipe.
    let (_master, slave) = terminal();
    let mut command = home.agora(&["connect", "claude-code"]);
    command.stdin(slave);
    let mut unseen = Program::start(command);
    let lines = unseen.rest();
    assert!(!lines.iter().any(|line| line.contains("Do it?")), "it asks where nobody looks");
    let (code, said) = unseen.end();
    assert_eq!(code, Some(1));
    assert!(said.contains("nobody can answer here"), "{said}");

    // The yes was there before the question.
    let asked = Asked::start(home.agora(&["connect", "claude-code"]), "y\n");
    let (code, _) = asked.answer("n\n");
    assert_eq!(code, Some(1), "what was typed before was taken for the answer");
    assert_eq!(tree(home.path()), []);
}

/// Someone writes while the question waits.
#[test]
fn what_changes_during_the_question_stays() {
    let home = Home::new();
    let start = |verb: &str| Asked::start(home.agora(&[verb, "claude-code"]), "");

    let connect = start("connect");
    fs::create_dir_all(plugin(&home)).unwrap();
    fs::write(plugin(&home).join("SKILL.md"), "mine").unwrap();
    let before = tree(home.path());
    let (code, said) = connect.answer("y\n");
    assert_eq!((code, tree(home.path())), (Some(1), before));
    assert!(said.contains("connected meanwhile"), "{said}");

    fs::remove_file(plugin(&home).join("SKILL.md")).unwrap();
    done(claude(&home, "connect"));
    let disconnect = start("disconnect");
    fs::write(manifest(&home), "mine").unwrap();
    let (code, said) = disconnect.answer("y\n");
    assert_eq!(code, Some(1));
    assert!(said.contains("it changed meanwhile"), "{said}");
    assert_eq!(fs::read_to_string(manifest(&home)).unwrap(), "mine");

    fs::remove_file(manifest(&home)).unwrap();
    done(claude(&home, "connect"));
    let disconnect = start("disconnect");
    let other = fs::read_to_string(manifest(&home)).unwrap().replace("helper", "other");
    fs::write(manifest(&home), &other).unwrap();
    let (code, said) = disconnect.answer("y\n");
    assert_eq!(code, Some(1), "it took another agent away");
    assert!(said.contains("it changed meanwhile"), "{said}");
    assert_eq!(fs::read_to_string(manifest(&home)).unwrap(), other);
}

/// Before the yes, the person learns who decides on each call.
#[test]
fn the_question_does_not_promise_another_one() {
    let home = Home::new();
    let shown = Asked::start(home.agora(&["connect", "claude-code"]), "").leave();
    let unasked = "can then read and send messages without asking you";
    assert!(shown.contains(unasked) && shown.contains("permissions.ask"), "{shown}");
    let server = "mcp__plugin_agora_agora__*";
    assert!(shown.contains(server), "{shown}");
    let home = with_codex();
    let mut command = home.agora(&["connect", "codex"]);
    command.env("PATH", home.path().join("bin"));
    let shown = Asked::start(command, "").leave();
    assert!(shown.contains(unasked) && shown.contains("approvals_reviewer"), "{shown}");
    assert!(shown.contains("before any\r\n[table]"), "a table would swallow the line: {shown}");
}

fn draft(home: &Home) -> PathBuf {
    plugin(home).join(".claude-plugin/plugin.json.new")
}

/// The draft of `connect` has a name that someone else can have taken.
#[test]
fn a_draft_of_someone_else_stays() {
    let home = Home::new();
    // A link is refused whatever it leads to, even the very words of `connect`.
    done(claude(&home, "connect"));
    let notes = home.path().join("notes.json");
    fs::rename(manifest(&home), &notes).unwrap();
    let words = fs::read(&notes).unwrap();

    symlink(&notes, draft(&home)).unwrap();
    let said = refused(claude(&home, "connect"));
    assert!(said.contains("plugin.json.new\" does not come from agora"), "a link: {said}");
    assert_eq!(fs::read(&notes).unwrap(), words, "it was written through a link");
    assert!(draft(&home).is_symlink());

    fs::remove_file(draft(&home)).unwrap();
    fs::write(draft(&home), "mine").unwrap();
    let said = refused(claude(&home, "connect"));
    assert!(said.contains("plugin.json.new\" does not come from agora"), "a file: {said}");
    assert_eq!(fs::read(draft(&home)).unwrap(), b"mine");

    // It came after the plugin, which goes alone.
    fs::remove_file(draft(&home)).unwrap();
    done(claude(&home, "connect"));
    fs::write(draft(&home), "mine").unwrap();
    assert!(done(claude(&home, "disconnect")).contains("Disconnected"));
    assert!(!manifest(&home).exists());
    assert_eq!(fs::read(draft(&home)).unwrap(), b"mine", "disconnect took the draft of another");
}

/// The manifest has a second name after a cut, and the person moves the first one away.
#[test]
fn a_manifest_that_was_moved_keeps_its_words() {
    let home = Home::new();
    done(claude(&home, "connect"));
    fs::hard_link(manifest(&home), draft(&home)).unwrap();
    let mine = home.path().join("mine.json");
    fs::rename(manifest(&home), &mine).unwrap();
    let before = fs::read(&mine).unwrap();
    home.agent("other");
    done(home.bare(&["connect", "claude-code", "--yes", "--agent", "other"]));
    assert_eq!(fs::read(&mine).unwrap(), before, "the moved file was written again");
}

/// Each one answers for what it looked at first, so no other can change it until it is over.
#[test]
fn one_command_at_a_time() {
    let home = with_codex();
    let codex = |verb: &str| codex(&home, verb);
    let busy = |mut command: Command| {
        // Wherever it starts from.
        let said = refused({
            command.current_dir("/");
            command
        });
        assert!(said.contains("is not over: it may wait for its answer"), "{said}");
    };
    let connect = Asked::start(home.agora(&["connect", "claude-code"]), "");
    busy(claude(&home, "connect"));
    busy(codex("connect"));
    assert_eq!(connect.answer("y\n").0, Some(0), "another one came between");
    done(codex("connect"));

    let disconnect = Asked::start(home.agora(&["disconnect", "claude-code"]), "");
    busy(claude(&home, "disconnect"));
    busy(codex("disconnect"));
    assert_eq!(disconnect.answer("y\n").0, Some(0));
    done(codex("disconnect"));
}

/// The yes does not end its turn: Codex can take a while to write.
#[test]
fn no_command_comes_before_the_last_look() {
    let home = with_codex();
    fs::write(home.path().join("held"), "").unwrap();
    let asked = || fs::read_to_string(home.path().join("asked")).unwrap_or_default();
    for (verb, change) in [("connect", "mcp add"), ("disconnect", "mcp remove")] {
        let mut writes = codex(&home, verb);
        let writes = writes.stdin(Stdio::null()).spawn().unwrap();
        until(change, || asked().contains(change));
        let other = run(claude(&home, "connect"));
        fs::write(home.path().join("go"), "").unwrap();
        let output = writes.wait_with_output().unwrap();
        fs::remove_file(home.path().join("go")).unwrap();
        assert!(output.status.success(), "{output:?}");
        let said = String::from_utf8_lossy(&other.stderr);
        assert!(said.contains("is not over"), "one came during `{change}`: {other:?}");
    }
}

/// The words of the first version, which each later one has to know.
#[test]
fn a_manifest_of_an_older_version_is_taken_away() {
    let home = Home::new();
    let text = r#"{
  "name": "agora",
  "description": "The tools of Agora, and one line when something waits for this session",
  "mcpServers": {
    "agora": {
      "command": "/old/agora",
      "args": ["mcp", "--agent", "helper", "--program", "claude-code"]
    }
  },
  "experimental": {
    "monitors": [
      {
        "name": "agora",
        "command": "exec '/old/agora' watch --agent helper --program claude-code --until \"$PPID\"",
        "description": "Messages from Agora"
      }
    ]
  }
}
"#;
    fs::create_dir_all(manifest(&home).parent().unwrap()).unwrap();
    fs::write(manifest(&home), text).unwrap();
    done(claude(&home, "disconnect"));
    assert!(!plugin(&home).exists());
}

#[test]
fn the_place_behind_a_link_is_shown() {
    let home = Home::new();
    let skills = home.path().join("dotfiles/skills");
    fs::create_dir_all(&skills).unwrap();
    fs::create_dir(home.path().join(".claude")).unwrap();
    symlink(&skills, home.path().join(".claude/skills")).unwrap();
    let real = skills.canonicalize().unwrap().join("agora/.claude-plugin/plugin.json");
    for verb in ["connect", "disconnect"] {
        let shown = done(claude(&home, verb));
        assert!(shown.contains(&format!("\nThat is {real:?}")), "{shown}");
    }

    // Neither of the two paths draws something else.
    let (asked, real) = (home.path().join("a\u{202e}b"), home.path().join("c\u{202e}d"));
    fs::create_dir(&real).unwrap();
    symlink(&real, &asked).unwrap();
    for verb in ["connect", "disconnect"] {
        let mut command = claude(&home, verb);
        command.env("CLAUDE_CONFIG_DIR", &asked);
        let shown = done(command);
        assert!(shown.contains("a\\u{202e}b") && shown.contains("c\\u{202e}d"), "{shown:?}");
        assert!(!shown.contains('\u{202e}'), "a hidden sign is shown as it is: {shown:?}");
    }
}

#[test]
fn what_is_left_does_not_hide_that_it_is_disconnected() {
    let home = Home::new();
    done(claude(&home, "connect"));
    let skills = home.path().join(".claude/skills");
    fs::set_permissions(&skills, Permissions::from_mode(0o500)).unwrap();
    let output = run(claude(&home, "disconnect"));
    fs::set_permissions(&skills, Permissions::from_mode(0o700)).unwrap();
    assert!(!manifest(&home).exists());
    let shown = out(&output);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(shown.contains("Disconnected.") && shown.contains("Something is left"), "{shown}");
}

#[test]
fn an_open_session_keeps_the_agent_before() {
    let shown = done(claude(&Home::new(), "connect"));
    assert!(shown.contains("After a change of agent, start a new session"), "{shown}");
    assert!(shown.contains("--force"), "{shown}");
}

#[test]
fn the_folder_that_claude_code_was_given() {
    let home = Home::new();
    let mut command = claude(&home, "connect");
    command.env("CLAUDE_CONFIG_DIR", home.path().join("work"));
    done(command);
    assert!(home.path().join("work/skills/agora/.claude-plugin/plugin.json").exists());
    assert!(!home.path().join(".claude").exists());

    let mut command = claude(&home, "connect");
    command.env("CLAUDE_CONFIG_DIR", "");
    done(command);
    assert!(manifest(&home).exists());

    let mut command = claude(&home, "connect");
    command.env("CLAUDE_CONFIG_DIR", "work");
    assert!(refused(command).contains("not an absolute path"));

    // The first two would draw another path over the real one. The last is a word of Persian.
    for name in ["a\r\u{1b}[2Kb", "a\u{202e}b", "کتاب\u{200c}ها"] {
        for verb in ["connect", "disconnect"] {
            let mut command = claude(&home, verb);
            command.env("CLAUDE_CONFIG_DIR", home.path().join(name));
            let shown = done(command);
            let escaped = format!("{name:?}");
            assert!(shown.contains(escaped.trim_matches('"')), "{shown:?}");
            assert!(!shown.contains(name), "a hidden sign is shown as it is: {shown:?}");
        }
    }
}

/// A path in a language that writes its vowels apart is still one that its owner can read.
#[test]
fn a_path_stays_readable() {
    let home = Home::new();
    for name in ["L'été", "e\u{301}te\u{301}", "โครงการที่นี่", "परियोजनाओं"]
    {
        let mut command = claude(&home, "connect");
        command.env("CLAUDE_CONFIG_DIR", home.path().join(name));
        let shown = done(command);
        assert!(shown.contains(name), "{name}: {shown}");
    }
}

/// The yes is for the place that was shown.
#[test]
fn a_place_that_moves_during_the_question_is_left() {
    let home = Home::new();
    let (skills, away) = (home.path().join(".claude/skills"), home.path().join("away"));
    fs::create_dir_all(&skills).unwrap();
    fs::create_dir(&away).unwrap();
    let moves = |verb: &str| {
        let asked = Asked::start(home.agora(&[verb, "claude-code"]), "");
        fs::rename(&skills, home.path().join("before")).unwrap();
        symlink(&away, &skills).unwrap();
        let answer = asked.answer("y\n");
        fs::remove_file(&skills).unwrap();
        fs::rename(home.path().join("before"), &skills).unwrap();
        answer
    };
    let (code, said) = moves("connect");
    assert_eq!((code, tree(&away)), (Some(1), vec![]), "{said}");

    // The same plugin is in both places, and one of them was shown.
    done(claude(&home, "connect"));
    let there = away.join("agora/.claude-plugin");
    fs::create_dir_all(&there).unwrap();
    fs::copy(manifest(&home), there.join("plugin.json")).unwrap();
    let (code, said) = moves("disconnect");
    assert_eq!(code, Some(1), "{said}");
    assert!(there.join("plugin.json").exists() && manifest(&home).exists());
}

/// The question names a place, and `connect` writes there.
#[test]
fn a_path_that_leads_nowhere_yet_is_refused() {
    let home = Home::new();
    fs::create_dir(home.path().join("real")).unwrap();
    symlink("real", home.path().join("link")).unwrap();
    symlink("nowhere", home.path().join("dead")).unwrap();
    for folder in ["absent/../link", "dead"] {
        let mut command = claude(&home, "connect");
        command.env("CLAUDE_CONFIG_DIR", home.path().join(folder));
        let said = refused(command);
        assert!(said.contains("leads nowhere yet"), "{folder}: {said}");
        assert!(!home.path().join("absent").exists(), "{folder}");
        assert_eq!(tree(&home.path().join("real")), [], "{folder}");
    }
}

/// What the person changed in the path or the agent is in the question.
#[test]
fn what_disconnect_takes_away_is_named() {
    let home = Home::new();
    done(claude(&home, "connect"));
    let text = fs::read_to_string(manifest(&home)).unwrap();
    fs::write(manifest(&home), text.replace(AGORA, "/opt/agora-with-proxy")).unwrap();
    let shown = Asked::start(home.agora(&["disconnect", "claude-code"]), "").leave();
    let named = "It connects \"helper\", with \"/opt/agora-with-proxy\"";
    assert!(shown.contains(named), "{shown}");
}

/// The question on a screen of 24 rows.
#[test]
fn the_place_is_near_the_question() {
    let home = Home::new();
    let shown = Asked::start(home.agora(&["connect", "claude-code"]), "").leave();
    let last: Vec<_> = shown.lines().rev().take(12).collect();
    let path = manifest(&home);
    assert!(last.iter().any(|line| line.contains(path.to_str().unwrap())), "{shown}");
}

/// Beside the binary, which can then have a second name without a copy.
fn beside() -> TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn at(home: &Home, agora: &Path, path: &Path) -> Command {
    home.agent("helper");
    let mut command = Command::new(agora);
    command.args(["connect", "claude-code", "--yes"]).env_clear();
    command.env("HOME", home.path()).env("PATH", path);
    command
}

#[test]
fn the_name_in_path_is_the_one_kept() {
    let (home, place) = (Home::new(), beside());
    let (real, bin) = (place.path().join("version 1/agora"), place.path().join("bin"));
    fs::create_dir(real.parent().unwrap()).unwrap();
    fs::create_dir(&bin).unwrap();
    fs::hard_link(AGORA, &real).unwrap();
    symlink(&real, bin.join("agora")).unwrap();
    done(at(&home, &real, &bin));
    let text = fs::read_to_string(manifest(&home)).unwrap();
    let kept = bin.join("agora");
    assert!(text.contains(kept.to_str().unwrap()) && !text.contains("version 1"), "{text}");

    // Another agora does not replace it, and can take it away.
    assert!(refused(claude(&home, "connect")).contains("Disconnect it first"));
    assert_eq!(fs::read_to_string(manifest(&home)).unwrap(), text);
    done(claude(&home, "disconnect"));
    assert!(!plugin(&home).exists());

    // A folder of `PATH` that depends on where the program starts keeps nothing.
    let mut command = at(&home, &real, Path::new("."));
    command.current_dir(&bin);
    done(command);
    let text = fs::read_to_string(manifest(&home)).unwrap();
    assert!(text.contains(real.to_str().unwrap()), "{text}");
}

#[test]
fn a_path_that_a_shell_would_read_is_refused() {
    let (home, place) = (Home::new(), beside());
    for folder in [
        "it's",
        "${HOME}",
        "a\"b",
        "a\\b",
        "a`b",
        "a\nb",
        "a\u{202e}b",
        "a\u{200b}b",
        "a\u{2028}b",
        "a\u{3164}b",
        "a\u{fe0f}b",
    ] {
        let agora = place.path().join(folder).join("agora");
        fs::create_dir(agora.parent().unwrap()).unwrap();
        fs::hard_link(AGORA, &agora).unwrap();
        let said = refused(at(&home, &agora, Path::new("/none")));
        assert!(said.contains("Move agora"), "{folder}: {said}");
        assert_eq!(tree(home.path()), []);
    }
}

/// The two commands of the plugin.
fn started(home: &Home) -> (Value, String) {
    let plugin: Value = serde_json::from_slice(&fs::read(manifest(home)).unwrap()).unwrap();
    let monitor = plugin["experimental"]["monitors"][0]["command"].as_str().unwrap().to_owned();
    (plugin["mcpServers"]["agora"]["args"].clone(), monitor)
}

#[test]
fn a_second_agent_changes_nothing_for_the_first() {
    let home = Home::new();
    home.agent("first");
    // The only one is found, and its name is written all the same.
    done(home.bare(&["connect", "claude-code", "--yes"]));
    let once = fs::read(manifest(&home)).unwrap();
    home.agent("second");
    let (args, monitor) = started(&home);
    assert_eq!(args, json!(["mcp", "--agent", "first", "--program", "claude-code"]));
    assert!(monitor.contains(" watch --agent first --program claude-code "), "{monitor}");

    let said = refused(home.bare(&["connect", "claude-code", "--yes", "--agent", "second"]));
    assert!(said.contains("already connected to \"first\""), "{said}");
    assert_eq!(fs::read(manifest(&home)).unwrap(), once);
    // Taking it away needs no name.
    done(home.bare(&["disconnect", "claude-code", "--yes"]));
    done(home.bare(&["connect", "claude-code", "--yes", "--agent", "second"]));
    assert_eq!(started(&home).0[2], "second");
}

#[test]
fn an_agent_that_is_not_here_is_not_written() {
    let home = Home::new();
    let said = refused(home.bare(&["connect", "claude-code", "--yes"]));
    assert!(said.contains("has no agent yet"), "{said}");
    home.agent("first");
    home.agent("second");
    let said = refused(home.bare(&["connect", "claude-code", "--yes"]));
    assert!(said.contains("--agent: first, second"), "{said}");
    let said = refused(home.bare(&["connect", "claude-code", "--yes", "--agent", "frist"]));
    assert!(said.contains("no agent frist here. This account has: first, second"), "{said}");
    assert_eq!(tree(home.path()), []);
}

// Codex.

/// Its entry is one line of JSON, in the file `entry` of the home directory.
const CODEX: &str = r#"#!/bin/sh
printf '%s: %s\n' "$PWD" "$*" >> "$HOME/asked"
[ ! -e "$HOME/slow" ] || while [ ! -e "$HOME/go" ]; do /bin/sleep 0.01; done
[ "$2" = get ] || [ ! -e "$HOME/held" ] || while [ ! -e "$HOME/go" ]; do /bin/sleep 0.01; done
[ ! -e "$HOME/broken" ] || { printf 'Error: config.toml:3: expected \033[2Ka value\n' >&2; exit 1; }
[ "$2" = get ] || [ ! -e "$HOME/locked" ] || { echo "Error: failed to write MCP servers" >&2; exit 1; }
case "$*" in
  "mcp get agora --json")
    [ -e "$HOME/entry" ] || { echo "Error: No MCP server named 'agora' found." >&2; exit 1; }
    IFS= read -r entry < "$HOME/entry"
    printf '%s\n' "$entry" ;;
  "mcp add agora -- "*" mcp --agent "*" --program codex")
    [ ! -e "$HOME/deaf" ] || exit 0
    printf '{"name":"agora","enabled":true,"disabled_reason":null,"transport":{"type":"stdio","command":"%s","args":["mcp","--agent","%s","--program","codex"],"env":null,"env_vars":[],"cwd":null},"enabled_tools":null,"disabled_tools":null,"startup_timeout_sec":null,"tool_timeout_sec":null}\n' "$5" "$8" > "$HOME/entry" ;;
  "mcp remove agora")
    [ -e "$HOME/deaf" ] || /bin/rm "$HOME/entry" ;;
  *) echo "error: unexpected argument" >&2; exit 2 ;;
esac
"#;

fn with_codex() -> Home {
    let home = Home::new();
    let bin = home.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("new"), CODEX).unwrap();
    fs::set_permissions(bin.join("new"), Permissions::from_mode(0o700)).unwrap();
    // A process that another test starts can hold the script open for a moment, and it does
    // not run until then.
    until("the script", || Command::new(bin.join("new")).env("HOME", "/none").output().is_ok());
    fs::rename(bin.join("new"), bin.join("codex")).unwrap();
    home
}

fn codex(home: &Home, verb: &str) -> Command {
    let mut command = home.agora(&[verb, "codex", "--yes"]);
    command.env("PATH", home.path().join("bin"));
    command
}

/// The calls that change something, each with the folder it came from.
fn changes(home: &Home) -> Vec<String> {
    let asked = fs::read_to_string(home.path().join("asked")).unwrap();
    asked.lines().filter(|line| !line.contains(" get ")).map(str::to_owned).collect()
}

#[test]
fn codex_writes_its_own_file() {
    let home = with_codex();
    assert!(done(codex(&home, "disconnect")).contains("Not connected"));
    assert_eq!(changes(&home), [""; 0]);

    let shown = done(codex(&home, "connect"));
    assert!(
        shown.contains(&format!(
            "codex mcp add agora -- '{AGORA}' mcp --agent helper --program codex"
        ))
    );
    assert!(shown.contains(&format!("command = \"{AGORA}\"")), "{shown}");
    assert_eq!(shown.matches("goes to the provider of its model").count(), 1);
    assert!(shown.contains("Nothing wakes a session of Codex"), "{shown}");
    let add = format!("/: mcp add agora -- {AGORA} mcp --agent helper --program codex");
    assert_eq!(changes(&home), [add.as_str()]);

    assert_eq!(done(codex(&home, "connect")), "Already connected. Nothing changes.\n");
    assert_eq!(changes(&home), [add.as_str()]);

    // Before the question, and not after.
    let asked = {
        let mut command = home.agora(&["disconnect", "codex"]);
        command.env("PATH", home.path().join("bin"));
        run(command)
    };
    assert!(out(&asked).contains("and the limits that you set"), "{asked:?}");
    assert_eq!(changes(&home), [add.as_str()]);
    done(codex(&home, "disconnect"));
    assert_eq!(changes(&home), [add.as_str(), "/: mcp remove agora"]);
    assert!(!home.path().join("entry").exists());
}

#[test]
fn an_entry_that_someone_changed_stays() {
    let home = with_codex();
    done(codex(&home, "connect"));
    let entry = fs::read_to_string(home.path().join("entry")).unwrap();
    let once = changes(&home);
    for (from, to) in [
        ("\"enabled\":true", "\"enabled\":false"),
        ("\"env\":null", "\"env\":{\"A\":\"b\"}"),
        ("\"cwd\":null", "\"cwd\":\"/srv\""),
        ("\"codex\"]", "\"codex\",\"--more\"]"),
        ("\"type\":\"stdio\"", "\"type\":\"other\""),
        ("\"tool_timeout_sec\":null", "\"tool_timeout_sec\":9.0"),
    ] {
        assert!(entry.contains(from));
        fs::write(home.path().join("entry"), entry.replace(from, to)).unwrap();
        for verb in ["connect", "disconnect"] {
            let said = refused(codex(&home, verb));
            assert!(said.contains("is not what this command adds"), "{to}: {said}");
        }
        assert_eq!(changes(&home), once, "{to}");
    }
}

#[test]
fn a_codex_that_fails_is_not_an_empty_one() {
    let home = with_codex();
    fs::write(home.path().join("broken"), "").unwrap();
    for verb in ["connect", "disconnect"] {
        assert!(refused(codex(&home, verb)).contains("config.toml:3"));
    }
    assert_eq!(changes(&home), [""; 0]);
}

#[test]
fn a_change_that_codex_refuses_is_said() {
    let home = with_codex();
    fs::write(home.path().join("locked"), "").unwrap();
    assert!(refused(codex(&home, "connect")).contains("failed to write MCP servers"));
}

/// It holds words of its file, which a terminal would obey.
#[test]
fn what_codex_says_is_shown_without_hidden_signs() {
    let home = with_codex();
    let entry = r#"{"enabled":true,"transport":{"type":"stdio","command":"/a\u001b[2Kb","args":["mcp","--agent","helper","--program","codex"]}}"#;
    fs::write(home.path().join("entry"), format!("{entry}\n")).unwrap();
    let said = refused(codex(&home, "connect"));
    assert!(said.contains("already connected") && !said.contains('\u{1b}'), "{said:?}");

    fs::write(home.path().join("broken"), "").unwrap();
    let said = refused(codex(&home, "connect"));
    assert!(said.contains("expected \\u{1b}[2Ka value"), "{said:?}");
}

/// Codex takes a while to start, and the person types.
#[test]
fn a_yes_typed_while_codex_starts_is_not_one() {
    let home = with_codex();
    fs::write(home.path().join("slow"), "").unwrap();
    let mut command = home.agora(&["connect", "codex"]);
    command.env("PATH", home.path().join("bin"));
    let asked = Asked::meanwhile(command, "", |terminal| {
        until("codex", || home.path().join("asked").exists());
        terminal.write_all(b"y\n").unwrap();
        fs::write(home.path().join("go"), "").unwrap();
    });
    assert_eq!(asked.answer("n\n").0, Some(1), "what was typed before was taken for the answer");
    assert!(!home.path().join("entry").exists());
}

/// Codex says yes, and its file did not change.
#[test]
fn what_codex_did_is_checked() {
    let home = with_codex();
    fs::write(home.path().join("deaf"), "").unwrap();
    assert!(refused(codex(&home, "connect")).contains("not there as it should be"));
    fs::remove_file(home.path().join("deaf")).unwrap();
    done(codex(&home, "connect"));
    fs::write(home.path().join("deaf"), "").unwrap();
    assert!(refused(codex(&home, "disconnect")).contains("still there"));
}

#[test]
fn without_codex_the_lines_are_shown() {
    let home = Home::new();
    let mut command = home.agora(&["connect", "codex", "--yes"]);
    command.env("PATH", home.path());
    let said = refused(command);
    let lines = format!(
        "[mcp_servers.agora]\ncommand = \"{AGORA}\"\nargs = [\"mcp\", \"--agent\", \"helper\", \"--program\", \"codex\"]"
    );
    assert!(
        said.contains("no absolute folder of PATH has `codex`") && said.contains(&lines),
        "{said}"
    );
}

#[test]
fn another_harness_is_not_guessed() {
    let home = Home::new();
    for args in [
        &["connect"][..],
        &["connect", "sepia"],
        &["connect", "codex", "--force"],
        &["disconnect", "codex", "--agent", "helper"],
    ] {
        assert_eq!(run(home.agora(args)).status.code(), Some(2), "{args:?}");
    }
    assert_eq!(tree(home.path()), []);
}
