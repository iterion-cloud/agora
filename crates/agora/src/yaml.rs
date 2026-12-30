//! `agora.yaml` and `.agora.yaml`, as their owner writes them. See `docs/config.md`.
//!
//! The readers of the contract judge the file. This module gives them the JSON that the YAML
//! says, and finds the line of what they refuse.

use agora_contract::{
    DEPTH, Malformed,
    config::{Config, Project},
    ids::Number,
    message::MESSAGE_BYTES,
};
use saphyr_parser::{Event, Parser, ScalarStyle, Span};
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess, Visitor},
    forward_to_deserialize_any,
};
use serde_json::Value;
use std::{collections::HashSet, fmt, slice};

/// The longest file: what a message holds, since the owner confirms the file in one.
pub const BYTES: usize = MESSAGE_BYTES;

/// The longest word of the file that an error repeats: the longest name of a setting.
const WORD: usize = "deliver_to".len();

/// Why a file is refused. An agent may read it: it repeats no more than one short word of the
/// file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// From 1.
    pub line: usize,
    pub why: String,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.why)
    }
}

impl std::error::Error for Refused {}

/// Reads `agora.yaml`.
pub fn config(bytes: &[u8]) -> Result<Config, Refused> {
    read(bytes, Config::read)
}

/// Reads the `.agora.yaml` of a project.
pub fn project(bytes: &[u8]) -> Result<Project, Refused> {
    read(bytes, Project::read)
}

fn read<T: for<'de> Deserialize<'de>>(
    bytes: &[u8],
    judge: fn(&[u8]) -> Result<T, Malformed>,
) -> Result<T, Refused> {
    let text = text(bytes)?;
    let read = document(text).and_then(|root| {
        judge(root.json().to_string().as_bytes()).map_err(|why| {
            match at(&root, T::deserialize(&root)) {
                Err(refused) => refused,
                Ok(_) => root.as_a_whole(&why),
            }
        })
    });
    // For the parser, the end of a file is on a line of its own.
    let last = line_after(text.trim_end_matches([' ', '\t', '\r', '\n']).as_bytes());
    read.map_err(|e| Refused { line: e.line.min(last), ..e })
}

fn refused<T>(line: usize, why: impl Into<String>) -> Result<T, Refused> {
    Err(Refused { line, why: why.into() })
}

/// The line that comes after these bytes.
fn line_after(bytes: &[u8]) -> usize {
    let breaks =
        |(i, b): (usize, &u8)| *b == b'\n' || *b == b'\r' && bytes.get(i + 1) != Some(&b'\n');
    1 + bytes.iter().enumerate().filter(|at| breaks(*at)).count()
}

/// The characters that YAML allows, and no more of them than a file may have.
fn text(bytes: &[u8]) -> Result<&str, Refused> {
    if bytes.len() > BYTES {
        let why = format!("the file is longer than {} KiB", BYTES / 1024);
        return refused(line_after(&bytes[..BYTES]), why);
    }
    let text = std::str::from_utf8(bytes)
        .or_else(|e| refused(line_after(&bytes[..e.valid_up_to()]), "this is not text in UTF-8"))?;
    let forbidden = |c: char| {
        c.is_control() && !matches!(c, '\t' | '\n' | '\r' | NEXT_LINE)
            || matches!(c, '\u{fffe}' | '\u{ffff}')
    };
    if let Some(at) = text.find(forbidden) {
        return refused(line_after(&bytes[..at]), "a character that YAML forbids");
    }
    // Where YAML 1.2 goes on with a comment, a reader of YAML 1.1 or an editor starts a line: the
    // limit written there would be lost.
    match text.char_indices().find(|&(_, c)| matches!(c, NEXT_LINE | '\u{2028}' | '\u{2029}')) {
        Some((at, c)) => {
            let why =
                format!("{} ends a line for some readers only: put a usual line break", code(c));
            refused(line_after(&bytes[..at]), why)
        }
        None => Ok(text),
    }
}

const NEXT_LINE: char = '\u{85}';

fn code(c: char) -> String {
    format!("U+{:04X}", u32::from(c))
}

/// As a text between double quotes writes it.
fn escape(c: char) -> String {
    match u32::from(c) {
        code @ ..=0xffff => format!("\\u{code:04x}"),
        code => format!("\\U{code:08x}"),
    }
}

