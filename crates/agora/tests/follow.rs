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
use agora_contract::relay::{Page, Slot};
use bench::Way;
use common::Grown;
use pair::{revoke, root};
use std::{cell::Cell, fs, path::Path};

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
    let line = g.ledger.position().number.get() + 1;
    twist(&way, move |page| {
        page.entries = vec![Slot::Emptied(common::at(line))];
        page.last = common::at(line).into();
    });
    assert!(matches!(follow.read(&way), Err(Error::Less)));
    way.heal();
    assert_eq!(follow.read(&way).unwrap().position(), g.ledger.position());
    drop(follow);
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

/// While one keeper asks, another reads further.
#[test]
fn the_reading_that_went_further_holds() {
    let g = Grown::new();
    let root = root();
    let follow = open(&g, &root).unwrap();
    let (slow, fast) = (Way::new(&g, &g.member.id, &g.log), Way::new(&g, &g.admin.id, &g.log));
    let (done, inner) = (Cell::new(false), &follow);
    twist(&slow, move |page| {
        // The lock is free while the relay is asked.
        if !done.replace(true) {
            inner.read(&fast).unwrap();
        }
        page.entries.truncate(2);
        page.last = page.last.min(2u8.into());
    });
    // What the slow one was told ends before.
    let read = follow.read(&slow).unwrap();
    assert_eq!(read.position(), g.ledger.position());
    drop(slow);
    drop(follow);
    assert_eq!(open(&g, &root).unwrap().ledger().position(), g.ledger.position());
}
