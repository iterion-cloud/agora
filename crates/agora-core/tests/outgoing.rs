//! What may leave. The first tests take the rules one at a time. The last one plays
//! histories at random against a model that remembers every message and everyone who
//! had it.

use agora_contract::{
    config::{Active, Config, Home, Limits, Preset, Rejected},
    directory::{Device, Owner, fingerprint},
    harness::{Error, Held},
    ids::{ChannelLabel, DeviceId, Digest, LogId, MessageId, Number, PersonId},
    message::{
        self, Address, Approval, Content, Draft, Identity, Introduction, Language, Message,
        Reference, Scope,
    },
    policy::Class::{self, Internal, Public, Restricted},
    relay::Position,
};
use agora_core::outgoing::{
    Approved, CHANNELS, Contacts, Day, Full, Here, PEOPLE, Refused, Sources, There, Verdict,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use std::collections::BTreeSet;

fn id<T: TryFrom<String, Error: std::fmt::Debug>>(kind: u8, n: usize) -> T {
    T::try_from(format!("{kind:02x}{n:030x}")).unwrap()
}

fn log(n: usize) -> LogId {
    id(1, n)
}

fn person(n: usize) -> PersonId {
    id(2, n)
}

fn someone(n: usize) -> Owner {
    Owner::Person(person(n))
}

/// The agent of this person. The one under test belongs to person 0.
fn agent(n: usize) -> Owner {
    Owner::Agent(id(3, n), person(n))
}

fn number(n: u64) -> Number {
    n.try_into().unwrap()
}

/// Not a signature: a digest of the key and of what is signed, repeated.
fn sign(key: &[u8], signed: &[u8]) -> Vec<u8> {
    let digest = fingerprint(&[key, signed].concat());
    digest.as_bytes().iter().copied().cycle().take(4627).collect()
}

fn holds(key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
    signature == sign(key, signed)
}

const AUTHORITY: &[u8] = b"the key that the owner confirms with";

fn desk() -> Device {
    Device {
        owner: someone(0),
        key: b"the key of all day".to_vec(),
        authority: Some(AUTHORITY.to_vec()),
        level: None,
        enrolled: 1.try_into().unwrap(),
        revoked: None,
    }
}

/// The owner confirms a configuration at this number of the home.
fn confirm(home: &mut Home, at: u64) {
    let digest = Digest::from([7; 48]);
    let by: DeviceId = id(4, 0);
    let active = Active {
        agent: id(3, 0),
        config: Config::read(br#"{"version":"agora.config/0"}"#).unwrap(),
        channels: Default::default(),
        by: by.clone(),
        after: Position { number: number(at - 1), digest },
    };
    let bytes = serde_json::to_vec(&active).unwrap();
    let sealed = Active::seal(&bytes, &sign(AUTHORITY, &Active::to_sign(&bytes)));
    let device = desk();
    home.follow((number(at), &by), &sealed, |_| Some(digest), |_| Some(&device), holds).unwrap();
}

fn running() -> Home {
    let mut home = Home::new(id(3, 0), person(0), number(0));
    confirm(&mut home, 1);
    home
}

fn limits(json: &str) -> Limits {
    serde_json::from_str(json).unwrap()
}

/// Everything that [`Here`] borrows. By default nothing is in the way: the agent has
/// read nothing, wrote here before to everyone, and the limits are those of `careful`.
struct Place {
    home: Home,
    limits: Limits,
    channel: LogId,
    label: ChannelLabel,
    class: Class,
    present: Vec<Owner>,
    sources: Sources,
    contacts: Contacts,
    days: Vec<Day>,
    wrote: Vec<Number>,
    now: u64,
}

const NOW: u64 = 1_800_000_000;

impl Place {
    fn new(present: &[Owner]) -> Self {
        let mut contacts = Contacts::default();
        contacts.wrote(&log(0), &note("hello"), present);
        Self {
            home: running(),
            limits: Preset::Careful.limits(),
            channel: log(0),
            label: "room".try_into().unwrap(),
            class: Restricted,
            present: present.to_vec(),
            sources: Sources::default(),
            contacts,
            days: Vec::new(),
            wrote: Vec::new(),
            now: NOW,
        }
    }

    fn here(&self) -> Here<'_> {
        Here {
            home: &self.home,
            limits: &self.limits,
            channel: &self.channel,
            label: &self.label,
            class: self.class,
            present: &self.present,
            sources: &self.sources,
            contacts: &self.contacts,
            days: &self.days,
            wrote: &self.wrote,
            now: number(self.now),
        }
    }

    fn judge(&self, message: &Message) -> Verdict {
        self.here().judge(message)
    }

    /// Every reason that holds this message. None when it leaves.
    fn why(&self, message: &Message) -> Vec<Held> {
        match self.judge(message) {
            Verdict::Go => vec![],
            Verdict::Hold { body, .. } => body.why.to_vec(),
            Verdict::Refused(refused) => panic!("{refused:?}"),
        }
    }

    fn held(&self, message: &Message) -> (Draft, There) {
        match self.judge(message) {
            Verdict::Hold { body, there } => (body, there),
            other => panic!("expected a draft, got {other:?}"),
        }
    }

    fn release(&self, agreed: &Agreed) -> Verdict {
        self.here().release(&agreed.approved, &agreed.there)
    }

    /// The owner lets this message go, as it was held here.
    fn approved(&self, message: &Message, scope: Scope) -> Agreed {
        let (body, there) = self.held(message);
        approve(&self.home, message, body, there, scope, self.now)
    }
}

/// What this machine keeps of a draft that its owner lets go.
struct Agreed {
    approved: Approved,
    there: There,
}

impl Agreed {
    fn day(&self) -> Option<Day> {
        self.approved.day(&self.there)
    }
}

fn note(text: &str) -> Message {
    Message {
        id: id::<MessageId>(5, 0),
        text: text.into(),
        session: Some("agora-7k3q".try_into().unwrap()),
        to: vec![],
        reply_to: None,
        hops: 0,
        content: Content::Note,
    }
}

fn drafted(message: &Message, body: Draft) -> Vec<u8> {
    let draft = Message { id: id(6, 1), content: Content::Draft(body), ..message.clone() };
    draft.write(&Identity::Agent(id(3, 0))).unwrap()
}

fn signed(draft: &[u8], scope: Scope) -> Approval {
    let signature = sign(AUTHORITY, &Approval::to_sign(&id(3, 0), scope, draft));
    let of = Reference { author: Identity::Agent(id(3, 0)), id: id(6, 1) };
    Approval { of, scope, signature: signature.try_into().unwrap() }
}

fn approve(
    home: &Home,
    message: &Message,
    body: Draft,
    there: There,
    scope: Scope,
    at: u64,
) -> Agreed {
    let draft = drafted(message, body);
    let approval = (&signed(&draft, scope), number(at));
    let approved = Approved::read(home, approval, Some(&desk()), &draft, holds).unwrap();
    Agreed { approved, there }
}

fn saved<T: Serialize + DeserializeOwned>(value: &T) -> T {
    serde_json::from_slice(&serde_json::to_vec(value).unwrap()).unwrap()
}

/// People 0 to 2 are here, and the agent read a message of channel 9 that person 2
/// never had.
fn wider() -> Place {
    let mut place = Place::new(&[someone(0), agent(0), someone(1), someone(2)]);
    place.sources.read(&log(9), Restricted, &[agent(0), someone(1)]).unwrap();
    place
}

// What was read here.

#[test]
fn nothing_is_asked_when_nothing_is_in_the_way() {
    let mut place = Place::new(&[someone(0), agent(0), someone(1)]);
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
    place.sources.read(&log(9), Restricted, &[agent(0), someone(1), someone(3)]).unwrap();
    assert_eq!(place.judge(&note("hello")), Verdict::Go, "all of them had it");
}

#[test]
fn someone_without_access_makes_a_wider_audience() {
    let place = wider();
    let (body, _) = place.held(&note("hello"));
    assert_eq!(body.why.to_vec(), [Held::WiderAudience]);
    assert_eq!((body.channel, body.sources), (log(0), vec![log(9)]));
}

#[test]
fn an_agent_gives_access_to_its_person_and_takes_it_for_them() {
    let mut place = Place::new(&[agent(0), agent(1)]);
    place.sources.read(&log(9), Restricted, &[agent(0), someone(1)]).unwrap();
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
    place.present.push(agent(2));
    place.contacts.wrote(&log(0), &note("hello"), &place.present);
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
}

/// Access is to a message: whoever came in between two of them had one only, and
/// whoever left keeps what they had.
#[test]
fn access_is_to_a_message_and_not_to_a_channel() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    let read =
        |place: &mut Place, had: &[Owner]| place.sources.read(&log(9), Restricted, had).unwrap();
    assert!(read(&mut place, &[agent(0), someone(1), someone(2)]));
    assert!(!read(&mut place, &[agent(0), someone(1), someone(2), someone(3)]), "nothing new");
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
    assert!(read(&mut place, &[agent(0), someone(2)]));
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience], "1 missed the last one");
    assert!(!read(&mut place, &[agent(0), someone(1), someone(2)]));
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience], "and still misses it");
}

