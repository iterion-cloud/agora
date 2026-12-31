//! `agora connect` and `agora disconnect`: what a program needs to start `agora mcp`, and
//! `agora watch` when it can be woken. See `docs/connect.md`.

use crate::link;
use agora_contract::ids::Nickname;
use nix::sys::termios::{FlushArg, tcflush};
use serde_json::Value;
use std::{
    env,
    fs::{self, File, TryLockError},
    io::{self, ErrorKind, IsTerminal, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Output, Stdio},
};

pub const HARNESSES: [&str; 2] = ["claude-code", "codex"];

const WARNING: &str = "Every message that this agent reads goes to the provider of its model.";

enum Harness {
    /// Its folder of personal plugins.
    ClaudeCode(PathBuf),
    Codex,
}

/// What the program starts.
#[derive(PartialEq)]
struct Target {
    /// The path of `agora`.
    agora: String,
    /// It is always written, so that another agent of the account changes nothing here.
    agent: String,
}

/// What the program has under the name `agora`.
enum Found {
    Nothing,
    /// What `connect` writes for this target.
    Ours(Target),
    /// Anything else, and what it is.
    Other(String),
}

pub fn connect(harness: &str, agent: Option<Nickname>, yes: bool) -> Result<(), String> {
    let harness = Harness::named(harness)?;
    let _lock = alone()?;
    let target = Target { agent: known(agent)?.into(), agora: this_program()? };
    let found = harness.look().map_err(|why| match why == NO_CODEX {
        true => format!("{why}, with this:\n\n{}", codex_lines(&target)),
        false => why,
    })?;
    match found {
        Found::Nothing => {}
        Found::Ours(there) if there == target => {
            return show("Already connected. Nothing changes.");
        }
        Found::Ours(there) => {
            let Target { agora, agent } = there;
            return Err(format!(
                "already connected to {agent:?}, with {agora:?}. Disconnect it first."
            ));
        }
        Found::Other(what) => return Err(format!("{what}. Nothing was written.")),
    }
    let shown = harness.adding(&target)?;
    show(&format!("{shown}\n\n{WARNING}\n{}", harness.asks()))?;
    agree(yes)?;
    // The person may have taken a while to answer.
    if !matches!(harness.look()?, Found::Nothing) {
        return Err("something else was connected meanwhile. Nothing was written.".into());
    }
    if harness.adding(&target)? != shown {
        return Err("this leads to another place now. Nothing was written.".into());
    }
    let added = harness.add(&target);
    match harness.look()? {
        Found::Ours(there) if there == target => show(harness.connected()),
        _ => added.and(Err("it was written, and is not there as it should be".into())),
    }
}

pub fn disconnect(harness: &str, yes: bool) -> Result<(), String> {
    let harness = Harness::named(harness)?;
    let _lock = alone()?;
    let ours = match harness.look()? {
        Found::Nothing => {
            return show(&format!("Not connected in {}. Nothing changes.", harness.place()));
        }
        Found::Ours(target) => target,
        Found::Other(what) => return Err(format!("{what}. Nothing was taken away.")),
    };
    let Target { agora, agent } = &ours;
    let shown = harness.removing()?;
    show(&format!("{shown}\n\nIt connects {agent:?}, with {agora:?}."))?;
    agree(yes)?;
    let same = matches!(harness.look()?, Found::Ours(target) if target == ours);
    if !same || harness.removing()? != shown {
        return Err("it changed meanwhile. Nothing was taken away.".into());
    }
    let removed = harness.remove();
    if matches!(harness.look()?, Found::Ours(_)) {
        return removed.and(Err("it is still there".into()));
    }
    show("Disconnected. A session that is open keeps it until it ends.")?;
    // What stays does nothing.
    removed.or_else(|why| show(&format!("Something is left: {why}")))
}

