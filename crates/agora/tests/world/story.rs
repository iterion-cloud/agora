//! Stories at random. The rules of the pages are written here a second time, from what
//! happened in the logs, and looked at each time something is given to a keeper, and at the
//! end, once every obstacle is gone.

use super::world::*;
use agora::server::Fault;
use agora_contract::{
    claims::{Claims, Holder},
    harness::{Error, Held, Outcome, Unsent},
    ids::{LogId, MessageId, PersonId, Session},
    message::{Address, CLAIM, Claim, Content, Message, Receipt, Reference, Scope, State},
    policy::{Class, Writers},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

type People = BTreeSet<PersonId>;

/// One file of the owner, as the rules below read it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Wants {
    asks: bool,
    always: bool,
    /// Nothing may be sent in the room.
    never: bool,
    per_hour: usize,
    /// The role of a session is hidden.
    hides: bool,
}
impl Wants {
    const FREE: Self =
        Self { asks: false, always: false, never: false, per_hour: 3600, hides: false };
    const ALL: [Self; 7] = [
        Self { hides: true, ..Self::FREE },
        Self { hides: true, asks: true, ..Self::FREE },
        Self::FREE,
        Self { asks: true, ..Self::FREE },
        Self { asks: true, per_hour: 3, ..Self::FREE },
        Self { always: true, ..Self::FREE },
        Self { never: true, asks: true, ..Self::FREE },
    ];
    fn file(self) -> Value {
        let ask = ["wider_audience", "first_contact", "secret"];
        let ask = if self.asks { &ask[..] } else { &[] };
        let send = if self.always { "ask" } else { "freely" };
        let room = if self.never { json!({"send": "never"}) } else { json!({}) };
        json!({"preset": "autonomous", "show": {"role": !self.hides}, "limits": {
            "default": {"ask": ask, "send": send, "per_hour": self.per_hour},
            "channels": {"room": room}}})
    }
}

/// What the `.agora.yaml` of a project says, when there is one.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
enum Project {
    #[default]
    None,
    Ask,
    Never,
}

/// What a session gave to send.
struct Text {
    session: Session,
    project: usize,
    channel: usize,
    n: u64,
    is_secret: bool,
    /// The entry that it answers.
    answers: Option<u64>,
    to: Vec<PersonId>,
    /// How much of what the projects read had been read then.
    knew: usize,
    at: u64,
    /// Every reason to ask that there was, since it was given.
    reasons: BTreeSet<Held>,
    declined: bool,
}

/// A draft, as the home has it.
#[derive(Clone)]
struct Asked {
    why: Vec<Held>,
    sources: Vec<usize>,
    channel: usize,
    /// How far the channel of the message was read when the draft was written, at the latest.
    seen: u64,
    /// What it asks about.
    text: String,
    /// The time of the approval that counts, and how far it goes.
    approved: Option<(u64, Scope)>,
    /// The last decision of the home when it was written.
    decided: u64,
    is_answered: bool,
}

/// What this machine read, and what follows from it.
#[derive(Default)]
struct Pages {
    read: BTreeMap<usize, u64>,
    /// The configuration in force, with the entry of the last decision.
    wants: Option<Wants>,
    decided: u64,
    is_stopped: bool,
    is_halted: bool,
    /// By the entry that holds it.
    files: BTreeMap<u64, (Wants, u64, bool)>,
    /// Which project read what: the people who had it, and the strictest class since.
    had: Vec<(usize, usize, People, bool)>,
    contacts: BTreeSet<PersonId>,
    wrote_in: BTreeSet<usize>,
    texts: BTreeMap<String, Text>,
    asked: BTreeMap<MessageId, Asked>,
    /// When something of the agent was given to the keeper of a channel, by its text, or by the
    /// identifier of a claim.
    left: BTreeMap<(usize, String), u64>,
    /// Who has the letter of which message.
    got: BTreeMap<(usize, u64), Session>,
    called: BTreeMap<Session, u64>,
    /// The messages that came while this device was out.
    missed: BTreeSet<(usize, u64)>,
    /// The channels that are read to their end since the last start, or since the last time
    /// that the relay was away.
    fresh: BTreeSet<usize>,
    projects: [Project; 2],
    /// Those that were paused, and not asked about since.
    paused: BTreeSet<usize>,
    /// Those that this device is in, as far as the book knows.
    open: BTreeSet<usize>,
    /// What the keepers have in hand, by the channel and the identifier of the message.
    /// The first one leaves first.
    hands: Vec<(usize, Message)>,
    /// How much was read when each introduction was written.
    introduced: BTreeMap<MessageId, usize>,
    /// The sessions whose introduction did not leave.
    untold: BTreeSet<(usize, Session)>,
    /// When someone came in a channel, the last time.
    joined: BTreeMap<(usize, PersonId), u64>,
    /// When the keeper of each channel called last.
    spoke: BTreeMap<usize, u64>,
    /// The drafts of each text that this device read in its home.
    shown: BTreeMap<String, BTreeSet<MessageId>>,
    /// What the relay refused, by its text, and the sessions that it kept from being introduced.
    refused: BTreeSet<String>,
    unnamed: BTreeSet<Session>,
    /// It refused a stop: nothing says it again before the daemon starts again.
    is_mute: bool,
}

struct Story {
    world: World,
    pages: Pages,
    /// When the event that is told now happened.
    clock: u64,
    sessions: Vec<Session>,
    said: Vec<String>,
    count: usize,
    /// A note that was given up can come after what took its place.
    has_ghosts: bool,
    /// The channels that this device was put out of, once at least.
    was_out: BTreeSet<usize>,
}

fn person(one: usize) -> PersonId {
    owner(one).person().clone()
}
fn people(line: &Line) -> People {
    line.members.iter().map(|one| person(*one)).collect()
}

impl Story {
    fn new(seed: u64) -> Self {
        let mut world = World::new(seed);
        world.breaks = [0, 40, 12][seed as usize % 3];
        let has_ghosts = seed % 2 == 1;
        world.keeps_limbo = has_ghosts;
        world.counts_silence = !seed.is_multiple_of(5);
        world.interleaves = !seed.is_multiple_of(7);
        world.refuses = if seed % 4 == 3 { 30 } else { 0 };
        let pages = Pages { is_stopped: true, ..Pages::default() };
        Self {
            world,
            pages,
            clock: START,
            sessions: vec![],
            said: vec![format!("seed {seed}")],
            count: 0,
            has_ghosts,
            was_out: BTreeSet::new(),
        }
    }
    fn why(&self) -> String {
        self.said.join("\n")
    }
    fn line(&self, c: usize) -> &Line {
        &self.world.logs[c].lines[self.pages.read[&c] as usize - 1]
    }

    /// Whether nobody but the owner and the agent is in the home.
    fn is_closed(&self) -> bool {
        self.pages.open.contains(&HOME) && !self.line(HOME).members.contains(&INTRUDER)
    }
    fn is_stopped(&self) -> bool {
        self.pages.is_stopped || self.pages.is_halted || !self.is_closed()
    }

    // What the machine learns.

