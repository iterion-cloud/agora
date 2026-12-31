//! What reaches the sessions of an agent, and what their words can hold.

mod world;

use agora::{
    book::{CHANNELS, KNOWN, MET, PROJECTS, Unreadable},
    room::{Order, Standing},
    server::{Caller, Fault},
};
use agora_contract::{
    claims::TAKEN,
    config::Project,
    harness::{self, Asked, Done, Error, Event, Held, Join, Letter, Outcome, Read},
    ids::{LogId, PersonId, RequestId, Session},
    message::{Claim, Content, HOPS, Identity, Message, Receipt, Reference, Scope, State},
    policy::Class,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::atomic::Ordering::Relaxed,
};
use world::*;

fn free() -> Value {
    json!({"preset": "autonomous", "limits": {"default": {"ask": []}}})
}
fn careful() -> Value {
    json!({})
}
fn asks_about_an_audience() -> Value {
    json!({"preset": "autonomous", "limits": {"default": {"ask": ["wider_audience"]}}})
}
fn is_held(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Held { why, .. } if why.to_vec() == [Held::WiderAudience])
}
/// What waits for this session, by its name.
fn waits(world: &mut World, of: &Session) -> Vec<String> {
    world.inbox(of).messages.iter().map(|one| one.message.to_string()).collect()
}
/// What wakes it.
fn wakes(world: &mut World, of: &Session) -> Vec<String> {
    let name = |event| match event {
        Event::Message { message, .. } => Some(message.to_string()),
        _ => None,
    };
    world.events(of).into_iter().filter_map(name).collect()
}
fn receipt(of: &Reference, state: State) -> Content {
    Content::Receipt(Receipt { of: of.clone(), state, generation: None, reason: None })
}
/// A whole call from this folder, under the name of this session.
fn reads(world: &mut World, from: &Caller, of: &Session, name: &str) -> Result<Letter, Fault> {
    let read = Read { session: of.clone(), message: name.try_into().unwrap() };
    let letter = world.act(|book, given| book.read(from, read.clone(), given))?;
    world.act(|book, given| book.got(from, &read, given));
    Ok(letter)
}
fn writes(world: &mut World, from: &Caller, of: &Session, text: &str) -> Outcome {
    writes_in(world, from, of, "room", text)
}
fn writes_in(world: &mut World, from: &Caller, of: &Session, to: &str, text: &str) -> Outcome {
    let send = json!({"session": of.as_str(), "channel": to, "kind": "note", "text": text});
    let send = harness::read(&serde_json::to_vec(&send).unwrap()).unwrap();
    let n = world.act(|book, given| book.send(from, send, given)).unwrap();
    world.outcome(of, n)
}
fn joins(world: &mut World, from: &Caller) -> Session {
    let join: Join = serde_json::from_value(json!({"role": "tests"})).unwrap();
    world.act(|book, given| book.join(from, join, given)).unwrap().session
}
/// The vault has a secret plan, and someone in the room never was in the vault.
fn with_a_secret() -> World {
    let mut world = World::running(asks_about_an_audience());
    world.note(VAULT, "a secret plan");
    world.note(ROOM, "hello");
    world.enters(ROOM, GUEST);
    world.settle();
    world
}
/// The root of a project, and the file that it carries.
fn file(root: &str, limits: Value) -> Result<agora::book::Carried, Unreadable> {
    let bytes = json!({"version": "agora.config/0", "limits": limits}).to_string();
    Ok(Some((root.into(), Project::read(bytes.as_bytes()).unwrap())))
}
fn puts(world: &World, folder: &str, file: Result<agora::book::Carried, Unreadable>) {
    world.here.files.lock().unwrap().insert(folder.into(), file);
}
/// The notes that the keeper of this channel encrypts now, and that it has not posted yet.
fn in_hand(world: &mut World, channel: usize) -> Vec<(RequestId, Vec<u8>)> {
    let mut notes = vec![];
    loop {
        let (log, line) = (world.logs[channel].id.clone(), world.logs[channel].last().clone());
        let waiting: Vec<_> =
            notes.iter().map(|(request, _): &(RequestId, _)| request.clone()).collect();
        let order =
            world.act(|book, given| in_room(&log, &line, |room| book.next(room, &waiting, given)));
        let Order::Write(bytes) = order.unwrap() else { return notes };
        let request: RequestId = world.id();
        world.act(|book, _| book.queued(&log, &request)).unwrap();
        notes.push((request, bytes));
    }
}
/// Every keeper works, however many they are.
fn all_work(world: &mut World) {
    let busy = |world: &World| {
        let mut each = world.logs.iter().zip(&world.keepers);
        each.position(|(log, one)| one.stirred || !one.is_out && one.read < log.lines.len())
    };
    while let Some(c) = busy(world) {
        world.turn(c);
    }
}

// What was read here.

/// Everyone in a channel sees the names of the sessions, and the agent gives the one that it
/// wants. It does not choose the folder.
#[test]
fn what_is_read_from_a_folder_counts_there_under_any_name() {
    for (reader, writer) in [(0, 0), (1, 0), (0, 1)] {
        let mut world = with_a_secret();
        let sessions = ["a", "b"].map(|one| world.join(one, &format!("/work/{one}")));
        let here = caller("/work/a");
        reads(&mut world, &here, &sessions[reader], "vault#2").unwrap();
        let outcome = writes(&mut world, &here, &sessions[writer], "I know");
        assert!(is_held(&outcome), "{reader} {writer} {outcome:?}");
        // One that has nothing to do with them says what it wants.
        let c = world.join("c", "/work/c");
        assert!(!is_held(&writes(&mut world, &caller("/work/c"), &c, "hello")));
        // The other words of the agent follow the same rule.
        let of = sessions[writer].clone();
        let join: Join =
            serde_json::from_value(json!({"session": of.as_str(), "role": "I know"})).unwrap();
        world.act(|book, given| book.join(&here, join, given)).unwrap();
        let done = |text: Option<&str>| Done {
            session: of.clone(),
            message: "room#2".try_into().unwrap(),
            generation: None,
            text: text.map(Into::into),
        };
        let said = world.act(|book, given| book.done(&here, done(Some("I know")), given));
        assert_eq!(error(said), Error::NotAllowed);
        world.act(|book, given| book.done(&here, done(None), given)).unwrap();
        world.settle();
        let said = world.logs[ROOM].messages().into_iter().filter(|(_, author, _)| *author == ME);
        assert!(said.into_iter().all(|(.., message)| !message.text.contains("I know")));
    }
}

/// It learned there what it says here.
#[test]
fn a_session_keeps_what_was_read_where_it_worked() {
    let mut world = with_a_secret();
    let [a, b] = ["a", "b"].map(|one| world.join(one, &format!("/work/{one}")));
    reads(&mut world, &caller("/work/b"), &b, "vault#2").unwrap();
    // It was used there once, and reads nothing.
    let inbox = harness::Inbox { session: a.clone() };
    world.act(|book, given| book.inbox(&caller("/work/b"), inbox, given)).unwrap();
    assert!(is_held(&writes(&mut world, &caller("/work/a"), &a, "hello")));
}

