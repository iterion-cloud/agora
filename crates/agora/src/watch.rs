//! `agora watch`: one line for each event, as soon as it comes.

use crate::{
    link::{Broken, By, Link},
    say::say,
    server::Heard,
    wire::{HAND_OVER, NEXT, Next, WAIT},
};
use agora_contract::{harness::Refusal, ids::Session, relay::read};
use serde_json::value::to_raw_value;
use std::{
    io::{self, ErrorKind, Write},
    thread,
    time::{Duration, Instant},
};

/// How long the daemon can be away before the watch ends, and says so.
pub const PATIENCE: Duration = Duration::from_secs(300);

/// How long `--once` goes on after its first line, when events never stop.
const MOST: Duration = Duration::from_secs(2);

/// Between two tries: from the first to the second, twice as long each time.
const PAUSES: (Duration, Duration) = (Duration::from_millis(100), Duration::from_secs(5));

pub struct Watch {
    /// Without one: every session of the program that started this watch.
    pub session: Option<Session>,
    /// The event as JSON, for an adapter, and not the line for an agent.
    pub json: bool,
    /// It prints what waits as soon as there is something, then ends: for a program that the end
    /// of a command wakes.
    pub once: bool,
    pub patience: Duration,
}

/// Why a watch ended.
#[derive(Debug)]
pub enum End {
    Refused(Refusal),
    /// The daemon was away for too long.
    Gone(Broken),
    /// Nobody reads the lines any more, or they cannot be written.
    Closed(io::Error),
    /// It printed what waited, and was asked for no more.
    Once,
}

impl Watch {
    /// Writes each event once, in order. It goes on from the last one it wrote, so
    /// a daemon that starts again repeats nothing and skips nothing.
    pub fn run(&self, link: &Link, out: &mut impl Write) -> End {
        let mut last = None;
        let mut away: Option<Instant> = None;
        let mut pause = PAUSES.0;
        let mut first: Option<Instant> = None;
        loop {
            // What came with the first event wakes the program once.
            let rest = self.once && first.is_some();
            match self.next(link, last.as_ref(), rest) {
                Ok(Ok((heard, by))) => {
                    if let Some(event) = &heard.event {
                        let line = match self.json {
                            true => serde_json::to_string(event).expect("an event is plain JSON"),
                            false => event.line(),
                        };
                        // In one piece: another program may write to the same place.
                        let written = out.write_all(format!("{line}\n").as_bytes());
                        if let Err(e) = written.and_then(|()| out.flush()) {
                            return End::Closed(e);
                        }
                        by.got();
                        by.noted();
                        let first = *first.get_or_insert_with(Instant::now);
                        if self.once && first.elapsed() > MOST {
                            return End::Once;
                        }
                    } else if rest {
                        return End::Once;
                    }
                    last = Some(heard);
                    (away, pause) = (None, PAUSES.0);
                }
                Ok(Err(_)) | Err(_) if rest => return End::Once,
                Ok(Err(refusal)) => return End::Refused(refusal),
                Err(broken) => {
                    if away.is_none() {
                        say(&format!("agora watch: {broken}. It tries again."));
                    }
                    if away.get_or_insert_with(Instant::now).elapsed() >= self.patience {
                        return End::Gone(broken);
                    }
                    thread::sleep(pause);
                    pause = PAUSES.1.min(pause * 2);
                }
            }
        }
    }

    fn next(
        &self,
        link: &Link,
        last: Option<&Heard>,
        rest: bool,
    ) -> Result<Result<(Heard, By), Refusal>, Broken> {
        let unreadable = |e: String| Broken::Lost(io::Error::new(ErrorKind::InvalidData, e));
        let after = last.map(|last| last.position);
        let kept = last.and_then(|last| last.keeps.clone());
        let next = Next { session: self.session.clone(), after, kept, rest };
        let next = to_raw_value(&next).map_err(|e| unreadable(e.to_string()))?;
        let patience = if rest { HAND_OVER } else { WAIT + Duration::from_secs(10) };
        let (document, by) = match link.ask(NEXT, next, patience)? {
            Ok(answer) => answer,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let heard: Heard =
            read(document.get().as_bytes()).map_err(|e| unreadable(e.to_string()))?;
        // An event that does not move forward would come again and again.
        let stays = |last| heard.position < last || heard.event.is_some() && heard.position == last;
        if after.is_some_and(stays) {
            return Err(unreadable("an event that was already given".into()));
        }
        Ok(Ok((heard, by)))
    }
}