    fn came(&mut self, c: usize, at: u64) {
        if self.pages.read.get(&c).is_some_and(|read| at <= *read) {
            return;
        }
        let line = self.world.logs[c].lines[at as usize - 1].clone();
        // After a hole, nobody knows who was there meanwhile.
        let last = self.pages.read.get(&c).copied().unwrap_or(0);
        self.pages.missed.extend((last + 1..at).map(|at| (c, at)));
        let before =
            (at > 1 && last + 1 == at).then(|| self.world.logs[c].lines[at as usize - 2].clone());
        self.pages.read.insert(c, at);
        let was = before.as_ref().map(people).unwrap_or_default();
        for one in people(&line).difference(&was) {
            self.pages.joined.insert((c, one.clone()), at);
        }
        if line.policy.class == Class::Restricted {
            let had = self.pages.had.iter_mut().filter(|(_, channel, ..)| *channel == c);
            had.for_each(|(.., restricted)| *restricted = true);
        }
        if c == HOME {
            if self.world.keepers[c].back == Some(at as usize - 1) {
                // It is another home, where nothing was asked yet.
                (self.pages.is_stopped, self.pages.decided) = (true, at);
                for asked in self.pages.asked.values_mut() {
                    (asked.is_answered, asked.approved) = (true, None);
                }
            }
            let came = before
                .is_none_or(|before| line.members.iter().any(|one| !before.members.contains(one)));
            if came {
                self.pages.decided = at;
            }
            self.home(at, &line);
        }
        self.counts(c, at, &line);
        self.look();
    }

    /// What the log shows of this agent makes its contacts, and fills its hour.
    fn counts(&mut self, c: usize, at: u64, line: &Line) {
        let (author, bytes) = match &line.put {
            Put::Note(author, bytes) => (*author, bytes),
            Put::Mine(_, bytes) => (ME, bytes),
            _ => return,
        };
        if author != ME && author != TWIN {
            return;
        }
        let message = Message::read(bytes, &identity(author)).unwrap();
        if author == ME {
            self.pages.hands.retain(|(channel, one)| *channel != c || one.id != message.id);
        }
        let mut before = self.world.logs[c].messages().into_iter();
        let missed = &self.pages.missed;
        if before.any(|(n, _, one)| n < at && one.id == message.id && !missed.contains(&(c, n))) {
            return;
        }
        let is_text = author == ME && self.is_text(&message)
            || matches!(message.content, Content::Note | Content::Question | Content::Action);
        let now = self.clock;
        if author == ME && is_text {
            self.writes_to(c, &message);
        }
        if is_text || matches!(message.content, Content::Claim(_)) {
            let (name, time) = match author {
                ME => (self.name(&message), now),
                _ => (message.id.to_string(), line.time.min(now)),
            };
            self.pages.left.insert((c, name), time);
        }
    }

    /// Whether it holds words that a session gave, and is no draft of them.
    fn is_text(&self, message: &Message) -> bool {
        !matches!(message.content, Content::Draft(_))
            && self.pages.texts.contains_key(&message.text)
    }
    fn writes_to(&mut self, c: usize, message: &Message) {
        let to = self.readers(c, message);
        self.pages.contacts.extend(to);
        self.pages.wrote_in.insert(c);
    }
    fn readers(&self, c: usize, message: &Message) -> People {
        let to = &self.pages.texts[&message.text].to;
        if to.is_empty() { people(self.line(c)) } else { to.iter().cloned().collect() }
    }
    /// The channels and the people that the agent wrote to before this text: in the log, or in
    /// what the keeper of this channel sends first.
    fn before_it(&self, c: usize, name: &str) -> (BTreeSet<usize>, People) {
        let (mut channels, mut contacts) =
            (self.pages.wrote_in.clone(), self.pages.contacts.clone());
        for (_, one) in self.pages.hands.iter().filter(|(channel, _)| *channel == c) {
            if one.text == name && !matches!(one.content, Content::Draft(_)) {
                break;
            }
            if self.is_text(one) {
                channels.insert(c);
                contacts.extend(self.readers(c, one));
            }
        }
        (channels, contacts)
    }

    fn home(&mut self, at: u64, line: &Line) {
        let (author, bytes) = match &line.put {
            Put::Note(author, bytes) => (*author, bytes),
            Put::Mine(_, bytes) => (ME, bytes),
            _ => return,
        };
        let message = Message::read(bytes, &identity(author)).unwrap();
        let mut before = self.world.logs[HOME].messages().into_iter();
        let missed = &self.pages.missed;
        let is_before = |n: u64| n < at && !missed.contains(&(HOME, n));
        if before.any(|(n, by, one)| is_before(n) && one.id == message.id && by == author) {
            return;
        }
        match message.content {
            Content::Draft(_) if author == ME => {
                self.pages.shown.entry(message.text).or_default().insert(message.id);
            }
            Content::Stop => {
                (self.pages.is_stopped, self.pages.decided) = (true, at);
                self.pages.is_halted &= author != ME;
            }
            Content::Configuration(_) => {
                let (wants, after, is_signed) = self.pages.files[&at];
                if is_signed && after >= self.pages.decided && self.is_closed() {
                    self.pages.wants = Some(wants);
                    (self.pages.is_stopped, self.pages.decided) = (false, at);
                }
            }
            Content::Approval(approval) if self.is_closed() => {
                // A day starts now at the latest.
                let time = line.time.min(self.clock);
                let is_signed = message.text == "Yes.";
                if let Some(asked) = self.pages.asked.get_mut(&approval.of.id)
                    && !asked.is_answered
                    && is_signed
                {
                    (asked.is_answered, asked.approved) = (true, Some((time, approval.scope)));
                }
            }
            Content::Decline(decline) if self.is_closed() => {
                let of = decline.of.id;
                if let Some(asked) = self.pages.asked.get_mut(&of).filter(|one| !one.is_answered) {
                    asked.is_answered = true;
                    let drafts = self.world.drafts();
                    let text = &drafts.iter().find(|(_, draft, _)| draft.id == of).unwrap().1.text;
                    // Another draft may have taken its place.
                    let text = self.pages.texts.get_mut(text).unwrap();
                    let outcome = self.world.book.outcome(&text.session, text.n);
                    text.declined |= matches!(outcome, Some(Outcome::Declined { .. }));
                }
            }
            _ => {}
        }
    }

    // What the pages ask.

    /// The channels that hold a text back, among the first `knew` that were read.
    fn sources(&self, project: usize, c: usize, knew: usize) -> BTreeSet<usize> {
        let line = self.line(c);
        let present = people(line);
        let had = self.pages.had.iter().take(knew).filter(|(of, ..)| *of == project);
        let wider = had.filter(|(_, _, had, restricted)| {
            line.policy.class == Class::Public || (*restricted && !present.is_subset(had))
        });
        wider.map(|(_, channel, ..)| *channel).collect()
    }
    fn reasons(&self, name: &str) -> BTreeSet<Held> {
        let text = &self.pages.texts[name];
        let wants = self.pages.wants.unwrap_or(Wants::FREE);
        let mut reasons = BTreeSet::new();
        // The owner alone reads it.
        if text.channel == HOME {
            return reasons;
        }
        let to = if text.to.is_empty() {
            people(self.line(text.channel)).into_iter().collect()
        } else {
            text.to.clone()
        };
        if wants.asks {
            if !self.sources(text.project, text.channel, text.knew).is_empty() {
                reasons.insert(Held::WiderAudience);
            }
            let (channels, contacts) = self.before_it(text.channel, name);
            let is_new =
                !channels.contains(&text.channel) || to.iter().any(|one| !contacts.contains(one));
            if is_new {
                reasons.insert(Held::FirstContact);
            }
            if text.is_secret {
                reasons.insert(Held::Secret);
            }
        }
        if wants.always || self.pages.projects[text.project] == Project::Ask {
            reasons.insert(Held::Always);
        }
        reasons
    }
    /// Notes what holds each text now.
    fn look(&mut self) {
        let known = |c: &usize| self.pages.read.contains_key(c);
        let now: Vec<_> = self
            .pages
            .texts
            .iter()
            .filter(|(_, text)| known(&text.channel))
            .map(|(name, _)| (name.clone(), self.reasons(name)))
            .collect();
        for (name, reasons) in now {
            self.pages.texts.get_mut(&name).unwrap().reasons.extend(reasons);
        }
    }

