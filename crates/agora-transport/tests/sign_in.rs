//! From the page of the owner to a token.
#![cfg(unix)]
mod server;
use agora_contract::ids::DeviceId;
use agora_transport::{Approval, Code, Device, Door, Failure, Granted, NoToken, SignIn};
use aws_lc_rs::digest::{SHA256, digest};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use server::{Reply, Seen, Server, TOKEN, reply};
use std::{
    io::{Read, Write},
    net::TcpStream,
    thread::{scope, sleep},
    time::{Duration, Instant},
};

const CODE: &str = "iagc_a-code";
fn device() -> DeviceId {
    DeviceId::try_from("ab".repeat(16)).unwrap()
}
fn soon(seconds: u64) -> Instant {
    Instant::now() + Duration::from_secs(seconds)
}
fn granted() -> Vec<u8> {
    format!(
        r#"{{"token":"{TOKEN}","device":"{}","account":"account","org_id":"exemple","expires_at":"2027-03-01T00:00:00Z"}}"#,
        device()
    )
    .into_bytes()
}
fn give(_: &Seen) -> Reply {
    reply(201, "", &granted())
}
fn sign_in(server: &Server) -> SignIn {
    SignIn::new(&server.origin(), &server.settings()).unwrap()
}
fn redeem(answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Result<Granted, NoToken> {
    let server = Server::start(answer);
    let approval = sign_in(&server).ask(&Device::New("laptop"), None).unwrap();
    approval.redeem(&Code::new(CODE).unwrap())
}
/// The value of a field in the address of the page.
fn field<'a>(approval: &'a Approval, name: &str) -> Option<&'a str> {
    let (_, query) = approval.page().split_once('?').unwrap();
    query.split('&').find_map(|f| f.strip_prefix(name)?.strip_prefix('='))
}

#[test]
fn a_pasted_code_and_the_secret_give_a_token() {
    let server = Server::start(give);
    let sign_in = sign_in(&server);
    let approval = sign_in.ask(&Device::New("Léa & co"), None).unwrap();
    assert!(approval.page().starts_with(&format!("{}/agora-auth?", server.origin())));
    assert_eq!(field(&approval, "label"), Some("L%C3%A9a%20%26%20co"));
    assert_eq!(field(&approval, "redirect_uri"), None);
    let granted = approval.redeem(&Code::new(&format!(" {CODE}\n")).unwrap()).unwrap();
    assert_eq!((granted.token.expose(), &granted.device), (TOKEN, &device()));
    assert_eq!(granted.account.as_str(), "account");
    assert_eq!(granted.organisation, "exemple");
    assert_eq!(granted.expires_at.as_deref(), Some("2027-03-01T00:00:00Z"));

    let seen = &server.seen()[0];
    assert_eq!((&seen.method[..], &seen.path[..]), ("POST", "/api/auth/agora/exchange"));
    assert_eq!(seen.header("authorization"), None);
    let body: serde_json::Value = serde_json::from_slice(&seen.body).unwrap();
    assert_eq!(body["code"], CODE);
    // The page showed the digest of the secret, and the secret itself nowhere.
    let verifier = body["code_verifier"].as_str().unwrap();
    assert!(verifier.len() == 43 && !approval.page().contains(verifier));
    let challenge = URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()));
    assert_eq!(field(&approval, "code_challenge"), Some(&challenge[..]));
    // Each request has its own.
    let other = sign_in.ask(&Device::New("laptop"), None).unwrap();
    assert_ne!(field(&other, "code_challenge"), Some(&challenge[..]));
}

