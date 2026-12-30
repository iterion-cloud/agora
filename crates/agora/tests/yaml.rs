//! The files of an owner and of a project, in YAML. The verdicts are those of the vectors of the
//! contract, which also hold what a file means.

use agora::yaml::{self, Refused};
use agora_contract::config::{Config, Project};
use serde_json::Value;
use std::{fs, panic};

/// Reads a file of one of the two kinds, as JSON.
type Reads = fn(&[u8]) -> Result<Value, Refused>;

/// What the contract reads in JSON.
type Contract = fn(&[u8]) -> Option<Value>;

fn json_of<T: serde::Serialize>(read: T) -> Value {
    serde_json::to_value(read).unwrap()
}

fn config(bytes: &[u8]) -> Result<Value, Refused> {
    yaml::config(bytes).map(json_of)
}

fn project(bytes: &[u8]) -> Result<Value, Refused> {
    yaml::project(bytes).map(json_of)
}

fn vectors() -> Vec<Value> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../agora-contract/vectors/configs.json");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// Without quotes when it stays a text, so that both ways are read.
fn scalar(value: &Value) -> String {
    let Value::String(text) = value else { return value.to_string() };
    let plain = text.starts_with(|c: char| c.is_ascii_lowercase() || c == '/' || c == '~')
        && text.chars().all(|c| c.is_alphanumeric() || "/.-_ ".contains(c) || c == '~')
        && !text.ends_with(' ')
        && !["~", "null", "true", "false"].contains(&text.as_str());
    if plain { text.clone() } else { value.to_string() }
}

fn flow(value: &Value) -> String {
    match value {
        Value::Array(all) => {
            format!("[{}]", all.iter().map(flow).collect::<Vec<_>>().join(", "))
        }
        Value::Object(all) => {
            let pair = |(name, value): (&String, &Value)| {
                format!("{}: {}", scalar(&name.as_str().into()), flow(value))
            };
            format!("{{ {} }}", all.iter().map(pair).collect::<Vec<_>>().join(", "))
        }
        _ => scalar(value),
    }
}

/// What follows a name or a dash: one more line for each thing inside.
fn block(value: &Value, indent: usize) -> String {
    let start = format!("\n{}", "  ".repeat(indent));
    match value {
        Value::Array(all) if !all.is_empty() => {
            all.iter().map(|one| format!("{start}-{}", block(one, indent + 1))).collect()
        }
        Value::Object(all) if !all.is_empty() => {
            let pair = |(name, value): (&String, &Value)| {
                format!("{start}{}:{}", scalar(&name.as_str().into()), block(value, indent + 1))
            };
            all.iter().map(pair).collect()
        }
        _ => format!(" {}", flow(value)),
    }
}

#[test]
fn a_file_says_the_same_in_yaml_as_in_json() {
    let mut read = [0, 0];
    for case in vectors() {
        let name = case["name"].as_str().unwrap();
        let (yaml, json): (Reads, Contract) = match case["type"].as_str() {
            None => (config, |bytes| Config::read(bytes).ok().map(json_of)),
            Some("Project") => (project, |bytes| Project::read(bytes).ok().map(json_of)),
            // What an owner confirmed is never in YAML.
            Some(_) => continue,
        };
        // A JSON text is YAML too.
        let (text, forms) = match &case["text"] {
            Value::String(text) => (text.clone(), vec![text.clone()]),
            _ => {
                let document = &case["document"];
                (document.to_string(), vec![flow(document), block(document, 0)])
            }
        };
        let expected = json(text.as_bytes());
        assert_eq!(expected.is_some(), case["verdict"] == "ok", "{name}");
        for form in forms {
            let got = yaml(form.as_bytes());
            assert_eq!(got.clone().ok(), expected, "{name}: {got:?}\n{form}");
            read[usize::from(expected.is_some())] += 1;
        }
    }
    assert!(read.iter().all(|n| *n > 50), "{read:?} files refused and read");
}

fn page(fence: &str) -> Vec<String> {
    let page = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/config.md"));
    let page = page.unwrap();
    let fence = format!("```{fence}\n");
    let blocks = page.split(&fence).skip(1);
    blocks.map(|rest| rest.split("```").next().unwrap().to_owned()).collect()
}

