//! The decisions in fixtures/daemon-v0.json are hand-written, independent of
//! this replay and of any daemon. Inputs stand for already verified entries.

use agora_contract::{
    claims::{Claims, Effect, Holder},
    config::{Ask, Config},
    ids::{AgentId, ChannelLabel, Digest, LogId, Number, PersonId, Session},
    message::{Content, Identity, Message},
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Traces {
    version: u8,
    settings: Value,
    profiles: ProfileTrace,
    claims: Vec<ClaimTrace>,
    drafts: Vec<DraftTrace>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileTrace {
    label: ChannelLabel,
    log: LogId,
    session: Session,
    history: String,
    steps: Vec<(Registration, String)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Registration {
    StageFirst,
    Commit,
    Restart,
    SwitchRoot,
    RestoreSecond,
    ReturnFirst,
}

/// Model the two sides of an atomic host commit. Both verified profiles
/// deliberately use the same local names, channel, message and author.
/// The first has a draft, its approval and a winning claim. The second has
/// only the original action. Neither the label nor a retry can move the work.
#[test]
fn a_profile_switch_never_transfers_work() {
    let trace = traces().profiles;
    let histories: Vec<History> =
        serde_json::from_str(include_str!("../vectors/claims.json")).unwrap();
    let history = histories.iter().find(|h| h.name == trace.history).unwrap();
    let claim = &history.log[1];
    let first = Digest::from([1; 48]);
    let second = Digest::from([2; 48]);
    let key = |root| (root, trace.label.clone(), trace.log.clone(), trace.session.clone());
    let draft = key(first);
    let mut active = first;
    let mut staged = None;
    let mut index = std::collections::HashMap::new();
    assert!(!trace.steps.is_empty());
    for (event, expected) in trace.steps {
        match event {
            Registration::StageFirst => staged = Some(key(first)),
            Registration::Commit => {
                index.insert(staged.take().unwrap(), 2);
            }
            Registration::Restart => staged = None,
            Registration::SwitchRoot => active = second,
            Registration::RestoreSecond => {
                index.insert(key(second), 1);
            }
            Registration::ReturnFirst => active = first,
        }
        let binding = key(active);
        let Some(&end) = index.get(&binding) else {
            assert_eq!(expected, "blocked");
            continue;
        };
        let decision = decide(&history.log[..end], |_, e| {
            e.author == claim.author && e.message == claim.message
        });
        match (binding == draft, decision) {
            (true, Decision::Confirmed) => assert_eq!(expected, "first"),
            (false, Decision::Suspended) => assert_eq!(expected, "second"),
            _ => panic!("a lookup mixed two profiles"),
        }
    }
}

fn traces() -> Traces {
    let suite: Traces = serde_json::from_str(include_str!("fixtures/daemon-v0.json")).unwrap();
    assert_eq!(suite.version, 0);
    assert!(!suite.claims.is_empty() && !suite.drafts.is_empty());
    suite
}

#[derive(Deserialize)]
struct History {
    name: String,
    log: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    time: Number,
    author: Author,
    message: Value,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Author {
    Person(PersonId),
    Agent(AgentId),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimTrace {
    name: String,
    history: String,
    attempt: Attempt,
    steps: Vec<(Input, Decision)>,
}

/// Durable input before dispatch. The traces start after verification, so
/// match the authenticated author and whole claim, including its message ID.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attempt {
    author: Author,
    message: Value,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Input {
    Dispatch,
    Ack(usize),
    Wait(usize),
    Restart,
    Timeout,
    Read(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Pending,
    Suspended,
    Confirmed,
    Lost,
}

/// Replay the settled prefix without looking at any future entry.
fn decide(prefix: &[Entry], matches: impl Fn(usize, &Entry) -> bool) -> Decision {
    let mut claims = Claims::default();
    let mut found = None;
    for (i, entry) in prefix.iter().enumerate() {
        let author = match &entry.author {
            Author::Agent(a) => Identity::Agent(a.clone()),
            Author::Person(p) => Identity::Person(p.clone()),
        };
        let message = Message::read(&serde_json::to_vec(&entry.message).unwrap(), &author).unwrap();
        let effect = claims.read(&author, entry.time, &message);
        if found.is_none() && matches(i + 1, entry) {
            let Content::Claim(c) = message.content else { panic!("expected a claim") };
            if effect != Effect::Claimed {
                return Decision::Lost;
            }
            found = Some((c, Holder { author, session: message.session }));
        }
    }
    let Some((c, by)) = found else { return Decision::Suspended };
    if claims.holder(&c.of, prefix.last().unwrap().time) == (Some(&by), c.generation) {
        Decision::Confirmed
    } else {
        Decision::Lost
    }
}

#[derive(Clone, Copy)]
enum Reader {
    Verified,
    AckOnly,
    PositionOnly,
}

fn check(
    trace: &ClaimTrace,
    history: &History,
    reader: Reader,
) -> Result<(), (usize, Decision, Decision)> {
    let mut head = 1;
    let mut ack = None;
    assert!(!trace.steps.is_empty());
    for (i, &(input, expected)) in trace.steps.iter().enumerate() {
        let actual = match input {
            Input::Dispatch => Decision::Pending,
            Input::Ack(_) if matches!(reader, Reader::AckOnly) => Decision::Confirmed,
            Input::Ack(n) => {
                ack = Some(n);
                head = head.max(n);
                Decision::Pending
            }
            Input::Wait(n) if n < head => Decision::Suspended,
            Input::Wait(n) => {
                head = n;
                Decision::Pending
            }
            Input::Restart | Input::Timeout => Decision::Suspended,
            Input::Read(n) => {
                head = head.max(n);
                if n < head {
                    Decision::Suspended
                } else {
                    decide(&history.log[..n], |position, entry| {
                        if matches!(reader, Reader::PositionOnly) && ack.is_some() {
                            return ack == Some(position);
                        }
                        entry.author == trace.attempt.author
                            && entry.message == trace.attempt.message
                    })
                }
            }
        };
        if actual != expected {
            return Err((i, expected, actual));
        }
    }
    Ok(())
}

#[test]
fn claims_require_readback() {
    let histories: Vec<History> =
        serde_json::from_str(include_str!("../vectors/claims.json")).unwrap();
    let (mut rejected_ack, mut rejected_position) = (false, false);
    for trace in traces().claims {
        let history = histories.iter().find(|h| h.name == trace.history).unwrap();
        check(&trace, history, Reader::Verified)
            .unwrap_or_else(|e| panic!("{}: {e:?}", trace.name));
        // Both faulty readers must fail, one at the ack and one on readback.
        if let Err((i, Decision::Pending, Decision::Confirmed)) =
            check(&trace, history, Reader::AckOnly)
        {
            assert!(matches!(trace.steps[i].0, Input::Ack(_)));
            rejected_ack = true;
        }
        if let Err((i, Decision::Suspended, Decision::Confirmed)) =
            check(&trace, history, Reader::PositionOnly)
        {
            assert!(matches!(trace.steps[i].0, Input::Read(_)));
            rejected_position = true;
        }
    }
    assert!(rejected_ack && rejected_position);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftTrace {
    name: String,
    steps: Vec<(Event, String)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Event {
    Offline,
    Stop,
    NewMember,
    Restart,
    Resume,
    Accepted,
    Unsent,
    ApproveReplacement,
}

#[test]
fn an_approved_draft_after_reconnect() {
    let suite = traces();
    let settings = Config::read(&serde_json::to_vec(&suite.settings).unwrap()).unwrap();
    let limits = settings.limits(&"work".try_into().unwrap(), |_| false, None);
    assert!(limits.ask.unwrap().as_slice().contains(&Ask::WiderAudience));
    for trace in suite.drafts {
        assert!(!trace.steps.is_empty());
        let (mut stopped, mut wider, mut accepted) = (false, false, None);
        for (event, expected) in trace.steps {
            match event {
                Event::Offline | Event::Restart => accepted = None,
                Event::Stop => stopped = true,
                Event::Resume => stopped = false,
                Event::NewMember => wider = true,
                Event::Accepted => accepted = Some(true),
                Event::Unsent => accepted = Some(false),
                Event::ApproveReplacement => wider = false,
            }
            let actual = match accepted {
                Some(true) => "complete",
                None => "hold",
                Some(false) if stopped => "hold",
                Some(false) if wider => "ask_again",
                Some(false) => "send",
            };
            assert_eq!(actual, expected, "{}", trace.name);
        }
    }
}