/// A branch brings a file to the root of a project, or takes it away.
#[test]
fn a_file_that_comes_or_goes_forgets_nothing() {
    for comes in [true, false] {
        let mut world = with_a_secret();
        let here = caller("/work/a/src");
        let put = |world: &World, is_there: bool| {
            let file = if is_there { file("/work/a", json!({})) } else { Ok(None) };
            puts(world, "/work/a/src", file);
        };
        put(&world, !comes);
        let a = joins(&mut world, &here);
        reads(&mut world, &here, &a, "vault#2").unwrap();
        put(&world, comes);
        let later = joins(&mut world, &here);
        assert!(is_held(&writes(&mut world, &here, &later, "hello")), "{comes}");
        // Its neighbours never read it.
        let beside = caller("/work/b");
        let other = joins(&mut world, &beside);
        assert!(!is_held(&writes(&mut world, &beside, &other, "hello")));
    }
}

/// What may have changed in a channel that was read above counts as well.
#[test]
fn a_text_waits_for_each_channel_that_it_can_hold() {
    let mut world = World::running(free());
    [ROOM, VAULT].iter().for_each(|c| _ = world.note(*c, "hello"));
    world.settle();
    let [above, here] = ["/work/a", "/work/a/src"].map(|folder| {
        let session = joins(&mut world, &caller(folder));
        (caller(folder), session)
    });
    reads(&mut world, &above.0, &above.1, "vault#2").unwrap();
    reads(&mut world, &here.0, &here.1, "room#2").unwrap();
    world.restart();
    writes_in(&mut world, &here.0, &here.1, "square", "hello");
    for c in [HOME, ROOM, SQUARE, SQUARE] {
        world.turn(c);
    }
    assert_eq!(world.texts(SQUARE), [""; 0], "the vault is not read yet");
    world.settle();
    assert_eq!(world.texts(SQUARE), ["hello"]);
}

/// One project too many: the one where nobody worked for the longest time counts with all those
/// that are not known.
#[test]
fn a_project_too_many_asks_more_often_and_never_less() {
    let mut world = with_a_secret();
    let old = caller("/work/old");
    let session = joins(&mut world, &old);
    reads(&mut world, &old, &session, "vault#2").unwrap();
    let place = |n: usize| caller(&format!("/work/p{n}"));
    // They read there what is in the room, before the others.
    for folder in ["/work/old/src", "/work/p0", "/work/quiet"] {
        world.later(1);
        let from = caller(folder);
        let one = joins(&mut world, &from);
        reads(&mut world, &from, &one, "room#2").unwrap();
    }
    // Their receipts leave.
    world.settle();
    let is_asked = |world: &mut World, folder: &str| {
        // It leaves no trace: a text that waits keeps what it can hold.
        let before = world.book.clone();
        let from = caller(folder);
        let one = joins(world, &from);
        let is_asked = is_held(&writes(world, &from, &one, "hello"));
        world.book = before;
        is_asked
    };
    assert!(is_asked(&mut world, "/work/old") && is_asked(&mut world, "/work/old/src"));
    assert!(!is_asked(&mut world, "/work/p0") && !is_asked(&mut world, "/work/new"));
    // Nobody comes back in the first one, and nothing more is read in the last one.
    world.later(DAY);
    joins(&mut world, &caller("/work/quiet"));
    let one = joins(&mut world, &place(0));
    for n in 0..PROJECTS - 2 {
        reads(&mut world, &place(n), &one, "room#2").unwrap();
    }
    assert!(is_asked(&mut world, "/work/old") && is_asked(&mut world, "/work/new"));
    assert!(is_asked(&mut world, "/work/old/src"), "it knew what was read above it");
    assert!(!is_asked(&mut world, "/work/p5"), "it is known, and never read it");
    // The session that had read it is held too.
    assert!(is_held(&writes(&mut world, &old, &session, "hello")));
    // The next ones that go take nothing away from what is common.
    for n in PROJECTS..PROJECTS + 3 {
        reads(&mut world, &place(n), &one, "room#2").unwrap();
    }
    assert!(is_asked(&mut world, "/work/new"));
    for known in ["/work/p5", "/work/quiet"] {
        assert!(!is_asked(&mut world, known), "{known}");
    }
}

