//! Who is let in, and what they get.
use crate::{
    Program, Vault,
    http::{Answer, Connection, Head, Stop},
    lock::{Clock, Lock},
    peer::is_ours,
};
use std::{
    io,
    net::{TcpListener, TcpStream},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

/// The type of every request. A page of another site cannot send it without asking first, and
/// nothing here says yes.
const BYTES: &str = "application/octet-stream";
const SCRIPT: &str = "text/javascript; charset=utf-8";

#[derive(Clone, Copy)]
pub struct Limits {
    /// Connections served at once.
    pub places: usize,
    /// How long a request may take to come, and an answer to leave.
    pub patience: Duration,
    /// How long the page waits for news.
    pub news: Duration,
    /// How long the server rests after a failure to welcome a connection.
    pub rest: Duration,
}
/// How many times in a row that may fail: five seconds, for a machine that has no descriptor left.
const FAILURES: usize = 50;
/// How long the program waits for news before the server looks at the session and the browser again.
const TURN: Duration = Duration::from_millis(500);

pub const LIMITS: Limits = Limits {
    places: 32,
    patience: Duration::from_secs(5),
    news: Duration::from_secs(25),
    rest: Duration::from_millis(100),
};

pub struct Server<'a, V, P> {
    limits: Limits,
    port: u16,
    owner: u32,
    host: String,
    origin: String,
    lock: Lock,
    vault: &'a V,
    program: &'a P,
    /// Nobody is welcome any more.
    over: AtomicBool,
}

/// One of the connections served at once.
struct Place<'a>(&'a AtomicUsize);
impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

impl<'a, V: Vault, P: Program> Server<'a, V, P> {
    pub fn new(
        limits: Limits,
        clock: Clock,
        port: u16,
        owner: u32,
        vault: &'a V,
        program: &'a P,
    ) -> Self {
        let host = format!("127.0.0.1:{port}");
        Self {
            limits,
            port,
            owner,
            origin: format!("http://{host}"),
            host,
            lock: Lock::new(clock),
            vault,
            program,
            over: AtomicBool::new(false),
        }
    }

    /// The next connection. Nothing when it is not one of our account: before anything else, so
    /// that another account takes no place and tries no passphrase.
    pub fn welcome(&self, listener: &TcpListener) -> io::Result<Option<TcpStream>> {
        let (stream, peer) = listener.accept()?;
        Ok(is_ours(&stream, peer, self.port, self.owner)?.then_some(stream))
    }

    /// Serves each connection that `next` gives, on its own thread. When `next` fails again and
    /// again, it is dropped with the port that it holds, the waits for news end, and this ends
    /// with the last request that the program has started.
    pub fn run(&self, mut next: impl FnMut() -> io::Result<Option<TcpStream>>) -> io::Error {
        let Limits { places, patience, rest, .. } = self.limits;
        let taken = &AtomicUsize::new(0);
        thread::scope(|scope| {
            let mut failures = 0;
            loop {
                let stream = match next() {
                    Ok(stream) => stream,
                    Err(e) => {
                        failures += 1;
                        if failures == FAILURES {
                            drop(next);
                            self.over.store(true, Relaxed);
                            return e;
                        }
                        thread::sleep(rest);
                        continue;
                    }
                };
                failures = 0;
                let Some(stream) = stream else { continue };
                let full = taken.fetch_add(1, Relaxed) >= places;
                let place = Place(taken);
                if full {
                    // A new connection has room for this answer: nobody waits for it.
                    let busy = Answer::text("503 Service Unavailable", "too many connections");
                    _ = Connection::new(stream, Duration::from_millis(1)).say(&busy);
                    continue;
                }
                // Without a thread, the connection closes and the page tries again.
                _ = thread::Builder::new().spawn_scoped(scope, move || {
                    let _place = place;
                    // A program that panics ends its own answer, and not the page.
                    _ = catch_unwind(AssertUnwindSafe(|| {
                        let mut connection = Connection::new(stream, patience);
                        match self.answer(&mut connection) {
                            // The browser may be gone: nobody is left to tell.
                            Ok(answer) | Err(Stop::Say(answer)) => _ = connection.say(&answer),
                            Err(Stop::Gone) => {}
                        }
                    }));
                });
            }
        })
    }