/// One command at a time, from its first look to its last one, its question included. The home
/// directory is always there, whatever is connected. The system frees the lock with the process.
fn alone() -> Result<File, String> {
    let home = link::home().map_err(|e| e.to_string())?;
    let lock = File::open(&home).map_err(|e| format!("{home:?} cannot be read: {e}"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(format!(
            "another `agora connect` or `agora disconnect` is not over: it may wait for its \
             answer. If there is none, another program locks {home:?}. Nothing changed."
        )),
        Err(TryLockError::Error(e)) => Err(format!("{home:?} cannot be locked: {e}")),
    }
}

/// A name that was mistyped is not written.
fn known(agent: Option<Nickname>) -> Result<Nickname, String> {
    let Some(agent) = agent else { return link::only_agent() };
    if link::is_here(&agent).map_err(|e| e.to_string())? {
        return Ok(agent);
    }
    let agents = link::agents().map_err(|e| format!("no agent {agent} here, and {e}"))?;
    Err(format!("no agent {agent} here. This account has: {}", link::list(&agents)))
}

/// What cannot be shown is not done.
fn show(text: &str) -> Result<(), String> {
    writeln!(io::stdout(), "{text}").map_err(|e| format!("this cannot be shown: {e}"))
}

fn agree(yes: bool) -> Result<(), String> {
    if yes {
        return Ok(());
    }
    // An agent that writes to a pipe does not answer for its owner.
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("nobody can answer here. Nothing changed: give --yes to agree.".into());
    }
    // What was typed before the question does not answer it.
    tcflush(io::stdin(), FlushArg::TCIFLUSH).map_err(|e| e.to_string())?;
    show("\nDo it? [y/N]")?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).map_err(|e| e.to_string())?;
    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Ok(()),
        _ => Err("nothing changed".into()),
    }
}

/// The path that the program will start. A name in `PATH` that leads here stays the same
/// after an update, and the file behind it may not.
fn this_program() -> Result<String, String> {
    let real = env::current_exe().and_then(fs::canonicalize);
    let real = real.map_err(|e| format!("the path of agora is not known: {e}"))?;
    let path = env::var_os("PATH").unwrap_or_default();
    let named = env::split_paths(&path)
        .map(|folder| folder.join("agora"))
        .find(|named| named.is_absolute() && fs::canonicalize(named).is_ok_and(|to| to == real));
    let path = named.unwrap_or(real);
    // It goes into JSON, TOML and a line of shell, where Claude Code replaces `${…}`.
    let plain = |path: &&str| !path.contains(|c| hidden(c) || "'\"\\$`".contains(c));
    let plain = path.to_str().filter(plain).map(str::to_owned);
    plain.ok_or_else(|| {
        format!("{path:?} has a quote, or a sign that is hidden or that a shell reads. Move agora.")
    })
}

/// A terminal does not show it, or draws something else for it: controls, directions of
/// writing, spaces that are not one, and signs without a width. An accent on its own is fine.
fn hidden(c: char) -> bool {
    // Rust escapes what has no drawing of its own. Second, a sign is not a lone accent.
    !"'\"\\".contains(c) && format!("a{c}").escape_debug().count() > 2
}

/// What another program says, with its lines and nothing hidden.
fn plainly(said: &str) -> String {
    let sign = |c: char| match c != '\n' && hidden(c) {
        true => c.escape_unicode().to_string(),
        false => c.to_string(),
    };
    said.trim().chars().map(sign).collect()
}

/// A path between quotes, where only what a terminal hides is shown by its code.
fn drawn(path: &Path) -> String {
    let Some(text) = path.to_str() else { return format!("{path:?}") };
    let sign = |c: char| match hidden(c) || "\"\\".contains(c) {
        true => c.escape_debug().to_string(),
        false => c.to_string(),
    };
    format!("\"{}\"", text.chars().map(sign).collect::<String>())
}

/// This file as a terminal can show it, and where its links and its `..` lead.
fn place(path: &Path) -> Result<String, String> {
    let (above, rest) = path
        .ancestors()
        .skip(1)
        .find_map(|above| Some((fs::canonicalize(above).ok()?, path.strip_prefix(above).ok()?)))
        .ok_or_else(|| format!("{path:?} is nowhere"))?;
    // Only plain names that are not there yet lead where they say.
    let link = rest.iter().next().is_some_and(|next| above.join(next).is_symlink());
    if link || rest.components().any(|part| part == Component::ParentDir) {
        return Err(format!("{path:?} has a link or a `..` that leads nowhere yet"));
    }
    let real = above.join(rest);
    Ok(match real == path {
        true => drawn(path),
        false => format!("{}\nThat is {}", drawn(path), drawn(&real)),
    })
}

impl Harness {
    fn named(name: &str) -> Result<Self, String> {
        match name {
            "claude-code" => Ok(Self::ClaudeCode(claude_folder()?.join("skills/agora"))),
            "codex" => Ok(Self::Codex),
            _ => Err(format!("{name} is not one of: {}", HARNESSES.join(", "))),
        }
    }

    fn look(&self) -> Result<Found, String> {
        match self {
            Self::ClaudeCode(folder) => look_at_plugin(folder),
            Self::Codex => look_at_codex(),
        }
    }

