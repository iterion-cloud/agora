//! Every test talks to a page that is served, through a TCP connection.
use super::*;
use std::{
    collections::HashSet,
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    sync::{
        Arc, Barrier, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
        mpsc,
    },
    thread,
    time::SystemTime,
};
use tempfile::TempDir;

const RIGHT: &[u8] = "la bonne phrase".as_bytes();
/// More than any wait of a test that passes.
const ENOUGH: Duration = Duration::from_secs(8);
const HOUR: u64 = 3600;

/// A vault and a program for the tests, and what they saw.
#[derive(Default)]
struct Fake {
    judged: AtomicUsize,
    acts: Mutex<Vec<(String, Vec<u8>)>>,
    waiting: AtomicUsize,
    news: Mutex<Option<(u64, Vec<u8>)>>,
    came: Condvar,
    /// It answers at once that nothing came.
    hasty: AtomicBool,
    /// It gives news again, under the mark that the page has.
    stale: AtomicBool,
    /// A request `hold` may end.
    free: AtomicBool,
}
impl Vault for Fake {
    fn opens(&self, passphrase: &[u8]) -> Result<bool, String> {
        self.judged.fetch_add(1, SeqCst);
        // A real vault takes longer than that.
        sleep(Duration::from_millis(10));
        if passphrase == b"broken" {
            Err("the disk is gone".into())
        } else {
            Ok(passphrase == RIGHT)
        }
    }
}
impl Program for Fake {
    fn act(&self, name: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.acts.lock().unwrap().push((name.into(), bytes.into()));
        match name {
            "fail" => Err("it cannot be done".into()),
            "panic" => panic!("a program that breaks"),
            "large" => Ok(vec![7; 64 << 20]),
            "hold" => {
                until("it may end", || self.free.load(SeqCst));
                Ok(b"held".into())
            }
            _ => Ok([b"done: ", bytes].concat()),
        }
    }
    fn news(&self, after: u64, until: Instant) -> Result<Option<(u64, Vec<u8>)>, String> {
        self.waiting.fetch_add(1, SeqCst);
        let news = self.news.lock().unwrap();
        let hasty = self.hasty.load(SeqCst);
        let left =
            if hasty { Duration::ZERO } else { until.saturating_duration_since(Instant::now()) };
        let old = |n: &mut Option<(u64, _)>| n.as_ref().is_none_or(|(mark, _)| *mark <= after);
        let (news, _) = self.came.wait_timeout_while(news, left, old).unwrap();
        let news = news.clone().filter(|(mark, _)| *mark > after);
        Ok(news.or_else(|| self.stale.load(SeqCst).then(|| (after, b"again".to_vec()))))
    }
}

fn directory() -> TempDir {
    let closed = fs::Permissions::from_mode(0o700);
    tempfile::Builder::new().permissions(closed).tempdir().unwrap()
}

/// A page that is served until the tests end.
struct Desk {
    port: u16,
    fake: Arc<Fake>,
    /// Seconds added to the steady clock, and to the other one.
    steady: Arc<AtomicU64>,
    wall: Arc<AtomicU64>,
    root: TempDir,
    /// Another hand on the port that it listens on.
    door: Option<TcpListener>,
}
fn desk() -> Desk {
    desk_with(LIMITS, |_| {})
}
fn desk_with(limits: Limits, change: impl FnOnce(&mut Page)) -> Desk {
    let root = directory();
    let mut page = Page::open(root.path(), |_| panic!("nobody serves it")).unwrap().unwrap();
    change(&mut page);
    let (fake, steady, wall) = <(Arc<Fake>, Arc<AtomicU64>, Arc<AtomicU64>)>::default();
    let clock: Clock = Box::new({
        let (steady, wall) = (steady.clone(), wall.clone());
        move || Moment {
            steady: Instant::now() + Duration::from_secs(steady.load(SeqCst)),
            wall: SystemTime::now() + Duration::from_secs(wall.load(SeqCst)),
        }
    });
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let door = listener.try_clone().ok();
    let (say, said) = mpsc::channel();
    let program = fake.clone();
    thread::spawn(move || {
        page.serve_with(listener, limits, clock, &*program, &*program, |address| {
            say.send(address.to_owned()).unwrap();
            Ok(())
        })
    });
    let address = said.recv_timeout(ENOUGH).unwrap();
    let port = address.strip_prefix("http://127.0.0.1:").unwrap().strip_suffix('/').unwrap();
    Desk { port: port.parse().unwrap(), fake, steady, wall, root, door }
}

#[derive(Debug)]
struct Heard {
    status: u16,
    head: String,
    body: Vec<u8>,
}
impl Heard {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(": "))
    }
    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
    /// What a refusal says.
    fn refusal(&self) -> (u16, &str) {
        (self.status, self.text())
    }
}
/// What the server says until it closes. Nothing when it closes without a word.
fn hear(mut stream: &TcpStream) -> Option<Heard> {
    stream.set_read_timeout(Some(ENOUGH)).unwrap();
    let mut bytes = vec![];
    let end = stream.read_to_end(&mut bytes);
    let still = |e: &io::Error| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
    assert!(!end.as_ref().is_err_and(still), "the server keeps the connection");
    let at = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    let body = bytes.split_off(at + 4);
    let head = String::from_utf8(bytes).unwrap();
    Some(Heard { status: head.split(' ').nth(1).unwrap().parse().unwrap(), head, body })
}

