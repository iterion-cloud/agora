//! What looks like a key, a token or a password in a text.
//!
//! The rules come from the detector of iterion (MIT), itself inspired by
//! gitleaks (MIT). A format that is tight enough is known by its shape alone.
//! The others also have to look random, so that prose about a format is left
//! alone.
//!
//! The answer names a rule and never holds a part of the text: it can go in a log.

use regex::bytes::Regex;
use std::sync::LazyLock;

/// What a candidate still has to pass.
type Filter = fn(&[u8]) -> bool;

struct Rule {
    name: &'static str,
    /// Without a filter, a match is enough. With one, the filter judges the first
    /// group, or the whole match when there is no group.
    shape: Regex,
    filter: Option<Filter>,
}

/// Shapes that are enough. None asks for the start of a word: cleaning a text drops
/// the escape character of a terminal colour and leaves `[32m`, whose last letter
/// would hide the token that follows.
const TOKENS: [(&str, &str); 22] = [
    ("aws_access_key", r"(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
    ("github_token", r"gh[pous]_[A-Za-z0-9]{36}\b"),
    ("github_refresh", r"ghr_[A-Za-z0-9]{76}\b"),
    ("github_fine_grained", r"github_pat_[A-Za-z0-9]{22}_[A-Za-z0-9]{59}"),
    ("slack_bot", r"xoxb-[0-9]{10,}-[0-9]{10,}-[A-Za-z0-9]{20,}\b"),
    ("slack_user", r"xoxp-[A-Za-z0-9-]{30,}\b"),
    ("slack_webhook", r"https://hooks\.slack\.com/services/T[A-Z0-9]+/B[A-Z0-9]+/[A-Za-z0-9]+"),
    ("stripe_live", r"sk_live_[0-9a-zA-Z]{24,}\b"),
    ("stripe_test", r"sk_test_[0-9a-zA-Z]{24,}\b"),
    ("google_api_key", r"AIza[0-9A-Za-z_-]{35}\b"),
    // The key itself. A text that only says `"type": "service_account"` explains
    // the format.
    ("google_service_account", r#""private_key"\s*:\s*"-----BEGIN"#),
    ("private_key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    // The shortest header of a real token takes 20 characters. Shorter ones are the
    // toy objects of a tutorial.
    ("jwt", r"eyJ[A-Za-z0-9_-]{17,}\.eyJ[A-Za-z0-9_-]{17,}\.[A-Za-z0-9_-]{20,}\b"),
    ("anthropic", r"sk-ant-[a-z]{3}[0-9]{2}-[A-Za-z0-9_-]{24,}"),
    ("openai", r"sk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{20,}"),
    ("openrouter", r"sk-or-v1-[0-9a-f]{64}"),
    ("gitlab", r"gl(?:pat|dt|rt|ptt|cbt|ft|soat)-[A-Za-z0-9_-]{20,}"),
    ("slack_app", r"xapp-[0-9]-[A-Z0-9]+-[0-9]+-[0-9a-f]{64}"),
    ("vault", r"hvs\.[A-Za-z0-9_-]{24,}"),
    ("digitalocean", r"do[opr]_v1_[0-9a-f]{64}"),
    ("npm", r"npm_[A-Za-z0-9]{36}\b"),
    ("pypi", r"pypi-AgEIcHlwaS5vcmc[A-Za-z0-9_-]+"),
];

/// Shapes that honest text has too.
const CANDIDATES: [(&str, &str, Filter); 7] = [
    // `sk-` and 48 characters is also the name of a cache entry or of a branch.
    ("openai_legacy", r"sk-[A-Za-z0-9]{48}", |v| entropy(v) >= 4.5),
    (
        "aws_secret_key",
        r#"(?i)aws(?:.{0,20})?(?:secret|access)?[_-]?key[_-]?(?:id)?["'\s:=]+([A-Za-z0-9/+=]{40})\b"#,
        |v| entropy(v) >= 4.5,
    ),
    // A token in hexadecimal has at most 4 bits for each digit.
    ("bearer", r"(?i)bearer\s+([A-Za-z0-9_.-]{32,})", |v| {
        entropy(v) >= 4.0 || (entropy(v) >= 3.2 && v.iter().any(u8::is_ascii_digit))
    }),
    (
        "assignment",
        // Between the word and its value, what JSON, Markdown and French put there. A count
        // of `jetons`, the end of `vehicle` or of `Oracle` announce no secret. The `m` and the
        // `K` end a colour that a terminal left, and `\n` a line inside a quoted text.
        concat!(
            r"(?i)(?:passw(?:or)?ds?|pwd|passphrase|mots?[ _-]?de[ _-]?passe|mdp|token",
            r"|secret(?:[ _-]?keys?)?",
            r"|jeton(?:s?[ _-](?:d.{1,6})?(?:acc(?:\xc3[\xa8\x88]|e)s|api|session))?",
            r"|(?:cl\xc3[\xa9\x89]|(?:\b|[_mk]|\\[nrt])clef?)s?[ _-](?:d.{1,6})?(?:api|secr(?:\xc3[\xa8\x88]|e)tes?",
            r"|priv(?:\xc3[\xa9\x89]|e)es?|acc(?:\xc3[\xa8\x88]|e)s)",
            r"|(?:api|access|private)[ _-]?(?:keys?|token))",
            r#"(?:[\s"'`*\\]|\xc2[\xa0\xbb]|\xe2\x80[\xaf\x9d\x99])*[:=|]"#,
            r#"(?:[\s"'`*\\]|\xc2[\xa0\xab]|\xe2\x80[\xaf\x9c\x98\x9e])*"#,
            r"([A-Za-z0-9_.-]{8,})"
        ),
        |v| random(v) && !name(v),
    ),
    ("random", r"\b[A-Za-z0-9+/=_-]{32,}\b", |v| entropy(v) >= 4.5 && !digest(v) && !path(v)),
    (
        // A private key on paper, as `docs/setup.md` writes it or as people copy it. The code of
        // a call has 8 groups and hides nothing.
        "paper_code",
        concat!(
            r"(?:(?:[0-9A-Za-z]{4}(?:[\s-]|\xc2\xa0|\xe2\x80[\x90-\x95]){1,3}){13}[0-9A-Za-z]{4}",
            r"|\b[0-9A-Z]{55,57}|\b[0-9a-z]{55,57})\b"
        ),
        paper,
    ),
    (
        // The same with a sign or a group missing, or laid out another way: 13 groups hold the
        // whole key, and a code that is refused is the one that people show.
        "paper_code",
        concat!(
            r"(?:(?:[0-9A-Za-z?]{7,9}|[0-9A-Za-z?]{3,5})",
            r"(?:[\s>|,.*_`-]|\xc2\xa0|\xe2\x80[\x80-\x95\xaf]|\xe2\x88\x92){1,8}){8,}",
            r"(?:[0-9A-Za-z?]{7,9}|[0-9A-Za-z?]{3,5})"
        ),
        damaged_paper,
    ),
];

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |name: &&'static str, shape: &str, filter| Rule {
        name,
        shape: Regex::new(&format!("(?-u){shape}")).expect("a rule compiles"),
        filter,
    };
    let tokens = TOKENS.iter().map(|(name, shape)| rule(name, shape, None));
    let others = CANDIDATES.iter().map(|(name, shape, filter)| rule(name, shape, Some(*filter)));
    tokens.chain(others).collect()
});