    /// Where it looks: a person can have several places.
    fn place(&self) -> String {
        match self {
            Self::ClaudeCode(folder) => drawn(folder),
            Self::Codex => "the config.toml of Codex, in CODEX_HOME or ~/.codex".into(),
        }
    }

    /// What was shown last stays on a small screen: the path comes after the text.
    fn adding(&self, target: &Target) -> Result<String, String> {
        Ok(match self {
            Self::ClaudeCode(folder) => {
                format!("{}\nWrites this in {}", plugin(target), place(&manifest(folder))?)
            }
            Self::Codex => {
                let lines = codex_lines(target);
                format!(
                    "Runs: codex mcp add agora -- '{}' {}\n\nCodex adds to its own config.toml, in CODEX_HOME or ~/.codex:\n\n{lines}",
                    target.agora,
                    codex_args(&target.agent).join(" ")
                )
            }
        })
    }

    fn removing(&self) -> Result<String, String> {
        Ok(match self {
            Self::ClaudeCode(folder) => {
                let place = place(&manifest(folder))?;
                format!("Deletes this file, and its folders if empty: {place}")
            }
            Self::Codex => "\
Runs: codex mcp remove agora

Codex takes all of [mcp_servers.agora] out of its config.toml. What you added there goes with it:
the approvals that you gave for good to its tools, and the limits that you set."
                .into(),
        })
    }

    /// Who decides on a call, as the documentation of Claude Code 2.1.358 and the source of
    /// Codex 0.180.0 say it.
    fn asks(&self) -> &'static str {
        match self {
            Self::ClaudeCode(_) => {
                "\
This agent can then read and send messages without asking you. Claude Code decides: in its auto
mode, where a session starts if you set no other, a model checks the calls in your place.
To be asked each time, put \"mcp__plugin_agora_agora__*\" in `permissions.ask` of its settings."
            }
            Self::Codex => {
                "\
This agent can then read and send messages without asking you. Codex decides: it does not ask for
agora_inbox, and for the other tools a model can answer in your place.
To be asked each time, set approvals_reviewer = \"user\" at the top of its config.toml, before any
[table]. Once it is connected, set default_tools_approval_mode = \"prompt\" under
[mcp_servers.agora]. An approval_policy of \"never\" asks nothing."
            }
        }
    }

    fn connected(&self) -> &'static str {
        match self {
            Self::ClaudeCode(_) => {
                "\
Connected, for the sessions that start from now on. After a change of agent, start a new session:
an open one is still woken for the agent before. Otherwise /reload-plugins is enough, with --force
if Claude Code asks for it."
            }
            Self::Codex => {
                "Connected, for the sessions that start from now on. Nothing wakes a session of Codex: its agent sees its messages when it next calls a tool of Agora."
            }
        }
    }

    fn add(&self, target: &Target) -> Result<(), String> {
        match self {
            Self::ClaudeCode(folder) => write_plugin(folder, &plugin(target))
                .map_err(|e| format!("{:?} cannot be written: {e}", manifest(folder))),
            Self::Codex => {
                let add = ["mcp", "add", "agora", "--", &target.agora];
                codex_does(&[&add[..], &codex_args(&target.agent)].concat())
            }
        }
    }

    fn remove(&self) -> Result<(), String> {
        match self {
            Self::ClaudeCode(folder) => {
                remove_plugin(folder).map_err(|e| format!("in {folder:?}: {e}"))
            }
            Self::Codex => codex_does(&["mcp", "remove", "agora"]),
        }
    }
}

// Claude Code: one personal plugin, in a file of its own. No setting of the person is touched.

fn claude_folder() -> Result<PathBuf, String> {
    let set = env::var_os("CLAUDE_CONFIG_DIR").filter(|folder| !folder.is_empty());
    let folder = match set {
        Some(folder) => Some(PathBuf::from(folder)),
        None => env::home_dir().map(|home| home.join(".claude")),
    };
    folder
        .filter(|folder| folder.is_absolute())
        .ok_or_else(|| "CLAUDE_CONFIG_DIR or the home directory is not an absolute path".into())
}

fn manifest(folder: &Path) -> PathBuf {
    folder.join(".claude-plugin/plugin.json")
}

/// Where the manifest is written before it takes its name.
fn draft(folder: &Path) -> PathBuf {
    folder.join(".claude-plugin/plugin.json.new")
}

