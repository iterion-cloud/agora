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
use agora_contract::relay::{Entry, Page, Slot};
use agora_core::directory::Ledger;
use bench::Way;
use common::Grown;
use pair::{revoke, root};
use std::{
    cell::{Cell, RefCell},
    fs,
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
    let wrong = follow.read(&way).unwrap().position();
    let right = Grown::point(&g.ledger);
    // As long as the relay does not show it, nothing changes.
    assert!(matches!(follow.change(&way, right), Err(Error::Less)));
    way.heal();
    assert_eq!(follow.read(&way).unwrap().position(), wrong);
    assert_eq!(follow.change(&way, right).unwrap().position(), g.ledger.position());
    // One that holds already is not read again.
    way.asked.borrow_mut().clear();
    follow.change(&way, right).unwrap();
    assert_eq!(way.asked.borrow().len(), 2);
    let mut ledger = g.ledger.clone();
    revoke(&g, &mut ledger, &g.machine.id);
    follow.read(&way).unwrap();
    drop(follow);
    assert_eq!(open(&g, &root).unwrap().ledger().position(), ledger.position());
}

/// In a wait, in the list of a server, or in one page of two.
#[test]
fn a_line_that_was_announced_has_to_be_shown() {
    let g = Grown::new();
    let way = Way::new(&g, &g.member.id, &g.log);
    let next = common::at(g.ledger.position().number.get() + 1);
    let follow = open(&g, &root()).unwrap();
    follow.read(&way).unwrap();
    assert!(follow.told().hear(next.into()) && !follow.told().hear(1u8.into()));
    assert!(matches!(follow.read(&way), Err(Error::Less)));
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

/// The owner approves the same directory for two channels.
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
    let (second, ledger) = at_once(&g, 3, |way| _ = change(way), change);
    assert_eq!((second, follow.ledger().position()), (ledger.position(), ledger.position()));
    // The second one found it right.
    let files = fs::read_dir(root.join(g.log.as_str())).unwrap();
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    assert!(names.into_iter().all(|name| !name.starts_with("2-")));
}
