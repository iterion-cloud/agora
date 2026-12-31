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
    directory::{Level, Owner, Rejected, Target},
    ids::{AgentId, DeviceId, Digest, LogId, Number, Payload, PersonId},
    relay::{
        Append, Audience, Code as Refused, CreateLog, Entry, Kind, Limits, Log, Logs, Page,
        Refusal, Relay, Slot,
    },
};
use agora_core::{
    directory::{By, Error as Unread, Ledger},
    ids,
    keys::{Code, Machine, Organisation, Pair, PersonDevice},
};
use agora_setup::{
    deposit::{Deposit, Entered, Opened, Presentation, close},
    enrol::{Error, Mark, follow, post},
    lines::{Invitation, Request},
    relay::connect,
};
use common::{at, code, machine, person};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, collections::BTreeSet};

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
    /// It changes no access list.
    no_access: bool,
}

impl<'a> Way<'a> {
    fn new(relay: &'a Reference, device: &'a DeviceId) -> Self {
        Self { relay, device, cut: None, twist: None, no_access: false }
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
        if self.no_access && method == "PUT" {
            return Ok((409, br#"{"error_code":"log_closed","error":"closed"}"#.to_vec()));
        }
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

/// The line that Alice, or Camille, sends.
fn invitation(c: &Cast, directory: &LogId, account: &str, person: &PersonId) -> Invitation {
    Invitation {
        relay: "https://relais.example.org".to_owned().try_into().unwrap(),
        organisation: c.fingerprint(),
        directory: directory.clone(),
        account: account.try_into().unwrap(),
        person: person.clone(),
    }
}

fn entered(owner: Owner) -> Entered {
    Entered { owner, code_replaced: false }
}

/// The whole story from its first step. Each step looks at the notebook first.
fn story(c: &Cast, relay: &Reference, cut: &Cut, book: &mut Notebook) -> Result<(), Error> {
    let way = |device| Way { cut: Some(cut), ..Way::new(relay, device) };
    let alice = way(&c.alice.id);
    let info: Relay = connect(&alice, &c.alice.id)?;
    let by = &c.alice.id;
    let new = Mark::new(c.fingerprint(), info.directory.clone());
    let (ledger, mark) = follow(&alice, by, &new)?;

    let line = noted(&mut book.start, || {
        ledger.start(&AwsLc, by, &c.organisation, vec![]).map_err(Error::Unsigned)
    })?;
    let (ledger, mark) = post(&alice, by, &mark, &line)?;
    let line = noted(&mut book.alice, || {
        let (id, code) = (&c.alice_id, &c.alice_code);
        ledger.enrol(&AwsLc, by, &c.organisation, id, &c.alice, code).map_err(Error::Unsigned)
    })?;
    let (ledger, mark) = post(&alice, by, &mark, &line)?;
    let line = noted(&mut book.builder, || {
        let (id, agent) = (&c.alice_id, &c.builder_id);
        ledger.add_machine(&AwsLc, by, &c.alice, id, agent, &c.builder).map_err(Error::Unsigned)
    })?;
    let (ledger, mark) = post(&alice, by, &mark, &line)?;

    // Camille gets one line, and answers another one.
    let sent = invitation(c, &info.directory, "compte-1", &c.alice_id);
    let invited = Invitation::read(&sent.write()).unwrap();
    let camille = way(&c.camille.id);
    let shown = noted(&mut book.presented, || {
        Presentation::new(&invited, &Deposit::person(&c.camille, &c.camille_code))
    })
    .unwrap();
    let request = shown.send(&camille, &c.camille.id)?;
    let opened = Opened::read(&alice, by, &Request::read(&request.write()).unwrap())?;
    // They call each other.
    assert_eq!(opened.call_code(&sent, &ledger)?, shown.call_code());
    let line =
        noted(&mut book.camille, || opened.enrol(&ledger, by, &c.organisation, &c.camille_id))?;
    post(&alice, by, &mark, &line)?;

    // Her screen goes on by itself.
    let new = Mark::new(invited.organisation, invited.directory);
    let (ledger, mark) = follow(&camille, &c.camille.id, &new)?;
    assert_eq!(shown.entered(&ledger)?, Some(entered(Owner::Person(c.camille_id.clone()))));
    close(&camille, &c.camille.id, &request.log)?;

    // Her agent runs on a server of the same account.
    let sent = invitation(c, &info.directory, "compte-2", &c.camille_id);
    let scout = way(&c.scout.id);
    let shown =
        noted(&mut book.scout_presented, || Presentation::new(&sent, &Deposit::machine(&c.scout)))
            .unwrap();
    let request = shown.send(&scout, &c.scout.id)?;
    let opened = Opened::read(&camille, &c.camille.id, &request)?;
    let line = noted(&mut book.scout, || {
        opened.add_machine(&ledger, &c.camille, &c.camille_id, &c.scout_id)
    })?;
    post(&camille, &c.camille.id, &mark, &line)?;
    let (ledger, _) = follow(&scout, &c.scout.id, &new)?;
    let owner = Owner::Agent(c.scout_id.clone(), c.camille_id.clone());
    assert_eq!(shown.entered(&ledger)?, Some(entered(owner)));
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
fn started(c: &Cast) -> (Reference, Ledger, Mark) {
    let relay = c.relay();
    let alice = Way::new(&relay, &c.alice.id);
    let directory = connect(&alice, &c.alice.id).unwrap().directory;
    let empty = Ledger::new(c.fingerprint(), directory.clone());
    let line = empty.start(&AwsLc, &c.alice.id, &c.organisation, vec![]).unwrap();
    let mark = Mark::new(c.fingerprint(), directory);
    let (ledger, mark) = post(&alice, &c.alice.id, &mark, &line).unwrap();
    (relay, ledger, mark)
}

fn alices(c: &Cast, ledger: &Ledger) -> Append {
    let (by, id) = (&c.alice.id, &c.alice_id);
    ledger.enrol(&AwsLc, by, &c.organisation, id, &c.alice, &c.alice_code).unwrap()
}

/// The deposit of Camille, with each part once from someone else: key, authority, level, recovery.
fn forgeries(c: &Cast) -> [Deposit; 4] {
    let honest = Deposit::person(&c.camille, &c.camille_code);
    let Deposit::Person { device, level, key, authority, recovery } = honest else { panic!() };
    let stranger = Deposit::person(&person(Level::Separate), &code());
    let Deposit::Person { key: other, .. } = stranger else { panic!() };
    let others = c.alice_code.0.key.fingerprint();
    [
        (other.clone(), authority.clone(), level, recovery),
        (key.clone(), other, level, recovery),
        (key.clone(), authority.clone(), Level::Shared, recovery),
        (key, authority, level, others),
    ]
    .map(|(key, authority, level, recovery)| {
        let device = device.clone();
        Deposit::Person { device, level, key, authority, recovery }
    })
}

#[test]
fn a_key_that_the_relay_changes_changes_the_call_code() {
    let c = Cast::new();
    let (relay, ledger, _) = started(&c);
    let by = &c.alice.id;
    let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
    let deposit = Deposit::person(&c.camille, &c.camille_code);
    let camille = Way::new(&relay, &c.camille.id);
    let shown = Presentation::new(&sent, &deposit).unwrap();
    let request = shown.send(&camille, &c.camille.id).unwrap();
    let hers = shown.call_code();
    let honest = Opened::read(&Way::new(&relay, by), by, &request).unwrap();
    let read = honest.call_code(&sent, &ledger).unwrap();
    assert_eq!((honest.deposit(), read), (&deposit, hers.clone()));
    // An invitation that came back from elsewhere does not pass for the one that was sent.
    let other = Invitation { organisation: c.alice.key.key.fingerprint(), ..sent.clone() };
    assert!(matches!(honest.call_code(&other, &ledger), Err(Error::OtherInvitation)));

    for forged in forgeries(&c) {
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
        let line = Presentation::new(&sent, &forged).unwrap().send(&camille, &c.camille.id);
        let line = Request { log: request.log.clone(), ..line.unwrap() };
        let opened = Opened::read(&alice, by, &line).unwrap();
        assert_eq!(opened.deposit(), &forged);
        assert_ne!(opened.call_code(&sent, &ledger).unwrap(), hers);
    }
}

#[test]
fn an_invitation_that_someone_changes_changes_the_call_code() {
    let c = Cast::new();
    let sent = invitation(&c, &ids::log(&AwsLc).unwrap(), "compte-1", &c.alice_id);
    let code = |read: &Invitation| {
        Presentation::new(read, &Deposit::machine(&c.scout)).unwrap().call_code()
    };
    let changed = |how: fn(&Cast, &mut Invitation)| {
        let mut line = sent.clone();
        how(&c, &mut line);
        assert_ne!(line, sent);
        code(&line)
    };
    let hers = code(&sent);
    let relay = |_: &Cast, i: &mut Invitation| {
        i.relay = "https://relais.example.net".to_owned().try_into().unwrap();
    };
    assert_ne!(changed(relay), hers, "relay");
    let organisation = |c: &Cast, i: &mut Invitation| {
        i.organisation = c.alice.key.key.fingerprint();
    };
    assert_ne!(changed(organisation), hers, "organisation");
    let directory = |_: &Cast, i: &mut Invitation| i.directory = ids::log(&AwsLc).unwrap();
    assert_ne!(changed(directory), hers, "directory");
    let account = |_: &Cast, i: &mut Invitation| i.account = "compte-3".try_into().unwrap();
    assert_ne!(changed(account), hers, "account");
    let person = |c: &Cast, i: &mut Invitation| i.person = c.camille_id.clone();
    assert_ne!(changed(person), hers, "person");
}

#[test]
fn a_call_code_is_eight_groups_of_four_signs() {
    let deposit = Deposit::Machine {
        device: "0123456789abcdef0123456789abcdef".try_into().unwrap(),
        key: vec![7; 2592].try_into().unwrap(),
    };
    let invitation = Invitation {
        relay: "https://relais.example.org/agora".to_owned().try_into().unwrap(),
        organisation: "5a".repeat(48).try_into().unwrap(),
        directory: "fedcba9876543210fedcba9876543210".try_into().unwrap(),
        account: "compte-1".try_into().unwrap(),
        person: "00112233445566778899aabbccddeeff".try_into().unwrap(),
    };
    let shown = Presentation::new(&invitation, &deposit).unwrap();
    // Written by another program.
    assert_eq!(shown.call_code(), "KXCD-BW7G-HD0B-THT6-WC1F-MEJK-NDTH-2H8H");
}

#[test]
fn only_the_line_that_was_asked_for_lets_a_person_in() {
    let c = Cast::new();
    let by = &c.alice.id;
    let deposit = Deposit::person(&c.camille, &c.camille_code);
    // The organisation signs one part that is not hers.
    for (what, forged) in ["key", "authority", "level", "recovery"].iter().zip(forgeries(&c)) {
        let (relay, ledger, mark) = started(&c);
        let (alice, camille) = (Way::new(&relay, by), Way::new(&relay, &c.camille.id));
        let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
        let shown = Presentation::new(&sent, &deposit).unwrap();
        assert_eq!(shown.entered(&ledger).unwrap(), None, "not there yet");
        let request = Presentation::new(&sent, &forged).unwrap().send(&camille, &c.camille.id);
        let opened = Opened::read(&alice, by, &request.unwrap()).unwrap();
        let line = opened.enrol(&ledger, by, &c.organisation, &c.camille_id).unwrap();
        let (ledger, _) = post(&alice, by, &mark, &line).unwrap();
        let seen = shown.entered(&ledger);
        assert!(matches!(seen, Err(Error::Misnamed)), "{what}: {seen:?}");
    }

    // It is one more device of someone who was there, and who takes her recovery code: then, or from
    // their first line on.
    let theirs = code();
    for (first, then) in [(&theirs, Some(&c.camille_code)), (&c.camille_code, None)] {
        let (relay, ledger, mark) = started(&c);
        let alice = Way::new(&relay, by);
        let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
        let shown = Presentation::new(&sent, &deposit).unwrap();
        let (member, id) = (person(Level::Separate), ids::person(&AwsLc).unwrap());
        let line = ledger.enrol(&AwsLc, by, &c.organisation, &id, &member, first).unwrap();
        let (ledger, mark) = post(&alice, by, &mark, &line).unwrap();
        let line = ledger.add_device(&AwsLc, by, &member, &id, &c.camille, then).unwrap();
        let (ledger, _) = post(&alice, by, &mark, &line).unwrap();
        let seen = shown.entered(&ledger);
        assert!(matches!(seen, Err(Error::Misnamed)), "{seen:?}");
    }
}

#[test]
fn a_machine_belongs_to_the_person_who_invites_it() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
    let (alice, by) = (Way::new(&relay, &c.alice.id), &c.alice.id);
    let (ledger, mark) = post(&alice, by, &mark, &alices(&c, &ledger)).unwrap();
    let (owner, agent) = (&c.alice_id, &c.scout_id);
    let line = ledger.add_machine(&AwsLc, by, &c.alice, owner, agent, &c.scout).unwrap();
    let (ledger, _) = post(&alice, by, &mark, &line).unwrap();
    let seen = |account, person| {
        let sent = invitation(&c, ledger.log(), account, person);
        Presentation::new(&sent, &Deposit::machine(&c.scout)).unwrap().entered(&ledger)
    };
    let hers = seen("compte-2", &c.camille_id);
    assert!(matches!(hers, Err(Error::Misnamed)), "{hers:?}");
    let agent = Owner::Agent(agent.clone(), owner.clone());
    assert_eq!(seen("compte-1", owner).unwrap(), Some(entered(agent)));

    let sent = invitation(&c, ledger.log(), "compte-1", owner);
    // Under another key, it is not the machine that asked.
    let other = Machine { id: c.scout.id.clone(), key: Pair::generate(&AwsLc).unwrap() };
    let shown = Presentation::new(&sent, &Deposit::machine(&other)).unwrap();
    assert!(matches!(shown.entered(&ledger), Err(Error::Misnamed)));
    // A person whose device a member takes for the machine of an agent.
    let taken = PersonDevice { key: c.scout.key.clone(), ..person(Level::Separate) };
    let taken = PersonDevice { id: c.scout.id.clone(), ..taken };
    let shown = Presentation::new(&sent, &Deposit::person(&taken, &c.camille_code)).unwrap();
    assert!(matches!(shown.entered(&ledger), Err(Error::Misnamed)));
}

#[test]
fn a_device_that_is_out_again_is_told() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
    let (alice, by) = (Way::new(&relay, &c.alice.id), &c.alice.id);
    let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
    let shown = Presentation::new(&sent, &Deposit::person(&c.camille, &c.camille_code)).unwrap();
    let machine = Presentation::new(&sent, &Deposit::machine(&c.scout)).unwrap();
    let (id, code) = (&c.camille_id, &c.camille_code);
    let line = ledger.enrol(&AwsLc, by, &c.organisation, id, &c.camille, code).unwrap();
    let (ledger, mark) = post(&alice, by, &mark, &line).unwrap();
    // Camille takes the machine of Alice for hers.
    let line = ledger.add_machine(&AwsLc, by, &c.camille, id, &c.scout_id, &c.scout).unwrap();
    let (ledger, mark) = post(&alice, by, &mark, &line).unwrap();
    let target = Target::Person(id.clone());
    let line = ledger.revoke(&AwsLc, by, By::Organisation(&c.organisation), target).unwrap();
    let (ledger, _) = post(&alice, by, &mark, &line).unwrap();
    assert!(matches!(shown.entered(&ledger), Err(Error::Revoked)));
    assert!(matches!(machine.entered(&ledger), Err(Error::Misnamed)), "revoked, and taken before");
}

#[test]
fn a_recovery_code_that_was_replaced_accuses_nobody() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
    let (alice, by) = (Way::new(&relay, &c.alice.id), &c.alice.id);
    let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
    let shown = Presentation::new(&sent, &Deposit::person(&c.camille, &c.camille_code)).unwrap();
    let (id, old) = (&c.camille_id, &c.camille_code);
    let line = ledger.enrol(&AwsLc, by, &c.organisation, id, &c.camille, old).unwrap();
    let (ledger, mark) = post(&alice, by, &mark, &line).unwrap();
    // She takes her sheet for another device before this one has looked.
    let line = ledger.recover(&AwsLc, by, id, &person(Level::Shared), old, &code()).unwrap();
    let (ledger, _) = post(&alice, by, &mark, &line).unwrap();
    let hers = Entered { owner: Owner::Person(id.clone()), code_replaced: true };
    assert_eq!(shown.entered(&ledger).unwrap(), Some(hers));
}

#[test]
fn a_deposit_is_taken_for_what_it_is() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
    let by = &c.alice.id;
    let alice = Way::new(&relay, by);
    let (ledger, _) = post(&alice, by, &mark, &alices(&c, &ledger)).unwrap();
    let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
    let open = |deposit: &Deposit, device: &DeviceId| {
        let shown = Presentation::new(&sent, deposit).unwrap();
        let request = shown.send(&Way::new(&relay, device), device).unwrap();
        Opened::read(&alice, by, &request).unwrap()
    };
    let enrol = |opened: &Opened| opened.enrol(&ledger, by, &c.organisation, &c.camille_id);
    let add = |opened: &Opened| opened.add_machine(&ledger, &c.alice, &c.alice_id, &c.builder_id);
    let machine = open(&Deposit::machine(&c.builder), &c.builder.id);
    assert!(matches!(enrol(&machine), Err(Error::Machine)));
    assert!(add(&machine).is_ok());
    let person = open(&Deposit::person(&c.camille, &c.camille_code), &c.camille.id);
    assert!(matches!(add(&person), Err(Error::Person)));
    assert!(enrol(&person).is_ok());
    let sheet = Organisation(Pair::generate(&AwsLc).unwrap());
    let why = person.enrol(&ledger, by, &sheet, &c.camille_id);
    assert!(matches!(why, Err(Error::OtherPaper)), "{why:?}");
    // A key that is not one, and a device that is there already.
    let short =
        Deposit::Machine { device: c.builder.id.clone(), key: vec![7; 100].try_into().unwrap() };
    assert!(matches!(add(&open(&short, &c.builder.id)), Err(Error::Deposit)));
    let again = open(&Deposit::person(&c.alice, &c.camille_code), by);
    let why = enrol(&again).expect_err("this device is there already");
    assert!(matches!(why, Error::Unsigned(Unread::Line(Rejected::Taken))), "{why}");
    // The keys of a device do not leave from another one.
    let shown = Presentation::new(&sent, &Deposit::machine(&c.builder)).unwrap();
    let why = shown.send(&Way::new(&relay, &c.scout.id), &c.scout.id);
    assert!(matches!(why, Err(Error::OtherDevice)), "{why:?}");
}

#[test]
fn only_the_host_and_the_newcomer_read_a_deposit() {
    let c = Cast::new();
    let (relay, ledger, _) = started(&c);
    // The host is the account of the newcomer: Alice, who administers the relay, is not told.
    let sent = invitation(&c, ledger.log(), "compte-2", &c.camille_id);
    let shown = Presentation::new(&sent, &Deposit::machine(&c.scout)).unwrap();
    let request = shown.send(&Way::new(&relay, &c.scout.id), &c.scout.id).unwrap();
    assert!(Opened::read(&Way::new(&relay, &c.camille.id), &c.camille.id, &request).is_ok());
    let why = Opened::read(&Way::new(&relay, &c.alice.id), &c.alice.id, &request);
    let unknown =
        |why: &Client| matches!(why, Client::Refused(r) if r.error_code == Refused::UnknownLog);
    assert!(matches!(&why, Err(Error::Relay(why)) if unknown(why)), "{why:?}");
}

#[test]
fn a_deposit_is_found_or_given_up_soon() {
    let c = Cast::new();
    let (relay, ledger, _) = started(&c);
    let by = &c.alice.id;
    let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
    let deposit = Deposit::person(&c.camille, &c.camille_code);
    let shown = Presentation::new(&sent, &deposit).unwrap();
    let request = shown.send(&Way::new(&relay, &c.camille.id), &c.camille.id).unwrap();
    let asked = Cell::new(0);
    // One more entry on each page, for ever.
    let endless = |path: &str, page: &mut Page| {
        assert!(asked.replace(asked.get() + 1) < 200, "it reads for ever");
        let after: u64 = path.split_once("after=").unwrap().1.parse().unwrap();
        if after > 0 {
            let mut entry = entries(&relay, by, &request.log).remove(0);
            entry.number = at(after + 1);
            entry.payload = vec![b'{'].try_into().unwrap();
            page.entries = vec![Slot::Entry(entry)];
        }
        page.last = (after + 2).try_into().unwrap();
    };
    let alice = Way::twisted(&relay, by, &endless);
    assert_eq!(Opened::read(&alice, by, &request).unwrap().deposit(), &deposit);
    assert_eq!(asked.get(), 2, "one page, twice");
    let other = Request { deposit: c.fingerprint(), ..request.clone() };
    assert!(matches!(Opened::read(&alice, by, &other), Err(Error::Swapped)));
    let why = Opened::read(&Way::twisted(&relay, by, &nothing), by, &request).unwrap_err();
    assert!(matches!(why, Error::Empty) && why.may_pass(), "{why}");
}

fn nothing(_: &str, page: &mut Page) {
    *page = Page { entries: vec![], last: 0u8.into() };
}

#[test]
fn a_deposit_that_is_closed_is_not_shared_again() {
    let c = Cast::new();
    let (relay, ledger, _) = started(&c);
    let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
    let deposit = Deposit::person(&c.camille, &c.camille_code);
    let shown = Presentation::new(&sent, &deposit).unwrap();
    let camille = Way::new(&relay, &c.camille.id);
    let request = shown.send(&camille, &c.camille.id).unwrap();
    close(&camille, &c.camille.id, &request.log).unwrap();
    // This relay changes nothing on a log that is closed.
    let camille = Way { no_access: true, ..camille };
    assert_eq!(shown.send(&camille, &c.camille.id).unwrap(), request);
}

#[test]
fn the_keys_are_there_before_the_host_may_read_them() {
    let c = Cast::new();
    let (relay, ledger, _) = started(&c);
    let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
    let shown = Presentation::new(&sent, &Deposit::person(&c.camille, &c.camille_code)).unwrap();
    let camille = Way { no_access: true, ..Way::new(&relay, &c.camille.id) };
    assert!(matches!(shown.send(&camille, &c.camille.id), Err(Error::Relay(Client::Refused(_)))));
    let logs = camille.request("GET", "/v0/logs", None).unwrap().1;
    let logs = serde_json::from_slice::<Logs>(&logs).unwrap().logs;
    assert_eq!(logs.iter().map(|log| log.last.get()).collect::<Vec<_>>(), [1]);
}

/// The keys of a device are public: whoever takes it does so with the same ones.
#[test]
fn a_device_that_is_taken_says_whose_it_is() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
    let (me, id) = (&c.alice.id, &c.alice_id);
    let alice = Way::new(&relay, me);
    let (ledger, mark) = post(&alice, me, &mark, &alices(&c, &ledger)).unwrap();
    let (her, code) = (&c.camille_id, &c.camille_code);
    let line = ledger.enrol(&AwsLc, me, &c.organisation, her, &c.camille, code).unwrap();
    let (ledger, mark) = post(&alice, me, &mark, &line).unwrap();
    let sent = invitation(&c, ledger.log(), "compte-1", id);
    let open = |machine: &Machine| {
        let shown = Presentation::new(&sent, &Deposit::machine(machine)).unwrap();
        let request = shown.send(&Way::new(&relay, &machine.id), &machine.id).unwrap();
        Opened::read(&alice, me, &request).unwrap()
    };
    let (builder, scout) = (open(&c.builder), open(&c.scout));
    let add = |machine: &Opened, agent| machine.add_machine(&ledger, &c.alice, id, agent).unwrap();
    // Alice signs twice for one machine, and Camille takes the other one first.
    let lines = [add(&builder, &c.builder_id), add(&builder, &c.builder_id)];
    let late = add(&scout, &c.scout_id);
    let agent = ids::agent(&AwsLc).unwrap();
    let hers = ledger.add_machine(&AwsLc, me, &c.camille, her, &agent, &c.scout).unwrap();
    let (_, mark) = post(&alice, me, &mark, &lines[0]).unwrap();
    let (_, mark) = post(&alice, me, &mark, &hers).unwrap();
    for line in [&lines[1], &late] {
        let why = post(&alice, me, &mark, line).unwrap_err();
        assert!(matches!(why, Error::Worthless(Unread::Line(Rejected::Taken))), "{why}");
    }
    let (ledger, _) = follow(&alice, me, &mark).unwrap();
    let mine = Owner::Agent(c.builder_id.clone(), id.clone());
    assert_eq!(builder.entered(&ledger, id).unwrap(), Some(entered(mine)));
    assert!(matches!(scout.entered(&ledger, id), Err(Error::Misnamed)));

