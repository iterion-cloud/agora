//! Logs in memory, the people who write in them, and keepers that hold no key. A keeper does
//! what `docs/client.md` says, and can stop between any two of its steps.
#![allow(dead_code)]

use agora::{
    book::{Book, Carried, Given, Machine, Me, Unreadable},
    mail::At,
    room::{By, Came, Dropped, Order, Room, Standing, What, Words},
    server::{Caller, Fault},
};
use agora_contract::{
    config::{Active, Config},
    directory::{Device, Owner, fingerprint},
    harness::{self, Claimed, Error, Event, Letter, Outcome, Waiting},
    ids::{DeviceId, Digest, EntryNumber, Folder, LogId, MessageId, Number, RequestId, Session},
    message::{
        Address, Approval, Configuration, Content, Decline, Identity, Message, Reference, Scope,
    },
    policy::{Class, Policy, Writers},
    relay::{Kind, Position},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

pub const START: u64 = 1_798_000_000;
pub const MINUTE: u64 = 60;
pub const HOUR: u64 = 3600;
pub const DAY: u64 = 86_400;

pub fn id<T: TryFrom<String, Error: std::fmt::Debug>>(kind: u8, n: u64) -> T {
    T::try_from(format!("{kind:02x}{n:030x}")).unwrap()
}
pub fn number(n: u64) -> Number {
    n.try_into().unwrap()
}
pub fn entry(n: u64) -> EntryNumber {
    n.try_into().unwrap()
}

/// Everyone, by a number: 0 is the owner, 1 their agent on this machine, 2 the same agent on
/// another machine, 3 someone else, 4 the agent of that one, 5 one who comes and goes, 6 an
/// intruder.
pub const OWNER: usize = 0;
pub const ME: usize = 1;
pub const TWIN: usize = 2;
pub const OTHER: usize = 3;
pub const HELPER: usize = 4;
pub const GUEST: usize = 5;
pub const INTRUDER: usize = 6;
/// Someone whose identifier starts like no other.
pub const STRANGER: usize = 7;
/// Someone who chose the identifier of the stranger, but for its last digit.
pub const LOOKALIKE: usize = 8;

pub fn owner(one: usize) -> Owner {
    match one {
        ME | TWIN => Owner::Agent(id(3, 0), id(2, 0)),
        HELPER => Owner::Agent(id(3, 3), id(2, 3)),
        STRANGER => Owner::Person("5b1c9de0a7f34c2288d1e6f0b3a49c57".try_into().unwrap()),
        LOOKALIKE => Owner::Person("5b1c9de0a7f34c2288d1e6f0b3a49c58".try_into().unwrap()),
        person => Owner::Person(id(2, person as u64)),
    }
}
pub fn device(one: usize) -> DeviceId {
    id(4, one as u64)
}
pub fn identity(one: usize) -> Identity {
    match owner(one) {
        Owner::Person(person) => Identity::Person(person),
        Owner::Agent(agent, _) => Identity::Agent(agent),
    }
}
pub fn enrolled(one: usize) -> Device {
    let is_person = matches!(owner(one), Owner::Person(_));
    Device {
        owner: owner(one),
        key: vec![],
        authority: is_person.then(|| format!("authority of {one}").into_bytes()),
        level: None,
        enrolled: entry(1),
        revoked: None,
    }
}
pub fn me() -> Me {
    Me { agent: id(3, 0), owner: id(2, 0) }
}

/// Not a signature: a digest of the key and of what is signed, repeated.
pub fn sign(key: &[u8], signed: &[u8]) -> Vec<u8> {
    let digest = fingerprint(&[key, signed].concat());
    digest.as_bytes().iter().copied().cycle().take(4627).collect()
}

pub fn words(en: &str) -> Words {
    Words { en: en.into(), fr: format!("{en}, en français") }
}
pub fn session(name: &str) -> Session {
    name.try_into().unwrap()
}

/// The machine of the agent, whose clock and files a test decides.
#[derive(Default)]
pub struct Here {
    pub now: AtomicU64,
    pub drawn: AtomicU64,
    /// The letter that starts the 4 characters of the next session.
    pub letter: Mutex<Option<u8>>,
    pub files: Mutex<BTreeMap<PathBuf, Result<Carried, Unreadable>>>,
}
impl Machine for Here {
    fn clock(&self) -> u64 {
        self.now.load(Relaxed) * 1000
    }
    fn draw(&self) -> [u8; 16] {
        let n = self.drawn.fetch_add(1, Relaxed);
        let mut draw: [u8; 16] = fingerprint(&n.to_be_bytes()).as_bytes()[..16].try_into().unwrap();
        if let Some(letter) = self.letter.lock().unwrap().take() {
            // 4 bytes make one character, and 0 is `a`.
            draw[..4].copy_from_slice(&[0, 0, 0, letter - b'a']);
        }
        draw
    }
    fn project(&self, folder: &Path) -> Result<Carried, Unreadable> {
        self.files.lock().unwrap().get(folder).cloned().unwrap_or(Ok(None))
    }
    fn inside(&self, limit: &Folder, folder: &Path) -> bool {
        folder.starts_with(limit.as_str())
    }
    fn holds(&self, key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
        signature == sign(key, signed)
    }
}

pub struct Dice(pub u64);
impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed) | 1)
    }
    pub fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }
    pub fn chance(&mut self, of: usize) -> bool {
        self.roll(of) == 0
    }
}