    /// Nobody came in since this entry.
    fn is_same(&self, c: usize, seen: u64) -> bool {
        let present = people(self.line(c));
        present.iter().all(|one| self.pages.joined[&(c, one.clone())] <= seen)
    }

    /// Whether these bytes may leave now for those who are there.
    fn may_leave(&self, c: usize, message: &Message) -> Result<(), String> {
        let check = |is: bool, why: &str| if is { Ok(()) } else { Err(why.to_owned()) };
        if message.content == Content::Stop {
            return Ok(());
        }
        check(!self.is_stopped(), "the agent is stopped")?;
        check(self.line(c).policy.writers == Writers::Everyone, "it may not write")?;
        let wants = self.pages.wants.expect("it is not stopped");
        let project = self.project_of(message);
        // No file of a project comes between an agent and its owner.
        let file = if c == HOME { Project::None } else { self.pages.projects[project] };
        let is_heard = !(wants.never && c == ROOM) && file != Project::Never;
        match &message.content {
            Content::Draft(_) => check(!self.pages.texts[&message.text].declined, "declined"),
            Content::Claim(_) => check(is_heard, "`never`"),
            Content::Receipt(_) if !self.pages.texts.contains_key(&message.text) => {
                check(is_heard, "`never`")
            }
            Content::Note | Content::Question | Content::Action | Content::Receipt(_) => {
                check(is_heard, "`never`")?;
                let text = &self.pages.texts[&message.text];
                check(!text.declined, "it was declined")?;
                let before = self.before(c, &message.text, false);
                check(before < wants.per_hour, "too many in an hour")?;
                let reasons = self.reasons(&message.text);
                if reasons.is_empty() { Ok(()) } else { self.is_agreed(message, &reasons) }
            }
            Content::Introduction(who) => {
                check(file != Project::Never, "`never` of its project")?;
                if who.role.is_none() {
                    return Ok(());
                }
                check(!wants.hides, "its role is hidden")?;
                if c == HOME {
                    return Ok(());
                }
                check(!wants.always && file != Project::Ask, "its role is a text")?;
                // Its words are those of an agent.
                let knew = self.pages.introduced.get(&message.id);
                let sources = self.sources(project, c, *knew.unwrap_or(&self.pages.had.len()));
                check(!wants.asks || sources.is_empty() || self.has_day(c, &sources), "its role")
            }
            other => panic!("{other:?}"),
        }
    }

    /// When this one counts in an hour: what waits with the keeper leaves now.
    fn is_recent(&self, c: usize, name: &str, at: u64) -> bool {
        let is_in_hand =
            |(channel, one): &(usize, Message)| *channel == c && self.name(one) == name;
        self.pages.hands.iter().any(is_in_hand) || self.clock.abs_diff(at) < HOUR
    }
    /// How many were given to the keeper in the last hour, before this one: with those of the same
    /// second or not, since nobody knows here which came first.
    fn before(&self, c: usize, name: &str, with_ties: bool) -> usize {
        let own = self.pages.left.get(&(c, name.to_owned())).copied();
        let others = self.pages.left.iter().filter(|((channel, one), at)| {
            *channel == c
                && one != name
                && self.is_recent(c, one, **at)
                && own.is_none_or(|own| **at < own || (with_ties && **at == own))
        });
        others.count()
    }

    /// The keeper of this channel is given these bytes, to encrypt for those who are there.
    fn writes(&mut self, c: usize, bytes: &[u8]) {
        let message = Message::read(bytes, &identity(ME)).unwrap();
        let why = format!("{} in {}\n{}", message.text, NAMES[c], self.why());
        // What it has, it is not given again.
        let is_same = |(channel, one): &(usize, Message)| *channel == c && one.id == message.id;
        assert!(!self.pages.hands.iter().any(is_same), "encrypted twice: {why}");
        if message.content == Content::Stop {
            assert!(self.pages.is_halted, "nobody asked for a stop: {why}");
            self.pages.hands.push((c, message));
            return;
        }
        if !matches!(message.content, Content::Draft(_) | Content::Introduction(_)) {
            // A note that came back may have been given long ago.
            let name = self.name(&message);
            self.pages.left.remove(&(c, name));
        }
        if let Err(e) = self.may_leave(c, &message) {
            panic!("{e}: {why}");
        }
        self.pages.hands.push((c, message.clone()));
        let now = self.clock;
        match &message.content {
            Content::Draft(body) => {
                assert_eq!(c, HOME, "{why}");
                let text = &self.pages.texts[&message.text];
                assert_eq!(Some(&text.session), message.session.as_ref());
                let channel =
                    self.world.logs.iter().position(|log| log.id == body.channel).unwrap();
                assert_eq!(channel, text.channel);
                for reason in body.why.iter() {
                    assert!(text.reasons.contains(reason), "{reason:?} is no reason: {why}");
                }
                let shown = self.pages.shown.get(&message.text);
                let is_known = match &body.replaces {
                    None => shown.is_none(),
                    Some(one) => shown.is_some_and(|shown| shown.contains(one)),
                };
                assert!(is_known, "it replaces {:?}, and not {shown:?}: {why}", body.replaces);
                assert_eq!(body.answers.map(u64::from), text.answers, "{why}");
                let of = |log: &LogId| self.world.logs.iter().position(|it| it.id == *log).unwrap();
                // It takes the place of another one, whose approval counts for nothing.
                for (id, one) in &mut self.pages.asked {
                    if one.text == message.text && *id != message.id {
                        one.approved = None;
                    }
                }
                let asked = Asked {
                    text: message.text.clone(),
                    why: body.why.to_vec(),
                    sources: body.sources.iter().map(of).collect(),
                    channel,
                    seen: self.pages.read[&channel],
                    approved: None,
                    decided: self.pages.decided,
                    is_answered: false,
                };
                self.pages.asked.entry(message.id.clone()).or_insert(asked);
                return;
            }
            _ if self.is_text(&message) => {
                let text = &self.pages.texts[&message.text];
                assert_eq!((text.channel, Some(&text.session)), (c, message.session.as_ref()));
            }
            Content::Introduction(_) => {
                self.pages.introduced.insert(message.id.clone(), self.pages.had.len());
                self.pages.untold.remove(&(c, message.session.clone().unwrap()));
                return;
            }
            Content::Receipt(_) => return,
            _ => {}
        }
        self.pages.left.insert((c, self.name(&message)), now);
        self.look();
    }

    /// How a message is counted: a claim has no text of its own.
    fn name(&self, message: &Message) -> String {
        let is_claim = matches!(message.content, Content::Claim(_));
        if is_claim { message.id.to_string() } else { message.text.clone() }
    }

