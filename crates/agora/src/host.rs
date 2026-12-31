//! One device of this machine, from its folder to its keepers: an agent, or the page of its owner.
//! See `docs/daemon.md`, "A device and its folder".

use crate::{
    room::{Desk, Words},
    up::{Control, Down, Relay, Setup, drawn, token, up},
};
use agora_contract::ids::{AccountId, LogId, Nickname};
use agora_setup::settings::{Address, Settings};
use agora_transport::{
    self as transport, Approval, Code, Device, Door, Failure, Granted, Https, Invalid, NoToken,
    SignIn, Token,
};
use agora_vault::{Key, Vault};
use std::{
    fmt, io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// The vault of the page.
pub const PAGE: &str = "page";
/// The vault of an agent goes by the name of its folder: it is made before its device is known.
pub fn vault_of(agent: &Nickname) -> String {
    format!("agent {agent}")
}

/// Before a device that fell starts again: the first time, and the longest one.
const RESTS: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(300));

/// What opens the vault of a device, for as long as it runs.
pub enum Secret {
    Keyring,
    Passphrase(Zeroizing<Vec<u8>>),
    Given(Zeroizing<[u8; 32]>),
}
impl Secret {
    fn key(&self) -> Key<'_> {
        match self {
            Self::Keyring => Key::Keyring,
            Self::Passphrase(words) => Key::Passphrase(words),
            Self::Given(key) => Key::Given(key),
        }
    }
}
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(hidden)")
    }
}

/// A device that was set up in this folder.
#[derive(Debug)]
pub struct Host {
    setup: Setup,
    settings: Settings,
    secret: Secret,
}

impl Host {
    /// Reads the settings, and tries the vault. **It is closed again**: only [`Host::run`] holds
    /// it, and nothing else opens it meanwhile. `vault` is [`PAGE`] or [`vault_of`] an agent.
    pub fn open(folder: &Path, vault: String, secret: Secret) -> Result<Self, Down> {
        let settings = Settings::read(folder).map_err(Down::Settings)?;
        let setup = Setup {
            state: folder.to_owned(),
            vault,
            device: settings.device.clone(),
            organisation: settings.organisation,
            directory: settings.directory.clone(),
        };
        let host = Self { setup, settings, secret };
        token(&host.vault()?, &host.setup.device)?;
        Ok(host)
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    fn vault(&self) -> Result<Vault, Down> {
        let Setup { state, vault, .. } = &self.setup;
        Ok(Vault::open(&state.join("vault"), vault, self.secret.key())?)
    }

    /// The key of a store of the host, drawn and kept at the first call. Ask before
    /// [`Host::run`], which holds the vault.
    pub fn key(&self, entry: &str) -> Result<Zeroizing<[u8; 32]>, Down> {
        Ok(drawn(&mut self.vault()?, entry)?)
    }

    /// Runs the device until [`Line::stop`]. When it falls, by an error or a panic, it starts
    /// again: after 5 seconds, then twice as long each time, up to 5 minutes. **A stop waits for
    /// the requests under way**, for minutes when the relay is slow.
    pub fn run(&self, desk: &dyn Desk, line: &Line) {
        let relay = self.settings.relay.as_str();
        let connect = |token: &Token| Https::new(relay, token, &transport::Settings::default());
        self.run_by(desk, line, connect, RESTS);
    }

    /// The same by another way to the relay, and with other rests.
    pub fn run_by<T: Relay>(
        &self,
        desk: &dyn Desk,
        line: &Line,
        connect: impl Fn(&Token) -> Result<T, Invalid>,
        rests: (Duration, Duration),
    ) {
        let mut rest = rests.0;
        while let Some(control) = line.begin() {
            let start = Instant::now();
            // Asked once the vault is open. Until then it does not run, however long the try takes.
            let opened = |token: &Token| connect(token).inspect(|_| line.runs());
            let run = || up(&self.setup, self.secret.key(), opened, desk, &control);
            let why = match catch_unwind(AssertUnwindSafe(run)) {
                Ok(Ok(())) => Words::new("it was stopped", "il a été arrêté"),
                Ok(Err(why)) => why.words(),
                Err(_) => Words::new(
                    "a part of this program failed",
                    "une partie de ce programme a échoué",
                ),
            };
            if start.elapsed() > rests.1 {
                rest = rests.0;
            }
            line.fell(why, rest);
            rest = rests.1.min(rest * 2);
        }
    }
}

/// How the rest of a program reaches a device that [`Host::run`] runs, from one start to the next.
#[derive(Default)]
pub struct Line {
    held: Mutex<Held>,
    moved: Condvar,
}
#[derive(Default)]
struct Held {
    /// Of the last start. Stopped once it has ended.
    control: Arc<Control>,
    stopped: bool,
    /// Why it does not run now.
    fell: Option<Words>,
}
impl Line {
    pub fn new() -> Self {
        Self::default()
    }

