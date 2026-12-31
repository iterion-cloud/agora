//! A name means the same thing when the agent gives it back.

use agora::names::{Labels, People, address, party, who};
use agora_contract::{
    ids::{ChannelLabel, ChannelName, LogId, Party, Session},
    message::Identity,
};
use serde_json::json;
use std::collections::BTreeMap;

fn log(start: &str) -> LogId {
    format!("{start:0<32}").try_into().unwrap()
}
fn name(name: &str) -> ChannelName {
    name.try_into().unwrap()
}
fn label(label: &str) -> ChannelLabel {
    label.try_into().unwrap()
}

#[test]
fn a_label_never_changes_hands() {
    let (mut labels, none) = (Labels::default(), BTreeMap::new());
    let mut give = |start: &str, to: &str| labels.give(&log(start), &name(to), &none).to_string();
    assert_eq!(give("3f2b1", "room"), "room");
    assert_eq!(give("3f2b2", "room"), "room.3f2b");
    assert_eq!(give("3f2b3", "room"), "room.3f2b3");
    assert_eq!(give("77", "room"), "room.7700");
    // The first one takes another name, and nobody gets the old one.
    assert_eq!(give("3f2b1", "hall"), "hall");
    assert_eq!(give("88", "room"), "room.8800");
    assert_eq!(give("88", "hall"), "hall.8800");
    // It comes back to the name it had.
    assert_eq!(give("3f2b1", "room"), "room");
    for (one, of) in [("room", "3f2b1"), ("hall", "3f2b1"), ("room.8800", "88")] {
        assert_eq!(labels.find(&label(one)), Some(&log(of)));
    }
    assert_eq!(labels.find(&label("room.9999")), None);
}

/// The settings of the owner mean one channel by a name, and another one takes that name.
#[test]
fn the_file_keeps_its_names() {
    let file = BTreeMap::from([(label("room"), log("aa")), (label("hall.bb00"), log("aa"))]);
    let mut labels = Labels::default();
    assert_eq!(labels.give(&log("bb"), &name("room"), &file), label("room.bb00"));
    assert_eq!(labels.give(&log("bb"), &name("hall"), &file), label("hall"));
    assert_eq!(labels.give(&log("aa"), &name("room"), &file), label("room"));
    assert_eq!(labels.give(&log("bb1"), &name("hall"), &file), label("hall.bb10"));
}

fn person(start: &str) -> Identity {
    Identity::Person(format!("{start:0<32}").try_into().unwrap())
}
fn agent(start: &str) -> Identity {
    Identity::Agent(format!("{start:0<32}").try_into().unwrap())
}
fn people() -> People {
    let id = |start: &str| format!("{start:0<32}");
    let known = json!({
        "camille": {"person": id("c1"), "agents": {"helper": id("a1")}},
        // A name that looks like the start of an identifier.
        "deadbeef": {"person": id("d1")},
    });
    serde_json::from_value(known).unwrap()
}
fn called(text: &str) -> Party {
    text.try_into().unwrap()
}

#[test]
fn everyone_has_one_name() {
    let people = people();
    let all = [
        person("c1"),
        agent("a1"),
        person("d1"),
        person("1234567890"),
        agent("deadbeef1"),
        // Someone chose an identifier that starts like another one.
        agent("1111111122"),
        person("1111111123"),
    ];
    let names = [
        "camille",
        "camille/helper",
        "deadbeef",
        "12345678",
        "deadbeef1",
        "1111111122",
        "1111111123",
    ];
    let whole = |one: &Identity| match one {
        Identity::Person(id) => id.to_string(),
        Identity::Agent(id) => id.to_string(),
    };
    for (one, name) in all.iter().zip(names) {
        assert_eq!(address(one, &people, &all).as_str(), name);
        // All of its identifier was its name before it was compared with the others.
        for name in [name, &whole(one)] {
            assert_eq!(who(&called(name), &people, &all), Some((one.clone(), None)), "{name}");
        }
    }
    // The start of two identifiers is nobody, and so is a name that the owner did not give.
    for name in ["11111111", "11111111221", "camille/other", "helper", "nobody", "123456789"] {
        assert_eq!(who(&called(name), &people, &all), None, "{name}");
    }
    let session = Session::try_from("review-0a1b").unwrap();
    let whole = party(&address(&all[1], &people, &all), Some(&session));
    assert_eq!(whole.as_str(), "camille/helper:review-0a1b");
    assert_eq!(who(&whole, &people, &all), Some((agent("a1"), Some(session))));
    assert_eq!(party(&address(&all[0], &people, &all), None).as_str(), "camille");
    assert_eq!(who(&called("camille:review-0a1b"), &people, &all), None);
}
