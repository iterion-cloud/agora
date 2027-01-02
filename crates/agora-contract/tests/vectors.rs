//! Every vector, through the types and through the schema. A failure names its
//! vector on a line that starts with `VECTOR`: `scripts/mutants.py` reads it.

use agora_contract::{
    Malformed,
    claims::{Claims, Effect, Holder},
    config::{self, Active, Arriving, Config, Home, Limits, Project},
    directory::{self, Checkpoint, Directory, Line, Statement},
    frame::{self, Envelope, Frame, Header},
    harness,
    ids::{
        AccountId, Address, AgentId, ChannelLabel, DeviceId, Digest, EntryNumber, Folder, Harness,
        Key, LogId, MessageName, Model, Number, Party, Payload, PersonId, Program, Role, Session,
    },
    message::{
        Approval, Content, Identity, Introduction, Language, Message, Reference, Rejected, Scope,
        tidy,
    },
    policy::{self, Change, InForce, Invited, Leaver, Policy},
    relay::{self, BadPage, Chain, Cursor, Entry, Kind, Progress},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use jsonschema::Validator;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
    fs,
    path::Path,
};

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef\
    0123456789abcdef0123456789abcdef0123456789abcdef";

fn file(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn vectors<T: serde::de::DeserializeOwned>(name: &str) -> T {
    serde_json::from_str(&file(&format!("vectors/{name}"))).unwrap()
}

fn schema(name: &str) -> Value {
    let schema = serde_json::from_str(&file(&format!("schemas/{name}"))).unwrap();
    if let Err(e) = jsonschema::draft202012::meta::validate(&schema) {
        panic!("{name}: {e}");
    }
    schema
}

/// The failures of one run, all of them shown before the test fails.
#[derive(Default)]
struct Failures(usize);

impl Failures {
    fn same<T: PartialEq + Debug>(&mut self, name: &str, what: &str, got: T, want: T) {
        if got != want {
            println!("VECTOR {name}: {what}: got {got:?}, want {want:?}");
            self.0 += 1;
        }
    }

    fn done(self) {
        assert_eq!(self.0, 0, "vectors that fail");
    }
}

#[derive(Deserialize)]
struct Case {
    name: String,
    #[serde(rename = "type")]
    of: Option<String>,
    author: Option<String>,
    document: Option<Value>,
    text: Option<String>,
    base64: Option<String>,
    verdict: String,
    blind: Option<String>,
    reads_as: Option<Value>,
}

impl Case {
    fn bytes(&self) -> Vec<u8> {
        match (&self.document, &self.text, &self.base64) {
            (Some(d), None, None) => serde_json::to_vec(d).unwrap(),
            (None, Some(t), None) => t.clone().into_bytes(),
            (None, None, Some(b)) => STANDARD.decode(b).unwrap(),
            _ => panic!("{}: a vector has one document", self.name),
        }
    }

    /// The schema agrees with the types, or the vector says why it does not.
    fn check_schema(&self, validator: &Validator, failures: &mut Failures) {
        // Bytes that are not one JSON document have nothing to show a schema.
        let parsed = serde_json::from_slice::<Value>(&self.bytes()).ok();
        let want = (self.verdict == "ok") != (self.blind.is_some() && parsed.is_some());
        let seen = parsed.is_some_and(|v| validator.is_valid(&v));
        failures.same(&self.name, "schema", seen, want);
    }

    /// What was read is what the vector says, not only what can be read again.
    fn check_meaning(&self, back: &Value, failures: &mut Failures) {
        let want = self.reads_as.as_ref().or(self.document.as_ref());
        failures.same(&self.name, "reads as", Some(back), want);
    }
}

/// Every schema one rule away from this one, with the rule it lacks. When
/// `names` is true, the keys of this object are field names, not keywords.
fn loosened(node: &Value, at: &str, names: bool) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    match node {
        Value::Object(keys) => {
            for (key, value) in keys {
                let here = format!("{at}/{key}");
                let with = |new: Option<Value>| {
                    let mut less = keys.clone();
                    match new {
                        Some(new) => less.insert(key.clone(), new),
                        None => less.remove(key),
                    };
                    Value::Object(less)
                };
                let kept =
                    ["$schema", "$id", "$defs", "title", "description", "properties", "then"];
                if if names { value == &json!(false) } else { !kept.contains(&key.as_str()) } {
                    out.push((here.clone(), with(None)));
                }
                let names = !names && ["$defs", "properties"].contains(&key.as_str());
                let inside = loosened(value, &here, names);
                out.extend(inside.into_iter().map(|(rule, less)| (rule, with(Some(less)))));
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                let here = format!("{at}/{}", item.as_str().map_or(i.to_string(), Into::into));
                if items.len() > 1 {
                    let mut less = items.clone();
                    less.remove(i);
                    out.push((here.clone(), less.into()));
                }
                out.extend(loosened(item, &here, false).into_iter().map(|(rule, new)| {
                    let mut less = items.clone();
                    less[i] = new;
                    (rule, less.into())
                }));
            }
        }
        _ => {}
    }
    out
}

/// These rules repeat what the ones beside them already refuse, for people and
/// for the programs that write types from a schema. No document tells them apart.
const SAID_TWICE: [(&str, &str); 9] = [
    ("agora.message.0.json", "/$defs/Address/type"),
    ("agora.message.0.json", "/$defs/Reference/type"),
    ("agora.message.0.json", "/properties/text/type"),
    ("agora.message.0.json", "/required/kind"),
    ("agora.relay.0.json", "/required/kind"),
    ("agora.directory.0.json", "/$defs/Revocation/type"),
    ("agora.directory.0.json", "/required/kind"),
    ("agora.harness.0.json", "/$defs/Outcome/type"),
    ("agora.harness.0.json", "/$defs/Event/type"),
];

/// A rule that no vector needs could leave the schema unseen.
fn every_rule_counts(name: &str, vectors_of: &str) {
    let whole = schema(name);
    let mut documents: BTreeMap<Option<String>, Vec<Value>> = BTreeMap::new();
    for case in vectors::<Vec<Case>>(vectors_of) {
        if let Ok(document) = serde_json::from_slice(&case.bytes()) {
            documents.entry(case.of).or_default().push(document);
        }
    }
    let verdicts = |schema: &Value, of: &Option<String>| -> Option<Vec<bool>> {
        let entry = match of {
            Some(of) => json!({ "$ref": format!("#/$defs/{of}"), "$defs": schema["$defs"] }),
            None => schema.clone(),
        };
        let validator = jsonschema::draft202012::new(&entry).ok()?;
        Some(documents[of].iter().map(|d| validator.is_valid(d)).collect())
    };
    let want: Vec<_> = documents.keys().map(|of| (of, verdicts(&whole, of))).collect();
    let mut failures = Failures::default();
    for (rule, less) in loosened(&whole, "", false) {
        let noticed = want.iter().any(|(of, want)| verdicts(&less, of) != *want);
        let want = !SAID_TWICE.contains(&(name, rule.as_str()));
        failures.same(&format!("{name}{rule}"), "noticed", noticed, want);
    }
    failures.done();
}

#[test]
fn every_rule_counts_in_the_relay_schema() {
    every_rule_counts("agora.relay.0.json", "relay.json");
}

#[test]
fn every_rule_counts_in_the_message_schema() {
    every_rule_counts("agora.message.0.json", "message.json");
}

#[test]
fn every_rule_counts_in_the_frame_schema() {
    every_rule_counts("agora.frame.0.json", "frame-headers.json");
}

#[test]
fn every_rule_counts_in_the_directory_schema() {
    every_rule_counts("agora.directory.0.json", "directory-lines.json");
}

#[test]
fn every_rule_counts_in_the_policy_schema() {
    every_rule_counts("agora.policy.0.json", "policies.json");
}

#[test]
fn every_rule_counts_in_the_harness_schema() {
    every_rule_counts("agora.harness.0.json", "harness.json");
}

#[test]
fn every_rule_counts_in_the_config_schema() {
    every_rule_counts("agora.config.0.json", "configs.json");
}

/// Whether the types and one part of a schema agree on a text.
struct Texts {
    schema: Validator,
    types: fn(&str) -> bool,
}

impl Texts {
    fn new(schema_name: &str, at: &str, types: fn(&str) -> bool) -> Self {
        let schema = schema(schema_name);
        let part = schema.pointer(at).unwrap_or_else(|| panic!("{schema_name} has no {at}"));
        Self { schema: jsonschema::draft202012::new(part).unwrap(), types }
    }