impl Desk {
    fn connect(&self) -> TcpStream {
        TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap()
    }
    fn send(&self, bytes: &[u8]) -> TcpStream {
        let mut stream = self.connect();
        stream.write_all(bytes).unwrap();
        stream
    }
    fn say(&self, bytes: &[u8]) -> Heard {
        hear(&self.send(bytes)).expect("an answer")
    }
    /// The headers of our page for a call, without its length. A test replaces one of them.
    fn call(&self, route: &str, token: Option<&str>, more: &str) -> String {
        let port = self.port;
        let token = token.map(|t| format!("Agora-Session: {t}\r\n")).unwrap_or_default();
        format!(
            "POST {route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Origin: http://127.0.0.1:{port}\r\nSec-Fetch-Site: same-origin\r\n\
             Content-Type: application/octet-stream\r\n{token}{more}"
        )
    }
    fn request(&self, name: &str, token: Option<&str>, body: &[u8]) -> Vec<u8> {
        let more = format!("Agora-Do: {name}\r\nContent-Length: {}\r\n\r\n", body.len());
        [self.call("/api/do", token, &more).as_bytes(), body].concat()
    }
    fn act(&self, name: &str, token: Option<&str>, body: &[u8]) -> Heard {
        self.say(&self.request(name, token, body))
    }
    fn news(&self, token: Option<&str>, mark: u64) -> Vec<u8> {
        let more = format!("Agora-Mark: {mark}\r\nContent-Length: 0\r\n\r\n");
        self.call("/api/news", token, &more).into()
    }
    fn unlock(&self) -> String {
        let heard = self.act("unlock", None, RIGHT);
        assert_eq!(heard.status, 200, "{heard:?}");
        heard.text().to_owned()
    }
    /// Whether this token still opens something.
    fn holds(&self, token: &str) -> bool {
        let heard = self.act("look", Some(token), b"");
        match heard.refusal() {
            (200, _) => true,
            (401, "no open session") => false,
            _ => panic!("{heard:?}"),
        }
    }
    fn wrong(&self) -> Heard {
        self.act("unlock", None, b"another one")
    }
    fn judged(&self) -> usize {
        self.fake.judged.load(SeqCst)
    }
}
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + ENOUGH;
    while !done() {
        assert!(Instant::now() < end, "{what}");
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_page_is_served_under_a_strict_policy() {
    let desk = desk();
    for (target, kind, part) in [
        ("/", "text/html; charset=utf-8", "<!doctype html>"),
        ("/page.css", "text/css; charset=utf-8", ":root"),
        ("/page.js", "text/javascript; charset=utf-8", "\"use strict\""),
        ("/texts.js", "text/javascript; charset=utf-8", "\"use strict\""),
        ("/screens.js", "text/javascript; charset=utf-8", "\"use strict\""),
    ] {
        let port = desk.port;
        let heard =
            desk.say(format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes());
        assert_eq!((heard.status, heard.header("Content-Type")), (200, Some(kind)));
        assert!(heard.text().starts_with(part));
        assert_eq!(heard.header("Content-Length"), Some(&*heard.body.len().to_string()));
        assert_eq!(
            heard.header("Content-Security-Policy"),
            Some(
                "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                 base-uri 'none'; form-action 'none'; frame-ancestors 'none'; \
                 require-trusted-types-for 'script'; trusted-types 'none'"
            )
        );
        for (name, value) in [
            ("Cache-Control", "no-store"),
            ("Cross-Origin-Opener-Policy", "same-origin"),
            ("Cross-Origin-Resource-Policy", "same-origin"),
            ("Referrer-Policy", "no-referrer"),
            ("X-Content-Type-Options", "nosniff"),
        ] {
            assert_eq!(heard.header(name), Some(value));
        }
    }
}

#[test]
fn no_answer_opens_the_page_to_others_or_sets_a_cookie() {
    let desk = desk();
    let token = desk.unlock();
    let ask = desk.call("/api/do", None, "Access-Control-Request-Method: POST\r\n\r\n");
    let preflight = desk.say(ask.replacen("POST", "OPTIONS", 1).as_bytes());
    assert_eq!(preflight.refusal(), (405, "another method"));
    for heard in [preflight, desk.act("look", Some(&token), b""), desk.act("unlock", None, RIGHT)] {
        let head = heard.head.to_lowercase();
        assert!(!head.contains("access-control") && !head.contains("set-cookie"), "{head}");
    }
}

#[test]
fn another_host_is_refused() {
    let desk = desk();
    let port = desk.port;
    let right = format!("Host: 127.0.0.1:{port}\r\n");
    let call = String::from_utf8(desk.request("unlock", None, RIGHT)).unwrap();
    let page = format!("GET / HTTP/1.1\r\n{right}\r\n");
    for host in [
        String::new(),
        format!("Host: localhost:{port}\r\n"),
        format!("Host: rebound.example:{port}\r\n"),
        "Host: 127.0.0.1\r\n".into(),
        format!("Host: 127.0.0.1:{port}0\r\n"),
    ] {
        for request in [&call, &page] {
            let heard = desk.say(request.replacen(&right, &host, 1).as_bytes());
            assert_eq!(heard.refusal(), (403, "another host"), "{host}");
        }
    }
    let twice = call.replacen(&right, &format!("{right}Host: rebound.example\r\n"), 1);
    assert_eq!(desk.say(twice.as_bytes()).refusal(), (400, "a header comes twice"));
    assert_eq!(desk.judged(), 0);
}

#[test]
fn another_origin_is_refused() {
    let desk = desk();
    let port = desk.port;
    let right = format!("Origin: http://127.0.0.1:{port}\r\n");
    let call = String::from_utf8(desk.request("unlock", None, RIGHT)).unwrap();
    for origin in [
        String::new(),
        "Origin: null\r\n".into(),
        "Origin: https://site.example\r\n".into(),
        format!("Origin: https://127.0.0.1:{port}\r\n"),
        format!("Origin: http://localhost:{port}\r\n"),
        format!("Origin: http://127.0.0.1:{port}0\r\n"),
    ] {
        let heard = desk.say(call.replacen(&right, &origin, 1).as_bytes());
        assert_eq!(heard.refusal(), (403, "another origin"), "{origin}");
    }
    let page =
        format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://site.example\r\n\r\n");
    // A page of another site can open a WebSocket without asking first.
    let socket =
        page.replacen("\r\n\r\n", "\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n", 1);
    for request in [page, socket] {
        assert_eq!(desk.say(request.as_bytes()).refusal(), (403, "another origin"));
    }
    assert_eq!(desk.judged(), 0);
}

#[test]
fn another_site_is_refused_when_the_browser_names_it() {
    let desk = desk();
    let port = desk.port;
    let call = String::from_utf8(desk.request("unlock", None, RIGHT)).unwrap();
    let from = |site: &str| {
        let site = format!("Sec-Fetch-Site: {site}\r\n");
        let page = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{site}\r\n");
        let call = call.replacen("Sec-Fetch-Site: same-origin\r\n", &site, 1);
        [desk.say(page.as_bytes()), desk.say(call.as_bytes())].map(|h| h.status)
    };
    assert_eq!(from("cross-site"), [403, 403]);
    assert_eq!(from("same-site"), [403, 403]);
    // The person types the address, or the terminal opens it.
    assert_eq!(from("none"), [200, 403]);
    assert_eq!(from("same-origin"), [200, 200]);
    // An older browser says nothing.
    let silent = call.replacen("Sec-Fetch-Site: same-origin\r\n", "", 1);
    assert_eq!(desk.say(silent.as_bytes()).status, 200);
}

#[test]
fn the_shape_of_a_request_is_exact() {
    let desk = desk();
    let token = desk.unlock();
    let call = String::from_utf8(desk.request("look", Some(&token), b"body")).unwrap();
    assert_eq!(desk.say(call.as_bytes()).refusal(), (200, "done: body"));
    let kind = "Content-Type: application/octet-stream\r\n";
    let length = "Content-Length: 4\r\n";
    let (kinds, lengths) = ((415, "another type"), (411, "the body has no length"));
    let methods = (405, "another method");
    let whole = format!("http://127.0.0.1:{}/api/do", desk.port);
    let session = format!("Agora-Session: {token}\r\n");
    for (from, to, expected) in [
        ("POST /api/do", "GET /api/do", methods),
        ("POST /api/do", "PUT /api/do", methods),
        ("POST /api/do", "POST /", methods),
        ("/api/do", "/api/do/", (404, "nothing here")),
        ("/api/do", "/api/do?", (404, "nothing here")),
        ("/api/do", "/../page.js", (404, "nothing here")),
        ("/api/do", &whole, (404, "nothing here")),
        (&session, &session.repeat(2), (400, "a header comes twice")),
        (kind, "", kinds),
        (kind, "Content-Type: text/plain\r\n", kinds),
        (kind, "Content-Type: application/octet-stream; a=b\r\n", kinds),
        (length, "", lengths),
        (length, "Content-Length: +4\r\n", lengths),
        (length, "Content-Length: \r\n", lengths),
        (length, "Transfer-Encoding: chunked\r\nContent-Length: 4\r\n", lengths),
        (length, "Content-Length: 4\r\nContent-Length: 4\r\n", (400, "a header comes twice")),
        (length, "Content-Length: 3\r\n", (400, "something follows the body")),
        (" HTTP/1.1", "", (400, "this is not a request")),
    ] {
        let heard = desk.say(call.replacen(from, to, 1).as_bytes());
        assert_eq!(heard.refusal(), expected, "{to}");
    }
    // A second request behind the first is not a request.
    let two = [desk.request("look", Some(&token), b""), call.into()].concat();
    assert_eq!(desk.say(&two).refusal(), (400, "something follows the body"));
    assert_eq!(desk.fake.acts.lock().unwrap().len(), 1);
}

#[test]
fn a_request_is_bounded_in_size() {
    let desk = desk();
    let token = desk.unlock();
    let whole = vec![1; http::BODY];
    let heard = desk.act("keep", Some(&token), &whole);
    assert_eq!((heard.status, heard.body.len()), (200, http::BODY + 6));
    let heard = desk.act("keep", Some(&token), &[&whole[..], b"1"].concat());
    assert_eq!(heard.refusal(), (413, "the body is too large"));
    // One that no buffer holds: a browser hears the refusal once the whole request has left.
    let mut stream = desk.connect();
    let sent = stream.write_all(&desk.request("keep", Some(&token), &vec![1; 32 << 20]));
    assert!(sent.is_ok(), "the server hangs up on a request: {sent:?}");
    assert_eq!(hear(&stream).unwrap().refusal(), (413, "the body is too large"));
    let more = "Agora-Do: keep\r\nContent-Length: 99999999999999999999999\r\n\r\n";
    let heard = desk.say(desk.call("/api/do", Some(&token), more).as_bytes());
    assert_eq!(heard.status, 411);

    let filled = |size: usize| {
        let head = desk.call("/api/do", Some(&token), "Agora-Do: keep\r\nContent-Length: 0\r\nX: ");
        let filler = "x".repeat(size - head.len() - 4);
        desk.say(format!("{head}{filler}\r\n\r\n").as_bytes())
    };
    assert_eq!(filled(http::HEAD).status, 200);
    assert_eq!(filled(http::HEAD + 1).refusal(), (431, "the head is too large"));

    // `call` writes five headers, and these two follow.
    let many = |count: usize| {
        let more = "X: x\r\n".repeat(count - 7);
        let more = format!("Agora-Do: keep\r\nContent-Length: 0\r\n{more}\r\n");
        desk.say(desk.call("/api/do", Some(&token), &more).as_bytes())
    };
    assert_eq!(many(http::HEADERS).status, 200);
    assert_eq!(many(http::HEADERS + 1).refusal(), (400, "this is not a request"));
}

#[test]
fn a_head_has_room_for_the_cookies_of_other_programs() {
    let desk = desk();
    let cookies = "a=0123456789abc; ".repeat(12_000);
    let page =
        format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: {cookies}\r\n\r\n", desk.port);
    assert_eq!(desk.say(page.as_bytes()).status, 200);
}

#[test]
fn nothing_answers_without_the_token_of_the_open_session() {
    let desk = desk();
    let closed = (401, "no open session");
    // Before any session.
    assert_eq!(desk.act("look", None, b"").refusal(), closed);
    assert_eq!(desk.act("look", Some(""), b"").refusal(), closed);
    let token = desk.unlock();
    assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(desk.holds(&token));
    let last = if token.ends_with('0') { "1" } else { "0" };
    let almost = format!("{}{last}", &token[..63]);
    for token in [None, Some(""), Some(&token[..63]), Some(&*almost)] {
        assert_eq!(desk.act("look", token, b"").refusal(), closed);
        assert_eq!(desk.act("close", token, b"").refusal(), closed);
        assert_eq!(desk.say(&desk.news(token, 0)).refusal(), closed);
    }
    assert_eq!(desk.fake.acts.lock().unwrap().len(), 1);
    assert_eq!(desk.fake.waiting.load(SeqCst), 0);
    assert!(desk.holds(&token));
}

#[test]
fn a_token_does_not_come_twice() {
    let desk = desk();
    let tokens: HashSet<_> = (0..8).map(|_| desk.unlock()).collect();
    assert_eq!(tokens.len(), 8);
}

#[test]
fn a_closed_session_is_over() {
    let desk = desk();
    let token = desk.unlock();
    assert_eq!(desk.act("close", Some(&token), b"").status, 200);
    assert!(!desk.holds(&token));
    let next = desk.unlock();
    assert!(!desk.holds(&token));
    assert!(desk.holds(&next));
}

#[test]
fn a_request_that_ends_after_its_session_does_nothing() {
    let desk = desk();
    let token = desk.unlock();
    let request = desk.request("write", Some(&token), b"body");
    let mut slow = desk.send(&request[..request.len() - 1]);
    // The server has the head by then: it answers others meanwhile.
    for _ in 0..5 {
        assert!(desk.holds(&token));
    }
    desk.act("close", Some(&token), b"");
    slow.write_all(b"y").unwrap();
    assert_eq!(hear(&slow).unwrap().refusal(), (401, "no open session"));
    assert!(desk.fake.acts.lock().unwrap().iter().all(|(name, _)| name == "look"));
}

#[test]
fn a_new_session_ends_the_one_before() {
    let desk = desk();
    let (first, second) = (desk.unlock(), desk.unlock());
    assert_eq!(desk.act("close", Some(&first), b"").refusal(), (401, "no open session"));
    assert!(!desk.holds(&first));
    assert!(desk.holds(&second));
}

#[test]
fn a_session_ends_after_twelve_hours_without_a_gesture() {
    let desk = desk();
    for clock in [&desk.steady, &desk.wall] {
        let token = desk.unlock();
        // A gesture starts the twelve hours again.
        for _ in 0..2 {
            clock.fetch_add(12 * HOUR - 60, SeqCst);
            assert!(desk.holds(&token));
        }
        clock.fetch_add(12 * HOUR, SeqCst);
        assert!(!desk.holds(&token));
        // It does not come back with the clock.
        clock.fetch_sub(12 * HOUR, SeqCst);
        assert!(!desk.holds(&token));
    }
}

#[test]
fn news_are_not_a_gesture() {
    let desk = desk();
    *desk.fake.news.lock().unwrap() = Some((1, vec![]));
    let token = desk.unlock();
    desk.steady.fetch_add(11 * HOUR, SeqCst);
    assert_eq!(desk.say(&desk.news(Some(&token), 0)).status, 200);
    desk.steady.fetch_add(HOUR, SeqCst);
    assert!(!desk.holds(&token));
}

#[test]
fn five_wrong_passphrases_cost_a_wait_that_doubles() {
    let desk = desk();
    for _ in 0..4 {
        let heard = desk.wrong();
        assert_eq!(heard.refusal(), (422, "wrong passphrase"));
        assert_eq!(heard.header("Retry-After"), None);
    }
    for (round, wait) in [60, 120, 240, 480, 900, 900].into_iter().enumerate() {
        let heard = desk.wrong();
        assert_eq!(heard.refusal(), (422, "wrong passphrase"));
        assert_eq!(heard.header("Retry-After"), Some(&*wait.to_string()));
        // The sixth is not judged, even right.
        desk.steady.fetch_add(wait - 30, SeqCst);
        let heard = desk.act("unlock", None, RIGHT);
        assert_eq!(heard.refusal(), (429, "wait"));
        let left: u64 = heard.header("Retry-After").unwrap().parse().unwrap();
        assert!((20..=30).contains(&left), "{left}");
        assert_eq!(desk.judged(), 5 + round);
        desk.steady.fetch_add(30, SeqCst);
    }
    // The right one starts the count again.
    desk.unlock();
    for _ in 0..4 {
        assert_eq!(desk.wrong().header("Retry-After"), None);
    }
    assert_eq!(desk.wrong().header("Retry-After"), Some("60"));
}

#[test]
fn a_wait_leaves_the_open_session_alone() {
    let desk = desk();
    let token = desk.unlock();
    for _ in 0..5 {
        desk.wrong();
    }
    assert_eq!(desk.wrong().status, 429);
    assert!(desk.holds(&token));
}

#[test]
fn wrong_passphrases_sent_together_count_one_by_one() {
    let desk = desk();
    let start = Barrier::new(16);
    let heard: Vec<u16> = thread::scope(|scope| {
        let tries: Vec<_> = (0..16)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    desk.wrong().status
                })
            })
            .collect();
        tries.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(heard.iter().filter(|s| **s == 422).count(), 5);
    assert_eq!(desk.judged(), 5);
}