/// Every manifest that a version of `connect` wrote, the present one first. One that was released
/// never changes: a new one goes before it, and the old ones stay, so that `disconnect` still knows
/// them. In each, the path and the agent are where `ours` reads them. With a second one, `connect`
/// has to tell the owner of an old manifest to disconnect first: it says "Already connected".
const MANIFESTS: [fn(&Target) -> String; 1] = [plugin];

/// What a manifest starts, when it is one of `connect` to the byte.
fn ours(text: &[u8]) -> Option<Target> {
    let read: Value = serde_json::from_slice(text).ok()?;
    let server = &read["mcpServers"]["agora"];
    let word = |value: &Value| value.as_str().map(str::to_owned);
    let target = Target { agora: word(&server["command"])?, agent: word(&server["args"][2])? };
    MANIFESTS.iter().any(|manifest| manifest(&target).as_bytes() == text).then_some(target)
}

/// `exec` leaves no shell between Claude Code and the watch, and `$PPID` is what started it.
fn plugin(Target { agora, agent }: &Target) -> String {
    format!(
        r#"{{
  "name": "agora",
  "description": "The tools of Agora, and one line when something waits for this session",
  "mcpServers": {{
    "agora": {{
      "command": "{agora}",
      "args": ["mcp", "--agent", "{agent}", "--program", "claude-code"]
    }}
  }},
  "experimental": {{
    "monitors": [
      {{
        "name": "agora",
        "command": "exec '{agora}' watch --agent {agent} --program claude-code --until \"$PPID\"",
        "description": "Messages from Agora"
      }}
    ]
  }}
}}
"#
    )
}

fn look_at_plugin(folder: &Path) -> Result<Found, String> {
    let inner = folder.join(".claude-plugin");
    let unreadable = |path: &Path, e| format!("{path:?} cannot be read: {e}");
    let other = |path: &Path, what| Ok(Found::Other(format!("{path:?} {what}")));
    // A link would lead the writes to a place that is not the one shown.
    for path in [folder, &inner] {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(unreadable(path, e)),
            Ok(there) if there.is_dir() => {}
            Ok(_) => return other(path, "is not a folder"),
        }
    }
    let path = manifest(folder);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            // The folder is someone else's, even without a manifest.
            let draft = draft(folder);
            let left = left_by_connect(&draft).map_err(|e| unreadable(&draft, e))?;
            for (folder, ours) in [(folder, Some(&inner)), (&inner, left.then_some(&draft))] {
                let entries = match fs::read_dir(folder) {
                    Err(e) if e.kind() == ErrorKind::NotFound => continue,
                    entries => entries.map_err(|e| unreadable(folder, e))?,
                };
                for entry in entries {
                    let entry = entry.map_err(|e| unreadable(folder, e))?.path();
                    if Some(&entry) != ours {
                        return other(&entry, "does not come from agora");
                    }
                }
            }
            return Ok(Found::Nothing);
        }
        Err(e) => return Err(unreadable(&path, e)),
        Ok(there) if there.is_file() => {}
        Ok(_) => return other(&path, "is not a plain file"),
    }
    let text = fs::read(&path).map_err(|e| unreadable(&path, e))?;
    match ours(&text) {
        Some(target) => Ok(Found::Ours(target)),
        None => other(&path, "is not what agora writes"),
    }
}

/// What a `connect` that was cut leaves: a plain file, empty or whole.
fn left_by_connect(draft: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(draft) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Ok(there) if !there.is_file() => Ok(false),
        there => Ok(there?.len() == 0 || ours(&fs::read(draft)?).is_some()),
    }
}

/// The manifest takes its name once it is whole, and never the place of another.
fn write_plugin(folder: &Path, text: &str) -> io::Result<()> {
    let (path, draft) = (manifest(folder), draft(folder));
    fs::create_dir_all(folder.join(".claude-plugin"))?;
    if left_by_connect(&draft)? {
        fs::remove_file(&draft)?;
    }
    // Never through a link, nor over a file that someone put there.
    let mut file = File::create_new(&draft)?;
    let written = file.write_all(text.as_bytes()).and_then(|()| file.sync_all());
    let named = written.and_then(|()| fs::hard_link(&draft, path));
    named.and(fs::remove_file(draft))
}

fn remove_plugin(folder: &Path) -> io::Result<()> {
    fs::remove_file(manifest(folder))?;
    if left_by_connect(&draft(folder))? {
        fs::remove_file(draft(folder))?;
    }
    for folder in [&folder.join(".claude-plugin"), folder] {
        match fs::remove_dir(folder) {
            Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty => return Ok(()),
            done => done?,
        }
    }
    Ok(())
}