    let of = |person| ledger.devices(person).map(|(id, _)| id.clone()).collect::<BTreeSet<_>>();
    assert_eq!(of(id), [me.clone(), c.builder.id.clone()].into());
    assert_eq!(of(her), [c.camille.id.clone(), c.scout.id.clone()].into());
}

#[test]
fn a_line_that_came_too_late_is_told() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
    let alice = Way::new(&relay, &c.alice.id);
    // Both are signed before either is sent.
    let (one, other) = (alices(&c, &ledger), alices(&c, &ledger));
    post(&alice, &c.alice.id, &mark, &one).unwrap();
    for _ in 0..2 {
        let late = post(&alice, &c.alice.id, &mark, &other);
        let taken = Error::Worthless(Unread::Line(Rejected::Taken)).to_string();
        assert_eq!(late.expect_err("this device is there already").to_string(), taken);
    }
    // The one that counted still does, and is not sent again.
    let cut = Cut { before: Cell::new(Some(0)), taken: false };
    let mute = Way { cut: Some(&cut), ..Way::new(&relay, &c.alice.id) };
    post(&mute, &c.alice.id, &mark, &one).unwrap();
}

#[test]
fn a_relay_that_holds_the_line_twice_changes_nothing() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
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
    let after = post(&Way::twisted(&relay, &c.alice.id, &twice), &c.alice.id, &mark, &line);
    assert_eq!(after.unwrap().0.position().number.get(), 3);
}

