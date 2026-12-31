//! `agora stop` and `agora status`: what the owner types. Neither asks the relay, and nothing here
//! lets an agent go on: only a decision that its owner signs in the page does.

use crate::{
    connect::plainly,
    link::{self, Heard, Order, Stopped},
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

/// What is said of an agent, or why nothing can be.
type Answer = Result<Said, String>;
#[derive(Debug, PartialEq)]
struct Said {
    text: String,
    /// The owner has something to do about it.
    calls: bool,
}
impl Said {
    fn well(text: &str) -> Self {
        Self { text: text.to_owned(), calls: false }
    }
}

/// Asks for all of them at the same time: one that is slow holds no other. `first` needs no daemon.
fn all<T>(
    names: &[Nickname],
    first: impl Fn(&Nickname) -> T + Sync,
    ask: impl Fn(&Nickname, T) -> Option<Answer> + Sync,
) -> Vec<Option<Answer>> {
    let both = |name: &Nickname| ask(name, first(name));
    thread::scope(|scope| {
        let both = &both;
        let apart = |name| thread::Builder::new().spawn_scoped(scope, move || both(name));
        let asked: Vec<_> = names.iter().map(|name| (name, apart(name))).collect();
        // The account has no thread left: one after the other, and a daemon can hold the next ones
        // for as long as it likes. So what needs none comes first, for all of them.
        let begun = asked.into_iter().map(|(name, one)| (name, one.map_err(|_| first(name))));
        let begun: Vec<_> = begun.collect();
        let failed = |_| Some(Err("this program failed".to_owned()));
        let answers = begun.into_iter().map(|(name, one)| match one {
            Ok(one) => one.join().unwrap_or_else(failed),
            Err(begun) => ask(name, begun),
        });
        answers.collect()
    })
}

/// Asks the agent that was named, or every one, then answers in the order of their names. An error
/// when the owner has something left to do about one of them.
fn each<T>(
    agent: Option<Nickname>,
    first: impl Fn(&Nickname) -> T + Sync,
    ask: impl Fn(&Nickname, T) -> Answer + Sync,
    last: &str,
) -> Result<(), String> {
    let none = match &agent {
        Some(agent) => format!("no agent {agent} here"),
        None => "this account has no agent yet: `agora desk` adds one".to_owned(),
    };
    let names = agent.map_or_else(link::names, |agent| Ok(vec![agent]));
    let names = names.map_err(|e| e.to_string())?;
    let begin = |name: &Nickname| match link::is_there(name) {
        Ok(true) => Some(Ok(first(name))),
        Ok(false) => None,
        Err(why) => {
            let after = "Nothing was asked of it: end `agora up`, if it runs that agent";
            Some(Err(format!("{why}. {after}")))
        }
    };
    let answers = all(&names, begin, |name, begun| Some(begun?.and_then(|begun| ask(name, begun))));
    let answers = names.iter().zip(answers).filter_map(|(name, answer)| Some((name, answer?)));
    let answers: Vec<_> = answers.collect();
    if answers.is_empty() {
        return Err(none);
    }
    let mut wrong = vec![];
    for (name, answer) in answers {
        // An output that is full does not hide what is wrong with the others.
        let shown = answer.and_then(|Said { text, calls }| {
            show(&format!("{name}: {text}"))?;
            if calls { Err("it needs you".to_owned()) } else { Ok(()) }
        });
        wrong.extend(shown.err().map(|why| format!("{name}: {why}")));
    }
    if !last.is_empty() {
        wrong.extend(show(last).err());
    }
    if wrong.is_empty() { Ok(()) } else { Err(wrong.join("\nagora: ")) }
}

/// What came by the socket, on one line and with nothing that a terminal obeys.
fn plain(text: &str) -> String {
    plainly(&text.replace('\n', " "))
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
    let first = |name: &Nickname| link::write_order(&link::folder(name)?);
    let ask = |name: &Nickname, written| {
        let folder = link::folder(name).map_err(|e| e.to_string())?;
        said(link::stop(&folder, written))
    };
    each(agent, first, ask, "Only the page lets an agent go on: `agora desk`.")
}

/// An error when the owner has something left to do.
fn said(Stopped { heard, written }: Stopped) -> Answer {
    match (heard, written) {
        (Heard::Now, Ok(())) => Ok(Said::well("stopped")),
        (Heard::Now, Err(why)) => Err(format!(
            "stopped, as long as `agora up` runs. The order is not on the disk ({why}): look at \
             `agora status` before you end it"
        )),
        (Heard::Off, Ok(())) => {
            Ok(Said::well("stopped. `agora up` does not run, and will start it so"))
        }
        (Heard::Off, Err(why)) => Err(format!(
            "`agora up` does not run, so nothing leaves. The order is not on the disk ({why}): \
             the agent goes on at the next `agora up`"
        )),
        (Heard::Silent(silent), Ok(())) => Err(format!(
            "NOT known to be stopped: `agora up` gives no answer ({}). The order is on the \
             disk for its next start: end `agora up`",
            plain(&silent)
        )),
        (Heard::Silent(silent), Err(why)) => Err(format!(
            "NOT stopped: `agora up` gives no answer ({}), and the order is not on the disk \
             ({why}): end `agora up`",
            plain(&silent)
        )),
    }
}

/// Where one agent stands, or all of them.
pub fn status(agent: Option<Nickname>) -> Result<(), String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs());
    let ask = |name: &Nickname, ()| {
        let folder = link::folder(name).map_err(|e| e.to_string())?;
        match link::status_and_order(&folder) {
            Ok((Some(status), order)) => Ok(told(&status, order, now)),
            // Its book may have a stop, and only its daemon reads it.
            Ok((None, Order::Absent)) => {
                Ok(Said::well("off. Start `agora up`: only then this says whether it is stopped"))
            }
            Ok((None, _)) => Ok(Said::well("off, and starts stopped. Start `agora up`")),
            Err(why) => Err(format!("`agora up` gives no answer: {}", plain(&why.to_string()))),
        }
    };
    each(agent, |_| (), ask, "")
}

