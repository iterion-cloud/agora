#!/usr/bin/env python3
"""Removes each rule once, in a copy, and checks that the vectors notice.

A mutant is caught when a vector whose name holds the expected text fails. For
the relay in memory, it is a check of `agora-conformance`. A mutant that does
not compile, or that fails on something else, is an error of this list. The
schemas have their own test, `every_rule_counts`. Nothing is written outside a
temporary directory and `target/`.

`--shard 1/3` runs one third of the list, with a build directory of its own, so
that three runs can go side by side. `--only directory` keeps the rules of one
source file.

`--inputs` runs nothing: it prints the digest of the files that decide the
verdict. CI skips the list when a run whose record it can read has passed for the
same digest.
"""
import functools, hashlib, os, pathlib, re, subprocess, sys, tempfile, tomllib

print = functools.partial(print, flush=True)

ROOT = pathlib.Path(__file__).resolve().parent.parent
CRATE = "crates/agora-contract/"
SRC = {n: CRATE + f"src/{n}.rs" for n in ("ids", "relay", "message", "encode", "json", "claims", "frame", "directory", "policy", "harness", "config")}
IDS, RELAY, MESSAGE, ENCODE, JSON, CLAIMS, FRAME, DIRECTORY, POLICY, HARNESS, CONFIG = SRC.values()
REFERENCE = SRC["reference"] = "crates/agora-conformance/src/reference.rs"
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
    (IDS, "(1..=64).contains(&s.len())\n        && s.bytes()", "(1..=65).contains(&s.len())\n        && s.bytes()", "access, long account"),
    (IDS, "(1..=64).contains(&s.len())\n        && s.bytes()", "(0..=64).contains(&s.len())\n        && s.bytes()", "access, empty account"),
    (IDS, "(1..=24).contains(&word.len())", "!word.is_empty()", "session refused 'abbbb"),
    (IDS, "&& word.as_bytes()[0].is_ascii_lowercase()", "", "session refused '1gora"),
    (IDS, "&& word.bytes().all(|b| small(b) || b == b'-')", "", "session refused 'ago ra"),
    (IDS, "&& tail.as_bytes()[0] == b'-'", "", "session refused 'agora7k3q'"),
    (IDS, "&& tail.bytes().skip(1).all(small)", "", "session refused 'agora-7K3q'"),
    (IDS, "|s| s.is_ascii()\n        && s.len()", "|s| s.len()", "panic: byte index"),
    (IDS, "|s| s.chars().count() <= 40\n        &&", "|s|", "role refused 'éééé"),
    (IDS, "s.chars().count() <= 40", "s.len() <= 40", "role 'éééé"),
    (IDS, "        && s.chars().next().is_some_and(latin)\n", "", "role refused ' relecture'"),
    (IDS, "        && s.chars().all(|c| latin(c) || \" _'’-\".contains(c))", "", "role refused 'relecture, modèle gpt-6-sol'"),
    (IDS, "\" _'’-\".contains(c)", "\" _'’-,\".contains(c)", "role refused 'relecture, modèle gpt-6-sol'"),
    (IDS, "\" _'’-\".contains(c)", "\" _'’-.\".contains(c)", "role refused 'relecture.'"),
    (IDS, "\" _'’-\".contains(c)", "\" _'-\".contains(c)", 'role "l\'outil d’essai - v2_b"'),
    (IDS, "'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ſ'", "'À'..='ö' | 'ø'..='ſ'", "role refused '3×2'"),
    (IDS, "'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ſ'", "'À'..='Ö' | 'Ø'..='ſ'", "role refused '6÷2'"),
    (IDS, "'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ſ'", "'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ƀ'", "role refused 'ƀ'"),
    (IDS, "c.is_ascii_alphanumeric() || matches!(c, 'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ſ')", "c.is_alphanumeric()", "role refused 'проверка'"),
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
    (MESSAGE, "(Identity::Agent(_), None) if content.speaks() => {", "(Identity::Agent(_), None) if false => {", "note, session missing"),
    (MESSAGE, "(Identity::Agent(_), None) if content.speaks() => {", "(Identity::Agent(_), None) => {", "receipt, received, by the client alone"),
    (MESSAGE, "(_, Some(_)) => return Err(Rejected::SessionUnexpected),", "(Identity::Agent(_), Some(_)) => return Err(Rejected::SessionUnexpected),", "person with a session"),
    (MESSAGE, "(Identity::Agent(_), Some(_)) if !content.unattended() => {}", "(Identity::Agent(_), Some(_)) => {}", "stop by a session"),
    (MESSAGE, "matches!(self, Self::Stop) || matches", "matches", "stop by a session"),
    (MESSAGE, "State::Received | State::Refused)", "State::Received)", "receipt, refused, by a session"),
    (MESSAGE, "State::Received | State::Refused)", "State::Refused)", "receipt, received, by a session"),
    (MESSAGE, "!self.unattended() && !matches!(self, Self::Unknown(_))", "!self.unattended()", "unknown kind, by the client alone"),
    (MESSAGE, "if !content.may_come_from(author) {", "if !content.may_come_from(author) && !matches!((author, &raw.session), (Identity::Person(_), Some(_))) {", "draft by a person with a session"),
    (MESSAGE, "            Self::Draft(_) => matches!(author, Identity::Agent(_)),\n", "", "draft by a person"),
    (MESSAGE, "Self::Configuration(_) | Self::Approval(_) | Self::Decline(_) => {", "Self::Approval(_) | Self::Decline(_) => {", "configuration by an agent"),
    (MESSAGE, "Self::Configuration(_) | Self::Approval(_) | Self::Decline(_) => {", "Self::Configuration(_) | Self::Decline(_) => {", "approval by an agent"),
    (MESSAGE, "Self::Configuration(_) | Self::Approval(_) | Self::Decline(_) => {", "Self::Configuration(_) | Self::Approval(_) => {", "decline by an agent"),
    (MESSAGE, "r.why.contains(&Held::WiderAudience) == r.sources.is_empty()", "r.why.contains(&Held::WiderAudience) && r.sources.is_empty()", "draft held for secret, with sources"),
    (MESSAGE, "r.why.contains(&Held::WiderAudience) == r.sources.is_empty()", "!r.why.contains(&Held::WiderAudience) && !r.sources.is_empty()", "draft for a wider audience, no source"),
    (MESSAGE, "r.why.contains(&Held::WiderAudience) == r.sources.is_empty()", "(r.why[0] == Held::WiderAudience) == r.sources.is_empty()", "draft held for every reason"),
    (MESSAGE, "r.why.contains(&Held::WiderAudience) == r.sources.is_empty()", "(*r.why == [Held::WiderAudience]) == r.sources.is_empty()", "draft held for every reason"),
    (MESSAGE, "SOURCES: usize = 256", "SOURCES: usize = 255", "draft, 256 sources"),
    (MESSAGE, "SOURCES: usize = 256", "SOURCES: usize = 257", "draft, 257 sources"),
    (MESSAGE, "r.sources.len() > SOURCES || !each_once", "r.sources.len() > SOURCES", "draft, a source given twice"),
    (MESSAGE, "    #[serde(default)]\n    sources", "    sources", "draft held for secret"),
    (MESSAGE, '    #[serde(skip_serializing_if = "Vec::is_empty")]\n    pub sources', "    pub sources", "draft held for secret"),
    (MESSAGE, '    #[serde(skip_serializing_if = "Option::is_none")]\n    pub answers', "    pub answers", "draft"),
    (MESSAGE, '    #[serde(default, deserialize_with = "present")]\n    answers', "    #[serde(default)]\n    answers", "draft that answers entry null"),
    (MESSAGE, "if raw.reply_to.is_none() && is_answer {", "if false {", "draft that answers an entry and no message"),
    (MESSAGE, "if raw.reply_to.is_none() && is_answer {", "if raw.reply_to.is_none() && is_answer && content.may_come_from(author) {", "draft by a person, that answers an entry and no message"),
    (MESSAGE, "if raw.reply_to.is_none() && is_answer {", "if raw.reply_to.is_none() && matches!(content, Content::Draft(_)) {", "draft"),
    (MESSAGE, '"stop" => bare(Self::Stop)', '"stop" => Ok(Self::Stop)', "stop with a body"),
    (MESSAGE, 'APPROVAL: &str = "agora.message/0 approval"', 'APPROVAL: &str = "agora.message/0"', "approval, by the owner"),
    (MESSAGE, "        Fields::new(APPROVAL)\n            .bytes(agent.as_str().as_bytes())\n", "        Fields::new(APPROVAL)\n", "approval, for another agent"),
    (MESSAGE, "            .bytes(scope.as_str().as_bytes())\n", "", "approval, signed for once, shown for a day"),
    (MESSAGE, 'Self::Day => "day"', 'Self::Day => "once"', "approval, signed for once, shown for a day"),
    (MESSAGE, "            .bytes(digest.as_bytes())\n", "", "approval, of another draft"),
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
    (MESSAGE, "{start} : rôle {role}, harnais", "{start} : harnais", "introduction lines"),
    (MESSAGE, "{start}: role {role}, harness", "{start}: harness", "introduction lines"),
    (MESSAGE, 'deserialize_with = "present", skip_serializing_if = "Option::is_none")]\n    pub role', 'skip_serializing_if = "Option::is_none")]\n    pub role', "introduction, body.role null"),
    (MESSAGE, '"Nouvelle présentation"', '"Présentation"', "introduction lines"),
    (MESSAGE, "        Self::read(&bytes, author)?;\n", "", "a message written"),
    (MESSAGE, "text: raw.text,", "text: \"x\".to_owned(),", "note: reads as"),
    (MESSAGE, "_ => Ok(Self::Unknown(kind.to_owned())),", "_ => Ok(Self::Action),", "unknown kind"),

    (CLAIMS, "if is_taken {", "if false {", "claims, the same identifier used again by its author"),
    (CLAIMS, "<= TAKEN", "< TAKEN", "claims, the same identifier 2,000 entries later"),
    (CLAIMS, "<= TAKEN", "<= TAKEN + 1", "claims, the same identifier 2,001 entries later"),
    (CLAIMS, "        self.used.insert(number, name.clone());\n        if is_taken {\n            return Effect::Duplicate;\n        }\n", "        if is_taken {\n            return Effect::Duplicate;\n        }\n        self.used.insert(number, name.clone());\n", "claims, an identifier that is used again stays taken"),
    (CLAIMS, "        self.works.remove(&name);\n", "", "claims, an identifier used later for what cannot be claimed"),
    (CLAIMS, "self.generation.checked_add(1) == Some(generation)", "generation > self.generation", "claims, a first claim of a high generation"),
    (CLAIMS, "let counts = free && self", "let counts = self", "claims, the next generation does not take held work"),
    (CLAIMS, "is_none_or(|h| h == by)", "is_none()", "claims, renewed by its holder"),
    (CLAIMS, "is_none_or(|h| h == by)", "is_none_or(|h| h.author == by.author)", "claims, another session of the same agent"),
    (CLAIMS, "time < *until", "time <= *until", "claims, it holds until its last second"),
    (CLAIMS, "time + u64::from(seconds)", "u64::from(seconds) + self.held.as_ref().map_or(time, |(_, u)| time.max(*u))", "claims, renewed by its holder"),
    (CLAIMS, "self.generation == generation && self.holder(time) == Some(by)", "self.holder(time) == Some(by)", "claims, done under an older generation of its holder"),
    (CLAIMS, "self.generation == generation && self.holder(time) == Some(by)", "self.generation == generation", "claims, done by someone who does not hold it"),
    (CLAIMS, "Some(g) if r.state == State::Done => {", "g if r.state == State::Done => {\n let g = g.or(std::num::NonZeroU32::new(1)).unwrap();", "claims, done without a claim changes nothing"),
    (CLAIMS, "Content::Introduction(_)\n            | ", "Content::Introduction(_) => {\n                self.works.insert(name, Work::default());\n                Effect::None\n            }\n            ", "claims, an introduction cannot be claimed"),
    *[(CLAIMS, f"            | Content::{k}{end}", f"            => Effect::None,\n            Content::{k} => {{\n                self.works.insert(name, Work::default());\n                Effect::None\n            }}\n            Content::Introduction(_){end}", f"claims, {name} cannot be claimed") for k, name, end in (
        ("Configuration(_)", "configuration", "\n"), ("Stop", "stop", "\n"), ("Draft(_)", "draft", "\n"), ("Approval(_)", "approval", "\n"), ("Decline(_)", "decline", " =>"))],
    (CLAIMS, "                _ => Effect::None,\n            },", "                _ => {\n                    self.works.insert(name, Work::default());\n                    Effect::None\n                }\n            },", "claims, a receipt cannot be claimed"),
    (CLAIMS, "if counts { Effect::Claimed } else", "if counts {\n                    self.works.insert(name, Work::default());\n                    Effect::Claimed\n                } else", "claims, a claim cannot be claimed"),

    (FRAME, DENY + "pub struct Point", "pub struct Point", "header of a note, unknown field in the position"),
    (FRAME, "to.is_empty() || ", "", "header of a welcome, for nobody"),
    (FRAME, " || !each_once", "", "header of a welcome, for a device given twice"),
    (FRAME, "statement > directory.number", "false", "header of a revocation, a statement not read yet"),
    (FRAME, "statement > directory.number", "statement >= directory.number", "header of a revocation, the last statement read"),
    (FRAME, "change.digest != at.digest", "false", "frame, welcome after another change"),
    (FRAME, "change.number.get() > at.number.get()", "change.number.get() >= at.number.get()", "frame, welcome after the change it cites"),
    (FRAME, "change.number.get() > at.number.get()", "false", "frame, welcome after a change its author had not read"),
    (FRAME, "content.starts_with(&PRIVATE_MESSAGE)", "content.starts_with(&PRIVATE_MESSAGE[..3])", "frame, change that is a public message"),
    (FRAME, "content.starts_with(&PRIVATE_MESSAGE)", "content.starts_with(&PRIVATE_MESSAGE[..1]) && content[2..4] == [0, 2]", "frame, change of another MLS version"),
    (FRAME, "content.starts_with(&WELCOME)", "content.starts_with(&WELCOME[..3])", "frame, welcome that is a change"),
    *[(FRAME, "Detail::Revocation { .. } | Detail::Checkpoint | Detail::Join => content.is_empty()", f"{lax} => true, {kept} => content.is_empty()", f"frame, {k} with content") for k, lax, kept in (
        ("revocation", "Detail::Revocation { .. }", "Detail::Checkpoint | Detail::Join"), ("checkpoint", "Detail::Checkpoint", "Detail::Revocation { .. } | Detail::Join"),
        ("join", "Detail::Join", "Detail::Revocation { .. } | Detail::Checkpoint"))],
    (RELAY, 'Self::Join => "join"', 'Self::Join => "change"', "frame, join: signed"),
    (FRAME, "if !from_the_start(log, entry.kind, entry.cites) {", "if false {", "frame, join that cites an entry"),
    (FRAME, "if !from_the_start(log, entry.kind, entry.cites) {", "if !from_the_start(log, entry.kind, entry.cites) && encode::first(entry.payload.as_bytes()).is_some_and(|(f, _)| f == FORMAT.as_bytes()) {", "frame, join that cites an entry, in another version"),
    (FRAME, "cites == Chain::start(log).position()", "cites.number.get() == 0", "frame, join that cites the start of another log"),
    (FRAME, "kind != Kind::Join || cites", "cites", "frame, change"),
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
    (FRAME, "let header = Header::read_at(kind, &bytes, Some(self.cites))?;", "let header = header.clone();", "draft, a welcome for nobody"),
    (FRAME, "Header::read_at(kind, &bytes, Some(self.cites))?", "Header::read(kind, &bytes)?", "draft, a welcome before its change"),
    (FRAME, "if !from_the_start(self.log, kind, self.cites) {", "if false {", "draft, a join after an entry"),
    (FRAME, "if !header.holds(&content) {", "if false {", "draft, a change that holds a welcome"),
    (FRAME, "Result<Append, Rejected> {\n        if signature.len() != SIGNATURE_BYTES {", "Result<Append, Rejected> {\n        if false {", "draft, a short signature"),
    (FRAME, "Kind::Note | Kind::Statement)", "Kind::Statement)", "frame reader, given a note"),
    (FRAME, "Kind::Note | Kind::Statement)", "Kind::Note)", "frame, statement that cites itself"),
    (FRAME, "        cites_the_past(entry)?;\n        if", "        if", "frame, checkpoint that cites itself"),
    (FRAME, "    cites_the_past(entry)?;\n    if !entry", "    if !entry", "frame, note that cites itself"),
    (FRAME, "e.cites.number.get() < e.number.get()", "e.cites.number.get() <= e.number.get()", "frame, checkpoint that cites itself"),
    (FRAME, "if format != FORMAT.as_bytes() {", "if false {", "frame, another version"),
    (FRAME, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Format } else { Rejected::Format }", "frame, another format"),
    (FRAME, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Framing } else { Rejected::Framing }", "frame, another version"),
    (FRAME, "        if format != FORMAT.as_bytes() {", "        encode::split::<3>(rest).ok_or(Rejected::Framing)?;\n        if format != FORMAT.as_bytes() {", "frame, another version, then anything"),
    (FRAME, "Header::read_at(entry.kind, bytes, Some(entry.cites))?", "Header::read(entry.kind, bytes)?", "frame, welcome after a change its author had not read"),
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
    (DIRECTORY, "[own.key, own.authority, recovery]);\n            }", "[own.key, own.authority]);\n            }", "directory, identifiers and keys that served"),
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
    (DIRECTORY, "d.enrolled <= at", "true", "directory, people, an agent and a second device: devices"),
    (DIRECTORY, "d.enrolled <= at", "d.enrolled < at", "directory, people, an agent and a second device: devices"),
    (DIRECTORY, "is_none_or(|r| r > at)", "is_none_or(|r| r >= at)", "directory, a device revoked by its person: devices"),
    (DIRECTORY, "is_none_or(|r| r > at)", "is_none()", "directory, a device revoked by its person: devices"),
    (DIRECTORY, "authority: authority.map(<[u8]>::to_vec),", "authority: authority.map(|_| keys[0].to_vec()),", "a person's device"),

    (IDS, "(1..=32).contains(&s.len())\n        && s.as_bytes()", "!s.is_empty()\n        && s.as_bytes()", "policy, not named 'aaaa"),
    (IDS, "|s| (1..=32).contains(&s.len())\n        && s.as_bytes()[0].is_ascii_lowercase()", "|s| (1..=32).contains(&s.len())", "policy, not named '2x'"),
    (IDS, "(1..=32).contains(&s.len())\n        && s.as_bytes()[0].is_ascii_lowercase()\n        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')", "(1..=32).contains(&s.len())\n        && s.as_bytes()[0].is_ascii_lowercase()\n        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b' ')", "policy, not named 'release room'"),
    (POLICY, 'deserialize_with = "present", skip_serializing_if = "Option::is_none")]\n    pub replaces', 'skip_serializing_if = "Option::is_none")]\n    pub replaces', "policy, replaces null"),
    (POLICY, "(1..=ADMINS).contains(&policy.admins.len())", "policy.admins.len() <= ADMINS", "policy, no administrator"),
    (POLICY, "(1..=ADMINS).contains(&policy.admins.len())", "!policy.admins.is_empty()", "policy, 21 administrators"),
    (POLICY, "ADMINS: usize = 20", "ADMINS: usize = 19", "policy, 20 administrators"),
    (POLICY, " || !each_once", "", "policy, an administrator given twice"),
    (POLICY, "if known { Ok(policy) } else { Err(Rejected::Unknown) }", "if known || true { Ok(policy) } else { Err(Rejected::Unknown) }", "policy, a field of a later version"),
    (POLICY, "Self::read(&bytes).is_ok().then_some(bytes)", "Some(bytes)", "a policy without administrator"),
    (POLICY, 'POLICY: &str = "agora.policy/0 policy"', 'POLICY: &str = "agora.policy/0"', "channel, restricted: who lets in: opens"),
    (POLICY, "Fields::new(FORMAT).bytes(policy).bytes(signature)", "Fields::new(FORMAT).bytes(signature).bytes(policy)", "a policy sealed again"),
    (POLICY, "matches!(owner, Owner::Person(p) if self.admins.contains(p))", "self.admins.contains(owner.person())", "channel, restricted: who lets in: change 2"),
    (POLICY, "matches!(owner, Owner::Person(p) if self.admins.contains(p))", "matches!(owner, Owner::Person(_))", "channel, restricted: who lets in: change 5"),
    (POLICY, "p == newcomer.person() || self.class != Class::Restricted", "self.class != Class::Restricted", "channel, restricted: who lets in: change 7"),
    (POLICY, "p == newcomer.person() || self.class != Class::Restricted", "true || p == newcomer.person()", "channel, restricted: who lets in: change 5"),
    (POLICY, "p == newcomer.person() || self.class != Class::Restricted", "p == newcomer.person() || self.class == Class::Public", "channel, internal: who lets in: change 3"),
    (POLICY, "Owner::Agent(..) => self.class == Class::Public,", "Owner::Agent(..) => self.class != Class::Restricted,", "channel, internal: who lets in: change 2"),
    (POLICY, "Owner::Agent(..) => self.class == Class::Public,", "Owner::Agent(..) => false,", "channel, public: who lets in: change 2"),
    (POLICY, "Owner::Agent(..) => self.class == Class::Public,", "Owner::Agent(_, p) => self.class == Class::Public || p == newcomer.person(),", "channel, restricted: who lets in: change 4"),
    (POLICY, "            || self.administers(newcomer)\n", "", "channel, restricted: who lets in: change 3"),
    (POLICY, "            || self.administers(newcomer)\n", "            || self.admins.contains(newcomer.person())\n", "channel, restricted: who lets in: change 4"),
    (POLICY, "if (policy.class == Class::Public) != (self.policy.class == Class::Public) {", "if policy.class == Class::Public && self.policy.class != Class::Public {", "channel, no way out of public"),
    (POLICY, "if (policy.class == Class::Public) != (self.policy.class == Class::Public) {", "if policy.class != Class::Public && self.policy.class == Class::Public {", "channel, no way into public"),
    (POLICY, "if (policy.class == Class::Public) != (self.policy.class == Class::Public) {", "if policy.class != self.policy.class {", "channel, a class that opens"),
    (POLICY, "if !change.staying.iter().any(|owner| policy.administers(owner)) {", "if false {", "channel, an administrator hands over: change 1"),
    (POLICY, "if !change.staying.iter().any(|owner| policy.administers(owner)) {", "if !change.staying.iter().any(|owner| self.policy.administers(owner)) {", "channel, an administrator hands over: change 1"),
    (POLICY, "if !change.staying.iter().any(|owner| policy.administers(owner)) {", "if !change.staying.iter().any(|owner| policy.admins.contains(owner.person())) {", "channel, an administrator hands over: change 2"),
    (POLICY, "read.lets_all_in(invited.author, &[invited.newcomer])", "Ok(read)", "channel, a device let in by someone who may not: opens"),
    (POLICY, "read.lets_all_in(invited.author, &[invited.newcomer])", "read.lets_all_in(invited.newcomer, &[invited.author])", "channel, a device let in by its owner: opens"),
    (POLICY, "next.lets_all_in(author, &change.adds).map(Some)", "Ok(Some(next))", "channel, an administrator hands over: change 5"),
    (POLICY, "next.lets_all_in(author, &change.adds).map(Some)", "self.clone().lets_all_in(author, &change.adds).map(|_| Some(next))", "channel, an administrator hands over: change 5"),
    (POLICY, "newcomers.iter().all(|new| self.policy.lets_in(author, new))", "newcomers.is_empty() || newcomers.iter().any(|new| self.policy.lets_in(author, new))", "channel, an administrator hands over: change 4"),
    (POLICY, "if policy.channel != *log {", "if false {", "channel, opened in another log: opens"),
    (POLICY, "let (person, key) = authority(&policy.by).ok_or(Rejected::Signer)?;", "let (person, key) = authority(&policy.by).unwrap_or((policy.admins[0].clone(), vec![]));", "channel, opened with the policy of someone unknown"),
    (POLICY, "signature.len() == SIGNATURE_BYTES && holds(&key, signed, signature)", "holds(&key, signed, signature)", "channel, opened with a short signature"),
    (POLICY, "signature.len() == SIGNATURE_BYTES && holds(&key, signed, signature)", "signature.len() == SIGNATURE_BYTES", "channel, opened with the key that signs all day"),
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
    (POLICY, "if policy.by != *change.author || ", "if ", "channel, policies that do not count: change 1"),
    (POLICY, " || !policy.may_be_confirmed_by(author.person()) {", " {", "channel, a home by someone else: change 1"),
    (POLICY, "        if !policy.may_be_confirmed_by(&person) {", "        if false {", "channel, a home made for its owner by someone else: opens"),
    (POLICY, "self.home.is_none() || self.admins.contains(person)", "self.admins.contains(person)", "channel, an administrator hands over"),
    (POLICY, "policy.home.is_some() && !(closed && policy.admins.len() == 1)", "policy.home.is_some() && !closed", "policy, a home, with a second administrator"),
    (POLICY, "policy.home.is_some() && !(closed && policy.admins.len() == 1)", "policy.home.is_some() && policy.admins.len() != 1", "policy, a home, "),
    (POLICY, "policy.class == Class::Restricted && policy.writers == Writers::Everyone", "policy.writers == Writers::Everyone", "policy, a home, internal"),
    (POLICY, "policy.class == Class::Restricted && policy.writers == Writers::Everyone", "policy.class != Class::Public && policy.writers == Writers::Everyone", "policy, a home, internal"),
    (POLICY, "policy.class == Class::Restricted && policy.writers == Writers::Everyone", "policy.class == Class::Restricted", "policy, a home, where only people write"),
    (POLICY, "policy.class == Class::Restricted && policy.writers == Writers::Everyone", "policy.class == Class::Restricted && policy.writers != Writers::People", "policy, a home, where only its administrator writes"),
    (POLICY, "policy.home.is_some() && !(closed && policy.admins.len() == 1)", "!(closed && policy.admins.len() == 1)", "policy, public"),
    (POLICY, "if policy.channel != self.policy.channel || ", "if ", "channel, policies that do not count: change 4"),
    (POLICY, "self.policy.channel || policy.home != self.policy.home {", "self.policy.channel {", "channel, policies that do not count"),
    (POLICY, "self.policy.channel || policy.home != self.policy.home {", "self.policy.channel || (policy.home.is_some() && policy.home != self.policy.home) {", "channel, a home stays the one of its agent: change 1"),
    (POLICY, "self.policy.channel || policy.home != self.policy.home {", "self.policy.channel || policy.home.is_some() != self.policy.home.is_some() {", "channel, a home stays the one of its agent: change 2"),
    (POLICY, "    #[serde(default, deserialize_with = \"present\", skip_serializing_if = \"Option::is_none\")]\n    pub home", "    #[serde(default, skip_serializing_if = \"Option::is_none\")]\n    pub home", "policy, home null"),
    (POLICY, "self.home.as_ref() == Some(agent)\n            && ", "", "home of an agent, no agent named"),
    (POLICY, "self.home.as_ref() == Some(agent)", "self.home.is_some()", "home of an agent, the home of another agent"),
    (POLICY, "self.home.as_ref() == Some(agent)", "(self.home.as_ref() == Some(agent) || self.channel.as_str() == agent.as_str())", "home of an agent, no agent named, its identifier for a channel"),
    (POLICY, "\n            && self.admins.contains(owner)", "", "home of an agent, another administrator"),
    (POLICY, ".all(ours)", ".any(ours)", "home of an agent, someone else in it"),
    (POLICY, "Owner::Agent(a, _) => a == agent", "Owner::Agent(_, p) => p == owner", "home of an agent, another agent of the owner in it"),
    (POLICY, "if policy.replaces != Some(self.digest) {", "if false {", "channel, policies that do not count: change 5"),
    (POLICY, "if policy.replaces != Some(self.digest) {", "if policy.replaces.is_some_and(|d| d != self.digest) {", "channel, policies that do not count: change 5"),
    (POLICY, "if policy.replaces != Some(self.digest) {", "if policy.replaces.is_none() {", "channel, administrators change: change 7"),
    (POLICY, "signature.len() == SIGNATURE_BYTES && holds(key, signed, signature)", "holds(key, signed, signature)", "channel, policies that do not count: change 7"),
    (POLICY, "signature.len() == SIGNATURE_BYTES && holds(key, signed, signature)", "signature.len() == SIGNATURE_BYTES", "channel, policies that do not count: change 9"),
    (POLICY, "        if !holds(&signed) {", "        if !holds(bytes) {", "channel, restricted: who lets in: opens"),
    (POLICY, "        if !known {\n            return Err(Rejected::Unknown);\n        }\n        Ok(Self", "        Ok(Self", "channel, policies of a later version: change 3"),
    (POLICY, "        if !holds(&signed) {\n            return Err(Rejected::Signature);\n        }\n        if !known {\n            return Err(Rejected::Unknown);\n        }\n", "        if !known {\n            return Err(Rejected::Unknown);\n        }\n        if !holds(&signed) {\n            return Err(Rejected::Signature);\n        }\n", "channel, opened with a later field and a wrong signature"),
    (POLICY, "next.lets_all_in(author, &change.adds).map(Some)", "next.lets_all_in(author, &change.adds).map(|new| Some(Self { policy: self.policy.clone(), ..new }))", "channel, administrators change: change 3"),
    (POLICY, "Ok(Self { policy, digest: sha384(&signed) })", "Ok(Self { policy, digest: sha384(bytes) })", "channel, administrators change: change 2"),
    (POLICY, "if format != FORMAT.as_bytes() {", "if false {", "channel, opened with another format"),
    (POLICY, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Format } else { Rejected::Format }", "channel, opened with another format"),
    (POLICY, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Framing } else { Rejected::Framing }", "channel, opened with a later version"),
    (POLICY, "matches!(self, Self::Format | Self::Unknown)", "matches!(self, Self::Format)", "channel, policies of a later version: change 3, pauses"),
    (POLICY, "matches!(self, Self::Format | Self::Unknown)", "matches!(self, Self::Unknown)", "channel, policies of a later version: change 1, pauses"),

    (IDS, 'split_once(\'.\').unwrap_or((s, "0000"))', 'split_once(\'.\').map_or((s, "0000"), |(name, _)| (name, "0000"))', "tool, Send, not a channel 'release-room.3f2'"),
    (IDS, "(4..=32).contains(&start.len())", "start.len() <= 32", "tool, Send, not a channel 'release-room."),
    (IDS, "(4..=32).contains(&start.len())", "start.len() >= 4", "tool, Send, not a channel 'release-room.3f2b3f2b"),
    (IDS, "(4..=32).contains(&start.len())", "start.len() == 4", "tool, Send, a channel named like another 'release-room.3f2b0'"),
    (IDS, "            && hex(start, start.len())\n", "", "tool, Send, not a channel 'release-room.3f2x'"),
    (IDS, "ChannelName::try_from(name).is_ok()\n            && (4", "(4", "tool, Send, not a channel 'release room'"),
    (IDS, "ChannelLabel::try_from(channel).is_ok()\n            && ", "", "tool, Read, not a message '#1'"),
    (IDS, "(1..=16).contains(&number.len())", "number.len() <= 16", "tool, Read, not a message 'release-room#'"),
    (IDS, "(1..=16).contains(&number.len())", "!number.is_empty()", "tool, Read, not a message 'a#9999"),
    (IDS, "            && number.bytes().all(|b| b.is_ascii_digit())\n", "", "tool, Read, not a message 'a#x'"),
    (IDS, "            && !number.starts_with('0')\n", "", "tool, Read, not a message 'release-room#0'"),
    (IDS, "Address::try_from(who).is_ok() && Session::try_from(session).is_ok()", "Session::try_from(session).is_ok()", "tool, Send, not to ':review-0a1b'"),
    (IDS, "Address::try_from(who).is_ok() && Session::try_from(session).is_ok()", "Address::try_from(who).is_ok()", "tool, Send, not to 'robin/helper:'"),
    (IDS, "(1..=32).contains(&s.len())\n        && !s.starts_with('-')", "!s.is_empty()\n        && !s.starts_with('-')", "tool, Send, not a key 'aaaa"),
    (IDS, "(1..=32).contains(&s.len())\n        && !s.starts_with('-')", "s.len() <= 32\n        && !s.starts_with('-')", "tool, Send, not a key ''"),
    (IDS, "(1..=32).contains(&s.len())\n        && !s.starts_with('-')", "(1..=32).contains(&s.len())", "tool, Send, not a key '-a'"),
    (IDS, "(1..=24).contains(&s.len())\n        && s.as_bytes()[0].is_ascii_lowercase()\n        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')", "(1..=24).contains(&s.len())\n        && s.as_bytes()[0].is_ascii_lowercase()\n        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b' ')", "file, Project, deliver_to [\"my work\"]"),
    (IDS, "(1..=64).contains(&s.len())\n        && !s.starts_with", "!s.is_empty()\n        && !s.starts_with", "tool, Send, not to 'aaaa"),
    (IDS, "(1..=64).contains(&s.len())\n        && !s.starts_with", "s.len() <= 64\n        && !s.starts_with", "tool, Send, not to ''"),
    (IDS, "        && !s.starts_with(['.', '-', '/'])\n", "", "tool, Send, not to '-a'"),
    (IDS, 'b".-/".contains(&b)', 'b".-/ ".contains(&b)', "tool, Send, not to 'a b'"),
    (IDS, "(1..=24).contains(&s.len())\n        && s.as_bytes()[0].is_ascii_lowercase()", "s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)", "file, Project, deliver_to [\"aaaa"),
    (IDS, "(1..=24).contains(&s.len())\n        && s.as_bytes()[0].is_ascii_lowercase()", "(1..=24).contains(&s.len())", "file, Project, deliver_to [\"2x\"]"),
    *[(HARNESS, "#[serde(deny_unknown_fields)]\npub struct " + t + " {", "pub struct " + t + " {", f"tool, {t}, a field it does not have") for t in ("Join", "Inbox", "Read", "Send", "Claim", "Done")],
    *[(HARNESS, 'deserialize_with = "present", skip_serializing_if = "Option::is_none")]\n' + f, 'skip_serializing_if = "Option::is_none")]\n' + f, v) for f, v in (
        ("    pub answers: Option<MessageName>,\n    pub text", "answer, Letter, answers null"), ("    pub taken: Option<Holder>", "answer, Letter, taken null"), ("        draft: Option<EntryNumber>", "answer, Outcome, sent, draft null"))],
    (HARNESS, '#[serde(default, skip_serializing_if = "Option::is_none")]\n    pub model: Option<Model>,\n}\n\n#[derive', '#[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]\n    pub model: Option<Model>,\n}\n\n#[derive', "tool, Join with a role, and null for all the rest"),
    (HARNESS, "members.len() > MEMBERS", "members.len() >= MEMBERS", "answer, Joined, a channel that shows 100 members"),
    (HARNESS, "members.len() > MEMBERS", "false", "answer, Joined, a channel that shows 101 members"),
    (HARNESS, "(60..=86_400)", "(1..=86_400)", "tool, Claim, 59 seconds, refused"),
    (HARNESS, "(60..=86_400)", "(60..=90_000)", "tool, Claim, 86401 seconds, refused"),
    (HARNESS, "self.session.is_some() || self.role.is_some()", "true", "tool, Join, role missing"),
    (HARNESS, "self.session.is_some() || self.role.is_some()", "self.role.is_some()", "tool, Join again under the same identifier"),
    (HARNESS, "self.session.is_some() || self.role.is_some()", "self.session.is_some()", "tool, Join, without harness"),
    (HARNESS, "if twice || to.len()", "if to.len()", "tool, Send, to the same one twice"),
    (HARNESS, "if twice || to.len() > crate::message::ADDRESSES {", "if twice {", "tool, Send, to 21"),
    (HARNESS, "        clean(&mut self.text)\n", "        Ok(())\n", "tool, Send, text of hidden characters"),
    (HARNESS, "self.text.as_mut().map_or(Ok(()), clean)", "Ok(())", "tool, Done, text cleaned"),
    (HARNESS, "if text.len() > TEXT_BYTES {", "if text.chars().count() > TEXT_BYTES {", "tool, Send, more than 16 KiB of text"),
    (HARNESS, "    *text = tidy(text);\n", "", "tool, Send, text cleaned of what readers refuse"),
    (HARNESS, "if text.chars().all(char::is_whitespace) { Err(Error::Malformed) } else { Ok(()) }", "Ok(())", "tool, Send, blank text"),
    (HARNESS, "    request.check()?;\n", "", "tool, Join with nothing"),
    (HARNESS, "v.is_empty() || !each_once", "!each_once", "answer, Outcome, held for no reason"),
    (HARNESS, "v.is_empty() || !each_once", "v.is_empty()", "answer, Outcome, held for a reason given twice"),

    (IDS, "Nickname,\n    WORD,\n    word", "Nickname,\n    WORD,\n    |_| true", "file, Config, nobody called ''"),
    (IDS, "Program,\n    WORD,\n    word", "Program,\n    WORD,\n    |_| true", "file, Project, deliver_to [\"Codex\"]"),
    (IDS, "s.chars().count() <= 1024\n        && ", "", "file, Config, limits of no folder '/aaaa"),
    (IDS, "s.chars().count() <= 1024", "s.len() <= 1024", "file, Config, limits of the folder '/éééé"),
    (IDS, "c.is_control() || hidden(c)", "hidden(c)", "file, Config, limits of no folder '/a\\nb'"),
    (IDS, "c.is_control() || hidden(c)", "c.is_control()", "file, Config, limits of no folder '~/a\\u200b'"),
    (IDS, "&& s.strip_prefix('~')\n            .unwrap_or(s)", "&& s", "file, Config, limits of the folder '~/a'"),
    *[(IDS, '!matches!(part, "" | "." | "..")', new, f"file, Config, limits of no folder '{f}'") for new, f in (('!matches!(part, "." | "..")', "/a/"), ('!matches!(part, "" | "..")', "/a/./b"), ('!matches!(part, "" | ".")', "/a/../b"))],

    *[(CONFIG, "#[serde(deny_unknown_fields)]\npub struct " + t + " {", "pub struct " + t + " {", v) for t, v in (
        ("Config", "file, Config, a setting that does not exist"), ("Show", "file, Config, show something else"), ("Known", "file, Config, someone with another field"), ("Rule", "file, Config, a rule with another condition"),
        ("Levels", "file, Config, an unknown level"), ("Limits", "file, Project, a limit that does not exist"), ("Project", "file, Project, with wake"), ("Active", "confirmed, a field of a later version"))],
    *[(CONFIG, 'deserialize_with = "present", skip_serializing_if = "Option::is_none")]\n    pub ' + f, 'skip_serializing_if = "Option::is_none")]\n    pub ' + f, v) for f, v in (
        ("preset: Option<Preset>", "file, Config, preset null"), ("show: Option<Show>", "file, Config, show null"), ("limits: Option<Levels>", "file, Config, limits null"), ("role: Option<bool>", "file, Config, show.role null"), ("harness: Option<bool>", "file, Config, show.harness null"), ("model: Option<bool>", "file, Config, show.model null"),
        ("kind: Option<Asked>", "file, Config, wake.0.kind null"), ("channel: Option<ChannelLabel>", "file, Config, wake.0.channel null"), ("to: Option<To>", "file, Config, wake.0.to null"), ("prefer: Option<Each<Program>>", "file, Config, wake.0.prefer null"),
        ("default: Option<Limits>", "file, Config, limits.default null"), ("send: Option<Sending>", "file, Project, limits.send null"), ("deliver_to: Option<Each<Program>>", "file, Project, limits.deliver_to null"))],
    *[(CONFIG, 'deserialize_with = "present", skip_serializing_if = "Option::is_none")]\n    ' + f, 'skip_serializing_if = "Option::is_none")]\n    ' + f, v) for f, v in (
        ("/// A name of `people`, or", "file, Config, wake.0.from null"), ("pub ask: Option<Each<Ask>>", "file, Project, limits.ask null"), ("pub channels: Option<Each<ChannelLabel>>", "file, Project, limits.channels null"),
        ("pub per_hour: Option<Most<PER_HOUR>>", "file, Project, limits.per_hour null"), ("pub hops: Option<Most<{ HOPS as u16 }>>", "file, Project, limits.hops null"))],
    (CONFIG, 'if twice { Err("expected each one once") } else { Ok(Self(all)) }', "let _ = twice;\n        Ok(Self(all))", "file, Project, ask [\"secret\", \"secret\"]"),
    (CONFIG, "if n <= MAX {", "if n <= MAX || true {", "file, Project, hops 33"),
    (CONFIG, "PER_HOUR: u16 = 3600", "PER_HOUR: u16 = 3601", "file, Project, per_hour 3601"),
    (CONFIG, "PER_HOUR: u16 = 3600", "PER_HOUR: u16 = 3599", "file, Project, per_hour 3600"),

    *[(CONFIG, f, "true", v) for f, v in (("self.kind.is_none_or(|k| k == m.kind)", "settings, the first rule that fits, then the preset: message 6"), ("self.channel.as_ref().is_none_or(|c| c == m.channel)", "settings, the first rule that fits, then the preset: message 2"),
                                          ("self.from.as_ref().is_none_or(|f| Some(f) == m.from)", "settings, the first rule that fits, then the preset: message 3"), ("self.to.is_none_or(|t| t == m.to)", "settings, careful: message 2"))],
    (CONFIG, "is_none_or(|f| Some(f) == m.from)", "is_none_or(|f| m.from.is_none_or(|g| f == g))", "settings, the first rule that fits, then the preset: message 7"),
    (CONFIG, "is_none_or(|f| Some(f) == m.from)", "is_none_or(|f| m.from.is_some_and(|g| g.as_str().starts_with(f.as_str())))", "settings, the first rule that fits, then the preset: message 3"),
    (CONFIG, ".chain(self.preset().wake()).find(", ".find(", "settings, careful: message 1"),
    (CONFIG, "self.wake.iter().chain(self.preset().wake()).find(", "self.preset().wake().iter().chain(&self.wake).find(", "settings, the first rule that fits, then the preset: message 1"),
    (CONFIG, "(r.act, r.prefer.as_ref().map_or(&[], |each| each.as_slice()))", "(r.act, &[])", "settings, the first rule that fits, then the preset: message 3"),
    (CONFIG, "map_or((Act::Keep, &[])", "map_or((Act::Notify, &[])", "settings, quiet: message 1"),
    (CONFIG, "Self::Autonomous => &AUTONOMOUS,", "Self::Autonomous => &CAREFUL,", "settings, autonomous: message 3"),
    (CONFIG, "Self::Quiet => &[],", "Self::Quiet => &CAREFUL,", "settings, quiet: message 1"),
    (CONFIG, "(vec![Ask::WiderAudience, Ask::FirstContact, Ask::Secret], 30, 8)", "(vec![Ask::WiderAudience, Ask::FirstContact], 30, 8)", "settings, careful: place 1"),
    (CONFIG, "(vec![Ask::Secret], 120, 16)", "(vec![], 120, 16)", "settings, autonomous: place 1"),

    (CONFIG, "both(self.send, other.send, max)", "both(self.send, other.send, std::cmp::min)", "limits, "),
    (CONFIG, "both(self.per_hour, other.per_hour, std::cmp::min)", "both(self.per_hour, other.per_hour, max)", "limits, "),
    (CONFIG, "both(self.hops, other.hops, std::cmp::min)", "other.hops.or(self.hops)", "limits, "),
    (CONFIG, "both(self.deliver_to, other.deliver_to, common)", "both(self.deliver_to, other.deliver_to, |_, b| b)", "limits, "),
    (CONFIG, "both(self.channels, other.channels, common)", "both(self.channels, other.channels, |a, _| a)", "limits, "),
    (CONFIG, "both(self.ask, other.ask, |mut a, b| {", "both(self.ask, other.ask, |a, b| common(a, b)).map(|mut a: Each<Ask>| {\n                let b = Each(vec![]);", "limits, "),
    (CONFIG, "filter(|one| !a.0.contains(one)).", "", "limits, "),
    (CONFIG, "(a, b) => a.or(b),", "(a, _) => a,", "limits, "),
    *[(CONFIG, f"{k}: self.{k}.or(base.{k})", f"{k}: base.{k}", f"settings, a default for {k}") for k in ("send", "ask", "deliver_to", "channels", "per_hour", "hops")],
    *[(CONFIG, f"{k}: self.{k}.or(base.{k})", f"{k}: self.{k}", "settings, nothing but a version: place 1") for k in ("send", "ask", "per_hour", "hops")],
    (CONFIG, ".over(self.preset().limits())", ".tighten(self.preset().limits())", "settings, a default for per_hour"),
    (CONFIG, "channels.get(channel).into_iter().chain(here)", "here", "settings, send, stricter beside the default: place 1"),
    (CONFIG, "channels.get(channel).into_iter().chain(here)", "channels.get(channel).into_iter().chain(here.take(1))", "settings, every level at once: place 3"),
    (CONFIG, "channels.get(channel).into_iter().chain(here)", "channels.values().chain(here)", "settings, send, stricter beside the default: place 3"),
    (CONFIG, "projects.iter().filter(|(folder, _)| inside(folder))", "projects.iter().filter(|(folder, _)| inside(folder) || true)", "settings, folders: place 5"),
    (CONFIG, "levels.chain(project.map(|p| &p.limits)).cloned()", "levels.cloned()", "settings, a project without a personal limit: place 1"),
    (CONFIG, ".cloned().fold(base, Limits::tighten)", ".cloned().fold(base, |a, b| b.over(a))", "settings, send, looser beside the default: place 1"),
    (CONFIG, "path.strip_prefix('~').map_or(path.to_owned(), |rest| format!(\"{home}{rest}\"))", "path.replace('~', \"\").replace(home, \"\")", "settings, folders: place 1"),
    (CONFIG, "is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))", "is_some()", "settings, folders: place 6"),
    (CONFIG, "rest.is_empty() || rest.starts_with('/')", "rest.is_empty()", "settings, folders: place 2"),
    (CONFIG, "rest.is_empty() || rest.starts_with('/')", "rest.starts_with('/')", "settings, folders: place 1"),

    (CONFIG, "        config.check()?;\n", "", "file, Config, a rule about 'alex', whom people does not name"),
    (CONFIG, "            active.config.check()?;\n", "", "confirmed, a rule about nobody"),
    (CONFIG, "agent.is_none_or(|a| known.agents.keys().any(|name| name.as_str() == a))", "true || (agent.is_some() && known.agents.is_empty())", "file, Config, a rule about 'robin/helper', whom people does not name"),
    (CONFIG, "l.channels.keys()", "l.channels.keys().skip(1)", "confirmed, watch left out"),
    (CONFIG, "l.default.iter().chain(l.channels.values()).chain(l.projects.values())", "l.channels.values().chain(l.projects.values())", "confirmed, a channel named by the default"),
    (CONFIG, "l.default.iter().chain(l.channels.values()).chain(l.projects.values())", "l.default.iter().chain(l.projects.values())", "confirmed, a channel named only by the limits of another"),
    (CONFIG, "l.default.iter().chain(l.channels.values()).chain(l.projects.values())", "l.default.iter().chain(l.channels.values())", "confirmed, a channel named by a folder"),
    (CONFIG, "keys.chain(lists).chain(self.wake.iter().filter_map(|r| r.channel.as_ref())).collect()", "keys.chain(lists).collect()", "confirmed, a channel named by a rule"),
    (CONFIG, "if same && each.len()", "if each.len()", "confirmed, a channel that the file does not name"),
    (CONFIG, "if same && each.len() == active.channels.len() {", "let _ = &each;\n        if same {", "confirmed, two names for one channel"),
    (CONFIG, 'ACTIVE: &str = "agora.config/0 active"', 'ACTIVE: &str = "agora.config/0"', "home, one after another: entry 2"),
    (CONFIG, "Fields::new(FORMAT).bytes(active).bytes(signature)", "Fields::new(FORMAT).bytes(signature).bytes(active)", "home, one after another: entry 2, sealed again"),
    (CONFIG, "if format != FORMAT.as_bytes() {", "if false {", "home, not a configuration: entry 3"),
    (CONFIG, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Format } else { Rejected::Format }", "home, not a configuration: entry 3"),
    (CONFIG, "if ours { Rejected::Format } else { Rejected::Framing }", "if ours { Rejected::Framing } else { Rejected::Framing }", "home, not a configuration: entry 7"),
    (CONFIG, "last: start, stopped: true }", "last: start, stopped: false }", "home, one after another: stopped at first"),
    (CONFIG, "        self.last = at;\n        self.stopped = true;\n", "        self.stopped = true;\n        let _ = at;\n", "home, a stop: entry 4"),
    (CONFIG, "        self.last = at;\n        self.stopped = true;\n", "        self.last = at;\n", "home, a stop: entry 3, stopped"),
    (CONFIG, "        self.last = at;\n        self.stopped = true;\n", "        if !self.stopped {\n            self.last = at;\n        }\n        self.stopped = true;\n", "home, a stop: entry 8"),
    (CONFIG, "lets_in(&mut self, at: Number) {\n        self.last = at;", "lets_in(&mut self, _: Number) {", "home, a machine comes in: entry 4"),
    (CONFIG, "lets_in(&mut self, at: Number) {\n        self.last = at;", "lets_in(&mut self, at: Number) {\n        self.stop(at);", "home, a machine comes in: entry 3, stopped"),
    (CONFIG, "lets_in(&mut self, at: Number) {\n", "lets_in(&mut self, at: Number) {\n        self.stopped = false;\n", "home, a machine comes in, stopped: entry 4, stopped"),
    (CONFIG, "        self.last = at;\n        self.stopped = false;\n", "        self.stopped = false;\n", "home, one after another: entry 4"),
    (CONFIG, "        self.last = at;\n        self.stopped = false;\n", "        self.last = at;\n", "home, one after another: entry 2, stopped"),
    (CONFIG, "if active.agent != self.agent {", "if false {", "home, not confirmed by the owner: entry 2"),
    *[(CONFIG, "Some((Owner::Person(p), Some(key))) if *p == self.owner => Ok(key),", new, v) for new, them, it in (
        ("Some((Owner::Person(_), Some(key))) => Ok(key),", "home, not confirmed by the owner: entry 3", "approval, by someone else"),
        ("Some((o, Some(key))) if *o.person() == self.owner => Ok(key),", "home, not confirmed by the owner: entry 4", "approval, by the agent")) for v in (them, it)],
    (CONFIG, "if active.by != *author {", "if false {", "home, not confirmed by the owner: entry 6"),
    (CONFIG, "signature.len() == SIGNATURE_BYTES && holds(key, &signed, signature)", "holds(key, &signed, signature)", "approval, signature of 4626 bytes"),
    (CONFIG, "signature.len() == SIGNATURE_BYTES && holds(key, &signed, signature)", "signature.len() >= SIGNATURE_BYTES && holds(key, &signed, signature)", "approval, signature of 4628 bytes"),
    (CONFIG, "signature.len() == SIGNATURE_BYTES && holds(key, &signed, signature)", "signature.len() == SIGNATURE_BYTES", "approval, by the key that signs all day"),
    (CONFIG, "(self.last..at).contains(&number)", "(number < at)", "home, one after another: entry 4"),
    (CONFIG, "(self.last..at).contains(&number)", "(self.last <= number)", "home, what follows: entry 2"),
    (CONFIG, "(self.last..at).contains(&number)", "(self.last..=at).contains(&number)", "home, what follows: entry 2"),
    (CONFIG, " || digest(number) != Some(read) {", " {\n            let _ = (&digest, read);", "home, another log: entry 2"),
    (CONFIG, "signature.len() != SIGNATURE_BYTES || !holds(key, &Active::to_sign(bytes), signature)", "!holds(key, &Active::to_sign(bytes), signature)", "home, not confirmed by the owner: entry 9"),
    (CONFIG, "signature.len() != SIGNATURE_BYTES || !holds(key, &Active::to_sign(bytes), signature)", "signature.len() != SIGNATURE_BYTES", "home, not confirmed by the owner: entry 11"),
    (CONFIG, "!holds(key, &Active::to_sign(bytes), signature)", "!holds(key, bytes, signature)", "home, one after another: entry 2"),
    (CONFIG, "people.len() != self.people.len() || ", "", "file, Config, two names for one person"),
    (CONFIG, " || each.len() != agents().count()", " && each.len() <= agents().count()", "file, Config, two names for one agent"),
    (CONFIG, "    let folder = folder.strip_suffix('/').unwrap_or(folder);\n", "", "settings, folders, a link to the root: place 2"),
    (CONFIG, "        let home = home.strip_suffix('/').unwrap_or(home);\n", "", "settings, folders, a home at the root: place 1"),

    # The relay in memory. What each line breaks, a check of agora-conformance sees.
    (REFERENCE, "relay: vec![FORMAT.into()]", 'relay: vec!["agora.relay/1".into()]', "versions: "),
    (REFERENCE, 'a.strip_prefix("Bearer ")', 'a.split_once(\' \').map(|(_, t)| t)', "tokens: every route"),
    (REFERENCE, "self.holders.get(t)).ok_or(refuse(Code::TokenRefused))?", "self.holders.get(t).or(self.holders.values().next())).ok_or(refuse(Code::TokenRefused))?", "tokens: every route"),
    (REFERENCE, "device: who.device.clone(),\n                directory", "device: self.holders.values().next().unwrap().device.clone(),\n                directory", "tokens: they say"),
    (REFERENCE, "account: who.account.clone(),\n                device", "account: AccountId::try_from(who.device.as_str()).unwrap(),\n                device", "tokens: they say"),
    (REFERENCE, "self.state().directories[who.organisation].clone()", "self.state().directories.values().next().unwrap().clone()", "tokens: they say"),
    (REFERENCE, "if !who.enabled && path", "if false && path", "organisation: nothing works"),
    (REFERENCE, "    read(request.body.unwrap_or_default()).map_err(|_| refuse(Code::Malformed))", "    serde_json::from_slice(request.body.unwrap_or_default()).map_err(|_| refuse(Code::Malformed))", "bodies: "),

    (REFERENCE, '"all=true" if who.administrator => true,', '"all=true" => true,', "logs: each account lists"),
    (REFERENCE, "if all { journal.administered(who) } else { journal.lets_read(who) }", "all || journal.lets_read(who)", "logs: each account lists"),
    (REFERENCE, "if all { journal.administered(who) } else { journal.lets_read(who) }", "journal.administered(who)", "logs: each account lists"),
    (REFERENCE, "if all { journal.administered(who) } else { journal.lets_read(who) }", "journal.lets_read(who)", "logs: each account lists"),
    (REFERENCE, "journal.audience.filter(|_| seen)?", "journal.audience.or(Some(Audience::Organisation)).filter(|_| seen)?", "logs: each account lists"),
    (REFERENCE, "last: journal.last(), closed: journal.closed })\n        });", "last: 0u8.into(), closed: journal.closed })\n        });", "logs: each account lists"),
    (REFERENCE, "last: journal.last(), closed: journal.closed })\n        });", "last: journal.last(), closed: false })\n        });", "logs: closed for good"),
    (REFERENCE, "            state.created.insert(request, (new.audience, id.clone()));\n", "            let _ = request;\n", "logs: the same request"),
    (REFERENCE, "let request = (who.device.clone(), new.request);\n        if let Some((_, log))", "let request = (self.holders.values().next().unwrap().device.clone(), new.request);\n        if let Some((_, log))", "logs: the same request"),
    (REFERENCE, "if audience != new.audience {", "if false {", "logs: the same request"),
    (REFERENCE, "answer(&Log { log, audience, last: journal.last()", "answer(&Log { log, audience, last: 0u8.into()", "logs: the same request"),
    (REFERENCE, "journal.access.insert(who.account.clone(), Role::Administrator);", "journal.access.insert(who.account.clone(), Role::Member);", "logs: the same request"),
    (REFERENCE, "        if !journal.administered(who) {\n            return Err(refuse(Code::NotAllowed));\n        }\n        journal.closed", "        journal.closed", "logs: closed for good"),
    (REFERENCE, "        if journal.closed {\n            return Err(refuse(Code::LogClosed));\n        }\n", "", "logs: closed for good"),
    (REFERENCE, "(by.administrator || self.access", "(false || self.access", "logs: closed for good"),
    (REFERENCE, "self.organisation == by.organisation\n            && (by.administrator", "true\n            && (by.administrator", "logs: each account lists"),
    (REFERENCE, "self.organisation == who.organisation\n            && match", "true\n            && match", "logs: one that an account cannot read"),
    (REFERENCE, "Some(Audience::Members) => place.is_some(),", "Some(Audience::Members) => true,", "logs: one that an account cannot read"),
    (REFERENCE, "ok_or_else(|| refuse(Code::UnknownLog))", "ok_or_else(|| Refusal { error: log.into(), ..refuse(Code::UnknownDevice) })", "logs: one that an account cannot read"),
    (REFERENCE, "journal.filter(|journal| may(journal)).ok_or_else(|| refuse(Code::UnknownLog))", "journal.ok_or_else(|| refuse(Code::UnknownLog)).and_then(|j| if may(j) { Ok(j) } else { Err(Refusal { error: \"Not yours.\".into(), ..refuse(Code::UnknownLog) }) })", "logs: one that an account cannot read"),
    (REFERENCE, "journal.filter(|journal| may(journal)).ok_or_else(|| refuse(Code::UnknownLog))", "journal.ok_or_else(|| refuse(Code::UnknownLog)).and_then(|j| if may(j) { Ok(j) } else { Err(refuse(Code::NotAllowed)) })", "logs: one that an account cannot read"),

    (REFERENCE, "> self.limits.entry_bytes", ">= self.limits.entry_bytes", "append: the ceiling"),
    (REFERENCE, "> self.limits.entry_bytes", "> Number::try_from(Number::MAX).unwrap()", "append: the ceiling"),
    (REFERENCE, "entry.kind == new.kind && ", "", "append: the same request"),
    (REFERENCE, "entry.cites == new.cites && ", "", "append: the same request"),
    (REFERENCE, "entry.cites == new.cites", "entry.cites.number == new.cites.number", "append: the same request"),
    (REFERENCE, "entry.cites == new.cites", "entry.cites.digest == new.cites.digest", "append: the same request"),
    (REFERENCE, " && entry.payload == new.payload", "", "append: the same request"),
    (REFERENCE, "        journal.accepted.insert(request, journal.entries.len());\n", "        let _ = request;\n", "append: a retry"),
    (REFERENCE, "let request = (who.device.clone(), new.request.clone());", "let request = (self.holders.values().next().unwrap().device.clone(), new.request.clone());", "append: a retry"),
    (REFERENCE, "answer(&Appended { number: entry.number, time: Some(entry.time) })", "answer(&Appended { number: entry.number, time: Some(0u8.into()) })", "append: a retry"),
    (REFERENCE, ".filter(|_| new.kind == Kind::Note)", ".filter(|_| true)", "append: a note that a change"),
    (REFERENCE, "journal.last_change.filter(behind)", "journal.last_change.filter(|_| false).filter(behind)", "append: a note that a change"),
    (REFERENCE, "new.cites.number < Number::from(*change)", "new.cites.number <= Number::from(*change)", "append: a note that a change"),
    (REFERENCE, "Refusal { last_change: Some(change), ..refuse(Code::StaleNote) }", "Refusal { last_change: EntryNumber::try_from(1).ok().filter(|_| change != change).or(EntryNumber::try_from(1).ok()), ..refuse(Code::StaleNote) }", "append: a note that a change"),
    (REFERENCE, "        if new.kind == Kind::Change {\n            journal.last_change = Some(next);", "        if new.kind == Kind::Change && journal.last_change.is_none() {\n            journal.last_change = Some(next);", "append: a note that a change"),
    (REFERENCE, "        if new.kind == Kind::Change {\n            journal.last_change = Some(next);", "        if new.kind != Kind::Note {\n            journal.last_change = Some(next);", "append: a note that a change"),
    (REFERENCE, "        if journal.closed {\n            return Err(refuse(Code::LogClosed));", "        if new.cites.number > journal.last() {\n            return Err(refuse(Code::Malformed));\n        }\n        if journal.closed {\n            return Err(refuse(Code::LogClosed));", "append: the relay judges nothing else"),
    (REFERENCE, "journal.entries.len() as u64 + 1", "journal.entries.len() as u64 * 2 + 1", "append: numbers start"),
    (REFERENCE, "            time,\n            device: who.device.clone(),", "            time,\n            device: self.holders.values().next().unwrap().device.clone(),", "append: numbers start"),
    (REFERENCE, "            time,\n            device: who.device.clone(),", "            time: 0u8.into(),\n            device: who.device.clone(),", "append: numbers start"),
    (REFERENCE, "            kind: new.kind,\n            cites: new.cites,", "            kind: Kind::Note,\n            cites: new.cites,", "append: numbers start"),

    (REFERENCE, "take(PAGE_ENTRIES)", "take(PAGE_ENTRIES + 1)", "read: pages"),
    (REFERENCE, "            if bytes > PAGE_BYTES && !entries.is_empty() {\n                break;\n            }\n", "", "read: pages"),
    (REFERENCE, "skip(after)", "skip(after + 1)", "append: numbers start"),
    (REFERENCE, "answer(&Page { entries, last: journal.last() })", "let last = entries.last().map_or(0u8.into(), |e| e.number().into());\n        answer(&Page { entries, last })", "read: pages"),
    (REFERENCE, "Some(n) if n.bytes().all(|b| b.is_ascii_digit()) => {", "Some(n) => {", "read: a number that is not one"),
    (REFERENCE, "n.parse().ok().and_then(|n: u64| Number::try_from(n).ok())", "Some(n.parse().ok().and_then(|n: u64| Number::try_from(n).ok()).unwrap_or(0u8.into()))", "read: a number that is not one"),

    (REFERENCE, "Ok(journal) if journal.last() == *after => {}", "Ok(journal) if journal.last() <= *after => {}", "wait: it answers"),
    (REFERENCE, "Err(_) => ready.unavailable.push(log.clone()),", "Err(_) => {}", "logs: one that an account cannot read"),
    (REFERENCE, "ready.logs.insert(log.clone(), journal.last())", "ready.logs.insert(log.clone(), *after)", "wait: it answers"),
    (REFERENCE, "Ok(journal) if journal.last() == *after => {}", "Ok(journal) if journal.last() == *after || !ready.logs.is_empty() => {}", "wait: it answers"),
    (REFERENCE, "if ready != Ready::default() || left.is_zero() {", "if true || left.is_zero() {", "wait: it ends"),
    (REFERENCE, "Duration::from_secs(self.limits.wait_seconds.get())", "Duration::from_secs(self.limits.wait_seconds.get() + 12)", "wait: it ends"),
    (REFERENCE, "        self.news.notify_all();\n        answer(&Appended", "        answer(&Appended", "wait: it answers"),
    (REFERENCE, "        journal.access.remove(&account);\n        self.news.notify_all();\n", "        journal.access.remove(&account);\n", "wait: it answers"),

    (REFERENCE, "if role == Role::ShutOut && journal.audience != Some(Audience::Organisation) {", "if false {", "access: anyone on the list"),
    (REFERENCE, "let plain = role == Role::Member\n            && ", "let plain = ", "access: anyone on the list"),
    (REFERENCE, "\n            && journal.access.get(&account).is_none_or(|now| *now == Role::Member);", ";", "access: anyone on the list"),
    (REFERENCE, "is_none_or(|now| *now == Role::Member)", "is_none()", "access: anyone on the list"),
    (REFERENCE, "let plain = role == Role::Member\n            && journal.access.get(&account).is_none_or(|now| *now == Role::Member);", "let plain = false && journal.access.get(&account).is_none_or(|now| *now == Role::Member);", "access: anyone on the list"),
    (REFERENCE, "if account != who.account && !journal.administered(who) {", "if false {", "access: anyone on the list"),
    (REFERENCE, "if account != who.account && !journal.administered(who) {", "if !journal.administered(who) {", "access: an administrator removes"),
    (REFERENCE, "h.organisation == who.organisation && h.account.as_str() == account", "h.account.as_str() == account", "access: anyone on the list"),
    (REFERENCE, "found.map(|h| h.account.clone()).ok_or_else(|| refuse(Code::NotAllowed))", "found.map(|h| h.account.clone()).map_or_else(|| AccountId::try_from(account).map_err(|_| refuse(Code::NotAllowed)), Ok)", "access: anyone on the list"),
    (REFERENCE, "        journal.access.remove(&account);\n", "", "access: an administrator removes"),
    (REFERENCE, "j.lets_read(who) || j.administered(who)", "j.lets_read(who)", "access: an administrator removes"),
    (REFERENCE, "Some(Audience::Organisation) => place != Some(&Role::ShutOut),", "Some(Audience::Organisation) => true,", "access: a log open"),
    (REFERENCE, "Some(Audience::Organisation) => place != Some(&Role::ShutOut),", "Some(Audience::Organisation) => place.is_some_and(|r| *r != Role::ShutOut),", "access: a log open"),
    (REFERENCE, "if journal.audience.is_none() { Err(refuse(Code::NotAllowed)) } else { Ok(journal) }", "Ok(journal)", "directory: "),
    (REFERENCE, "None => true,\n            }", "None => who.administrator,\n            }", "directory: "),
    (REFERENCE, "            payload: new.payload,\n        });", "            payload: if new.kind == Kind::Statement { agora_contract::ids::Payload::try_from(vec![0]).unwrap() } else { new.payload },\n        });", "directory: "),

    (REFERENCE, "packages.filter(|p| p.expires > now).partition", "packages.partition", "key packages: none after"),
    (REFERENCE, "partition(|p| p.last_resort)", "partition(|p| p.last_resort && now.get() == 0)", "key packages: each once"),
    (REFERENCE, "packages.retain(|p| !p.last_resort);", "", "key packages: each once"),
    (REFERENCE, ".find(|h| h.organisation == who.organisation && h.device == take.device)", ".find(|h| h.device == take.device)", "key packages: none left"),
    (REFERENCE, "ok_or(refuse(Code::UnknownDevice))", "ok_or(refuse(Code::NoKeyPackage))", "key packages: none left"),
    (REFERENCE, "answer(&Taken { account: owner.account.clone()", "answer(&Taken { account: who.account.clone()", "key packages: each once"),
    (REFERENCE, "package, last_resort: p.last_resort })", "package, last_resort: false })", "key packages: each once"),
    (REFERENCE, "let request = (who.device.clone(), take.request);", "let request = (take.device.clone(), take.request);", "key packages: each once"),
    (REFERENCE, "let request = (who.device.clone(), take.request);", "let one = self.holders.values().find(|h| h.account == who.account).unwrap();\n        let request = (one.device.clone(), take.request);", "key packages: each once"),
    (REFERENCE, "\n            && package.expires > now\n", "\n", "key packages: none after"),
    (REFERENCE, "return if *device == take.device {", "return if true || *device == take.device {", "key packages: each once"),
    (REFERENCE, "        packages.retain(|p| p.expires > now);\n", "", "key packages: none after"),
    (REFERENCE, "Some(i) => packages.remove(i),", "Some(i) => packages[i].clone(),", "key packages: each once"),
    (REFERENCE, "packages.iter().position(|p| !p.last_resort)", "packages.iter().position(|_| true)", "key packages: each once"),
    (REFERENCE, "        state.taken.insert(request, (take.device, package));\n", "        let _ = (request, package);\n", "key packages: each once"),
    (REFERENCE, "(refusal.error_code.status(), body)", "(400, body)", "tokens: every route"),
    (REFERENCE, "Ok(None) => (204, vec![]),", "Ok(None) => (204, vec![b' ']),", "logs: closed for good"),
    (REFERENCE, "Ok(None) => (204, vec![]),", "Ok(None) => (200, b\"{}\".to_vec()),", "logs: closed for good"),

    # Relays that are wrong in one place, each in a way that a server can be.
    (REFERENCE, "journal.audience.filter(|_| seen)?", "journal.audience.or(Some(Audience::Organisation).filter(|_| all)).filter(|_| seen)?", "logs: each account lists"),
    (REFERENCE, "journal.closed = true;", "journal.closed = !journal.closed;", "logs: closed for good"),
    (REFERENCE, "        let journal = &state.logs[&log];\n", "        let journal = state.logs.get_mut(&log).unwrap();\n        journal.closed = false;\n", "logs: closed for good"),
    (REFERENCE, "Some(Audience::Members) => place.is_some(),", "Some(Audience::Members) => place.is_some() || self.closed,", "logs: closed for good"),
    (REFERENCE, "self.create(who, body(r)?),", "{\n                let new = body(r);\n                if new.is_err() {\n                    let request = RequestId::try_from(random()).unwrap();\n                    self.create(who, CreateLog { request, audience: Audience::Members })?;\n                }\n                self.create(who, new?)\n            }", "bodies: "),
    *[(REFERENCE, "        let new: Append = body(r)?;\n", "        let new: Append = body(r)?;\n        if " + wrong + " {\n            return Err(refuse(Code::Malformed));\n        }\n", check) for wrong, check in (
        ("!new.payload.as_bytes().is_ascii()", "append: any bytes"),
        ("new.payload.as_bytes().len() < 16", "append: any bytes"),
        ("journal.audience.is_none() && new.kind != Kind::Statement", "directory: "))],
    (REFERENCE, "        let journal = state.readable(log, who)?;\n        let new: Append = body(r)?;\n", "        let new: Append = body(r)?;\n        let request = (who.device.clone(), new.request.clone());\n        let known = LogId::try_from(log).ok().and_then(|id| state.logs.get(&id));\n        if let Some(entry) = known.and_then(|j| Some(&j.entries[*j.accepted.get(&request)?])) {\n            return answer(&Appended { number: entry.number, time: Some(entry.time) });\n        }\n        let journal = state.readable(log, who)?;\n", "access: an administrator removes"),
    # What the first relay built from the page had to ask of it.
    (REFERENCE, "            && !state.logs[log].lets_read(who)\n", "            && false\n", "logs: the same request"),
    (REFERENCE, "        self.fits(new.packages.iter().map(|p| p.package.as_bytes().len()).sum())?;\n", "", "key packages: the ceiling"),
    (REFERENCE, "p.package.as_bytes().len()).sum())?;", "p.package.as_bytes().len()).max().unwrap_or(0))?;", "key packages: the ceiling"),
    (REFERENCE, "new.packages.into_iter().filter(|p| p.expires > now)", "new.packages", "key packages: each once"),
    (REFERENCE, "_ => Err(refuse(Code::Malformed)),\n        }\n    }\n\n    fn list", "_ => Err(refuse(Code::UnknownLog)),\n        }\n    }\n\n    fn list", "routes: what the page"),
    (REFERENCE, '("GET", ["versions"])', '(_, ["versions"])', "routes: what the page"),
    (REFERENCE, 'Some("entry_bytes".to_owned())', 'Some("retention_days".to_owned())', "append: the ceiling"),
    *[(REFERENCE, "            entries.push(Slot::Entry(entry.clone()));\n", "            let mut entry = entry.clone();\n            if " + wrong + " {\n                entry.payload = agora_contract::ids::Payload::try_from(vec![0]).unwrap();\n            }\n            entries.push(Slot::Entry(entry));\n", check) for wrong, check in (
        ("after > 0", "read: pages"), ("!journal.access.contains_key(&who.account)", "access: a log open"))],
    (REFERENCE, "        let until = Instant::now()", "        if wait.after.len() > 2 {\n            return Err(refuse(Code::Malformed));\n        }\n        let until = Instant::now()", "wait: it answers"),
    (REFERENCE, "Err(_) => ready.unavailable.push(log.clone()),", "Err(_) if ready.unavailable.is_empty() => ready.unavailable.push(log.clone()),\n                    Err(_) => {}", "wait: it answers"),
    (REFERENCE, "        let places = state.managed(log, who)?.access.iter();\n", "        let journal = state.managed(log, who)?;\n        if !journal.administered(who) && !journal.access.contains_key(&who.account) {\n            return Err(refuse(Code::NotAllowed));\n        }\n        let places = journal.access.iter();\n", "access: a log open"),
    (REFERENCE, "let account = self.colleague(who, account)?;\n        if account", "let Ok(account) = self.colleague(who, account) else { return Ok(None) };\n        if account", "access: anyone on the list"),
    (REFERENCE, "if !plain && !journal.administered(who) {", "if !plain && (!journal.administered(who) || role == Role::Member && account == who.account) {", "access: an administrator removes"),
    (REFERENCE, "        let packages = packages.entry(who.device.clone())", "        if new.packages.len() > 2 {\n            return Err(refuse(Code::Malformed));\n        }\n        let packages = packages.entry(who.device.clone())", "key packages: 64 at once"),
    (REFERENCE, "if published.contains_key(&bytes) {", "if false {", "key packages: 64 at once"),
    (REFERENCE, "        published.retain(|_, expires| *expires > now);\n", "", "key packages: none after"),
    (REFERENCE, "\n            && package.expires > now\n", "\n            && package.expires > now\n            && !package.last_resort\n", "key packages: each once"),
]