    /// The note leaves, with what the book knows by now.
    fn posts(&self, c: usize, bytes: &[u8]) {
        let message = Message::read(bytes, &identity(ME)).unwrap();
        let why = format!("{} leaves for {}\n{}", message.text, NAMES[c], self.why());
        if message.content == Content::Stop {
            return;
        }
        assert!(self.is_read(HOME), "the home is not read: {why}");
        if let Err(e) = self.may_leave(c, &message) {
            panic!("{e}: {why}");
        }
        // The home waits for no other channel.
        if let Some(text) = self.pages.texts.get(&message.text).filter(|_| c != HOME) {
            for source in self.drawn(text) {
                // Nobody can read one that this device is out of, or that it just came back in.
                let is_known = self.is_read(source) || !self.pages.open.contains(&source);
                assert!(is_known, "{} is not read: {why}", NAMES[source]);
            }
        }
    }
    /// The keeper of this channel read it to its end, and is still there.
    fn is_read(&self, c: usize) -> bool {
        let is_silent = |at: &u64| self.clock.abs_diff(*at) > 3 * MINUTE;
        self.pages.fresh.contains(&c)
            && !self.pages.paused.contains(&c)
            && !(self.world.counts_silence && self.pages.spoke.get(&c).is_none_or(is_silent))
    }
    /// The channels that this text can draw on.
    fn drawn(&self, text: &Text) -> impl Iterator<Item = usize> {
        let read = self.pages.had.iter().take(text.knew);
        read.filter(move |(project, ..)| *project == text.project).map(|(_, source, ..)| *source)
    }

    /// The book takes a note back: it has to be encrypted again, if it ever leaves.
    fn recalls(&mut self, c: usize, bytes: &[u8]) {
        let message = Message::read(bytes, &identity(ME)).unwrap();
        // What is in hand after it made no contact for it.
        let was_held = self.is_text(&message) && {
            let most = self.pages.wants.map_or(0, |wants| wants.per_hour);
            self.may_leave(c, &message).is_err() || self.before(c, &message.text, true) >= most
        };
        self.comes_back(c, &message);
        if !self.is_text(&message) {
            return;
        }
        let session = message.session.clone().unwrap();
        let is_there = |(at, author, one): &(u64, usize, Message)| {
            *at <= self.pages.read[&c] && *author == ME && one.id == message.id
        };
        // Those that wait count too: more than were given to the keeper.
        let text = &self.pages.texts[&message.text];
        let now = self.clock;
        let recent =
            self.pages.texts.values().filter(|one| {
                one.channel == c && one.n != text.n && now.saturating_sub(one.at) < HOUR
            });
        let gave = self.pages.left.iter();
        let gave = gave.filter(|((of, one), at)| *of == c && self.is_recent(c, one, **at));
        let is_full =
            self.pages.wants.is_some_and(|wants| recent.count() + gave.count() > wants.per_hour);
        let is_paused = |one: usize| self.pages.paused.contains(&one);
        let outcome = self.world.book.outcome(&text.session, text.n);
        let may_not = was_held
            || self.may_leave(c, &message).is_err()
            || matches!(outcome, Some(Outcome::Refused { .. }))
            || is_paused(HOME)
            || self.drawn(text).any(is_paused)
            || is_full
            || self.pages.untold.contains(&(c, session))
            || self.world.logs[c].messages().iter().any(is_there);
        assert!(may_not, "{} could leave {}\n{}", message.text, NAMES[c], self.why());
    }
    fn comes_back(&mut self, c: usize, message: &Message) {
        self.pages.hands.retain(|(channel, one)| *channel != c || one.id != message.id);
        if matches!(message.content, Content::Introduction(_)) {
            self.pages.untold.insert((c, message.session.clone().unwrap()));
        }
        self.look();
    }
    /// The relay will never take this note.
    fn refuses(&mut self, bytes: &[u8]) {
        let message = Message::read(bytes, &identity(ME)).unwrap();
        match message.content {
            Content::Stop => self.pages.is_mute = true,
            Content::Introduction(_) => _ = self.pages.unnamed.insert(message.session.unwrap()),
            _ => _ = self.pages.refused.insert(message.text),
        }
    }

    fn has_day(&self, c: usize, sources: &BTreeSet<usize>) -> bool {
        let now = self.clock;
        self.pages.asked.values().any(|asked| {
            let is_day = |(at, scope)| scope == Scope::Day && (at..at + DAY).contains(&now);
            asked.channel == c
                && asked.approved.is_some_and(is_day)
                && sources.iter().all(|one| asked.sources.contains(one))
                && asked.decided == self.pages.decided
                && self.is_same(c, asked.seen)
        })
    }

    /// The owner let this one go, or all of this kind for a day.
    fn is_agreed(&self, message: &Message, reasons: &BTreeSet<Held>) -> Result<(), String> {
        let text = &self.pages.texts[&message.text];
        let c = text.channel;
        let sources = self.sources(text.project, c, text.knew);
        let by_day = |one: &Held| *one == Held::WiderAudience && self.has_day(c, &sources);
        let mut left = reasons.iter().filter(|one| !by_day(one)).peekable();
        let Some(asked) = self.pages.asked.get(&message.id) else {
            return match left.peek() {
                None => Ok(()),
                Some(_) => Err(format!("its owner was not asked, for {reasons:?}")),
            };
        };
        if asked.approved.is_none() {
            return Err("nobody approved it".into());
        }
        if left.peek().is_some() && !self.is_same(c, asked.seen) {
            return Err("someone came in since".into());
        }
        let is_seen = |one: &&Held| match one {
            Held::WiderAudience => sources.iter().all(|one| asked.sources.contains(one)),
            other => asked.why.contains(other),
        };
        match left.find(|one| !is_seen(one)) {
            None => Ok(()),
            Some(one) => Err(format!("{one:?} is another reason")),
        }
    }

    fn project_of(&self, message: &Message) -> usize {
        self.project(message.session.as_ref().expect("it is no stop"))
    }
    fn project(&self, session: &Session) -> usize {
        usize::from(letter(session) != "a")
    }

    /// What the keepers did since the last time.
    fn follows(&mut self) {
        for (at, did) in std::mem::take(&mut self.world.did) {
            self.clock = at;
            match did {
                Did::Came(c, at) => {
                    self.pages.open.insert(c);
                    self.came(c, at);
                }
                Did::Asked(c) => {
                    self.pages.paused.remove(&c);
                    self.pages.fresh.insert(c);
                }
                Did::Write(c, bytes) => self.writes(c, &bytes),
                Did::Post(c, bytes) => self.posts(c, &bytes),
                Did::Recall(c, bytes) => self.recalls(c, &bytes),
                Did::Lost(c, bytes) => {
                    let message = Message::read(&bytes, &identity(ME)).unwrap();
                    self.comes_back(c, &message);
                }
                Did::Wait(c) => {
                    let all = 0..self.world.logs.len();
                    let is_unread = |one: usize| !self.pages.fresh.contains(&one);
                    assert!(all.into_iter().any(is_unread), "{} waits\n{}", NAMES[c], self.why());
                }
                Did::Away(c) | Did::Silent(c) => _ = self.pages.fresh.remove(&c),
                Did::Spoke(c) => _ = self.pages.spoke.insert(c, at),
                Did::Refused(_, bytes) => self.refuses(&bytes),
                Did::Start => {
                    self.pages.fresh.clear();
                    self.pages.is_mute = false;
                }
            }
        }
        self.clock = self.world.now();
        assert_eq!(self.world.book.is_stopped(), self.is_stopped(), "{}", self.why());
    }

    fn turn(&mut self) {
        let world = &self.world;
        let busy = |(log, keeper): (&Log, &Keeper)| {
            keeper.stirred
                || (!world.is_away
                    && !keeper.is_out
                    && !keeper.is_paused
                    && keeper.read < log.lines.len())
        };
        let busy: Vec<_> = world
            .logs
            .iter()
            .zip(&world.keepers)
            .enumerate()
            .filter(|(_, it)| busy(*it))
            .map(|(c, _)| c)
            .collect();
        if !busy.is_empty() {
            let c = busy[self.world.dice.roll(busy.len())];
            self.world.turn(c);
        }
        self.follows();
    }

