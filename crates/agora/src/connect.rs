//! `agora connect` and `agora disconnect`: what a program needs to start `agora mcp`, and
//! `agora watch` when it can be woken. See `docs/connect.md`.

use crate::link;
use agora_contract::ids::Nickname;
use serde_json::Value;
use std::{
    env,
    fs::{self, File},
    io::{self, ErrorKind, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

pub const HARNESSES: [&str; 2] = ["claude-code", "codex"];

const WARNING: &str = "\
Every message that this agent reads goes to the provider of its model.
Nothing here allows a tool: the program still asks you.";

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
                "already connected to {agent}, with {agora}. Disconnect it first."
            ));
        }
        Found::Other(what) => return Err(format!("{what}. Nothing was written.")),
    }
    show(&format!("{}\n\n{WARNING}", harness.adding(&target)))?;
    agree(yes)?;
    // The person may have taken a while to answer.
    if !matches!(harness.look()?, Found::Nothing) {
        return Err("something else was connected meanwhile. Nothing was written.".into());
    }
    harness.add(&target)?;
    match harness.look()? {
        Found::Ours(there) if there == target => show(harness.connected()),
        _ => Err("it was written, and is not there as it should be".into()),
    }
}

pub fn disconnect(harness: &str, yes: bool) -> Result<(), String> {
    let harness = Harness::named(harness)?;
    let ours = match harness.look()? {
        Found::Nothing => return show("Not connected. Nothing changes."),
        Found::Ours(target) => target,
        Found::Other(what) => return Err(format!("{what}. Nothing was taken away.")),
    };
    show(&harness.removing())?;
    agree(yes)?;
    if !matches!(harness.look()?, Found::Ours(target) if target == ours) {
        return Err("it changed meanwhile. Nothing was taken away.".into());
    }
    harness.remove()?;
    match harness.look()? {
        Found::Ours(_) => Err("it is still there".into()),
        _ => show("Disconnected. A session that is open keeps it until it ends."),
    }
}

/// A name that was mistyped is not written.
fn known(agent: Option<Nickname>) -> Result<Nickname, String> {
    let Some(agent) = agent else { return link::only_agent() };
    let agents = link::agents().map_err(|e| e.to_string())?;
    match agents.contains(&agent) {
        true => Ok(agent),
        false => Err(format!("no agent {agent} here. This account has: {}", link::list(&agents))),
    }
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
    if !io::stdin().is_terminal() {
        return Err("nobody can answer here. Nothing changed: give --yes to agree.".into());
    }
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
    let plain = |path: &&str| !path.contains(|c: char| c.is_control() || "'\"\\$`".contains(c));
    let plain = path.to_str().filter(plain).map(str::to_owned);
    plain.ok_or_else(|| format!("{path:?} has a quote or a sign that a shell reads. Move agora."))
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

    fn adding(&self, target: &Target) -> String {
        match self {
            Self::ClaudeCode(folder) => {
                format!("Writes {}:\n\n{}", manifest(folder).display(), plugin(target))
            }
            Self::Codex => {
                let lines = codex_lines(target);
                format!(
                    "Runs: codex mcp add agora -- '{}' {}\n\nCodex adds to its own config.toml, in CODEX_HOME or ~/.codex:\n\n{lines}",
                    target.agora,
                    codex_args(&target.agent).join(" ")
                )
            }
        }
    }

    fn removing(&self) -> String {
        match self {
            Self::ClaudeCode(folder) => {
                format!("Deletes {}, and its folder if empty.", manifest(folder).display())
            }
            Self::Codex => "\
Runs: codex mcp remove agora

Codex takes [mcp_servers.agora] out of its config.toml. The approvals that you gave for good to
its tools go with it."
                .into(),
        }
    }

    fn connected(&self) -> &'static str {
        match self {
            Self::ClaudeCode(_) => {
                "Connected, for the sessions that start from now on. In an open one: /reload-plugins"
            }
            Self::Codex => {
                "Connected, for the sessions that start from now on. Nothing wakes a session of Codex: its agent sees its messages when it next calls a tool of Agora."
            }
        }
    }

    fn add(&self, target: &Target) -> Result<(), String> {
        match self {
            Self::ClaudeCode(folder) => write_plugin(folder, &plugin(target))
                .map_err(|e| format!("{} cannot be written: {e}", manifest(folder).display())),
            Self::Codex => {
                let add = ["mcp", "add", "agora", "--", &target.agora];
                codex_does(&[&add[..], &codex_args(&target.agent)].concat())
            }
        }
    }

    fn remove(&self) -> Result<(), String> {
        match self {
            Self::ClaudeCode(folder) => remove_plugin(folder)
                .map_err(|e| format!("{} cannot be deleted: {e}", folder.display())),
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
    let unreadable = |path: &Path, e| format!("{} cannot be read: {e}", path.display());
    let other = |path: &Path, what| Ok(Found::Other(format!("{} {what}", path.display())));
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
            for (folder, ours) in [(folder, &inner), (&inner, &draft(folder))] {
                let entries = match fs::read_dir(folder) {
                    Err(e) if e.kind() == ErrorKind::NotFound => continue,
                    entries => entries.map_err(|e| unreadable(folder, e))?,
                };
                for entry in entries {
                    let entry = entry.map_err(|e| unreadable(folder, e))?.path();
                    if entry != *ours {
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
    let read: Value = serde_json::from_slice(&text).unwrap_or_default();
    let server = &read["mcpServers"]["agora"];
    let word = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let target = Target { agora: word(&server["command"]), agent: word(&server["args"][2]) };
    match plugin(&target).as_bytes() == text {
        true => Ok(Found::Ours(target)),
        false => other(&path, "is not what agora writes"),
    }
}

/// The manifest takes its name once it is whole, and never the place of another.
fn write_plugin(folder: &Path, text: &str) -> io::Result<()> {
    let (path, draft) = (manifest(folder), draft(folder));
    fs::create_dir_all(folder.join(".claude-plugin"))?;
    let mut file = File::create(&draft)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::hard_link(&draft, path)?;
    fs::remove_file(draft)
}

fn remove_plugin(folder: &Path) -> io::Result<()> {
    fs::remove_file(manifest(folder))?;
    match fs::remove_file(draft(folder)) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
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

const NO_CODEX: &str = "there is no `codex` in PATH. By hand: Codex is connected when its \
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
    format!("`codex {}` failed: {}", args.join(" "), said.trim())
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
            "Codex has an MCP server named agora that is not what this command adds. See it with `codex mcp get agora`"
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