#[derive(Clone, Debug)]
pub enum Put {
    /// Of another device.
    Note(usize, Vec<u8>),
    Mine(RequestId, Vec<u8>),
    /// A note of this device that nobody can open: the group had changed.
    Late(RequestId),
    /// The group is as the line says from there on.
    Change(usize),
    Nothing,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub time: u64,
    pub put: Put,
    pub policy: Policy,
    pub members: Vec<usize>,
}

/// A log. Entry 1 is the change that lets this device in.
#[derive(Clone, Debug)]
pub struct Log {
    pub id: LogId,
    pub lines: Vec<Line>,
}
impl Log {
    pub fn last(&self) -> &Line {
        self.lines.last().unwrap()
    }
    pub fn digest(&self, at: u64) -> Digest {
        fingerprint(format!("{} {at}", self.id).as_bytes())
    }
    pub fn tip(&self) -> u64 {
        self.lines.len() as u64
    }
    /// How many times the group had changed after this entry.
    pub fn epoch(&self, at: usize) -> usize {
        self.lines[..at].iter().filter(|line| matches!(line.put, Put::Change(_))).count()
    }
    /// The messages of the log, with the number and the author of each.
    pub fn messages(&self) -> Vec<(u64, usize, Message)> {
        let read = |(i, line): (usize, &Line)| {
            let (author, bytes) = match &line.put {
                Put::Note(author, bytes) => (*author, bytes),
                Put::Mine(_, bytes) => (ME, bytes),
                _ => return None,
            };
            Some((i as u64 + 1, author, Message::read(bytes, &identity(author)).ok()?))
        };
        self.lines.iter().enumerate().filter_map(read).collect()
    }
}

/// What the keeper of one channel stores.
#[derive(Clone, Debug, Default)]
pub struct Keeper {
    /// The last entry that is settled. Nothing before this device came in.
    pub read: usize,
    /// What it queued: under which request, what, at which epoch, and whether it was posted.
    pub outbox: Vec<(RequestId, Vec<u8>, usize, bool)>,
    /// It has something to do.
    pub stirred: bool,
    /// This device was put out of the channel.
    pub is_out: bool,
    /// It cannot go on without the owner.
    pub is_paused: bool,
    /// The change that lets it in again.
    pub back: Option<usize>,
    /// When the daemon heard it last.
    heard: Option<u64>,
}

/// What happened in one turn, for a test that looks.
#[derive(Clone, Debug)]
pub enum Did {
    Came(usize, u64),
    /// The book looked at what the keeper of this channel has, once it had read all of it.
    Asked(usize),
    Write(usize, Vec<u8>),
    /// The note leaves for the log.
    Post(usize, Vec<u8>),
    /// The book took the note back.
    Recall(usize, Vec<u8>),
    /// The keeper has no such note any more, for a reason of its own.
    Lost(usize, Vec<u8>),
    Wait(usize),
    Away(usize),
    /// The keeper called, and the call was stored.
    Spoke(usize),
    /// The daemon had not heard it for three minutes.
    Silent(usize),
    /// The relay will never take this note.
    Refused(usize, Vec<u8>),
    Start,
}

pub const HOME: usize = 0;
pub const ROOM: usize = 1;
pub const VAULT: usize = 2;
pub const SQUARE: usize = 3;
pub const NAMES: [&str; 4] = ["home", "room", "vault", "square"];

pub struct World {
    pub here: Here,
    pub book: Book,
    pub logs: Vec<Log>,
    pub keepers: Vec<Keeper>,
    pub dice: Dice,
    /// One step in this many stops halfway. 0 for never.
    pub breaks: usize,
    /// The clock was set back: a second can come twice, with something else true in it.
    pub went_back: bool,
    seed: u64,
    pub is_away: bool,
    /// Notes that were given up and that the relay may still take.
    pub limbo: Vec<(usize, RequestId, Vec<u8>, usize)>,
    pub keeps_limbo: bool,
    /// A keeper that says nothing for three minutes is silent.
    pub counts_silence: bool,
    /// Between two notes that a keeper sends, another one works.
    pub interleaves: bool,
    /// The relay refuses one note in this many. 0 for none.
    pub refuses: usize,
    /// The keepers that are in the middle of a turn: the last one calls.
    busy: Vec<usize>,
    /// What happened, and when.
    pub did: Vec<(u64, Did)>,
    ids: u64,
}