    // It is held for a moment, and never during a call to the relay or the disk.
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The one of now. **Ask for it each time**: once the device falls, it stays stopped, and the
    /// next start has another one. What was asked of the former and not answered has to be asked
    /// again.
    pub fn control(&self) -> Arc<Control> {
        self.held().control.clone()
    }

    /// What the desk calls to wake the keeper of a channel, whichever start runs.
    pub fn stir(self: &Arc<Self>) -> impl Fn(&LogId) + Send + Sync + 'static {
        let line = self.clone();
        move |log| line.control().news(log)
    }

    /// End [`Host::run`], for good. It returns at once.
    pub fn stop(&self) {
        let mut held = self.held();
        held.stopped = true;
        held.control.stop();
        drop(held);
        self.moved.notify_all();
    }

    /// Why the device does not run now, a new try under way included. It tries again by itself.
    pub fn why(&self) -> Option<Words> {
        self.held().fell.clone()
    }

    fn begin(&self) -> Option<Arc<Control>> {
        let mut held = self.held();
        if held.stopped {
            return None;
        }
        // Someone may have asked the first one already.
        if held.control.stopped() {
            held.control = Arc::default();
        }
        Some(held.control.clone())
    }
    fn runs(&self) {
        self.held().fell = None;
    }

    /// Says why, and rests. A stop ends the rest.
    fn fell(&self, why: Words, rest: Duration) {
        let mut held = self.held();
        // Whatever ended the start, nobody answers there any more.
        held.control.stop();
        held.fell = Some(why);
        drop(self.moved.wait_timeout_while(held, rest, |held| !held.stopped));
    }
}

/// The page of iterion where the owner approves, and the door where their browser brings the code.
pub struct Asking {
    door: Door,
    approval: Approval,
    account: Option<AccountId>,
    /// What the browser brought, as long as it may still count.
    code: Mutex<Option<Code>>,
}

/// Why no token came.
#[derive(Debug)]
pub enum NotGranted {
    /// The relay is not under the address of an iterion.
    Address,
    Invalid(Invalid),
    Io(io::Error),
    Token(NoToken),
    /// Another account approved. Nothing was kept of its token.
    Account(AccountId),
}
impl fmt::Display for NotGranted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address => f.write_str("the relay is not at `/api/agora` of an iterion"),
            Self::Invalid(why) => why.fmt(f),
            Self::Io(why) => write!(f, "this machine cannot wait for the browser: {why}"),
            Self::Token(why) => why.fmt(f),
            Self::Account(account) => write!(f, "another account approved: {account}"),
        }
    }
}
impl std::error::Error for NotGranted {}

/// Begins an approval at the iterion that hosts this relay. Give the account when it is known.
pub fn approve(
    relay: &Address,
    device: &Device<'_>,
    account: Option<AccountId>,
) -> Result<Asking, NotGranted> {
    let server = relay.as_str().strip_suffix("/api/agora").ok_or(NotGranted::Address)?;
    let sign_in = SignIn::new(server, &transport::Settings::default());
    Asking::new(&sign_in.map_err(NotGranted::Invalid)?, device, account)
}
impl Asking {
    pub fn new(
        sign_in: &SignIn,
        device: &Device<'_>,
        account: Option<AccountId>,
    ) -> Result<Self, NotGranted> {
        let door = Door::open().map_err(NotGranted::Io)?;
        let approval = sign_in.ask(device, Some(&door)).map_err(NotGranted::Invalid)?;
        Ok(Self { door, approval, account, code: Mutex::default() })
    }

    /// The address to show to the owner, and to nobody else: neither in a journal nor on a command
    /// line.
    pub fn page(&self) -> &str {
        self.approval.page()
    }

    /// Waits for the owner until then, and for the end of a question to the server that is under way.
    /// `shown` is what their browser says afterwards, once: what it brought is kept. So after
    /// `TooLate`, or when the server could not be reached, call it again to go on.
    pub fn wait(&self, until: Instant, shown: &str) -> Result<Granted, NotGranted> {
        let kept = || self.code.lock().unwrap_or_else(PoisonError::into_inner);
        let before = kept().take();
        let code = match before {
            Some(code) => code,
            None => self.door.wait(until, shown).map_err(NotGranted::Token)?,
        };
        loop {
            let failed = match self.approval.redeem(&code) {
                Ok(granted) => {
                    return match &self.account {
                        Some(account) if *account != granted.account => {
                            Err(NotGranted::Account(granted.account))
                        }
                        _ => Ok(granted),
                    };
                }
                Err(NoToken::Failed(failed)) => failed,
                Err(why) => return Err(NotGranted::Token(why)),
            };
            let rest = match &failed {
                Failure::Paused(left) => (*left).max(Duration::from_millis(100)),
                // The server may have used the code. Its next answer then says so.
                Failure::Network(_) => Duration::from_secs(1),
                _ => Duration::MAX,
            };
            if rest >= until.saturating_duration_since(Instant::now()) {
                *kept() = Some(code);
                return Err(NotGranted::Token(NoToken::Failed(failed)));
            }
            thread::sleep(rest);
        }
    }
}