#[test]
fn the_channel_itself_is_a_source_for_a_newcomer() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    place.sources.read(&log(0), Restricted, &[agent(0)]).unwrap();
    assert_eq!(place.held(&note("hello")).0.sources, [log(0)]);
}

#[test]
fn an_internal_source_asks_before_a_public_channel_only() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    place.sources.read(&log(9), Internal, &[agent(0)]).unwrap();
    for class in [Internal, Restricted] {
        place.class = class;
        assert_eq!(place.judge(&note("hello")), Verdict::Go);
    }
    place.class = Public;
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
}

#[test]
fn a_public_channel_is_wider_whoever_is_there() {
    let mut place = Place::new(&[agent(0)]);
    place.class = Public;
    for class in [Internal, Restricted] {
        place.sources = Sources::default();
        place.sources.read(&log(9), class, &[agent(0)]).unwrap();
        assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
    }
    place.sources = Sources::default();
    assert!(!place.sources.read(&log(9), Public, &[agent(0)]).unwrap(), "nothing to save");
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
}

#[test]
fn a_channel_keeps_the_strictest_class_that_it_had() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    place.sources.read(&log(9), Internal, &[agent(0)]).unwrap();
    assert!(!place.sources.reclassify(&log(9), Internal));
    assert!(!place.sources.reclassify(&log(8), Restricted), "nothing was read there");
    assert!(place.sources.reclassify(&log(9), Restricted));
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
    assert!(!place.sources.reclassify(&log(9), Internal));
    assert!(!place.sources.read(&log(9), Internal, &[agent(0)]).unwrap());
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);

    place.sources = Sources::default();
    place.sources.read(&log(9), Internal, &[agent(0)]).unwrap();
    assert!(place.sources.read(&log(9), Restricted, &[agent(0)]).unwrap());
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience], "a later message tells too");
}

#[test]
fn what_was_read_has_a_bound_and_never_forgets_a_source() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    assert_eq!((CHANNELS, PEOPLE), (256, 4096));
    for n in 0..CHANNELS {
        assert_eq!(place.sources.read(&log(100 + n), Internal, &[agent(0)]), Ok(true));
    }
    let full = place.sources.clone();
    place.sources = saved(&place.sources);
    assert_eq!(place.sources.read(&log(9), Restricted, &[agent(0)]), Err(Full));
    assert_eq!(place.sources, full);
    assert_eq!(place.sources.read(&log(9), Public, &[agent(0)]), Ok(false));
    assert_eq!(place.sources.read(&log(100), Restricted, &[agent(0)]), Ok(true));

    let crowd: Vec<_> = (0..=PEOPLE).map(someone).collect();
    let mut exact = Place::new(&[someone(PEOPLE)]);
    exact.sources.read(&log(9), Restricted, &crowd[1..]).unwrap();
    exact.sources = saved(&exact.sources);
    assert_eq!(exact.judge(&note("hello")), Verdict::Go);
    let mut place = Place::new(&[someone(PEOPLE - 1)]);
    place.sources.read(&log(9), Restricted, &crowd).unwrap();
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
    let mut place = Place { sources: place.sources, ..Place::new(&[someone(PEOPLE)]) };
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience], "too many to remember");
    place.sources = saved(&place.sources);
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
}