#[test]
fn a_vault_that_fails_says_why_and_counts_for_nothing() {
    let desk = desk();
    for _ in 0..6 {
        let heard = desk.act("unlock", None, b"broken");
        assert_eq!(heard.refusal(), (500, "the disk is gone"));
    }
    desk.unlock();
}

#[test]
fn the_program_gets_the_name_and_the_bytes() {
    let desk = desk();
    let token = Some(desk.unlock());
    let token = token.as_deref();
    let bytes: Vec<u8> = (0..=255).collect();
    assert_eq!(desk.act("write", token, &bytes).body, [b"done: ", &bytes[..]].concat());
    assert_eq!(*desk.fake.acts.lock().unwrap(), [("write".to_owned(), bytes)]);
    assert_eq!(desk.act("fail", token, b"").refusal(), (500, "it cannot be done"));
    // A panic ends its own answer.
    assert!(hear(&desk.send(&desk.request("panic", token, b""))).is_none());
    assert!(desk.holds(token.unwrap()));
}

#[test]
fn news_arrive_when_they_come() {
    let limits = Limits { news: Duration::from_millis(200), ..LIMITS };
    let desk = desk_with(limits, |_| {});
    let token = desk.unlock();
    // Nothing came: the page keeps its mark.
    let heard = desk.say(&desk.news(Some(&token), 3));
    assert_eq!((heard.status, heard.header("Agora-Mark"), heard.text()), (200, Some("3"), ""));
    *desk.fake.news.lock().unwrap() = Some((4, b"hello".to_vec()));
    let heard = desk.say(&desk.news(Some(&token), 3));
    assert_eq!((heard.header("Agora-Mark"), heard.text()), (Some("4"), "hello"));
    let none = String::from_utf8(desk.news(Some(&token), 3)).unwrap();
    let heard = desk.say(none.replacen("Agora-Mark: 3\r\n", "", 1).as_bytes());
    assert_eq!(heard.refusal(), (400, "no mark"));
    // A page that is not linked yet does not wait.
    let desk = desk_with(Limits { news: 2 * ENOUGH, ..LIMITS }, |_| {});
    let now = desk.call("/api/news", Some(&desk.unlock()), "Agora-Wait: no\r\nAgora-Mark: 3\r\n");
    let heard = desk.say(format!("{now}Content-Length: 0\r\n\r\n").as_bytes());
    assert_eq!((heard.status, heard.header("Agora-Mark")), (200, Some("3")));
}