/// The name of the first rule that sees a secret in this text.
///
/// The time grows with the length of the text, whatever it holds: no rule goes back
/// on its steps.
pub fn find(text: &str) -> Option<&'static str> {
    RULES.iter().find(|rule| rule.sees(text.as_bytes())).map(|rule| rule.name)
}

impl Rule {
    fn sees(&self, text: &[u8]) -> bool {
        let Some(filter) = self.filter else { return self.shape.is_match(text) };
        let mut from = 0;
        while let Some(found) = self.shape.captures_at(text, from) {
            let whole = found.get(0).expect("a match");
            let value = found.get(1).unwrap_or(whole);
            if filter(value.as_bytes()) {
                return true;
            }
            // What was taken for a value can be the name before the true one, as in
            // `secret: password: …`.
            from = if value.start() > whole.start() { value.start() } else { whole.end() };
        }
        false
    }
}

/// Bits for each byte, by Shannon: 2 to 3 for a word, more than 5 for a long random
/// key.
fn entropy(value: &[u8]) -> f64 {
    let mut counts = [0_u32; 256];
    value.iter().for_each(|b| counts[usize::from(*b)] += 1);
    let share = |n: u32| f64::from(n) / value.len() as f64;
    counts.into_iter().filter(|n| *n > 0).map(|n| -share(n) * share(n).log2()).sum()
}