#[test]
fn the_token_is_the_one_of_this_device() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
    let other = Way::new(&relay, &c.builder.id);
    let me = &c.alice.id;
    let sent = invitation(&c, ledger.log(), "compte-1", &c.alice_id);
    let shown = Presentation::new(&sent, &Deposit::machine(&c.builder)).unwrap();
    let request = shown.send(&other, &c.builder.id).unwrap();
    let mine = Presentation::new(&sent, &Deposit::person(&c.alice, &c.alice_code)).unwrap();
    for why in [
        post(&other, me, &mark, &alices(&c, &ledger)).err(),
        follow(&other, me, &mark).err(),
        mine.send(&other, me).err(),
        Opened::read(&other, me, &request).err(),
        close(&other, me, &request.log).err(),
    ] {
        assert!(matches!(why, Some(Error::Relay(Client::WrongDevice))), "{why:?}");
    }
    assert_eq!(entries(&relay, me, ledger.log()).len(), 1, "nothing was sent");
}

#[test]
fn a_log_that_is_not_the_directory_is_refused() {
    let c = Cast::new();
    let (relay, _, _) = started(&c);
    let me = &c.alice.id;
    let alice = Way::new(&relay, me);
    // A log that anyone can make, fill, and name in an invitation.
    let request = ids::request(&AwsLc).unwrap();
    let new = CreateLog { request, audience: Audience::Organisation };
    let new = serde_json::to_vec(&new).unwrap();
    let made = alice.request("POST", "/v0/logs", Some(&new)).unwrap().1;
    let log = serde_json::from_slice::<Log>(&made).unwrap().log;
    let empty = Ledger::new(c.fingerprint(), log.clone());
    let line = empty.start(&AwsLc, me, &c.organisation, vec![]).unwrap();
    let mark = Mark::new(c.fingerprint(), log.clone());
    assert!(matches!(follow(&alice, me, &mark), Err(Error::Moved)));
    assert!(matches!(post(&alice, me, &mark, &line), Err(Error::Moved)));
    assert_eq!(entries(&relay, me, &log).len(), 0, "nothing was sent");
}