fn told(status: &Status, order: Order, now: u64) -> Said {
    let mut calls = !matches!(status.life, Life::Runs);
    let mut lines = vec![match &status.life {
        Life::Runs => "runs".to_owned(),
        Life::Waits(why) => format!("waits: {}", plain(&why.en)),
        Life::Fell(why) => format!("fell, and tries again: {}", plain(&why.en)),
    }];
    if status.stopped {
        lines[0] += ", stopped";
    }
    match order {
        Order::Absent if status.unsaved => {
            calls = true;
            lines.push("the stop is not on the disk: it holds as long as `agora up` runs".into());
        }
        _ if status.unsaved => {
            let why = "the stop is not in its book yet. The next start is stopped too, and its \
                       other machines do not know yet";
            lines.push(why.into());
        }
        Order::Waits if !status.stopped => {
            calls = true;
            let why = "an order to stop waits on the disk: its next start is stopped. To stop it \
                       now, type `agora stop` again";
            lines.push(why.into());
        }
        _ => {}
    }
    match status.token_ends.map(|ends| ends.get()) {
        Some(ends) if ends <= now => {
            calls = true;
            lines.push("its token has ended: it reads and sends nothing until the next one".into());
        }
        Some(ends) if ends - now <= SOON * DAY => {
            lines.push(format!("its token ends in {} days", (ends - now) / DAY));
        }
        _ => {}
    }
    lines.extend(status.troubles.iter().map(|why| plain(&why.en)));
    for channel in &status.channels {
        let stands = match channel.stands {
            Stands::Follows => "follows",
            Stands::Away => "the relay does not answer",
            Stands::Paused => "paused",
            Stands::Over => "over",
        };
        let home = if channel.is_home { " (home)" } else { "" };
        let why = channel.why.as_ref();
        let why = why.map_or_else(String::new, |why| format!(": {}", plain(&why.en)));
        lines.push(format!("{}{home}: {stands}{why}", channel.label));
    }
    Said { text: lines.join("\n  "), calls }
}

#[cfg(test)]
mod tests {
    use super::{Nickname, Said, all, thread};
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
        let ask = |name: &Nickname, ()| {
            asked.fetch_add(1, SeqCst);
            while asked.load(SeqCst) < names.len() {
                if start.elapsed() > Duration::from_secs(10) {
                    return None;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Some(Ok(Said::well(name.as_str())))
        };
        let answers = all(&agents, |_| (), ask);
        assert_eq!(answers, names.map(|name| Some(Ok(Said::well(name)))));
    }
}