#[test]
fn news_do_not_reach_a_session_that_closed_meanwhile() {
    let desk = desk();
    let token = desk.unlock();
    let waiting = desk.send(&desk.news(Some(&token), 0));
    until("the page waits", || desk.fake.waiting.load(SeqCst) > 0);
    desk.act("close", Some(&token), b"");
    *desk.fake.news.lock().unwrap() = Some((1, b"for the session".to_vec()));
    desk.fake.came.notify_all();
    assert_eq!(hear(&waiting).unwrap().refusal(), (401, "no open session"));
}

#[test]
fn a_wait_ends_with_its_session() {
    let desk = desk();
    let token = desk.unlock();
    let waiting = desk.send(&desk.news(Some(&token), 0));
    until("the page waits", || desk.fake.waiting.load(SeqCst) > 0);
    desk.act("close", Some(&token), b"");
    // Long before any news.
    assert_eq!(hear(&waiting).unwrap().refusal(), (401, "no open session"));
}

#[test]
fn a_browser_that_leaves_gives_its_place_back() {
    let desk = desk_with(Limits { places: 1, ..LIMITS }, |_| {});
    let token = desk.unlock();
    let mut waiting = None;
    until("the page waits", || {
        waiting = Some(desk.send(&desk.news(Some(&token), 0)));
        sleep(Duration::from_millis(20));
        desk.fake.waiting.load(SeqCst) > 0
    });
    drop(waiting);
    until("its place is free", || {
        let heard = hear(&desk.send(&desk.request("look", Some(&token), b"")));
        heard.is_some_and(|h| h.status == 200)
    });
}

