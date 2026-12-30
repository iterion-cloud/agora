//! Two people and two agents come into an organisation through a relay in memory, whatever
//! stops the programs on the way.

#[path = "../../agora-core/tests/common/mod.rs"]
mod common;

use agora_awslc::AwsLc;
use agora_client::{Error as Client, Transport};
use agora_conformance::{
    reference::{Holder, Reference},
    wire::{Request as Asked, Wire},
};
use agora_contract::{
    directory::{Level, Rejected},
    ids::{AgentId, DeviceId, Digest, LogId, Number, PersonId},
    relay::{Append, Code as Refused, Entry, Limits, Log, Logs, Page, Relay, Slot},
};
use agora_core::{
    directory::{Error as Unread, Ledger},
    ids,
    keys::{Code, Machine, Organisation, Pair, PersonDevice},
};
use agora_setup::{
    deposit::{Deposit, Opened, Presentation, close},
    enrol::{Error, follow, post},
    lines::{Invitation, Request},
    relay::connect,
};
use common::{at, code, machine, person};
use serde::{Deserialize, Serialize};
use std::cell::Cell;

/// Alice holds the key of the organisation, and Camille joins. Each has an agent, on a machine
/// of their own account.
struct Cast {
    organisation: Organisation,
    alice: PersonDevice,
    alice_id: PersonId,
    alice_code: Code,
    builder: Machine,
    builder_id: AgentId,
    camille: PersonDevice,
    camille_id: PersonId,
    camille_code: Code,
    scout: Machine,
    scout_id: AgentId,
}

impl Cast {
    fn new() -> Self {
        Self {
            organisation: Organisation(Pair::generate(&AwsLc).unwrap()),
            alice: person(Level::Shared),
            alice_id: ids::person(&AwsLc).unwrap(),
            alice_code: code(),
            builder: machine(),
            builder_id: ids::agent(&AwsLc).unwrap(),
            camille: person(Level::Separate),
            camille_id: ids::person(&AwsLc).unwrap(),
            camille_code: code(),
            scout: machine(),
            scout_id: ids::agent(&AwsLc).unwrap(),
        }
    }

    fn fingerprint(&self) -> Digest {
        self.organisation.0.key.fingerprint()
    }

    fn relay(&self) -> Reference {
        let holder = |account: &str, device: &DeviceId| Holder {
            organisation: "exemple",
            account: account.try_into().unwrap(),
            device: device.clone(),
            administrator: account == "compte-1",
            enabled: true,
        };
        let holders = [
            holder("compte-1", &self.alice.id),
            holder("compte-1", &self.builder.id),
            holder("compte-2", &self.camille.id),
            holder("compte-2", &self.scout.id),
        ];
        let each = |n: u64| Number::try_from(n).unwrap();
        let limits =
            Limits { entry_bytes: each(1 << 20), wait_seconds: each(1), retention_days: each(45) };
        Reference::new(holders.map(|h| (h.device.to_string(), h)).into(), limits)
    }
}

/// Stops the program at one of the requests that write.
#[derive(Default)]
struct Cut {
    /// How many go through before.
    before: Cell<Option<usize>>,
    /// The relay had the one that stops it.
    taken: bool,
}

type Twist<'a> = &'a dyn Fn(&str, &mut Page);

struct Way<'a> {
    relay: &'a Reference,
    /// The device whose token it carries.
    device: &'a DeviceId,
    cut: Option<&'a Cut>,
    /// Done to each page of a log, whose path is given.
    twist: Option<Twist<'a>>,
}

impl<'a> Way<'a> {
    fn new(relay: &'a Reference, device: &'a DeviceId) -> Self {
        Self { relay, device, cut: None, twist: None }
    }
    fn twisted(relay: &'a Reference, device: &'a DeviceId, twist: Twist<'a>) -> Self {
        Self { twist: Some(twist), ..Self::new(relay, device) }
    }
}