    // What everyone does.

    fn step(&mut self) {
        let what = self.world.dice.roll(36);
        self.world.later(1);
        let said = match what {
            0..=5 => self.writes_text(),
            6 | 7 => self.reads_letter(),
            8 => self.works(),
            9..=12 => self.others_write(),
            13 | 14 => self.owner_answers(),
            15 | 16 => self.owner_confirms(),
            17 if self.world.dice.chance(2) => {
                let one = [OWNER, TWIN][self.world.dice.roll(2)];
                self.world.says(HOME, one, Content::Stop, "Stop.", vec![]);
                format!("{one} stops the agent")
            }
            18 if self.world.dice.chance(4) => {
                self.world.act(|book, given| book.halt(given));
                self.pages.is_halted = true;
                self.follows();
                "the agent is stopped on this machine".into()
            }
            19 | 20 => {
                let moved = self.someone_moves();
                if self.world.dice.chance(2) {
                    return self.breaks_after(moved);
                }
                moved
            }
            21 => {
                self.world.is_away = !self.world.is_away;
                self.world.keepers.iter_mut().for_each(|keeper| keeper.stirred = true);
                format!("the relay is away: {}", self.world.is_away)
            }
            22 => {
                self.world.restart();
                "the daemon starts again".into()
            }
            23 => {
                let time = [MINUTE, 20 * MINUTE, HOUR, DAY][self.world.dice.roll(4)];
                self.world.later(time);
                self.world.asks_again();
                format!("{time} s pass")
            }
            24 => {
                if self.world.limbo.is_empty() {
                    return;
                }
                let i = self.world.dice.roll(self.world.limbo.len());
                let (c, request, bytes, epoch) = self.world.limbo.remove(i);
                self.world.lands(c, request, bytes, epoch);
                format!("a note that was given up lands in {}", NAMES[c])
            }
            25 => self.looks(),
            26 => self.goes_out(),
            30 | 31 => self.a_file_changes(),
            32 => {
                let session = self.session();
                self.count += 1;
                let join =
                    json!({"session": session.as_str(), "role": format!("role {}", self.count)});
                let join = serde_json::from_value(join).unwrap();
                self.world.act(|book, given| book.join(&at_work(&session), join, given)).unwrap();
                format!("{session} says a new role")
            }
            33 | 34 => self.pauses(),
            35 => {
                let back = [1, 30, 10 * MINUTE][self.world.dice.roll(3)];
                // What is over stays so.
                let now = self.world.now();
                self.pages.left.retain(|_, at| now.abs_diff(*at) < HOUR);
                self.world.went_back = true;
                self.world.here.now.fetch_sub(back, Relaxed);
                self.world.keepers.iter_mut().for_each(|keeper| keeper.stirred = true);
                format!("the clock goes back by {back} s")
            }
            _ => {
                (0..4).for_each(|_| self.turn());
                "the keepers work".into()
            }
        };
        self.said.push(format!("{} {said}", self.world.now() as i64 - START as i64));
        self.follows();
        if self.world.dice.chance(2) {
            self.turn();
        }
    }

    fn session(&mut self) -> Session {
        if self.sessions.len() < 3 {
            let topic = ["a", "a-2", "b"][self.sessions.len()];
            let session = self.world.join(topic, &format!("/work/{}", &topic[..1]));
            self.pages.called.insert(session.clone(), self.world.now());
            self.sessions.push(session);
        }
        let session = self.sessions[self.world.dice.roll(self.sessions.len())].clone();
        self.pages.called.insert(session.clone(), self.world.now());
        session
    }

    fn writes_text(&mut self) -> String {
        let session = self.session();
        let channel = [ROOM, ROOM, VAULT, SQUARE, HOME][self.world.dice.roll(5)];
        self.count += 1;
        let is_secret = self.world.dice.chance(6);
        let key = if is_secret { format!(" ghp_{}", "a1B2c3".repeat(6)) } else { String::new() };
        let text = format!("text {}{key}", self.count);
        let mut send = json!({"channel": NAMES[channel], "text": text});
        send["kind"] = ["note", "question", "action"][self.world.dice.roll(3)].into();
        let has_key = self.world.dice.chance(2);
        if has_key {
            send["key"] = format!("k{}", self.count).into();
        }
        let (mut to, mut answers) = (vec![], None);
        if self.world.dice.chance(4) && self.pages.read.contains_key(&channel) {
            let read = self.pages.read[&channel];
            let mut asks = self.world.logs[channel].messages();
            asks.retain(|(at, author, message)| {
                *at <= read
                    && [OWNER, OTHER, GUEST].contains(author)
                    && matches!(
                        message.content,
                        Content::Note | Content::Question | Content::Action
                    )
                    && !self.pages.missed.contains(&(channel, *at))
            });
            if let Some((at, author, _)) = asks.last() {
                send["answers"] = format!("{}#{at}", NAMES[channel]).into();
                answers = Some(*at);
                // It goes to whoever asked, when it names nobody.
                to.push(person(*author));
            }
        }
        if channel != HOME && self.world.dice.chance(3) {
            to.clear();
            // Every identifier here starts alike: a name takes all of it.
            let knows = self.pages.read.contains_key(&channel);
            let is_there = knows && self.line(channel).members.contains(&GUEST);
            let one = if is_there && self.world.dice.chance(2) { GUEST } else { OTHER };
            send["to"] = json!([person(one)]);
            to.push(person(one));
        }
        let sent = self.world.sends(&session, send.clone());
        let n = match sent {
            Ok(n) => n,
            Err(Fault::Refused(refusal)) => {
                let wants = self.pages.wants;
                let file = self.pages.projects[self.project(&session)];
                let file = if channel == HOME { Project::None } else { file };
                let expected = match refusal.error {
                    Error::ChannelPaused => self.pages.paused.contains(&channel),
                    Error::NotAllowed if file == Project::Never => true,
                    Error::Stopped => self.is_stopped(),
                    Error::UnknownChannel => !self.world.is_in(channel),
                    Error::NotAllowed => {
                        wants.is_some_and(|wants| {
                            (wants.never && channel == ROOM) || wants.per_hour == 3
                        }) || self.line(channel).policy.writers != Writers::Everyone
                    }
                    _ => false,
                };
                assert!(expected, "{refusal:?}\n{}", self.why());
                return format!("{session} may not write {text:?}: {:?}", refusal.error);
            }
            Err(e) => panic!("{e:?}"),
        };
        assert!(!self.is_stopped(), "{}", self.why());
        if has_key {
            assert_eq!(self.world.sends(&session, send.clone()).unwrap(), n);
            send["text"] = "something else".into();
            assert_eq!(error(self.world.sends(&session, send)), Error::KeyUsed);
        }
        let project = self.project(&session);
        let reasons = BTreeSet::new();
        let (knew, at) = (self.pages.had.len(), self.world.now());
        let written = Text {
            session: session.clone(),
            project,
            channel,
            n,
            is_secret,
            answers,
            to,
            knew,
            at,
            reasons,
            declined: false,
        };
        self.pages.texts.insert(text.clone(), written);
        self.look();
        format!("{session} writes {text:?} in {}", NAMES[channel])
    }