#[test]
fn the_examples_of_the_page_are_read() {
    let [owner, of_project] = page("yaml").try_into().unwrap();
    let read = config(owner.as_bytes()).unwrap();
    assert_eq!(read["limits"]["channels"]["watch"]["send"], "never");
    assert_eq!(read["wake"][0]["prefer"][0], "claude-code");
    assert_eq!(project(of_project.as_bytes()).unwrap()["limits"]["send"], "ask");

    let [shown] = page("text").try_into().unwrap();
    let wrong = owner.replace("send: never", "sends: never");
    assert_eq!(config(wrong.as_bytes()).unwrap_err().to_string(), shown.trim_end());
}

const START: &str = "version: agora.config/0\n";

/// Two lines that say nothing.
const COMMENT: &str = "# a comment\n\n";

#[track_caller]
fn refuses(rest: &str, line: usize, why: &str) {
    let got = yaml::config(format!("{START}{rest}").as_bytes()).err();
    let expected = Refused { line, why: why.to_owned() };
    assert_eq!(got, Some(expected), "{}", rest.trim_start_matches(COMMENT));
}

#[test]
fn only_what_json_can_say() {
    let tag = "a tag (`!`) is not allowed";
    refuses("wake:\n  - do: !!str keep\n", 3, tag);
    refuses("limits:\n  !x default: {}\n", 3, tag);
    refuses("wake:\n  - !x [a]\n", 3, tag);
    refuses("wake:\n  - !x { do: keep }\n", 3, tag);
    let anchor = "an anchor (`&`) or an alias (`*`) is not allowed";
    refuses("wake:\n  - do: &a keep\n", 3, anchor);
    refuses("wake:\n  - &a [a]\n", 3, anchor);
    refuses("wake:\n  - &a { do: keep }\n", 3, anchor);
    refuses("wake:\n  - *a\n", 3, "this is not YAML: while parsing node, found unknown anchor");
    let twice = "`preset` is given twice";
    refuses("preset: quiet\nwake: []\npreset: quiet\n", 4, twice);
    refuses("preset: quiet\nwake: []\n\"preset\": quiet\n", 4, twice);
    refuses(
        "wake: []\n---\npreset: quiet\n",
        3,
        "a second document starts here, and a file holds one",
    );
    refuses("wake: []\n---\n", 3, "a second document starts here, and a file holds one");
    let name = "a name is text: put quotes around it";
    for one in ["7", "true", "null", "~", "[a]", "{ a: b }", "? - a\n "] {
        refuses(&format!("people:\n  {one}: {{}}\n"), 3, name);
    }
    refuses("people:\n  : {}\n", 3, name);
}

/// A key that merges another map has no meaning here: it is a name like any other.
#[test]
fn a_merge_key_merges_nothing() {
    refuses(
        "limits:\n  default:\n    <<: { send: never }\n",
        4,
        "`<<` is not a setting here, only `send`, `ask`, `deliver_to`, `channels`, `per_hour`, `hops`",
    );
    refuses(
        "limits:\n  channels:\n    <<: { watch: {} }\n",
        4,
        "expected the name of a channel, then `.` and 4 to 32 hexadecimal digits when two have it",
    );
}

#[test]
fn broken_text() {
    refuses(
        "limits:\n\tdefault: {}\n",
        3,
        "this is not YAML: tabs disallowed within this context (block indentation)",
    );
    refuses(
        "limits: {\n  default: {\n",
        3,
        "this is not YAML: while parsing a node, did not find expected node content",
    );
    refuses(
        "preset: \"quiet\nwake: []\n",
        2,
        "this is not YAML: invalid indentation in quoted scalar",
    );
    let cut = "this is not YAML: while scanning a quoted scalar, found unexpected end of stream";
    refuses("wake: []\npreset: \"quiet", 3, cut);
    refuses(
        "preset: quiet\nwake:\n  - do: keep\n to: me\n",
        5,
        "this is not YAML: while parsing a block mapping, did not find expected key",
    );
    let forbidden = "a character that YAML forbids";
    for c in ['\0', '\u{1b}', '\u{7f}', '\u{9b}', '\u{fffe}', '\u{ffff}'] {
        refuses(&format!("preset: quiet # {c}\n"), 2, forbidden);
    }
    // Each of the three ways to end a line counts once.
    refuses("# a\r\n# b\r# c\n\u{1b}", 5, forbidden);
    refuses("# a\r\n# b\r# c\npreset: 1", 5, "expected `careful`, `autonomous`, `quiet`");
    let got = yaml::config(b"version: agora.config/0\n# \xff\n").unwrap_err();
    assert_eq!(got.to_string(), "line 2: this is not text in UTF-8");
}