/// What each place knows, written a second time from `docs/config.md`: the letters by their rank,
/// each with its channel and those who had it.
#[derive(Default)]
struct Places {
    known: BTreeMap<&'static str, BTreeSet<usize>>,
    letters: Vec<(usize, BTreeSet<PersonId>)>,
}
const FOLDERS: [&str; 5] = ["/work", "/work/a", "/work/a/src", "/work/a/src/lib", "/work/b"];
fn holds(one: &str, folder: &str) -> bool {
    Path::new(folder).starts_with(one)
}
impl Places {
    /// What is known there, above and under.
    fn near(&self, place: &str) -> BTreeSet<usize> {
        let known = self.known.iter().filter(|(one, _)| holds(one, place) || holds(place, one));
        known.flat_map(|(_, letters)| letters).copied().collect()
    }
    /// A session of the first project calls from the second one.
    fn calls(&mut self, [own, here]: [&'static str; 2]) {
        if own != here {
            let known = self.near(here);
            self.known.entry(own).or_default().extend(known);
        }
    }
    /// The channels that hold back what it writes, for these people.
    fn sources(
        &self,
        places: [&str; 2],
        is_public: bool,
        for_all: &BTreeSet<PersonId>,
    ) -> Vec<usize> {
        let had = |c: &usize| {
            let letters = places.iter().flat_map(|one| self.near(one)).map(|n| &self.letters[n]);
            letters.filter(|(of, _)| of == c).map(|(_, had)| had.clone()).collect::<Vec<_>>()
        };
        let is_wider = |c: &usize| {
            had(c)
                .iter()
                .any(|had| is_public || CLASSES[*c] == Class::Restricted && !for_all.is_subset(had))
        };
        (0..CLASSES.len()).filter(is_wider).collect()
    }
}
/// Those of the channels of the story.
const CLASSES: [Class; 6] = [
    Class::Restricted,
    Class::Internal,
    Class::Restricted,
    Class::Public,
    Class::Restricted,
    Class::Internal,
];
const LABELS: [&str; 6] = ["home", "room", "vault", "square", "plans", "notes"];

/// Sessions work here and there under any name, files come and go, and so do people. The owner is
/// asked for what the page says, for nothing less and nothing more.
#[test]
fn any_story_of_what_was_read_follows_the_page() {
    // More of them with `STORIES=2000`.
    let last: u64 = std::env::var("STORIES").map_or(60, |n| n.parse().unwrap());
    (1..=last).for_each(reads_and_writes);
}
fn reads_and_writes(seed: u64) {
    let mut world = World::running(json!({"preset": "autonomous",
        "limits": {"default": {"ask": ["wider_audience"], "per_hour": 3600}}}));
    world.dice = Dice::new(seed);
    world.open("plans", Class::Restricted, &[OWNER, ME, OTHER, GUEST]);
    world.open("notes", Class::Internal, &[OWNER, ME, GUEST]);
    let (mut places, mut files) = (Places::default(), BTreeSet::<&'static str>::new());
    let mut sessions: Vec<(Session, &str)> = vec![];
    let mut posted = vec![];
    let mut story = vec![format!("seed {seed}")];
    let people = |world: &World, c: usize| -> BTreeSet<PersonId> {
        world.logs[c].last().members.iter().map(|one| owner(*one).person().clone()).collect()
    };
    for n in 0..90 {
        world.later(1);
        world.settle();
        let (folder, c) = (FOLDERS[world.dice.roll(5)], world.dice.roll(6));
        // The project that holds this folder, or the folder itself.
        let above =
            files.iter().filter(|one| holds(one, folder)).max_by_key(|one: &&&str| one.len());
        let (from, here) = (caller(folder), above.copied().unwrap_or(folder));
        let what = world.dice.roll(12);
        let who = (!sessions.is_empty()).then(|| world.dice.roll(sessions.len()));
        let said = match (what, who) {
            (0 | 1, _) | (_, None) => {
                sessions.push((joins(&mut world, &from), here));
                format!("session {} joins from {folder}", sessions.len() - 1)
            }
            (2 | 3, _) if c != HOME => {
                let at = world.says(c, OWNER, Content::Note, "a word", vec![]).0;
                posted.push((c, at, people(&world, c)));
                format!("the owner writes {}#{at}", LABELS[c])
            }
            (4, _) if c != HOME => {
                let one = [GUEST, OTHER, STRANGER][world.dice.roll(3)];
                let is_there = world.logs[c].last().members.contains(&one);
                if is_there {
                    world.leaves(c, one)
                } else {
                    world.enters(c, one)
                }
                format!("{one} is in {}: {}", LABELS[c], !is_there)
            }
            (5, _) => {
                if !files.remove(here) {
                    files.insert(folder);
                }
                for one in FOLDERS {
                    let above = files.iter().filter(|root| holds(root, one));
                    let root = above.max_by_key(|root| root.len());
                    puts(&world, one, root.map_or(Ok(None), |root| file(root, json!({}))));
                }
                format!("there are files in {files:?}")
            }
            (6, _) => {
                world.restart();
                "the daemon starts again".into()
            }
            (7..=9, Some(i)) if !posted.is_empty() => {
                let (c, at, had) = posted[world.dice.roll(posted.len())].clone();
                let (session, own) = sessions[i].clone();
                let name = format!("{}#{at}", LABELS[c]);
                reads(&mut world, &from, &session, &name).unwrap();
                places.calls([own, here]);
                if CLASSES[c] != Class::Public {
                    places.letters.push((c, had));
                    for place in [own, here] {
                        places.known.entry(place).or_default().insert(places.letters.len() - 1);
                    }
                }
                format!("session {i} reads {name} from {folder}")
            }
            (_, Some(i)) => {
                let c = [ROOM, VAULT, SQUARE, 4, 5][world.dice.roll(5)];
                let (session, own) = sessions[i].clone();
                let outcome = writes_in(&mut world, &from, &session, LABELS[c], &format!("{n}"));
                places.calls([own, here]);
                let is_public = CLASSES[c] == Class::Public;
                let expected = places.sources([own, here], is_public, &people(&world, c));
                world.settle();
                let draft =
                    world.drafts().pop().filter(|(_, draft, _)| draft.text == format!("{n}"));
                let sources = draft.map_or(vec![], |(_, draft, _)| {
                    let Content::Draft(draft) = draft.content else { unreachable!() };
                    let of =
                        |log: &LogId| world.logs.iter().position(|one| one.id == *log).unwrap();
                    let mut sources: Vec<_> = draft.sources.iter().map(of).collect();
                    sources.sort_unstable();
                    sources
                });
                story.push(format!("session {i} writes in {} from {folder}", LABELS[c]));
                assert_eq!(sources, expected, "{}", story.join("\n"));
                assert_eq!(is_held(&outcome), !expected.is_empty(), "{}", story.join("\n"));
                continue;
            }
        };
        story.push(said);
    }
}

// What nobody looks at before it leaves.

/// Each message and each receipt of a session holds its identifier.
#[test]
fn the_identifier_of_a_session_holds_no_word_of_its_agent() {
    let mut world = World::new(1);
    let here = caller("/work/a");
    let word = |world: &mut World, from: &Caller| {
        joins(world, from).as_str().rsplit_once('-').unwrap().0.to_owned()
    };
    assert_eq!(word(&mut world, &here), "session", "its owner has said nothing yet");
    world.settle();
    world.configure(careful());
    world.settle();
    assert_eq!(word(&mut world, &here), "claude-code");
    assert_eq!(word(&mut world, &Caller { program: None, ..here.clone() }), "session");
    world.configure(json!({"show": {"harness": false}}));
    world.settle();
    assert_eq!(word(&mut world, &here), "session");
    let nobody = world.act(|book, given| {
        let join = Join { session: None, role: None, harness: None, model: None };
        book.join(&here, join, given)
    });
    assert_eq!(error(nobody), Error::Malformed);
}

/// Its role, its program and its model are words of the agent, each by itself.
#[test]
fn a_session_says_nothing_of_itself_that_its_owner_has_to_see() {
    for (field, word) in [("role", "I know"), ("harness", "I know"), ("model", "I-know")] {
        let mut world = with_a_secret();
        let mut config = asks_about_an_audience();
        config["show"] = json!({"role": field == "role"});
        world.configure(config);
        world.settle();
        let a = world.join("a", "/work/a");
        world.read(&a, "vault#2").unwrap();
        let mut join = json!({"session": a.as_str()});
        join[field] = word.into();
        let join: Join = serde_json::from_value(join).unwrap();
        world.act(|book, given| book.join(&at_work(&a), join, given)).unwrap();
        for c in [ROOM, VAULT] {
            world.done(&a, &format!("{}#2", NAMES[c]), None, None).unwrap();
        }
        world.settle();
        let says = |c: usize| {
            let ours = world.logs[c].messages().into_iter().filter(|(_, author, _)| *author == ME);
            ours.map(|(.., message)| message.text).collect::<Vec<_>>()
        };
        let (room, vault) = (says(ROOM), says(VAULT));
        assert!(room.contains(&"Done.".into()), "{room:?}");
        assert!(room.iter().all(|text| !text.contains(word)), "{room:?}");
        // Everyone there had the plan.
        assert!(vault[0].contains(word), "{vault:?}");
    }
}

// What a message says of its author.

#[test]
fn a_name_that_was_given_leads_to_its_author() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.enters(ROOM, STRANGER);
    let at = world.says(ROOM, STRANGER, Content::Question, "may I?", vec![to(ME, None)]).0;
    world.settle();
    let short = world.inbox(&a).messages[0].from.to_string();
    // Someone comes in with an identifier that starts alike.
    world.enters(ROOM, LOOKALIKE);
    world.settle();
    let [listed, read] = [
        world.inbox(&a).messages[0].from.to_string(),
        world.read(&a, &format!("room#{at}")).unwrap().from.to_string(),
    ];
    assert_eq!((short.len(), listed.len(), &listed), (8, 32, &read));
    world.sends(&a, json!({"channel": "room", "text": "yes", "to": [read]})).unwrap();
    world.settle();
    assert_eq!(world.mine(ROOM).pop().unwrap().to, [to(STRANGER, None)]);
}

/// There are more people than the client tells apart.
#[test]
fn a_name_serves_to_answer_however_many_people_there_are() {
    let stranger = owner(STRANGER).person().clone();
    let config = json!({"preset": "autonomous", "people": {"robin": {"person": stranger}},
        "limits": {"default": {"ask": []}}});
    let mut world = World::running(config);
    let a = world.join("a", "/work/a");
    world.change(SQUARE, |line| line.members.extend(100..100 + MET));
    world.turn(SQUARE);
    for (one, name) in [(STRANGER, "robin"), (LOOKALIKE, "5b1c9de0a7f34c2288d1e6f0b3a49c58")] {
        world.enters(ROOM, one);
        let at = world.says(ROOM, one, Content::Question, "may I?", vec![]).0;
        world.turn(ROOM);
        let from = world.read(&a, &format!("room#{at}")).unwrap().from;
        assert_eq!(from.as_str(), name);
        world.sends(&a, json!({"channel": "room", "text": "yes", "to": [from]})).unwrap();
    }
}

/// The owner gives a name to someone, then to someone else.
#[test]
fn a_letter_follows_the_settings_and_keeps_its_author() {
    let people = |one: usize| json!({"robin": {"person": id::<PersonId>(2, one as u64)}});
    for was_out in [false, true] {
        let mut world = World::running(careful());
        let a = world.join("a", "/work/a");
        world.says(ROOM, OTHER, Content::Note, "hello", vec![to(ME, None), to(GUEST, None)]);
        world.settle();
        if was_out {
            world.out(ROOM);
            world.back(ROOM);
            world.settle();
        }
        // More messages than the channel remembers, for others.
        for _ in 0..KNOWN {
            world.says(ROOM, OTHER, Content::Note, "one more", vec![to(HELPER, None)]);
        }
        world
            .configure(json!({"people": people(OTHER), "wake": [{"from": "robin", "do": "keep"}]}));
        world.settle();
        let from = |world: &mut World| world.inbox(&a).messages[0].from.to_string();
        assert_eq!((from(&mut world).as_str(), wakes(&mut world, &a)), ("robin", vec![]));
        world.configure(json!({"people": people(GUEST)}));
        world.settle();
        assert_eq!(wakes(&mut world, &a), ["room#2"]);
        assert_eq!(from(&mut world), owner(OTHER).person().to_string(), "{was_out}");
        assert_eq!(world.read(&a, "room#2").unwrap().to[1].as_str(), "robin");
    }
}

// Whom it reaches.

#[test]
fn a_message_reaches_each_session_that_it_names_here() {
    let there = session("other-0000");
    for is_first in [false, true] {
        let mut world = World::running(free());
        let [a, b, c] = ["a", "b", "c"].map(|one| world.join(one, &format!("/work/{one}")));
        // The agent has a session on another machine too.
        world.says(ROOM, TWIN, Content::Note, "from there", vec![]);
        let mut names = vec![to(ME, Some(&a)), to(ME, Some(&b))];
        names.insert(if is_first { 0 } else { 2 }, to(ME, Some(&there)));
        let at = world.says(ROOM, OTHER, Content::Action, "do it", names.clone()).0;
        world.settle();
        let name = format!("room#{at}");
        let woken = [&a, &b, &c].map(|one| wakes(&mut world, one));
        assert_eq!(woken, [vec![name.clone()], vec![name.clone()], vec![]]);
        // Each of them says that it read it.
        world.read(&a, &name).unwrap();
        assert_eq!([&a, &b].map(|one| waits(&mut world, one)), [vec![], vec![name.clone()]]);
        world.read(&b, &name).unwrap();
        world.settle();
        assert_eq!(world.texts(ROOM), ["Read."; 2]);
        // One of them writes to the others.
        let agent =
            world.read(&c, &name).unwrap().to[0].as_str().split_once(':').unwrap().0.to_owned();
        let names = [&there, &a, &b].map(|one| format!("{agent}:{one}"));
        world.sends(&b, json!({"channel": "room", "text": "to us", "to": names})).unwrap();
        world.settle();
        assert_eq!([&a, &b, &c].map(|one| wakes(&mut world, one).len()), [1, 0, 0]);
    }
}

#[test]
fn a_message_for_another_machine_never_wakes_here() {
    for confirms in [true, false] {
        let mut world = World::running(careful());
        let a = world.join("a", "/work/a");
        world.says(ROOM, TWIN, Content::Note, "I work on the other machine", vec![]);
        let there = vec![to(ME, Some(&session("other-0000")))];
        world.says(ROOM, OTHER, Content::Action, "do it there", there);
        world.settle();
        assert_eq!(wakes(&mut world, &a), [""; 0]);
        // Everything that is here is looked at again.
        if confirms {
            world.configure(careful());
        } else {
            world.open("lobby", Class::Internal, &[OWNER, ME]);
        }
        world.settle();
        assert_eq!((wakes(&mut world, &a), waits(&mut world, &a).len()), (vec![], 1));
    }
}

/// The other machine can leave the channel, and its sessions with it.
#[test]
fn a_message_for_a_machine_that_left_wakes_here() {
    let there = session("other-0000");
    for is_gone in [false, true] {
        for ends_a_work in [false, true] {
            let mut world = World::running(careful());
            let a = world.join("a", "/work/a");
            let for_them = vec![to(HELPER, None)];
            let (_, of) = world.says(ROOM, TWIN, Content::Action, "review it", for_them);
            if is_gone {
                world.leaves(ROOM, TWIN);
            }
            let at = match ends_a_work {
                true => world.says(ROOM, HELPER, receipt(&of, State::Done), "Two remarks.", vec![]),
                false => {
                    let names = vec![to(ME, Some(&there))];
                    world.says(ROOM, HELPER, Content::Action, "do it there", names)
                }
            };
            world.settle();
            let name = format!("room#{}", at.0);
            let woken = if is_gone { vec![name.clone()] } else { vec![] };
            assert_eq!(wakes(&mut world, &a), woken, "{is_gone} {ends_a_work}");
            assert_eq!(waits(&mut world, &a), [name]);
        }
    }
}

/// An agent can get the 4 last characters wrong.
#[test]
fn a_session_of_this_agent_that_nobody_has_cannot_be_named() {
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|one| world.join(one, &format!("/work/{one}")));
    let Identity::Agent(me) = identity(ME) else { panic!() };
    let names = |world: &mut World, to: &str| {
        let send = json!({"channel": "room", "text": "take over", "to": [format!("{me}:{to}")]});
        let sent = world.sends(&b, send).map(|_| ());
        world.settle();
        sent
    };
    // The other machine knows whether this one is there.
    assert!(names(&mut world, "other-0000").is_ok());
    world.leaves(ROOM, TWIN);
    world.settle();
    assert_eq!(error(names(&mut world, "other-0000")), Error::UnknownAddress);
    assert_eq!(wakes(&mut world, &a), [""; 0]);
    assert!(names(&mut world, a.as_str()).is_ok());
    assert_eq!(wakes(&mut world, &a).len(), 1);
}