    /// The session that asked for the work that this message ends, when it says what came of it.
    fn asked(&self, c: usize, message: &Message) -> Option<Session> {
        let Content::Receipt(Receipt { of, state: State::Done, .. }) = &message.content else {
            return None;
        };
        // One that came while this device was out is not known.
        let is_it = |(at, author, one): &&(u64, usize, Message)| {
            identity(*author) == of.author
                && one.id == of.id
                && !self.pages.missed.contains(&(c, *at))
        };
        let messages = self.world.logs[c].messages();
        let (_, author, asked) = messages.iter().find(is_it)?;
        asked.session.clone().filter(|_| *author == ME && message.text != "Done.")
    }
    fn is_over(&self, session: &Session) -> bool {
        self.world.now().abs_diff(self.pages.called[session]) >= 30 * MINUTE
    }

    fn reads_letter(&mut self) -> String {
        let session = self.session();
        let waiting = self.world.inbox(&session);
        // What waits is what others wrote, for all or for this agent, and that nobody has.
        let mut expected = vec![];
        for (c, read) in &self.pages.read {
            for (at, author, message) in self.world.logs[*c].messages() {
                let asks =
                    matches!(message.content, Content::Note | Content::Question | Content::Action);
                let ours = |to: &Address| match to {
                    Address::Agent(agent, session) => {
                        *agent == me().agent
                            && session.as_ref().is_none_or(|one| self.sessions.contains(one))
                    }
                    Address::Person(person) => *person == me().owner,
                };
                let is_ours = message.to.is_empty() || message.to.iter().any(ours);
                // It is for that session alone, as long as it is open.
                let asked = self.asked(*c, &message);
                let is_its = asked.is_some_and(|one| one == session || self.is_over(&one));
                if at <= *read
                    && author != ME
                    && (asks && is_ours && author != TWIN || is_its)
                    && !self.pages.got.contains_key(&(*c, at))
                    && !self.pages.missed.contains(&(*c, at))
                {
                    expected.push(format!("{}#{at}", NAMES[*c]));
                }
            }
        }
        let mut found: Vec<_> =
            waiting.messages.iter().map(|one| one.message.to_string()).collect();
        if !waiting.more {
            found.sort();
            expected.sort();
            assert_eq!(found, expected, "{}", self.why());
        }
        if found.is_empty() {
            return format!("{session} has nothing to read");
        }
        let name = found[self.world.dice.roll(found.len())].clone();
        let (channel, at) = name.split_once('#').unwrap();
        let c = NAMES.iter().position(|one| *one == channel).unwrap();
        let at: u64 = at.parse().unwrap();
        let line = self.world.logs[c].lines[at as usize - 1].clone();
        let letter = self.world.read(&session, &name).unwrap();
        let Put::Note(author, bytes) = &line.put else { panic!("{line:?}") };
        assert_eq!(letter.text, Message::read(bytes, &identity(*author)).unwrap().text);
        self.pages.got.insert((c, at), session.clone());
        let is_restricted = self.world.logs[c].lines[at as usize - 1..self.pages.read[&c] as usize]
            .iter()
            .any(|line| line.policy.class == Class::Restricted);
        if is_restricted {
            // The class counts for all that was read there before.
            let had = self.pages.had.iter_mut().filter(|(_, channel, ..)| *channel == c);
            had.for_each(|(.., restricted)| *restricted = true);
        }
        if line.policy.class != Class::Public {
            let had = (self.project(&session), c, people(&line), is_restricted);
            self.pages.had.push(had);
        }
        self.look();
        format!("{session} reads {name}")
    }

    /// Claims and what ends them, against a second reading of the log.
    fn works(&mut self) -> String {
        let (c, at) = {
            let got: Vec<_> = self.pages.got.keys().copied().collect();
            if got.is_empty() {
                return "nothing to do".into();
            }
            got[self.world.dice.roll(got.len())]
        };
        // It calls from here on.
        let session = self.session();
        let name = format!("{}#{at}", NAMES[c]);
        if self.world.dice.chance(3) {
            if self.world.dice.chance(2) {
                return self.ends_with_words(&session, c, &name);
            }
            let done = self.world.done(&session, &name, None, None);
            return format!("{session} ends {name}: {:?}", done.is_ok());
        }
        let Ok((n, place)) = self.world.claim(&session, &name) else {
            return format!("{session} cannot take {name}");
        };
        (0..8).for_each(|_| self.turn());
        let Some(claimed) =
            self.world.act(|book, given| book.claimed(&session, (n, &place), given))
        else {
            self.world.act(|book, _| book.cancel(n));
            return format!("{session} gives up {name}");
        };
        let mut claims = Claims::default();
        let messages = self.world.logs[c].messages();
        let read = self.pages.read[&c];
        // Nobody knows who took what while this device was out.
        let from = self.world.keepers[c].back.map_or(0, |at| at as u64);
        let heard = |(number, ..): &&(u64, usize, Message)| (from..=read).contains(number);
        for (number, author, message) in messages.iter().filter(heard) {
            let time = super::world::number(self.world.logs[c].lines[*number as usize - 1].time);
            claims.read(entry(*number), &identity(*author), time, message);
        }
        let of = &messages.iter().find(|(number, ..)| *number == at).unwrap();
        let of = Reference { author: identity(of.1), id: of.2.id.clone() };
        let (holder, generation) = claims.holder(&of, super::world::number(self.world.now()));
        let ours = Holder { author: identity(ME), session: Some(session.clone()) };
        match claimed {
            Ok(claimed) => {
                assert_eq!(
                    (holder, generation),
                    (Some(&ours), claimed.generation.get()),
                    "{}",
                    self.why()
                );
                let done = self.world.done(&session, &name, Some(generation), None);
                format!("{session} takes {name}, and ends it: {}", done.is_ok())
            }
            Err(_) => {
                // It can hold the work already, and the relay refuse the claim that asks again.
                let is_refused = self.pages.refused.contains(CLAIM);
                assert!(holder != Some(&ours) || is_refused, "{}", self.why());
                format!("{session} is too late for {name}")
            }
        }
    }

    fn others_write(&mut self) -> String {
        let c = [HOME, ROOM, ROOM, VAULT, SQUARE][self.world.dice.roll(5)];
        let there: Vec<_> =
            self.world.logs[c].last().members.iter().copied().filter(|one| *one != ME).collect();
        let author = there[self.world.dice.roll(there.len())];
        if author == TWIN && c == HOME {
            return "nothing".into();
        }
        self.count += 1;
        let text = format!("word {}", self.count);
        let to = match self.world.dice.roll(5) {
            0 => vec![to(ME, None)],
            1 if author != TWIN => vec![to(OWNER, None)],
            2 => vec![to(OTHER, None)],
            _ => vec![],
        };
        if self.world.dice.chance(6) {
            // Someone else ends what this agent asked for, and may say what came of it.
            let messages = self.world.logs[c].messages();
            let asks = |(_, by, message): &&(u64, usize, Message)| {
                *by == ME && matches!(message.content, Content::Action | Content::Question)
            };
            if let Some((_, _, message)) = messages.iter().rev().find(asks) {
                let of = Reference { author: identity(ME), id: message.id.clone() };
                let done = Receipt { of, state: State::Done, generation: None, reason: None };
                let text = if self.world.dice.chance(4) { "Done." } else { &text };
                let (at, _) = self.world.says(c, author, Content::Receipt(done), text, vec![]);
                let asked = &message.text;
                return format!("{author} ends {asked:?} by {}#{at}, {text:?}", NAMES[c]);
            }
        }
        if self.world.dice.chance(8) {
            // Someone else takes something.
            let messages = self.world.logs[c].messages();
            let asks =
                |message: &Message| matches!(message.content, Content::Action | Content::Note);
            if let Some((_, of, message)) =
                messages.iter().rev().find(|(.., message)| asks(message))
            {
                let of = Reference { author: identity(*of), id: message.id.clone() };
                let claim = Claim { of, generation: 1, seconds: 600 };
                self.world.says(c, author, Content::Claim(claim), "I take it.", vec![]);
                return format!("{author} takes something in {}", NAMES[c]);
            }
        }
        let content =
            [Content::Note, Content::Question, Content::Action][self.world.dice.roll(3)].clone();
        let (at, _) = self.world.says(c, author, content, &text, to.clone());
        format!("{author} writes {}#{at} to {to:?}", NAMES[c])
    }