/// They choose between a text and an emoji. Without them, a name is another one that looks the same.
const VARIATION_15: char = '\u{fe0e}';
const VARIATION_16: char = '\u{fe0f}';

/// Whether a person who reads the file takes it for a space, or does not see it. The contract takes
/// these in a folder, and refuses the others that do not show.
fn hidden(c: char) -> bool {
    c.is_whitespace() && c != ' '
        || matches!(c, '\u{61c}' | '\u{200c}'..='\u{200f}' | VARIATION_15 | VARIATION_16)
        || matches!(c, '\u{2800}' | '\u{13441}' | '\u{13442}' | '\u{1d159}')
}

/// What a JSON document can say, and the line where it starts.
struct Node {
    line: usize,
    is: Is,
}

enum Is {
    Null,
    Bool(bool),
    Number(Number),
    Text(String),
    List(Vec<Node>),
    /// Each name is a text.
    Map(Vec<(Node, Node)>),
}

/// A list or a map that has not ended.
struct Open {
    node: Node,
    names: HashSet<String>,
    /// The name whose value comes next.
    name: Option<Node>,
}

impl Open {
    fn add(&mut self, node: Node) -> Result<(), Refused> {
        match (&mut self.node.is, self.name.take()) {
            (Is::Map(all), Some(name)) => all.push((name, node)),
            (Is::Map(_), None) => {
                let Is::Text(name) = &node.is else {
                    return refused(node.line, "a name is text: put quotes around it");
                };
                if !self.names.insert(name.clone()) {
                    return refused(node.line, format!("{} is given twice", word(name)));
                }
                self.name = Some(node);
            }
            (Is::List(all), _) => all.push(node),
            _ => unreachable!("only a list or a map opens"),
        }
        Ok(())
    }
}

fn document(text: &str) -> Result<Node, Refused> {
    let mut parser = Parser::new_from_str(text);
    // Where the parser counts them: in characters.
    let hidden: Vec<_> = text.chars().enumerate().filter(|(_, c)| hidden(*c)).collect();
    let mut open: Vec<Open> = Vec::new();
    let mut root = None;
    while let Some(event) = parser.next_event() {
        let (event, span) = event.or_else(|e| {
            refused(e.marker().line(), format!("this is not YAML around here: {}", e.info()))
        })?;
        let line = span.start.line();
        let name = open.last().and_then(|open| open.name.as_ref());
        let names =
            matches!(open.last(), Some(Open { node: Node { is: Is::Map(_), .. }, name: None, .. }));
        if names && let Event::Scalar(text, style, ..) = &event {
            if span.end.line() > line {
                return refused(
                    line,
                    "a name holds on one line: add the comma that is missing between two names, or write this one whole on one line",
                );
            }
            // For the parser, the spaces and the comment after a quote belong to the name.
            if let Some(c) = within(&hidden, span).filter(|c| text.contains(*c)) {
                let instead = match c {
                    VARIATION_15 | VARIATION_16 => "",
                    _ => "put a usual space or nothing there, or ",
                };
                let why = format!(
                    "{} does not show in this name: {instead}write `{}` between double quotes if the folder has it",
                    code(c),
                    escape(c)
                );
                return refused(line, why);
            }
            if *style != ScalarStyle::DoubleQuoted && text.contains('\\') {
                let why = "a `\\` in a name: take it out if a shell or Markdown put it there. If the folder has it, use double quotes, where `\\\\` is a backslash and `\\u00a0` a no-break space";
                return refused(line, why);
            }
        }
        let node = match event {
            Event::DocumentStart(_) if root.is_some() => {
                return refused(line, "a second document starts here, and a file holds one");
            }
            Event::Scalar(.., Some(_))
            | Event::SequenceStart(_, Some(_))
            | Event::MappingStart(_, Some(_)) => {
                return refused(line, "a tag (`!`) is not allowed");
            }
            Event::Scalar(_, _, 1.., _)
            | Event::SequenceStart(1.., _)
            | Event::MappingStart(1.., _)
            | Event::Alias(_) => {
                return refused(line, "an anchor (`&`) or an alias (`*`) is not allowed");
            }
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                if open.len() == DEPTH {
                    return refused(line, "nested too deep");
                }
                let list = matches!(event, Event::SequenceStart(..));
                let is = if list { Is::List(Vec::new()) } else { Is::Map(Vec::new()) };
                open.push(Open { node: Node { line, is }, names: HashSet::new(), name: None });
                continue;
            }
            Event::Scalar(text, ScalarStyle::Plain, ..) => {
                // The parser may place an empty value at what follows it.
                let line = name.filter(|_| text.is_empty()).map_or(line, |name| name.line);
                Node { line, is: plain(line, text.into_owned())? }
            }
            Event::Scalar(text, ..) => Node { line, is: Is::Text(text.into_owned()) },
            Event::SequenceEnd | Event::MappingEnd => match open.pop() {
                Some(ended) => ended.node,
                None => continue,
            },
            _ => continue,
        };
        match open.last_mut() {
            Some(open) => open.add(node)?,
            None => root = Some(node),
        }
    }
    // A file with nothing in it says `null`.
    Ok(root.unwrap_or(Node { line: 1, is: Is::Null }))
}