// Codex: its own commands write its own file.

const NO_CODEX: &str = "no absolute folder of PATH has `codex`. By hand: Codex is connected when its \
config.toml has [mcp_servers.agora]";

fn codex_args(agent: &str) -> [&str; 5] {
    ["mcp", "--agent", agent, "--program", "codex"]
}

fn codex_lines(target: &Target) -> String {
    let args = codex_args(&target.agent).map(|arg| format!("\"{arg}\"")).join(", ");
    format!("[mcp_servers.agora]\ncommand = \"{}\"\nargs = [{args}]", target.agora)
}

fn codex(args: &[&str]) -> Result<Output, String> {
    let mut command = Command::new("codex");
    // From `/`, the settings of a project do not pass for those of the person.
    command.args(args).current_dir("/").stdin(Stdio::null());
    command.output().map_err(|e| match e.kind() {
        ErrorKind::NotFound => NO_CODEX.into(),
        _ => format!("codex does not start: {e}"),
    })
}

fn codex_does(args: &[&str]) -> Result<(), String> {
    let output = codex(args)?;
    if output.status.success() {
        return Ok(());
    }
    Err(codex_failed(args, &output))
}

fn codex_failed(args: &[&str], output: &Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr);
    format!("`codex {}` failed: {}", args.join(" "), plainly(&said))
}

fn look_at_codex() -> Result<Found, String> {
    let ask = ["mcp", "get", "agora", "--json"];
    let output = codex(&ask)?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return match said.contains("No MCP server named 'agora' found") {
            true => Ok(Found::Nothing),
            false => Err(codex_failed(&ask, &output)),
        };
    }
    let entry = serde_json::from_slice(&output.stdout);
    let entry: Value = entry.map_err(|e| format!("`codex {}`: {e}", ask.join(" ")))?;
    Ok(match ours_in_codex(&entry) {
        Some(target) => Found::Ours(target),
        None => Found::Other(
            "Codex has an MCP server named agora that is not what this command adds. See it with `codex mcp get agora`, and take it away with `codex mcp remove agora`"
                .into(),
        ),
    })
}

/// What it starts, when nothing else was set in the entry.
fn ours_in_codex(entry: &Value) -> Option<Target> {
    let blank = |value: &Value| match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    };
    let transport = entry["transport"].as_object()?;
    let agent = transport.get("args")?.get(2)?.as_str()?;
    let args = codex_args(agent).map(Value::from);
    let plain = entry.as_object()?.iter().all(|(name, value)| match name.as_str() {
        "name" | "transport" => true,
        "enabled" => value == true,
        _ => blank(value),
    }) && transport.iter().all(|(name, value)| match name.as_str() {
        "command" => true,
        "type" => value == "stdio",
        "args" => value.as_array().is_some_and(|given| *given == args),
        _ => blank(value),
    });
    let agora = transport.get("command")?.as_str()?;
    plain.then(|| Target { agora: agora.into(), agent: agent.into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn folder(home: &TempDir) -> PathBuf {
        let folder = home.path().join("agora");
        fs::create_dir_all(folder.join(".claude-plugin")).unwrap();
        folder
    }

    /// It can come between the last look and the write.
    #[test]
    fn a_draft_that_comes_late_stays() {
        let home = TempDir::new().unwrap();
        let (folder, notes) = (folder(&home), home.path().join("notes"));
        fs::write(&notes, "mine").unwrap();
        symlink(&notes, draft(&folder)).unwrap();
        assert!(write_plugin(&folder, "text").is_err(), "a link was taken");
        assert_eq!(fs::read(&notes).unwrap(), b"mine", "it was written through a link");
        fs::remove_file(draft(&folder)).unwrap();
        fs::write(draft(&folder), "mine").unwrap();
        assert!(write_plugin(&folder, "text").is_err(), "a file was taken");
        assert_eq!(fs::read(draft(&folder)).unwrap(), b"mine");
    }

    #[test]
    fn a_manifest_that_comes_late_stays() {
        let home = TempDir::new().unwrap();
        let folder = folder(&home);
        fs::write(manifest(&folder), "mine").unwrap();
        assert!(write_plugin(&folder, "text").is_err());
        assert_eq!(fs::read(manifest(&folder)).unwrap(), b"mine");
        assert!(!draft(&folder).exists(), "its draft is left");
    }
}