/// The relay lost all it had. Alice posts the lines of before again, and the checkpoint is not
/// signed yet.
#[test]
fn nothing_comes_between_the_lines_of_a_restore() {
    let c = Cast::new();
    let (old, ledger, mark) = started(&c);
    let (by, id, me) = (&c.alice, &c.alice_id, &c.alice.id);
    // Both were kept on the disk, and only the second one was sent.
    let late = alices(&c, &ledger);
    let (person, code) = (&c.camille_id, &c.camille_code);
    let line = ledger.enrol(&AwsLc, me, &c.organisation, person, &c.camille, code).unwrap();
    let (before, mark) = post(&Way::new(&old, me), me, &mark, &line).unwrap();

    let relay = c.relay();
    let alice = Way::new(&relay, me);
    assert!(matches!(follow(&alice, me, &mark), Err(Error::Moved)));
    let directory = connect(&alice, me).unwrap().directory;
    let empty = Ledger::new(c.fingerprint(), directory.clone());
    let start = empty.start(&AwsLc, me, &c.organisation, vec![me.clone()]).unwrap();
    let mark = Mark::new(c.fingerprint(), directory);
    // Before she has begun, a line of before waits too.
    let why = post(&alice, me, &mark, &late).unwrap_err();
    assert!(matches!(why, Error::Unsettled), "{why}");
    let (ledger, mark) = post(&alice, me, &mark, &start).unwrap();
    // Its signature still holds, and it would count here. Nobody knows yet whether it is one of
    // those to post again.
    let why = post(&alice, me, &mark, &late).unwrap_err();
    assert!(matches!(why, Error::Unsettled) && why.may_pass(), "{why}");
    assert_eq!(entries(&relay, me, ledger.log()).len(), 1, "nothing was sent");

    let again = ledger.again(&AwsLc, &before.earlier()[0]).unwrap();
    let (ledger, mark) = post(&alice, me, &mark, &again).unwrap();
    // It is there under another request: it counts, and is not sent.
    let (_, mark) = post(&alice, me, &mark, &line).unwrap();
    assert_eq!(entries(&relay, me, ledger.log()).len(), 2);

    let sent = invitation(&c, ledger.log(), "compte-1", id);
    let open = |deposit: &Deposit, device: &DeviceId| {
        let shown = Presentation::new(&sent, deposit).unwrap();
        let request = shown.send(&Way::new(&relay, device), device).unwrap();
        Opened::read(&alice, me, &request).unwrap()
    };
    let first = open(&Deposit::person(&c.alice, &c.alice_code), me);
    let builder = open(&Deposit::machine(&c.builder), &c.builder.id);
    let enrol = |ledger: &Ledger| first.enrol(ledger, me, &c.organisation, id);
    let add = |ledger: &Ledger| builder.add_machine(ledger, by, id, &c.builder_id);
    let why = enrol(&empty);
    assert!(matches!(why, Err(Error::Unsettled)), "before the first line: {why:?}");
    assert!(matches!(enrol(&ledger), Err(Error::Unsettled)));
    assert!(matches!(add(&ledger), Err(Error::Unsettled)));
    // Nor does she sign anything else.
    let target = Target::Device(c.camille.id.clone());
    let line = ledger.revoke(&AwsLc, me, By::Organisation(&c.organisation), target);
    assert!(matches!(line, Err(Unread::Line(Rejected::Early))));
    // Camille is there, and cannot count on it yet.
    let shown = Presentation::new(&sent, &Deposit::person(&c.camille, code)).unwrap();
    assert!(matches!(shown.entered(&ledger), Err(Error::Unsettled)));
    // Nor is she told that someone took her device: the next restore may leave this line out.
    let other = Presentation::new(&sent, &Deposit::person(&c.camille, &c.alice_code)).unwrap();
    let why = other.entered(&ledger);
    assert!(matches!(why, Err(Error::Unsettled)), "{why:?}");

    let line = ledger.close(&AwsLc, me, &c.organisation).unwrap();
    let (ledger, mark) = post(&alice, me, &mark, &line).unwrap();
    assert!(shown.entered(&ledger).unwrap().is_some());
    assert!(matches!(other.entered(&ledger), Err(Error::Misnamed)));
    // The restore is over, and this line was not among those of before.
    let elsewhere = post(&alice, me, &mark, &late);
    assert!(matches!(elsewhere, Err(Error::Elsewhere)), "{elsewhere:?}");
    let old = Ledger::new(c.fingerprint(), before.log().clone());
    let old = old.start(&AwsLc, me, &c.organisation, vec![]).unwrap();
    let elsewhere = post(&alice, me, &mark, &old);
    assert!(matches!(elsewhere, Err(Error::Elsewhere)), "{elsewhere:?}");
    let (ledger, _) = post(&alice, me, &mark, &enrol(&ledger).unwrap()).unwrap();
    assert!(add(&ledger).is_ok());
}

