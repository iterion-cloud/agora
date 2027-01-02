//! What looks like a secret, and what only talks about one. Nothing here is a key:
//! every sample is put together when the test runs, from a prefix cut in two and
//! from characters drawn by a small generator.

use agora_core::secrets::find;
use std::time::{Duration, Instant};

const SMALL: &str = "abcdefghijklmnopqrstuvwxyz";
const CAPITALS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS: &str = "0123456789";
const HEX: &str = "0123456789abcdef";

/// As random as a key, and the same at each run. No character comes back before the
/// whole alphabet has been used.
fn drawn(alphabet: &str, len: usize) -> String {
    let all: Vec<char> = alphabet.chars().collect();
    let shared = |a: usize, b: usize| (2..=a).any(|d| a.is_multiple_of(d) && b.is_multiple_of(d));
    let step = (all.len() / 2..).find(|s| !shared(*s, all.len()));
    (0..len).map(|i| all[(i * step.unwrap() + 5) % all.len()]).collect()
}

fn letters(len: usize) -> String {
    drawn(&format!("{SMALL}{CAPITALS}{DIGITS}"), len)
}

fn capitals(len: usize) -> String {
    drawn(&format!("{CAPITALS}{DIGITS}"), len)
}

/// The 14 groups of 4 signs of a private key on paper, with this between them.
fn paper(between: &str) -> String {
    groups(&signs(7), between)
}

/// As random as the signs of a real code, which come back: 4.4 bits each, too few for `random`.
fn signs(start: u32) -> String {
    let mut state = start;
    let mut next = || {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
        char::from(b"0123456789ABCDEFGHJKMNPQRSTVWXYZ"[(state >> 16) as usize % 32])
    };
    (0..56).map(|_| next()).collect()
}

fn groups(signs: &str, between: &str) -> String {
    let signs: Vec<char> = signs.chars().collect();
    signs.chunks(4).map(String::from_iter).collect::<Vec<_>>().join(between)
}

/// One sample for each rule, and the secret in it.
fn samples() -> Vec<(&'static str, String, String)> {
    let token = |rule, start: [&str; 2], rest: String| {
        let secret = format!("{}{}{rest}", start[0], start[1]);
        (rule, secret.clone(), secret)
    };
    let within = |rule, before: &str, secret: String| (rule, format!("{before}{secret}"), secret);
    let jwt = format!(".ey{}.{}", "J".to_owned() + &letters(24), letters(43));
    vec![
        token("aws_access_key", ["AK", "IA"], capitals(16)),
        token("aws_access_key", ["AS", "IA"], capitals(16)),
        token("github_token", ["gh", "p_"], letters(36)),
        token("github_token", ["gh", "o_"], letters(36)),
        token("github_token", ["gh", "u_"], letters(36)),
        token("github_token", ["gh", "s_"], letters(36)),
        token("github_refresh", ["gh", "r_"], letters(76)),
        token(
            "github_fine_grained",
            ["github", "_pat_"],
            format!("{}_{}", letters(22), letters(59)),
        ),
        token("slack_bot", ["xo", "xb-"], format!("{0}-{0}-{1}", drawn(DIGITS, 12), letters(24))),
        token("slack_user", ["xo", "xp-"], format!("{}-{}", drawn(DIGITS, 12), letters(24))),
        token(
            "slack_webhook",
            ["https://hooks.slack", ".com/services/"],
            format!("T{0}/B{0}/{1}", capitals(9), letters(24)),
        ),
        token("stripe_live", ["sk_", "live_"], letters(24)),
        token("stripe_test", ["sk_", "test_"], letters(24)),
        token("google_api_key", ["AI", "za"], letters(35)),
        token("google_service_account", ["\"private_key\"", ": \"-----BEGIN"], String::new()),
        token("private_key", ["-----BEGIN RSA ", "PRIVATE KEY-----"], String::new()),
        token("private_key", ["-----BEGIN OPENSSH ", "PRIVATE KEY-----"], String::new()),
        token("private_key", ["-----BEGIN ", "PRIVATE KEY-----"], String::new()),
        token("jwt", ["ey", "J"], letters(20) + &jwt),
        token("anthropic", ["sk-", "ant-"], format!("api03-{}", letters(40))),
        token("openai", ["sk-", "proj-"], letters(40)),
        token("gitlab", ["gl", "pat-"], letters(20)),
        token("gitlab", ["gl", "dt-"], letters(20)),
        token("gitlab", ["gl", "rt-"], letters(20)),
        token("gitlab", ["gl", "ptt-"], letters(20)),
        token("openrouter", ["sk-", "or-v1-"], drawn(HEX, 64)),
        token(
            "slack_app",
            ["xa", "pp-"],
            format!("1-{}-{}-{}", capitals(11), drawn(DIGITS, 13), drawn(HEX, 64)),
        ),
        token("vault", ["hv", "s."], letters(24)),
        token("digitalocean", ["do", "p_v1_"], drawn(HEX, 64)),
        token("npm", ["np", "m_"], letters(36)),
        token("pypi", ["pypi-AgEI", "cHlwaS5vcmc"], letters(40)),
        token("openai_legacy", ["s", "k-"], letters(48)),
        within("aws_secret_key", "aws_secret_access_key = \"", letters(40)),
        within("bearer", "Authorization: Bearer ", letters(31) + "."),
        within("bearer", "Authorization: Bearer ", drawn(HEX, 32)),
        within("assignment", "password = \"", letters(16)),
        within("assignment", "Le mot de passe : ", letters(16)),
        within("assignment", "API_KEY=", letters(16)),
        within("random", "it is ", letters(44)),
        ("paper_code", paper(" "), paper(" ")),
    ]
}