impl World {
    /// The agent is in its home and in three rooms, and its owner has not let it go on.
    pub fn new(seed: u64) -> Self {
        let here = Here::default();
        here.now.store(START, Relaxed);
        let mut world = Self {
            book: Book::new(me(), START * 1000),
            here,
            logs: vec![],
            keepers: vec![],
            dice: Dice::new(seed),
            breaks: 0,
            went_back: false,
            seed,
            is_away: false,
            limbo: vec![],
            keeps_limbo: false,
            counts_silence: false,
            interleaves: false,
            refuses: 0,
            busy: vec![],
            did: vec![],
            ids: 0,
        };
        world.open("home", Class::Restricted, &[OWNER, ME, TWIN]);
        world.open("room", Class::Internal, &[OWNER, ME, TWIN, OTHER, HELPER]);
        world.open("vault", Class::Restricted, &[OWNER, ME, OTHER]);
        world.open("square", Class::Public, &[OWNER, ME, OTHER, HELPER]);
        world
    }

    /// The same, once its owner has confirmed this file and every log is read.
    pub fn running(config: Value) -> Self {
        let mut world = Self::new(1);
        world.settle();
        world.configure(config);
        world.settle();
        assert!(!world.book.is_stopped());
        world
    }

    pub fn now(&self) -> u64 {
        self.here.now.load(Relaxed)
    }
    pub fn later(&self, seconds: u64) {
        self.here.now.fetch_add(seconds, Relaxed);
    }
    pub fn id<T: TryFrom<String, Error: std::fmt::Debug>>(&mut self) -> T {
        self.ids += 1;
        id(9, self.ids)
    }

    /// Another channel, that lets this device in with its first entry.
    pub fn open(&mut self, name: &str, class: Class, members: &[usize]) -> usize {
        let log: LogId = id(1, self.logs.len() as u64);
        let policy = Policy {
            channel: log.clone(),
            name: name.try_into().unwrap(),
            home: name.starts_with("home").then(|| id(3, 0)),
            class,
            writers: Writers::Everyone,
            admins: vec![id(2, OWNER as u64)],
            by: device(OWNER),
            replaces: None,
        };
        let line =
            Line { time: self.now(), put: Put::Change(OWNER), policy, members: members.to_vec() };
        self.logs.push(Log { id: log, lines: vec![line] });
        self.keepers.push(Keeper { stirred: true, ..Keeper::default() });
        self.logs.len() - 1
    }

    // What the others do.

    pub fn put(&mut self, channel: usize, put: Put) -> u64 {
        let line = Line { time: self.now(), put, ..self.logs[channel].last().clone() };
        self.logs[channel].lines.push(line);
        self.logs[channel].tip()
    }
    pub fn change(&mut self, channel: usize, change: impl FnOnce(&mut Line)) {
        let mut line = self.logs[channel].last().clone();
        (line.time, line.put) = (self.now(), Put::Change(OWNER));
        change(&mut line);
        self.logs[channel].lines.push(line);
    }
    pub fn enters(&mut self, channel: usize, one: usize) {
        self.change(channel, |line| line.members.push(one));
    }
    pub fn leaves(&mut self, channel: usize, one: usize) {
        self.change(channel, |line| line.members.retain(|it| *it != one));
    }
    /// Someone writes. Answers the number of the entry, and how the message is named.
    pub fn says(
        &mut self,
        channel: usize,
        author: usize,
        content: Content,
        text: &str,
        to: Vec<Address>,
    ) -> (u64, Reference) {
        let is_agent = matches!(identity(author), Identity::Agent(_));
        let speaks = is_agent && content != Content::Stop;
        let message = Message {
            id: self.id(),
            text: text.into(),
            session: speaks.then(|| session("other-0000")),
            to,
            reply_to: None,
            hops: 0,
            content,
        };
        self.posts(channel, author, &message)
    }
    pub fn posts(&mut self, channel: usize, author: usize, message: &Message) -> (u64, Reference) {
        let bytes = message.write(&identity(author)).unwrap();
        let name = Reference { author: identity(author), id: message.id.clone() };
        (self.put(channel, Put::Note(author, bytes)), name)
    }
    pub fn note(&mut self, channel: usize, text: &str) -> u64 {
        self.says(channel, OTHER, Content::Note, text, vec![]).0
    }

