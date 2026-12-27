//! What a restore guarantees, whatever comes in between: a directory that
//! settles is the earlier one, and it can always settle. The vectors hold
//! chosen histories. This walks every one that a small organisation can have,
//! while a thief posts all that was ever signed, from every other device.

use agora_contract::{
    directory::{
        Checkpoint, Directory, Level, Line, Own, Rejected, Signer, Statement, Target, fingerprint,
    },
    ids::{DeviceId, Digest, LogId, Number},
    relay::Entry,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use std::{collections::HashSet, fmt::Debug};

fn key(name: &str) -> Vec<u8> {
    name.bytes().cycle().take(2592).collect()
}

/// Not a signature: a digest of the key and of what is signed, repeated.
fn sign(key: &[u8], signed: &[u8]) -> Vec<u8> {
    fingerprint(&[key, signed].concat()).as_bytes().iter().copied().cycle().take(4627).collect()
}

fn holds(key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
    signature == sign(key, signed)
}

fn id<T: TryFrom<String, Error: Debug>>(name: &str) -> T {
    let hex: String = name.bytes().map(|b| format!("{b:02x}")).collect();
    T::try_from(format!("{hex:0<32}")).unwrap()
}

fn organisation() -> Digest {
    fingerprint(&key("org"))
}

/// What anyone who has seen it can post again.
#[derive(Clone)]
struct Signed {
    what: String,
    payload: String,
}

/// `by`: `org`, or the device whose owner confirms it. `brings`: the keys that
/// travel beside the line.
fn line(what: String, statement: Statement, by: &str, brings: &[&str]) -> Signed {
    let (signer, secret) = match by {
        "org" => (Signer::Organisation, key("org")),
        device => (Signer::Device(id(device)), key(&format!("{device}+"))),
    };
    let bytes = Line { statement, by: vec![signer] }.write();
    let signature = sign(&secret, &Line::to_sign(&organisation(), &bytes));
    let keys: Vec<_> = brings.iter().map(|k| key(k)).collect();
    let keys: Vec<_> = keys.iter().map(Vec::as_slice).collect();
    let payload = STANDARD.encode(Line::seal(&bytes, &keys, &[&signature]).as_bytes());
    Signed { what, payload }
}

fn own(device: &str) -> Own {
    let authority = fingerprint(&key(&format!("{device}+")));
    Own { device: id(device), level: Level::Separate, key: fingerprint(&key(device)), authority }
}

fn person(name: &str, device: &str) -> Signed {
    let recovery = fingerprint(&key(&format!("{name} code")));
    let joins = Statement::Person { person: id(name), own: own(device), recovery };
    line(format!("{name} joins"), joins, "org", &[device, &format!("{device}+")])
}

fn device(person: &str, new: &str, by: &str) -> Signed {
    let brings = Statement::Device { person: id(person), own: own(new), recovery: None };
    line(format!("{by} brings {new}"), brings, by, &[new, &format!("{new}+")])
}

fn agent(name: &str, person: &str, device: &str, by: &str) -> Signed {
    let key = fingerprint(&key(device));
    let runs = Statement::Agent { agent: id(name), person: id(person), device: id(device), key };
    line(format!("{by} runs {name}"), runs, by, &[device])
}

fn revoke(gone: &str, by: &str) -> Signed {
    line(format!("{by} revokes {gone}"), Statement::Revocation(Target::Device(id(gone))), by, &[])
}

/// The line that starts a log, or that names one more device.
fn opens(log: &str, restorers: &[&str]) -> Signed {
    let what = format!("{log} goes to {restorers:?}");
    let restorers = restorers.iter().map(|d| id(d)).collect();
    let statement = Statement::Organisation { key: organisation(), log: id(log), restorers };
    line(what, statement, "org", &["org"])
}

fn closes(log: &str, read: Checkpoint) -> Signed {
    let statement = Statement::Checkpoint { log: id(log), read };
    line(format!("{} lines of {log}", read.lines.get()), statement, "org", &[])
}

fn post(directory: &mut Directory, number: u64, by: &str, signed: &Signed) -> bool {
    read_entry(directory, number, by, signed).is_ok()
}

fn read_entry(
    directory: &mut Directory,
    number: u64,
    by: &str,
    signed: &Signed,
) -> Result<Statement, Rejected> {
    let entry: Entry = serde_json::from_value(json!({
        "number": number, "time": 1, "device": id::<DeviceId>(by), "request": "0".repeat(32),
        "kind": "statement", "cites": { "number": 0, "digest": "0".repeat(96) },
        "payload": signed.payload }))
    .unwrap();
    directory.read(&entry, holds)
}

/// What the next restore posts again: the lines of this log that counted, but for
/// those that name it.
fn counted(log: &str, entries: &[(&str, Signed)]) -> Vec<Signed> {
    let mut directory = Directory::new(organisation(), id::<LogId>(log));
    let mut lines = vec![];
    for (number, (by, line)) in (1..).zip(entries) {
        if read_entry(&mut directory, number, by, line).is_ok_and(|s| !s.of_one_log()) {
            lines.push(line.clone());
        }
    }
    assert!(directory.settled());
    lines
}

/// The checkpoint after each of these lines, the first one of the log apart.
fn read(log: &str, first: &Signed, lines: &[Signed]) -> Vec<Checkpoint> {
    let mut directory = Directory::new(organisation(), id::<LogId>(log));
    assert!(post(&mut directory, 1, "desk", first));
    let mut after = vec![directory.checkpoint()];
    for (number, line) in (2..).zip(lines) {
        assert!(post(&mut directory, number, "desk", line), "{}", line.what);
        after.push(directory.checkpoint());
    }
    after
}

struct Restore<'a> {
    log: &'a str,
    /// The lines of the earlier directory, and what a reader has after each.
    earlier: Vec<Signed>,
    after: Vec<Checkpoint>,
    /// The devices that the holder of the key names, one after the other. Each
    /// is lost once a line that names a later one counts, and the thief has it.
    restorers: &'a [&'a str],
    /// What the holder signs for this log, and the last device it names.
    opens: Vec<(Signed, usize)>,
    closes: Signed,
    /// Everything else that was ever signed, or is still on its way.
    kept: Vec<Signed>,
    seen: HashSet<(Digest, Vec<usize>, bool)>,
    settled: usize,
}