    fn same(&self, failures: &mut Failures, name: &str, text: &str) {
        let shown = text.escape_unicode().take(120).collect::<String>();
        let seen = self.schema.is_valid(&text.into());
        failures.same(name, &format!("schema: {shown}"), seen, (self.types)(text));
    }
}

fn message_with(change: impl FnOnce(&mut Value)) -> bool {
    let mut note = json!({ "format": "agora.message/0", "id": "0".repeat(32), "kind": "note",
        "text": "a", "session": "a-0000" });
    change(&mut note);
    let author = agent("00000000000000000000000000000001");
    Message::read(&serde_json::to_vec(&note).unwrap(), &author).is_ok()
}

/// A pattern can lose one character and keep every vector. So each character
/// there is goes through the types and the schema.
#[test]
fn every_character_of_a_text() {
    let read = |text: &str| message_with(|note| note["text"] = text.into());
    let texts = Texts::new("agora.message.0.json", "/properties/text", read);
    let mut failures = Failures::default();
    let (mut seen, mut refused): (Vec<char>, Vec<char>) = (Vec::new(), Vec::new());
    for chunk in ('\0'..=char::MAX).collect::<Vec<_>>().chunks(500) {
        let text = |chars: &[char]| chars.iter().flat_map(|c| ['x', *c]).collect::<String>();
        // One look for all of them, then one each when a reader refuses.
        if read(&text(chunk)) {
            seen.extend(chunk);
        } else {
            for c in chunk {
                if read(&text(&[*c])) { seen.push(*c) } else { refused.push(*c) }
            }
        }
    }
    for chunk in seen.chunks(500) {
        let text: String = chunk.iter().flat_map(|c| ['x', *c]).collect();
        texts.same(&mut failures, "characters that both accept", &text);
    }
    for c in refused {
        texts.same(&mut failures, "a character that both refuse", &format!("x{c}x"));
    }
    // What a character without a shape may follow.
    let marks = "\u{200c}\u{200d}\u{200e}\u{200f}\u{61c}\u{fe0e}\u{fe0f}";
    let spaces = ('\0'..=char::MAX).filter(|c| c.is_whitespace());
    for before in marks.chars().chain(spaces).chain(['x', '\u{2764}']) {
        for mark in marks.chars() {
            texts.same(&mut failures, "a mark at the start", &format!("{mark}x"));
            texts.same(&mut failures, "a mark in its place", &format!("x{before}{mark}x"));
        }
    }
    failures.done();
}

/// Python has no `\u{…}`: a pattern holds the character itself.
#[test]
fn no_pattern_is_for_javascript_alone() {
    let mut failures = Failures::default();
    let all = fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/schemas")).unwrap();
    for path in all.map(|one| one.unwrap().path()) {
        let has = fs::read_to_string(&path).unwrap().contains(r"\\u{");
        failures.same(&path.display().to_string(), "has `\\u{`", has, false);
    }
    failures.done();
}

#[test]
fn every_character_of_a_folder() {
    let at = "/$defs/Config/properties/limits/properties/projects/propertyNames";
    let read = |text: &str| Folder::try_from(text).is_ok();
    let texts = Texts::new("agora.config.0.json", at, read);
    let mut failures = Failures::default();
    let (seen, refused): (Vec<char>, Vec<char>) =
        ('\0'..=char::MAX).partition(|c| read(&format!("~/a{c}b")));
    for chunk in seen.chunks(500) {
        let text = format!("~/a{}", chunk.iter().collect::<String>());
        texts.same(&mut failures, "characters that both accept", &text);
    }
    for c in refused {
        texts.same(&mut failures, "a character that both refuse", &format!("~/a{c}b"));
    }
    failures.done();
}

/// The same for every other text: each character of a good one is replaced,
/// removed and doubled.
#[test]
fn every_character_of_a_short_text() {
    fn shape<T: for<'a> TryFrom<&'a str>>(s: &str) -> bool {
        T::try_from(s).is_ok()
    }
    let (relay, message) = ("agora.relay.0.json", "agora.message.0.json");
    let kind = |s: &str| message_with(|note| note["kind"] = s.into());
    type Reads = fn(&str) -> bool;
    let frame = "agora.frame.0.json";
    let directory = "agora.directory.0.json";
    let harness = "agora.harness.0.json";
    let signer = |s: &str| directory::Signer::try_from(s.to_owned()).is_ok();
    let cases: [(&str, &str, Reads, &str); 25] = [
        (directory, "/$defs/Id", shape::<LogId>, "0123456789abcdef0123456789abcdef"),
        (directory, "/$defs/Digest", |s| Digest::try_from(s.to_owned()).is_ok(), DIGEST),
        (directory, "/$defs/Signers/items", signer, "0123456789abcdef0123456789abcdef"),
        (directory, "/$defs/Signers/items", signer, "organisation"),
        (directory, "/$defs/Signers/items", signer, "recovery"),
        (relay, "/$defs/Id", shape::<LogId>, "0123456789abcdef0123456789abcdef"),
        (message, "/$defs/Id", shape::<PersonId>, "0123456789abcdef0123456789abcdef"),
        (relay, "/$defs/Digest", |s| Digest::try_from(s.to_owned()).is_ok(), DIGEST),
        (frame, "/$defs/Id", shape::<LogId>, "0123456789abcdef0123456789abcdef"),
        (frame, "/$defs/Digest", |s| Digest::try_from(s.to_owned()).is_ok(), DIGEST),
        (relay, "/$defs/Account", shape::<AccountId>, "aZ0-_"),
        (message, "/$defs/Session", shape::<Session>, "ab-0-7k3q"),
        (message, "/$defs/Introduction/properties/role", shape::<Role>, "Az09 _'’-é"),
        (harness, "/$defs/Join/properties/role", shape::<Role>, "Az09 _'’-é"),
        (message, "/$defs/Introduction/properties/harness", shape::<Harness>, "Az0 ._-9"),
        (message, "/$defs/Introduction/properties/model", shape::<Model>, "Az0._/:-9"),
        (message, "/properties/kind", kind, "ab-z"),
        (harness, "/$defs/Channel/properties/channel", shape::<ChannelLabel>, "ab-0.09af"),
        ("agora.config.0.json", "/$defs/Channel", shape::<ChannelLabel>, "ab-0.09af"),
        (harness, "/$defs/MessageName", shape::<MessageName>, "ab-0.09af#19"),
        (harness, "/$defs/MessageName", shape::<MessageName>, "ab#20.19"),
        (harness, "/$defs/Address", shape::<Address>, "a0.b-c/9"),
        (harness, "/$defs/Party", shape::<Party>, "a0/b:ab-0-7k3q"),
        (harness, "/$defs/Send/properties/key", shape::<Key>, "a0-9"),
        (relay, "/$defs/Payload", |s| Payload::try_from(s.to_owned()).is_ok(), "az09+/AZ"),
    ];
    let mut failures = Failures::default();
    for (schema, at, types, good) in cases {
        let texts = Texts::new(schema, at, types);
        let name = format!("{schema}{at}");
        let chars: Vec<char> = good.chars().collect();
        for i in 0..chars.len() {
            let (start, end) = (&chars[..i], &chars[i + 1..]);
            let with = |new: &[char]| [start, new, end].concat().into_iter().collect::<String>();
            texts.same(&mut failures, &name, &with(&[]));
            texts.same(&mut failures, &name, &with(&[chars[i], chars[i]]));
            for c in
                ('\0'..='\u{ff}').chain(['\u{130}', '\u{17f}', '\u{212a}', '\u{660}', '\u{ff10}'])
            {
                texts.same(&mut failures, &name, &with(&[c]));
            }
        }
    }
    failures.done();
}

fn agent(id: &str) -> Identity {
    Identity::Agent(AgentId::try_from(id).unwrap())
}

fn person(id: &str) -> Identity {
    Identity::Person(PersonId::try_from(id).unwrap())
}

/// Reads a document as one type, and writes it back.
fn relay_type(name: &str, bytes: &[u8]) -> Result<Value, Malformed> {
    macro_rules! types {
        ($($t:ident)*) => {
            match name {
                $(stringify!($t) => relay::read::<relay::$t>(bytes)
                    .map(|v| serde_json::to_value(v).unwrap()),)*
                _ => panic!("no type is named {name}"),
            }
        };
    }
    types!(Append Appended Page Wait Ready Versions Relay CreateLog Log Logs Grant Access Publish
        Stock Take Taken Refusal)
}

