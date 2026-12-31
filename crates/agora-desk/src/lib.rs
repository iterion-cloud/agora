//! The page of a person, served to the browser of the same machine. See `docs/desk.md`.
#![cfg(unix)]
use std::{
    convert::Infallible,
    fmt,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant},
};
mod http;
mod lock;
mod peer;
mod server;
#[cfg(test)]
mod tests;
use lock::{Clock, Moment};
use server::{LIMITS, Limits, Server};

/// How long a second launch waits for the first one to say its port.
const STARTING: Duration = Duration::from_secs(2);

/// What the passphrase opens.
pub trait Vault: Sync {
    /// Whether this passphrase opens the vault. It is asked at each unlocking, also while the
    /// vault is open. One question at a time. An error is not a wrong passphrase: its text is
    /// shown to the person.
    fn opens(&self, passphrase: &[u8]) -> Result<bool, String>;
}

/// The program behind the page. It is asked from several threads, and only by a session that is
/// open. The text of an error is shown to the person.
pub trait Program: Sync {
    /// Does what the page asks under this name, and answers bytes for the page. `unlock` and
    /// `close` never come here. A session that ends meanwhile does not stop it.
    fn act(&self, name: &str, bytes: &[u8]) -> Result<Vec<u8>, String>;
    /// Waits for something that came after this mark, until then at the latest. A page asks
    /// again and again, twice a second. Each session starts at 0, and the page gives back the
    /// mark of the last news it had. News have a greater mark than that: others are not given.
    fn news(&self, after: u64, until: Instant) -> Result<Option<(u64, Vec<u8>)>, String>;
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Other accounts can enter the directory.
    OpenToOthers,
    /// Another launch holds the directory and does not serve the page: it starts, or it ends.
    Starting,
    /// The file `port` does not hold a port.
    Port,
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io(e) => return write!(f, "the page cannot be served: {e}"),
            Self::OpenToOthers => "other accounts have access to the directory of the page",
            Self::Starting => {
                "another launch holds the page without serving it: it is starting or ending"
            }
            Self::Port => "the file `port` of the page does not hold a port",
        })
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Io(e) = self { Some(e) } else { None }
    }
}

/// The right to serve the page of this directory. One program at a time has it.
#[derive(Debug)]
pub struct Page {
    root: PathBuf,
    /// The account that the directory belongs to.
    owner: u32,
    _lock: File,
}
impl Page {
    /// Takes the directory, which is there already and closed to other accounts. When another
    /// launch serves its page, `browser` opens that one, and the answer is `None`.
    pub fn open(
        root: &Path,
        browser: impl FnOnce(&str) -> io::Result<()>,
    ) -> Result<Option<Self>, Error> {
        let root = root.canonicalize()?;
        let lock = File::open(&root)?;
        let meta = lock.metadata()?;
        if meta.mode() & 0o077 != 0 {
            return Err(Error::OpenToOthers);
        }
        match lock.try_lock() {
            Ok(()) => Ok(Some(Self { root, owner: meta.uid(), _lock: lock })),
            Err(TryLockError::WouldBlock) => {
                browser(&address(served(&root)?))?;
                Ok(None)
            }
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// Serves the page, and has `browser` open it. `browser` comes back without waiting for the
    /// person. The address holds no secret. This ends only with an error.
    pub fn serve(
        self,
        vault: &impl Vault,
        program: &impl Program,
        browser: impl FnOnce(&str) -> io::Result<()>,
    ) -> Result<Infallible, Error> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        self.serve_with(listener, LIMITS, Box::new(Moment::now), vault, program, browser)
    }

    fn serve_with(
        self,
        listener: TcpListener,
        limits: Limits,
        clock: Clock,
        vault: &impl Vault,
        program: &impl Program,
        browser: impl FnOnce(&str) -> io::Result<()>,
    ) -> Result<Infallible, Error> {
        let port = listener.local_addr()?.port();
        // It is read before the browser asks for anything.
        let said = self.say(port)?;
        browser(&address(port))?;
        let server = &Server::new(limits, clock, port, self.owner, vault, program);
        let next = move || {
            // Both leave together: no later launch opens a port that is closed.
            let (listener, _) = (&listener, &said);
            server.welcome(listener)
        };
        Err(server.run(next).into())
    }

    /// Writes the port for a later launch. The lock on the file says that the port is served: a
    /// file that an earlier run left has none.
    fn say(&self, port: u16) -> io::Result<File> {
        let next = self.root.join("port.next");
        match fs::remove_file(&next) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&next)?;
        file.lock()?;
        write!(file, "{port}")?;
        fs::rename(next, self.root.join("port"))?;
        Ok(file)
    }
}

fn address(port: u16) -> String {
    format!("http://127.0.0.1:{port}/")
}

/// The port that the holder of the directory serves.
fn served(root: &Path) -> Result<u16, Error> {
    let until = Instant::now() + STARTING;
    loop {
        match File::open(root.join("port")) {
            Ok(file) => match file.try_lock_shared() {
                Err(TryLockError::WouldBlock) => {
                    let mut port = String::new();
                    file.take(16).read_to_string(&mut port)?;
                    return port.parse().map_err(|_| Error::Port);
                }
                Err(TryLockError::Error(e)) => return Err(e.into()),
                // An earlier run left it. Its port may belong to anyone by now.
                Ok(()) => {}
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        if Instant::now() >= until {
            return Err(Error::Starting);
        }
        sleep(Duration::from_millis(20));
    }
}