#[test]
fn every_rule_sees_its_secret() {
    for (rule, sample, _) in samples() {
        assert_eq!(find(&sample), Some(rule), "alone: {sample}");
        let within = format!("Voilà ce qu’il faut :\n« {sample} »\nMerci 🙂");
        assert_eq!(find(&within), Some(rule), "in a sentence: {sample}");
    }
}

/// What an agent writes, rather than what a file of settings holds.
#[test]
fn a_password_is_seen_however_it_is_written() {
    for len in [8, 9, 11, 12, 16, 20] {
        // Letters alone pass for a name in code.
        let value = letters(len - 1) + "7";
        for before in [
            "password: ",
            "Password=",
            "password = '",
            "{\"password\": \"",
            "{\"api_key\":\"",
            "{\"client_secret\": \"",
            "{'access_token': '",
            "**Password:** ",
            "**Password**: `",
            "| password | `",
            "| Password | ",
            "password:\n",
            "Le mot de passe\u{a0}: ",
            "Le mot de passe\u{202f}: ",
            "mdp : ",
            "API key: ",
            "Access token: ",
            "Secret key: ",
            "private-key: ",
            "token: ",
            "SECRET_KEY=",
            "secretKey: ",
            "passwd=",
            "pwd=",
            "passphrase: ",
            "Clé d'API : ",
            "clé d’API : ",
            "Clé secrète : ",
            "Jeton : ",
            "Jeton d'accès = ",
            "Le mot de passe : « ",
            "password: “",
            "password: ‘",
            "Mots de passe : ",
            "mot_de_passe: ",
            "MOT DE PASSE : ",
            "Le « mot de passe » : ",
            "CLÉ API : ",
            "Clés d'API : ",
            "cle_api = \"",
            "Clés privées : ",
            "Cle secrete : ",
            "Jeton d'API : ",
            "Jetons d’accès : ",
            "Jeton de session : ",
            "Mot-de-passe : ",
            "motdepasse=",
            "Jetons de l’API : ",
            "JETON D'ACCÈS : ",
            "Jeton d'acces : ",
            "cle-api: ",
            "Clef d'API : ",
            "Clé de l'API : ",
            "CLÉ SECRÈTE : ",
            "Clés secrètes : ",
            "CLÉ PRIVÉE : ",
            "Cle privee : ",
            "CLÉ D'ACCÈS : ",
            "Cle d'acces : ",
            "ma_cle_api = ",
            "[32mcle_api = ",
            "\u{1b}[01;31m\u{1b}[Kcle_api = ",
            "{\".env\": \"PORT=8080\\ncle_api=",
            "b'PORT=8080\\r\\ncle_privee=",
            "PORT=8080\\rcle_privee=",
            "\\tcle_secrete = ",
            "Secret keys: ",
            "Le “mot de passe” : ",
            "Le ‘mot de passe’ : ",
            "password: „",
            "Passwords: ",
            "API keys: ",
            "curl -d \"{\\\"password\\\":\\\"",
        ] {
            assert_eq!(find(&format!("{before}{value}")), Some("assignment"), "{before}{value}");
        }
    }
}