impl Restore<'_> {
    /// Every line that counts after these. `named`: which of `opens` counted.
    fn walk(&mut self, directory: &Directory, history: &mut Vec<String>, named: &[usize]) {
        let now = directory.checkpoint();
        if !self.seen.insert((now.digest, named.to_vec(), directory.settled())) {
            return;
        }
        let lines = usize::try_from(now.lines.get()).unwrap();
        let known = lines.min(self.earlier.len());
        let there = Number::try_from(known as u64).unwrap();
        let same = directory.digest_after(there) == Some(self.after[known].digest);
        assert!(same, "another directory than the earlier one: {history:#?}");
        let number = 1 + history.len() as u64;
        let has_hand = named.iter().map(|n| self.opens[*n].1).max();
        if directory.settled() {
            self.settled += 1;
            assert_eq!(known, self.earlier.len(), "settled too early: {history:#?}");
        } else if let Some(device) = has_hand {
            let mut end = directory.clone();
            let missing = self.earlier[known..].iter().chain([&self.closes]);
            let all =
                (number..).zip(missing).all(|(n, l)| post(&mut end, n, self.restorers[device], l));
            assert!(all && end.settled(), "nobody can end it: {history:#?}");
        }
        for by in ["desk", "phone", "bob desk", "bob phone", "thief"] {
            // A device that is not lost posts the earlier lines in their order.
            let turn = self.restorers.iter().position(|r| *r == by);
            let honest = turn.is_some_and(|t| has_hand.is_none_or(|h| t >= h));
            let upto = if honest { self.earlier.len().min(known + 1) } else { self.earlier.len() };
            let kept = if honest && !directory.settled() { &[][..] } else { &self.kept[..] };
            let opens = self.opens.iter().map(|(line, _)| line);
            let lines = opens.chain([&self.closes]).chain(&self.earlier[..upto]).chain(kept);
            let lines: Vec<Signed> = lines.cloned().collect();
            for (i, line) in lines.iter().enumerate() {
                let mut then = directory.clone();
                if post(&mut then, number, by, line) {
                    let twice = named.contains(&i);
                    assert!(!twice, "{} counts twice: {history:#?}", line.what);
                    let mut named = named.to_vec();
                    named.extend((i < self.opens.len()).then_some(i));
                    history.push(format!("{by}: {}", line.what));
                    self.walk(&then, history, &named);
                    history.pop();
                }
            }
        }
    }

    /// Walks them all, and gives what the thief holds afterwards.
    fn run(mut self) -> Vec<Signed> {
        let start = Directory::new(organisation(), id::<LogId>(self.log));
        self.walk(&start, &mut Vec::new(), &[]);
        assert!(self.settled > 0 && self.seen.len() > 20, "{} histories", self.seen.len());
        let halfway = self.after.iter().map(|read| closes(self.log, *read));
        self.opens.into_iter().map(|(line, _)| line).chain(self.kept).chain(halfway).collect()
    }
}

