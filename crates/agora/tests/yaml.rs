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

/// Without quotes when it stays a text, so that both ways are read. Between quotes, what may not
/// show is an escape.
fn scalar(value: &Value) -> String {
    let Value::String(text) = value else { return value.to_string() };
    let plain = text.starts_with(|c: char| c.is_ascii_lowercase() || c == '/' || c == '~')
        && text.chars().all(|c| c.is_alphanumeric() || "/.-_ ".contains(c) || c == '~')
        && !text.ends_with(' ')
        && !["~", "null", "true", "false"].contains(&text.as_str());
    if plain {
        return text.clone();
    }
    let escaped = |c: char| match u32::from(c) {
        0..0x7f => c.to_string(),
        code => format!("\\U{code:08x}"),
    };
    value.to_string().chars().map(escaped).collect()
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
    refuses(
        "wake:\n  - *a\n",
        3,
        "this is not YAML around here: while parsing node, found unknown anchor",
    );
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
        "this is not YAML around here: tabs disallowed within this context (block indentation)",
    );
    refuses(
        "limits: {\n  default: {\n",
        3,
        "this is not YAML around here: while parsing a node, did not find expected node content",
    );
    refuses(
        "preset: \"quiet\nwake: []\n",
        2,
        "this is not YAML around here: invalid indentation in quoted scalar",
    );
    let cut = "this is not YAML around here: while scanning a quoted scalar, found unexpected end of stream";
    refuses("wake: []\npreset: \"quiet", 3, cut);
    refuses(
        "preset: quiet\nwake:\n  - do: keep\n to: me\n",
        5,
        "this is not YAML around here: while parsing a block mapping, did not find expected key",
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
        "expected a path from `/` or `~/`, without `.`, `..`, empty parts or characters that do not show",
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

/// Some readers and editors start a line there: the limit that they show has to count.
#[test]
fn a_line_break_that_some_readers_miss() {
    for (c, code) in [('\u{85}', "U+0085"), ('\u{2028}', "U+2028"), ('\u{2029}', "U+2029")] {
        let why = format!("{code} ends a line for some readers only: put a usual line break");
        refuses(
            &format!("# Nothing leaves.{c}limits: {{ default: {{ send: never }} }}\n"),
            2,
            &why,
        );
        refuses(&format!("limits:\n  projects:\n    \"~/a{c}b\": {{}}\n"), 4, &why);
    }
}

/// The folders of a file, or why it is refused.
fn folders(projects: &str) -> Result<Vec<String>, Refused> {
    let read = yaml::config(format!("{START}limits:\n  projects:\n{projects}").as_bytes())?;
    let folders = read.limits.unwrap().projects.into_keys();
    Ok(folders.map(|folder| folder.as_str().to_owned()).collect())
}

/// A folder is any text: a wrong one would be a limit that never applies.
#[test]
fn a_name_shows_all_that_it_holds() {
    // Characters of several bytes, and each way to end a line, before the place to find.
    let before = "    ~/é: {} # é\u{a0}: é\r\n    \"~/\\u00e9\\\\\": {}\r    ~/b: { send: # \u{a0}é\n      ask }\n";
    let on_line_8 = |name: &str| {
        let got = folders(&format!("{before}    {name}: {{ send: never }}\n")).unwrap_err();
        assert_eq!(got.line, 8, "{name:?}");
        got.why
    };
    for c in [
        '\u{a0}',
        '\u{202f}',
        '\u{3000}',
        '\u{61c}',
        '\u{200c}',
        '\u{200d}',
        '\u{200e}',
        '\u{200f}',
        '\u{2800}',
        '\u{fe0e}',
        '\u{fe0f}',
        '\u{13441}',
        '\u{13442}',
        '\u{1d159}',
        '\t',
    ] {
        let code = u32::from(c);
        let escape =
            if code > 0xffff { format!("\\U{code:08x}") } else { format!("\\u{code:04x}") };
        // Without its variation, a name is another one that looks the same.
        let instead = match c {
            '\u{fe0e}' | '\u{fe0f}' => "",
            _ => "put a usual space or nothing there, or ",
        };
        let why = format!(
            "U+{code:04X} does not show in this name: {instead}write `{escape}` between double quotes if the folder has it"
        );
        let quoted = [format!("\"~/a{c}\""), format!("'{c}~/a'"), format!("~/a{c}b")];
        assert!(quoted.iter().all(|name| on_line_8(name) == why), "{why}");
        // It is no fault around a name.
        let around = format!("{before}    # {c}\n    ~/a: {{}} # {c}\n    ~/c: {{}}\n");
        assert_eq!(folders(&around).unwrap().len(), 5, "{around:?}");
        if c != '\t' {
            assert_eq!(on_line_8(&format!("{c}~/a")), why);
            // The same character as it is, right after the name, is not in it.
            let escaped = format!("{before}    \"~/a{escape}\": #{c}\n      {{}}\n");
            assert!(folders(&escaped).unwrap().contains(&format!("~/a{c}")), "{escaped:?}");
        }
    }
    // The contract refuses the others, also as an escape: a person who confirms sees no escape.
    let why = "expected a path from `/` or `~/`, without `.`, `..`, empty parts or characters that do not show";
    for c in ['\u{ad}', '\u{180e}', '\u{200b}', '\u{202e}', '\u{2060}', '\u{feff}'] {
        assert_eq!(on_line_8(&format!("\"~/a{c}\"")), why);
        assert_eq!(on_line_8(&format!("\"~/a\\u{:04x}\"", u32::from(c))), why);
    }
    assert_eq!(folders("    ~/my work: {}\n").unwrap(), ["~/my work"]);
}

/// Elsewhere than between double quotes, an escape would be a folder that is not there.
#[test]
fn a_backslash_in_a_name_is_an_escape() {
    let why = r"a `\` in a name: take it out if a shell or Markdown put it there. If the folder has it, use double quotes, where `\\` is a backslash and `\u00a0` a no-break space";
    // Each name, what it is without the backslash, and with it between double quotes.
    for (name, without, kept) in [
        (r"~/my\_project", "~/my_project", r"~/my\_project"),
        (r"~/Projet\ \(2026\)", "~/Projet (2026)", r"~/Projet\ \(2026\)"),
    ] {
        for written in [name.to_owned(), format!("'{name}'")] {
            refuses(&format!("limits:\n  projects:\n    {written}: {{}}\n"), 4, why);
            let out = written.replace('\\', "");
            assert_eq!(folders(&format!("    {out}: {{}}\n")).unwrap(), [without]);
        }
        let quoted = format!("\"{}\"", name.replace('\\', r"\\"));
        assert_eq!(folders(&format!("    {quoted}: {{}}\n")).unwrap(), [kept]);
    }
    for name in [r"'~/my\u00a0work'", r"~/my\u00a0work"] {
        refuses(&format!("limits:\n  projects:\n    {name}: {{}}\n"), 4, why);
    }
    assert_eq!(folders("    \"~/my\\u00a0work\": {}\n").unwrap(), ["~/my\u{a0}work"]);
}

/// The parser counts it with the name.
#[test]
fn what_follows_a_quoted_name_is_not_in_it() {
    for name in [
        "\"~/a\"\t: {}",
        "'~/a'\t: {}",
        "? \"~/a\" # nothing\u{a0}: leaves\n    : {}",
        "? \"~/a\"\t# nothing\n    : {}",
    ] {
        assert_eq!(folders(&format!("    {name}\n")).unwrap(), ["~/a"], "{name:?}");
    }
    let json = "{\n\t\"version\"\t: \"agora.config/0\",\n\t\"preset\"\t: \"quiet\"\n}\n";
    assert_eq!(config(json.as_bytes()).unwrap()["preset"], "quiet");
}

/// Two folders without the comma between them would make one that is neither.
#[test]
fn a_name_holds_on_one_line() {
    let why = "a name holds on one line: add the comma that is missing between two names, or write this one whole on one line";
    refuses("limits: { projects: {\n  ~/a\n  ~/b: { send: never } } }\n", 3, why);
    refuses("limits: { projects: { \"~/a\n  b\": {} } }\n", 2, why);
    // With the comma, the first one still has to say its limits.
    let comma = "limits: { projects: {\n  ~/a,\n  ~/b: { send: never } } }\n";
    refuses(comma, 3, "expected names, each with its value");
    // A long name, as some tools write it, then whole.
    let long = format!("~/{}end", "a long name ".repeat(12));
    let (start, end) = long.split_at(90);
    let cut = |end: &str| format!("    ? {start}{end}\n    : {{ send: never }}\n");
    let got = folders(&cut(&end.replacen(' ', "\n      ", 1))).unwrap_err();
    assert_eq!((got.line, got.why.as_str()), (4, why));
    assert_eq!(folders(&cut(end)).unwrap(), [long.as_str()]);
    // A value may take several lines.
    let text = format!("{START}preset:\n  quiet\nwake: [\n  {{ do:\n    \"ke\\\n    ep\" }} ]\n");
    assert_eq!(config(text.as_bytes()).unwrap()["wake"][0]["do"], "keep");
}

#[test]
fn an_empty_value_has_the_line_of_its_name() {
    let names = "expected names, each with its value";
    refuses("people: {\n  camille\n\n  }\n", 3, names);
    refuses("limits: { default: { send: never, hops\n\n\n } }\n", 2, "expected a number");
    refuses("limits:\n  ? default\n\n\n  ? channels\n  : {}\n", 3, names);
    refuses("limits:\n  default:\n\nwake: []\n", 3, names);
    // A value that is there has its own.
    refuses("limits:\n  default:\n    hops:\n\n      33\n", 6, "more than a limit can allow");
}

/// A no-break space alone is a text for YAML: the mistake is there, and not above.
#[test]
fn the_last_line_is_the_one_of_yaml() {
    refuses("wake: []\n\n\n\u{a0}\n\n", 5, "this is not YAML around here: simple key expect ':'");
}

/// A short word is repeated only when it shows as it is.
#[test]
fn no_error_repeats_what_does_not_show() {
    let top = "only `version`, `preset`, `show`, `people`, `wake`, `limits`";
    for name in ["a`b", "a b", "é", "\\u202eab"] {
        refuses(&format!("\"{name}\": 1\n"), 2, &format!("this is not a setting here, {top}"));
    }
}

#[test]
fn the_rule_that_names_nobody_is_the_one_shown() {
    let id = "a".repeat(32);
    let rules =
        ["camille", "robin", "sasha"].map(|who| format!("  - {{ do: keep, from: {who} }}\n"));
    refuses(
        &format!("people: {{ camille: {{ person: {id} }} }}\nwake:\n{}", rules.concat()),
        5,
        "`people` does not name `robin`",
    );
}

#[test]
fn a_name_has_its_own_line() {
    refuses(
        "limits:\n  defaults:\n    hops: 1\n",
        3,
        "`defaults` is not a setting here, only `default`, `channels`, `projects`",
    );
}

#[test]
fn the_size_is_in_bytes() {
    let text = format!("{START}#{}\n", "é".repeat(yaml::BYTES / 2));
    assert!(text.chars().count() < yaml::BYTES);
    refuses(&text[START.len()..], 2, "the file is longer than 64 KiB");
}

/// What the page says that is taken beyond YAML 1.2.
#[test]
fn some_layouts_more_than_yaml() {
    let text = "%YAML 1.1\n---\nversion: agora.config/0\nlimits: {\n  default: { send: ask }\n}\n";
    assert_eq!(config(text.as_bytes()).unwrap()["limits"]["default"]["send"], "ask");
    let marked = format!("\u{feff}{START}");
    assert!(config(marked.as_bytes()).is_ok());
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

const PIECES: [&str; 52] = [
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
    "\u{a0}",
    "\u{a0}é",
    "\u{200b}",
    "~/a",
    "<<",
];

/// Whatever the file holds: an answer, on a line of the file, that repeats no long value.
fn holds(bytes: &[u8]) {
    for reads in [config, project] as [Reads; 2] {
        let got = panic::catch_unwind(|| reads(bytes));
        let got = got.unwrap_or_else(|_| panic!("{:?}", String::from_utf8_lossy(bytes)));
        if !bytes.contains(&b'\\')
            && let Ok(read) = &got
        {
            let read = read.to_string();
            assert!(!read.contains(['\u{a0}', '\u{200b}', '\u{feff}']), "{read}");
        }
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