VECTORS = ["-p", "agora-contract", "--test", "vectors", "--no-fail-fast", "--", "--skip", "every_rule_counts"]
CHECKS = ["-p", "agora-conformance", "--test", "reference", "--", "the_reference_passes"]


# The copy holds these and nothing else of the repository. A test of the list that opens one more file fails there, so none is left out of the digest unseen.
CRATES = ("agora-conformance", "agora-contract")
PAGES = ("config", "directory", "frame", "harness", "message", "policy", "relay")
# What says which part of the list runs, and with which tools. Nothing fails when one is missing from this line.
AROUND = (".github/workflows/ci.yml", "Taskfile.yml", "devbox.json", "devbox.lock", "nix", "scripts/mutants.py")


def files(*parts):
    """The bytes of each file, and of each file of a directory, by its path in the repository."""
    out = {}
    for part in parts:
        found = [f for f in ([ROOT / part] if (ROOT / part).is_file() else (ROOT / part).rglob("*")) if f.is_file()]
        if not found: sys.exit(f"no file at {part}")
        out |= {str(f.relative_to(ROOT)): f.read_bytes() for f in found}
    return out


def workspace():
    """The manifest of a workspace that holds the crates of the copy only."""
    members = "".join(f'    "crates/{c}",\n' for c in CRATES)
    text, n = re.subn(r"^members = \[\n.*?^\]\n", f"members = [\n{members}]\n", (ROOT / "Cargo.toml").read_text(), flags=re.M | re.S)
    if n != 1: sys.exit(f"Cargo.toml has {n} lists of members")
    return text


