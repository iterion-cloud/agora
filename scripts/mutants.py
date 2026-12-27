#!/usr/bin/env python3
"""Removes each rule once, in a copy, and checks that the vectors notice.

A mutant is caught when a vector whose name holds the expected text fails. A
mutant that does not compile, or that fails on something else, is an error of
this list. The schemas have their own test, `every_rule_counts`. Nothing is written outside a temporary directory and `target/`.

`--shard 1/3` runs one third of the list, with a build directory of its own, so
that three runs can go side by side.
"""
import functools, os, pathlib, shutil, subprocess, sys, tempfile

print = functools.partial(print, flush=True)

ROOT = pathlib.Path(__file__).resolve().parent.parent
CRATE = "crates/agora-contract/"
SRC = {n: CRATE + f"src/{n}.rs" for n in ("ids", "relay", "message", "encode", "json", "claims", "frame")}
IDS, RELAY, MESSAGE, ENCODE, JSON, CLAIMS, FRAME = SRC.values()
DENY = "#[serde(deny_unknown_fields)]\n"

MUTANTS = [
    # file, what is there, what replaces it, the vector that notices
    (ENCODE, "self.0.extend_from_slice(&(field.len() as u64).to_be_bytes());", "", "chain, entry"),
    (ENCODE, "bytes.is_empty().then_some(out)", "Some(out)", "frame, a byte after the signature"),
    (ENCODE, "rest.split_at_checked(usize::try_from(u64::from_be_bytes(*len)).ok()?)", "Some(rest.split_at(usize::try_from(u64::from_be_bytes(*len)).ok()?.min(rest.len())))", "frame, a signature one byte short"),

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
]


def run(tree, env):
    p = subprocess.run(["cargo", "test", "--offline", "--test", "vectors", "--no-fail-fast", "--", "--skip", "every_rule_counts"], cwd=tree, env=env, capture_output=True, text=True)
    return p.returncode, [l for l in p.stdout.splitlines() if l.startswith("VECTOR ")], p.stdout + p.stderr


def main():
    shard, of = map(int, sys.argv[sys.argv.index("--shard") + 1].split("/")) if "--shard" in sys.argv else (1, 1)
    mutants, wrong = MUTANTS[shard - 1::of], 0
    with tempfile.TemporaryDirectory(prefix="agora-mutants-") as tmp:
        tree = pathlib.Path(tmp) / "agora"
        for part in ("Cargo.toml", "Cargo.lock"):
            tree.mkdir(exist_ok=True); shutil.copy(ROOT / part, tree / part)
        for part in ("crates", "docs"): shutil.copytree(ROOT / part, tree / part)
        env = {**os.environ, "CARGO_TARGET_DIR": str(ROOT / f"target/mutants-{shard}")}
        code, seen, out = run(tree, env)
        if code: sys.exit(f"the vectors already fail without any change:\n{out[-3000:]}")
        for file, old, new, vector in mutants:
            path, source = tree / file, (ROOT / file).read_text()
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