#[test]
fn a_program_that_does_not_wait_is_asked_twice_a_second() {
    for stale in [false, true] {
        let desk = desk();
        desk.fake.hasty.store(true, SeqCst);
        desk.fake.stale.store(stale, SeqCst);
        let token = desk.unlock();
        let start = Instant::now();
        let waiting = desk.send(&desk.news(Some(&token), 3));
        until("it is asked again", || desk.fake.waiting.load(SeqCst) >= 3);
        assert!(start.elapsed() >= Duration::from_millis(900), "{:?}", start.elapsed());
        *desk.fake.news.lock().unwrap() = Some((4, b"at last".to_vec()));
        assert_eq!(hear(&waiting).unwrap().refusal(), (200, "at last"));
    }
}

#[test]
fn a_page_that_ends_lets_go_of_its_port() {
    let mut desk = desk_with(Limits { rest: Duration::from_millis(1), ..LIMITS }, |_| {});
    let token = desk.unlock();
    let waiting = desk.send(&desk.news(Some(&token), 0));
    until("the page waits", || desk.fake.waiting.load(SeqCst) > 0);
    let held = desk.send(&desk.request("hold", Some(&token), b""));
    until("the program works", || !desk.fake.acts.lock().unwrap().is_empty());
    // From now on, the port gives a failure when nobody comes. This one ends the wait before.
    desk.door.take().unwrap().set_nonblocking(true).unwrap();
    let last = desk.connect();
    // The wait for news ends, long before its time, and the port is closed by then.
    assert_eq!(hear(&waiting).unwrap().status, 200);
    let refused = TcpStream::connect((Ipv4Addr::LOCALHOST, desk.port)).map(|_| ());
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::ConnectionRefused);
    let (second, opened) = launch(desk.root.path());
    assert!(matches!(second, Err(Error::Starting)), "{second:?}");
    assert_eq!(opened, None);
    // What the program has started goes to its end.
    desk.fake.free.store(true, SeqCst);
    assert_eq!(hear(&held).unwrap().refusal(), (200, "held"));
    drop(last);
}