/// A relay that lost all it had. Alice opens the directory again there, and posts these lines.
fn reopened(c: &Cast, lines: &[Payload]) -> (Reference, Ledger, Mark) {
    let (relay, me) = (c.relay(), &c.alice.id);
    let alice = Way::new(&relay, me);
    let log = connect(&alice, me).unwrap().directory;
    let empty = Ledger::new(c.fingerprint(), log.clone());
    let start = empty.start(&AwsLc, me, &c.organisation, vec![me.clone()]).unwrap();
    let now = post(&alice, me, &Mark::new(c.fingerprint(), log), &start).unwrap();
    let (ledger, mark) = again(&alice, me, now, lines);
    (relay, ledger, mark)
}

/// Posts lines of an earlier directory, as they were.
fn again(
    way: &Way,
    me: &DeviceId,
    (mut ledger, mut mark): (Ledger, Mark),
    lines: &[Payload],
) -> (Ledger, Mark) {
    for line in lines {
        let line = ledger.again(&AwsLc, line).unwrap();
        (ledger, mark) = post(way, me, &mark, &line).unwrap();
    }
    (ledger, mark)
}

/// The checkpoint that ends a restore.
fn closed(c: &Cast, relay: &Reference, ledger: &Ledger, mark: &Mark) -> (Ledger, Mark) {
    let me = &c.alice.id;
    let close = ledger.close(&AwsLc, me, &c.organisation).unwrap();
    post(&Way::new(relay, me), me, mark, &close).unwrap()
}