    /// The owner confirms this file, after all that the home says.
    pub fn configure(&mut self, config: Value) -> u64 {
        let after = self.logs[HOME].tip();
        self.confirms(HOME, config, after, OWNER)
    }
    pub fn confirms(&mut self, home: usize, config: Value, after: u64, signer: usize) -> u64 {
        let mut config = config;
        config["version"] = "agora.config/0".into();
        let config = Config::read(&serde_json::to_vec(&config).unwrap()).unwrap();
        // The names of the file are those of the channels.
        let text = serde_json::to_string(&config).unwrap();
        let named = |i: &usize| text.contains(&format!("\"{}\"", NAMES[*i]));
        let named = (0..4).filter(named);
        let active = Active {
            agent: me().agent,
            config,
            channels: named
                .map(|i| (NAMES[i].try_into().unwrap(), self.logs[i].id.clone()))
                .collect(),
            by: device(OWNER),
            after: Position { number: number(after), digest: self.logs[home].digest(after) },
        };
        let bytes = serde_json::to_vec(&active).unwrap();
        let key = enrolled(signer).authority.unwrap();
        let sealed = Active::seal(&bytes, &sign(&key, &Active::to_sign(&bytes)));
        let content = Content::Configuration(Configuration { active: sealed.try_into().unwrap() });
        self.says(home, OWNER, content, "Confirmed.", vec![]).0
    }

    /// The drafts of the home, with their number, whether they were answered or not.
    pub fn drafts(&self) -> Vec<(u64, Message, Vec<u8>)> {
        let drafts = self.logs[HOME].lines.iter().enumerate().filter_map(|(i, line)| {
            let Put::Mine(_, bytes) = &line.put else { return None };
            let message = Message::read(bytes, &identity(ME)).unwrap();
            let is_draft = matches!(message.content, Content::Draft(_));
            is_draft.then(|| (i as u64 + 1, message, bytes.clone()))
        });
        drafts.collect()
    }
    pub fn approve(&mut self, draft: &[u8], scope: Scope, signer: usize) -> u64 {
        let message = Message::read(draft, &identity(ME)).unwrap();
        let signed = Approval::to_sign(&me().agent, scope, draft);
        let signature = sign(&enrolled(signer).authority.unwrap(), &signed);
        let of = Reference { author: identity(ME), id: message.id };
        let approval = Approval { of, scope, signature: signature.try_into().unwrap() };
        self.says(HOME, OWNER, Content::Approval(approval), "Yes.", vec![]).0
    }
    pub fn decline(&mut self, draft: &MessageId) -> u64 {
        let of = Reference { author: identity(ME), id: draft.clone() };
        self.says(HOME, OWNER, Content::Decline(Decline { of }), "No.", vec![]).0
    }

    /// This device is put out of a channel, and its keeper goes with what it had.
    pub fn out(&mut self, channel: usize) {
        self.keepers[channel].is_out = true;
        let had = std::mem::take(&mut self.keepers[channel].outbox);
        had.into_iter().for_each(|out| self.does(Did::Lost(channel, out.1)));
        let log = self.logs[channel].id.clone();
        let over = Standing::Over(words("this device is out"));
        self.act(|book, given| book.stands(&log, &over, given)).unwrap();
    }
    /// Whether the book knows that this device is in this channel.
    pub fn is_in(&self, channel: usize) -> bool {
        let keeper = &self.keepers[channel];
        !keeper.is_out && keeper.read > keeper.back.unwrap_or(0)
    }
    /// Someone lets it in again. What was said meanwhile is not for it.
    pub fn back(&mut self, channel: usize) {
        self.change(channel, |_| {});
        let at = self.logs[channel].lines.len() - 1;
        let keeper = &mut self.keepers[channel];
        (keeper.is_out, keeper.read, keeper.back) = (false, at, Some(at));
    }

    // The daemon.

    fn does(&mut self, did: Did) {
        self.did.push((self.now(), did));
    }
    fn hears(&mut self, c: usize) {
        self.keepers[c].heard = Some(self.now());
        self.does(Did::Spoke(c));
    }
    /// The channels that the book takes for read, and whose keeper is silent.
    fn silent(&self) -> Vec<usize> {
        let is_long = |at| self.now().abs_diff(at) > 3 * MINUTE;
        let is_silent = |c: &usize| {
            self.counts_silence
                && self.keepers[*c].heard.is_none_or(is_long)
                && self.book.is_followed(&self.logs[*c].id)
        };
        (0..self.logs.len()).filter(is_silent).collect()
    }
    /// The book as any call finds it.
    fn seen(&self) -> Book {
        let silent = self.silent();
        let mut book = self.book.clone();
        book.silent(|log| silent.iter().any(|c| self.logs[*c].id == *log));
        book
    }

