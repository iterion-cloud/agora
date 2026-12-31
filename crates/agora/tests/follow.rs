//! The directory on disk: what the relay said twice, never shorter, whatever stops.
#![cfg(feature = "daemon")]
mod bench;
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/crowd/mod.rs"]
mod crowd;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
use agora::follow::{Error, Follow};
use agora_awslc::AwsLc;
use agora_contract::{
    frame::Point,
    relay::{Audience, Entry, Page, Slot},
};
use agora_core::directory::Ledger;
use bench::{HOSTILE, Way};
use common::{Grown, kept};
use pair::{revoke, root};
use std::{
    cell::{Cell, RefCell},
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::mpsc::channel,
    thread,
    time::Duration,
};

fn open(g: &Grown, root: &Path) -> Result<Follow, Error> {
    Follow::open(root, g.organisation.0.key.fingerprint(), g.log.clone())
}
fn twist<'a>(way: &Way<'a>, how: impl Fn(&mut Page) + 'a) {
    *way.pages.borrow_mut() = Some((way.g.log.clone(), Box::new(how)));
}

/// How the words for the owner begin.
fn read_up_to(ledger: &Ledger) -> String {
    let at = ledger.position();
    format!("This device read line {}, {}. ", at.number.get(), at.digest)
}

#[test]
fn it_is_read_once_and_goes_on_after_a_restart() {
    let g = Grown::new();
    let (root, way) = (root(), Way::new(&g, &g.member.id, &g.log));
    let follow = open(&g, &root).unwrap();
    assert_eq!(follow.ledger().position().number.get(), 0);
    assert_eq!(follow.read(&way).unwrap().position(), g.ledger.position());
    assert!(open(&g, &root).is_err(), "another program holds it");
    drop(follow);
    // A write that was cut leaves a file that nobody reads.
    fs::write(root.join(g.log.as_str()).join("next"), b"[{").unwrap();
    let follow = open(&g, &root).unwrap();
    assert_eq!(follow.ledger().position(), g.ledger.position());
    let mut ledger = g.ledger.clone();
    revoke(&g, &mut ledger, &g.machine.id);
    way.asked.borrow_mut().clear();
    let read = follow.read(&way).unwrap();
    assert_eq!(read.position(), ledger.position());
    assert!(read.revoked(&g.machine.id).is_some());
    // Only what is new was asked for, twice.
    let after =
        format!("GET /v0/logs/{}/entries?after={}", g.log, g.ledger.position().number.get());
    assert_eq!(*way.asked.borrow(), [after.clone(), after]);
    drop(follow);
    assert_eq!(open(&g, &root).unwrap().ledger().position(), ledger.position());
}

#[test]
fn what_the_relay_says_once_is_not_taken() {
    let g = Grown::new();
    let way = Way::new(&g, &g.member.id, &g.log);
    let follow = open(&g, &root()).unwrap();
    let asked = Cell::new(0);
    twist(&way, move |page| {
        asked.set(asked.get() + 1);
        if asked.get() == 1
            && let Some(Slot::Entry(entry)) = page.entries.get_mut(2)
        {
            entry.time = 1u8.into();
        }
    });
    assert_eq!(follow.read(&way).unwrap().position(), g.ledger.position());
    // One that never says the same thing is left alone, and nothing of it stays.
    let follow = open(&g, &root()).unwrap();
    let asked = Cell::new(0u64);
    twist(&way, move |page| {
        asked.set(asked.get() + 1);
        for slot in &mut page.entries {
            if let Slot::Entry(entry) = slot {
                entry.time = asked.get().try_into().unwrap();
            }
        }
    });
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    assert_eq!(follow.ledger().position().number.get(), 0);
}

#[test]
fn it_never_gets_shorter() {
    let g = Grown::new();
    let (root, way) = (root(), Way::new(&g, &g.member.id, &g.log));
    let follow = open(&g, &root).unwrap();
    follow.read(&way).unwrap();
    twist(&way, |page| page.last = 2u8.into());
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    way.heal();
    assert_eq!(follow.read(&way).unwrap().position(), g.ledger.position());
    let line = g.ledger.position().number.get() + 1;
    twist(&way, move |page| {
        page.entries = vec![Slot::Emptied(common::at(line))];
        page.last = common::at(line).into();
    });
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    assert_eq!(follow.ledger().position(), g.ledger.position());
    drop(follow);
    way.heal();
    // A folder that lost its beginning is not one.
    let mut ledger = g.ledger.clone();
    revoke(&g, &mut ledger, &g.machine.id);
    open(&g, &root).unwrap().read(&way).unwrap();
    fs::remove_file(root.join(g.log.as_str()).join("0-1")).unwrap();
    assert!(matches!(open(&g, &root), Err(Error::Damaged)));
}

