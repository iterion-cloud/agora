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

type Answer = Result<String, String>;

/// Asks for all of them at the same time: one that is slow holds no other.
fn all(
    names: &[Nickname],
    ask: impl Fn(&Nickname) -> Option<Answer> + Sync,
) -> Vec<Option<Answer>> {
    thread::scope(|scope| {
        let ask = &ask;
        let apart = |name| thread::Builder::new().spawn_scoped(scope, move || ask(name));
        let asked: Vec<_> = names.iter().map(|name| (name, apart(name))).collect();
        let failed = |_| Some(Err("this program failed".to_owned()));
        let answers = asked.into_iter().map(|(name, one)| match one {
            Ok(one) => one.join().unwrap_or_else(failed),
            // The account has no thread left: one after the other.
            Err(_) => ask(name),
        });
        answers.collect()
    })
}

/// Asks the agent that was named, or every one, then answers in the order of their names. An error
/// when one of them has one, or when nobody can read it.
fn each(
    agent: Option<Nickname>,
    ask: impl Fn(&Nickname) -> Answer + Sync,
    last: &str,
) -> Result<(), String> {
    let none = match &agent {
        Some(agent) => format!("no agent {agent} here"),
        None => "this account has no agent yet: `agora desk` adds one".to_owned(),
    };
    let names = agent.map_or_else(link::names, |agent| Ok(vec![agent]));
    let names = names.map_err(|e| e.to_string())?;
    let answers = all(&names, |name| match link::is_there(name) {
        Ok(true) => Some(ask(name)),
        Ok(false) => None,
        Err(why) => {
            let after = "Nothing was asked of it: end `agora up`, if it runs that agent";
            Some(Err(format!("{why}. {after}")))
        }
    });
    let answers = names.iter().zip(answers).filter_map(|(name, answer)| Some((name, answer?)));
    let answers: Vec<_> = answers.collect();
    if answers.is_empty() {
        return Err(none);
    }
    let mut wrong = vec![];
    for (name, answer) in answers {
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

#[cfg(test)]
mod tests {
    use super::{Nickname, all, thread};
    use std::{
        sync::atomic::{AtomicUsize, Ordering::SeqCst},
        time::{Duration, Instant},
    };

    /// Each one waits for the others: all have to be asked at once.
    #[test]
    fn one_that_is_slow_holds_no_other() {
        let names = ["first", "second", "third"];
        let agents = names.map(|name| Nickname::try_from(name).unwrap());
        let (asked, start) = (AtomicUsize::new(0), Instant::now());
        let answers = all(&agents, |name| {
            asked.fetch_add(1, SeqCst);
            while asked.load(SeqCst) < names.len() {
                if start.elapsed() > Duration::from_secs(10) {
                    return None;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Some(Ok(name.to_string()))
        });
        assert_eq!(answers, names.map(|name| Some(Ok(name.to_owned()))));
    }
}