    /// The daemon ends just after it read the last change of each channel.
    fn breaks_after(&mut self, moved: String) {
        self.said.push(format!("{} {moved}", self.world.now() as i64 - START as i64));
        for c in 0..4 {
            if !self.world.is_away && !self.world.keepers[c].is_out {
                self.world.turn(c);
                self.follows();
            }
        }
        self.world.restart();
        self.said.push("the daemon reads it, and starts again".into());
        self.follows();
    }

    /// The `.agora.yaml` of a project comes, changes or goes.
    fn a_file_changes(&mut self) -> String {
        let project = self.world.dice.roll(2);
        let file = [Project::None, Project::Ask, Project::Never][self.world.dice.roll(3)];
        self.sets(project, file);
        format!("the file of project {project} says {file:?}")
    }
    fn sets(&mut self, project: usize, file: Project) {
        let folder = ["/work/a", "/work/b"][project];
        let mut files = self.world.here.files.lock().unwrap();
        let send = match file {
            Project::None => {
                files.remove(std::path::Path::new(folder));
                ""
            }
            Project::Ask => "ask",
            Project::Never => "never",
        };
        if file != Project::None {
            let text = json!({"version": "agora.config/0", "limits": {"send": send}}).to_string();
            let read = agora_contract::config::Project::read(text.as_bytes()).unwrap();
            files.insert(folder.into(), Ok(Some((folder.into(), read))));
        }
        drop(files);
        self.pages.projects[project] = file;
        self.look();
    }

    /// The keeper of a channel stops there until its owner did something, or goes on.
    fn pauses(&mut self) -> String {
        let c = [ROOM, VAULT, HOME][self.world.dice.roll(3)];
        let keeper = &mut self.world.keepers[c];
        if keeper.is_paused {
            (keeper.is_paused, keeper.stirred) = (false, true);
            return format!("{} goes on", NAMES[c]);
        }
        if !self.world.is_in(c) {
            return "nothing".into();
        }
        self.world.keepers[c].is_paused = true;
        let log = self.world.logs[c].id.clone();
        let paused = agora::room::Standing::Paused(words("update this program"));
        self.world.act(|book, given| book.stands(&log, &paused, given)).unwrap();
        self.pages.paused.insert(c);
        format!("{} is paused", NAMES[c])
    }

    /// The words of a receipt are those of the agent, and no draft can carry them.
    fn ends_with_words(&mut self, session: &Session, c: usize, name: &str) -> String {
        self.count += 1;
        let is_secret = self.world.dice.chance(6);
        let key = if is_secret { format!(" ghp_{}", "a1B2c3".repeat(6)) } else { String::new() };
        let text = format!("done {}{key}", self.count);
        let Ok(n) = self.world.done(session, name, None, Some(&text)) else {
            return format!("{session} may not end {name} with {text:?}");
        };
        assert!(!self.is_stopped(), "{}", self.why());
        let written = Text {
            session: session.clone(),
            project: self.project(session),
            channel: c,
            n,
            is_secret,
            answers: None,
            to: vec![],
            knew: self.pages.had.len(),
            at: self.world.now(),
            reasons: BTreeSet::new(),
            declined: false,
        };
        self.pages.texts.insert(text.clone(), written);
        self.look();
        format!("{session} ends {name} with {text:?}")
    }

    /// This device is put out of a channel, or comes back.
    fn goes_out(&mut self) -> String {
        let c = [ROOM, VAULT, HOME][self.world.dice.roll(3)];
        if self.world.keepers[c].is_out {
            self.world.back(c);
            return format!("this device comes back in {}", NAMES[c]);
        }
        if !self.pages.read.contains_key(&c) || self.world.dice.chance(2) {
            return "nothing".into();
        }
        self.was_out.insert(c);
        self.world.keepers[c].is_paused = false;
        self.pages.paused.remove(&c);
        self.pages.open.remove(&c);
        self.pages.fresh.remove(&c);
        self.world.out(c);
        self.world.limbo.retain(|(channel, ..)| *channel != c);
        format!("this device is out of {}", NAMES[c])
    }

    fn owner_answers(&mut self) -> String {
        let drafts = self.world.drafts();
        if drafts.is_empty() {
            return "the owner has nothing to answer".into();
        }
        // The last ones, most of the time.
        let back = self.world.dice.roll(drafts.len().min(4));
        let (at, draft, bytes) = &drafts[drafts.len() - 1 - back];
        match self.world.dice.roll(6) {
            0 => {
                self.world.decline(&draft.id);
                format!("the owner declines draft {at}")
            }
            1 => {
                let n = self.world.approve(bytes, Scope::Once, OTHER) as usize;
                // Not signed by the owner: the pages of this story know it by its text.
                let line = &mut self.world.logs[HOME].lines[n - 1];
                let Put::Note(_, bytes) = &mut line.put else { unreachable!() };
                *bytes =
                    String::from_utf8(bytes.clone()).unwrap().replace("Yes.", "False").into_bytes();
                format!("someone forges an answer to draft {at}")
            }
            n => {
                let scope = if n < 4 { Scope::Once } else { Scope::Day };
                self.world.approve(bytes, scope, OWNER);
                format!("the owner approves draft {at} for {scope:?}")
            }
        }
    }

    fn owner_confirms(&mut self) -> String {
        let wants = Wants::ALL[self.world.dice.roll(7)];
        let tip = self.world.logs[HOME].tip();
        let after = if self.world.dice.chance(5) { tip.saturating_sub(3).max(1) } else { tip };
        let signer = if self.world.dice.chance(10) { OTHER } else { OWNER };
        let at = self.world.confirms(HOME, wants.file(), after, signer);
        self.pages.files.insert(at, (wants, after, signer == OWNER));
        format!("the owner confirms {wants:?} at {at}, after {after}")
    }

    fn someone_moves(&mut self) -> String {
        let (c, one) = [
            (ROOM, GUEST),
            (VAULT, GUEST),
            (HOME, INTRUDER),
            (VAULT, HELPER),
            (HOME, TWIN),
            (SQUARE, GUEST),
        ][self.world.dice.roll(6)];
        if self.world.dice.chance(4) {
            let class = [Class::Internal, Class::Restricted][self.world.dice.roll(2)];
            self.world.change(VAULT, |line| line.policy.class = class);
            return format!("the vault becomes {class:?}");
        }
        if self.world.dice.chance(6) {
            let writers = [Writers::People, Writers::Everyone][self.world.dice.roll(2)];
            self.world.change(ROOM, |line| line.policy.writers = writers);
            return format!("{writers:?} write in the room");
        }
        if self.world.logs[c].last().members.contains(&one) {
            self.world.leaves(c, one);
            format!("{one} leaves {}", NAMES[c])
        } else {
            self.world.enters(c, one);
            format!("{one} enters {}", NAMES[c])
        }
    }