/// The first of these characters in a part of the file. They come in order.
fn within(all: &[(usize, char)], part: Span) -> Option<char> {
    let next = all.partition_point(|(at, _)| *at < part.start.index());
    all.get(next).filter(|(at, _)| *at < part.end.index()).map(|(_, c)| *c)
}

/// A text without quotes, as the core schema of YAML 1.2 reads it: `no` is a text. A number that
/// the contract cannot say is refused, since a text in its place would surprise.
fn plain(line: usize, text: String) -> Result<Is, Refused> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(&text);
    let based = |prefix, base| {
        text.strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_digit(base)))
    };
    let decimal = |c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E');
    Ok(match text.as_str() {
        "" | "~" | "null" | "Null" | "NULL" => Is::Null,
        "true" | "True" | "TRUE" => Is::Bool(true),
        "false" | "False" | "FALSE" => Is::Bool(false),
        _ if based("0x", 16)
            || based("0o", 8)
            || matches!(digits, ".inf" | ".Inf" | ".INF")
            || matches!(text.as_str(), ".nan" | ".NaN" | ".NAN")
            || text.chars().all(decimal) && text.parse::<f64>().is_ok() =>
        {
            let whole = text.parse().ok().filter(|n: &u64| n.to_string() == text);
            match whole.and_then(|n| Number::try_from(n).ok()) {
                Some(n) => Is::Number(n),
                None => {
                    let why =
                        "a number is whole, from 0, in digits alone: put quotes around a text";
                    return refused(line, why);
                }
            }
        }
        _ => Is::Text(text),
    })
}

/// A word of the file, when it is short enough to repeat.
fn word(text: &str) -> String {
    let short = text.len() <= WORD && text.bytes().all(|b| b.is_ascii_graphic() && b != b'`');
    if short { format!("`{text}`") } else { "this".to_owned() }
}

fn one_of(words: &[&str]) -> String {
    let words: Vec<_> = words.iter().map(|word| format!("`{word}`")).collect();
    words.join(", ")
}

impl Node {
    fn json(&self) -> Value {
        match &self.is {
            Is::Null => Value::Null,
            Is::Bool(is) => (*is).into(),
            Is::Number(n) => n.get().into(),
            Is::Text(text) => text.as_str().into(),
            Is::List(all) => all.iter().map(Self::json).collect(),
            Is::Map(all) => all.iter().map(|(name, node)| (name.text(), node.json())).collect(),
        }
    }

    fn text(&self) -> &str {
        if let Is::Text(text) = &self.is { text } else { "" }
    }

    /// A setting, with its name.
    fn setting(&self, called: &str) -> Option<&(Self, Self)> {
        let Is::Map(all) = &self.is else { return None };
        all.iter().find(|(name, _)| name.text() == called)
    }

    /// The line of what the contract refuses once each setting is right: a rule about someone
    /// that `people` does not name, or two names for the same one.
    fn as_a_whole(&self, why: &Malformed) -> Refused {
        let why = why.to_string();
        let rules = match self.setting("wake") {
            Some((_, Self { is: Is::List(rules), .. })) => rules.as_slice(),
            _ => &[],
        };
        let mut from = rules.iter().filter_map(|rule| rule.setting("from"));
        if let Some((_, from)) = from.find(|(_, f)| why.ends_with(&format!("`{}`", f.text()))) {
            let why = format!("`people` does not name {}", word(from.text()));
            return Refused { line: from.line, why };
        }
        Refused { line: self.setting("people").map_or(self.line, |(name, _)| name.line), why }
    }

