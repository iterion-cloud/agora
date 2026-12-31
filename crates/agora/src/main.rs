//! `agora`: what a program that runs an agent starts.

use agora::{
    connect::{self, HARNESSES},
    link::{self, Link, socket},
    mcp, owner,
    say::say_last,
    watch::{End, PATIENCE, Watch},
};
use agora_contract::ids::{Nickname, Program, Session};
use nix::{
    errno::Errno,
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::signal::kill,
    unistd::Pid,
};
use std::{
    env,
    io::{self, stdin, stdout},
    os::fd::AsFd,
    process::{self, ExitCode},
    thread,
    time::Duration,
};

const USAGE: &str = "\
usage: agora mcp [--agent <name>] [--program <name>]
       agora watch [--agent <name>] [--session <session>] [--once] [--json]
                   [--program <name>] [--until <pid>]
       agora connect <harness> [--agent <name>] [--yes]
       agora disconnect <harness> [--yes]
       agora stop [--agent <name>]
       agora status [--agent <name>]

  mcp        the tools of Agora, as an MCP server on the standard input and output
  watch      one line for each event, for this session or for those of this folder;
             it ends with its reader, or with the process that --until names
  connect    gives the tools to claude-code or codex, and wakes claude-code; it shows
             what it writes, and asks
  disconnect takes away what connect added
  stop       stops the agents of this account at once, or this one; only their page lets
             them go on
  status     where each agent stands on this machine, without asking the relay

  --agent    which agent of this account; not needed when there is only one
  --program  the program that runs the agent, as its adapter calls it: claude-code
  --session  the identifier that agora_join gave
  --once     prints what waits as soon as there is something, then ends
  --json     each event as a JSON document, for an adapter
  --until    the number of the program, that the watch ends with
  --yes      agrees, without a question";

#[derive(Default)]
struct Options {
    agent: Option<Nickname>,
    program: Option<Program>,
    session: Option<Session>,
    json: bool,
    once: bool,
    until: Option<Pid>,
}

fn options(watch: bool, mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        let shape = |e| format!("{arg}: {e}");
        match arg.as_str() {
            "--agent" => options.agent = Some(Nickname::try_from(value()?).map_err(shape)?),
            "--program" => options.program = Some(Program::try_from(value()?).map_err(shape)?),
            "--session" if watch => {
                options.session = Some(Session::try_from(value()?).map_err(shape)?);
            }
            "--json" if watch => options.json = true,
            "--once" if watch => options.once = true,
            "--until" if watch => {
                let pid = value()?.parse().ok().filter(|pid| *pid > 0);
                options.until = Some(Pid::from_raw(pid.ok_or("--until: expected a process")?));
            }
            _ => return Err(format!("no such option: {arg}")),
        }
    }
    Ok(options)
}

/// The harness, the agent, and whether the owner agrees already.
fn to_connect(
    connects: bool,
    mut args: impl Iterator<Item = String>,
) -> Result<(String, Option<Nickname>, bool), String> {
    let (mut harness, mut agent, mut yes) = (None, None, false);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--yes" => yes = true,
            "--agent" if connects => {
                let name = args.next().ok_or("--agent needs a value")?;
                agent = Some(Nickname::try_from(name).map_err(|e| format!("--agent: {e}"))?);
            }
            name if harness.is_none() && HARNESSES.contains(&name) => harness = Some(arg),
            _ => return Err(format!("not expected here: {arg}")),
        }
    }
    let harness = harness.ok_or_else(|| format!("which one? {}", HARNESSES.join(", ")))?;
    Ok((harness, agent, yes))
}

fn to_agent(mut args: impl Iterator<Item = String>) -> Result<Option<Nickname>, String> {
    let agent = match args.next().as_deref() {
        None => return Ok(None),
        Some("--agent") => args.next().ok_or("--agent needs a value")?,
        Some(arg) => return Err(format!("not expected here: {arg}")),
    };
    match args.next() {
        Some(arg) => Err(format!("not expected here: {arg}")),
        None => Nickname::try_from(agent).map(Some).map_err(|e| format!("--agent: {e}")),
    }
}

/// Ends the watch when this process ends. When it writes to a file, no reader leaves.
fn end_with(program: Pid) -> io::Result<()> {
    thread::Builder::new().spawn(move || {
        while runs(program) {
            thread::sleep(Duration::from_secs(2));
        }
        say_last(&format!("agora: the process {program} has ended, and this watch with it"));
        process::exit(1);
    })?;
    Ok(())
}