#[test]
fn an_empty_file_says_nothing() {
    for text in ["", "\n", "# only this\n", "---\n", "null\n"] {
        let got = yaml::config(text.as_bytes()).unwrap_err();
        assert_eq!(got.why, "expected names, each with its value", "{text:?}");
    }
}

/// `deep` lists, the document included.
fn nested(deep: usize) -> String {
    format!("{}{}\n", "[".repeat(deep - 1), "]".repeat(deep - 1))
}

#[test]
fn no_deeper_than_the_contract() {
    refuses(&format!("wake:\n  {}", nested(33)), 3, "nested too deep");
    refuses(&format!("wake:\n  {}{{}}{}", "[".repeat(31), "]".repeat(31)), 3, "nested too deep");
    refuses(&format!("wake:\n{}a\n", "- ".repeat(32)), 3, "nested too deep");
    refuses(&format!("wake:\n  {}", nested(32)), 3, "expected names, each with its value");
}

#[test]
fn no_longer_than_a_message() {
    let whole = format!("{START}{}", "#234567\n".repeat(yaml::BYTES / 8 - 3));
    assert_eq!((START.len(), whole.len()), (24, yaml::BYTES));
    yaml::config(whole.as_bytes()).unwrap();
    let got = yaml::config(format!("{whole}# more\n").as_bytes()).unwrap_err();
    assert_eq!(got.to_string(), "line 8191: the file is longer than 64 KiB");
}

/// Nothing without quotes becomes another value in silence.
#[test]
fn a_word_stays_a_word() {
    let read = |word: &str| {
        let text = format!("{START}people: {{ {word}: {{ person: {} }} }}\n", "a".repeat(32));
        config(text.as_bytes()).map(|c| c["people"].as_object().unwrap().keys().next().cloned())
    };
    for word in ["no", "off", "yes", "on", "y", "n", "inf", "nan", "e5", "\"true\"", "'null'"] {
        let text = word.trim_matches(['"', '\'']);
        assert_eq!(read(word), Ok(Some(text.to_owned())), "{word}");
    }
    let number = "a number is whole, from 0, in digits alone: put quotes around a text";
    for n in [
        "0x10",
        "0o7",
        ".inf",
        "-.INF",
        "+.Inf",
        ".nan",
        "1.0",
        "1.",
        ".5",
        "1e3",
        "-1",
        "+1",
        "-0",
        "007",
        "9007199254740992",
        "99999999999999999999999999999999",
    ] {
        refuses(&format!("limits:\n  default:\n    hops: {n}\n"), 4, number);
        refuses(&format!("people:\n  camille:\n    person: {n}\n"), 4, number);
    }
    for n in ["\"8\"", "'8'", "no", "2026-12-01", "0x", "0xg", "0o8", "1_000", ".", "1:30"] {
        refuses(&format!("limits:\n  default:\n    hops: {n}\n"), 4, "expected a number");
    }
    for not in ["no", "off", "\"true\"", "0"] {
        refuses(&format!("show:\n  role: {not}\n"), 3, "expected `true` or `false`");
    }
    for is in ["true", "True", "TRUE"] {
        let text = format!("{START}show: {{ role: {is}, model: {} }}", is);
        assert_eq!(config(text.as_bytes()).unwrap()["show"]["role"], true);
    }
    for is in ["false", "False", "FALSE"] {
        let text = format!("{START}show: {{ role: {is} }}");
        assert_eq!(config(text.as_bytes()).unwrap()["show"]["role"], false);
    }
    for null in ["", "~", "null", "Null", "NULL"] {
        refuses(&format!("people:\n  camille:\n    person: {null}\n"), 4, "expected text");
        refuses(
            &format!("wake:\n  - do: {null}\npreset: quiet\n"),
            3,
            "expected `deliver`, `notify`, `keep`",
        );
    }
    let hops =
        |n: &str| config(format!("{START}limits: {{ default: {{ hops: {n} }} }}").as_bytes());
    assert_eq!(hops("0").unwrap()["limits"]["default"]["hops"], 0);
    assert_eq!(hops("32").unwrap()["limits"]["default"]["hops"], 32);
}