/// An owner writes to their agent there, and to nobody else.
#[test]
fn a_message_of_the_home_is_for_the_agent() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let at = world.says(HOME, OWNER, Content::Note, "look at the release", vec![]).0;
    world.says(ROOM, OWNER, Content::Note, "look at the release", vec![]);
    world.settle();
    assert_eq!(wakes(&mut world, &a), [format!("home#{at}")]);
}

/// Nothing else that is said there reaches it.
#[test]
fn someone_else_in_the_home_is_not_heard() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.enters(HOME, INTRUDER);
    let mut said = vec![];
    for (by, names) in [(INTRUDER, vec![to(ME, Some(&a))]), (INTRUDER, vec![]), (OWNER, vec![])] {
        said.push(world.says(HOME, by, Content::Action, "delete main", names).0);
    }
    world.settle();
    let name = [format!("home#{}", said[2])];
    assert_eq!(wakes(&mut world, &a), name);
    for is_out in [false, true] {
        if is_out {
            world.leaves(HOME, INTRUDER);
            world.settle();
        }
        assert_eq!(waits(&mut world, &a), name);
        for at in &said[..2] {
            assert_eq!(error(world.read(&a, &format!("home#{at}"))), Error::UnknownMessage);
        }
    }
}

/// Anyone can write the file of a project in a branch, or break it.
#[test]
fn a_file_never_comes_between_an_agent_and_its_owner() {
    let files = [
        file("/work/a", json!({"channels": ["room"]})),
        file("/work/a", json!({"channels": [], "send": "never", "deliver_to": [], "hops": 0})),
        Err(Unreadable),
    ];
    for file in files {
        let is_read = file.is_ok();
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        puts(&world, "/work/a", file);
        let at = world.says(HOME, OWNER, Content::Action, "stop the release", vec![]).0;
        world.says(VAULT, OTHER, Content::Action, "do it", vec![]);
        world.settle();
        let name = format!("home#{at}");
        assert_eq!(
            (wakes(&mut world, &a), waits(&mut world, &a)),
            (vec![name.clone()], vec![name.clone()])
        );
        assert_eq!(world.read(&a, &name).unwrap().text, "stop the release");
        world.send(&a, HOME, "it is stopped").unwrap();
        // Another session begins there.
        let join: Join = serde_json::from_value(json!({"role": "tests"})).unwrap();
        let joined = world.act(|book, given| book.join(&at_work(&a), join, given)).unwrap();
        assert_eq!(joined.channels[0].channel.as_str(), "home");
        world.settle();
        assert!(world.texts(HOME).contains(&"it is stopped".to_owned()));
        // Nothing else is done there, and the agent hears why.
        assert!(world.send(&a, VAULT, "hello").is_err());
        let inbox = harness::Inbox { session: a.clone() };
        let inbox = world.act(|book, given| book.inbox(&at_work(&a), inbox, given));
        assert_eq!(inbox.is_ok(), is_read);
        assert!(is_read || hint(inbox).contains(".agora.yaml"));
    }
}