#[test]
fn a_key_on_paper_is_seen_however_it_is_copied() {
    for between in ["-", " ", "", "\n", " - ", "\u{a0}", "\u{2013}"] {
        for code in [paper(between), paper(between).to_lowercase()] {
            assert_eq!(find(&code), Some("paper_code"), "{code}");
            let within = format!("Voici mon code : {code}.");
            assert_eq!(find(&within), Some("paper_code"), "{code}");
        }
    }
    // Most groups of this one hold letters alone.
    let plain = groups(&signs(221), "-");
    assert_eq!(find(&plain), Some("paper_code"), "{plain}");
    // What two people read aloud hides nothing.
    let call = "KXCD-BW7G-HD0B-THT6-WC1F-MEJK-NDTH-2H8H";
    assert_eq!(find(&format!("On lit {call} tous les deux")), None);
}

/// A code that is refused is the one that people show when they ask for help.
#[test]
fn a_damaged_key_on_paper_is_seen() {
    let code = paper("-");
    let half = |from: usize| code.split('-').skip(from).take(7).collect::<Vec<_>>().join("-");
    let (one, two) = (half(0), half(7));
    for shown in [
        code.replacen('5', "", 1),
        code.replacen('5', "55", 1),
        code.replacen('-', "", 1).replacen('5', "", 1),
        paper("").replacen('5', "", 1),
        paper("").replacen('5', "55", 1),
        code[..code.len() - 5].to_owned(),
        code[5..].to_owned(),
        format!("{one}\n    {two}"),
        format!("> {one}\n> {two}"),
        format!("_{code}_"),
        format!("**{one}**\n**{two}**"),
        format!("| {} |", paper(" | ")),
        paper("\u{2212}"),
        paper("\u{202f}"),
        paper(" \u{2013}  "),
        code.replacen('E', "?", 5),
    ] {
        let within = format!("Mon code est refusé : {shown}");
        assert_eq!(find(&within), Some("paper_code"), "{shown}");
    }
    // One dash is missing, wherever it is, and one sign that nobody can read.
    for (place, _) in code.match_indices('-') {
        let joined = format!("{}{}", &code[..place], &code[place + 1..]);
        assert_eq!(find(&joined), Some("paper_code"), "{joined}");
        let stained = format!("{}?{}", &code[..=place], &code[place + 2..]);
        assert_eq!(find(&stained), Some("paper_code"), "{stained}");
    }
}