#[test]
fn relay_documents() {
    let schema = schema("agora.relay.0.json");
    let cases: Vec<Case> = vectors("relay.json");
    let mut failures = Failures::default();
    let mut read = BTreeSet::new();
    for case in &cases {
        let of = case.of.as_deref().unwrap();
        let validator = jsonschema::draft202012::new(
            &json!({ "$ref": format!("#/$defs/{of}"), "$defs": schema["$defs"] }),
        )
        .unwrap();
        case.check_schema(&validator, &mut failures);
        match relay_type(of, &case.bytes()) {
            Ok(back) => {
                read.insert(of);
                failures.same(&case.name, "types", "ok", &case.verdict);
                case.check_meaning(&back, &mut failures);
            }
            Err(_) => failures.same(&case.name, "types", "malformed", &case.verdict),
        }
    }
    for r in relay::ROUTES {
        for t in [r.request, r.answer].into_iter().flatten() {
            assert!(read.contains(t), "no vector reads a {t}, which {} {} uses", r.method, r.path);
        }
    }
    failures.done();
}

#[test]
fn cursors() {
    #[derive(Deserialize)]
    struct Step {
        page: Value,
        verdict: String,
        then: Number,
    }
    #[derive(Deserialize)]
    struct Reading {
        name: String,
        after: Number,
        saw: Number,
        pages: Vec<Step>,
    }
    let mut failures = Failures::default();
    for c in vectors::<Vec<Reading>>("cursors.json") {
        let mut cursor = Cursor::new(c.after);
        cursor.saw(c.saw);
        for step in c.pages {
            let page = relay::read(&serde_json::to_vec(&step.page).unwrap()).unwrap();
            let got = match cursor.page(&page) {
                Ok(Progress::CaughtUp) => "caught up",
                Ok(Progress::More) => "more",
                Ok(Progress::Behind) => "behind",
                Err(BadPage::Hole) => "hole",
                Err(BadPage::Last) => "last",
            };
            failures.same(&c.name, "page", got, &step.verdict);
            failures.same(&c.name, "after it", cursor.after(), step.then);
        }
    }
    failures.done();
}

/// The two limits apply to single requests and pages. Neither bounds the
/// number of positions a device can follow or the length of one history.
#[test]
fn wait_and_page_boundaries() {
    let entries: Vec<_> = (1..=257).map(|i| json!({"number": i, "emptied": true})).collect();
    let read = |rows: &[Value]| {
        let body = json!({"entries": rows, "last": 257});
        relay::read::<relay::Page>(&serde_json::to_vec(&body).unwrap())
    };
    for n in 255..=257 {
        let after: BTreeMap<_, _> = (1..=n).map(|i| (format!("{i:032x}"), i)).collect();
        let wait = serde_json::to_vec(&json!({"after": after})).unwrap();
        let wait = relay::read::<relay::Wait>(&wait);
        let page = read(&entries[..n]);
        if n == 257 {
            assert!(wait.is_err());
            assert!(page.is_err());
            continue;
        }
        assert_eq!(wait.unwrap().after.len(), n);
        let mut cursor = Cursor::new(Number::default());
        assert_eq!(cursor.page(&page.unwrap()), Ok(Progress::More));
        assert_eq!(cursor.after().get(), n as u64);
        assert_eq!(cursor.page(&read(&entries[n..]).unwrap()), Ok(Progress::CaughtUp));
        assert_eq!(cursor.after().get(), 257);
    }
}

/// Too heavy for a vector file: `relay.rs` counts the payload of a page once
/// decoded.
#[test]
fn the_weight_of_a_page() {
    const MIB: usize = 1024 * 1024;
    let page = |sizes: &[usize]| {
        let entry = |(i, size): (usize, &usize)| {
            json!({ "number": i + 1, "time": 1, "device": "0".repeat(32), "request": "0".repeat(32),
                "kind": "note", "cites": { "number": 0, "digest": "0".repeat(96) },
                "payload": STANDARD.encode(vec![7; *size]) })
        };
        let entries: Vec<Value> = sizes.iter().enumerate().map(entry).collect();
        let body = json!({ "entries": entries, "last": sizes.len() });
        relay::read::<relay::Page>(&serde_json::to_vec(&body).unwrap()).is_ok()
    };
    let mut failures = Failures::default();
    failures.same("page of 8 MiB", "types", page(&[MIB; 8]), true);
    failures.same("page of 8 MiB and a byte", "types", page(&[MIB * 4, MIB * 4, 1]), false);
    failures.same("page of one large entry", "types", page(&[MIB * 8 + 1]), true);
    failures.done();
}

/// The strict reader refuses this too. The type has to refuse it alone, for
/// whoever reads it with serde.
#[test]
fn an_entry_is_not_emptied_by_halves() {
    let page = json!({ "entries": [{ "number": 5, "emptied": false }], "last": 6 });
    let mut failures = Failures::default();
    let read = serde_json::from_value::<relay::Page>(page).is_ok();
    failures.same("page read by serde alone, emptied is false", "types", read, false);
    failures.done();
}

#[test]
fn chain() {
    #[derive(Deserialize)]
    struct Digests {
        log: LogId,
        origin: String,
        entries: Vec<Entry>,
        digests: Vec<String>,
    }
    let v: Digests = vectors("chain.json");
    let mut failures = Failures::default();
    let mut chain = Chain::start(&v.log);
    failures.same("chain, empty log", "digest", chain.position().digest.to_string(), v.origin);
    assert_eq!(v.entries.len(), v.digests.len());
    for (entry, want) in v.entries.iter().zip(v.digests) {
        let name = format!("chain, entry {}", entry.number.get());
        let mut resumed = Chain::resume(chain.position());
        let at = chain.read(entry).unwrap();
        failures.same(&name, "digest", at.digest.to_string(), want);
        failures.same(&name, "number", at.number, entry.number.into());
        failures.same(&name, "resumed", resumed.read(entry), Ok(at));
        failures.same("chain, entry read twice", "hole", chain.read(entry).is_err(), true);
        failures.same("chain, entry read twice", "position", chain.position(), at);
    }
    failures.done();
}

#[test]
fn frame_headers() {
    let schema = schema("agora.frame.0.json");
    let mut failures = Failures::default();
    for case in vectors::<Vec<Case>>("frame-headers.json") {
        let of = case.of.as_deref().unwrap();
        let validator = jsonschema::draft202012::new(
            &json!({ "$ref": format!("#/$defs/{of}"), "$defs": schema["$defs"] }),
        )
        .unwrap();
        case.check_schema(&validator, &mut failures);
        let kind: Kind = serde_json::from_value(of.to_lowercase().into()).unwrap();
        match Header::read(kind, &case.bytes()) {
            Ok(header) => {
                failures.same(&case.name, "types", "ok", &case.verdict);
                failures.same(&case.name, "kind", header.kind(), kind);
                let back = serde_json::from_slice(&header.write()).unwrap();
                case.check_meaning(&back, &mut failures);
            }
            Err(e) => failures.same(&case.name, "types", e.as_str(), &case.verdict),
        }
    }
    failures.done();
}

/// Bytes a vector gives by pieces, so that a signature takes no room.
#[derive(Deserialize)]
#[serde(untagged)]
enum Piece {
    Base64(String),
    Byte { byte: u8, times: usize },
    Repeat { repeat: String, size: usize },
}

fn joined(pieces: Vec<Piece>) -> Vec<u8> {
    pieces
        .into_iter()
        .flat_map(|p| match p {
            Piece::Base64(b) => STANDARD.decode(b).unwrap(),
            Piece::Byte { byte, times } => vec![byte; times],
            Piece::Repeat { repeat, size } => {
                STANDARD.decode(repeat).unwrap().into_iter().cycle().take(size).collect()
            }
        })
        .collect()
}

