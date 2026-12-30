//! Who is let in, and what they get.
use crate::{
    Program, Vault,
    http::{Answer, Connection, Head, Stop},
    lock::{Clock, Lock},
    peer::is_stranger,
};
use std::{
    io::{self, ErrorKind},
    net::TcpListener,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

/// The type of every request. A page of another site cannot send it without asking first, and
/// nothing here says yes.
const BYTES: &str = "application/octet-stream";

#[derive(Clone, Copy)]
pub struct Limits {
    /// Connections served at once.
    pub places: usize,
    /// How long a request may take to come, and an answer to leave.
    pub patience: Duration,
    /// How long the page waits for news.
    pub news: Duration,
}
pub const LIMITS: Limits =
    Limits { places: 32, patience: Duration::from_secs(5), news: Duration::from_secs(25) };

pub struct Server<'a, V, P> {
    limits: Limits,
    port: u16,
    owner: u32,
    host: String,
    origin: String,
    lock: Lock,
    vault: &'a V,
    program: &'a P,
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
        }
    }

    /// Serves each connection on its own thread. It ends when the port gives no connection any
    /// more, or when the system does not say whose they are.
    pub fn run(&self, listener: &TcpListener) -> io::Error {
        let Limits { places, patience, .. } = self.limits;
        let taken = &AtomicUsize::new(0);
        thread::scope(|scope| {
            loop {
                let (stream, peer) = match listener.accept() {
                    Ok(came) => came,
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::Interrupted | ErrorKind::ConnectionAborted
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => return e,
                };
                // Before anything else: another account takes no place and tries no passphrase.
                match is_stranger(peer, self.port, self.owner) {
                    Ok(false) => {}
                    Ok(true) => continue,
                    Err(e) => return e,
                }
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
            "/page.js" => {
                ("GET", Some(("text/javascript; charset=utf-8", include_str!("page.js"))))
            }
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
        let mut body = || connection.body(&bytes[end..], length);
        let failed = |why: String| Answer::text("500 Internal Server Error", why);
        if head.target == "/api/news" {
            self.lock.check(token, false)?;
            body()?;
            let after = head.one("Agora-Mark")?.and_then(|mark| mark.parse().ok());
            let after = after.ok_or_else(|| Answer::text("400 Bad Request", "no mark"))?;
            let news = self.program.news(after, Instant::now() + self.limits.news);
            // The session may have ended while the page waited.
            self.lock.check(token, false)?;
            let (mark, bytes) = news.map_err(failed)?.unwrap_or((after, vec![]));
            return Ok(Answer::bytes(bytes).with("Agora-Mark", mark));
        }
        let name = head.one("Agora-Do")?.unwrap_or_default();
        if name == "unlock" {
            return Ok(self.lock.unlock(&body()?, self.vault)?);
        }
        self.lock.check(token, true)?;
        let body = body()?;
        if name == "close" {
            self.lock.close();
            return Ok(Answer::bytes([]));
        }
        Ok(Answer::bytes(self.program.act(name, &body).map_err(failed)?))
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