impl Transport for Way<'_> {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Client> {
        let authorization = format!("Bearer {}", self.device);
        let asked = Asked { method, path, authorization: Some(&authorization), body };
        let send = || self.relay.send(&asked).map_err(|_| Client::Transport);
        if let Some(cut) = self.cut.filter(|_| method != "GET") {
            match cut.before.get() {
                Some(0) => {
                    cut.before.set(None);
                    if cut.taken {
                        send()?;
                    }
                    return Err(Client::Transport);
                }
                left => cut.before.set(left.map(|left| left - 1)),
            }
        }
        let mut answer = send()?;
        if let Some(twist) =
            self.twist.filter(|_| path.contains("/entries?") && answer.status == 200)
        {
            let mut page: Page = serde_json::from_slice(&answer.body).unwrap();
            twist(path, &mut page);
            answer.body = serde_json::to_vec(&page).unwrap();
        }
        Ok((answer.status, answer.body))
    }
}

/// What the programs keep on the disk, written before each thing is sent.
#[derive(Default, Serialize, Deserialize)]
struct Notebook {
    start: Option<Append>,
    alice: Option<Append>,
    builder: Option<Append>,
    presented: Option<Presentation>,
    camille: Option<Append>,
    scout_presented: Option<Presentation>,
    scout: Option<Append>,
}

fn noted<T: Clone, E>(page: &mut Option<T>, make: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    if page.is_none() {
        *page = Some(make()?);
    }
    Ok(page.clone().unwrap())
}

/// The whole story from its first step. Each step looks at the notebook first.
fn story(c: &Cast, relay: &Reference, cut: &Cut, book: &mut Notebook) -> Result<(), Error> {
    let way = |device| Way { cut: Some(cut), ..Way::new(relay, device) };
    let alice = way(&c.alice.id);
    let info: Relay = connect(&alice, &c.alice.id)?;
    let by = &c.alice.id;
    let mut ledger = follow(&alice, by, &Ledger::new(c.fingerprint(), info.directory.clone()))?;

    let line = noted(&mut book.start, || {
        ledger.start(&AwsLc, by, &c.organisation, vec![]).map_err(Error::Unsigned)
    })?;
    ledger = post(&alice, by, &ledger, &line)?;
    let line = noted(&mut book.alice, || {
        let (id, code) = (&c.alice_id, &c.alice_code);
        ledger.enrol(&AwsLc, by, &c.organisation, id, &c.alice, code).map_err(Error::Unsigned)
    })?;
    ledger = post(&alice, by, &ledger, &line)?;
    let line = noted(&mut book.builder, || {
        let (id, agent) = (&c.alice_id, &c.builder_id);
        ledger.add_machine(&AwsLc, by, &c.alice, id, agent, &c.builder).map_err(Error::Unsigned)
    })?;
    ledger = post(&alice, by, &ledger, &line)?;

    let invitation = |account| Invitation {
        relay: "https://relais.example.org".to_owned().try_into().unwrap(),
        organisation: c.fingerprint(),
        directory: info.directory.clone(),
        account,
    };
    // Camille gets one line, and answers another one.
    let invited = Invitation::read(&invitation(info.account.clone()).write()).unwrap();
    let camille = way(&c.camille.id);
    let shown = noted(&mut book.presented, || {
        Presentation::new(&invited.account, &Deposit::person(&c.camille, &c.camille_code))
    })
    .unwrap();
    let request = shown.send(&camille, &c.camille.id)?;
    let opened = Opened::read(&alice, by, &Request::read(&request.write()).unwrap())?;
    // They call each other.
    let read_aloud = shown.call_code(&invited.organisation);
    assert_eq!(opened.call_code(ledger.organisation()), read_aloud);
    let line =
        noted(&mut book.camille, || opened.enrol(&ledger, by, &c.organisation, &c.camille_id))?;
    post(&alice, by, &ledger, &line)?;

    // Her screen goes on by itself.
    let new = Ledger::new(invited.organisation, invited.directory);
    let ledger = follow(&camille, &c.camille.id, &new)?;
    assert!(ledger.device(&c.camille.id, at(ledger.position().number.get())).is_some());
    close(&camille, &c.camille.id, &request.log)?;

    // Her agent runs on a server of the same account.
    let account = connect(&camille, &c.camille.id)?.account;
    let invited = Invitation::read(&invitation(account).write()).unwrap();
    let scout = way(&c.scout.id);
    let shown = noted(&mut book.scout_presented, || {
        Presentation::new(&invited.account, &Deposit::machine(&c.scout))
    })
    .unwrap();
    let request = shown.send(&scout, &c.scout.id)?;
    let opened = Opened::read(&camille, &c.camille.id, &request)?;
    let line = noted(&mut book.scout, || {
        opened.add_machine(&ledger, &c.camille, &c.camille_id, &c.scout_id)
    })?;
    post(&camille, &c.camille.id, &ledger, &line)?;
    close(&scout, &c.scout.id, &request.log)
}