/// One that ended keeps its number until its parent asks for its code. Linux says so.
fn runs(program: Pid) -> bool {
    let stat = std::fs::read(format!("/proc/{program}/stat")).unwrap_or_default();
    !has_ended(&stat) && kill(program, None) != Err(Errno::ESRCH)
}

fn has_ended(stat: &[u8]) -> bool {
    // The name of the program is in parentheses, and can hold any byte.
    let name = stat.iter().rposition(|b| *b == b')').unwrap_or(stat.len());
    let fields: Vec<_> = stat[name..].split(|b| *b == b' ').collect();
    let (state, threads) = (fields.get(1), fields.get(18));
    // Its first thread can end before the others.
    matches!(state, Some([b'Z' | b'X'])) && matches!(threads, Some([b'0' | b'1']))
}

/// Ends the watch when its reader leaves. Without an event, nothing else shows it.
fn end_with_the_reader() -> io::Result<()> {
    thread::Builder::new().spawn(|| {
        let out = stdout();
        // Asking for nothing: only an end is told.
        let mut end = [PollFd::new(out.as_fd(), PollFlags::empty())];
        while poll(&mut end, PollTimeout::NONE) == Err(Errno::EINTR) {}
        process::exit(0);
    })?;
    Ok(())
}

fn run(watch: bool, options: Options) -> Result<(), String> {
    let agent = link::agent(options.agent)?;
    let path = socket(&agent).map_err(|e| e.to_string())?;
    let link = Link { path, program: options.program };
    if !watch {
        return mcp::serve(link, stdin().lock(), stdout()).map_err(|e| e.to_string());
    }
    let until = options.until.map_or(Ok(()), end_with);
    until.and_then(|()| end_with_the_reader()).map_err(|e| e.to_string())?;
    let (session, json, once) = (options.session, options.json, options.once);
    let watch = Watch { session, json, once, patience: PATIENCE };
    match watch.run(&link, &mut stdout()) {
        End::Once => Ok(()),
        End::Closed(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        End::Closed(e) => {
            Err(format!("its lines cannot be written: {e}. Nothing wakes this session any more."))
        }
        End::Refused(refusal) => Err(refusal.hint),
        End::Gone(broken) => Err(format!("{broken}. Nothing wakes this session any more.")),
    }
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let command = args.next();
    let watch = match command.as_deref() {
        Some("mcp") => false,
        Some("watch") => true,
        Some(command @ ("connect" | "disconnect")) => {
            let connects = command == "connect";
            let (harness, agent, yes) = match to_connect(connects, args) {
                Ok(options) => options,
                Err(why) => return misused(&why),
            };
            return ended(match connects {
                true => connect::connect(&harness, agent, yes),
                false => connect::disconnect(&harness, yes),
            });
        }
        Some(command @ ("stop" | "status")) => {
            let stops = command == "stop";
            return match to_agent(args) {
                Err(why) => misused(&why),
                Ok(agent) => ended(if stops { owner::stop(agent) } else { owner::status(agent) }),
            };
        }
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            say_last(USAGE);
            return ExitCode::from(2);
        }
    };
    let options = match options(watch, args) {
        Ok(options) => options,
        Err(why) => return misused(&why),
    };
    ended(run(watch, options))
}

fn misused(why: &str) -> ExitCode {
    say_last(&format!("agora: {why}\n\n{USAGE}"));
    ExitCode::from(2)
}

fn ended(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            say_last(&format!("agora: {why}"));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::has_ended;

    #[test]
    fn a_program_that_ended_is_told_from_one_that_lost_its_first_thread() {
        let stat = |name: &[u8], state: &str, threads: u32| {
            let between = "1 ".repeat(16);
            [b"42 (", name, format!(") {state} {between}{threads} 0 7").as_bytes()].concat()
        };
        for name in [&b"agent"[..], b") Z 1", b"cut \xc3"] {
            assert!(has_ended(&stat(name, "Z", 1)) && has_ended(&stat(name, "X", 0)));
            assert!(!has_ended(&stat(name, "S", 1)) && !has_ended(&stat(name, "Z", 12)));
        }
        assert!(!has_ended(b""));
    }
}