#[test]
fn the_answer_holds_nothing_of_the_secret() {
    for (rule, sample, secret) in samples() {
        let answer = format!("{:?}", find(&sample));
        assert!(!answer.contains(&secret), "{rule}");
        let known = answer.trim_start_matches("Some(\"").trim_end_matches("\")");
        assert!(known.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{answer}");
    }
}

/// Cleaning a text drops the escape character, and leaves the letter that ends the
/// colour against the token.
#[test]
fn a_terminal_colour_hides_no_token() {
    for (rule, sample, secret) in samples().into_iter().filter(|(_, s, t)| s == t) {
        let coloured = agora_contract::message::tidy(&format!("\u{1b}[32m{secret}\u{1b}[0m"));
        assert!(coloured.starts_with("[32m"), "{coloured}");
        assert_eq!(find(&coloured), Some(rule), "{sample}");
    }
}

/// A name that a rule takes for a value does not hide the value that follows.
#[test]
fn a_rejected_candidate_hides_nothing() {
    let secret = letters(16);
    assert_eq!(find(&format!("secret: password: {secret}")), Some("assignment"));
    assert_eq!(find(&format!("password: changeme\npassword: {secret}")), Some("assignment"));
}

#[test]
fn honest_text_is_left_alone() {
    let hex = |n| drawn("0123456789abcdef", n);
    let texts = [
        "hello world this is a normal sentence".to_owned(),
        "password = \"changeme\"".into(),
        "api_key = \"abc123\"".into(),
        "password = \"test-test-test-1234\"".into(),
        "Authorization: Bearer placeholder".into(),
        format!("Authorization: Bearer {}", "your-token-here-".repeat(3)),
        "secret: MyVeryLongServiceName".into(),
        "token: placeholder".into(),
        "{\"password\": \"changeme\"}".into(),
        "the token = the word before the value".into(),
        "client.login(token=auth_token)".into(),
        "token = read_file(path)".into(),
        "password=db_password".into(),
        "existingSecret: redis-auth".into(),
        "SECRET_KEY=\nDATABASE_URL=".into(),
        "password:\n  min_length: 12".into(),
        "**Token:** read-only, short-lived".into(),
        "Le mot de passe : rendez-vous au bureau".into(),
        "export OPENAI_API_KEY=your_api_key".into(),
        "id | email | password | last_login".into(),
        "https://github.com/org/repo/blob/main/src/net/Http2Client.ts".into(),
        "api_key = settings.providers.openai_api_key".into(),
        "GitHub tokens start with ghp_, revoke them in the settings".into(),
        "the EMEA_ASIA_PACIFIC_REGION constant".into(),
        "A file with a \"type\": \"service_account\" field.".into(),
        "the shape is eyJa.eyJb.c, three segments".into(),
        "eyJmb28iOiJiYXIifQ.eyJiYXoiOiJxdXgifQ.sig".into(),
        format!("cache_key=sk-{}", "x".repeat(48)),
        format!("kubectl get secret sk-{} -o yaml", hex(48)),
        format!("commit {}", hex(40)),
        format!("md5 {} sha256 {} sha384 {}", hex(32), hex(64), hex(96)),
        format!("sha256 {} of the key", groups(&hex(64), " ")),
        "this that with from have been were they will your when what some 2026 time".into(),
        "iphone16 iphone15 galaxy24 galaxy23 pixel9pro pixel8pro pixel7pro oneplus12 redmi13c"
            .into(),
        "h264 pour les gens qui sont sans rien, puis av1".into(),
        "8h30 9h15 10h00 11h45 12h30 14h00 15h15 16h30 17h45 18h00 19h30 20h15".into(),
        "A101 A102 A103 B201 B202 B203 C301 C302 D401 D402 E501 E502".into(),
        "q4_k q8_0 iq4 4bit 8bit 16bit gpt4 gpt5 r1 k2 o3 v3.1 v3.2 v4".into(),
        "12345678-1234-1234-1234-123456789abc".into(),
        format!("integrity sha512-{}==", letters(86)),
        "NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin".into(),
        "nix/store/wnf1pv25zc5zliysqbmww7z65n0acgz6-gcc-wrapper-16".into(),
        "https://example.org/a/long/path/to/some/document?with=a&few=fields".into(),
        "Jetons : 48213907".into(),
        "Nombre de jetons : 48213907".into(),
        "Oracle API: ORA-12154".into(),
        "vehicle-api:sha-4f5e6d7".into(),
        "Socle API : v2.3.1-beta4".into(),
    ];
    for text in texts {
        assert_eq!(find(&text), None, "{text}");
    }
}

/// The pages of this repository talk about keys, digests and signatures all along.
#[test]
fn the_plan_of_a_day_is_left_alone() {
    for text in [
        "Demain : 9h30 point, 10h15 pause, 10h30 atelier, 12h00 repas, 14h00 bilan.",
        "9am standup, 10am sync, 11am demo, 12pm lunch, 2pm retro",
        "8h30 maths A101, 9h45 anglais B204, 11h00 sport C301, 14h00 droit D402",
        "mp3, m4a, ac3, h264, h265, matroska, vp8, vp9, av1",
    ] {
        assert_eq!(find(text), None, "{text}");
    }
}

#[test]
fn the_documentation_is_left_alone() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs");
    let mut pages = 0;
    let mut folders = vec![std::path::PathBuf::from(folder)];
    while let Some(dir) = folders.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let path = entry.path();
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            assert!(kind.is_file(), "unexpected documentation entry {}", path.display());
            for (i, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
                assert!(find(line).is_none(), "{} line {}", path.display(), i + 1);
            }
            pages += 1;
        }
    }
    assert!(pages > 8);
}

/// Each text is made to send one rule back to its start again and again. It is eight
/// times longer than a message can be. In a time that grows with its length, it takes
/// a small part of a second; with its square, minutes.
#[test]
fn a_crafted_text_costs_its_length() {
    let pieces = [
        "aaaaa(bbbbb)*",
        "a",
        "password:",
        "password ",
        "secret: password: ",
        "aws key=",
        "aws aws key key ",
        "bearer ",
        "bearer aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ",
        "-----BEGIN A ",
        "eyJaaaaaaaaaaaaaaaaaaaaa..",
        "xoxb-1111111111-1111111111-",
        "sk-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ",
        "aaaa ",
        "00zz-",
        "00zz 11yy ",
        "é",
    ];
    for piece in pieces {
        let text: String = piece.chars().cycle().take(128 << 10).collect();
        let start = Instant::now();
        assert_eq!(find(&text), None);
        assert!(start.elapsed() < Duration::from_secs(5), "{piece}: {:?}", start.elapsed());
    }
}