fn entries(relay: &Reference, device: &DeviceId, log: &LogId) -> Vec<Entry> {
    let path = format!("/v0/logs/{log}/entries");
    let page = Way::new(relay, device).request("GET", &path, None).unwrap().1;
    let slots = serde_json::from_slice::<Page>(&page).unwrap().entries.into_iter();
    slots.map(|slot| if let Slot::Entry(entry) = slot { entry } else { panic!() }).collect()
}

/// Each line is there once and counts, and nothing else was made.
fn all_is_there_once(c: &Cast, relay: &Reference, case: &str) {
    let alice = Way::new(relay, &c.alice.id);
    let directory = connect(&alice, &c.alice.id).unwrap().directory;
    let mut ledger = Ledger::new(c.fingerprint(), directory.clone());
    let lines = entries(relay, &c.camille.id, &directory);
    assert_eq!(lines.len(), 5, "{case}");
    lines.iter().for_each(|line| _ = ledger.read(line, &AwsLc).expect(case));
    for (device, key) in [
        (&c.alice.id, &c.alice.key),
        (&c.builder.id, &c.builder.key),
        (&c.camille.id, &c.camille.key),
        (&c.scout.id, &c.scout.key),
    ] {
        assert_eq!(ledger.key(device, at(5)), Some(key.key.as_bytes()), "{case}");
    }
    let camille = ledger.device(&c.camille.id, at(5)).unwrap();
    assert_eq!(camille.authority.as_deref(), Some(c.camille.authority.key.as_bytes()));
    assert_eq!(camille.level, Some(Level::Separate));
    let logs = alice.request("GET", "/v0/logs?all=true", None).unwrap().1;
    let logs: Vec<Log> = serde_json::from_slice::<Logs>(&logs).unwrap().logs;
    let seen: Vec<_> = logs.iter().map(|log| (log.last.get(), log.closed)).collect();
    assert_eq!(seen, [(1, true), (1, true)], "{case}: one deposit each, and it is closed");
}

#[test]
fn everyone_comes_in_whatever_stops_the_programs() {
    let c = Cast::new();
    for taken in [false, true] {
        let mut stops = 0;
        loop {
            let relay = c.relay();
            let cut = Cut { before: Cell::new(Some(stops)), taken };
            let mut book = Notebook::default();
            let first = story(&c, &relay, &cut, &mut book);
            if first.is_ok() {
                break;
            }
            let case = format!("stopped at write {stops}, taken: {taken}");
            assert!(matches!(first, Err(Error::Relay(Client::Transport))), "{case}: {first:?}");
            assert_eq!(cut.before.get(), None, "{case}");
            // All that the programs knew is gone, but their notebook.
            let kept = serde_json::to_string(&book).unwrap();
            let mut book = serde_json::from_str(&kept).unwrap();
            story(&c, &relay, &Cut::default(), &mut book).expect(&case);
            all_is_there_once(&c, &relay, &case);
            if stops == 0 {
                // Once more, when all is done.
                story(&c, &relay, &Cut::default(), &mut book).expect(&case);
                all_is_there_once(&c, &relay, &case);
            }
            stops += 1;
        }
        // Five lines, two logs with their deposits, one grant and two closings.
        assert_eq!(stops, 12);
    }
}