/// What the contract refuses, far from the start.
#[test]
fn each_mistake_has_its_line() {
    let far = COMMENT.repeat(200);
    let on = |rest: &str, line: usize, why: &str| refuses(&format!("{far}{rest}"), 401 + line, why);
    let limits = "`send`, `ask`, `deliver_to`, `channels`, `per_hour`, `hops`";
    on(
        "limits:\n  channels:\n    watch:\n      hops: 1\n      sends: never\n",
        5,
        &format!("`sends` is not a setting here, only {limits}"),
    );
    on(
        "limits:\n  default: { hops: 1,\n    deliver_too: [codex] }\n",
        3,
        &format!("this is not a setting here, only {limits}"),
    );
    on("limits:\n  default:\n    send: nevr\n", 3, "expected `freely`, `ask`, `never`");
    on("limits:\n  default:\n    hops: 33\n", 3, "more than a limit can allow");
    on("limits:\n  default:\n    hops: 70000\n", 3, "this number is too large");
    on("limits:\n  default:\n    ask: secret\n", 3, "expected a list");
    on(
        "limits:\n  default:\n    ask: [secret,\n      Secret]\n",
        4,
        "expected `wider_audience`, `first_contact`, `secret`",
    );
    on(
        "limits:\n  default:\n    ask: [secret, secret]\n    hops: 1\n",
        3,
        "expected each one once",
    );
    on(
        "limits:\n  projects:\n    ~/a: {}\n    a: {}\n",
        4,
        "expected a path from `/` or `~/`, without `.`, `..`, empty parts or control characters",
    );
    on("limits: []\n", 1, "expected names, each with its value");
    on("wake:\n  - do: keep\n  - to: me\n", 3, "`do` is missing");
    on("people:\n  camille:\n    person: 5b1c\n", 3, "expected 32 lower-case hexadecimal digits");
    on(
        "people:\n  7a: {}\n",
        2,
        "expected 1 to 24 lower-case letters, digits or `-`, starting with a letter",
    );
    on("people:\n  camille:\n    person: [a]\n", 3, "expected text");
    on("wake:\n  - do: keep\n  - do: keep\n    from: robin\n", 4, "`people` does not name `robin`");
    on("wake:\n  - do: keep\n    from: robin/helper\n", 3, "`people` does not name this");
    let id = "a".repeat(32);
    on(
        &format!(
            "wake: [{{ do: keep, from: people }}]\npeople:\n  people: {{ person: {id} }}\n  robin: {{ person: {id} }}\n"
        ),
        2,
        "`people` gives two names to the same one",
    );
    let missing = yaml::config(b"# a\npreset: quiet\n").unwrap_err();
    assert_eq!(missing.to_string(), "line 2: `version` is missing");
    let wakes = yaml::project(b"version: agora.config/0\nlimits: {}\nwake: []\n").unwrap_err();
    assert_eq!(wakes.to_string(), "line 3: `wake` is not a setting here, only `version`, `limits`");
}

/// The same numbers at each run.
struct Draw(u64);