    fn answer(&self, connection: &mut Connection) -> Result<Answer, Stop> {
        let (bytes, end) = connection.head()?;
        let head = Head::parse(&bytes[..end])?;
        self.admit(&head)?;
        let (method, file) = match head.target {
            "/" => ("GET", Some(("text/html; charset=utf-8", include_str!("page.html")))),
            "/page.css" => ("GET", Some(("text/css; charset=utf-8", include_str!("page.css")))),
            "/texts.js" => ("GET", Some((SCRIPT, include_str!("texts.js")))),
            "/screens.js" => ("GET", Some((SCRIPT, include_str!("screens.js")))),
            "/page.js" => ("GET", Some((SCRIPT, include_str!("page.js")))),
            "/api/do" | "/api/news" => ("POST", None),
            _ => return Err(Answer::text("404 Not Found", "nothing here").into()),
        };
        if head.method != method {
            return Err(Answer::text("405 Method Not Allowed", "another method").into());
        }
        if let Some((kind, text)) = file {
            return Ok(Answer::new("200 OK", kind, text));
        }
        if head.one("Content-Type")? != Some(BYTES) {
            return Err(Answer::text("415 Unsupported Media Type", "another type").into());
        }
        let length = head.length()?;
        let token = head.one("Agora-Session")?;
        let failed = |why: String| Answer::text("500 Internal Server Error", why);
        // The session is checked after the body, which takes its time: it may end meanwhile.
        let body = connection.body(&bytes[end..], length)?;
        if head.target == "/api/news" {
            let after = head.one("Agora-Mark")?.and_then(|mark| mark.parse().ok());
            let after = after.ok_or_else(|| Answer::text("400 Bad Request", "no mark"))?;
            self.lock.check(token)?;
            // The page asks this way to learn at once that the program answers.
            let wait = match head.one("Agora-Wait")? {
                Some("no") => Duration::ZERO,
                _ => self.limits.news,
            };
            let end = Instant::now() + wait;
            let news = loop {
                let turn = end.min(Instant::now() + TURN);
                let news = self.program.news(after, turn);
                // The page would ask again at once for a mark that does not go forward.
                let news = news.map(|news| news.filter(|(mark, _)| *mark > after));
                // It may have ended while the page waited, too.
                self.lock.check(token)?;
                let last = turn == end || self.over.load(Relaxed);
                if !matches!(news, Ok(None)) || last || connection.is_gone() {
                    break news;
                }
                // A program that does not wait is not asked again before its time.
                thread::sleep(turn.saturating_duration_since(Instant::now()));
            };
            let (mark, bytes) = news.map_err(failed)?.unwrap_or((after, vec![]));
            return Ok(Answer::bytes(bytes).with("Agora-Mark", mark));
        }
        match head.one("Agora-Do")?.unwrap_or_default() {
            "unlock" => Ok(self.lock.unlock(&body, self.vault)?),
            "close" => {
                self.lock.close(token)?;
                Ok(Answer::bytes([]))
            }
            name => {
                self.lock.gesture(token)?;
                Ok(Answer::bytes(self.program.act(name, &body).map_err(failed)?))
            }
        }
    }

    /// Lets in our own page, and the person who opens it. A page of another site, or of another
    /// port of this machine, has another origin. A name that points here has another host.
    fn admit(&self, head: &Head) -> Result<(), Answer> {
        let opening = head.method == "GET";
        let refuse = |why: &str| Err(Answer::text("403 Forbidden", why));
        if head.one("Host")? != Some(&self.host) {
            return refuse("another host");
        }
        match head.one("Origin")? {
            Some(origin) if origin == self.origin => {}
            None if opening => {}
            _ => return refuse("another origin"),
        }
        match head.one("Sec-Fetch-Site")? {
            None | Some("same-origin") => {}
            Some("none") if opening => {}
            _ => return refuse("another site"),
        }
        Ok(())
    }
}
