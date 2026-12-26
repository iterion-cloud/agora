#!/usr/bin/env python3
"""Removes each rule once, in a copy, and checks that the vectors notice.

A mutant is caught when a vector whose name holds the expected text fails. A
mutant that does not compile, or that fails on something else, is an error of
this list. The schemas have their own test, `every_rule_counts`. Nothing is
written outside a temporary directory and `target/`.

`--shard 1/3` runs one third of the list, with a build directory of its own, so
that three runs can go side by side. `--only directory` keeps the rules of one
source file.
"""
import functools, os, pathlib, shutil, subprocess, sys, tempfile

print = functools.partial(print, flush=True)

ROOT = pathlib.Path(__file__).resolve().parent.parent
CRATE = "crates/agora-contract/"
SRC = {n: CRATE + f"src/{n}.rs" for n in ("ids", "relay", "message", "encode", "json", "claims", "frame", "directory", "policy")}
IDS, RELAY, MESSAGE, ENCODE, JSON, CLAIMS, FRAME, DIRECTORY, POLICY = SRC.values()
DENY = "#[serde(deny_unknown_fields)]\n"

MUTANTS = [
    # file, what is there, what replaces it, the vector that notices
    (ENCODE, "self.0.extend_from_slice(&(field.len() as u64).to_be_bytes());", "", "chain, entry"),
    (ENCODE, "bytes.is_empty().then_some(out)", "Some(out)", "frame, a byte after the signature"),
    (ENCODE, "rest.split_at_checked(usize::try_from(u64::from_be_bytes(*len)).ok()?)", "Some(rest.split_at(usize::try_from(u64::from_be_bytes(*len)).ok()?.min(rest.len())))", "frame, a signature one byte short"),
    (ENCODE, "let (field, rest) = first(bytes)?;", "let Some((field, rest)) = first(bytes) else { break };", "directory, payloads that are not a line"),

    (JSON, "std::str::from_utf8(bytes).map_err(|e| Malformed(e.to_string()))?", "&String::from_utf8_lossy(bytes)", "appended, invalid UTF-8 in an ignored field"),
    (JSON, "if out.contains_key(&key) {", "if false {", "wait, a log given twice"),
    (JSON, "if holds(value, &back) {", "if true {", "append, as an array"),
    (JSON, ".and_then(|v| d.end().map(|()| v))", "", "text after the document"),
    (JSON, "DEPTH: usize = 32", "DEPTH: usize = 33", "appended, nested 33 levels deep"),
    (JSON, "let inside = self.inside()?;\n        let mut out = Map", "let inside = self.inside::<A::Error>().unwrap_or(self);\n        let mut out = Map", "appended, object at level 33"),
    (JSON, "let inside = self.inside()?;\n        let mut out = Vec", "let inside = self.inside::<A::Error>().unwrap_or(self);\n        let mut out = Vec", "appended, array at level 33"),
    (JSON, "Number::try_from(v).map(|n| n.get().into()).map_err(E::custom)", "Ok(v.into())", "appended, a number above 2^53 - 1 in an ignored field"),
    (JSON, "DEPTH: usize = 32", "DEPTH: usize = 31", "appended, nested 32 levels deep"),

    (IDS, "s.len() == len &&", "s.len() >= len &&", "append, long request"),
    (IDS, "s.len() == len &&", "s.len() <= len &&", "append, short request"),
    (IDS, "b'0'..=b'9' | b'a'..=b'f'", "b'0'..=b'9' | b'a'..=b'f' | b'A'", "append, upper-case request"),
    (IDS, "(1..=64).contains(&s.len())", "(1..=65).contains(&s.len())", "access, long account"),
    (IDS, "(1..=64).contains(&s.len())", "(0..=64).contains(&s.len())", "access, empty account"),
    (IDS, "(1..=24).contains(&word.len())", "!word.is_empty()", "session refused 'abbbb"),
    (IDS, "&& word.as_bytes()[0].is_ascii_lowercase()", "", "session refused '1gora"),
    (IDS, "&& word.bytes().all(|b| small(b) || b == b'-')", "", "session refused 'ago ra"),
    (IDS, "&& tail.as_bytes()[0] == b'-'", "", "session refused 'agora7k3q'"),
    (IDS, "&& tail.bytes().skip(1).all(small)", "", "session refused 'agora-7K3q'"),
    (IDS, "|s| s.is_ascii()\n        && s.len()", "|s| s.len()", "panic: byte index"),
    (IDS, "|s| s.len() <= 30\n        &&", "|s|", "harness refused 'aaaa"),
    (IDS, "|s| s.len() <= 60\n        &&", "|s|", "model refused 'aaaa"),
    (IDS, "b\" ._-\".contains(&b)", "b\"\\n ._-\".contains(&b)", "harness refused 'Claude\\nCode'"),
    (IDS, "b\"._/:-\".contains(&b)", "b\" ._/:-\".contains(&b)", "model refused 'gpt 6'"),
    (IDS, "if n <= Self::MAX {", "if n < u64::MAX {", "append, number above 2^53 - 1"),
    (IDS, "if n == 0 {", "if false {", "appended, number zero"),
    (IDS, "if b.is_empty() {", "if false {", "append, empty payload"),

    (RELAY, DENY + "pub struct Position", "pub struct Position", "append, unknown field in the position"),
    (RELAY, DENY + "pub struct Append ", "pub struct Append ", "append, unknown field"),
    (RELAY, DENY + "pub struct CreateLog", "pub struct CreateLog", "create a log, name in clear"),
    (RELAY, DENY + "pub struct Grant", "pub struct Grant", "grant, unknown field"),
    (RELAY, DENY + "pub struct KeyPackage", "pub struct KeyPackage", "publish, unknown field in a package"),
    (RELAY, DENY + "pub struct Take ", "pub struct Take ", "take, unknown field"),
    (RELAY, DENY + "struct RawWait", "struct RawWait", "wait, unknown field"),
    (RELAY, DENY + "struct RawPublish", "struct RawPublish", "publish, unknown field"),
    (RELAY, "(Some(true), None, None,", "(Some(_), None, None,", "page read by serde alone, emptied is false"),
    (RELAY, "(Some(true), None, None,", "(Some(true), _, None,", "page, emptied entry that keeps its time"),
    (RELAY, "            (\n                None,\n                Some(time),", "            (\n                _,\n                Some(time),", "page, whole entry marked"),
    (RELAY, "if r.entries.len() > PAGE_ENTRIES {", "if false {", "page, 257 entries"),
    (RELAY, "if r.entries.len() > PAGE_ENTRIES {", "if r.entries.len() >= PAGE_ENTRIES {", "page, 256 entries"),
    (RELAY, "bytes > PAGE_BYTES && r.entries.len() > 1", "false", "page of 8 MiB and a byte"),
    (RELAY, "bytes > PAGE_BYTES && r.entries.len() > 1", "bytes >= PAGE_BYTES && r.entries.len() > 1", "page of 8 MiB"),
    (RELAY, "bytes > PAGE_BYTES && r.entries.len() > 1", "bytes > PAGE_BYTES", "page of one large entry"),
    (RELAY, "if slot.number().get() != at.get() + 1 {", "if false {", "a number missing in the middle"),
    (RELAY, "if slot.number().get() != at.get() + 1 {", "if slot.number().get() <= at.get() {", "a number missing at the start"),
    (RELAY, "if shown_past_last || silent {", "if silent {", "a last number below what is shown"),
    (RELAY, "if shown_past_last || silent {", "if shown_past_last {", "nothing shown while more is there"),
    (RELAY, "Ok(if page.last < self.seen {", "Ok(if false {", "a log that went back"),
    (RELAY, "        self.saw(page.last);\n", "        self.seen = page.last;\n", "a tail shown, then gone"),
    (RELAY, "self.seen = self.seen.max(last);", "", "a wait that announced more"),
    (RELAY, "        self.after = at;\n", "", "next entries, more to come"),
    (RELAY, "if e.number.get() != self.at.number.get() + 1 {", "if false {", "chain, entry read twice"),
    *[(RELAY, f"            .{f}\n", "", "chain, entry") for f in (
        "bytes(self.at.digest.as_bytes())", "number(e.number.get())", "number(e.time.get())", "bytes(e.device.as_str().as_bytes())",
        "bytes(e.request.as_str().as_bytes())", "bytes(e.kind.as_str().as_bytes())", "number(e.cites.number.get())",
        "bytes(e.cites.digest.as_bytes())", "bytes(e.payload.as_bytes())")],
    (RELAY, "(1..=WAIT_LOGS).contains(&r.after.len())", "!r.after.is_empty()", "wait, 257 logs"),
    (RELAY, "(1..=WAIT_LOGS).contains(&r.after.len())", "r.after.len() <= WAIT_LOGS", "wait, no log"),
    (RELAY, "(1..=PUBLISH_PACKAGES).contains(&r.packages.len())", "!r.packages.is_empty()", "publish, 65 packages"),
    (RELAY, "(1..=PUBLISH_PACKAGES).contains(&r.packages.len())", "r.packages.len() <= PUBLISH_PACKAGES", "publish, no package"),
    *[(RELAY, "matches!(r.error_code, Code::EntryTooLarge | Code::RateExceeded | Code::VolumeExceeded)",
       f"matches!(r.error_code, {' | '.join(c for c in ('Code::EntryTooLarge', 'Code::RateExceeded', 'Code::VolumeExceeded') if c != gone)})",
       f"refusal, {name} without its setting") for gone, name in (
        ("Code::EntryTooLarge", "entry_too_large"), ("Code::RateExceeded", "rate_exceeded"), ("Code::VolumeExceeded", "volume_exceeded"))],
    (RELAY, "r.setting.as_deref().is_none_or(str::is_empty)", "r.setting.is_none()", "refusal, empty setting"),
    (RELAY, "if r.error_code == Code::StaleNote && r.last_change.is_none() {", "if false {", "refusal, stale note without the change"),

    (MESSAGE, "if bytes.len() > MESSAGE_BYTES {", "if false {", "message of more than 64 KiB"),
    (MESSAGE, "if f == FORMAT => {}", "=> {}", "another version"),
    (MESSAGE, "if !kind_shape(&raw.kind) {", "if false {", "kind in capitals"),
    (MESSAGE, "(1..=24).contains(&s.len())", "!s.is_empty()", "kind of 25 letters"),
    (MESSAGE, "&& s.as_bytes()[0].is_ascii_lowercase()\n", "", "kind starting with a dash"),
    (MESSAGE, "raw.text.len() > TEXT_BYTES ||", "", "text of 16385 bytes"),
    (MESSAGE, "raw.text.len() > TEXT_BYTES", "raw.text.chars().count() > TEXT_BYTES", "text of 8193 characters"),
    (MESSAGE, "clean && !text.chars().all(char::is_whitespace)", "clean", "text blank"),
    *[(MESSAGE, there, new, f"text holding {name}") for there, new, name in (
        (r"'\0'..='\u{8}'", r"'\u{1}'..='\u{8}'", "NUL"), (r"'\u{b}'..='\u{1f}' | ", "", "terminal escape"), (r"'\u{b}'..='\u{1f}'", r"'\u{e}'..='\u{1f}'", "carriage return"),
        (r"'\u{7f}'..='\u{9f}'", r"'\u{80}'..='\u{9f}'", "delete"), (r"'\u{7f}'..='\u{9f}'", r"'\u{7f}'", "C1 control"),
        (r"'\u{ad}' | ", "", "soft hyphen"), (r"'\u{34f}' | ", "", "grapheme joiner"), (r"'\u{115f}'..='\u{1160}' | ", "", "Hangul filler"),
        (r" | '\u{17b4}'..='\u{17b5}'", "", "Khmer inherent vowel"), (r"'\u{180b}'..='\u{180f}' | ", "", "Mongolian selector"), (r"'\u{200b}' | ", "", "zero-width space"),
        (r"'\u{2028}'..='\u{202e}'", r"'\u{202a}'..='\u{202e}'", "line separator"), (r"'\u{2028}'..='\u{202e}'", r"'\u{2028}'..='\u{202d}'", "right-to-left override"),
        (r"'\u{2060}'..='\u{206f}'", r"'\u{2061}'..='\u{206f}'", "word joiner"), (r"'\u{2060}'..='\u{206f}'", r"'\u{2060}'..='\u{2064}'", "isolate"),
        (r"'\u{3164}' | ", "", "Hangul letter filler"), (r" | '\u{fe00}'..='\u{fe0d}'", "", "first variation selector"),
        (r"'\u{feff}' | ", "", "byte order mark"), (r"'\u{ffa0}' | ", "", "half-width filler"), (r" | '\u{fff0}'..='\u{fffb}'", "", "interlinear annotation"),
        (r"'\u{1bca0}'..='\u{1bca3}' | ", "", "shorthand control"), (r"'\u{1d173}'..='\u{1d17a}'", r"'\u{1d17a}'", "musical control"),
        (r"'\u{e0000}'..='\u{e0fff}'", r"'\u{e0100}'..='\u{e0fff}'", "tag"), (r"'\u{e0000}'..='\u{e0fff}'", r"'\u{e0000}'..='\u{e007f}'", "supplementary variation selector"))],
    (MESSAGE, "!b.is_whitespace() && !shapeless(b)", "!shapeless(b)", "text with joiner after a space"),
    (MESSAGE, "!b.is_whitespace() && !shapeless(b)", "!b.is_whitespace()", "text with two joiners"),
    (MESSAGE, "before.is_some_and(|b| shows(b)", "before.is_none_or(|b| shows(b)", "text with joiner first"),
    (MESSAGE, "(c == '\\u{200d}' && variation(b))", "variation(b)", "text with two variations"),
    (MESSAGE, "(c == '\\u{200d}' && variation(b))", "false", "text in emoji sequences"),
    (MESSAGE, "| '\\u{61c}' ", "", "text with Arabic mark after a joiner"),
    (MESSAGE, "        if !hidden(c) && placed(", "        if placed(", "tidy, characters nobody sees"),
    (MESSAGE, "if !hidden(c) && placed(out.chars().next_back(), c)", "if !hidden(c)", "tidy, a joiner left alone"),
    (MESSAGE, "'\\u{b}'..='\\r' | '\\u{85}'", "'\\u{85}'", "tidy, every line break"),
    (MESSAGE, "'\\u{b}'..='\\r' | '\\u{85}'", "'\\r' | '\\u{85}'", "tidy, every line break"),
    (MESSAGE, "raw.to.len() > ADDRESSES || ", "", "to 21 addresses"),
    (MESSAGE, " || (1..raw.to.len()).any(|i| raw.to[..i].contains(&raw.to[i]))", "", "to the same address twice"),
    (MESSAGE, ".filter(|h| *h <= HOPS)", "", "33 hops"),
    (MESSAGE, "        Value::Null => Err(D::Error::custom(\"a body is absent, never null\")),\n", "", "unknown kind, null body"),
    (MESSAGE, "(Identity::Agent(_), None) => return Err(Rejected::SessionMissing),", "", "note, session missing"),
    (MESSAGE, "(Identity::Person(_), Some(_)) => return Err(Rejected::SessionUnexpected),", "", "person with a session"),
    (MESSAGE, "raw.to.is_empty() && raw.reply_to", "raw.reply_to", "introduction to someone"),
    (MESSAGE, "&& raw.reply_to.is_none() ", "", "introduction as an answer"),
    (MESSAGE, " && hops == 0", "", "introduction after a hop"),
    (MESSAGE, "if !alone || !true_line {", "if !alone {", "introduction whose text says something else"),
    (MESSAGE, "i.line(l, s) == raw.text", "raw.text.starts_with(&i.line(l, s))", "introduction with a line more"),
    (MESSAGE, "[Self::English, Self::French]", "[Self::French, Self::French]", "introduction in English"),
    (MESSAGE, "(r.state == State::Refused) != r.reason.is_some() =>", "r.state == State::Refused && r.reason.is_none() =>", "receipt, a reason without a refusal"),
    (MESSAGE, "(r.state == State::Refused) != r.reason.is_some() =>", "r.state != State::Refused && r.reason.is_some() =>", "receipt, refused without a reason"),
    (MESSAGE, "if r.state != State::Done && r.generation.is_some() =>", "if false =>", "receipt, read under a claim"),
    (MESSAGE, "if r.generation == 0 {", "if false {", "claim, generation zero"),
    (MESSAGE, "(60..=86_400)", "(1..=86_400)", "claim of 59 seconds"),
    (MESSAGE, "(60..=86_400)", "(60..=90_000)", "claim of 86401 seconds"),
    (MESSAGE, "if body.is_none() { Ok(content) } else { Err(Rejected::Body) }", "Ok(content)", "note with a body"),
    (MESSAGE, "(None, Some(a), s) => Ok(Self::Agent(a, s)),", "(_, Some(a), s) => Ok(Self::Agent(a, s)),", "to a person and an agent at once"),
    (MESSAGE, "(Some(p), None, None) => Ok(Self::Person(p)),", "(Some(p), None, _) => Ok(Self::Person(p)),", "to a session of a person"),
    (MESSAGE, "(None, Some(a)) => Identity::Agent(a),", "(_, Some(a)) => Identity::Agent(a),", "answer to a message with two authors"),
    (MESSAGE, '"Nouvelle présentation"', '"Présentation"', "introduction lines"),
    (MESSAGE, "        Self::read(&bytes, author)?;\n", "", "a message written"),
    (MESSAGE, "text: raw.text,", "text: \"x\".to_owned(),", "note: reads as"),
    (MESSAGE, "_ => Ok(Self::Unknown(kind.to_owned())),", "_ => Ok(Self::Action),", "unknown kind"),

    (CLAIMS, "if self.messages.contains_key(&name) {", "if false {", "claims, the same identifier used again by its author"),
    (CLAIMS, "self.generation.checked_add(1) == Some(generation)", "generation > self.generation", "claims, a first claim of a high generation"),
    (CLAIMS, "let counts = free && self", "let counts = self", "claims, the next generation does not take held work"),
    (CLAIMS, "is_none_or(|h| h == by)", "is_none()", "claims, renewed by its holder"),
    (CLAIMS, "is_none_or(|h| h == by)", "is_none_or(|h| h.author == by.author)", "claims, another session of the same agent"),
    (CLAIMS, "time < *until", "time <= *until", "claims, it holds until its last second"),
    (CLAIMS, "time + u64::from(seconds)", "u64::from(seconds) + self.held.as_ref().map_or(time, |(_, u)| time.max(*u))", "claims, renewed by its holder"),
    (CLAIMS, "self.generation == generation && self.holder(time) == Some(by)", "self.holder(time) == Some(by)", "claims, done under an older generation of its holder"),
    (CLAIMS, "self.generation == generation && self.holder(time) == Some(by)", "self.generation == generation", "claims, done by someone who does not hold it"),
    (CLAIMS, "Some(g) if r.state == State::Done => {", "g if r.state == State::Done => {\n let g = g.or(std::num::NonZeroU32::new(1)).unwrap();", "claims, done without a claim changes nothing"),
    (CLAIMS, "Content::Introduction(_) => (None,", "Content::Introduction(_) => (Some(Work::default()),", "claims, an introduction cannot be claimed"),
    (CLAIMS, "                (None, effect)\n            }\n            Content::Introduction", "                (Some(Work::default()), effect)\n            }\n            Content::Introduction", "claims, a receipt cannot be claimed"),
    (CLAIMS, "                (None, effect)\n            }\n            Content::Receipt", "                (Some(Work::default()), effect)\n            }\n            Content::Receipt", "claims, a claim cannot be claimed"),

    (FRAME, DENY + "pub struct Point", "pub struct Point", "header of a note, unknown field in the position"),
    (FRAME, "to.is_empty() || ", "", "header of a welcome, for nobody"),
    (FRAME, " || !each_once", "", "header of a welcome, for a device given twice"),
    (FRAME, "statement > directory.number", "false", "header of a revocation, a statement not read yet"),
    (FRAME, "statement > directory.number", "statement >= directory.number", "header of a revocation, the last statement read"),
    (FRAME, "change.digest == cites.digest", "true", "frame, welcome after another change"),
    (FRAME, "if change.number.get() == cites.number.get() =>", "if false =>", "frame, welcome after the change it cites"),
    (FRAME, "change.number.get() < cites.number.get()", "true", "frame, welcome after a change its author had not read"),
    (FRAME, "content.starts_with(&PRIVATE_MESSAGE)", "content.starts_with(&PRIVATE_MESSAGE[..3])", "frame, change that is a public message"),
    (FRAME, "content.starts_with(&PRIVATE_MESSAGE)", "content.starts_with(&PRIVATE_MESSAGE[..1]) && content[2..4] == [0, 2]", "frame, change of another MLS version"),
    (FRAME, "content.starts_with(&WELCOME)", "content.starts_with(&WELCOME[..3])", "frame, welcome that is a change"),
    *[(FRAME, "Detail::Revocation { .. } | Detail::Checkpoint => content.is_empty()", f"{lax} => true, {kept} => content.is_empty()", f"frame, {k} with content") for k, lax, kept in (
        ("revocation", "Detail::Revocation { .. }", "Detail::Checkpoint"), ("checkpoint", "Detail::Checkpoint", "Detail::Revocation { .. }"))],
    *[(FRAME, f"            .{f}\n", "", "frame, change: signed") for f in (
        "bytes(self.log.as_str().as_bytes())", "bytes(self.device.as_str().as_bytes())", "bytes(self.request.as_str().as_bytes())",
        "bytes(kind.as_str().as_bytes())", "number(self.cites.number.get())")],
    (FRAME, "            .bytes(self.cites.digest.as_bytes())\n", "", "frame, change: signed"),
    (FRAME, 'ENTRY: &str = "agora.frame/0 entry"', 'ENTRY: &str = "agora.frame/0"', "frame, change: signed"),
    (FRAME, ".bind(entry.kind).bytes(bytes).bytes(content)", ".bind(entry.kind).bytes(content)", "frame, change: signed"),
    (FRAME, ".bind(entry.kind).bytes(bytes).bytes(content)", ".bind(entry.kind).bytes(bytes)", "frame, change: signed"),
    (FRAME, ".bind(entry.kind).bytes(bytes).bytes(content)", ".bind(entry.kind).bytes(&header.write()).bytes(content)", "frame, change, header with spaces and a later field: signed"),
    (FRAME, "self.bind(kind).bytes(&bytes).bytes(&content)", "self.bind(kind).bytes(&bytes)", "frame, change: to sign"),
    (FRAME, "self.bind(Kind::Note).bytes(&header.write())", "self.bind(Kind::Note)", "frame, note: bound"),
    (FRAME, "if kind == Kind::Note {", "if false {", "draft, a note"),
    (FRAME, "let header = Header::read(kind, &bytes)?;", "let header = header.clone();", "draft, a welcome for nobody"),
    (FRAME, "if !header.agrees(self.cites) {", "if false {", "draft, a welcome before its change"),
    (FRAME, "if !header.holds(&content) {", "if false {", "draft, a change that holds a welcome"),
    (FRAME, "Result<Append, Rejected> {\n        if signature.len() != SIGNATURE_BYTES {", "Result<Append, Rejected> {\n        if false {", "draft, a short signature"),
    (FRAME, "Kind::Note | Kind::Statement)", "Kind::Statement)", "frame reader, given a note"),
    (FRAME, "Kind::Note | Kind::Statement)", "Kind::Note)", "frame, statement that cites itself"),
    (FRAME, "        cites_the_past(entry)?;\n        let (format", "        let (format", "frame, checkpoint that cites itself"),
    (FRAME, "    cites_the_past(entry)?;\n    if !entry", "    if !entry", "frame, note that cites itself"),
    (FRAME, "e.cites.number.get() < e.number.get()", "e.cites.number.get() <= e.number.get()", "frame, checkpoint that cites itself"),
    (FRAME, "if format != FORMAT.as_bytes() {", "if false {", "frame, another version"),
    (FRAME, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Format } else { Rejected::Format }", "frame, another format"),
    (FRAME, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Framing } else { Rejected::Framing }", "frame, another version"),
    (FRAME, "        if format != FORMAT.as_bytes() {", "        encode::split::<3>(rest).ok_or(Rejected::Framing)?;\n        if format != FORMAT.as_bytes() {", "frame, another version, then anything"),
    (FRAME, "if !header.agrees(entry.cites) {", "if false {", "frame, welcome after a change its author had not read"),
    (FRAME, "if !header.holds(content) {", "if false {", "frame, change that is a public message"),
    (FRAME, "Err(Rejected::Content);\n        }\n        if signature.len() != SIGNATURE_BYTES {", "Err(Rejected::Content);\n        }\n        if false {", "frame, signature of 4626 bytes"),
    (FRAME, "Err(Rejected::Content);\n        }\n        if signature.len() != SIGNATURE_BYTES {", "Err(Rejected::Content);\n        }\n        if signature.len() < SIGNATURE_BYTES {", "frame, signature of 4628 bytes"),
    (FRAME, "if entry.kind != Kind::Note {", "if false {", "note reader, given a change"),
    (FRAME, "if !entry.payload.as_bytes().starts_with(&PRIVATE_MESSAGE) {", "if false {", "frame, note that is a public message"),
    (FRAME, "data.strip_prefix(&bound[..])", "data.get(bound.len()..)", "frame, note encrypted for another log"),

    *[(DIRECTORY, f'deserialize_with = "present", skip_serializing_if = "Option::is_none")]\n    {f}', f'skip_serializing_if = "Option::is_none")]\n    {f}', v) for f, v in (
        ("recovery: Option<Digest>", "line, device, recovery null"), ("person: Option<PersonId>", "line, revocation of an agent, person null"),
        ("agent: Option<AgentId>", "line, revocation of a person, agent null"), ("device: Option<DeviceId>", "line, revocation of a person, device null"))],
    (DIRECTORY, "(Some(p), None, None) => Target::Person(p)", "(Some(p), _, None) => Target::Person(p)", "line, revocation of a person and an agent"),
    (DIRECTORY, "(Some(p), None, None) => Target::Person(p)", "(Some(p), None, _) => Target::Person(p)", "line, revocation of a person and a device"),
    (DIRECTORY, "(None, Some(a), None) => Target::Agent(a)", "(None, Some(a), _) => Target::Agent(a)", "line, revocation of an agent and a device"),
    (DIRECTORY, "_ => return Err(Rejected::Unknown)", "_ => return Err(Rejected::Malformed)", "directory, payloads that are not a line"),
    (DIRECTORY, "if entry.kind != Kind::Statement {", "if false {", "directory, payloads that are not a line"),
    (DIRECTORY, "if format != FORMAT.as_bytes() {", "if false {", "directory, payloads that are not a line"),
    (DIRECTORY, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Format } else { Rejected::Format }", "directory, payloads that are not a line"),
    (DIRECTORY, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Framing } else { Rejected::Framing }", "directory, payloads that are not a line"),
    (DIRECTORY, "if fields.len() != attached.len() + line.by.len() {", "if fields.len() < attached.len() + line.by.len() {", "directory, payloads that are not a line"),
    (DIRECTORY, "if fields.len() != attached.len() + line.by.len() {", "if fields.len() < attached.len() || fields.len() > attached.len() + line.by.len() {", "directory, payloads that are not a line"),
    (DIRECTORY, "key.len() == KEY_BYTES && ", "", "directory, keys that are not the ones named"),
    (DIRECTORY, " && name.is_none_or(|name| fingerprint(key) == name)", "", "directory, keys that are not the ones named"),
    (DIRECTORY, "signature.len() == SIGNATURE_BYTES && ", "", "directory, signatures that do not hold"),
    (DIRECTORY, "signature.len() == SIGNATURE_BYTES && holds(key, &signed, signature)", "signature.len() == SIGNATURE_BYTES", "directory, signatures that do not hold"),
    (DIRECTORY, "signers.iter().zip(signatures).all(holds)", "signers.iter().zip(signatures).any(holds)", "directory, signatures that do not hold"),
    (DIRECTORY, "vec![Some(own.key), Some(own.authority)]", "vec![Some(own.authority), Some(own.key)]", "directory, keys that are not the ones named"),
    (DIRECTORY, "Fields::new(LINE).bytes(organisation.as_bytes()).bytes(line)", "Fields::new(LINE).bytes(line)", "directory, people, an agent and a second device"),
    (DIRECTORY, "Fields::new(LINE).bytes(organisation.as_bytes()).bytes(line)", "Fields::new(LINE).bytes(organisation.as_bytes())", "directory, people, an agent and a second device"),
    (DIRECTORY, 'LINE: &str = "agora.directory/0 line"', 'LINE: &str = "agora.directory/0"', "directory, people, an agent and a second device"),

    # Who signs what.
    (DIRECTORY, "(Statement::Organisation { .. }, [Signer::Organisation])", "(Statement::Organisation { .. }, [_])", "directory, an organisation signed by a device"),
    *[(DIRECTORY, "(Statement::Person { .. } | Statement::Checkpoint { .. }, [Signer::Organisation])", f"(Statement::Person {{ .. }}, {a}) | (Statement::Checkpoint {{ .. }}, {b})", f"directory, refused: {v}") for a, b, v in (
        ("[_]", "[Signer::Organisation]", "a person by a device"), ("[_]", "[Signer::Organisation]", "a person by a recovery code"),
        ("[Signer::Organisation, ..]", "[Signer::Organisation]", "a person by the organisation and a device"),
        ("[Signer::Organisation]", "[_]", "a checkpoint by a device"))],
    (DIRECTORY, "            (Statement::Revocation(_), [Signer::Organisation]) => organisation(),\n", "", "directory, a device revoked by the organisation"),
    (DIRECTORY, "Target::Person(_) => None,", "Target::Person(p) => Some(p),", "directory, refused: a revocation of a person by themselves"),
    (DIRECTORY, "self.agents.get(a).map(|(p, _)| p)", "self.agents.get(a).map(|_| person)", "directory, refused: a revocation of someone else's agent"),
    (DIRECTORY, "self.devices.get(d).map(|d| d.owner.person())", "self.devices.get(d).map(|_| person)", "directory, refused: a revocation by someone else"),
    (DIRECTORY, "if whose == Some(person) {", "if whose.is_none_or(|w| w == person) {", "directory, revocations of what is not there"),
    (DIRECTORY, "if whose == person { Ok", "if true { Ok", "directory, refused: an agent by someone else"),
    (DIRECTORY, "if whose == person && level == Level::Separate {", "if level == Level::Separate {", "directory, refused: a device by the separate one of someone else"),
    (DIRECTORY, "if whose == person && level == Level::Separate {", "if whose == person {", "directory, refused: a device by a shared one"),
    (DIRECTORY, "(Statement::Device { person, recovery: Some(_), .. }, [Signer::Recovery])", "(Statement::Device { person, .. }, [Signer::Recovery])", "directory, refused: a device by the code, without a new one"),
    (DIRECTORY, "if known == Some(fingerprint(code)) {", "if known.is_some() {", "directory, refused: a device by the code of someone else"),
    (DIRECTORY, "if known == Some(fingerprint(code)) {", "if self.keys.contains(&fingerprint(code)) {", "directory, refused: a device by the first code, replaced since"),
    (DIRECTORY, "Statement::Device { person, recovery: Some(_), .. },\n", "Statement::Device { person, .. },\n", "directory, refused: a device by two members, without a new code"),
    (DIRECTORY, "[Signer::Device(one), Signer::Device(two)],", "[Signer::Device(one), Signer::Device(two), ..],", "directory, refused: a device by three members"),
    (DIRECTORY, "if a != b && earlier(a)", "if earlier(a)", "directory, refused: a device by one member twice"),
    (DIRECTORY, "a != b && earlier(a) &&", "a != b &&", "directory, refused: a device by two members, the first came later"),
    (DIRECTORY, "self.people[id].at < p.at", "self.people[id].at <= p.at", "directory, refused: a device by its own person"),
    (DIRECTORY, " && earlier(b) {", " {", "directory, refused: a device by two members, the second came later"),
    (DIRECTORY, "is_none_or(|p| self.people[id].at < p.at)", "is_none_or(|p| self.people[id].at != p.at)", "directory, two members that the organisation has just invented"),
    (DIRECTORY, "self.devices.get(id).filter(|d| d.revoked.is_none()).ok_or", "self.devices.get(id).ok_or", "directory, a device revoked by itself"),
    (DIRECTORY, "self.devices.get(id).filter(|d| d.revoked.is_none()).ok_or", "self.devices.get(id).ok_or", "directory, two members, one of them revoked"),

    # What has a place after the lines before.
    (DIRECTORY, "self.people.get(person).is_some_and(|p| !p.revoked);", "self.people.contains_key(person);", "directory, a person revoked"),
    (DIRECTORY, "self.people.get(person).is_some_and(|p| !p.revoked);", "self.people.get(person).is_none_or(|p| !p.revoked);", "directory, two members for a stranger"),
    (DIRECTORY, "        let fields = encode::all(rest).ok_or(Rejected::Framing)?;\n        let line = Line::read(bytes)?;\n", "        let line = Line::read(bytes)?;\n        let fields = encode::all(rest).ok_or(Rejected::Framing)?;\n", "directory, the first reason that applies"),
    (DIRECTORY, "let new = each_once && keys", "let new = keys", "directory, identifiers and keys that served"),
    (DIRECTORY, "each_once && keys.iter().all(|k| !self.keys.contains(k))", "each_once", "directory, identifiers and keys that served"),
    (DIRECTORY, "let new = each_once && ids", "let new = ids", "directory, identifiers that served in another role"),
    (DIRECTORY, "each_once && ids.iter().all(|id| !self.ids.contains(*id))", "each_once", "directory, identifiers and keys that served"),
    (DIRECTORY, "*key != self.organisation || ", "", "directory, the line of another organisation"),
    (DIRECTORY, " || *log != self.log", "", "directory, the first line of an earlier directory"),
    (DIRECTORY, "unused(&[person.as_str(), own.device.as_str()])?;", "unused(&[person.as_str()])?;", "directory, identifiers and keys that served"),
    (DIRECTORY, "unused(&[person.as_str(), own.device.as_str()])?;", "unused(&[own.device.as_str()])?;", "directory, identifiers and keys that served"),
    (DIRECTORY, "unused(&[person.as_str(), own.device.as_str()])?;", "unused(&[person.as_str()])?;\n                unused(&[own.device.as_str()])?;", "directory, identifiers that served in another role"),
    (DIRECTORY, "                unused(&[own.device.as_str()])?;\n                let mut keys", "                let mut keys", "directory, identifiers and keys that served"),
    (DIRECTORY, "whose == person => unused(&[device.as_str()])?,", "whose == person => {}", "directory, identifiers that served in another role"),
    (DIRECTORY, "_ => unused(&[agent.as_str(), device.as_str()])?,", "_ => unused(&[device.as_str()])?,", "directory, identifiers that served in another role"),
    (DIRECTORY, "_ => unused(&[agent.as_str(), device.as_str()])?,", "_ => unused(&[agent.as_str()])?,", "directory, identifiers and keys that served"),
    (DIRECTORY, "fresh(&[own.key, own.authority, *recovery])", "fresh(&[own.key, own.authority])", "directory, identifiers and keys that served"),
    (DIRECTORY, "                keys.extend(recovery);\n", "", "directory, identifiers and keys that served"),
    (DIRECTORY, "Some((whose, _)) if whose == person => unused", "Some(_) => unused", "directory, identifiers and keys that served"),
    (DIRECTORY, "Some((whose, _)) if whose == person => unused(&[device.as_str()])?,\n", "", "directory, an agent on a second machine"),
    (DIRECTORY, "            self.ids.insert(id.as_str().to_owned());\n", "", "directory, identifiers and keys that served"),
    (DIRECTORY, "                self.ids.insert(person.as_str().to_owned());\n", "", "directory, identifiers and keys that served"),
    (DIRECTORY, "                self.ids.insert(agent.as_str().to_owned());\n", "", "directory, identifiers that served in another role"),
    (DIRECTORY, "if known.is_some_and(|(_, revoked)| *revoked) {", "if false {", "directory, an agent revoked"),
    (DIRECTORY, "Target::Person(p) => self.people.get(p).is_some_and(|p| !p.revoked)", "Target::Person(p) => self.people.contains_key(p)", "directory, a person revoked"),
    (DIRECTORY, "is_some_and(|(_, revoked)| !revoked)", "is_some()", "directory, an agent revoked"),
    (DIRECTORY, "self.devices.get(d).is_some_and(|d| d.revoked.is_none())", "self.devices.contains_key(d)", "directory, a device revoked by its person"),
    (DIRECTORY, "                };\n                if there { Ok(()) }", "                };\n                if there || true { Ok(()) }", "directory, revocations of what is not there"),
    (DIRECTORY, "if *read == self.checkpoint() {", "if read.lines == self.checkpoint().lines {", "directory, restored, with a line missing"),
    (DIRECTORY, "if *read == self.checkpoint() {", "if read.digest == self.checkpoint().digest {", "directory, restored, with a line missing"),
    (DIRECTORY, "if *read == self.checkpoint() {", "if self.digest_after(read.lines) == Some(read.digest) {", "directory, restored, with a line too many"),
    (DIRECTORY, "if *log != self.log {", "if false {", "directory, restored, with the checkpoints of the earlier log"),

    # What a line leaves behind.
    (DIRECTORY, "if !of_this_log {", "if !matches!(line.statement, Statement::Organisation { .. }) {", "directory, a checkpoint with nothing to close"),
    (DIRECTORY, "if !of_this_log {", "if !matches!(line.statement, Statement::Checkpoint { .. }) {", "directory, restored in another log, the same lines"),
    (DIRECTORY, 'Fields::new("agora.directory/0").bytes(organisation.as_bytes())', 'Fields::new("agora.directory/0")', "directory, people, an agent and a second device"),
    (DIRECTORY, "Fields::new(LINE).bytes(last.as_bytes()).bytes(bytes)", "Fields::new(LINE).bytes(bytes)", "directory, people, an agent and a second device"),
    (DIRECTORY, "Fields::new(LINE).bytes(last.as_bytes()).bytes(bytes)", "Fields::new(LINE).bytes(last.as_bytes()).bytes(&line.write())", "directory, a line with spaces and a later field"),
    (DIRECTORY, "                self.restorers.clone_from(restorers);\n", "", "directory, restored, then closed"),
    (DIRECTORY, "self.key.is_some() && self.restorers", "self.restorers", "directory, nothing before the organisation"),
    (DIRECTORY, "|d| *d != entry.device", "|_| false", "directory, restored, while another device posts"),
    (DIRECTORY, "|d| *d != entry.device", "|_| true", "directory, restored, then closed"),
    (DIRECTORY, "if !of_this_log && self", "if self", "directory, restored, while another device posts"),
    (DIRECTORY, "if !of_this_log && self", "if !matches!(line.statement, Statement::Checkpoint { .. }) && self", "directory, restored, and the device that posts is lost"),
    (DIRECTORY, "self.restorers.last()", "self.restorers.first()", "directory, restored, and the device that posts is lost"),
    (DIRECTORY, " || !goes_on", "", "directory, restored, and the first line that was signed comes late"),
    (DIRECTORY, "[] => self.restorers.is_empty(),", "[] => true,", "directory, restored, and the device that posts is lost"),
    (DIRECTORY, "[named @ .., _] => named == self.restorers,", "[named @ .., _] => named.len() >= self.restorers.len(),", "directory, restored, and the device that posts is lost"),
    (DIRECTORY, "[named @ .., _] => named == self.restorers,", "[named @ .., _] => named.starts_with(&self.restorers),", "directory, restored, and the device that posts is lost"),
    (DIRECTORY, "[named @ .., _] => named == self.restorers,", "[named @ .., _] => self.restorers.starts_with(named),", "directory, restored, and the device that posts is lost"),
    (DIRECTORY, "if self.restorers.is_empty() { fresh(&[*key]) } else { Ok(()) }", "Ok(())", "directory, a restore of what was not lost"),
    (DIRECTORY, "if self.restorers.is_empty() { fresh(&[*key]) } else { Ok(()) }", "Ok(())", "directory, identifiers and keys that served"),
    (DIRECTORY, "if self.restorers.is_empty() { fresh(&[*key]) } else { Ok(()) }", "fresh(&[*key])", "directory, restored, and the device that posts is lost"),
    (DIRECTORY, "Statement::Checkpoint { .. } => self.restorers.clear(),", "Statement::Checkpoint { .. } => {}", "directory, restored, then closed"),
    (DIRECTORY, "clone_from(restorers);\n                self.keys.insert(*key);", "clone_from(restorers);", "directory, identifiers and keys that served"),
    (DIRECTORY, "[own.key, own.authority, *recovery]);\n            }", "[own.key, own.authority]);\n            }", "directory, identifiers and keys that served"),
    (DIRECTORY, "self.keys.extend([own.key, own.authority]);", "self.keys.extend([own.key]);", "directory, identifiers and keys that served"),
    (DIRECTORY, "self.keys.extend([own.key, own.authority]);", "self.keys.extend([own.authority]);", "directory, identifiers and keys that served"),
    (DIRECTORY, "                    self.keys.insert(*new);\n", "", "directory, identifiers and keys that served"),
    (DIRECTORY, "                self.agents.insert(agent.clone(), (person.clone(), false));\n                self.keys.insert(*key);", "                self.agents.insert(agent.clone(), (person.clone(), false));", "directory, identifiers and keys that served"),
    (DIRECTORY, "                    p.recovery = *new;\n", "", "directory, the recovery code serves once"),
    (DIRECTORY, "                    person.revoked = true;\n", "", "directory, a person revoked"),
    (DIRECTORY, "                self.agents.values_mut().filter(|(whose, _)| whose == p).for_each(|a| a.1 = true);\n", "", "directory, a person revoked"),
    (DIRECTORY, "                    agent.1 = true;\n", "", "directory, an agent revoked"),
    (DIRECTORY, "Target::Person(p) => device.owner.person() == p,", "Target::Person(p) => matches!(&device.owner, Owner::Person(q) if p == q),", "directory, a person revoked"),
    (DIRECTORY, "matches!(&device.owner, Owner::Agent(b, _) if a == b)", "false", "directory, an agent revoked"),
    (DIRECTORY, "if gone && device.revoked.is_none() {", "if gone {", "directory, a device revoked before its person keeps its first line"),
    (DIRECTORY, "d.enrolled <= at && ", "", "directory, people, an agent and a second device: devices"),
    (DIRECTORY, "d.enrolled <= at", "d.enrolled < at", "directory, people, an agent and a second device: devices"),
    (DIRECTORY, "is_none_or(|r| r > at)", "is_none_or(|r| r >= at)", "directory, a device revoked by its person: devices"),
    (DIRECTORY, "is_none_or(|r| r > at)", "is_none()", "directory, a device revoked by its person: devices"),
    (DIRECTORY, "authority: authority.map(<[u8]>::to_vec),", "authority: authority.map(|_| keys[0].to_vec()),", "a person's device"),

    (IDS, "(1..=32).contains(&s.len())", "!s.is_empty()", "policy, not named 'aaaa"),
    (IDS, "|s| (1..=32).contains(&s.len())\n        && s.as_bytes()[0].is_ascii_lowercase()", "|s| (1..=32).contains(&s.len())", "policy, not named '2x'"),
    (IDS, "b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')", "b.is_ascii_alphanumeric() || b == b'-' || b == b' ')", "policy, not named 'release room'"),
    (POLICY, 'deserialize_with = "present", ', "", "policy, replaces null"),
    (POLICY, "(1..=ADMINS).contains(&policy.admins.len())", "policy.admins.len() <= ADMINS", "policy, no administrator"),
    (POLICY, "(1..=ADMINS).contains(&policy.admins.len())", "!policy.admins.is_empty()", "policy, 21 administrators"),
    (POLICY, "ADMINS: usize = 20", "ADMINS: usize = 19", "policy, 20 administrators"),
    (POLICY, " || !each_once", "", "policy, an administrator given twice"),
    (POLICY, "if known { Ok(policy) } else { Err(Rejected::Unknown) }", "if known || true { Ok(policy) } else { Err(Rejected::Unknown) }", "policy, a field of a later version"),
    (POLICY, "Self::read(&bytes).is_ok().then_some(bytes)", "Some(bytes)", "a policy without administrator"),
    (POLICY, 'POLICY: &str = "agora.policy/0 policy"', 'POLICY: &str = "agora.policy/0"', "channel, restricted: who lets in: digest"),
    (POLICY, "Fields::new(FORMAT).bytes(policy).bytes(signature)", "Fields::new(FORMAT).bytes(signature).bytes(policy)", "a policy sealed again"),
    (POLICY, "matches!(owner, Owner::Person(p) if self.admins.contains(p))", "self.admins.contains(owner.person())", "channel, restricted: who lets in: change 2"),
    (POLICY, "matches!(owner, Owner::Person(p) if self.admins.contains(p))", "matches!(owner, Owner::Person(_))", "channel, restricted: who lets in: change 5"),
    (POLICY, "p == newcomer.person() || self.class != Class::Restricted", "self.class != Class::Restricted", "channel, restricted: who lets in: change 7"),
    (POLICY, "p == newcomer.person() || self.class != Class::Restricted", "true || p == newcomer.person()", "channel, restricted: who lets in: change 5"),
    (POLICY, "p == newcomer.person() || self.class != Class::Restricted", "p == newcomer.person() || self.class == Class::Public", "channel, internal: who lets in: change 3"),
    (POLICY, "Owner::Agent(..) => self.class == Class::Public,", "Owner::Agent(..) => self.class != Class::Restricted,", "channel, internal: who lets in: change 2"),
    (POLICY, "Owner::Agent(..) => self.class == Class::Public,", "Owner::Agent(..) => false,", "channel, public: who lets in: change 2"),
    (POLICY, "Owner::Agent(..) => self.class == Class::Public,", "Owner::Agent(_, p) => self.class == Class::Public || p == newcomer.person(),", "channel, restricted: who lets in: change 3"),
    (POLICY, "self.administers(author) || matches!(author, Owner::Person(p) if p == leaver.person())", "self.administers(author)", "channel, public: who removes: change 5"),
    (POLICY, "self.administers(author) || matches!(author, Owner::Person(p) if p == leaver.person())", "author.person() == leaver.person()", "channel, public: who removes: change 1"),
    (POLICY, "self.administers(author) || matches!(author, Owner::Person(p) if p == leaver.person())", "self.administers(author) || author.person() == leaver.person()", "channel, public: who removes: change 3"),
    (POLICY, "self.administers(author) || matches!(author, Owner::Person(p) if p == leaver.person())", "self.administers(author) || matches!(author, Owner::Person(_))", "channel, public: who removes: change 6"),
    (POLICY, "Writers::People => matches!(author, Owner::Person(_)),", "Writers::People => true,", "channel, people write: writer 4"),
    (POLICY, "Writers::Admins => self.administers(author),", "Writers::Admins => matches!(author, Owner::Person(_)),", "channel, admins write: writer 2"),
    (POLICY, "if !change.adds.iter().all(", "if !change.adds.is_empty() && !change.adds.iter().any(", "channel, restricted: who lets in: change 8"),
    (POLICY, "if !change.removes.iter().all(", "if !change.removes.is_empty() && !change.removes.iter().any(", "channel, public: who removes: change 8"),
    (POLICY, "|old| old.revoked || ", "|old| ", "channel, public: who removes: change 11"),
    (POLICY, "Some(key) if self.policy.administers(author) => key,", "Some(key) => key,", "channel, administrators change: change 1"),
    (POLICY, "if policy.by != *change.author {", "if false {", "channel, policies that do not count: change 1"),
    (POLICY, "if policy.channel != self.policy.channel {", "if false {", "channel, policies that do not count: change 4"),
    (POLICY, "if policy.replaces != Some(self.digest) {", "if false {", "channel, policies that do not count: change 5"),
    (POLICY, "if policy.replaces != Some(self.digest) {", "if policy.replaces.is_some_and(|d| d != self.digest) {", "channel, policies that do not count: change 5"),
    (POLICY, "if policy.replaces != Some(self.digest) {", "if policy.replaces.is_none() {", "channel, administrators change: change 7"),
    (POLICY, "signature.len() != SIGNATURE_BYTES || ", "", "channel, policies that do not count: change 7"),
    (POLICY, "signature.len() != SIGNATURE_BYTES || !holds(key, &signed, signature)", "signature.len() != SIGNATURE_BYTES", "channel, policies that do not count: change 9"),
    (POLICY, "!holds(key, &signed, signature)", "!holds(key, bytes, signature)", "channel, administrators change: change 2"),
    (POLICY, "        if !known {\n            return Err(Rejected::Unknown);\n        }\n", "", "channel, policies of a later version: change 3"),
    (POLICY, "Ok(Some(Self { policy, digest: sha384(&signed) }))", "Ok(Some(Self { policy: self.policy.clone(), digest: sha384(&signed) }))", "channel, administrators change: change 2, opened"),
    (POLICY, "Ok(Some(Self { policy, digest: sha384(&signed) }))", "Ok(Some(Self { policy, digest: sha384(&Policy::to_sign(&change.policy.unwrap()[..1])) }))", "channel, administrators change: change 2"),
    (POLICY, "digest: sha384(&Policy::to_sign(bytes)) })", "digest: sha384(content) })", "channel, restricted: who lets in: digest"),
    (POLICY, "if format != FORMAT.as_bytes() {", "if false {", "channel, opened with another format"),
    (POLICY, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Format } else { Rejected::Format }", "channel, opened with another format"),
    (POLICY, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Framing } else { Rejected::Framing }", "channel, opened with a later version"),
    (POLICY, "matches!(self, Self::Format | Self::Unknown)", "matches!(self, Self::Format)", "channel, policies of a later version: change 3, pauses"),
    (POLICY, "matches!(self, Self::Format | Self::Unknown)", "matches!(self, Self::Unknown)", "channel, policies of a later version: change 1, pauses"),
]