    /// What the agent is told of its texts is what became of them.
    fn looks(&mut self) -> String {
        let session = self.session();
        let shown = self.world.inbox(&session).drafts;
        for (name, text) in &self.pages.texts {
            // One that was over for a day is not remembered.
            let Some(outcome) = self.world.book.outcome(&text.session, text.n) else { continue };
            let why = format!("{name:?} is {outcome:?}\n{}", self.why());
            if let Outcome::Sent { message, .. } = &outcome {
                let at: u64 = message.as_str().split_once('#').unwrap().1.parse().unwrap();
                assert!(at <= self.pages.read[&text.channel], "{why}");
                let line = &self.world.logs[text.channel].lines[at as usize - 1];
                assert!(
                    matches!(&line.put, Put::Mine(_, bytes)
                    if Message::read(bytes, &identity(ME)).unwrap().text == *name),
                    "{why}"
                );
            }
            if matches!(outcome, Outcome::Held { .. }) && text.session == session {
                assert!(shown.contains(&outcome), "{why}");
            }
        }
        format!("{session} looks at its drafts")
    }

    /// Every obstacle goes away. All that was written arrives, once.
    fn ends(&mut self) {
        self.world.later(1);
        self.world.breaks = 0;
        self.world.is_away = false;
        self.world.keeps_limbo = false;
        self.world.interleaves = false;
        self.world.refuses = 0;
        self.world.keepers.iter_mut().for_each(|keeper| keeper.is_paused = false);
        (0..2).for_each(|project| self.sets(project, Project::None));
        for (c, request, bytes, epoch) in std::mem::take(&mut self.world.limbo) {
            self.world.lands(c, request, bytes, epoch);
        }
        for c in [ROOM, VAULT, HOME] {
            if self.world.keepers[c].is_out {
                self.world.back(c);
            }
        }
        if self.pages.is_mute {
            self.world.restart();
        }
        if self.world.logs[HOME].last().members.contains(&INTRUDER) {
            self.world.leaves(HOME, INTRUDER);
        }
        self.world.change(ROOM, |line| line.policy.writers = Writers::Everyone);
        self.world.keepers.iter_mut().for_each(|keeper| keeper.stirred = true);
        self.world.settle();
        self.follows();
        let tip = self.world.logs[HOME].tip();
        let at = self.world.confirms(HOME, Wants::FREE.file(), tip, OWNER);
        self.pages.files.insert(at, (Wants::FREE, tip, true));
        self.said.push("everything is allowed".into());
        self.world.settle();
        self.follows();
        let mut answered = BTreeSet::new();
        for _ in 0..4 {
            for (at, draft, bytes) in self.world.drafts() {
                if answered.insert(draft.id) {
                    self.said.push(format!("the owner approves draft {at}"));
                    self.world.approve(&bytes, Scope::Once, OWNER);
                }
            }
            self.world.settle();
            self.follows();
        }
        for (name, text) in &self.pages.texts {
            let outcome = self.world.book.outcome(&text.session, text.n);
            let why = format!("{name:?} is {outcome:?}\n{}", self.why());
            let there: BTreeSet<_> = self.world.logs[text.channel]
                .messages()
                .into_iter()
                .filter(|(_, author, message)| {
                    *author == ME
                        && message.text == *name
                        && !matches!(message.content, Content::Draft(_))
                })
                .map(|(_, _, message)| message.id)
                .collect();
            // This device does not know what came while it was out.
            let is_unknown = self.has_ghosts || self.was_out.contains(&text.channel);
            let is_refused =
                self.pages.refused.contains(name) || self.pages.unnamed.contains(&text.session);
            match outcome {
                None if text.declined || is_refused => {}
                None | Some(Outcome::Sent { .. }) => assert!(!there.is_empty(), "{why}"),
                Some(Outcome::Declined { .. }) => {
                    assert!(text.declined && (there.is_empty() || is_unknown), "{why}");
                }
                // Its words needed the owner, and no draft carries them.
                Some(Outcome::Refused { why: Unsent::NeedsDraft, .. }) => {}
                Some(Outcome::Refused { why: Unsent::TooLarge, .. }) if is_refused => {}
                _ => panic!("it never ends: {why}"),
            }
            assert!(there.len() <= 1 || is_unknown, "written twice: {why}");
        }
        self.reads_receipts();
        self.reads_introductions();
    }

    /// Each author learns once that their message was read.
    fn reads_receipts(&self) {
        let mut read = BTreeMap::<(usize, u64), usize>::new();
        for (c, log) in self.world.logs.iter().enumerate() {
            let messages = log.messages();
            let mut seen = BTreeSet::new();
            for (_, author, message) in &messages {
                let Content::Receipt(Receipt { of, state: State::Read, .. }) = &message.content
                else {
                    continue;
                };
                if *author == ME && seen.insert(message.id.clone()) {
                    let named = |(_, author, message): &&(u64, usize, Message)| {
                        of.author == identity(*author) && of.id == message.id
                    };
                    let at = messages.iter().find(named).unwrap().0;
                    *read.entry((c, at)).or_default() += 1;
                }
            }
        }
        // One that waited in a channel that this device left is let go.
        assert!(read.values().all(|times| *times == 1), "{}", self.why());
        if self.pages.refused.contains("Read.") || !self.pages.unnamed.is_empty() {
            return;
        }
        let whole = |at: &(usize, u64)| !self.was_out.contains(&at.0);
        let read: BTreeSet<_> = read.into_keys().filter(whole).collect();
        let got: BTreeSet<_> = self.pages.got.keys().copied().filter(whole).collect();
        assert_eq!(read, got, "{}", self.why());
    }

    /// Before each message of a session, everyone there was told who it is.
    fn reads_introductions(&self) {
        // One that was given up can also come before what introduces it.
        if self.has_ghosts {
            return;
        }
        // This device does not know what a channel that it left has seen.
        let whole = |(c, _): &(usize, &Log)| !self.was_out.contains(c);
        for (_, log) in self.world.logs.iter().enumerate().filter(whole) {
            let mut told = BTreeSet::new();
            let mut ever = BTreeSet::new();
            let mut members = vec![];
            for (i, line) in log.lines.iter().enumerate() {
                if line.members.iter().any(|one| !members.contains(one)) {
                    told.clear();
                }
                members = line.members.clone();
                let Put::Mine(_, bytes) = &line.put else { continue };
                let message = Message::read(bytes, &identity(ME)).unwrap();
                let Some(session) = message.session else { continue };
                let why = format!("entry {} of {}\n{}", i + 1, line.policy.name, self.why());
                match message.content {
                    Content::Introduction(who) => {
                        assert_eq!(who.again, !ever.insert(session.clone()), "{why}");
                        told.insert(session);
                    }
                    Content::Draft(_) => {}
                    _ => assert!(told.contains(&session), "{why}"),
                }
            }
        }
    }
}

#[test]
fn any_story_of_a_book_follows_the_pages() {
    let next = AtomicU64::new(1);
    // More of them with `STORIES=3000`.
    let last: u64 = std::env::var("STORIES").map_or(150, |n| n.parse().unwrap());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let draw = || Some(next.fetch_add(1, Relaxed)).filter(|seed| *seed <= last);
                for seed in std::iter::from_fn(draw) {
                    let mut story = Story::new(seed);
                    (0..120).for_each(|_| story.step());
                    story.ends();
                }
            });
        }
    });
}