#[test]
fn frames() {
    #[derive(Deserialize)]
    struct Vector {
        name: String,
        log: LogId,
        entry: Value,
        verdict: String,
        data: Option<String>,
        header: Option<Value>,
        content: Option<String>,
        signed: Option<String>,
        #[serde(default)]
        same_bytes: bool,
    }
    let mut failures = Failures::default();
    let mut reasons = BTreeSet::new();
    for mut v in vectors::<Vec<Vector>>("frames.json") {
        let payload = joined(serde_json::from_value(v.entry["payload"].take()).unwrap());
        v.entry["payload"] = STANDARD.encode(payload).into();
        let entry: Entry = serde_json::from_value(v.entry).unwrap();
        let bytes = |b: &Option<String>| STANDARD.decode(b.as_ref().unwrap()).unwrap();
        let envelope = Envelope {
            log: &v.log,
            device: &entry.device,
            request: &entry.request,
            cites: entry.cites,
        };
        reasons.insert(v.verdict.clone());
        let read = if entry.kind == Kind::Note {
            let data = bytes(&v.data);
            let read = frame::read_note(&v.log, &entry, &data);
            if v.same_bytes
                && let Ok(header) = &read
            {
                failures.same(&v.name, "bound", envelope.note(header.directory), data);
            }
            read
        } else {
            let read = Frame::read(&v.log, &entry);
            if v.verdict == "ok"
                && let Ok(frame) = &read
            {
                failures.same(&v.name, "content", frame.content, &bytes(&v.content)[..]);
                failures.same(&v.name, "signed", &frame.signed, &bytes(&v.signed));
                let draft = envelope.draft(&frame.header, frame.content.to_vec()).unwrap();
                if v.same_bytes {
                    failures.same(&v.name, "to sign", draft.to_sign(), &frame.signed[..]);
                    let sealed = draft.seal(frame.signature).unwrap();
                    let same = (&sealed.payload, sealed.kind, sealed.request, sealed.cites);
                    let want = (&entry.payload, entry.kind, entry.request.clone(), entry.cites);
                    failures.same(&v.name, "sealed", same, want);
                }
            }
            read.map(|f| f.header)
        };
        match read {
            Ok(header) => {
                failures.same(&v.name, "reads", "ok", &v.verdict);
                failures.same(&v.name, "kind", header.kind(), entry.kind);
                let back = serde_json::from_slice(&header.write()).unwrap();
                failures.same(&v.name, "header", Some(back), v.header);
            }
            Err(e) => failures.same(&v.name, "reads", e.as_str(), &v.verdict),
        }
    }
    for r in frame::Rejected::ALL {
        assert!(reasons.contains(r.as_str()), "no vector is refused as {}", r.as_str());
    }
    failures.done();
}

/// Each reader takes its own kinds only.
#[test]
fn a_note_is_not_read_as_a_frame() {
    let v: Value = vectors::<Vec<Value>>("frames.json").swap_remove(0);
    let mut entry = v["entry"].clone();
    entry["payload"] = entry["payload"][0].take();
    let log = LogId::try_from(v["log"].as_str().unwrap()).unwrap();
    let mut failures = Failures::default();
    let note: Entry = serde_json::from_value(entry.clone()).unwrap();
    let read = Frame::read(&log, &note).map(|_| ()).map_err(|e| e.as_str());
    failures.same("frame reader, given a note", "reads", read, Err("kind"));
    entry["kind"] = "change".into();
    let change: Entry = serde_json::from_value(entry).unwrap();
    let data = STANDARD.decode(v["data"].as_str().unwrap()).unwrap();
    let read = frame::read_note(&log, &change, &data).map(|_| ()).map_err(|e| e.as_str());
    failures.same("note reader, given a change", "reads", read, Err("kind"));
    failures.done();
}

/// What an author builds passes the same rules on its way out.
#[test]
fn no_frame_leaves_that_readers_would_ignore() {
    let frames: Vec<Value> = vectors("frames.json");
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    let find = |name: &str| frames.iter().find(|v| v["name"] == name).unwrap();
    let entry = &find("frame, welcome")["entry"];
    let log = LogId::try_from(text(&find("frame, welcome")["log"])).unwrap();
    let device = serde_json::from_value(entry["device"].clone()).unwrap();
    let request = serde_json::from_value(entry["request"].clone()).unwrap();
    let cites = |n: u64| {
        let digest = Digest::try_from("0".repeat(96)).unwrap();
        relay::Position { number: Number::try_from(n).unwrap(), digest }
    };
    let envelope = |n| Envelope { log: &log, device: &device, request: &request, cites: cites(n) };
    let header = |name: &str, kind| {
        let header = serde_json::to_vec(&find(name)["header"]).unwrap();
        Header::read(kind, &header).unwrap()
    };
    let content = |name: &str| STANDARD.decode(text(&find(name)["content"])).unwrap();
    let welcome = header("frame, welcome", Kind::Welcome);
    let change = header("frame, change", Kind::Change);
    let mut nobody = welcome.clone();
    let frame::Detail::Welcome { to, .. } = &mut nobody.detail else { unreachable!() };
    to.clear();
    let mut failures = Failures::default();
    let mut refused = |name: &str, n, header: &Header, bytes: Vec<u8>, want: &str| {
        let got = envelope(n).draft(header, bytes).err().map(|e| e.as_str());
        failures.same(&format!("draft, {name}"), "refused", got, Some(want));
    };
    let bytes = content("frame, welcome");
    refused("a welcome for nobody", 2, &nobody, bytes.clone(), "header");
    refused("a welcome before its change", 0, &welcome, bytes.clone(), "position");
    refused("a change that holds a welcome", 2, &change, bytes, "content");
    let note = header("frame, note", Kind::Note);
    refused("a note", 2, &note, content("frame, note"), "kind");
    let join = header("frame, join", Kind::Join);
    refused("a join after an entry", 2, &join, vec![], "position");
    let draft = envelope(2).draft(&change, content("frame, change")).unwrap();
    let short = draft.seal(&[7; frame::SIGNATURE_BYTES - 1]).err().map(|e| e.as_str());
    failures.same("draft, a short signature", "refused", short, Some("signature"));
    failures.done();
}

#[test]
fn directory_lines() {
    let schema = schema("agora.directory.0.json");
    let mut failures = Failures::default();
    for case in vectors::<Vec<Case>>("directory-lines.json") {
        let of = case.of.as_deref().unwrap();
        let validator = jsonschema::draft202012::new(
            &json!({ "$ref": format!("#/$defs/{of}"), "$defs": schema["$defs"] }),
        )
        .unwrap();
        case.check_schema(&validator, &mut failures);
        match Line::read(&case.bytes()) {
            Ok(line) => {
                failures.same(&case.name, "types", "ok", &case.verdict);
                let back = serde_json::from_slice(&line.write()).unwrap();
                case.check_meaning(&back, &mut failures);
            }
            Err(e) => failures.same(&case.name, "types", e.as_str(), &case.verdict),
        }
    }
    failures.done();
}

/// Not a signature: a digest of the key and of what is signed, repeated. The
/// vectors hold the same, so a reader that checks another key or other bytes
/// sees it fail.
fn toy(key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
    let digest = directory::fingerprint(&[key, signed].concat());
    signature.iter().eq(digest.as_bytes().iter().cycle().take(signature.len()))
}