    fn expect(&self, right: bool, what: &str) -> Result<&Self, Refused> {
        if right { Ok(self) } else { refused(self.line, format!("expected {what}")) }
    }
}

/// An error without a line gets the one of the closest value around it.
fn at<T>(node: &Node, read: Result<T, Refused>) -> Result<T, Refused> {
    read.map_err(|e| Refused { line: if e.line == 0 { node.line } else { e.line }, ..e })
}

impl de::Error for Refused {
    fn custom<T: fmt::Display>(why: T) -> Self {
        Self { line: 0, why: why.to_string() }
    }
    fn unknown_field(name: &str, known: &'static [&'static str]) -> Self {
        let why = format!("{} is not a setting here, only {}", word(name), one_of(known));
        Self { line: 0, why }
    }
    fn unknown_variant(_: &str, known: &'static [&'static str]) -> Self {
        Self { line: 0, why: format!("expected {}", one_of(known)) }
    }
    fn missing_field(name: &'static str) -> Self {
        Self { line: 0, why: format!("`{name}` is missing") }
    }
    fn invalid_value(_: de::Unexpected, _: &dyn de::Expected) -> Self {
        Self { line: 0, why: "this number is too large".to_owned() }
    }
}

/// Reads the types of the contract, to find the line of what they refuse.
impl<'de> Deserializer<'de> for &'de Node {
    type Error = Refused;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refused> {
        match &self.is {
            Is::Null => visitor.visit_unit(),
            Is::Bool(is) => visitor.visit_bool(*is),
            Is::Number(n) => visitor.visit_u64(n.get()),
            Is::Text(text) => visitor.visit_str(text),
            Is::List(all) => visitor.visit_seq(Items(all.iter())),
            Is::Map(all) => visitor.visit_map(Settings { left: all.iter(), value: None }),
        }
    }
    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refused> {
        let right = matches!(self.is, Is::Bool(_));
        self.expect(right, "`true` or `false`")?.deserialize_any(visitor)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refused> {
        let right = matches!(self.is, Is::Number(_));
        self.expect(right, "a number")?.deserialize_any(visitor)
    }
    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refused> {
        let right = matches!(self.is, Is::Text(_));
        self.expect(right, "text")?.deserialize_any(visitor)
    }
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refused> {
        let right = matches!(self.is, Is::List(_));
        self.expect(right, "a list")?.deserialize_any(visitor)
    }
    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refused> {
        let right = matches!(self.is, Is::Map(_));
        self.expect(right, "names, each with its value")?.deserialize_any(visitor)
    }
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Refused> {
        self.deserialize_map(visitor)
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        known: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Refused> {
        // A text that is none of them is refused by the type, with the same words.
        self.expect(matches!(self.is, Is::Text(_)), &one_of(known))?;
        visitor.visit_enum(self.text().into_deserializer())
    }
    forward_to_deserialize_any! {
        i8 i16 i32 i64 i128 u8 u32 u64 u128 f32 f64 char str bytes byte_buf option unit
        unit_struct newtype_struct tuple tuple_struct identifier ignored_any
    }
}

struct Items<'de>(slice::Iter<'de, Node>);

impl<'de> SeqAccess<'de> for Items<'de> {
    type Error = Refused;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Refused> {
        self.0.next().map(|node| at(node, seed.deserialize(node))).transpose()
    }
}

struct Settings<'de> {
    left: slice::Iter<'de, (Node, Node)>,
    value: Option<&'de Node>,
}

impl<'de> MapAccess<'de> for Settings<'de> {
    type Error = Refused;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Refused> {
        let Some((name, value)) = self.left.next() else { return Ok(None) };
        self.value = Some(value);
        at(name, seed.deserialize(name)).map(Some)
    }
    fn next_value_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<T::Value, Refused> {
        let value = self.value.take().expect("a value follows its name");
        at(value, seed.deserialize(value))
    }
}