/// A line whose signature no longer holds would count for nothing, and a device that it revoked
/// would come back.
#[test]
fn a_file_that_changed_is_not_read() {
    let g = Grown::new();
    let root = root();
    open(&g, &root).unwrap().read(&Way::new(&g, &g.member.id, &g.log)).unwrap();
    let file = root.join(g.log.as_str()).join("0-1");
    let whole = fs::read_to_string(&file).unwrap();
    let last = whole.rfind(r#""payload":""#).unwrap() + 40;
    let mut other = whole.clone();
    other.replace_range(last..=last, if &whole[last..=last] == "A" { "B" } else { "A" });
    // Its owner approved nothing.
    let point = Point { number: common::at(1), ..Grown::point(&g.ledger) };
    let approved = format!(r#""approved":{}"#, serde_json::to_string(&point).unwrap());
    let approved = whole.replacen(r#""approved":null"#, &approved, 1);
    let time = whole.replacen(r#""time":"#, r#""time":1"#, 1);
    for text in [other, time, approved, "[]".to_owned()] {
        assert_ne!(text, whole);
        fs::write(&file, text).unwrap();
        assert!(matches!(open(&g, &root), Err(Error::Damaged)));
    }
    fs::write(&file, whole).unwrap();
    // Nobody else's file is in the way.
    for name in [".DS_Store", "notes", "a-b"] {
        fs::write(root.join(g.log.as_str()).join(name), "").unwrap();
    }
    assert_eq!(open(&g, &root).unwrap().ledger().position(), g.ledger.position());
}

/// Its lock holds nobody back from the folder that takes the place of the first one.
#[test]
fn nothing_is_written_in_another_folder() {
    let g = Grown::new();
    let (root, way) = (root(), Way::new(&g, &g.member.id, &g.log));
    let follow = open(&g, &root).unwrap();
    let here = root.join(g.log.as_str());
    fs::rename(&here, root.join("away")).unwrap();
    fs::create_dir(&here).unwrap();
    assert!(matches!(follow.read(&way), Err(Error::Store(_))));
    assert_eq!(fs::read_dir(&here).unwrap().count(), 0);
    fs::remove_dir(&here).unwrap();
    fs::rename(root.join("away"), &here).unwrap();
    follow.read(&way).unwrap();
}

/// The relay was restored: its directory starts again in another log, and lacks the last line,
/// that revoked someone.
#[test]
fn a_restored_directory_has_every_line_of_the_one_before() {
    let g = Grown::new();
    let (root, by, organisation) = (root(), &g.admin.id, g.organisation.0.key.fingerprint());
    let mut before = g.ledger.clone();
    revoke(&g, &mut before, &g.machine.id);
    open(&g, &root).unwrap().read(&Way::new(&g, &g.member.id, &g.log)).unwrap();
    let log = g.world.channel(by, Audience::Organisation, &[]).unwrap();
    let mut after = Ledger::new(organisation, log.clone());
    let start = after.start(&AwsLc, by, &g.organisation, vec![by.clone()]);
    kept(start, &g.world, &mut after, by);
    let way = Way::new(&g, &g.member.id, &log);
    let follow = Follow::open(&root, organisation, log.clone()).unwrap();
    let (last, lines) = before.earlier().split_last().unwrap();
    for line in lines {
        assert!(matches!(follow.read(&way), Err(Error::Less)));
        kept(after.again(&AwsLc, line), &g.world, &mut after, by);
    }
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    let said = "The relay was restored, and lacks a line that counted before";
    assert_eq!(follow.ends().words().en, format!("{}{said}", read_up_to(&after)));
    // The owner may say that it is right as it is, for good.
    let chosen = pair::root();
    let copy = |name: &str| {
        let (from, to) = (root.join(name), chosen.join(name));
        fs::create_dir(&to).unwrap();
        fs::set_permissions(&to, fs::Permissions::from_mode(0o700)).unwrap();
        for file in fs::read_dir(from).unwrap() {
            let file = file.unwrap();
            fs::copy(file.path(), to.join(file.file_name())).unwrap();
        }
    };
    [g.log.as_str(), log.as_str()].into_iter().for_each(copy);
    let other = Follow::open(&chosen, organisation, log.clone()).unwrap();
    let right = Grown::point(&after);
    assert_eq!(other.change(&way, right).unwrap().position(), after.position());
    other.read(&way).unwrap();
    drop(other);
    Follow::open(&chosen, organisation, log).unwrap().read(&way).unwrap();
    // Otherwise it waits for that line.
    kept(after.again(&AwsLc, last), &g.world, &mut after, by);
    assert_eq!(follow.read(&way).unwrap().position(), after.position());
}

/// A person reads it before they decide.
#[test]
fn an_error_says_nothing_that_the_relay_wrote() {
    let g = Grown::new();
    let way = Way::new(&g, &g.member.id, &g.log);
    let follow = open(&g, &root()).unwrap();
    way.refuse("GET", 404, "unknown_log");
    let said = follow.read(&way).unwrap_err().to_string();
    assert_eq!(said, "the relay does not give the directory: it has none for this account");
    *way.rule.borrow_mut() = Some(Box::new(|_, _| Some((200, HOSTILE.to_owned()))));
    let said = follow.read(&way).unwrap_err().to_string();
    assert_eq!(said, "the relay does not give the directory: its answer makes no sense");
}

/// The relay showed something else, twice alike, before it told the truth.
#[test]
fn the_right_directory_takes_the_place_of_a_false_one() {
    let g = Grown::new();
    let (root, way) = (root(), Way::new(&g, &g.member.id, &g.log));
    let follow = open(&g, &root).unwrap();
    twist(&way, |page| {
        if let Some(Slot::Entry(entry)) = page.entries.get_mut(2) {
            entry.time = 1u8.into();
        }
    });
    let wrong = Grown::point(&follow.read(&way).unwrap());
    let right = Grown::point(&g.ledger);
    // As long as the relay does not show it, nothing changes.
    assert!(matches!(follow.change(&way, right), Err(Error::Less)));
    way.heal();
    assert_eq!(Grown::point(&follow.read(&way).unwrap()), wrong);
    assert!(![wrong, right].map(|point| follow.denies(point)).contains(&true));
    assert_eq!(follow.change(&way, right).unwrap().position(), g.ledger.position());
    let mut ledger = g.ledger.clone();
    revoke(&g, &mut ledger, &g.machine.id);
    follow.read(&way).unwrap();
    // Nobody approved what comes after.
    let after = Point { number: Grown::point(&ledger).number, ..wrong };
    let points = [wrong, right, after];
    assert_eq!(points.map(|point| follow.denies(point)), [true, false, false]);
    drop(follow);
    let follow = open(&g, &root).unwrap();
    assert_eq!(follow.ledger().position(), ledger.position());
    assert_eq!(points.map(|point| follow.denies(point)), [true, false, false]);
}

/// In a wait, in the list of a server, or in one page of two.
#[test]
fn a_line_that_was_announced_has_to_be_shown() {
    let g = Grown::new();
    let way = Way::new(&g, &g.member.id, &g.log);
    let next = common::at(g.ledger.position().number.get() + 1);
    let follow = open(&g, &root()).unwrap();
    follow.read(&way).unwrap();
    assert!(!follow.goes_on());
    assert!(follow.told().hear(next.into()) && !follow.told().hear(1u8.into()));
    assert!(follow.goes_on());
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    let said = format!("The relay spoke of line {}, and does not show it", next.get());
    assert_eq!(follow.ends().words().en, format!("{}{said}", read_up_to(&g.ledger)));
    let mut ledger = g.ledger.clone();
    revoke(&g, &mut ledger, &g.machine.id);
    assert_eq!(follow.read(&way).unwrap().position(), ledger.position());

    let follow = open(&g, &root()).unwrap();
    let first = Cell::new(true);
    twist(&way, move |page| {
        if first.replace(false) {
            page.last = common::at(page.last.get() + 1).into();
        }
    });
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    way.heal();
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    // All that it shows is kept.
    assert_eq!(follow.ledger().position(), ledger.position());
    // The owner knows that nothing follows.
    let held = follow.change(&way, Grown::point(&ledger)).unwrap();
    assert_eq!(held.position(), ledger.position());
    follow.read(&way).unwrap();
}

/// The relay showed one line too many, twice alike.
#[test]
fn the_owner_can_say_that_the_directory_ends_before() {
    let g = Grown::new();
    let (root, way) = (root(), Way::new(&g, &g.member.id, &g.log));
    let follow = open(&g, &root).unwrap();
    let last = g.ledger.position();
    twist(&way, |page| {
        if let Some(Slot::Entry(entry)) = page.entries.last() {
            let number = common::at(entry.number.get() + 1);
            page.entries.push(Slot::Entry(Entry { number, ..entry.clone() }));
            page.last = number.into();
        }
    });
    assert_eq!(follow.read(&way).unwrap().position().number.get(), last.number.get() + 1);
    way.heal();
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    // Both sides, to compare with the holder of the key.
    let said = format!("The relay ends at line {}, {}", last.number.get(), last.digest);
    assert_eq!(follow.ends().words().en, format!("{}{said}", read_up_to(&follow.ledger())));
    assert_eq!(follow.change(&way, Grown::point(&g.ledger)).unwrap().position(), last);
    drop(follow);
    let follow = open(&g, &root).unwrap();
    assert_eq!(follow.ledger().position(), last);
    // The true line of that number is news.
    let mut ledger = g.ledger.clone();
    revoke(&g, &mut ledger, &g.machine.id);
    assert_eq!(follow.read(&way).unwrap().position(), ledger.position());
}

/// Two threads ask. The second one starts at this page of the first, just after a new line, and
/// has the time to end. It gives what the second one answers, and the directory with that line.
fn at_once<T: Send>(
    g: &Grown,
    page: usize,
    first: impl FnOnce(&Way<'_>),
    second: impl FnOnce(&Way<'_>) -> T + Send,
) -> (T, Ledger) {
    let ((go, ready), (done, ended)) = (channel(), channel());
    let (asked, ledger) = (Cell::new(0), RefCell::new(g.ledger.clone()));
    let answer = thread::scope(|scope| {
        scope.spawn(move || {
            ready.recv().unwrap();
            done.send(second(&Way::new(g, &g.admin.id, &g.log))).unwrap();
        });
        let way = Way::new(g, &g.member.id, &g.log);
        twist(&way, |_| {
            asked.set(asked.get() + 1);
            if asked.get() == page {
                revoke(g, &mut ledger.borrow_mut(), &g.machine.id);
                go.send(()).unwrap();
                let early = ended.recv_timeout(Duration::from_millis(300));
                assert!(early.is_err(), "one at a time asks the relay");
            }
        });
        first(&way);
        ended.recv().unwrap()
    });
    (answer, ledger.into_inner())
}

/// Each keeper has all that the relay had when it asked.
#[test]
fn a_reading_waits_for_the_one_under_way() {
    let g = Grown::new();
    let follow = open(&g, &root()).unwrap();
    let read = |way: &Way<'_>| follow.read(way).unwrap().position();
    let (second, ledger) = at_once(&g, 2, |way| assert_eq!(read(way), g.ledger.position()), read);
    assert_eq!(second, ledger.position());
}

/// The owner gives the same answer twice.
#[test]
fn a_decision_waits_for_the_one_under_way() {
    let g = Grown::new();
    let (root, way) = (root(), Way::new(&g, &g.member.id, &g.log));
    let follow = open(&g, &root).unwrap();
    twist(&way, |page| {
        if let Some(Slot::Entry(entry)) = page.entries.get_mut(2) {
            entry.time = 1u8.into();
        }
    });
    follow.read(&way).unwrap();
    let right = Grown::point(&g.ledger);
    let change = |way: &Way<'_>| follow.change(way, right).unwrap().position();
    let (second, ledger) = at_once(&g, 2, |way| _ = change(way), change);
    assert_eq!((second, follow.ledger().position()), (ledger.position(), ledger.position()));
}

/// What a client is given, it does not remember. So nothing is given before it is on the disk,
/// and never less of it, even when this device starts again while the relay hides the end.
#[test]
fn what_was_given_is_given_again_after_a_restart() {
    let g = Grown::new();
    let (root, way) = (root(), Way::new(&g, &g.member.id, &g.log));
    let follow = open(&g, &root).unwrap();
    follow.read(&way).unwrap();
    let (before, mut ledger) = (g.ledger.position(), g.ledger.clone());
    revoke(&g, &mut ledger, &g.machine.id);
    // The disk refuses the line that revokes the machine.
    let wall = root.join(g.log.as_str()).join("next");
    fs::create_dir(&wall).unwrap();
    assert!(matches!(follow.read(&way), Err(Error::Store(_))));
    assert_eq!(follow.ledger().position(), before);
    fs::remove_dir(&wall).unwrap();
    assert_eq!(follow.read(&way).unwrap().position(), ledger.position());
    drop(follow);
    twist(&way, move |page| {
        page.entries.retain(|slot| slot.number().get() <= before.number.get());
        page.last = before.number;
    });
    let follow = open(&g, &root).unwrap();
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    assert!(follow.ledger().revoked(&g.machine.id).is_some());
}