/// Whole directories, line after line.
#[test]
fn directories() {
    #[derive(Deserialize)]
    struct Step {
        kind: Kind,
        device: Option<DeviceId>,
        payload: Vec<Piece>,
        verdict: String,
        settled: bool,
        lines: Number,
        digest: Digest,
        standing: BTreeSet<DeviceId>,
    }
    #[derive(Deserialize)]
    struct History {
        name: String,
        organisation: Digest,
        log: LogId,
        steps: Vec<Step>,
    }
    let entry = |number: usize, kind, payload: Vec<u8>| -> Entry {
        let cites = json!({ "number": 0, "digest": DIGEST });
        serde_json::from_value(json!({ "number": number, "time": 1, "device": "0".repeat(32),
            "request": "0".repeat(32), "kind": kind, "cites": cites,
            "payload": STANDARD.encode(payload) }))
        .unwrap()
    };
    let mut failures = Failures::default();
    let mut reasons = BTreeSet::new();
    for history in vectors::<Vec<History>>("directory.json") {
        let name = &history.name;
        let mut directory = Directory::new(history.organisation, history.log);
        let mut standing: Vec<(EntryNumber, BTreeSet<DeviceId>)> = Vec::new();
        let mut everyone = BTreeSet::new();
        for (i, step) in history.steps.into_iter().enumerate() {
            let mut entry = entry(i + 1, step.kind, joined(step.payload));
            entry.device = step.device.unwrap_or(entry.device);
            let what = format!("line {}", i + 1);
            let before = standing.last().map(|(_, s)| s.clone()).unwrap_or_default();
            let read = directory.read(&entry, toy);
            let verdict = read.as_ref().map_or_else(|e| e.as_str(), |_| "ok");
            failures.same(name, &what, verdict, &step.verdict);
            failures.same(name, &format!("{what}, settled"), directory.settled(), step.settled);
            let want = Checkpoint { lines: step.lines, digest: step.digest };
            failures.same(name, &format!("{what}, digest"), directory.checkpoint(), want);
            if let Ok(Statement::Revocation(_)) = read {
                let gone: BTreeSet<_> = directory.revoked_by(entry.number).cloned().collect();
                let want = before.difference(&step.standing).cloned().collect();
                failures.same(name, &format!("{what}, revokes"), gone, want);
            }
            everyone.extend(step.standing.iter().cloned());
            standing.push((entry.number, step.standing));
            reasons.insert(step.verdict);
        }
        // The answer about a number stays the same, whatever came later.
        for (at, want) in standing {
            let there = |id: &&DeviceId| directory.device(id, at).is_some();
            let got = everyone.iter().filter(there).cloned().collect();
            failures.same(name, &format!("devices at line {}", at.get()), got, want);
        }
        let now = directory.checkpoint();
        failures.same(name, "digest after", directory.digest_after(now.lines), Some(now.digest));
    }
    for r in directory::Rejected::ALL {
        assert!(reasons.contains(r.as_str()), "no line is refused as {}", r.as_str());
    }
    failures.done();
}

/// What a device is known for, and a line written the way it was read.
#[test]
fn a_directory_answers() {
    let history = &vectors::<Vec<Value>>("directory.json")[0];
    let organisation: Digest = serde_json::from_value(history["organisation"].clone()).unwrap();
    let log: LogId = serde_json::from_value(history["log"].clone()).unwrap();
    let mut directory = Directory::new(organisation, log);
    let mut failures = Failures::default();
    let steps = history["steps"].as_array().unwrap();
    for (i, step) in steps.iter().enumerate() {
        let payload = joined(serde_json::from_value(step["payload"].clone()).unwrap());
        let mut fields = Vec::new();
        let mut rest = &payload[..];
        while !rest.is_empty() {
            let (len, more) = rest.split_first_chunk::<8>().unwrap();
            let (field, more) = more.split_at(u64::from_be_bytes(*len) as usize);
            fields.push(field);
            rest = more;
        }
        let entry: Entry = serde_json::from_value(json!({ "number": i + 1, "time": 1,
            "device": "0".repeat(32), "request": "0".repeat(32), "kind": "statement",
            "cites": { "number": 0, "digest": DIGEST }, "payload": STANDARD.encode(&payload) }))
        .unwrap();
        directory.read(&entry, toy).unwrap();
        let line = Line::read(fields[1]).unwrap();
        failures.same("a line written again", "bytes", &line.write()[..], fields[1]);
        let cut = fields.len() - line.by.len();
        let sealed = Line::seal(&line.write(), &fields[2..cut], &fields[cut..]);
        failures.same("a line sealed again", "payload", sealed.as_bytes(), &payload[..]);
        let last = EntryNumber::try_from(i as u64 + 1).unwrap();
        let device = |id: &DeviceId| directory.device(id, last).unwrap();
        match line.statement {
            Statement::Person { person, own, .. } | Statement::Device { person, own, .. } => {
                let d = device(&own.device);
                failures.same("a person's device", "owner", d.owner.person(), &person);
                failures.same("a person's device", "level", d.level, Some(own.level));
                let keys = [Some(d.key.clone()), d.authority.clone()];
                let named = keys.map(|k| k.map(|k| directory::fingerprint(&k)));
                failures.same(
                    "a person's device",
                    "keys",
                    named,
                    [own.key, own.authority].map(Some),
                );
            }
            Statement::Agent { agent, person, device: id, key } => {
                let d = device(&id);
                let owner = directory::Owner::Agent(agent, person);
                failures.same("an agent's device", "owner", &d.owner, &owner);
                failures.same("an agent's device", "key", directory::fingerprint(&d.key), key);
                failures.same("an agent's device", "authority", &d.authority, &None);
            }
            _ => {}
        }
    }
    failures.done();
}

#[test]
fn messages() {
    let validator = jsonschema::draft202012::new(&schema("agora.message.0.json")).unwrap();
    let mut failures = Failures::default();
    for case in vectors::<Vec<Case>>("message.json") {
        case.check_schema(&validator, &mut failures);
        let id = "00000000000000000000000000000001";
        let author = match case.author.as_deref() {
            Some("agent") => agent(id),
            Some("person") => person(id),
            other => panic!("{}: author {other:?}", case.name),
        };
        match (Message::read(&case.bytes(), &author), case.verdict.as_str()) {
            (Ok(m), "ok") if matches!(m.content, Content::Unknown(_)) => {
                let kind =
                    case.reads_as.as_ref().or(case.document.as_ref()).unwrap()["kind"].clone();
                failures.same(
                    &case.name,
                    "kind",
                    &m.content,
                    &Content::Unknown(kind.as_str().unwrap().into()),
                );
                failures.same(&case.name, "not written", m.write(&author).is_err(), true);
            }
            (Ok(m), "ok") => {
                let bytes = m.write(&author).unwrap();
                case.check_meaning(&serde_json::from_slice(&bytes).unwrap(), &mut failures);
            }
            (Ok(_), want) => failures.same(&case.name, "types", "ok", want),
            (Err(e), want) => failures.same(&case.name, "types", e.as_str(), want),
        }
    }
    failures.done();
}

/// A message built in memory passes the same rules on its way out.
#[test]
fn nothing_leaves_that_readers_would_reject() {
    let cases: Vec<Case> = vectors("message.json");
    let note = cases.iter().find(|c| c.name == "note").unwrap();
    let author = agent("00000000000000000000000000000001");
    let mut m = Message::read(&note.bytes(), &author).unwrap();
    m.hops = 200;
    let mut failures = Failures::default();
    failures.same(
        "a message written",
        "refused",
        m.write(&author).err().map(|e| e.as_str()),
        Some("hops"),
    );
    failures.done();
}

#[test]
fn tidy_texts() {
    #[derive(Deserialize)]
    struct Tidy {
        name: String,
        text: String,
        clean: String,
    }
    let mut failures = Failures::default();
    for v in vectors::<Vec<Tidy>>("tidy.json") {
        failures.same(&v.name, "clean", tidy(&v.text), v.clean.clone());
        failures.same(&v.name, "twice", tidy(&v.clean), v.clean);
    }
    failures.done();
}

#[test]
fn claims() {
    #[derive(Deserialize)]
    struct Who {
        agent: Option<AgentId>,
        person: Option<PersonId>,
    }
    impl Who {
        fn identity(self) -> Identity {
            match (self.agent, self.person) {
                (Some(a), None) => Identity::Agent(a),
                (None, Some(p)) => Identity::Person(p),
                _ => panic!("a vector names one author"),
            }
        }
    }
    #[derive(Deserialize)]
    struct Held {
        author: Who,
        session: Option<Session>,
    }
    #[derive(Deserialize)]
    struct Step {
        author: Who,
        time: Number,
        message: Value,
        effect: String,
        holder: Option<Held>,
        generation: u32,
    }
    #[derive(Deserialize)]
    struct History {
        name: String,
        of: Reference,
        log: Vec<Step>,
    }
    let mut failures = Failures::default();
    for history in vectors::<Vec<History>>("claims.json") {
        let mut claims = Claims::default();
        for step in history.log {
            let author = step.author.identity();
            let bytes = serde_json::to_vec(&step.message).unwrap();
            let read = Message::read(&bytes, &author);
            let effect = match read.map(|m| claims.read(&author, step.time, &m)) {
                Err(_) => "refused",
                Ok(Effect::None) => "none",
                Ok(Effect::Duplicate) => "duplicate",
                Ok(Effect::Claimed) => "claimed",
                Ok(Effect::Ignored) => "ignored",
                Ok(Effect::Finished) => "finished",
                Ok(Effect::Late) => "late",
            };
            let holder =
                step.holder.map(|h| Holder { author: h.author.identity(), session: h.session });
            failures.same(&history.name, "effect", effect, &step.effect);
            let (held, generation) = claims.holder(&history.of, step.time);
            failures.same(&history.name, "holder", held, holder.as_ref());
            failures.same(&history.name, "generation", generation, step.generation);
        }
    }
    failures.done();
}

