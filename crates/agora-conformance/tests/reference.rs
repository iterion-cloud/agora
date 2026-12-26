//! The checks, against the relay in memory. A failure names its check on a line
//! that starts with `VECTOR`: `scripts/mutants.py` breaks the relay one rule at a
//! time and reads it.

use agora_conformance::{
    bench::Tokens,
    checks::{CHECKS, run},
    reference::{Holder, Reference},
    wire::{Answer, Request, Wire},
};
use agora_contract::{
    ids::{AccountId, DeviceId},
    relay::Limits,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::{Arc, Mutex},
};

fn tokens() -> Tokens {
    let token = |name: &str| format!("iag_{name}");
    Tokens {
        administrator: token("administrator"),
        first: token("first"),
        first_again: token("first-again"),
        second: token("second"),
        third: token("third"),
        outsider: token("outsider"),
        off: Some(token("off")),
    }
}

fn reference() -> Reference {
    let holder = |n: u8, organisation, account: &str, administrator| Holder {
        organisation,
        account: AccountId::try_from(account).unwrap(),
        device: DeviceId::try_from(format!("{n:02x}").repeat(16)).unwrap(),
        administrator,
        enabled: organisation != "off",
    };
    let t = tokens();
    let holders = BTreeMap::from([
        (t.administrator, holder(1, "one", "administrator", true)),
        (t.first, holder(2, "one", "first", false)),
        (t.first_again, holder(3, "one", "first", false)),
        (t.second, holder(4, "one", "second", false)),
        (t.third, holder(5, "one", "third", false)),
        (t.outsider, holder(6, "two", "outsider", true)),
        (t.off.unwrap(), holder(7, "off", "off", true)),
    ]);
    let limits = Limits {
        entry_bytes: (1024 * 1024_u64).try_into().unwrap(),
        wait_seconds: 3u8.into(),
        retention_days: 45u8.into(),
    };
    Reference::new(holders, limits)
}

#[test]
fn the_reference_passes() {
    let failed = match run(&reference(), &tokens()) {
        Ok(results) => {
            let failed =
                results.into_iter().filter_map(|(name, result)| Some((name, result.err()?)));
            failed.collect()
        }
        Err(why) => vec![("start", why)],
    };
    for (name, why) in &failed {
        println!("VECTOR {name}: {why}");
    }
    assert!(failed.is_empty(), "checks that fail");
}

/// A relay that answers a request the second time it comes, and says so or not.
struct Hurried {
    relay: Reference,
    retry_after: Option<&'static str>,
    seen: Mutex<BTreeSet<String>>,
}

impl Wire for Hurried {
    fn send(&self, request: &Request) -> Result<Answer, String> {
        if self.seen.lock().unwrap().insert(format!("{request:?}")) {
            let refusal =
                json!({ "error_code": "rate_exceeded", "error": "Wait.", "setting": "rate" });
            let retry_after = self.retry_after.map(str::to_owned);
            return Ok(Answer { status: 429, retry_after, body: refusal.to_string().into() });
        }
        self.relay.send(request)
    }
}

#[test]
fn a_ceiling_on_the_rate_is_waited_out() {
    let hurried = |retry_after| Hurried { relay: reference(), retry_after, seen: Mutex::default() };
    let results = run(&hurried(Some("0")), &tokens()).unwrap();
    let failed: Vec<_> = results.iter().filter(|(_, result)| result.is_err()).collect();
    assert!(failed.is_empty(), "{failed:?}");
    let why = run(&hurried(None), &tokens()).unwrap_err();
    assert!(why.contains("without Retry-After"), "{why}");
}

/// One request of HTTP/1.1, and the answer of the relay in memory.
fn serve(stream: TcpStream, relay: &Reference) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let words: Vec<_> = line.split(' ').map(str::to_owned).collect();
        let (mut authorization, mut length) = (None, None);
        loop {
            let mut header = String::new();
            reader.read_line(&mut header)?;
            let Some((name, value)) = header.trim_end().split_once(':') else { break };
            match &name.to_ascii_lowercase()[..] {
                "authorization" => authorization = Some(value.trim().to_owned()),
                "content-length" => length = value.trim().parse().ok(),
                _ => {}
            }
        }
        let mut body = vec![0; length.unwrap_or(0)];
        reader.read_exact(&mut body)?;
        let request = Request {
            method: &words[0],
            path: &words[1],
            authorization: authorization.as_deref(),
            body: length.map(|_| &body[..]),
        };
        let answer = relay.send(&request).unwrap();
        let head = format!("HTTP/1.1 {} -\r\n", answer.status);
        let length = match answer.status {
            204 => String::new(),
            _ => format!("content-length: {}\r\n", answer.body.len()),
        };
        let stream = reader.get_mut();
        stream.write_all(format!("{head}{length}\r\n").as_bytes())?;
        stream.write_all(&answer.body)?;
    }
}

/// The program itself, over HTTP: once when all is right, once with two tokens
/// that say something else than they should.
#[test]
fn the_program_reports() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/", listener.local_addr().unwrap());
    let relay = Arc::new(reference());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let relay = Arc::clone(&relay);
            std::thread::spawn(move || serve(stream.unwrap(), &relay));
        }
    });
    let t = tokens();
    let folder = env!("CARGO_TARGET_TMPDIR");
    let program = |name: &str, address: &str, third: &str| {
        let path = format!("{folder}/{name}-{}.json", std::process::id());
        let file = json!({ "address": address, "tokens": {
            "administrator": t.administrator, "first": t.first, "first_again": t.first_again,
            "second": t.second, "third": third, "outsider": t.outsider, "off": t.off,
        }});
        fs::write(&path, file.to_string()).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_agora-conformance")).arg(&path).output();
        fs::remove_file(&path).unwrap();
        let out = out.unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap(),
        )
    };

    let (code, report) = program("right", &address, &t.third);
    assert_eq!(code, Some(0), "{report}");
    for check in CHECKS {
        assert!(report.contains(&format!("ok      {}\n", check.name)), "{}\n{report}", check.name);
    }
    let (code, report) = program("wrong", &address, &t.second);
    assert_eq!(code, Some(1), "{report}");
    assert!(report.contains("FAILED  tokens: they say the account"), "{report}");
    let (code, report) = program("unknown", &address, "iag_nobody");
    assert_eq!(code, Some(2), "{report}");
    let (code, report) = program("tls", "https://example.org", &t.third);
    assert_eq!((code, report.contains("http://")), (Some(2), true), "{report}");
    for token in [&t.administrator, &t.first, &t.outsider] {
        assert!(!report.contains(&token[..]), "a report shows a token");
    }
}