#[test]
fn a_full_project_keeps_the_restrictions_of_its_first_source_after_restart() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    place.class = Public;
    for n in 0..CHANNELS {
        place.sources.read(&log(100 + n), Internal, &[agent(0)]).unwrap();
    }
    let once = place.approved(&note("hello"), Scope::Once);
    assert_eq!(place.release(&once), Verdict::Go);
    place.sources = saved(&place.sources);
    assert_eq!(place.sources.read(&log(9), Internal, &[agent(0)]), Err(Full));
    assert!(place.sources.reclassify(&log(100), Restricted));
    place.sources = saved(&place.sources);
    assert!(matches!(place.release(&once), Verdict::Hold { .. }));
    assert_eq!(place.held(&note("hello")).0.sources.len(), CHANNELS);
}

/// The longest text, and every channel that the guard remembers.
#[test]
fn a_draft_names_every_source() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    for n in 0..CHANNELS {
        place.sources.read(&log(100 + n), Restricted, &[agent(0)]).unwrap();
    }
    let longest = note(&"\"".repeat(16 * 1024));
    let (body, _) = place.held(&longest);
    assert_eq!(body.sources.len(), CHANNELS);
    drafted(&longest, body);
}

// The other reasons.

#[test]
fn the_first_message_to_a_channel_asks() {
    let mut place = Place::new(&[someone(0), agent(0), someone(1)]);
    place.channel = log(3);
    assert_eq!(place.why(&note("hello")), [Held::FirstContact]);
    place.contacts.wrote(&log(3), &note("hello"), &place.present);
    place.contacts = saved(&place.contacts);
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
}

#[test]
fn the_first_message_to_a_person_asks() {
    let to = |to: Vec<Address>| Message { to, ..note("hello") };
    let mut place = Place::new(&[someone(0), agent(0), someone(1)]);
    place.present.extend([someone(2), agent(3)]);
    assert_eq!(place.why(&note("hello")), [Held::FirstContact], "everyone there");
    assert_eq!(place.judge(&to(vec![Address::Person(person(1))])), Verdict::Go);
    let two = to(vec![Address::Person(person(1)), Address::Person(person(2))]);
    assert_eq!(place.why(&two), [Held::FirstContact]);
    let theirs = to(vec![Address::Agent(id(3, 3), None)]);
    assert_eq!(place.why(&theirs), [Held::FirstContact]);
    place.contacts.wrote(&log(0), &theirs, &place.present);
    assert_eq!(place.judge(&theirs), Verdict::Go);
    assert_eq!(place.judge(&to(vec![Address::Person(person(3))])), Verdict::Go, "its person");
    assert_eq!(place.why(&two), [Held::FirstContact], "2 was not written to yet");
    let nobody = to(vec![Address::Agent(id(3, 4), None)]);
    place.contacts.wrote(&log(0), &nobody, &place.present);
    assert_eq!(place.why(&nobody), [Held::FirstContact], "nobody knows whose agent it is");
}

fn secret() -> String {
    format!("password: {}", (0..16).map(|i| char::from(b'a' + i)).collect::<String>() + "42")
}