#[test]
fn introduction_lines() {
    #[derive(Deserialize)]
    struct Line {
        language: String,
        session: Session,
        body: Introduction,
        line: String,
    }
    let mut failures = Failures::default();
    for v in vectors::<Vec<Line>>("introductions.json") {
        let language = if v.language == "french" { Language::French } else { Language::English };
        failures.same("introduction lines", "line", v.body.line(language, &v.session), v.line);
    }
    failures.done();
}

/// The prose names every route and every refusal, with its status.
#[test]
fn the_prose_is_complete() {
    let prose = file("../../docs/relay.md");
    for r in relay::ROUTES {
        let row = format!(
            "| `{} {}` | {} | {} |",
            r.method,
            r.path,
            r.request.map_or("—".into(), |t| format!("`{t}`")),
            r.answer.map_or("—".into(), |t| format!("`{t}`")),
        );
        assert!(prose.contains(&row), "docs/relay.md lacks {row}");
    }
    for c in relay::Code::ALL {
        let name = serde_json::to_value(c).unwrap();
        let row = format!("| `{}` | {} |", name.as_str().unwrap(), c.status());
        assert!(prose.contains(&row), "docs/relay.md lacks {row}");
    }
    let prose = file("../../docs/harness.md");
    for t in harness::TOOLS {
        let row = format!("| `{}` | `{}` | `{}` | ", t.name, t.request, t.answer);
        assert!(prose.contains(&row), "docs/harness.md lacks {row}");
    }
    for e in harness::Error::ALL {
        let row = format!("| `{}` | ", serde_json::to_value(e).unwrap().as_str().unwrap());
        assert!(prose.contains(&row), "docs/harness.md lacks {row}");
    }
    // Readers name the first reason that applies: the order is part of the format.
    let ordered = |page: &str, reasons: &[&str]| {
        let whole = file(page);
        let (_, prose) = whole.split_once("## What is refused").unwrap();
        let rows: Vec<_> = reasons.iter().map(|r| prose.find(&format!("| `{r}` | "))).collect();
        assert!(rows.iter().all(Option::is_some) && rows.is_sorted(), "{page}: {rows:?}");
    };
    ordered("../../docs/message.md", &Rejected::ALL.map(Rejected::as_str));
    ordered("../../docs/frame.md", &frame::Rejected::ALL.map(frame::Rejected::as_str));
    ordered("../../docs/directory.md", &directory::Rejected::ALL.map(directory::Rejected::as_str));
    ordered("../../docs/policy.md", &policy::Rejected::ALL.map(policy::Rejected::as_str));
    ordered("../../docs/config.md", &config::Rejected::ALL.map(config::Rejected::as_str));
}

#[test]
fn policies() {
    let validator = jsonschema::draft202012::new(&schema("agora.policy.0.json")).unwrap();
    let mut failures = Failures::default();
    for case in vectors::<Vec<Case>>("policies.json") {
        case.check_schema(&validator, &mut failures);
        match Policy::read(&case.bytes()) {
            Ok(policy) => {
                failures.same(&case.name, "types", "ok", &case.verdict);
                let back = serde_json::from_slice(&policy.write().unwrap()).unwrap();
                case.check_meaning(&back, &mut failures);
            }
            Err(e) => failures.same(&case.name, "types", e.as_str(), &case.verdict),
        }
    }
    failures.done();
}

/// A device of the directory, without what a policy does not look at.
#[derive(Clone, Deserialize)]
struct Someone {
    person: PersonId,
    agent: Option<AgentId>,
}

impl Someone {
    fn owner(self) -> directory::Owner {
        match self.agent {
            Some(agent) => directory::Owner::Agent(agent, self.person),
            None => directory::Owner::Person(self.person),
        }
    }
}

#[test]
fn channels() {
    #[derive(Deserialize)]
    struct Removed {
        owner: Someone,
        revoked: bool,
    }
    #[derive(Deserialize)]
    struct Step {
        author: DeviceId,
        owner: Someone,
        authority: Option<Vec<Piece>>,
        adds: Vec<Someone>,
        removes: Vec<Removed>,
        staying: Vec<Someone>,
        policy: Option<Vec<Piece>>,
        verdict: String,
        pauses: bool,
        digest: Digest,
    }
    #[derive(Deserialize)]
    struct Writer {
        owner: Someone,
        may: bool,
    }
    #[derive(Deserialize)]
    struct Known {
        device: DeviceId,
        person: PersonId,
        authority: Vec<Piece>,
    }
    #[derive(Deserialize)]
    struct Channel {
        name: String,
        log: LogId,
        invited_by: Someone,
        newcomer: Someone,
        known: Vec<Known>,
        policy: Vec<Piece>,
        opens: String,
        digest: Digest,
        writes: Vec<Writer>,
        steps: Vec<Step>,
    }
    let mut failures = Failures::default();
    let mut reasons = BTreeSet::new();
    for channel in vectors::<Vec<Channel>>("channels.json") {
        let name = &channel.name;
        let known: Vec<_> = channel
            .known
            .into_iter()
            .map(|k| (k.device, (k.person, joined(k.authority))))
            .collect();
        let authority = |id: &DeviceId| known.iter().find(|k| k.0 == *id).map(|k| k.1.clone());
        let open = |content: &[u8], author: &directory::Owner, newcomer: &directory::Owner| {
            InForce::open(content, &channel.log, Invited { author, newcomer }, authority, toy)
        };
        let (author, newcomer) = (channel.invited_by.owner(), channel.newcomer.owner());
        let mut inside = joined(channel.policy);
        let opened = open(&inside, &author, &newcomer);
        let verdict = opened.as_ref().map_or_else(|e| e.as_str(), |_| "ok");
        failures.same(name, "opens", verdict, &channel.opens);
        reasons.insert(channel.opens);
        let Ok(mut now) = opened else { continue };
        failures.same(name, "digest", now.digest, channel.digest);
        for (i, w) in channel.writes.into_iter().enumerate() {
            let may = now.policy.lets_write(&w.owner.owner());
            failures.same(name, &format!("writer {}", i + 1), may, w.may);
        }
        for (i, step) in channel.steps.into_iter().enumerate() {
            let what = format!("change {}", i + 1);
            let number = EntryNumber::try_from(1).unwrap();
            let device = directory::Device {
                owner: step.owner.owner(),
                key: vec![],
                authority: step.authority.map(joined),
                level: None,
                enrolled: number,
                revoked: None,
            };
            let adds: Vec<_> = step.adds.into_iter().map(Someone::owner).collect();
            let removes: Vec<_> =
                step.removes.into_iter().map(|r| (r.owner.owner(), r.revoked)).collect();
            let staying: Vec<_> = step.staying.into_iter().map(Someone::owner).collect();
            let content = step.policy.map(joined);
            let change = Change {
                author: &step.author,
                device: &device,
                adds: adds.iter().collect(),
                removes: removes
                    .iter()
                    .map(|(owner, revoked)| Leaver { owner, revoked: *revoked })
                    .collect(),
                staying: staying.iter().collect(),
                policy: content.as_deref(),
            };
            let (verdict, pauses) = match now.judge(&change, toy) {
                Ok(new) => {
                    failures.same(
                        name,
                        &format!("{what}, brings"),
                        new.is_some(),
                        content.is_some(),
                    );
                    if let Some(new) = new {
                        now = new;
                        inside = content.unwrap();
                    }
                    // Each newcomer reads in the group what this change left there.
                    for (i, new) in adds.iter().enumerate() {
                        let opened = open(&inside, &device.owner, new);
                        let what = format!("{what}, newcomer {}", i + 1);
                        failures.same(name, &what, opened, Ok(now.clone()));
                    }
                    ("ok", false)
                }
                Err(e) => (e.as_str(), e.pauses()),
            };
            failures.same(name, &what, verdict, &step.verdict);
            failures.same(name, &format!("{what}, pauses"), pauses, step.pauses);
            failures.same(name, &format!("{what}, digest"), now.digest, step.digest);
            reasons.insert(step.verdict);
        }
    }
    for r in policy::Rejected::ALL {
        assert!(reasons.contains(r.as_str()), "no change is refused as {}", r.as_str());
    }
    failures.done();
}