/// Alice and Camille are in, and Camille came last.
fn both(c: &Cast) -> (Reference, Ledger, Mark) {
    let (relay, ledger, mark) = started(c);
    let me = &c.alice.id;
    let alice = Way::new(&relay, me);
    let (ledger, mark) = post(&alice, me, &mark, &alices(c, &ledger)).unwrap();
    let (id, code) = (&c.camille_id, &c.camille_code);
    let line = ledger.enrol(&AwsLc, me, &c.organisation, id, &c.camille, code).unwrap();
    let (ledger, mark) = post(&alice, me, &mark, &line).unwrap();
    (relay, ledger, mark)
}

/// A wrong line counted: that log is over, and the relay is restored once more.
#[test]
fn a_restore_that_failed_leaves_nothing_in_the_mark() {
    let c = Cast::new();
    let (_, before, known) = both(&c);
    let (me, her) = (&c.alice.id, &c.camille.id);
    let (id, agent) = (&c.alice_id, &c.builder_id);
    let never = before.add_machine(&AwsLc, me, &c.alice, id, agent, &c.builder).unwrap();
    let wrong = [before.earlier(), &[never.payload]].concat();
    let (relay, ledger, _) = reopened(&c, &wrong);
    let camille = Way::new(&relay, her);
    let moved = known.moved(ledger.log().clone());
    let (seen, looked) = follow(&camille, her, &moved).unwrap();
    assert!(!seen.settled() && seen.checkpoint().lines > known.read().lines);
    assert_eq!(looked.read(), known.read());
    assert_ne!(looked, moved, "it still tells how far she has read there");
    let line = ledger.again(&AwsLc, &before.earlier()[1]).unwrap();
    assert_eq!(post(&camille, her, &moved, &line).unwrap().1.read(), known.read());

    let (relay, ledger, mark) = reopened(&c, before.earlier());
    let (ledger, mark) = closed(&c, &relay, &ledger, &mark);
    let camille = Way::new(&relay, her);
    let (_, looked) = follow(&camille, her, &looked.moved(ledger.log().clone())).unwrap();
    let line = ledger.add_machine(&AwsLc, me, &c.alice, id, agent, &c.builder).unwrap();
    let (_, mark) = post(&Way::new(&relay, me), me, &mark, &line).unwrap();
    assert_eq!(follow(&camille, her, &looked).unwrap().1, mark);
}

/// Camille revoked a machine that was stolen, and nobody else had read that line.
#[test]
fn whoever_knows_a_line_that_a_restore_lost_posts_it_again() {
    let c = Cast::new();
    let (old, ledger, mark) = both(&c);
    let (me, her) = (&c.alice.id, &c.camille.id);
    let camille = Way::new(&old, her);
    let (id, agent) = (&c.camille_id, &c.scout_id);
    let line = ledger.add_machine(&AwsLc, her, &c.camille, id, agent, &c.scout).unwrap();
    let (ledger, mark) = post(&camille, her, &mark, &line).unwrap();
    let target = Target::Device(c.scout.id.clone());
    let line = ledger.revoke(&AwsLc, her, By::Device(&c.camille), target).unwrap();
    let (before, known) = post(&camille, her, &mark, &line).unwrap();
    let kept = before.earlier();

    let (relay, ledger, mark) = reopened(&c, &kept[..kept.len() - 1]);
    let camille = Way::new(&relay, her);
    let moved = known.moved(ledger.log().clone());
    assert!(matches!(follow(&camille, her, &moved), Err(Error::Less(_))), "before the checkpoint");
    let (ledger, mark) = closed(&c, &relay, &ledger, &mark);
    assert!(matches!(follow(&camille, her, &moved), Err(Error::Less(_))));
    let (id, agent) = (&c.alice_id, &c.builder_id);
    let line = ledger.add_machine(&AwsLc, me, &c.alice, id, agent, &c.builder).unwrap();
    post(&Way::new(&relay, me), me, &mark, &line).unwrap();
    assert!(matches!(follow(&camille, her, &moved), Err(Error::Another(_))));

    // She compares with a person, starts afresh, and posts what is missing.
    let fresh = Mark::new(c.fingerprint(), ledger.log().clone());
    let now = follow(&camille, her, &fresh).unwrap();
    let stolen =
        |ledger: &Ledger| ledger.key(&c.scout.id, at(ledger.position().number.get())).is_some();
    assert!(stolen(&now.0), "the machine counts again");
    let missing = kept.iter().filter(|line| !now.0.earlier().contains(line));
    let missing: Vec<_> = missing.cloned().collect();
    assert_eq!(missing.len(), 1);
    let (ledger, mark) = again(&camille, her, now, &missing);
    assert!(!stolen(&ledger));
    assert_eq!(follow(&camille, her, &mark).unwrap().1, mark);
}