/// As random as its length allows: a value of 8 to 11 characters never reaches 3.5. Two
/// short words that are joined look the same, so a short value also needs a digit.
fn random(value: &[u8]) -> bool {
    let bits = entropy(value);
    let digit = value.iter().any(u8::is_ascii_digit);
    bits >= 3.5 || (digit && bits >= 0.88 * (value.len() as f64).log2())
}

/// Neither a digest in groups, whose letters stop at `f`, nor short words with a year among them.
fn paper(value: &[u8]) -> bool {
    let signs: Vec<u8> = value.iter().copied().filter(u8::is_ascii_alphanumeric).collect();
    let digits = signs.iter().filter(|sign| sign.is_ascii_digit()).count();
    digits > 4 && signs.iter().any(|sign| !sign.is_ascii_hexdigit()) && entropy(&signs) >= 3.8
}

/// 9 or 10 groups in a row, where the first, the last and half of all mix digits and letters, as
/// three out of four do, and half have a letter that no digest has. One of them may be long, a dash
/// is missing, and then it mixes both too: a word between two times does not. The shape takes `?`
/// for a sign that nobody can read.
fn damaged_paper(value: &[u8]) -> bool {
    let groups = value.split(|b| !b.is_ascii_alphanumeric()).filter(|group| !group.is_empty());
    let groups: Vec<_> = groups.collect();
    let mixed = |group: &[u8]| {
        group.iter().any(u8::is_ascii_digit) && group.iter().any(u8::is_ascii_alphabetic)
    };
    let strange = |group: &[u8]| group.iter().any(|sign| !sign.is_ascii_hexdigit());
    let half = |run: &[&[u8]], is: &dyn Fn(&[u8]) -> bool| {
        2 * run.iter().filter(|group| is(group)).count() >= run.len()
    };
    (9..=10).flat_map(|count| groups.windows(count)).any(|run| {
        mixed(run[0])
            && mixed(run[run.len() - 1])
            && run.iter().filter(|group| group.len() > 5).count() < 2
            && run.iter().all(|group| group.len() < 6 || mixed(group))
            && half(run, &mixed)
            && half(run, &strange)
            && entropy(&run.concat()) >= 3.8
    })
}

/// What code calls a secret, not the secret: `MyServiceName`, `settings.api_key`.
fn name(value: &[u8]) -> bool {
    let joined = value.iter().any(|b| b"_-".contains(b)) && !value.contains(&b'.');
    !value.iter().any(u8::is_ascii_digit) && !joined
}

/// The digest of a lock file.
fn digest(value: &[u8]) -> bool {
    [b"sha256-", b"sha384-", b"sha512-"].iter().any(|start| value.starts_with(*start))
}

/// Folders and files. A part of a random key is long, and mixes capitals, small letters and
/// digits.
fn path(value: &[u8]) -> bool {
    let mixed = |part: &[u8]| {
        part.len() >= 16
            && part.iter().any(u8::is_ascii_uppercase)
            && part.iter().any(u8::is_ascii_lowercase)
            && part.iter().any(u8::is_ascii_digit)
    };
    value.contains(&b'/') && !value.split(|b| *b == b'/').any(mixed)
}