/// A relay with the first line of the organisation, and what Alice reads there.
fn started(c: &Cast) -> (Reference, Ledger) {
    let relay = c.relay();
    let alice = Way::new(&relay, &c.alice.id);
    let directory = connect(&alice, &c.alice.id).unwrap().directory;
    let empty = Ledger::new(c.fingerprint(), directory);
    let line = empty.start(&AwsLc, &c.alice.id, &c.organisation, vec![]).unwrap();
    let ledger = post(&alice, &c.alice.id, &empty, &line).unwrap();
    (relay, ledger)
}

fn alices(c: &Cast, ledger: &Ledger) -> Append {
    let (by, id) = (&c.alice.id, &c.alice_id);
    ledger.enrol(&AwsLc, by, &c.organisation, id, &c.alice, &c.alice_code).unwrap()
}

#[test]
fn a_key_that_the_relay_changes_changes_the_call_code() {
    let c = Cast::new();
    let (relay, ledger) = started(&c);
    let by = &c.alice.id;
    let deposit = Deposit::person(&c.camille, &c.camille_code);
    let shown = Presentation::new(&"compte-1".try_into().unwrap(), &deposit).unwrap();
    let request = shown.send(&Way::new(&relay, &c.camille.id), &c.camille.id).unwrap();
    let organisation = c.fingerprint();
    let hers = shown.call_code(&organisation);

    let honest = Opened::read(&Way::new(&relay, by), by, &request).unwrap();
    assert_eq!((honest.deposit(), honest.call_code(&organisation)), (&deposit, hers.clone()));

    let stranger = person(Level::Separate);
    let Deposit::Person { device, level, key, authority, recovery } = deposit else { panic!() };
    let Deposit::Person { key: other, .. } = Deposit::person(&stranger, &code()) else { panic!() };
    let false_level = Level::Shared;
    let mine = c.alice_code.0.key.fingerprint();
    let forged = [
        (other.clone(), authority.clone(), level, recovery),
        (key.clone(), other, level, recovery),
        (key.clone(), authority.clone(), false_level, recovery),
        (key, authority, level, mine),
    ];
    for (key, authority, level, recovery) in forged {
        let forged = Deposit::Person { device: device.clone(), level, key, authority, recovery };
        let bytes = serde_json::to_vec(&forged).unwrap();
        let twist = |path: &str, page: &mut Page| {
            for slot in page.entries.iter_mut().filter(|_| path.contains(request.log.as_str())) {
                let Slot::Entry(entry) = slot else { panic!() };
                entry.payload = bytes.clone().try_into().unwrap();
            }
        };
        let alice = Way::twisted(&relay, by, &twist);
        // The line of Camille tells it at once.
        assert!(matches!(Opened::read(&alice, by, &request), Err(Error::Swapped)));
        // Whoever also changed that line on its way is heard on the call.
        let false_log = Presentation::new(&"compte-1".try_into().unwrap(), &forged).unwrap();
        let line = false_log.send(&Way::new(&relay, &c.scout.id), &c.scout.id).unwrap();
        let line = Request { log: request.log.clone(), ..line };
        let opened = Opened::read(&alice, by, &line).unwrap();
        assert_eq!(opened.deposit(), &forged);
        assert_ne!(opened.call_code(ledger.organisation()), hers);
    }
    // So is another organisation in the invitation.
    assert_ne!(shown.call_code(&stranger.key.key.fingerprint()), hers);
}