#[test]
fn every_reason_is_given_at_once() {
    let mut place = wider();
    place.channel = log(3);
    place.limits = place.limits.tighten(limits(r#"{"send":"ask"}"#));
    let all = [Held::WiderAudience, Held::FirstContact, Held::Secret, Held::Always];
    assert_eq!(place.why(&note(&secret())), all);
}

#[test]
fn only_what_the_owner_asked_about_holds() {
    let mut place = wider();
    place.channel = log(3);
    let text = note(&secret());
    for (ask, why) in [
        ("[]", vec![]),
        (r#"["wider_audience"]"#, vec![Held::WiderAudience]),
        (r#"["first_contact"]"#, vec![Held::FirstContact]),
        (r#"["secret"]"#, vec![Held::Secret]),
    ] {
        place.limits = limits(&format!(r#"{{"ask":{ask}}}"#));
        assert_eq!(place.why(&text), why, "{ask}");
    }
}

// The limits.

#[test]
fn a_limit_refuses_and_an_approval_does_not_lift_it() {
    let message = Message { hops: 3, ..note("hello") };
    let approved = wider().approved(&message, Scope::Day);
    let cases: [(&str, Refused); 5] = [
        (r#"{"send":"never"}"#, Refused::Never),
        (r#"{"hops":2}"#, Refused::Hops),
        (r#"{"per_hour":0}"#, Refused::PerHour),
        (r#"{"channels":[]}"#, Refused::Channel),
        (r#"{"channels":["another"]}"#, Refused::Channel),
    ];
    for (json, refused) in cases {
        let mut place = wider();
        place.limits = place.limits.tighten(limits(json));
        assert_eq!(place.judge(&message), Verdict::Refused(refused), "{json}");
        assert_eq!(place.release(&approved), Verdict::Refused(refused), "{json}");
    }
    for json in [r#"{"hops":3}"#, r#"{"per_hour":1}"#, r#"{"channels":["another","room"]}"#] {
        let mut place = wider();
        place.limits = place.limits.tighten(limits(json));
        assert_eq!(place.release(&approved), Verdict::Go, "{json}");
    }
}

#[test]
fn a_stopped_agent_sends_nothing_and_keeps_what_was_approved() {
    let mut place = wider();
    let approved = place.approved(&note("hello"), Scope::Once);
    place.home.stop(number(5));
    assert_eq!(place.judge(&note("hello")), Verdict::Refused(Refused::Stopped));
    assert_eq!(place.release(&approved), Verdict::Refused(Refused::Stopped));
    confirm(&mut place.home, 7);
    assert_eq!(place.release(&approved), Verdict::Go);

    // The same stop, but this time a new reader arrived during the absence.
    let mut place = wider();
    let mut approved = place.approved(&note("hello"), Scope::Once);
    approved.there = saved(&approved.there);
    place.sources = saved(&place.sources);
    place.home.stop(number(5));
    place.present.push(someone(3));
    assert_eq!(place.release(&approved), Verdict::Refused(Refused::Stopped));
    confirm(&mut place.home, 7);
    assert!(matches!(place.release(&approved), Verdict::Hold { .. }));
    let replacement = place.approved(&note("hello"), Scope::Once);
    assert_eq!(place.release(&replacement), Verdict::Go);
}

#[test]
fn an_hour_goes_by_between_too_many_messages() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    place.limits = limits(r#"{"per_hour":2}"#);
    let full = Verdict::Refused(Refused::PerHour);
    for (wrote, verdict) in [
        (vec![NOW - 3599, NOW - 3600], Verdict::Go),
        (vec![NOW - 3599, NOW], full.clone()),
        (vec![NOW + 50, NOW], full),
    ] {
        place.wrote = wrote.into_iter().map(number).collect();
        assert_eq!(place.judge(&note("hello")), verdict, "{:?}", place.wrote);
    }
}

/// `careful` applies where nothing is said, so a caller who gives nothing loosens
/// nothing.
#[test]
fn a_limit_that_nobody_gave_is_the_careful_one() {
    let mut place = wider();
    place.limits = Limits::default();
    let message = Message { hops: 8, ..note(&secret()) };
    assert_eq!(place.why(&message), [Held::WiderAudience, Held::Secret]);
    let far = Message { hops: 9, ..note("hello") };
    assert_eq!(place.judge(&far), Verdict::Refused(Refused::Hops));
    place.wrote = vec![number(NOW); 29];
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
    place.wrote.push(number(NOW));
    assert_eq!(place.judge(&note("hello")), Verdict::Refused(Refused::PerHour));
}

#[test]
fn a_kind_that_no_draft_carries_leaves_freely_or_not_at_all() {
    let done = Content::Receipt(agora_contract::message::Receipt {
        of: Reference { author: Identity::Person(person(1)), id: id(5, 9) },
        state: agora_contract::message::State::Done,
        generation: None,
        reason: None,
    });
    let done = Message { content: done, ..note("finished") };
    assert_eq!(Place::new(&[agent(0), someone(1)]).judge(&done), Verdict::Go);
    assert_eq!(wider().judge(&done), Verdict::Refused(Refused::Kind));
}

fn claim(text: &str) -> Message {
    let claim = Content::Claim(agora_contract::message::Claim {
        of: Reference { author: Identity::Person(person(1)), id: id(5, 9) },
        generation: 1,
        seconds: 1800,
    });
    let claim = Message { content: claim, ..note(text) };
    // What no reader takes is not worth judging.
    claim.write(&Identity::Agent(id(3, 0))).unwrap();
    claim
}

/// "I take it" holds no word of the agent. The limits apply all the same.
#[test]
fn a_claim_leaves_without_a_question() {
    let words = claim("the breach is real");
    let claim = claim(message::CLAIM);
    let mut place = wider();
    assert_eq!(place.judge(&words), Verdict::Refused(Refused::Kind));
    place.sources = Sources::default();
    place.contacts = Contacts::default();
    assert_eq!(place.judge(&claim), Verdict::Go);
    // The owner has seen no word of the agent go there.
    place.contacts.wrote(&place.channel, &claim, &place.present);
    assert_eq!(place.why(&note("hello")), [Held::FirstContact]);
    place.limits = place.limits.tighten(limits(r#"{"send":"never"}"#));
    assert_eq!(place.judge(&claim), Verdict::Refused(Refused::Never));
    place.home.stop(number(5));
    assert_eq!(place.judge(&claim), Verdict::Refused(Refused::Stopped));
}

/// The agent chooses its role, its program and its model.
#[test]
fn an_introduction_that_may_not_leave_says_nothing() {
    let introduces = |body| {
        let said: Introduction = serde_json::from_value(body).unwrap();
        let session = "agora-7k3q".try_into().unwrap();
        let text = said.line(Language::English, &session);
        let message = Message { content: Content::Introduction(said), ..note(&text) };
        message.write(&Identity::Agent(id(3, 0))).unwrap();
        message
    };
    let quiet = introduces(json!({"again": false}));
    let words = introduces(json!({"again": true, "role": "reviewer"}));
    for word in ["role", "harness", "model"] {
        let words = introduces(json!({"again": true, word: "breach-40k"}));
        assert_eq!(wider().judge(&words), Verdict::Refused(Refused::Kind));
        assert_eq!(Place::new(&[agent(0), someone(1)]).judge(&words), Verdict::Go);
    }
    let mut place = wider();
    assert_eq!(place.judge(&quiet), Verdict::Go);
    place.contacts = Contacts::default();
    place.contacts.wrote(&place.channel, &quiet, &place.present);
    place.sources = Sources::default();
    assert_eq!(place.why(&note("hello")), [Held::FirstContact]);

    // An introduction is written to the channel, and to nobody in it: it waits for no
    // contact with each one there, and makes none.
    assert_eq!(place.judge(&words), Verdict::Refused(Refused::Kind), "a new channel");
    let to = |n| Message { to: vec![Address::Person(person(n))], ..note("hello") };
    place.present.push(someone(2));
    place.contacts.wrote(&place.channel, &to(1), &place.present);
    assert_eq!(place.judge(&words), Verdict::Go);
    place.contacts.wrote(&place.channel, &words, &place.present);
    assert_eq!(place.judge(&to(1)), Verdict::Go);
    assert_eq!(place.why(&to(2)), [Held::FirstContact]);
}

#[test]
fn the_agent_learns_what_the_page_says() {
    assert_eq!(Refused::Stopped.error(), Error::Stopped);
    assert_eq!(Refused::Channel.error(), Error::UnknownChannel);
    for refused in [Refused::Never, Refused::Hops, Refused::PerHour, Refused::Kind] {
        assert_eq!(refused.error(), Error::NotAllowed);
    }
}

// What the owner agrees to.

#[test]
fn an_approved_draft_is_the_message_that_was_held() {
    for content in [Content::Note, Content::Question, Content::Action] {
        let to = vec![Address::Person(person(1))];
        let message = Message { to, hops: 2, content, ..note("hello") };
        let approved = wider().approved(&message, Scope::Once);
        assert_eq!(*approved.approved.message(), Message { id: id(6, 1), ..message });
        assert_eq!(wider().release(&approved), Verdict::Go);
    }
}

#[test]
fn only_a_signed_approval_of_this_draft_counts() {
    let place = wider();
    let (body, _) = place.held(&note("hello"));
    let draft = drafted(&note("hello"), body.clone());
    let approval = signed(&draft, Scope::Once);
    let read = |approval: &Approval, device: Option<&Device>, draft: &[u8]| {
        let at = (approval, number(NOW));
        Approved::read(&place.home, at, device, draft, holds)
    };
    assert!(read(&approval, Some(&desk()), &draft).is_ok());
    let other = drafted(&note("another text"), body);
    assert_eq!(read(&approval, Some(&desk()), &other), Err(Rejected::Signature));
    let longer = Approval { scope: Scope::Day, ..approval.clone() };
    assert_eq!(read(&longer, Some(&desk()), &draft), Err(Rejected::Signature));
    let stranger = Device { owner: someone(1), ..desk() };
    assert_eq!(read(&approval, Some(&stranger), &draft), Err(Rejected::Signer));
    assert_eq!(read(&approval, None, &draft), Err(Rejected::Signer));
    let of = Reference { id: id(6, 2), ..approval.of.clone() };
    let misnamed = Approval { of, ..approval };
    assert_eq!(read(&misnamed, Some(&desk()), &draft), Err(Rejected::Malformed));
    let plain = Message { id: id(6, 1), ..note("hello") };
    let plain = plain.write(&Identity::Agent(id(3, 0))).unwrap();
    let approval = signed(&plain, Scope::Once);
    assert_eq!(read(&approval, Some(&desk()), &plain), Err(Rejected::Malformed));
}

#[test]
fn once_lets_one_message_go() {
    let mut place = wider();
    let approved = place.approved(&note("hello"), Scope::Once);
    assert_eq!(approved.day(), None);
    assert_eq!(place.release(&approved), Verdict::Go);
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
    place.channel = log(3);
    assert_eq!(place.release(&approved), Verdict::Refused(Refused::Channel));
}

#[test]
fn an_approval_falls_with_another_source_person_or_reason() {
    let place = wider();
    let approved = place.approved(&note(&secret()), Scope::Once);
    assert_eq!(place.release(&approved), Verdict::Go);

    // The text may hold something of a channel that was no reason to ask, and now is one.
    let mut source = wider();
    source.sources.read(&log(8), Internal, &[agent(0)]).unwrap();
    let before = source.approved(&note(&secret()), Scope::Once);
    assert_eq!(source.release(&before), Verdict::Go);
    source.sources.reclassify(&log(8), Restricted);
    let Verdict::Hold { body, .. } = source.release(&before) else { panic!() };
    assert_eq!(body.sources, [log(8), log(9)]);

    let mut newcomer = wider();
    newcomer.present.push(someone(3));
    newcomer.contacts.wrote(&log(0), &note("hello"), &newcomer.present);
    assert!(matches!(newcomer.release(&approved), Verdict::Hold { .. }));

    let mut reason = wider();
    reason.limits = reason.limits.tighten(limits(r#"{"send":"ask"}"#));
    let Verdict::Hold { body, .. } = reason.release(&approved) else { panic!() };
    assert_eq!(body.why.to_vec(), [Held::WiderAudience, Held::Secret, Held::Always]);

    let mut fewer = wider();
    fewer.present.pop();
    assert_eq!(fewer.release(&approved), Verdict::Go);
}

/// Someone who came in counts, even when what held the draft has nothing to do with
/// them.
#[test]
fn a_newcomer_makes_a_new_draft_of_a_secret_too() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    let approved = place.approved(&note(&secret()), Scope::Once);
    place.present.push(someone(2));
    place.contacts.wrote(&log(0), &note("hello"), &place.present);
    let Verdict::Hold { body, .. } = place.release(&approved) else { panic!() };
    assert_eq!(body.why.to_vec(), [Held::Secret]);
}

/// A place where the owner agreed for a day.
fn agreed() -> Place {
    let mut place = wider();
    let day = place.approved(&note("hello"), Scope::Day).day().unwrap();
    assert_eq!(day.until(), NOW + 86_400);
    place.days = vec![saved(&day)];
    place
}

#[test]
fn a_day_lets_the_next_ones_go() {
    let mut place = agreed();
    for now in [NOW, NOW + 86_399] {
        place.now = now;
        assert_eq!(place.judge(&note("something else")), Verdict::Go);
    }
    for now in [NOW - 1, NOW + 86_400] {
        place.now = now;
        assert_eq!(place.why(&note("something else")), [Held::WiderAudience]);
    }
}

#[test]
fn a_day_answers_no_other_question() {
    let mut place = agreed();
    assert_eq!(place.why(&note(&secret())), [Held::Secret]);
    place.limits = place.limits.tighten(limits(r#"{"send":"ask"}"#));
    assert_eq!(place.why(&note("hello")), [Held::Always]);
    // It goes on answering its own once the owner said yes to that one.
    let approved = place.approved(&note("hello"), Scope::Once);
    assert_eq!(place.release(&approved), Verdict::Go);

    let place = Place::new(&[agent(0), someone(1)]);
    let approved = place.approved(&note(&secret()), Scope::Day);
    assert_eq!(approved.day(), None, "a day for a secret is worth once");
    assert_eq!(place.release(&approved), Verdict::Go);
}

/// A new reason came once the day was kept, and the text had not left. The owner sees all
/// the reasons at once.
#[test]
fn the_day_of_a_draft_hides_nothing_of_it() {
    let mut place = wider();
    let first = place.approved(&note("hello"), Scope::Day);
    assert_eq!(place.release(&first), Verdict::Go);
    place.days.extend(first.day().as_ref().map(saved));
    place.limits = place.limits.tighten(limits(r#"{"send":"ask"}"#));
    let Verdict::Hold { body, there } = place.release(&first) else { panic!() };
    assert_eq!(body.why.to_vec(), [Held::WiderAudience, Held::Always]);
    let again = approve(&place.home, &note("hello"), body, there, Scope::Once, NOW + 1);
    assert_eq!(place.release(&again), Verdict::Go);
}

/// Each draft has its own, and a machine keeps many.
#[test]
fn what_was_known_of_another_channel_lets_nothing_go() {
    let (place, mut other) = (wider(), wider());
    other.channel = log(3);
    let Agreed { approved, .. } = place.approved(&note("hello"), Scope::Day);
    let crossed = Agreed { approved, there: other.held(&note("hello")).1 };
    assert_eq!(place.release(&crossed), Verdict::Refused(Refused::Channel));
    assert_eq!(crossed.day(), None);
}

#[test]
fn a_day_falls_with_another_source_person_channel_or_decision() {
    let asks = |place: &Place| place.why(&note("hello")).contains(&Held::WiderAudience);
    let mut place = agreed();
    place.sources.read(&log(8), Restricted, &[agent(0)]).unwrap();
    assert!(asks(&place), "another source");

    let mut place = agreed();
    place.sources.read(&log(9), Restricted, &[agent(0)]).unwrap();
    assert!(!asks(&place), "another message of the same source");
    place.present.push(someone(3));
    assert!(asks(&place), "a newcomer");

    let mut place = agreed();
    place.present.pop();
    assert!(!asks(&place), "someone left");

    let mut place = agreed();
    place.channel = log(3);
    assert!(asks(&place), "another channel");

    let mut place = agreed();
    place.home.stop(number(5));
    confirm(&mut place.home, 6);
    assert!(asks(&place), "a stop");

    let mut place = agreed();
    confirm(&mut place.home, 2);
    assert!(asks(&place), "another configuration");
}

/// The owner agreed to a source that the whole organisation could read, in time.
#[test]
fn an_agreement_falls_when_its_source_becomes_restricted() {
    let mut place = Place::new(&[agent(0), someone(1)]);
    place.class = Public;
    place.sources.read(&log(9), Internal, &[agent(0), someone(1)]).unwrap();
    let once = place.approved(&note("hello"), Scope::Once);
    place.days = vec![place.approved(&note("hello"), Scope::Day).day().unwrap()];
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
    assert_eq!(place.release(&once), Verdict::Go);
    assert!(place.sources.reclassify(&log(9), Restricted));
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
    assert!(matches!(place.release(&once), Verdict::Hold { .. }));
    let again = place.approved(&note("hello"), Scope::Once);
    assert_eq!(place.release(&again), Verdict::Go);
}

/// Someone who left may have been out when the owner answered, however late this machine
/// reads the answer.
#[test]
fn an_agreement_is_for_those_who_never_left() {
    let mut place = wider();
    let (body, mut there) = place.held(&note("hello"));
    assert!(!there.stay(&place.present));
    let gone = place.present.pop().unwrap();
    assert!(there.stay(&place.present));
    place.present.push(gone.clone());
    assert!(!there.stay(&place.present));
    let day = approve(&place.home, &note("hello"), body, saved(&there), Scope::Day, NOW);
    assert!(matches!(place.release(&day), Verdict::Hold { .. }));
    place.days = vec![day.day().unwrap()];
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
    place.present.pop();
    assert_eq!(place.release(&day), Verdict::Go);
    assert_eq!(place.judge(&note("hello")), Verdict::Go);

    // The same for a day that was already given.
    let mut place = agreed();
    let mut day = place.days.pop().unwrap();
    let gone = place.present.pop().unwrap();
    assert!(!day.stay(&log(3), &place.present));
    assert!(day.stay(&log(0), &place.present));
    place.days.push(day);
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
    place.present.push(gone);
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
}

/// Letting a draft go does not end it: until the relay has the message, it is judged
/// again, by what this machine knows by then.
#[test]
fn an_agreement_kept_in_memory_follows_who_left() {
    let mut place = wider();
    let mut agreed = place.approved(&note("hello"), Scope::Day);
    assert_eq!(place.release(&agreed), Verdict::Go);
    let gone = place.present.pop().unwrap();
    assert!(agreed.there.stay(&place.present));
    place.present.push(gone);
    assert!(matches!(place.release(&agreed), Verdict::Hold { .. }));
    place.days.extend(agreed.day());
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
}

/// The text of a draft holds nothing of a channel that was read after it.
#[test]
fn what_is_read_later_does_not_hold_a_draft_again() {
    let mut place = wider();
    let approved = place.approved(&note("hello"), Scope::Once);
    place.sources.read(&log(8), Restricted, &[agent(0)]).unwrap();
    assert_eq!(place.release(&approved), Verdict::Go);
    assert_eq!(place.held(&note("hello")).0.sources.len(), 2);

    // Nor does it when the draft has to be written again: the text is the same.
    place.present.push(someone(3));
    place.contacts.wrote(&log(0), &note("hello"), &place.present);
    let Verdict::Hold { body, there } = place.release(&approved) else { panic!() };
    assert_eq!(body.sources, [log(9)]);
    place.sources.read(&log(7), Restricted, &[agent(0)]).unwrap();
    let again = approve(&place.home, &note("hello"), body, there, Scope::Once, NOW);
    assert_eq!(place.release(&again), Verdict::Go);
}

/// Two days do not add up: the owner agreed to each list as a whole.
#[test]
fn two_days_do_not_make_a_wider_one() {
    let mut place = agreed();
    let first = std::mem::take(&mut place.sources);
    place.sources.read(&log(8), Restricted, &[agent(0)]).unwrap();
    let day = place.approved(&note("hello"), Scope::Day).day().unwrap();
    place.days.push(day);
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
    place.sources = first;
    assert_eq!(place.judge(&note("hello")), Verdict::Go);
    place.sources.read(&log(8), Restricted, &[agent(0)]).unwrap();
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
}

/// An approval made before a clock went back, or dated ahead by a relay, does not
/// open a longer day.
#[test]
fn the_day_starts_at_the_time_of_the_entry() {
    let mut place = wider();
    let (body, there) = place.held(&note("hello"));
    let late = approve(&place.home, &note("hello"), body, there, Scope::Day, NOW + 1_000_000);
    place.days = vec![late.day().unwrap()];
    assert_eq!(place.why(&note("hello")), [Held::WiderAudience]);
}

// At random.

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % sides as u64) as usize
    }
}

const ROOMS: usize = 5;
const CROWD: usize = 5;

/// What the owner agreed to, as they saw it.
struct Consent {
    room: usize,
    sources: BTreeSet<usize>,
    /// Those of them that were reserved.
    reserved: BTreeSet<usize>,
    /// Where the agent had read anything: the text of the draft holds nothing else.
    known: BTreeSet<usize>,
    people: BTreeSet<usize>,
    day: Option<u64>,
    decisions: u64,
}
/// A draft that its owner has not answered yet.
struct Asked {
    body: Draft,
    there: There,
    scope: Scope,
    consent: Consent,
}

/// A message of a room, and who had it.
#[derive(Clone)]
struct Post {
    room: usize,
    reserved: bool,
    had: BTreeSet<usize>,
}

/// The history as it happened. It keeps every message whole: nothing here is a
/// summary that could be wrong like the one of the guard.
struct World {
    dice: Dice,
    /// Who has which devices: `true` for their own, `false` for one of their agents.
    members: [BTreeSet<(usize, bool)>; ROOMS],
    classes: [Class; ROOMS],
    /// Rooms that were `restricted` at a time when something had been read there.
    strict: BTreeSet<usize>,
    posts: Vec<Post>,
    read: Vec<Post>,
    decisions: u64,
    place: Place,
    waiting: Vec<Asked>,
    agreed: Vec<Consent>,
}

#[derive(Default, Debug)]
struct Tally {
    free: usize,
    held: usize,
    released: usize,
    held_again: usize,
    by_day: usize,
}

impl World {
    fn new(seed: u64) -> Self {
        let mut place = Place::new(&[]);
        place.limits = limits(r#"{"ask":["wider_audience"]}"#);
        Self {
            dice: Dice(seed),
            members: std::array::from_fn(|_| BTreeSet::from([(0, false)])),
            classes: [Restricted, Restricted, Internal, Internal, Public],
            strict: BTreeSet::new(),
            posts: Vec::new(),
            read: Vec::new(),
            decisions: 1,
            place,
            waiting: Vec::new(),
            agreed: Vec::new(),
        }
    }

    fn people(&self, room: usize) -> BTreeSet<usize> {
        self.members[room].iter().map(|(n, _)| *n).collect()
    }

    fn owners(&self, room: usize) -> Vec<Owner> {
        self.members[room].iter().map(|&(n, own)| if own { someone(n) } else { agent(n) }).collect()
    }

    /// The rooms that someone in `room` missed something of.
    fn missed(&self, room: usize) -> BTreeSet<(usize, usize)> {
        let people = self.people(room);
        let mut missed = BTreeSet::new();
        for post in self.read.iter().filter(|p| self.classes[p.room] != Public) {
            for one in &people {
                let reserved = self.strict.contains(&post.room) && !post.had.contains(one);
                if reserved || self.classes[room] == Public {
                    missed.insert((post.room, *one));
                }
            }
        }
        missed
    }

    fn in_force(&self, consent: &Consent) -> bool {
        let day = |at| (at..at + 86_400).contains(&self.place.now);
        consent.day.is_some_and(day) && consent.decisions == self.decisions
    }

    /// The owner saw this source, as it is now.
    fn saw(&self, consent: &Consent, source: usize) -> bool {
        consent.sources.contains(&source)
            && (!self.strict.contains(&source) || consent.reserved.contains(&source))
    }

    /// Whether the owner agreed, in one go, to all that this room makes them miss.
    fn agrees(&self, consent: &Consent, room: usize, draws: impl Fn(usize) -> bool) -> bool {
        let mut missed = self.missed(room).into_iter().filter(|(source, _)| draws(*source));
        consent.room == room
            && self.people(room).is_subset(&consent.people)
            && missed.all(|(source, _)| self.saw(consent, source))
    }

    fn enter(&mut self, room: usize) {
        self.place.channel = log(room);
        self.place.class = self.classes[room];
        self.place.present = self.owners(room);
    }

    /// The guard let a text go to this room. `with` is what the owner said of it.
    fn left(&self, room: usize, with: Option<&Consent>) {
        for (source, one) in self.missed(room) {
            if with.is_some_and(|draft| !draft.known.contains(&source)) {
                continue;
            }
            let told =
                |c: &Consent| c.room == room && self.saw(c, source) && c.people.contains(&one);
            let day = self.agreed.iter().any(|c| self.in_force(c) && told(c));
            assert!(
                day || with.is_some_and(told),
                "a text left for {one} in {room}, who missed a message of {source}"
            );
        }
    }

    fn step(&mut self, tally: &mut Tally) {
        let room = self.dice.roll(ROOMS);
        let who = (self.dice.roll(CROWD), self.dice.roll(2) == 0);
        match self.dice.roll(20) {
            0..=3 => {
                self.members[room].insert(who);
            }
            4..=5 if who != (0, false) => {
                self.members[room].remove(&who);
                let (owners, people) = (self.owners(room), self.people(room));
                let asked = self.waiting.iter_mut().filter(|asked| asked.consent.room == room);
                for asked in asked {
                    asked.there.stay(&owners);
                    asked.consent.people.retain(|one| people.contains(one));
                }
                self.place.days.iter_mut().for_each(|day| _ = day.stay(&log(room), &owners));
                for consent in self.agreed.iter_mut().filter(|consent| consent.room == room) {
                    consent.people.retain(|one| people.contains(one));
                }
            }
            6..=8 => {
                let reserved = self.classes[room] == Restricted;
                self.posts.push(Post { room, reserved, had: self.people(room) });
            }
            9..=11 if !self.posts.is_empty() => {
                // In any order, and long after some of its readers left.
                let post = self.posts[self.dice.roll(self.posts.len())].clone();
                let had: Vec<_> = post.had.iter().map(|n| someone(*n)).collect();
                let class = if post.reserved { Restricted } else { self.classes[post.room] };
                if class == Restricted {
                    self.strict.insert(post.room);
                }
                self.place.sources.read(&log(post.room), class, &had).unwrap();
                self.read.push(post);
            }
            12 if self.dice.roll(3) == 0 => {
                let class = [Internal, Restricted][self.dice.roll(2)];
                if self.classes[room] != Public {
                    self.classes[room] = class;
                    self.place.sources.reclassify(&log(room), class);
                    if class == Restricted && self.read.iter().any(|p| p.room == room) {
                        self.strict.insert(room);
                    }
                }
            }
            13 if self.dice.roll(10) == 0 => {
                self.decisions += 1;
                self.place.home.stop(number(self.decisions));
                self.decisions += 1;
                confirm(&mut self.place.home, self.decisions);
            }
            14 => self.place.now += self.dice.roll(8 * 3600) as u64,
            15..=17 => self.send(room, tally),
            _ if !self.waiting.is_empty() => {
                let pick = self.dice.roll(self.waiting.len());
                self.release(pick, tally);
            }
            _ => {}
        }
        // A restart between any two steps.
        self.place.sources = saved(&self.place.sources);
        self.place.days = saved(&self.place.days);
    }

    fn send(&mut self, room: usize, tally: &mut Tally) {
        self.enter(room);
        let missed = !self.missed(room).is_empty();
        let day = self.agreed.iter().any(|c| self.in_force(c) && self.agrees(c, room, |_| true));
        match self.place.judge(&note("hello")) {
            Verdict::Go => {
                self.left(room, None);
                assert!(!missed || day, "nobody agreed to all of it");
                if missed { tally.by_day += 1 } else { tally.free += 1 }
            }
            Verdict::Hold { body, there } => {
                assert!(missed && !day, "nothing to ask about");
                tally.held += 1;
                let shown: BTreeSet<_> =
                    (0..ROOMS).filter(|n| body.sources.contains(&log(*n))).collect();
                let real: BTreeSet<_> = self.missed(room).into_iter().map(|(s, _)| s).collect();
                assert_eq!(shown, real, "the owner sees every source, and no other");
                let scope = [Scope::Day, Scope::Once][self.dice.roll(2)];
                let consent = Consent {
                    room,
                    reserved: shown.intersection(&self.strict).copied().collect(),
                    sources: shown,
                    known: self.read.iter().map(|post| post.room).collect(),
                    people: self.people(room),
                    day: None,
                    decisions: self.decisions,
                };
                self.waiting.push(Asked { body, there: saved(&there), scope, consent });
            }
            Verdict::Refused(refused) => panic!("{refused:?}"),
        }
    }

    /// The answer of the owner is read, some time after the draft.
    fn release(&mut self, pick: usize, tally: &mut Tally) {
        let Asked { body, there, scope, mut consent } = self.waiting.swap_remove(pick);
        self.enter(consent.room);
        let (home, now) = (&self.place.home, self.place.now);
        let approved = approve(home, &note("hello"), body, there, scope, now);
        consent.day = (scope == Scope::Day).then_some(now);
        match self.place.release(&approved) {
            Verdict::Go => {
                self.left(consent.room, Some(&consent));
                tally.released += 1;
                self.place.days.extend(approved.day());
                self.agreed.push(consent);
            }
            Verdict::Hold { body, there } => {
                let known = |source| consent.known.contains(&source);
                assert!(!self.agrees(&consent, consent.room, known), "the owner agreed to this");
                tally.held_again += 1;
                // The new draft takes the place of this one, with the same text: nothing
                // of its approval counts any more, its day included.
                let sources: BTreeSet<_> =
                    (0..ROOMS).filter(|n| body.sources.contains(&log(*n))).collect();
                let again = Consent {
                    room: consent.room,
                    reserved: sources.intersection(&self.strict).copied().collect(),
                    sources,
                    known: consent.known.clone(),
                    people: self.people(consent.room),
                    day: None,
                    decisions: self.decisions,
                };
                self.waiting.push(Asked { body, there: saved(&there), scope, consent: again });
            }
            Verdict::Refused(refused) => panic!("{refused:?}"),
        }
    }
}

/// Whatever the order of the arrivals, the readings, the agreements and the stops,
/// no text leaves without a question for someone who missed one of its reserved
/// sources. And the owner is not asked without a reason.
#[test]
fn no_text_leaves_unasked_for_someone_who_missed_a_source() {
    let mut tally = Tally::default();
    for seed in 0..200 {
        let mut world = World::new(seed);
        for _ in 0..250 {
            world.step(&mut tally);
        }
    }
    let Tally { free, held, released, held_again, by_day } = tally;
    let least = [free, held, released, held_again, by_day].into_iter().min().unwrap();
    assert!(least > 300, "the histories have to go everywhere: {tally:?}");
}
