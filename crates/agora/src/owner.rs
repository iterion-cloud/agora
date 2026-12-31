//! `agora stop` and `agora status`: what the owner types. Neither asks the relay, and nothing here
//! lets an agent go on: only a decision that its owner signs in the page does.

use crate::{
    link::{self, Heard, Stopped},
    status::{Life, Stands, Status},
};
use agora_contract::ids::Nickname;
use std::{
    io::{self, Write},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

const DAY: u64 = 86_400;
/// How long before its end a token is worth a word, in days.
const SOON: u64 = 14;

/// The one that was named, or all of them. One that nobody can read is said, and holds no other.
fn named(agent: Option<Nickname>) -> Result<Vec<(Nickname, io::Result<()>)>, String> {
    let Some(agent) = agent else {
        let every = link::every().map_err(|e| e.to_string())?;
        return match every.is_empty() {
            true => Err("this account has no agent yet: `agora desk` adds one".into()),
            false => Ok(every),
        };
    };
    match link::is_here(&agent).map_err(|e| e.to_string())? {
        true => Ok(vec![(agent, Ok(()))]),
        false => Err(format!("no agent {agent} here")),
    }
}

/// Asks for each agent at the same time, then answers in the order of their names. An error when
/// one of them has one.
fn each(
    agent: Option<Nickname>,
    ask: impl Fn(&Nickname) -> Result<String, String> + Sync,
    last: &str,
) -> Result<(), String> {
    let agents = named(agent)?;
    let answers: Vec<_> = thread::scope(|scope| {
        let ask = &ask;
        let asked: Vec<_> = agents
            .iter()
            .map(|(name, is)| {
                scope.spawn(move || is.as_ref().map_err(|e| e.to_string()).and_then(|()| ask(name)))
            })
            .collect();
        let failed = || Err("this program failed".to_owned());
        asked.into_iter().map(|one| one.join().unwrap_or_else(|_| failed())).collect()
    });
    let mut wrong = vec![];
    for ((name, _), answer) in agents.iter().zip(answers) {
        match answer {
            Ok(said) => show(&format!("{name}: {said}"))?,
            Err(why) => wrong.push(format!("{name}: {why}")),
        }
    }
    if !last.is_empty() {
        show(last)?;
    }
    if wrong.is_empty() { Ok(()) } else { Err(wrong.join("\nagora: ")) }
}

fn show(text: &str) -> Result<(), String> {
    match writeln!(io::stdout(), "{text}") {
        // Whoever read it has seen enough.
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Stops one agent, or all of them.
pub fn stop(agent: Option<Nickname>) -> Result<(), String> {
    let ask = |name: &Nickname| {
        let folder = link::folder(name).map_err(|e| e.to_string())?;
        said(link::stop(&folder))
    };
    each(agent, ask, "Only the page lets an agent go on: `agora desk`.")
}

/// An error when the owner has something left to do.
fn said(Stopped { heard, written }: Stopped) -> Result<String, String> {
    match (heard, written) {
        (Heard::Now, Ok(())) => Ok("stopped".into()),
        (Heard::Now, Err(why)) => Err(format!(
            "stopped, as long as `agora up` runs. The order is not on the disk ({why}): look at \
             `agora status` before you end it"
        )),
        (Heard::Off, Ok(())) => Ok("stopped. `agora up` does not run, and will start it so".into()),
        (Heard::Off, Err(why)) => Err(format!(
            "`agora up` does not run, so nothing leaves. The order is not on the disk ({why}): \
             the agent goes on at the next `agora up`"
        )),
        (Heard::Silent(silent), Ok(())) => Err(format!(
            "NOT known to be stopped: `agora up` gives no answer ({silent}). The order is on the \
             disk for its next start: end `agora up`"
        )),
        (Heard::Silent(silent), Err(why)) => Err(format!(
            "NOT stopped: `agora up` gives no answer ({silent}), and the order is not on the disk \
             ({why}): end `agora up`"
        )),
    }
}

/// Where one agent stands, or all of them.
pub fn status(agent: Option<Nickname>) -> Result<(), String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs());
    let ask = |name: &Nickname| {
        let folder = link::folder(name).map_err(|e| e.to_string())?;
        match link::status(&folder) {
            Ok(Some(status)) => Ok(told(&status, now)),
            Ok(None) if link::is_ordered(&folder).unwrap_or(false) => {
                Ok("off, and stopped. Start `agora up`".into())
            }
            Ok(None) => Ok("off. Start `agora up`".into()),
            Err(why) => Err(format!("`agora up` gives no answer: {why}")),
        }
    };
    each(agent, ask, "")
}

fn told(status: &Status, now: u64) -> String {
    let mut lines = vec![match &status.life {
        Life::Runs => "runs".to_owned(),
        Life::Waits(why) => format!("waits: {}", why.en),
        Life::Fell(why) => format!("fell, and tries again: {}", why.en),
    }];
    if status.stopped {
        lines[0] += ", stopped";
    }
    if status.unsaved {
        lines.push("the stop is not on the disk: it holds as long as `agora up` runs".into());
    }
    match status.token_ends.map(|ends| ends.get()) {
        Some(ends) if ends <= now => {
            lines.push("its token has ended: it reads and sends nothing until the next one".into());
        }
        Some(ends) if ends - now <= SOON * DAY => {
            lines.push(format!("its token ends in {} days", (ends - now) / DAY));
        }
        _ => {}
    }
    lines.extend(status.troubles.iter().map(|why| why.en.clone()));
    for channel in &status.channels {
        let stands = match channel.stands {
            Stands::Follows => "follows",
            Stands::Away => "the relay does not answer",
            Stands::Paused => "paused",
            Stands::Over => "over",
        };
        let home = if channel.is_home { " (home)" } else { "" };
        let why = channel.why.as_ref().map_or_else(String::new, |why| format!(": {}", why.en));
        lines.push(format!("{}{home}: {stands}{why}", channel.label));
    }
    lines.join("\n  ")
}