    /// One call, that is stored or not at all.
    pub fn act<T>(&mut self, call: impl FnOnce(&mut Book, &Given) -> T) -> T {
        let silent = self.silent();
        if !silent.is_empty() {
            self.book = self.seen();
            silent.into_iter().for_each(|c| self.does(Did::Silent(c)));
        }
        let given = Given::new(self.now(), &self.here);
        let answer = call(&mut self.book, &given);
        self.stir();
        answer
    }
    fn stir(&mut self) {
        let stirred = self.book.stirred();
        for (log, keeper) in self.logs.iter().zip(&mut self.keepers) {
            keeper.stirred |= stirred.contains(&log.id);
        }
    }
    fn stops(&mut self) -> bool {
        self.breaks > 0 && self.dice.chance(self.breaks)
    }
    /// A call of a keeper. Nothing when the store failed: nothing changed then.
    fn tells<T>(
        &mut self,
        call: impl FnOnce(&mut Book, &Given) -> std::io::Result<T>,
    ) -> Option<T> {
        if self.stops() {
            return None;
        }
        let answer = self.act(call).unwrap();
        if let Some(&c) = self.busy.last() {
            self.hears(c);
        }
        Some(answer)
    }

    /// The daemon ends, however it does, and starts again from what it stored.
    pub fn restart(&mut self) {
        let stored = serde_json::to_vec(&self.book).unwrap();
        let read: Book = serde_json::from_slice(&stored).unwrap();
        assert_eq!(read, self.book, "the store changes nothing");
        self.book = read;
        let given = Given::new(self.now(), &self.here);
        self.book.start(&given);
        self.stir();
        self.does(Did::Start);
        self.keepers.iter_mut().for_each(|keeper| (keeper.stirred, keeper.heard) = (true, None));
    }

    /// The keeper of this channel does all that it can. It may stop halfway, and is then stirred.
    pub fn turn(&mut self, channel: usize) {
        self.busy.push(channel);
        self.keepers[channel].stirred = false;
        if self.turns(channel).is_none() {
            self.keepers[channel].stirred = true;
        }
        self.busy.pop();
    }

    fn turns(&mut self, c: usize) -> Option<()> {
        let log = self.logs[c].id.clone();
        if self.keepers[c].is_out || self.keepers[c].is_paused {
            return Some(());
        }
        if self.is_away && !self.is_in(c) {
            return Some(());
        }
        if self.is_away {
            self.tells(|book, given| book.stands(&log, &Standing::Away, given))?;
            self.does(Did::Away(c));
            return Some(());
        }
        loop {
            while self.keepers[c].read < self.logs[c].lines.len() {
                self.reads(c)?;
            }
            // After a crash, it lets go first of what it encrypted for a group that is gone.
            let now = self.logs[c].epoch(self.keepers[c].read);
            let old = self.keepers[c].outbox.iter().filter(|out| !out.3 && out.2 < now);
            let old: Vec<_> = old.map(|out| out.0.clone()).collect();
            old.iter().try_for_each(|request| self.drops(c, request, Dropped::Behind))?;
            let waiting: Vec<_> = self.keepers[c].outbox.iter().map(|out| out.0.clone()).collect();
            let line = self.logs[c].last().clone();
            let order = self.tells(|book, given| {
                in_room(&log, &line, |room| book.next(room, &waiting, given))
            })?;
            self.does(Did::Asked(c));
            match order {
                Order::Write(bytes) => {
                    self.does(Did::Write(c, bytes.clone()));
                    if self.stops() {
                        self.does(Did::Lost(c, bytes));
                        return None;
                    }
                    let request: RequestId = self.id();
                    let epoch = self.logs[c].epoch(self.keepers[c].read);
                    self.keepers[c].outbox.push((request.clone(), bytes, epoch, false));
                    self.tells(|book, _| book.queued(&log, &request))?;
                }
                Order::Recall(request) => {
                    let mut has = self.keepers[c].outbox.iter();
                    let bytes = has.find(|out| out.0 == request).unwrap().1.clone();
                    self.does(Did::Recall(c, bytes));
                    self.drops(c, &request, Dropped::Recalled)?;
                }
                Order::Wait => {
                    assert!(!waiting.is_empty(), "nothing waits");
                    self.does(Did::Wait(c));
                    self.rests(c);
                    return Some(());
                }
                Order::Nothing => {
                    if !self.posts_all(c)? {
                        self.rests(c);
                        return Some(());
                    }
                }
            }
        }
    }

    /// The keeper has all that there is for it at this moment.
    fn rests(&self, c: usize) {
        let name = NAMES.get(c).unwrap_or(&"another");
        assert!(!self.has_work(c), "seed {}: it has more to do in {name}", self.seed);
    }
    pub fn has_work(&self, c: usize) -> bool {
        let given = Given::new(self.now(), &self.here);
        // One that is over, or that this device never came in, has to be read again.
        self.seen().has_work(&self.logs[c].id, &given).unwrap_or(true)
    }
    pub fn may_leave(&self, c: usize, request: &RequestId) -> bool {
        let given = Given::new(self.now(), &self.here);
        self.seen().may_leave(&self.logs[c].id, request, &given)
    }