#[test]
fn slow_and_silent_visitors_do_not_hold_the_others() {
    let desk = desk();
    let token = desk.unlock();
    let request = desk.request("look", Some(&token), b"body");
    let silent: Vec<_> = (0..10).map(|_| desk.connect()).collect();
    let slow: Vec<_> = (0..10).map(|_| desk.send(&request[..request.len() - 1])).collect();
    let start = Instant::now();
    assert!(desk.holds(&token));
    assert!(start.elapsed() < LIMITS.patience / 2, "{:?}", start.elapsed());
    drop((silent, slow));
}

#[test]
fn a_request_is_bounded_in_time() {
    let desk = desk_with(Limits { patience: Duration::from_millis(300), ..LIMITS }, |_| {});
    let token = desk.unlock();
    // One that says nothing hears nothing.
    assert!(hear(&desk.connect()).is_none());
    let request = desk.request("look", Some(&token), &[1; 9999]);
    // In the middle of the head, then of the body.
    for part in [50, request.len() - 9990] {
        let heard = hear(&desk.send(&request[..part])).unwrap();
        assert_eq!(heard.refusal(), (408, "too slow"));
        // Sending a byte now and then gives no more time.
        let mut stream = desk.send(&request[..part]);
        let sent = request[part..]
            .iter()
            .take(400)
            .take_while(|byte| {
                sleep(Duration::from_millis(5));
                stream.write_all(&[**byte]).is_ok()
            })
            .count();
        assert!(sent < 400, "it still listens after {sent} bytes");
    }
}