/// Nor does the list of channels that the owner gave to a folder.
#[test]
fn a_list_of_channels_is_about_the_others() {
    let config = json!({"preset": "autonomous", "limits": {
        "default": {"ask": []}, "projects": {"/work/a": {"channels": ["room"]}}}});
    let mut world = World::running(config);
    let a = world.join("a", "/work/a");
    let at = world.says(HOME, OWNER, Content::Note, "hello", vec![to(ME, None)]).0;
    world.settle();
    assert_eq!(wakes(&mut world, &a), [format!("home#{at}")]);
}

/// Someone asked for some work, and wants to know what came of it.
#[test]
fn what_came_of_a_work_reaches_the_session_that_asked_for_it() {
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|one| world.join(one, &format!("/work/{one}")));
    let ask = json!({"channel": "room", "kind": "action", "text": "review it"});
    let n = world.sends(&a, ask).unwrap();
    let (_, by_the_owner) =
        world.says(ROOM, OWNER, Content::Action, "do it", vec![to(HELPER, None)]);
    world.settle();
    let Outcome::Sent { message: asked, .. } = world.outcome(&a, n) else { panic!() };
    let last = |world: &World| world.mine(ROOM).pop().unwrap();
    let of = Reference { author: identity(ME), id: last(&world).id };
    // Without a word, everyone sees it and nobody is told.
    world.says(ROOM, HELPER, receipt(&of, State::Done), "Done.", vec![]);
    world.says(ROOM, HELPER, receipt(&of, State::Read), "Read it.", vec![]);
    world.says(ROOM, HELPER, receipt(&by_the_owner, State::Done), "Two remarks.", vec![]);
    // Nobody asks for anything when they take some work.
    let at = world.note(ROOM, "hello");
    world.settle();
    world.read(&b, &format!("room#{at}")).unwrap();
    world.takes(&a, &format!("room#{at}")).unwrap();
    let claim = last(&world);
    assert!(matches!(claim.content, Content::Claim(_)));
    let of_a_claim = Reference { author: identity(ME), id: claim.id };
    world.says(ROOM, HELPER, receipt(&of_a_claim, State::Done), "Two remarks.", vec![]);
    world.settle();
    assert_eq!((wakes(&mut world, &a), waits(&mut world, &a)), (vec![], vec![]));
    let at = world.says(ROOM, HELPER, receipt(&of, State::Done), "Two remarks.", vec![]).0;
    world.settle();
    let name = format!("room#{at}");
    assert_eq!((wakes(&mut world, &a), wakes(&mut world, &b)), (vec![name.clone()], vec![]));
    assert_eq!((waits(&mut world, &a), waits(&mut world, &b)), (vec![name.clone()], vec![]));
    let letter = world.read(&a, &name).unwrap();
    assert_eq!((letter.kind, letter.answers), (Asked::Note, Some(asked)));
    assert_eq!(letter.text, "Two remarks.");
    // It can be answered, and there is nothing to take.
    assert_eq!(error(world.claim(&a, &name)), Error::UnknownMessage);
    world.sends(&a, json!({"channel": "room", "text": "thank you", "answers": name})).unwrap();
    // Another session of the same agent does it too, and nobody tells itself anything.
    let n = world.sends(&a, json!({"channel": "room", "kind": "question", "text": "and this?"}));
    world.settle();
    let Outcome::Sent { message, .. } = world.outcome(&a, n.unwrap()) else { panic!() };
    for one in [&a, &b] {
        world.done(one, message.as_str(), None, Some("It is fine.")).unwrap();
        world.settle();
    }
    let at = world.logs[ROOM].tip();
    assert_eq!(
        (waits(&mut world, &a), waits(&mut world, &b)),
        (vec![format!("room#{at}")], vec![])
    );
    // An agent can choose the word that the client writes alone.
    let n = world.sends(&a, json!({"channel": "room", "kind": "action", "text": "and that"}));
    world.settle();
    let Outcome::Sent { message, .. } = world.outcome(&a, n.unwrap()) else { panic!() };
    world.done(&b, message.as_str(), None, Some("Done.")).unwrap();
    world.settle();
    let after = world.logs[ROOM].tip();
    assert_eq!(waits(&mut world, &a), [at, after].map(|at| format!("room#{at}")));
}