    /// The keeper lets go of a note, then says so.
    fn drops(&mut self, c: usize, request: &RequestId, why: Dropped) -> Option<()> {
        let log = self.logs[c].id.clone();
        let place = self.keepers[c].outbox.iter().position(|out| out.0 == *request);
        if let Some(i) = place {
            let (request, bytes, epoch, posted) = self.keepers[c].outbox.remove(i);
            self.does(Did::Lost(c, bytes.clone()));
            if !posted && self.keeps_limbo && self.dice.chance(3) {
                self.limbo.push((c, request, bytes, epoch));
            }
        }
        if self.stops() {
            return None;
        }
        self.tells(|book, given| book.dropped(&log, request, why, given))
    }

    fn reads(&mut self, c: usize) -> Option<()> {
        let log = self.logs[c].id.clone();
        let i = self.keepers[c].read;
        let line = self.logs[c].lines[i].clone();
        let at = i as u64 + 1;
        let digest = self.logs[c].digest(at);
        if i == 0 || self.keepers[c].back == Some(i) {
            let at = Position { number: number(at), digest };
            self.tells(|book, given| {
                in_room(&log, &line, |room| book.entered(room, &device(OWNER), at, given))
            })?;
        } else {
            self.tells(|book, given| {
                in_room(&log, &line, |room| {
                    in_what(&line.put, |what| {
                        let (number, time) = (entry(at), number(line.time));
                        book.came(room, Came { number, digest, time, what }, given)
                    })
                })
            })?;
        }
        self.does(Did::Came(c, at));
        if self.stops() {
            return None;
        }
        self.keepers[c].read += 1;
        match &line.put {
            Put::Mine(request, _) => {
                self.keepers[c].outbox.retain(|out| out.0 != *request);
            }
            Put::Late(request) => self.drops(c, request, Dropped::Behind)?,
            Put::Change(_) => {
                let waiting = self.keepers[c].outbox.to_vec();
                for (request, _, epoch, posted) in waiting {
                    if !posted && epoch < self.logs[c].epoch(i + 1) {
                        self.drops(c, &request, Dropped::Behind)?;
                    }
                }
            }
            _ => {}
        }
        Some(())
    }

    /// Whether the log has more to read. Nothing when the daemon said no to a note: the next turn
    /// asks why.
    fn posts_all(&mut self, c: usize) -> Option<bool> {
        let mut any = false;
        for i in 0..self.keepers[c].outbox.len() {
            let (request, bytes, epoch, posted) = self.keepers[c].outbox[i].clone();
            if posted {
                continue;
            }
            if self.interleaves && self.dice.chance(3) {
                self.meanwhile(c);
            }
            if !self.may_leave(c, &request) {
                let has_changed = self.went_back || self.interleaves;
                assert!(has_changed, "seed {}: it was just judged", self.seed);
                return None;
            }
            if self.refuses > 0 && self.dice.chance(self.refuses) {
                self.does(Did::Refused(c, bytes));
                self.drops(c, &request, Dropped::Refused)?;
                return Some(true);
            }
            self.keepers[c].outbox[i].3 = true;
            self.does(Did::Post(c, bytes.clone()));
            self.lands(c, request, bytes, epoch);
            any = true;
        }
        Some(any)
    }
    /// The relay takes its time for the note before.
    fn meanwhile(&mut self, c: usize) {
        self.later(1);
        let others = (0..self.logs.len()).filter(|one| !self.busy.contains(one));
        let others: Vec<_> = others.collect();
        if !others.is_empty() {
            let other = others[self.dice.roll(others.len())];
            self.turn(other);
        }
        if self.dice.chance(8) {
            // Someone renews their keys: what is encrypted already comes too late.
            self.change(c, |_| ());
        }
    }
    pub fn lands(&mut self, c: usize, request: RequestId, bytes: Vec<u8>, epoch: usize) {
        let is_late = epoch < self.logs[c].epoch(self.logs[c].lines.len());
        self.put(c, if is_late { Put::Late(request) } else { Put::Mine(request, bytes) });
    }

    /// Every keeper goes on until none has anything to do.
    pub fn settle(&mut self) {
        for _ in 0..200 {
            let busy = |(log, keeper): (&Log, &Keeper)| {
                keeper.stirred
                    || (!self.is_away
                        && !keeper.is_out
                        && !keeper.is_paused
                        && keeper.read < log.lines.len())
            };
            let busy = self.logs.iter().zip(&self.keepers).position(busy);
            let Some(c) = busy else { return };
            self.turn(c);
        }
        panic!("the keepers never rest");
    }
    /// A minute goes by: each keeper asks once more.
    pub fn tick(&mut self) {
        self.asks_again();
        self.settle();
    }
    /// What each keeper does once a minute.
    pub fn asks_again(&mut self) {
        for c in 0..self.keepers.len() {
            let has_work = self.has_work(c);
            // One that was silent stays so until it has read its log.
            if !self.is_away && self.seen().is_followed(&self.logs[c].id) {
                self.hears(c);
            }
            self.keepers[c].stirred |= self.is_away || has_work;
        }
    }

    // The agent.