impl Draw {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

const PIECES: [&str; 48] = [
    "\n",
    "\n",
    "\n  ",
    "\n    ",
    " ",
    "  ",
    "\t",
    "\r",
    "\r\n",
    ":",
    ": ",
    "- ",
    "-",
    "? ",
    ", ",
    "[",
    "]",
    "{",
    "}",
    "\"",
    "'",
    "#",
    " #",
    "|",
    "|2-\n",
    ">\n",
    ">+",
    "&a ",
    "*a",
    "!",
    "!!str ",
    "!<a>",
    "%",
    "%YAML 1.2\n",
    "%TAG ! a\n",
    "\n---\n",
    "\n...\n",
    "\\",
    "\\x4",
    "\u{feff}",
    "é",
    "\u{2028}",
    "limits",
    "wake",
    "0",
    "null",
    "SECRETSECRETSECRET",
    "<<",
];

/// Whatever the file holds: an answer, on a line of the file, that repeats no long value.
fn holds(bytes: &[u8]) {
    for reads in [config, project] as [Reads; 2] {
        let got = panic::catch_unwind(|| reads(bytes));
        let got = got.unwrap_or_else(|_| panic!("{:?}", String::from_utf8_lossy(bytes)));
        if let Err(Refused { line, why }) = got {
            let lines = 1 + bytes.iter().filter(|b| matches!(b, b'\n' | b'\r')).count();
            let all = String::from_utf8_lossy(bytes);
            assert!((1..=lines).contains(&line), "{line} of {lines}: {why}\n{all:?}");
            assert!(!why.contains("SECRETSECRET"), "{why}\n{all:?}");
        }
    }
}

/// How many files each of the two tests below draws. `FILES` gives another number.
fn files() -> usize {
    std::env::var("FILES").map_or(5000, |n| n.parse().unwrap())
}

#[test]
fn a_text_at_random_has_an_answer() {
    let mut draw = Draw(0x4167_6f72_6131);
    for _ in 0..files() {
        let pieces = (0..draw.below(40)).map(|_| PIECES[draw.below(PIECES.len())]);
        let text: String = pieces.collect();
        holds(text.as_bytes());
        let bytes: Vec<u8> = (0..draw.below(60)).map(|_| draw.below(256) as u8).collect();
        holds(&bytes);
    }
}

#[test]
fn a_damaged_file_has_an_answer() {
    let mut whole = page("yaml");
    whole.extend(
        vectors()
            .iter()
            .filter(|c| c["verdict"] == "ok")
            .take(12)
            .flat_map(|c| [flow(&c["document"]), block(&c["document"], 0)]),
    );
    let mut draw = Draw(0x4167_6f72_6132);
    for _ in 0..files() {
        let mut bytes = whole[draw.below(whole.len())].clone().into_bytes();
        for _ in 0..=draw.below(4) {
            let from = draw.below(bytes.len() + 1);
            let to = from + draw.below(4).min(bytes.len() - from);
            let piece = PIECES[draw.below(PIECES.len())].bytes();
            match draw.below(4) {
                0 => bytes.truncate(from),
                1 => drop(bytes.drain(from..to)),
                2 => drop(bytes.splice(from..to, piece)),
                _ => drop(bytes.splice(from..from, piece)),
            }
        }
        holds(&bytes);
    }
}

/// Each value of a vector gives way to a long one, wherever it stands.
#[test]
fn no_error_repeats_a_long_value() {
    fn each(value: &Value, wrong: &Value) -> Vec<Value> {
        let mut all = vec![wrong.clone()];
        match value {
            Value::Object(fields) => {
                for (name, field) in fields {
                    all.extend(each(field, wrong).into_iter().map(|one| {
                        let mut fields = fields.clone();
                        fields.insert(name.clone(), one);
                        fields.into()
                    }));
                    let mut fields = fields.clone();
                    let field = fields.remove(name).unwrap();
                    fields.insert("SECRETSECRET".to_owned(), field);
                    all.push(fields.into());
                }
            }
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    all.extend(each(item, wrong).into_iter().map(|one| {
                        let mut items = items.clone();
                        items[i] = one;
                        items.into()
                    }));
                }
            }
            _ => {}
        }
        all
    }
    let whole = &vectors()[0]["document"];
    let long = [
        Value::from("SECRETSECRET"),
        "secretsecret".into(),
        9_007_199_254_740_991_u64.into(),
        serde_json::json!(["SECRETSECRET"]),
        serde_json::json!({ "SECRETSECRET": 1 }),
    ];
    let mut refused = 0;
    for wrong in long.iter().flat_map(|long| each(whole, long)) {
        let Err(got) = config(block(&wrong, 0).as_bytes()) else { continue };
        let why = got.why.to_lowercase();
        assert!(!why.contains("secretsecret") && !why.contains("9007199254740991"), "{why}");
        refused += 1;
    }
    assert!(refused > 150, "{refused} files refused");
}