#[test]
fn a_page_that_does_not_read_its_answer_gives_its_place_back() {
    let limits = Limits { places: 1, patience: Duration::from_millis(300), ..LIMITS };
    let desk = desk_with(limits, |_| {});
    let mut token = String::new();
    until("a place", || {
        let heard = hear(&desk.send(&desk.request("unlock", None, RIGHT)));
        heard.filter(|h| h.status == 200).inspect(|h| token = h.text().into()).is_some()
    });
    // It reads that the answer starts, and nothing more.
    let mut deaf = desk.connect();
    until("a large answer", || {
        deaf = desk.connect();
        let mut start = [0; 12];
        _ = deaf.write_all(&desk.request("large", Some(&token), b""));
        deaf.set_read_timeout(Some(ENOUGH)).unwrap();
        deaf.read_exact(&mut start).is_ok() && start == *b"HTTP/1.1 200"
    });
    until("its place is free", || {
        let heard = hear(&desk.send(&desk.request("look", Some(&token), b"")));
        heard.is_some_and(|h| h.status == 200)
    });
    drop(deaf);
}

#[test]
fn connections_are_bounded() {
    let desk = desk();
    let token = desk.unlock();
    // The place of an answer is free a moment after the answer.
    let mut silent = vec![];
    let refused = |stream: &TcpStream| {
        stream.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        !stream.peek(&mut [0]).is_err_and(|e| e.kind() == ErrorKind::WouldBlock)
    };
    until("every place is taken", || {
        let stream = desk.connect();
        if refused(&stream) {
            assert_eq!(hear(&stream).unwrap().refusal(), (503, "too many connections"));
            return true;
        }
        silent.push(stream);
        silent.len() > LIMITS.places
    });
    assert!((LIMITS.places - 1..=LIMITS.places).contains(&silent.len()), "{}", silent.len());
    silent.clear();
    until("a place is free", || {
        let heard = hear(&desk.send(&desk.request("look", Some(&token), b"")));
        heard.is_some_and(|h| h.status == 200)
    });
}

#[test]
#[cfg(target_os = "linux")]
fn another_account_hears_nothing_and_tries_no_passphrase() {
    // To the page, the account of this test is then another one.
    let desk = desk_with(LIMITS, |page| page.owner += 1);
    for _ in 0..6 {
        assert!(hear(&desk.send(&desk.request("unlock", None, b"another one"))).is_none());
    }
    assert_eq!(desk.judged(), 0);
}

/// A line of the table of the kernel, for a socket of this machine.
#[cfg(target_os = "linux")]
fn line(from: u16, to: u16, state: &str, account: u32) -> String {
    let here = u32::from_ne_bytes([127, 0, 0, 1]);
    format!(
        "   0: {here:08X}:{from:04X} {here:08X}:{to:04X} {state} 00000000:00000000 00:00000000 \
         00000000 {account} 0 1\n"
    )
}

#[test]
#[cfg(target_os = "linux")]
fn only_a_connected_socket_tells_its_account() {
    let peer = (Ipv4Addr::LOCALHOST, 5000).into();
    let read = |table: &str| peer::account(table.as_bytes(), peer, 80).unwrap();
    // The other end, another port here and there, and one that tries to connect from the same port.
    let others = ["header\n".into(), line(80, 5000, "01", 1), line(5001, 80, "01", 2)].concat();
    let others = others + &line(5000, 81, "01", 6);
    let trying = line(5000, 80, "02", 3);
    assert_eq!(read(&format!("{others}{trying}")), None);
    assert_eq!(read(&format!("{others}{trying}{}", line(5000, 80, "01", 4))), Some(4));
    let long = line(5000, 80, "01", 5).replace(": ", ": 0000000000000000FFFF0000");
    assert_eq!(read(&long), Some(5));
    // Two IPv6 addresses that end like ours.
    let start = format!(": {:08X}{:016X}", u32::from_ne_bytes([0x20, 1, 0xd, 0xb8]), 0);
    assert_eq!(read(&line(5000, 80, "01", 7).replace(": ", &start)), None);
}