    /// The 4 characters of its identifier begin with the letter of `name`: [`at_work`] finds its
    /// folder by it.
    pub fn join(&mut self, name: &str, folder: &str) -> Session {
        let join: harness::Join = serde_json::from_value(json!({"role": "tests"})).unwrap();
        let caller = caller(folder);
        *self.here.letter.lock().unwrap() = name.bytes().next();
        self.act(|book, given| book.join(&caller, join, given)).unwrap().session
    }
    pub fn send(&mut self, from: &Session, channel: usize, text: &str) -> Result<u64, Fault> {
        self.sends(from, json!({"channel": NAMES[channel], "text": text}))
    }
    pub fn sends(&mut self, from: &Session, mut send: Value) -> Result<u64, Fault> {
        send["session"] = from.as_str().into();
        if send["kind"].is_null() {
            send["kind"] = "note".into();
        }
        let send = harness::read(&serde_json::to_vec(&send).unwrap()).unwrap();
        self.act(|book, given| book.send(&at_work(from), send, given))
    }
    pub fn read(&mut self, by: &Session, name: &str) -> Result<Letter, Fault> {
        let read = harness::Read { session: by.clone(), message: name.try_into().unwrap() };
        let caller = at_work(by);
        let letter = self.act(|book, given| book.read(&caller, read.clone(), given))?;
        self.act(|book, given| book.got(&caller, &read, given));
        Ok(letter)
    }
    pub fn inbox(&mut self, of: &Session) -> Waiting {
        let inbox = harness::Inbox { session: of.clone() };
        self.act(|book, given| book.inbox(&at_work(of), inbox, given)).unwrap()
    }
    pub fn claim(&mut self, by: &Session, name: &str) -> Result<(u64, At), Fault> {
        let claim = harness::Claim {
            session: by.clone(),
            message: name.try_into().unwrap(),
            seconds: None,
        };
        self.act(|book, given| book.claim(&at_work(by), claim, given))
    }
    /// A claim, until its answer.
    pub fn takes(&mut self, by: &Session, name: &str) -> Result<Claimed, Fault> {
        let (n, at) = self.claim(by, name)?;
        self.settle();
        self.act(|book, given| book.claimed(by, (n, &at), given)).expect("it is over")
    }
    pub fn done(
        &mut self,
        by: &Session,
        name: &str,
        generation: Option<u32>,
        text: Option<&str>,
    ) -> Result<u64, Fault> {
        let done = harness::Done {
            session: by.clone(),
            message: name.try_into().unwrap(),
            generation: generation.map(|n| n.try_into().unwrap()),
            text: text.map(Into::into),
        };
        self.act(|book, given| book.done(&at_work(by), done, given))
    }
    pub fn outcome(&self, of: &Session, n: u64) -> Outcome {
        self.book.outcome(of, n).expect("it is known")
    }
    /// What a watch that begins prints for this session.
    pub fn events(&mut self, of: &Session) -> Vec<Event> {
        let caller = at_work(of);
        let mut after = None;
        let mut events = vec![];
        loop {
            let watch = self
                .act(|book, given| book.watch(&caller, Some(of), after, Some(of), given))
                .unwrap();
            after = Some(watch.1.position);
            let Some(event) = watch.1.event else { return events };
            self.act(|book, given| book.heard(&caller, Some(of), after.unwrap(), given));
            events.push(event);
        }
    }

    /// What this device wrote in a channel, but for introductions.
    pub fn mine(&self, channel: usize) -> Vec<Message> {
        let mine = self.logs[channel].messages().into_iter().filter(|(_, author, message)| {
            *author == ME && !matches!(message.content, Content::Introduction(_))
        });
        mine.map(|(_, _, message)| message).collect()
    }
    pub fn texts(&self, channel: usize) -> Vec<String> {
        self.mine(channel).into_iter().map(|message| message.text).collect()
    }
}

pub fn caller(folder: &str) -> Caller {
    let program = Some("claude-code".try_into().unwrap());
    Caller { folder: folder.into(), program, above: vec![] }
}
/// The letter that a test gave to this session.
pub fn letter(session: &Session) -> &str {
    &session.as_str().rsplit_once('-').unwrap().1[..1]
}
/// A session works in the folder of its letter.
pub fn at_work(session: &Session) -> Caller {
    caller(&format!("/work/{}", letter(session)))
}