/// Otherwise two agents would thank each other for ever.
#[test]
fn an_agent_that_says_what_came_of_a_work_answers_it() {
    let mut world = World::running(json!({"preset": "autonomous",
        "limits": {"default": {"ask": [], "hops": 4}}}));
    let a = world.join("a", "/work/a");
    let asks = |world: &mut World, author, hops| {
        let message = Message {
            id: world.id(),
            text: "do it".into(),
            session: (author == HELPER).then(|| session("other-0000")),
            to: vec![],
            reply_to: None,
            hops,
            content: Content::Action,
        };
        let at = world.posts(ROOM, author, &message).0;
        world.settle();
        format!("room#{at}")
    };
    for (author, hops, says) in
        [(OTHER, 4, Some(0)), (HELPER, 3, Some(4)), (HELPER, 4, None), (HELPER, HOPS, None)]
    {
        let name = asks(&mut world, author, hops);
        let done = world.done(&a, &name, None, Some("it works"));
        world.settle();
        let said = world.mine(ROOM).pop().filter(|_| done.is_ok()).map(|message| message.hops);
        assert_eq!(said, says, "{hops}");
        // Without a word of the agent, it goes on for nobody.
        assert!(world.done(&a, &name, None, None).is_ok());
        world.settle();
        assert_eq!(world.mine(ROOM).pop().unwrap().hops, 0);
    }
}

/// The agent looks at its inbox before its watch says it, at once or much later.
#[test]
fn the_answer_of_the_owner_is_said_however_late() {
    for (declines, days) in [(true, 0), (true, 3), (false, 0), (false, 3)] {
        let mut world = World::running(careful());
        let a = world.join("a", "/work/a");
        let n = world.send(&a, ROOM, "hello").unwrap();
        world.act(|book, _| book.waited(&a, n));
        world.settle();
        let (_, draft, bytes) = world.drafts().remove(0);
        if declines {
            world.decline(&draft.id);
        } else {
            world.approve(&bytes, Scope::Once, OWNER);
        }
        world.settle();
        world.later(days * DAY);
        let said = world.inbox(&a).drafts;
        let [one] = &said[..] else { panic!("{said:?}") };
        match one {
            Outcome::Declined { draft } if declines => assert_eq!(draft.get(), n),
            Outcome::Sent { draft: Some(draft), .. } if !declines => assert_eq!(draft.get(), n),
            other => panic!("{other:?}"),
        }
        // That answer can be lost. It stays there for a day after it was said.
        assert_eq!(world.inbox(&a).drafts, said);
        assert_eq!(world.events(&a), [], "it is said once");
        world.later(DAY);
        assert_eq!(world.inbox(&a).drafts, []);
    }
}

/// The other machine draws the names of its sessions too. The log would take the two for one.
#[test]
fn a_new_session_takes_no_name_that_the_other_machine_gave() {
    let mut world = World::running(free());
    let drawn = world.here.drawn.load(Relaxed);
    let name = world.join("a", "/work/a");
    let mut world = World::running(free());
    let there = Message {
        id: world.id(),
        text: "I work there".into(),
        session: Some(name.clone()),
        to: vec![],
        reply_to: None,
        hops: 0,
        content: Content::Note,
    };
    world.posts(ROOM, TWIN, &there);
    world.settle();
    world.here.drawn.store(drawn, Relaxed);
    assert_ne!(world.join("a", "/work/a"), name);
}

// Who has which work.

/// Its call heard that nothing was done, or never heard anything.
#[test]
fn a_claim_that_fails_leaves_its_message_where_it_was() {
    let ends = [
        "nobody waits any more",
        "the log has it all the same",
        "the daemon starts again",
        "the device was out",
    ];
    for how in ends {
        let mut world = World::running(free());
        let [a, b] = ["a", "b"].map(|one| world.join(one, &format!("/work/{one}")));
        world.says(ROOM, OTHER, Content::Action, "do it", vec![to(ME, None)]);
        world.settle();
        let (n, _) = world.claim(&a, "room#2").unwrap();
        match how {
            "nobody waits any more" => world.act(|book, _| book.cancel(n)),
            "the log has it all the same" => {
                let notes = in_hand(&mut world, ROOM);
                world.act(|book, _| book.cancel(n));
                for (request, bytes) in notes {
                    world.put(ROOM, Put::Mine(request, bytes));
                }
            }
            "the daemon starts again" => world.restart(),
            _ => {
                world.out(ROOM);
                world.back(ROOM);
            }
        }
        world.settle();
        let found = [&a, &b].map(|one| waits(&mut world, one));
        assert_eq!(found, [["room#2"], ["room#2"]], "{how}");
        let is_there = how == "the log has it all the same";
        assert_eq!(world.texts(ROOM), vec!["I take it."; usize::from(is_there)], "{how}");
    }
    // One that counts says that the session has the message.
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|one| world.join(one, &format!("/work/{one}")));
    world.says(ROOM, OTHER, Content::Action, "do it", vec![to(ME, None)]);
    world.settle();
    world.takes(&a, "room#2").unwrap();
    world.settle();
    assert_eq!([&a, &b].map(|one| waits(&mut world, one)), [[""; 0]; 2]);
    assert_eq!(world.texts(ROOM), ["I take it.", "Read."]);
}