def packages(text):
    """The packages of a lock file: what it says of each, and the text that says it."""
    return [(tomllib.loads(t), "[[package]]\n" + t.strip() + "\n") for t in text.split("[[package]]\n")[1:]]


def lock():
    """The packages that the crates of the copy reach, as the lock file has them. Cargo takes out those it has no use for."""
    whole = (ROOT / "Cargo.lock").read_text()
    held, kept, left = packages(whole), set(), [(c, None) for c in CRATES]
    while left:
        name, version = left.pop()
        for i, (package, _) in enumerate(held):
            if i not in kept and package["name"] == name and version in (None, package["version"]):
                kept.add(i); left += [(d.split() + [None])[:2] for d in package.get("dependencies", ())]
    return whole.split("[[package]]")[0] + "\n".join(held[i][1] for i in sorted(kept))


def copied():
    return {"Cargo.toml": workspace().encode(), "Cargo.lock": lock().encode(),
            **files(*(f"crates/{c}" for c in CRATES), *(f"docs/{p}.md" for p in PAGES))}


def digest():
    out = hashlib.sha384()
    for part in (copied(), files(*AROUND)):
        for name, body in sorted(part.items()):
            for field in (name.encode(), body): out.update(len(field).to_bytes(8, "big") + field)
    return out.hexdigest()