/// What a browser gets for this address of the door.
fn visit(port: &str, target: &str) -> String {
    hear(knock(port, target))
}
fn knock(port: &str, target: &str) -> TcpStream {
    let mut tcp = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    // Another program left a cookie on this machine, with a letter that is not UTF-8.
    write!(tcp, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: name=L").unwrap();
    tcp.write_all(b"\xe9a\r\n\r\n").unwrap();
    tcp
}
fn hear(mut tcp: TcpStream) -> String {
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut answer = String::new();
    tcp.read_to_string(&mut answer).unwrap();
    answer
}
/// An approval with its door, and the port and the `state` that its page carries.
fn at_the_door(sign_in: &SignIn) -> (Door, String, String) {
    let door = Door::open().unwrap();
    let (port, state) = shown(sign_in, &door);
    (door, port, state)
}
fn shown(sign_in: &SignIn, door: &Door) -> (String, String) {
    let approval = sign_in.ask(&Device::Known(&device()), Some(door)).unwrap();
    assert_eq!(field(&approval, "device"), Some(device().as_str()));
    let port = field(&approval, "redirect_uri").unwrap();
    let port = port.strip_prefix("http%3A%2F%2F127%2E0%2E0%2E1%3A").unwrap();
    let port = port.strip_suffix("%2F").unwrap().to_owned();
    let state = field(&approval, "state").unwrap();
    (port, state.replace("%2D", "-").replace("%5F", "_"))
}

#[test]
fn the_browser_brings_the_code_to_the_door() {
    let server = Server::start(give);
    let (door, port, state) = at_the_door(&sign_in(&server));
    scope(|scope| {
        let waiting = scope.spawn(|| door.wait(soon(20), "Retournez à votre agent."));
        // A browser opens connections for later, asks for an icon, and anyone can knock.
        let idle = || TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        let _idle: Vec<_> = (0..70).map(|_| idle()).collect();
        for stranger in [
            "/favicon.ico".to_owned(),
            format!("/?code={CODE}"),
            format!("/?code={CODE}&state=guess"),
            "/?error=access_denied&state=".to_owned(),
        ] {
            assert!(visit(&port, &stranger).starts_with("HTTP/1.1 404"), "{stranger}");
        }
        let page = visit(&port, &format!("/?code={CODE}&state={state}"));
        assert!(page.starts_with("HTTP/1.1 200") && page.ends_with("Retournez à votre agent."));
        let code = waiting.join().unwrap().unwrap();
        // It is the code that the server gets.
        let approval = sign_in(&server).ask(&Device::New("laptop"), None).unwrap();
        approval.redeem(&code).unwrap();
        assert!(String::from_utf8_lossy(&server.seen()[0].body).contains(CODE));
    });
}

/// Everyone knocks before the door listens, so that their order is known. It keeps 64 of them.
#[test]
fn nobody_at_the_door_keeps_the_owner_out() {
    let server = Server::start(give);
    let sign_in = sign_in(&server);
    let anyone = |port: &str| TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    // Those who came first and left do not make the owner wait, and those who come later do not
    // push them out.
    for (before, after) in [(120, 0), (0, 70)] {
        let (door, port, state) = at_the_door(&sign_in);
        (0..before).for_each(|_| drop(anyone(&port)));
        let owner = knock(&port, &format!("/?code={CODE}&state={state}"));
        let _others: Vec<_> = (0..after).map(|_| anyone(&port)).collect();
        let start = Instant::now();
        door.wait(soon(5), "Done.").unwrap();
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        assert!(hear(owner).starts_with("HTTP/1.1 200"));
    }
    let (door, port, _) = at_the_door(&sign_in);
    scope(|scope| {
        scope.spawn(|| door.wait(soon(9), "Done."));
        let mut silent = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        let start = Instant::now();
        assert_eq!(silent.read(&mut [0]).unwrap_or(0), 0);
        assert!((4..8).contains(&start.elapsed().as_secs()), "{:?}", start.elapsed());
    });
}

/// The head of a browser may come in two parts, cut inside the empty line that ends it.
#[test]
fn a_head_cut_near_its_end_opens_the_door() {
    let server = Server::start(give);
    let sign_in = sign_in(&server);
    for left in 1..4 {
        let (door, port, state) = at_the_door(&sign_in);
        let head = format!("GET /?code={CODE}&state={state} HTTP/1.1\r\nHost: a\r\n\r\n");
        let (start, end) = head.split_at(head.len() - left);
        scope(|scope| {
            let waiting = scope.spawn(|| door.wait(soon(4), "ok"));
            let mut tcp = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
            tcp.write_all(start.as_bytes()).unwrap();
            // The door looks every 20 ms.
            sleep(Duration::from_millis(200));
            tcp.write_all(end.as_bytes()).unwrap();
            assert!(waiting.join().unwrap().is_ok(), "{left} bytes come later");
        });
    }
}

/// The page of a first request stays open in a tab, and the browser brings the cookies that
/// other programs left on this machine.
#[test]
fn only_the_last_page_opens_the_door() {
    let server = Server::start(give);
    let sign_in = sign_in(&server);
    let (door, port, old) = at_the_door(&sign_in);
    let (_, state) = shown(&sign_in, &door);
    assert_ne!(old, state);
    scope(|scope| {
        let waiting = scope.spawn(|| door.wait(soon(20), "ok"));
        let refuses = visit(&port, &format!("/?error=access_denied&state={old}"));
        assert!(refuses.starts_with("HTTP/1.1 404"));
        let cookies = format!(" HTTP/1.1\r\nCookie: {}", "a".repeat(40_000));
        let page = visit(&port, &format!("/?code={CODE}&state={state}{cookies}\r\nX:"));
        assert!(page.starts_with("HTTP/1.1 200"));
        waiting.join().unwrap().unwrap();
    });
}

#[test]
fn an_owner_may_refuse_or_never_answer() {
    let server = Server::start(give);
    let (door, port, state) = at_the_door(&sign_in(&server));
    scope(|scope| {
        let waiting = scope.spawn(|| door.wait(soon(20), "ok"));
        visit(&port, &format!("/?error=access_denied&state={state}"));
        assert_eq!(waiting.join().unwrap().unwrap_err(), NoToken::Denied);
    });
    let start = Instant::now();
    assert_eq!(door.wait(soon(1), "ok").unwrap_err(), NoToken::TooLate);
    assert!((1.0..2.0).contains(&start.elapsed().as_secs_f64()));
    assert_eq!(server.count(), 0);
}

#[test]
fn each_refusal_is_told_apart() {
    let refused = redeem(|_| reply(401, "", br#"{"error_code":"agora_code_refused","error":""}"#));
    assert_eq!(refused.unwrap_err(), NoToken::CodeRefused);
    let off = redeem(|_| reply(403, "", br#"{"error_code":"not_enabled","error":""}"#));
    assert_eq!(off.unwrap_err(), NoToken::NotEnabled);
    let slow = redeem(|_| reply(429, "Retry-After: 12\r\n", br#"{"error":"rate limit"}"#));
    assert!(matches!(slow, Err(NoToken::Failed(Failure::Paused(d))) if d.as_secs() == 11));
    let down = redeem(|_| reply(500, "", br#"{"error":"internal server error"}"#));
    assert!(matches!(down, Err(NoToken::Failed(Failure::Network(_)))));
    // The page of an intermediary, larger than any answer of iterion.
    let page = &[b' '; 20_000];
    let slow = redeem(|_| reply(429, "Retry-After: 12\r\n", page));
    assert!(matches!(slow, Err(NoToken::Failed(Failure::Paused(_)))));
    let down = redeem(|_| reply(502, "", page));
    assert!(matches!(down, Err(NoToken::Failed(Failure::Network(_)))));
    let absent = redeem(|_| reply(200, "", b"<html>the studio</html>"));
    assert!(matches!(absent, Err(NoToken::Failed(Failure::Foreign(_)))));
    let long = redeem(|_| reply(201, "", &[b' '; 20_000]));
    assert_eq!(long.unwrap_err(), NoToken::Failed(Failure::Foreign("it is too long")));
    // Something that cannot be a code is not sent.
    assert_eq!(Code::new("a code?").unwrap_err(), NoToken::CodeRefused);
}

#[test]
fn a_renewal_gives_the_same_device_and_a_true_token() {
    let other = DeviceId::try_from("cd".repeat(16)).unwrap();
    let server = Server::start(give);
    let code = Code::new(CODE).unwrap();
    let approval = sign_in(&server).ask(&Device::Known(&other), None).unwrap();
    let error = approval.redeem(&code).unwrap_err();
    assert!(matches!(error, NoToken::Failed(Failure::Foreign(_))));
    sign_in(&server).ask(&Device::Known(&device()), None).unwrap().redeem(&code).unwrap();
    let kind = redeem(|_| {
        let pat = String::from_utf8(granted()).unwrap().replace("iag_", "pat_");
        reply(201, "", pat.as_bytes())
    });
    assert!(matches!(kind, Err(NoToken::Failed(Failure::Foreign(_)))));
}

#[test]
fn a_device_has_a_name() {
    let server = Server::start(give);
    for label in ["", "  ", "a\nb", &"é".repeat(81)] {
        assert!(sign_in(&server).ask(&Device::New(label), None).is_err(), "{label:?}");
    }
    sign_in(&server).ask(&Device::New(&"é".repeat(80)), None).unwrap();
}