/// What a client writes is what the next one reads, and it writes nothing that
/// nobody would read.
#[test]
fn a_policy_is_written_whole() {
    let channel = &vectors::<Vec<Value>>("channels.json")[0];
    let content = joined(serde_json::from_value(channel["policy"].clone()).unwrap());
    let key: Vec<Piece> = serde_json::from_value(channel["known"][0]["authority"].clone()).unwrap();
    let key = joined(key);
    let log = serde_json::from_value(channel["log"].clone()).unwrap();
    let owner = directory::Owner::Person(
        serde_json::from_value(channel["invited_by"]["person"].clone()).unwrap(),
    );
    let invited = Invited { author: &owner, newcomer: &owner };
    let authority = |_: &DeviceId| Some((owner.person().clone(), key.clone()));
    let read = InForce::open(&content, &log, invited, authority, toy).unwrap();
    let mut failures = Failures::default();
    let bytes = read.policy.write().unwrap();
    let signature = &content[content.len() - frame::SIGNATURE_BYTES..];
    failures.same("a policy sealed again", "content", &Policy::seal(&bytes, signature), &content);
    let nobody = Policy { admins: vec![], ..read.policy };
    failures.same("a policy without administrator", "written", nobody.write(), None);
    failures.done();
}

/// Reads a document of `agora.harness/0`, and gives it back as it was read.
fn harness_type(name: &str, bytes: &[u8]) -> Result<Value, String> {
    fn request<T: harness::Request>(bytes: &[u8]) -> Result<Value, String> {
        let refused = |e| serde_json::to_value(e).unwrap().as_str().unwrap().to_owned();
        harness::read::<T>(bytes).map(|r| serde_json::to_value(r).unwrap()).map_err(refused)
    }
    fn answer<T>(bytes: &[u8]) -> Result<Value, String>
    where
        T: serde::de::DeserializeOwned + serde::Serialize,
    {
        let read = relay::read::<T>(bytes).map_err(|_| "malformed".to_owned())?;
        Ok(serde_json::to_value(read).unwrap())
    }
    match name {
        "Join" => request::<harness::Join>(bytes),
        "Inbox" => request::<harness::Inbox>(bytes),
        "Read" => request::<harness::Read>(bytes),
        "Send" => request::<harness::Send>(bytes),
        "Claim" => request::<harness::Claim>(bytes),
        "Done" => request::<harness::Done>(bytes),
        "Joined" => answer::<harness::Joined>(bytes),
        "Waiting" => answer::<harness::Waiting>(bytes),
        "Letter" => answer::<harness::Letter>(bytes),
        "Outcome" => answer::<harness::Outcome>(bytes),
        "Claimed" => answer::<harness::Claimed>(bytes),
        "Refusal" => answer::<harness::Refusal>(bytes),
        "Event" => answer::<harness::Event>(bytes),
        _ => panic!("no type {name}"),
    }
}

#[test]
fn harness_documents() {
    let schema = schema("agora.harness.0.json");
    let mut failures = Failures::default();
    let mut read = BTreeSet::new();
    let cases: Vec<Case> = vectors("harness.json");
    for case in &cases {
        let of = case.of.as_deref().unwrap();
        let validator = jsonschema::draft202012::new(
            &json!({ "$ref": format!("#/$defs/{of}"), "$defs": schema["$defs"] }),
        )
        .unwrap();
        case.check_schema(&validator, &mut failures);
        match harness_type(of, &case.bytes()) {
            Ok(back) => {
                read.insert(of);
                failures.same(&case.name, "types", "ok", &case.verdict);
                case.check_meaning(&back, &mut failures);
            }
            Err(e) => failures.same(&case.name, "types", &e, &case.verdict),
        }
    }
    for t in harness::TOOLS {
        assert!(read.contains(t.request) && read.contains(t.answer), "no vector reads {}", t.name);
    }
    failures.done();
}

#[test]
fn events() {
    #[derive(Deserialize)]
    struct Wake {
        name: String,
        event: harness::Event,
        line: String,
    }
    let mut failures = Failures::default();
    for case in vectors::<Vec<Wake>>("events.json") {
        failures.same(&case.name, "line", case.event.line(), case.line);
    }
    failures.done();
}

/// A model reads the schema of each tool, and some providers refuse a schema
/// that refers to another or that offers a choice at its root.
#[test]
fn a_tool_explains_itself() {
    let schema = schema("agora.harness.0.json");
    for tool in harness::TOOLS {
        let request = &schema["$defs"][tool.request];
        let text = request.to_string();
        for word in ["$ref", "oneOf", "anyOf", "allOf", "\"if\""] {
            assert!(!text.contains(word), "{} has {word}", tool.request);
        }
        assert!(request["description"].as_str().unwrap().len() > 40, "{}", tool.name);
        for (field, rule) in request["properties"].as_object().unwrap() {
            assert!(rule["description"].is_string(), "{}: {field} says nothing", tool.name);
        }
    }
}

#[test]
fn configs() {
    let schema = schema("agora.config.0.json");
    let part = |of: &str| json!({ "$ref": format!("#/$defs/{of}"), "$defs": schema["$defs"] });
    let validator = |schema: &Value| jsonschema::draft202012::new(schema).unwrap();
    let (file, project, active) =
        (validator(&schema), validator(&part("Project")), validator(&part("Active")));
    let mut failures = Failures::default();
    for case in vectors::<Vec<Case>>("configs.json") {
        let bytes = case.bytes();
        let (validator, read) = match case.of.as_deref() {
            None => (&file, Config::read(&bytes).map(json_of).map_err(|_| "malformed")),
            Some("Project") => {
                (&project, Project::read(&bytes).map(json_of).map_err(|_| "malformed"))
            }
            _ => (&active, Active::read(&bytes).map(json_of).map_err(|e| e.as_str())),
        };
        case.check_schema(validator, &mut failures);
        match read {
            Ok(back) => {
                failures.same(&case.name, "types", "ok", &case.verdict);
                // An empty map or list says the same as none.
                let written = case.document.as_ref().map(without_empty);
                failures.same(&case.name, "reads as", Some(without_empty(&back)), written);
            }
            Err(e) => failures.same(&case.name, "types", e, &case.verdict),
        }
    }
    failures.done();
}

fn json_of<T: serde::Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap()
}