#[test]
fn a_restored_directory_is_the_earlier_one() {
    let earlier = vec![
        person("ada", "desk"),
        person("bob", "bob desk"),
        device("ada", "phone", "desk"),
        revoke("desk", "phone"),
        device("bob", "bob phone", "bob desk"),
    ];
    let first = opens("log one", &[]);
    let after = read("log one", &first, &earlier);
    // Signed on the stolen device before it was revoked, and never posted.
    let mut kept = vec![
        device("ada", "thief", "desk"),
        agent("spy", "ada", "thief", "desk"),
        revoke("phone", "desk"),
        first,
    ];
    kept.extend(after.iter().map(|read| closes("log one", *read)));
    // New lines, that wait for the end.
    let new = [
        agent("bot", "ada", "server", "phone"),
        revoke("bob phone", "bob desk"),
        agent("helper", "bob", "tower", "bob desk"),
    ];
    kept.extend(new.iter().cloned());

    let restore = |log, restorers: &'static [&'static str], earlier: &[Signed], kept: &[Signed]| {
        let after = read(log, &opens(log, &[]), earlier);
        let closes = closes(log, *after.last().unwrap());
        // For any device it names, the holder may have signed the line that starts
        // the log, or one that goes on from those before.
        let starts = (0..restorers.len()).map(|n| (opens(log, &restorers[n..=n]), n));
        let goes_on = (1..restorers.len()).map(|n| (opens(log, &restorers[..=n]), n));
        let opens = starts.chain(goes_on).collect();
        let (earlier, kept, seen) = (earlier.to_vec(), kept.to_vec(), HashSet::new());
        Restore { log, earlier, after, restorers, opens, closes, kept, seen, settled: 0 }.run()
    };
    let kept = restore("log two", &["phone", "bob desk", "bob phone"], &earlier, &kept);

    // Once more, from what the log holds: the last of the new lines had come too
    // early, and came again at the end. The same devices, in another order.
    let [bot, gone, helper] = new;
    let mut log = vec![("phone", opens("log two", &["phone"]))];
    log.extend(earlier.iter().map(|line| ("phone", line.clone())));
    log.insert(3, ("bob desk", helper.clone()));
    log.push(("phone", closes("log two", *after.last().unwrap())));
    log.extend([("phone", bot.clone()), ("bob desk", gone.clone()), ("bob desk", helper.clone())]);
    let earlier = [earlier, vec![bot, gone, helper]].concat();
    let again = counted("log two", &log);
    assert!(again.iter().map(|l| &l.what).eq(earlier.iter().map(|l| &l.what)));
    restore("log three", &["bob desk", "phone"], &again, &kept);
}
