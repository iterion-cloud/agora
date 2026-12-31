//! The passphrase opens a session, and its token proves the session afterwards.
use crate::{Vault, http::Answer};
use aws_lc_rs::{constant_time::verify_slices_are_equal, rand};
use std::{
    fmt::Write,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};
use zeroize::Zeroizing;

/// The first wrong passphrases, that cost no wait.
const FREE: u32 = 5;
/// The wait after the last of them. It doubles at each wrong passphrase that follows.
const WAIT: Duration = Duration::from_secs(60);
/// The longest wait: the person who mistypes gets another try soon enough.
const LONGEST: Duration = Duration::from_secs(15 * 60);
/// How long a session lives without a gesture.
const IDLE: Duration = Duration::from_secs(12 * 60 * 60);

/// Now, on two clocks: the steady one stops while the machine sleeps, and the other one can be
/// set back.
#[derive(Clone, Copy)]
pub struct Moment {
    pub steady: Instant,
    pub wall: SystemTime,
}
impl Moment {
    pub fn now() -> Self {
        Self { steady: Instant::now(), wall: SystemTime::now() }
    }
    /// The longer of what the two clocks say.
    fn since(&self, before: &Self) -> Duration {
        let wall = self.wall.duration_since(before.wall).unwrap_or_default();
        self.steady.saturating_duration_since(before.steady).max(wall)
    }
}
pub type Clock = Box<dyn Fn() -> Moment + Send + Sync>;

#[derive(Default)]
struct Tries {
    wrong: u32,
    /// No passphrase is judged before.
    until: Option<Instant>,
}
struct Session {
    token: Zeroizing<String>,
    gesture: Moment,
}

pub struct Lock {
    clock: Clock,
    /// Held while a passphrase is judged, so that tries sent together count one by one.
    tries: Mutex<Tries>,
    /// One at most: a new one ends the one before.
    session: Mutex<Option<Session>>,
}
fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
fn seconds(wait: Duration) -> u64 {
    wait.as_millis().div_ceil(1000) as u64
}
impl Lock {
    pub fn new(clock: Clock) -> Self {
        Self { clock, tries: Mutex::default(), session: Mutex::default() }
    }

    /// The token of a new session, for the right passphrase.
    pub fn unlock(&self, passphrase: &[u8], vault: &impl Vault) -> Result<Answer, Answer> {
        let mut tries = hold(&self.tries);
        let left = |until: Instant| until.saturating_duration_since((self.clock)().steady);
        if let Some(left) = tries.until.map(left).filter(|left| !left.is_zero()) {
            let answer = Answer::text("429 Too Many Requests", "wait");
            return Err(answer.with("Retry-After", seconds(left)));
        }
        let opens = vault
            .opens(passphrase)
            .map_err(|why| Answer::text("500 Internal Server Error", why))?;
        if !opens {
            tries.wrong = tries.wrong.saturating_add(1);
            let answer = Answer::text("422 Unprocessable Content", "wrong passphrase");
            let Some(more) = tries.wrong.checked_sub(FREE) else { return Err(answer) };
            let wait = WAIT.saturating_mul(2_u32.saturating_pow(more)).min(LONGEST);
            tries.until = Some((self.clock)().steady + wait);
            return Err(answer.with("Retry-After", seconds(wait)));
        }
        *tries = Tries::default();
        let token = token();
        let answer = Answer::bytes(token.as_bytes());
        *hold(&self.session) = Some(Session { token, gesture: (self.clock)() });
        Ok(answer)
    }

    /// The open session, held, when this token is its own.
    fn open(&self, token: Option<&str>) -> Result<MutexGuard<'_, Option<Session>>, Answer> {
        let now = (self.clock)();
        let mut session = hold(&self.session);
        if session.as_ref().is_some_and(|s| now.since(&s.gesture) >= IDLE) {
            *session = None;
        }
        let (Some(open), Some(token)) = (&*session, token) else { return Err(closed()) };
        verify_slices_are_equal(open.token.as_bytes(), token.as_bytes()).map_err(|_| closed())?;
        Ok(session)
    }

    pub fn check(&self, token: Option<&str>) -> Result<(), Answer> {
        self.open(token).map(|_| ())
    }

    /// Checks the token, and starts the twelve hours again.
    pub fn gesture(&self, token: Option<&str>) -> Result<(), Answer> {
        let mut session = self.open(token)?;
        if let Some(session) = &mut *session {
            session.gesture = (self.clock)();
        }
        Ok(())
    }

    /// Ends the session of this token, and no other one.
    pub fn close(&self, token: Option<&str>) -> Result<(), Answer> {
        *self.open(token)? = None;
        Ok(())
    }
}
fn closed() -> Answer {
    Answer::text("401 Unauthorized", "no open session")
}
/// 32 random bytes, in hexadecimal.
fn token() -> Zeroizing<String> {
    let mut bytes = Zeroizing::new([0_u8; 32]);
    rand::fill(&mut *bytes).expect("AWS-LC gives random bytes");
    let mut text = Zeroizing::new(String::with_capacity(64));
    for byte in bytes.iter() {
        write!(text, "{byte:02x}").expect("a string takes text");
    }
    text
}