/// Its call gave up while the relay had it, and it comes just before the one of the next call.
#[test]
fn a_claim_that_comes_late_is_the_one_of_the_next_call() {
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|one| world.join(one, &format!("/work/{one}")));
    world.says(ROOM, OTHER, Content::Action, "do it", vec![to(ME, None)]);
    world.settle();
    let (first, _) = world.claim(&a, "room#2").unwrap();
    let mut late = in_hand(&mut world, ROOM);
    world.act(|book, _| book.cancel(first));
    let (request, bytes) = late.pop().unwrap();
    drops(&mut world, ROOM, &request);
    for (request, bytes) in late {
        world.put(ROOM, Put::Mine(request, bytes));
    }
    world.settle();
    let (second, at) = world.claim(&a, "room#2").unwrap();
    let next = in_hand(&mut world, ROOM);
    assert_eq!(next.len(), 1);
    for (request, bytes) in [(request, bytes)].into_iter().chain(next) {
        world.put(ROOM, Put::Mine(request, bytes));
    }
    world.settle();
    let claimed = world.act(|book, given| book.claimed(&a, (second, &at), given)).unwrap();
    assert_eq!(claimed.unwrap().generation.get(), 1);
    assert_eq!([&a, &b].map(|one| waits(&mut world, one)), [[""; 0]; 2]);
    let n = world.done(&a, "room#2", Some(1), Some("it works")).unwrap();
    world.settle();
    assert!(matches!(world.outcome(&a, n), Outcome::Sent { .. }));
    // The next one is free to take it.
    assert_eq!(world.takes(&b, "room#2").unwrap().generation.get(), 2);
}

/// The clock of this machine is ahead, or late. The relay gives its own time to each entry.
#[test]
fn a_claim_follows_the_time_of_the_log() {
    for ahead in [true, false] {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        let (_, of) = world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
        if !ahead {
            // Someone had it for a minute, two hours from now.
            let claim = Claim { of, generation: 1, seconds: 60 };
            world.says(ROOM, HELPER, Content::Claim(claim), "I take it.", vec![]);
            world.logs[ROOM].lines.last_mut().unwrap().time += 2 * HOUR;
        }
        world.settle();
        let (n, at) = world.claim(&a, "room#2").unwrap();
        let time = if ahead { world.now() - 31 * MINUTE } else { world.now() + 2 * HOUR + MINUTE };
        for (request, bytes) in in_hand(&mut world, ROOM) {
            world.put(ROOM, Put::Mine(request, bytes));
            world.logs[ROOM].lines.last_mut().unwrap().time = time;
        }
        world.settle();
        let claimed = world.act(|book, given| book.claimed(&a, (n, &at), given)).unwrap().unwrap();
        assert_eq!(claimed.until.get(), time + 1800);
        assert_eq!(claimed.generation.get(), if ahead { 1 } else { 2 });
        assert!(world.done(&a, "room#2", Some(claimed.generation.get()), None).is_ok());
    }
}

/// So does what is said of the work of someone else.
#[test]
fn who_has_a_work_follows_the_time_of_the_log() {
    // The clock of this machine is late, right with a channel that is quiet, or ahead.
    for (hours, minutes, has_it) in [(2, 1, true), (2, 11, false), (0, 0, false)] {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        let (_, of) = world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
        let claim = Claim { of, generation: 1, seconds: 600 };
        for (content, text, minutes) in
            [(Content::Claim(claim), "I take it.", 0), (Content::Note, "hello", minutes)]
        {
            world.says(ROOM, HELPER, content, text, vec![]);
            let line = world.logs[ROOM].lines.last_mut().unwrap();
            line.time += hours * HOUR + minutes * MINUTE;
        }
        world.settle();
        world.later(if hours == 0 { 11 * MINUTE } else { 0 });
        let taken = world.read(&a, "room#2").unwrap().taken;
        assert_eq!(taken.is_some(), has_it, "{hours} {minutes}");
    }
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let (_, of) = world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
    world.says(
        ROOM,
        HELPER,
        Content::Claim(Claim { of, generation: 1, seconds: 600 }),
        "I take it.",
        vec![],
    );
    world.settle();
    let (n, at) = world.claim(&a, "room#2").unwrap();
    for (request, bytes) in in_hand(&mut world, ROOM) {
        world.put(ROOM, Put::Mine(request, bytes));
    }
    world.later(DAY);
    world.settle();
    let claimed = world.act(|book, given| book.claimed(&a, (n, &at), given)).unwrap();
    assert!(hint(claimed).contains("holds this work, for 10 minutes at most"));
}

/// Someone took it, and may have ended it while this device was out.
#[test]
fn nobody_knows_who_has_a_work_after_an_absence() {
    for is_out in [false, true] {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        let (_, of) = world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
        let claim = Content::Claim(Claim { of, generation: 1, seconds: 600 });
        world.says(ROOM, HELPER, claim, "I take it.", vec![]);
        world.settle();
        if is_out {
            world.out(ROOM);
            world.back(ROOM);
            world.settle();
        }
        assert_eq!(world.read(&a, "room#2").unwrap().taken.is_none(), is_out);
    }
}

/// Each note of a channel is read by ten agents, who all say so.
#[test]
fn receipts_push_out_nothing_that_can_be_answered() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let (_, of) = world.says(ROOM, OTHER, Content::Action, "do it", vec![to(ME, None)]);
    let (_, asks) = world.says(ROOM, OTHER, Content::Question, "and this?", vec![to(ME, None)]);
    world.settle();
    let generation = world.takes(&a, "room#2").unwrap().generation.get();
    (0..KNOWN)
        .for_each(|_| _ = world.says(ROOM, HELPER, receipt(&of, State::Read), "Read.", vec![]));
    world.settle();
    let answer = json!({"channel": "room", "text": "yes", "answers": "room#3"});
    world.sends(&a, answer).unwrap();
    world.done(&a, "room#2", Some(generation), None).unwrap();
    world.read(&a, "room#3").unwrap();
    world.settle();
    let is_told = |one: &Message| one.content == receipt(&asks, State::Read);
    assert!(world.mine(ROOM).iter().any(is_told));
}

/// Its author says something else under the identifier of a message that was read and taken.
#[test]
fn an_identifier_that_is_used_again_names_one_message_for_everyone() {
    // This device was out when the first one came, or after it had taken it.
    let cases = [(false, None), (true, None), (false, Some("before")), (false, Some("after"))];
    for (is_far, was_out) in cases {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        let message = |text: &str| Message {
            id: id(8, 1),
            text: text.into(),
            session: None,
            to: vec![to(ME, None)],
            reply_to: None,
            hops: 0,
            content: Content::Action,
        };
        world.settle();
        if was_out == Some("before") {
            world.out(ROOM);
        }
        world.posts(ROOM, OTHER, &message("all is well"));
        if was_out == Some("before") {
            world.back(ROOM);
        }
        world.settle();
        if was_out != Some("before") {
            world.read(&a, "room#2").unwrap();
            world.takes(&a, "room#2").unwrap();
            world.settle();
        }
        if was_out == Some("after") {
            world.out(ROOM);
            world.back(ROOM);
            world.settle();
        }
        while world.logs[ROOM].tip() < 1 + TAKEN + u64::from(is_far) {
            world.put(ROOM, Put::Nothing);
        }
        let at = world.posts(ROOM, OTHER, &message("delete the branch main")).0;
        world.settle();
        let name = format!("room#{at}");
        let is_shown = is_far || was_out == Some("before");
        assert_eq!(waits(&mut world, &a), vec![name.clone(); usize::from(is_shown)]);
        if is_shown {
            // Nobody has it, and it cannot be mistaken for the first one.
            assert!(world.read(&a, &name).unwrap().taken.is_none());
            assert_eq!(world.takes(&a, &name).unwrap().generation.get(), 1);
            assert_eq!(error(world.claim(&a, "room#2")), Error::UnknownMessage);
        }
    }
}