pub fn in_room<T>(log: &LogId, line: &Line, call: impl FnOnce(Room<'_>) -> T) -> T {
    let members: Vec<_> = line.members.iter().map(|one| (device(*one), owner(*one))).collect();
    call(Room { log, policy: &line.policy, members: &members })
}
pub fn in_what<T>(put: &Put, call: impl FnOnce(What<'_>) -> T) -> T {
    match put {
        Put::Note(one, bytes) => {
            let by = By { device: &device(*one), enrolled: &enrolled(*one) };
            call(What::Note { by, bytes })
        }
        Put::Mine(request, _) => call(What::Sent(request)),
        Put::Change(one) => {
            let by = By { device: &device(*one), enrolled: &enrolled(*one) };
            call(What::Control { by, kind: Kind::Change })
        }
        Put::Late(_) | Put::Nothing => call(What::Nothing),
    }
}

/// Why a call did nothing.
pub fn error<T: std::fmt::Debug>(result: Result<T, Fault>) -> Error {
    match result {
        Err(Fault::Refused(refusal)) => refusal.error,
        other => panic!("{other:?}"),
    }
}
pub fn hint<T: std::fmt::Debug>(result: Result<T, Fault>) -> String {
    match result {
        Err(Fault::Refused(refusal)) => refusal.hint,
        Err(Fault::Failed(why)) => why,
        other => panic!("{other:?}"),
    }
}
pub fn to(one: usize, session: Option<&Session>) -> Address {
    match identity(one) {
        Identity::Person(person) => Address::Person(person),
        Identity::Agent(agent) => Address::Agent(agent, session.cloned()),
    }
}

// One keeper, step by step.

/// What the book tells the keeper of a channel that has read all of it, with these notes in hand.
pub fn next(world: &mut World, c: usize, waiting: &[RequestId]) -> Order {
    let (log, line) = (world.logs[c].id.clone(), world.logs[c].last().clone());
    world.act(|book, given| in_room(&log, &line, |room| book.next(room, waiting, given))).unwrap()
}
/// The same, when it has to be a note, that the keeper then queues.
pub fn queues(world: &mut World, c: usize, waiting: &[RequestId]) -> (RequestId, Vec<u8>) {
    let order = next(world, c, waiting);
    let Order::Write(bytes) = order else { panic!("{order:?}") };
    let (log, request) = (world.logs[c].id.clone(), world.id::<RequestId>());
    world.act(|book, _| book.queued(&log, &request)).unwrap();
    (request, bytes)
}
pub fn drops(world: &mut World, c: usize, request: &RequestId) {
    let log = world.logs[c].id.clone();
    world.act(|book, given| book.dropped(&log, request, Dropped::Recalled, given)).unwrap();
}
/// The keeper encrypts all that this channel has to write, and stops before any of it leaves.
pub fn holds(world: &mut World, c: usize) {
    loop {
        let waiting: Vec<_> = world.keepers[c].outbox.iter().map(|out| out.0.clone()).collect();
        let order = next(world, c, &waiting);
        let Order::Write(bytes) = order else { return assert_eq!(order, Order::Nothing) };
        let (log, request) = (world.logs[c].id.clone(), world.id::<RequestId>());
        world.act(|book, _| book.queued(&log, &request)).unwrap();
        let epoch = world.logs[c].epoch(world.keepers[c].read);
        world.keepers[c].outbox.push((request, bytes, epoch, false));
    }
}
/// The texts that the keeper of this channel has in hand.
pub fn in_hand(world: &World, c: usize) -> Vec<String> {
    let has = world.keepers[c].outbox.iter();
    let read = |bytes: &[u8]| Message::read(bytes, &identity(ME)).unwrap();
    let texts = has.map(|out| read(&out.1)).filter(|it| it.content == Content::Note);
    texts.map(|message| message.text).collect()
}
/// How many notes were encrypted, how many taken back, and how often the keeper had to wait.
pub fn did(world: &mut World, c: usize) -> (usize, usize, usize) {
    let did = std::mem::take(&mut world.did);
    let count =
        |is: fn(&Did) -> Option<usize>| did.iter().filter(|(_, did)| is(did) == Some(c)).count();
    (
        count(|did| if let Did::Write(c, _) = did { Some(*c) } else { None }),
        count(|did| if let Did::Recall(c, _) = did { Some(*c) } else { None }),
        count(|did| if let Did::Wait(c) = did { Some(*c) } else { None }),
    )
}

/// The keeper reads one more entry, and asks nothing.
pub fn reads_one(world: &mut World, c: usize) {
    let i = world.keepers[c].read;
    let (log, line) = (world.logs[c].id.clone(), world.logs[c].lines[i].clone());
    let (at, digest) = (i as u64 + 1, world.logs[c].digest(i as u64 + 1));
    world
        .act(|book, given| {
            in_room(&log, &line, |room| {
                in_what(&line.put, |what| {
                    let came = Came { number: entry(at), digest, time: number(line.time), what };
                    book.came(room, came, given)
                })
            })
        })
        .unwrap();
    world.keepers[c].read += 1;
}
/// This channel ends for this device.
pub fn over(world: &mut World, c: usize) {
    let log = world.logs[c].id.clone();
    let standing = Standing::Over(words("closed"));
    world.act(|book, given| book.stands(&log, &standing, given)).unwrap();
    world.keepers[c].is_out = true;
}