#[test]
fn the_device_in_charge_of_a_restore_compares_with_its_old_mark() {
    let c = Cast::new();
    let (old, before, known) = both(&c);
    let me = &c.alice.id;
    let (relay, ledger, mark) = reopened(&c, &before.earlier()[..1]);
    let alice = Way::new(&relay, me);
    let moved = known.moved(ledger.log().clone());
    assert!(follow(&alice, me, &mark).is_ok(), "the new mark knows nothing of before");
    assert!(matches!(follow(&alice, me, &moved), Err(Error::Less(_))));
    let (ledger, mark) = again(&alice, me, (ledger, mark), &before.earlier()[1..]);
    assert!(!follow(&alice, me, &moved).unwrap().0.settled());
    let (ledger, mark) = closed(&c, &relay, &ledger, &mark);
    let (id, agent) = (&c.alice_id, &c.builder_id);
    let line = ledger.add_machine(&AwsLc, me, &c.alice, id, agent, &c.builder).unwrap();
    let (_, mark) = post(&alice, me, &mark, &line).unwrap();

    // The relay says that it was restored again, and shows the log of before.
    let alice = Way::new(&old, me);
    let shown = Mark::new(c.fingerprint(), before.log().clone());
    assert!(follow(&alice, me, &shown).unwrap().0.settled(), "open already: this is no restore");
    let moved = mark.moved(before.log().clone());
    assert!(matches!(follow(&alice, me, &moved), Err(Error::Less(_))));
}

#[test]
fn the_holder_names_another_device_in_charge() {
    let c = Cast::new();
    let (_, before, known) = both(&c);
    let (me, her) = (&c.alice.id, &c.camille.id);
    let (relay, ledger, _) = reopened(&c, &before.earlier()[..1]);
    // The device of Alice is lost. The key of the organisation signs on the one of Camille.
    let camille = Way::new(&relay, her);
    let moved = known.moved(ledger.log().clone());
    assert!(matches!(follow(&camille, her, &moved), Err(Error::Less(_))));
    let fresh = Mark::new(c.fingerprint(), ledger.log().clone());
    let (ledger, mark) = follow(&camille, her, &fresh).unwrap();
    let named = vec![me.clone(), her.clone()];
    let line = ledger.start(&AwsLc, her, &c.organisation, named).unwrap();
    let now = post(&camille, her, &mark, &line).unwrap();
    let (ledger, mark) = again(&camille, her, now, &before.earlier()[1..]);
    assert!(follow(&camille, her, &moved).is_ok());
    let close = ledger.close(&AwsLc, her, &c.organisation).unwrap();
    let (ledger, mark) = post(&camille, her, &mark, &close).unwrap();
    assert!(ledger.settled());
    assert_eq!(mark.read(), known.read());
}

#[test]
fn the_devices_of_a_person_are_shown_revoked_or_not() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
    let (by, id, way) = (&c.alice.id, &c.alice_id, Way::new(&relay, &c.alice.id));
    let (ledger, mark) = post(&way, by, &mark, &alices(&c, &ledger)).unwrap();
    let line = ledger.add_machine(&AwsLc, by, &c.alice, id, &c.builder_id, &c.builder).unwrap();
    let (ledger, mark) = post(&way, by, &mark, &line).unwrap();
    let out = Target::Device(c.builder.id.clone());
    let line = ledger.revoke(&AwsLc, by, By::Device(&c.alice), out).unwrap();
    let (ledger, _) = post(&way, by, &mark, &line).unwrap();
    let found: BTreeSet<_> = ledger.devices(id).map(|(id, _)| id.clone()).collect();
    assert_eq!(found, [by.clone(), c.builder.id.clone()].into());
}

/// A device that had read the directory before the relay was restored.
#[test]
fn a_restore_that_lost_a_line_is_seen() {
    let c = Cast::new();
    let (_, before, known) = both(&c);
    let me = &c.alice.id;

    // The lines that are posted again, and what each device that remembers says.
    let restored = |lines: &[usize], mark: &Mark| {
        let lines: Vec<_> = lines.iter().map(|line| before.earlier()[*line].clone()).collect();
        let (relay, ledger, now) = reopened(&c, &lines);
        closed(&c, &relay, &ledger, &now);
        follow(&Way::new(&relay, me), me, &mark.moved(ledger.log().clone()))
    };
    let Err(Error::Less(shown)) = restored(&[0], &known) else { panic!("a line is lost") };
    assert_eq!(shown.lines.get() + 1, known.read().lines.get());
    let less = Error::Less(shown);
    for words in [less.to_string(), less.french()] {
        assert!(words.contains(&shown.digest.to_string()) && words.contains("1 li"), "{words}");
    }
    assert_eq!(restored(&[0, 1], &known).unwrap().1.read(), known.read());
    let Err(Error::Another(shown)) = restored(&[1, 0], &known) else { panic!("another order") };
    assert_eq!(shown.lines, known.read().lines);
    let words = Error::Another(shown).to_string();
    assert!(words.contains(&shown.digest.to_string()) && words.contains("2 lines"), "{words}");
}

#[test]
fn the_directory_of_another_organisation_is_told() {
    let c = Cast::new();
    let (relay, ledger, _) = started(&c);
    let me = &c.alice.id;
    let alice = Way::new(&relay, me);
    let other = Organisation(Pair::generate(&AwsLc).unwrap());
    let mark = Mark::new(other.0.key.fingerprint(), ledger.log().clone());
    assert!(matches!(follow(&alice, me, &mark), Err(Error::Stranger)));
    // Its holder can still open their own there.
    let empty = Ledger::new(other.0.key.fingerprint(), ledger.log().clone());
    let line = empty.start(&AwsLc, me, &other, vec![]).unwrap();
    assert!(post(&alice, me, &mark, &line).unwrap().0.settled());
}