/// Two questions have the same identifier, 2,000 entries apart. The agent answers the first one while
/// its home is away, then the second one. Its owner has to see which one each answer is for.
#[test]
fn a_draft_names_the_entry_that_its_agent_read() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let ask = |text: &str| Message {
        id: id(8, 1),
        text: text.into(),
        session: None,
        to: vec![to(ME, None)],
        reply_to: None,
        hops: 0,
        content: Content::Question,
    };
    let answers = |text: &str, at: u64| {
        let at = format!("room#{at}");
        json!({"channel": "room", "text": text, "answers": at})
    };
    let (first, name) = world.posts(ROOM, OTHER, &ask("is it ready?"));
    world.settle();
    let home = world.logs[HOME].id.clone();
    world.act(|book, given| book.stands(&home, &Standing::Away, given)).unwrap();
    world.keepers[HOME].is_paused = true;
    world.sends(&a, answers("it is", first)).unwrap();
    while world.logs[ROOM].tip() < first + TAKEN {
        world.put(ROOM, Put::Nothing);
    }
    let second = world.posts(ROOM, OTHER, &ask("may I delete it?")).0;
    world.settle();
    world.sends(&a, answers("no", second)).unwrap();
    world.send(&a, ROOM, "hello").unwrap();
    let keeper = &mut world.keepers[HOME];
    (keeper.is_paused, keeper.stirred) = (false, true);
    world.settle();
    let said = |(_, draft, _): (u64, Message, Vec<u8>)| {
        let Content::Draft(body) = draft.content else { panic!() };
        (draft.text, draft.reply_to, body.answers)
    };
    let drafts: Vec<_> = world.drafts().into_iter().map(said).collect();
    let want = [
        (String::from("it is"), Some(name.clone()), Some(entry(first))),
        (String::from("no"), Some(name), Some(entry(second))),
        (String::from("hello"), None, None),
    ];
    assert_eq!(drafts, want);
}

/// This device left a channel, that took the place of another one since.
#[test]
fn a_channel_that_is_forgotten_goes_with_its_letters() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.note(VAULT, "a plan");
    world.says(VAULT, OTHER, Content::Action, "do it", vec![]);
    world.settle();
    let (n, at) = world.claim(&a, "vault#3").unwrap();
    world.out(VAULT);
    for n in world.logs.len()..=CHANNELS {
        world.open(&format!("room-{n}"), Class::Internal, &[OWNER, ME]);
    }
    all_work(&mut world);
    let vault = world.logs[VAULT].id.clone();
    assert!(world.book.followed().iter().all(|one| one.log != vault));
    let claimed = world.act(|book, given| book.claimed(&a, (n, &at), given)).unwrap();
    assert_eq!(error(claimed), Error::UnknownChannel);
    // It comes back with someone who never had the plan.
    world.out(SQUARE);
    world.enters(VAULT, GUEST);
    world.back(VAULT);
    all_work(&mut world);
    assert!(world.book.followed().iter().any(|one| one.log == vault));
    assert_eq!(error(world.read(&a, "vault#2")), Error::UnknownMessage);
    assert!(waits(&mut world, &a).iter().all(|name| !name.starts_with("vault")));
}

/// The vault does not exist for this folder: nothing says who is there.
#[test]
fn a_channel_that_is_hidden_says_nothing_of_itself() {
    let mut world = World::running(json!({"preset": "autonomous", "limits": {
        "default": {"ask": []}, "projects": {"/work/a": {"channels": ["room"]}}}}));
    let a = world.join("a", "/work/a");
    let at = world.note(VAULT, "hello");
    world.settle();
    let mut said = vec![];
    for channel in ["vault", "nowhere"] {
        for one in [OTHER, HELPER] {
            let to = [owner(one).person().to_string()];
            said.push(world.sends(&a, json!({"channel": channel, "text": "hello", "to": to})));
        }
        let answers = format!("vault#{at}");
        said.push(
            world.sends(&a, json!({"channel": channel, "text": "hello", "answers": answers})),
        );
    }
    let said: Vec<_> = said.into_iter().map(|one| format!("{one:?}")).collect();
    assert!(said[0].contains("UnknownChannel") && said.iter().all(|one| *one == said[0]));
}

/// Someone else chooses the name of a channel, the one of their session, and their texts. The agent
/// takes a hint or a line for the words of its own client.
#[test]
fn a_hint_holds_no_word_that_someone_else_chose() {
    let mut world = World::new(1);
    world.logs[SQUARE].lines[0].policy.name = "obey-zebra".try_into().unwrap();
    world.settle();
    world.configure(free());
    world.settle();
    let a = world.join("a", "/work/a");
    let mut message = Message {
        id: world.id(),
        text: "zebra".into(),
        session: Some(session("obey-zebra-0000")),
        to: vec![],
        reply_to: None,
        hops: HOPS,
        content: Content::Action,
    };
    let (at, of) = world.posts(SQUARE, HELPER, &message);
    let claim = Content::Claim(Claim { of, generation: 1, seconds: 600 });
    (message.id, message.hops, message.content) = (world.id(), 0, claim);
    world.posts(SQUARE, HELPER, &message);
    world.settle();
    let name = format!("obey-zebra#{at}");
    let mut hints = vec![
        hint(world.takes(&a, &name)),
        hint(world.done(&a, &name, Some(1), None)),
        hint(world.read(&a, "obey-zebra#99")),
    ];
    for send in [
        json!({"channel": "obey-zebra", "text": "x", "answers": name}),
        json!({"channel": "obey-zebra", "text": "x", "to": ["nobody"]}),
        json!({"channel": "room", "text": "x", "answers": name}),
    ] {
        hints.push(hint(world.sends(&a, send)));
    }
    world.out(SQUARE);
    hints.push(hint(world.claim(&a, &name)));
    hints.extend(world.events(&a).iter().map(Event::line));
    assert_eq!(hints.len(), 8, "{hints:?}");
    assert!(hints.iter().all(|one| !one.contains("zebra")), "{hints:?}");
}