def run(tree, env, test):
    p = subprocess.run(["cargo", "test", "--offline", *test], cwd=tree, env=env, capture_output=True, text=True)
    return p.returncode, [l for l in p.stdout.splitlines() if l.startswith("VECTOR ")], p.stdout + p.stderr


def main():
    if "--inputs" in sys.argv: return print(digest())
    shard, of = map(int, sys.argv[sys.argv.index("--shard") + 1].split("/")) if "--shard" in sys.argv else (1, 1)
    kept = [m for m in MUTANTS if "--only" not in sys.argv or m[0] == SRC[sys.argv[sys.argv.index("--only") + 1]]]
    mutants, wrong = kept[shard - 1::of], 0
    with tempfile.TemporaryDirectory(prefix="agora-mutants-") as tmp:
        tree = pathlib.Path(tmp) / "agora"
        # Files dated now: cargo would take an older build for the one of this copy.
        for name, body in copied().items():
            (tree / name).parent.mkdir(parents=True, exist_ok=True); (tree / name).write_bytes(body)
        env = {**os.environ, "CARGO_TARGET_DIR": str(ROOT / f"target/mutants-{shard}")}
        for test in (VECTORS, CHECKS):
            code, seen, out = run(tree, env, test)
            if code: sys.exit(f"the vectors already fail without any change:\n{out[-3000:]}")
        given, used = ({(p["name"], p["version"], p.get("checksum")) for p, _ in packages(text)} for text in (lock(), (tree / "Cargo.lock").read_text()))
        if used - given: sys.exit(f"cargo took packages that the digest does not hold: {used - given}")
        for file, old, new, vector in mutants:
            path = tree / file
            source = path.read_text()
            if source.count(old) != 1:
                print(f"STALE   {file}: found {source.count(old)} times: {old!r}"); wrong += 1; continue
            path.write_text(source.replace(old, new))
            code, seen, out = run(tree, env, CHECKS if file == REFERENCE else VECTORS)
            path.write_text(source)
            if "could not compile" in out: print(f"BROKEN  {file}: {old!r} -> {new!r}\n{out[-1500:]}"); wrong += 1
            elif vector.startswith("panic: "):
                if vector[7:] not in out: print(f"MISSED  {file}: {old!r}, expected {vector!r}"); wrong += 1
            elif not any(l.startswith(f"VECTOR {vector}") for l in seen):
                print(f"MISSED  {file}: {old!r}, expected {vector!r}, got {len(seen)} other failures: {seen[:2]}"); wrong += 1
    print(f"{len(mutants) - wrong} of {len(mutants)} mutants caught")
    sys.exit(bool(wrong))


main()