#[test]
fn a_call_code_is_eight_groups_of_four_signs() {
    let deposit = Deposit::Machine {
        device: "0123456789abcdef0123456789abcdef".try_into().unwrap(),
        key: vec![7; 2592].try_into().unwrap(),
    };
    let shown = Presentation::new(&"compte-1".try_into().unwrap(), &deposit).unwrap();
    // Written by another program.
    assert_eq!(
        shown.call_code(&"5a".repeat(48).try_into().unwrap()),
        "CPVS-DWGW-8RGY-0RB6-G350-HG7A-Z75M-YS18"
    );
}

#[test]
fn a_deposit_is_taken_for_what_it_is() {
    let c = Cast::new();
    let (relay, ledger) = started(&c);
    let by = &c.alice.id;
    let alice = Way::new(&relay, by);
    let ledger = post(&alice, by, &ledger, &alices(&c, &ledger)).unwrap();
    let host = "compte-1".try_into().unwrap();
    let open = |deposit: &Deposit| {
        let shown = Presentation::new(&host, deposit).unwrap();
        let request = shown.send(&Way::new(&relay, &c.camille.id), &c.camille.id).unwrap();
        Opened::read(&alice, by, &request).unwrap()
    };
    let enrol = |opened: &Opened| opened.enrol(&ledger, by, &c.organisation, &c.camille_id);
    let add = |opened: &Opened| opened.add_machine(&ledger, &c.alice, &c.alice_id, &c.builder_id);
    let machine = open(&Deposit::machine(&c.builder));
    assert!(matches!(enrol(&machine), Err(Error::Machine)));
    assert!(add(&machine).is_ok());
    let person = open(&Deposit::person(&c.camille, &c.camille_code));
    assert!(matches!(add(&person), Err(Error::Person)));
    assert!(enrol(&person).is_ok());
    // A key that is not one, and a device that is there already.
    let short =
        Deposit::Machine { device: c.builder.id.clone(), key: vec![7; 100].try_into().unwrap() };
    assert!(matches!(add(&open(&short)), Err(Error::Deposit)));
    let again = open(&Deposit::person(&c.alice, &c.camille_code));
    let why = enrol(&again).expect_err("this device is there already");
    assert!(matches!(why, Error::Unsigned(Unread::Line(Rejected::Taken))), "{why}");
}

#[test]
fn only_the_host_and_the_newcomer_read_a_deposit() {
    let c = Cast::new();
    let (relay, _) = started(&c);
    let deposit = Deposit::machine(&c.scout);
    // The host is the account of the newcomer: Alice, who administers the relay, is not told.
    let shown = Presentation::new(&"compte-2".try_into().unwrap(), &deposit).unwrap();
    let request = shown.send(&Way::new(&relay, &c.scout.id), &c.scout.id).unwrap();
    assert!(Opened::read(&Way::new(&relay, &c.camille.id), &c.camille.id, &request).is_ok());
    let why = Opened::read(&Way::new(&relay, &c.alice.id), &c.alice.id, &request);
    let unknown =
        |why: &Client| matches!(why, Client::Refused(r) if r.error_code == Refused::UnknownLog);
    assert!(matches!(&why, Err(Error::Relay(why)) if unknown(why)), "{why:?}");
}

#[test]
fn a_line_that_came_too_late_is_told() {
    let c = Cast::new();
    let (relay, ledger) = started(&c);
    let alice = Way::new(&relay, &c.alice.id);
    // Both are signed before either is sent.
    let (one, other) = (alices(&c, &ledger), alices(&c, &ledger));
    post(&alice, &c.alice.id, &ledger, &one).unwrap();
    for _ in 0..2 {
        let late = post(&alice, &c.alice.id, &ledger, &other);
        let taken = Error::Worthless(Unread::Line(Rejected::Taken)).to_string();
        assert_eq!(late.expect_err("this device is there already").to_string(), taken);
    }
    // The one that counted still does, and is not sent again.
    let cut = Cut { before: Cell::new(Some(0)), taken: false };
    let mute = Way { cut: Some(&cut), ..Way::new(&relay, &c.alice.id) };
    post(&mute, &c.alice.id, &ledger, &one).unwrap();
}