/// `people`, `agents`, `wake` and the levels say nothing when they are empty. A
/// list of limits that is empty allows nothing, and stays.
fn without_empty(value: &Value) -> Value {
    let Value::Object(keys) = value else { return value.clone() };
    let kept = keys.iter().filter(|(key, value)| {
        let map = value.as_object().is_some_and(|m| m.is_empty());
        let named = ["people", "agents", "channels", "projects"].contains(&key.as_str());
        !(map && named || key.as_str() == "wake" && value == &&json!([]))
    });
    kept.map(|(key, value)| (key.clone(), without_empty(value)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The lists of limits are sets: only what they hold counts.
fn sorted(limits: &Limits) -> Value {
    let mut value = serde_json::to_value(limits).unwrap();
    for list in value.as_object_mut().unwrap().values_mut().filter_map(Value::as_array_mut) {
        list.sort_by_key(|one| one.as_str().unwrap().to_owned());
    }
    value
}

#[test]
fn settings() {
    #[derive(Deserialize)]
    struct Wake {
        kind: harness::Asked,
        channel: ChannelLabel,
        from: Option<Address>,
        to: config::To,
        #[serde(rename = "do")]
        act: config::Act,
        prefer: Vec<Program>,
    }
    #[derive(Deserialize)]
    struct Place {
        channel: ChannelLabel,
        path: String,
        project: Option<Project>,
        limits: Value,
    }
    #[derive(Deserialize)]
    struct Settings {
        name: String,
        home: String,
        links: BTreeMap<String, String>,
        config: Value,
        wakes: Vec<Wake>,
        places: Vec<Place>,
    }
    let mut failures = Failures::default();
    for case in vectors::<Vec<Settings>>("settings.json") {
        let config = Config::read(&serde_json::to_vec(&case.config).unwrap()).unwrap();
        for (i, w) in case.wakes.into_iter().enumerate() {
            let from = w.from.as_ref();
            let got = config.wake(&Arriving { kind: w.kind, channel: &w.channel, from, to: w.to });
            failures.same(&case.name, &format!("message {}", i + 1), got, (w.act, &w.prefer[..]));
        }
        for (i, place) in case.places.into_iter().enumerate() {
            let inside = |f: &Folder| {
                let path = f.path(&case.home);
                config::under(case.links.get(&path).unwrap_or(&path), &place.path)
            };
            let got = config.limits(&place.channel, inside, place.project.as_ref());
            failures.same(&case.name, &format!("place {}", i + 1), sorted(&got), place.limits);
        }
    }
    failures.done();
}

/// Whatever two levels say, both together allow nothing that one forbids, and
/// neither their order nor saying them twice changes anything.
#[test]
fn limits_only_tighten() {
    let settings = [
        ("send", vec![json!("freely"), json!("ask"), json!("never")]),
        ("ask", vec![json!([]), json!(["secret"]), json!(["first_contact", "secret"])]),
        (
            "deliver_to",
            vec![json!([]), json!(["codex"]), json!(["sepia", "codex"]), json!(["sepia"])],
        ),
        ("channels", vec![json!([]), json!(["watch"]), json!(["release-room", "watch"])]),
        ("per_hour", vec![json!(0), json!(30), json!(3600)]),
        ("hops", vec![json!(0), json!(8), json!(32)]),
    ];
    let mut failures = Failures::default();
    for (key, values) in settings {
        let limits: Vec<Limits> = std::iter::once(json!({}))
            .chain(values.into_iter().map(|v| json!({ key: v })))
            .map(|v| serde_json::from_value(v).unwrap())
            .collect();
        for a in &limits {
            for b in &limits {
                let name = format!("limits, {a:?} and {b:?}");
                let both = a.clone().tighten(b.clone());
                failures.same(
                    &name,
                    "either order",
                    sorted(&b.clone().tighten(a.clone())),
                    sorted(&both),
                );
                failures.same(
                    &name,
                    "again",
                    sorted(&both.clone().tighten(a.clone())),
                    sorted(&both),
                );
                failures.same(&name, "wider", wider(&both, a) || wider(&both, b), false);
                for c in &limits {
                    let (left, right) = (
                        both.clone().tighten(c.clone()),
                        a.clone().tighten(b.clone().tighten(c.clone())),
                    );
                    failures.same(&name, "grouped otherwise", sorted(&left), sorted(&right));
                }
            }
        }
    }
    failures.done();
}

/// Whether `a` allows something that `b` forbids.
fn wider(a: &Limits, b: &Limits) -> bool {
    fn beyond<T: PartialEq>(a: Option<&config::Each<T>>, b: Option<&config::Each<T>>) -> bool {
        b.is_some_and(|b| {
            a.is_none_or(|a| a.as_slice().iter().any(|one| !b.as_slice().contains(one)))
        })
    }
    beyond(a.deliver_to.as_ref(), b.deliver_to.as_ref())
        || beyond(a.channels.as_ref(), b.channels.as_ref())
        || b.ask.as_ref().is_some_and(|asks| {
            let kept = a.ask.as_ref().map_or(&[][..], |each| each.as_slice());
            asks.as_slice().iter().any(|one| !kept.contains(one))
        })
        || b.send.is_some_and(|send| a.send.is_none_or(|s| s < send))
        || b.per_hour.is_some_and(|most| a.per_hour.is_none_or(|m| m > most))
        || b.hops.is_some_and(|most| a.hops.is_none_or(|m| m > most))
}

#[test]
fn homes() {
    #[derive(Deserialize)]
    struct By {
        owner: Someone,
        authority: Option<Vec<Piece>>,
        revoked: bool,
    }
    #[derive(Deserialize)]
    struct Step {
        number: Number,
        #[serde(default)]
        stop: bool,
        #[serde(default)]
        lets_in: bool,
        author: Option<DeviceId>,
        #[serde(default)]
        content: Vec<Piece>,
        device: Option<By>,
        verdict: Option<String>,
        stopped: bool,
    }
    #[derive(Deserialize)]
    struct Read {
        name: String,
        agent: AgentId,
        owner: PersonId,
        start: Number,
        digests: Vec<Digest>,
        steps: Vec<Step>,
    }
    let mut failures = Failures::default();
    let mut reasons = BTreeSet::new();
    let enrolled = EntryNumber::try_from(1).unwrap();
    for case in vectors::<Vec<Read>>("homes.json") {
        let mut home = Home::new(case.agent, case.owner, case.start);
        failures.same(&case.name, "stopped at first", home.stopped(), true);
        let digest = |n: Number| case.digests.get(usize::try_from(n.get()).unwrap()).copied();
        for step in case.steps {
            let what = format!("entry {}", step.number.get());
            if step.stop {
                home.stop(step.number);
            } else if step.lets_in {
                home.lets_in(step.number);
            } else {
                let device = step.device.map(|by| directory::Device {
                    owner: by.owner.owner(),
                    key: vec![],
                    authority: by.authority.map(joined),
                    level: None,
                    enrolled,
                    revoked: by.revoked.then_some(enrolled),
                });
                let content = joined(step.content);
                let entry = (step.number, &step.author.unwrap());
                let of = |_: &DeviceId| device.as_ref();
                let verdict = match home.follow(entry, &content, digest, of, toy) {
                    Ok(active) => {
                        let bytes = split(&content);
                        let again = Active::seal(bytes.0, bytes.1);
                        failures.same(
                            &case.name,
                            &format!("{what}, sealed again"),
                            &again,
                            &content,
                        );
                        let read = Active::read(bytes.0);
                        failures.same(&case.name, &format!("{what}, read"), read, Ok(active));
                        "ok"
                    }
                    Err(e) => e.as_str(),
                };
                let want = step.verdict.unwrap();
                failures.same(&case.name, &what, verdict, &want);
                reasons.insert(want);
            }
            failures.same(&case.name, &format!("{what}, stopped"), home.stopped(), step.stopped);
        }
    }
    for r in config::Rejected::ALL {
        assert!(reasons.contains(r.as_str()), "no configuration is refused as {}", r.as_str());
    }
    failures.done();
}

/// Which channel is the home of an agent.
#[test]
fn home_policies() {
    #[derive(Deserialize)]
    struct There {
        name: String,
        agent: AgentId,
        owner: PersonId,
        policy: Policy,
        members: Vec<Someone>,
        home: bool,
    }
    let mut failures = Failures::default();
    for case in vectors::<Vec<There>>("home-policies.json") {
        let members: Vec<_> = case.members.into_iter().map(Someone::owner).collect();
        let home = case.policy.is_home(&case.agent, &case.owner, &members);
        failures.same(&case.name, "home", home, case.home);
    }
    failures.done();
}

#[test]
fn approvals() {
    #[derive(Deserialize)]
    struct By {
        owner: Someone,
        authority: Option<Vec<Piece>>,
    }
    #[derive(Deserialize)]
    struct Given {
        name: String,
        agent: AgentId,
        owner: PersonId,
        draft: String,
        scope: Scope,
        signature: Vec<Piece>,
        device: Option<By>,
        verdict: String,
        signed: String,
    }
    let mut failures = Failures::default();
    let of = Reference {
        author: agent("00000000000000000000000000000001"),
        id: "00000000000000000000000000000002".try_into().unwrap(),
    };
    for case in vectors::<Vec<Given>>("approvals.json") {
        let draft = STANDARD.decode(case.draft).unwrap();
        let signed = Approval::to_sign(&case.agent, case.scope, &draft);
        failures.same(&case.name, "signed", signed, STANDARD.decode(case.signed).unwrap());
        let home = Home::new(case.agent, case.owner, Number::default());
        let signature = Payload::try_from(joined(case.signature)).unwrap();
        let approval = Approval { of: of.clone(), scope: case.scope, signature };
        let device = case.device.map(|by| directory::Device {
            owner: by.owner.owner(),
            key: vec![],
            authority: by.authority.map(joined),
            level: None,
            enrolled: EntryNumber::try_from(1).unwrap(),
            revoked: None,
        });
        let verdict = home.approves(&approval, &draft, device.as_ref(), toy);
        let verdict = verdict.map_or_else(|e| e.as_str(), |()| "ok");
        failures.same(&case.name, "verdict", verdict, &case.verdict);
    }
    failures.done();
}

/// The document and the signature of a sealed configuration.
fn split(content: &[u8]) -> (&[u8], &[u8]) {
    let document = 8 + config::FORMAT.len() + 8;
    let (head, signature) = content.split_at(content.len() - frame::SIGNATURE_BYTES);
    (&head[document..head.len() - 8], signature)
}