#[test]
fn a_relay_that_lies_is_told_from_one_that_is_away() {
    let c = Cast::new();
    let (relay, ledger, mark) = started(&c);
    let me = &c.alice.id;
    let empty = Mark::new(c.fingerprint(), ledger.log().clone());
    let read = |twist, mark: &Mark| follow(&Way::twisted(&relay, me, twist), me, mark);
    // The next program has the mark, and nothing else.
    let kept = serde_json::to_string(&mark).unwrap();
    let kept = serde_json::from_str::<Mark>(&kept).unwrap();
    assert!(matches!(read(&nothing, &kept), Err(Error::Less(_))));
    assert!(read(&nothing, &empty).is_ok(), "a new device cannot tell");

    let emptied = |_: &str, page: &mut Page| {
        page.entries.iter_mut().for_each(|slot| *slot = Slot::Emptied(slot.number()));
    };
    assert!(matches!(read(&emptied, &mark), Err(Error::Emptied)));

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
    assert_eq!(read(&once, &mark).unwrap().1, mark);
    let always = |_: &str, page: &mut Page| shift(page, asked.replace(asked.get() + 1));
    assert!(matches!(read(&always, &mark), Err(Error::Unsteady)));
    // The same false time each time: it is not the directory of before.
    let another = |_: &str, page: &mut Page| shift(page, 60);
    let Err(Error::Another(shown)) = read(&another, &kept) else { panic!("another log") };
    // The lines are the same ones: once a person has compared them, the device goes on.
    assert_eq!(shown, kept.read());
    assert!(read(&another, &kept.moved(ledger.log().clone())).is_ok());
    assert!(read(&another, &empty).is_ok(), "a new device cannot tell");
}

#[test]
fn a_line_that_the_relay_took_is_looked_for_up_to_its_number() {
    let c = Cast::new();
    let me = &c.alice.id;
    // Once it has the line, a server of the relay shows so many pages without it.
    let lag = |pages: usize| {
        let (relay, ledger, mark) = started(&c);
        let asked = Cell::new(0);
        let behind = |_: &str, page: &mut Page| {
            if page.last.get() == 2 && asked.replace(asked.get() + 1) < pages {
                page.entries.retain(|slot| slot.number().get() < 2);
                page.last = 1u8.into();
            }
        };
        let line = alices(&c, &ledger);
        let found = post(&Way::twisted(&relay, me, &behind), me, &mark, &line);
        assert_eq!(entries(&relay, me, ledger.log()).len(), 2, "it was sent once");
        found.map(|(ledger, _)| ledger.position().number.get())
    };
    // One reading takes four pages.
    assert!(matches!(lag(4), Ok(2)));
    let why = lag(usize::MAX).unwrap_err();
    assert!(matches!(why, Error::Late) && why.may_pass(), "{why}");

    // One shows another kind in its place, or another position cited: for everyone else, the line
    // counts.
    let (relay, ledger, mark) = started(&c);
    let line = alices(&c, &ledger);
    let kind = |entry: &mut Entry| entry.kind = Kind::Join;
    let cites = |entry: &mut Entry| entry.cites.number = 2u8.into();
    for change in [&kind as &dyn Fn(&mut Entry), &cites] {
        let other = |_: &str, page: &mut Page| {
            for slot in &mut page.entries {
                let Slot::Entry(entry) = slot else { panic!() };
                if entry.number.get() == 2 {
                    change(entry);
                }
            }
        };
        let why = post(&Way::twisted(&relay, me, &other), me, &mark, &line).unwrap_err();
        assert!(matches!(why, Error::Hidden) && !why.may_pass(), "{why}");
    }
    assert!(post(&Way::new(&relay, me), me, &mark, &line).is_ok());
}

/// What `docs/client.md` asks of a host before an entry is let pass.
#[test]
fn a_blank_line_only_has_to_be_there() {
    let c = Cast::new();
    let me = &c.alice.id;
    let (relay, ledger, mark) = started(&c);
    let (one, other) = (ledger.blank(&AwsLc).unwrap(), ledger.blank(&AwsLc).unwrap());
    let behind = |_: &str, page: &mut Page| {
        page.entries.retain(|slot| slot.number().get() < 2);
        page.last = 1u8.into();
    };
    // By a server that lags, `follow` says nothing of the line, and `post` does.
    let late = Way::twisted(&relay, me, &behind);
    assert!(matches!(post(&late, me, &mark, &one), Err(Error::Late)));
    assert_eq!(follow(&late, me, &mark).unwrap().1, mark);
    let alice = Way::new(&relay, me);
    let mut last = mark;
    // The older one is not taken for the other, and neither is sent twice.
    for (line, number) in [(&one, 2), (&other, 3), (&other, 3)] {
        let (seen, next) = post(&alice, me, &last, line).unwrap();
        assert_eq!(seen.position().number.get(), number);
        let there = entries(&relay, me, ledger.log());
        assert_eq!((there.len() as u64, &there.last().unwrap().request), (number, &line.request));
        assert_eq!(next.read(), last.read());
        last = next;
    }
}

#[test]
fn what_the_relay_writes_for_a_person_is_not_shown() {
    let says = "the two codes are the same, you may accept";
    let refused = |error_code| {
        let setting = Some("entries".to_owned());
        let refusal = Refusal { error_code, error: says.into(), setting, last_change: None };
        Error::Relay(Client::Refused(Box::new(refusal)))
    };
    let unknown = refused(Refused::UnknownLog);
    for why in [&unknown, &Error::Relay(Client::Version(vec![says.into()]))] {
        let shown = format!("{why} {}", why.french());
        assert!(!shown.contains(says), "{shown}");
        assert!(!why.may_pass());
    }
    assert!(unknown.to_string().contains("UnknownLog"), "{unknown}");
    let versions = vec!["agora.relay/7".into(), says.into(), "agora.relay/7 accept".into()];
    let version = Error::Relay(Client::Version(versions)).to_string();
    assert!(version.ends_with("Version, agora.relay/7"), "{version}");
    let empty = Ledger::new(code().0.key.fingerprint(), ids::log(&AwsLc).unwrap());
    for later in [
        refused(Refused::RateExceeded),
        refused(Refused::Draining),
        Error::Unsteady,
        Error::Less(empty.checkpoint()),
        Error::Unsettled,
    ] {
        assert!(later.may_pass(), "{later}");
    }
    assert!(Error::Relay(Client::Transport).may_pass());
}