#[test]
fn a_relay_that_holds_the_line_twice_changes_nothing() {
    let c = Cast::new();
    let (relay, ledger) = started(&c);
    let twice = |_: &str, page: &mut Page| {
        if page.last.get() == 2 && !page.entries.is_empty() {
            let Some(Slot::Entry(mut entry)) = page.entries.last().cloned() else { panic!() };
            entry.number = at(3);
            page.entries.push(Slot::Entry(entry));
        }
        if page.last.get() == 2 {
            page.last = 3u8.into();
        }
    };
    let line = alices(&c, &ledger);
    let after = post(&Way::twisted(&relay, &c.alice.id, &twice), &c.alice.id, &ledger, &line);
    assert_eq!(after.unwrap().position().number.get(), 3);
}

#[test]
fn the_token_is_the_one_of_this_device() {
    let c = Cast::new();
    let (relay, ledger) = started(&c);
    let other = Way::new(&relay, &c.builder.id);
    let me = &c.alice.id;
    let deposit = Deposit::machine(&c.builder);
    let shown = Presentation::new(&"compte-1".try_into().unwrap(), &deposit).unwrap();
    let request = shown.send(&other, &c.builder.id).unwrap();
    for why in [
        post(&other, me, &ledger, &alices(&c, &ledger)).err(),
        follow(&other, me, &ledger).err(),
        shown.send(&other, me).err(),
        Opened::read(&other, me, &request).err(),
        close(&other, me, &request.log).err(),
    ] {
        assert!(matches!(why, Some(Error::Relay(Client::WrongDevice))), "{why:?}");
    }
    assert_eq!(entries(&relay, me, ledger.log()).len(), 1, "nothing was sent");
}

#[test]
fn a_relay_that_lies_is_told_from_one_that_is_away() {
    let c = Cast::new();
    let (relay, ledger) = started(&c);
    let me = &c.alice.id;
    let nothing = |_: &str, page: &mut Page| {
        *page = Page { entries: vec![], last: 0u8.into() };
    };
    let read = |twist, known: &Ledger| follow(&Way::twisted(&relay, me, twist), me, known);
    assert!(matches!(read(&nothing, &ledger), Err(Error::Less)));
    // It says that it took the line, and shows nothing.
    let empty = Ledger::new(c.fingerprint(), ledger.log().clone());
    let line = empty.start(&AwsLc, me, &c.organisation, vec![]).unwrap();
    let hidden = post(&Way::twisted(&relay, me, &nothing), me, &empty, &line);
    assert!(matches!(hidden, Err(Error::Hidden)));

    let emptied = |_: &str, page: &mut Page| {
        page.entries.iter_mut().for_each(|slot| *slot = Slot::Emptied(slot.number()));
    };
    assert!(matches!(read(&emptied, &ledger), Err(Error::Emptied)));

    // One false time, once: nobody else would have that directory.
    let asked = Cell::new(0);
    let shift = |page: &mut Page, by: u64| {
        for slot in &mut page.entries {
            let Slot::Entry(entry) = slot else { panic!() };
            entry.time = (entry.time.get() + by).try_into().unwrap();
        }
    };
    let once = |_: &str, page: &mut Page| {
        shift(page, u64::from(asked.replace(asked.get() + 1) == 0));
    };
    let honest = follow(&Way::new(&relay, me), me, &ledger).unwrap();
    assert_eq!(read(&once, &ledger).unwrap().position(), honest.position());
    let always = |_: &str, page: &mut Page| shift(page, asked.replace(asked.get() + 1));
    assert!(matches!(read(&always, &ledger), Err(Error::Unsteady)));
    // The same false time each time: it is not the directory of before.
    let another = |_: &str, page: &mut Page| shift(page, 60);
    assert!(matches!(read(&another, &ledger), Err(Error::Another)));
    assert!(read(&another, &empty).is_ok(), "a new device cannot tell");
}
