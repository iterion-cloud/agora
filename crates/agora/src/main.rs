//! `agora`: what a program that runs an agent starts.

use agora::{
    link::{Link, socket},
    mcp,
    say::say_last,
    watch::{End, PATIENCE, Watch},
};
use agora_contract::ids::{Program, Session};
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
usage: agora mcp [--program <name>]
       agora watch [--session <session>] [--json] [--program <name>] [--until <pid>]

  mcp        the tools of Agora, as an MCP server on the standard input and output
  watch      one line for each event, for this session or for those of this folder;
             it ends with its reader, or with the process that --until names

  --program  the program that runs the agent, as its adapter calls it: claude-code
  --session  the identifier that agora_join gave
  --json     each event as a JSON document, for an adapter
  --until    the number of the program, that the watch ends with";

#[derive(Default)]
struct Options {
    program: Option<Program>,
    session: Option<Session>,
    json: bool,
    until: Option<Pid>,
}

fn options(watch: bool, mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        let shape = |e| format!("{arg}: {e}");
        match arg.as_str() {
            "--program" => options.program = Some(Program::try_from(value()?).map_err(shape)?),
            "--session" if watch => {
                options.session = Some(Session::try_from(value()?).map_err(shape)?);
            }
            "--json" if watch => options.json = true,
            "--until" if watch => {
                let pid = value()?.parse().ok().filter(|pid| *pid > 0);
                options.until = Some(Pid::from_raw(pid.ok_or("--until: expected a process")?));
            }
            _ => return Err(format!("no such option: {arg}")),
        }
    }
    Ok(options)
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
    let stat = std::fs::read_to_string(format!("/proc/{program}/stat")).unwrap_or_default();
    let ended = stat.rsplit_once(") ").is_some_and(|(_, state)| state.starts_with(['Z', 'X']));
    !ended && kill(program, None) != Err(Errno::ESRCH)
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
    let path = socket().map_err(|e| e.to_string())?;
    let link = Link { path, program: options.program };
    if !watch {
        return mcp::serve(link, stdin().lock(), stdout()).map_err(|e| e.to_string());
    }
    let until = options.until.map_or(Ok(()), end_with);
    until.and_then(|()| end_with_the_reader()).map_err(|e| e.to_string())?;
    let watch = Watch { session: options.session, json: options.json, patience: PATIENCE };
    match watch.run(&link, &mut stdout()) {
        End::Closed(_) => Ok(()),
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
        Err(why) => {
            say_last(&format!("agora: {why}\n\n{USAGE}"));
            return ExitCode::from(2);
        }
    };
    match run(watch, options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            say_last(&format!("agora: {why}"));
            ExitCode::FAILURE
        }
    }
}