#[test]
#[cfg(target_os = "linux")]
fn a_reset_connection_does_not_pass_for_the_next_one_of_its_port() {
    use nix::sys::socket::{
        AddressFamily, SockFlag, SockType, SockaddrIn, bind, connect, setsockopt, socket, sockopt,
    };
    use std::os::fd::AsRawFd;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let here = listener.local_addr().unwrap();
    let from = |port: u16| {
        let kind = SockType::Stream;
        let socket = socket(AddressFamily::Inet, kind, SockFlag::empty(), None).unwrap();
        setsockopt(&socket, sockopt::ReuseAddr, &true).unwrap();
        // Closing it resets the connection.
        let now = nix::libc::linger { l_onoff: 1, l_linger: 0 };
        setsockopt(&socket, sockopt::Linger, &now).unwrap();
        bind(socket.as_raw_fd(), &SockaddrIn::new(127, 0, 0, 1, port)).unwrap();
        connect(socket.as_raw_fd(), &SockaddrIn::new(127, 0, 0, 1, here.port())).unwrap();
        TcpStream::from(socket)
    };
    let first = from(0);
    let port = first.local_addr().unwrap().port();
    drop(first);
    let second = from(port);
    let owner = fs::metadata("/proc/self").unwrap().uid();
    let ours = || {
        let (stream, peer) = listener.accept().unwrap();
        assert_eq!(peer.port(), port);
        peer::is_ours(&stream, peer, here.port(), owner).unwrap()
    };
    assert!(!ours(), "the first one is gone");
    assert!(ours(), "the second one is there");
    drop(second);
}

#[test]
fn a_failure_that_passes_does_not_end_the_page() {
    let limits = Limits { rest: Duration::from_millis(1), ..LIMITS };
    let clock: Clock = Box::new(Moment::now);
    let fake = Fake::default();
    let server = Server::new(limits, clock, 0, 0, &fake, &fake);
    // A connection, or a failure when there is none.
    let run = |mut comes: Vec<bool>| {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let mut visitors = vec![];
        comes.reverse();
        let error = server.run(|| match comes.pop() {
            Some(true) => {
                visitors.push(TcpStream::connect(address).unwrap());
                visitors.last().unwrap().shutdown(std::net::Shutdown::Write).unwrap();
                listener.accept().map(|(stream, _)| Some(stream))
            }
            Some(false) => Err(io::Error::other("it passes")),
            None => Err(io::Error::other("it lasts")),
        });
        error.to_string()
    };
    let passing = [vec![false; 49], vec![true]].concat();
    assert_eq!(run([passing.clone(), passing].concat()), "it lasts");
    assert_eq!(run(vec![false; 50]), "it passes");
}

#[test]
fn a_program_with_an_ipv6_socket_is_served() {
    let desk = desk();
    let here = Ipv4Addr::LOCALHOST.to_ipv6_mapped();
    let mut stream = TcpStream::connect((here, desk.port)).unwrap();
    stream.write_all(&desk.request("unlock", None, RIGHT)).unwrap();
    assert_eq!(hear(&stream).unwrap().status, 200);
}

#[test]
fn the_server_rests_after_a_failure() {
    let rest = Duration::from_millis(4);
    let fake = Fake::default();
    let clock: Clock = Box::new(Moment::now);
    let server = Server::new(Limits { rest, ..LIMITS }, clock, 0, 0, &fake, &fake);
    let start = Instant::now();
    server.run(|| Err(io::Error::other("it lasts")));
    assert!(start.elapsed() >= 49 * rest, "{:?}", start.elapsed());
}

/// The address that a launch opens in the browser, if it opens one.
fn launch(root: &Path) -> (Result<bool, Error>, Option<String>) {
    let mut opened = None;
    let page = Page::open(root, |address| {
        opened = Some(address.to_owned());
        Ok(())
    });
    (page.map(|page| page.is_some()), opened)
}

#[test]
fn a_second_launch_opens_the_page_of_the_first() {
    let desk = desk();
    let expected = format!("http://127.0.0.1:{}/", desk.port);
    let (first, opened) = launch(desk.root.path());
    assert!(matches!(first, Ok(false)), "{first:?}");
    assert_eq!(opened, Some(expected));
    let meta = fs::metadata(desk.root.path().join("port")).unwrap();
    assert_eq!(meta.mode() & 0o777, 0o600);
}

#[test]
fn the_port_of_an_earlier_run_is_never_opened() {
    let root = directory();
    fs::write(root.path().join("port"), "9").unwrap();
    let first = Page::open(root.path(), |_| panic!("nobody serves it")).unwrap().unwrap();
    // The first launch holds the directory, and does not serve yet.
    let (second, opened) = launch(root.path());
    assert!(matches!(second, Err(Error::Starting)), "{second:?}");
    assert_eq!(opened, None);
    // Its port takes the place of the old one, for a launch that waits already.
    let port = thread::scope(|scope| {
        let second = scope.spawn(|| launch(root.path()));
        let said = first.say(4321).unwrap();
        let (_, opened) = second.join().unwrap();
        drop(said);
        opened
    });
    assert_eq!(port.as_deref(), Some("http://127.0.0.1:4321/"));
}

#[test]
fn a_directory_open_to_others_is_refused() {
    let root = directory();
    for mode in [0o710, 0o701] {
        fs::set_permissions(root.path(), fs::Permissions::from_mode(mode)).unwrap();
        assert!(matches!(launch(root.path()).0, Err(Error::OpenToOthers)));
    }
}