def run(tree, env):
    p = subprocess.run(["cargo", "test", "--offline", "--test", "vectors", "--no-fail-fast", "--", "--skip", "every_rule_counts"], cwd=tree, env=env, capture_output=True, text=True)
    return p.returncode, [l for l in p.stdout.splitlines() if l.startswith("VECTOR ")], p.stdout + p.stderr


def main():
    shard, of = map(int, sys.argv[sys.argv.index("--shard") + 1].split("/")) if "--shard" in sys.argv else (1, 1)
    kept = [m for m in MUTANTS if "--only" not in sys.argv or m[0] == SRC[sys.argv[sys.argv.index("--only") + 1]]]
    mutants, wrong = kept[shard - 1::of], 0
    with tempfile.TemporaryDirectory(prefix="agora-mutants-") as tmp:
        tree = pathlib.Path(tmp) / "agora"
        for part in ("Cargo.toml", "Cargo.lock"):
            tree.mkdir(exist_ok=True); shutil.copy(ROOT / part, tree / part)
        # Files dated now: cargo would take an older build for the one of this copy.
        for part in ("crates", "docs"): shutil.copytree(ROOT / part, tree / part, copy_function=shutil.copyfile)
        env = {**os.environ, "CARGO_TARGET_DIR": str(ROOT / f"target/mutants-{shard}")}
        code, seen, out = run(tree, env)
        if code: sys.exit(f"the vectors already fail without any change:\n{out[-3000:]}")
        for file, old, new, vector in mutants:
            path = tree / file
            source = path.read_text()
            if source.count(old) != 1:
                print(f"STALE   {file}: found {source.count(old)} times: {old!r}"); wrong += 1; continue
            path.write_text(source.replace(old, new))
            code, seen, out = run(tree, env)
            path.write_text(source)
            if "could not compile" in out: print(f"BROKEN  {file}: {old!r} -> {new!r}\n{out[-1500:]}"); wrong += 1
            elif vector.startswith("panic: "):
                if vector[7:] not in out: print(f"MISSED  {file}: {old!r}, expected {vector!r}"); wrong += 1
            elif not any(l.startswith(f"VECTOR {vector}") for l in seen):
                print(f"MISSED  {file}: {old!r}, expected {vector!r}, got {len(seen)} other failures: {seen[:2]}"); wrong += 1
    print(f"{len(mutants) - wrong} of {len(mutants)} mutants caught")
    sys.exit(bool(wrong))


main()
