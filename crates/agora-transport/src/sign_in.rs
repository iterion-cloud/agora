//! How a device gets its token from iterion. The owner approves in a browser, which gets a
//! code; the code is worth nothing without a secret that never leaves this process.

use crate::{Failure, Invalid, Settings, Token, link::Link, token::is_opaque};
use agora_contract::ids::{AccountId, DeviceId};
use aws_lc_rs::{digest, rand};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread::sleep,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const EXCHANGE: &str = "/api/auth/agora/exchange";
const ANSWER_BYTES: u64 = 16 * 1024;
/// The longest name of a device, in characters.
const LABEL: usize = 80;
/// How long one visitor has to say what they want.
const VISIT: Duration = Duration::from_secs(5);
/// The head of a request, with the cookies that other programs left on this machine.
const VISIT_BYTES: usize = 64 * 1024;
/// Beyond that, the one who has waited longest leaves.
const VISITORS: usize = 64;

/// Why there is no token.
#[derive(Clone, Debug, PartialEq)]
pub enum NoToken {
    /// The owner said no.
    Denied,
    /// The owner did not answer in time.
    TooLate,
    /// The code is unknown, older than five minutes or already used. Start again.
    CodeRefused,
    /// Agora is off for this organisation, or it is suspended.
    NotEnabled,
    /// After `Paused`, the same code still counts. After `Network`, it may have been used.
    Failed(Failure),
}
impl fmt::Display for NoToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied => f.write_str("the owner refused"),
            Self::TooLate => f.write_str("the owner did not answer in time"),
            Self::CodeRefused => f.write_str("the code is unknown, expired or already used"),
            Self::NotEnabled => f.write_str("Agora is off for this organisation"),
            Self::Failed(why) => why.fmt(f),
        }
    }
}
impl std::error::Error for NoToken {}

/// Who asks for a token.
pub enum Device<'a> {
    /// A new device, under this name. The owner may change it.
    New(&'a str),
    /// A device that the owner already has. Its former token stops working.
    Known(&'a DeviceId),
}

/// The code that the browser of the owner got.
pub struct Code(Zeroizing<String>);
impl Code {
    /// As the owner pasted it.
    pub fn new(text: &str) -> Result<Self, NoToken> {
        let text = text.trim();
        if is_opaque(text) { Ok(Self(text.to_owned().into())) } else { Err(NoToken::CodeRefused) }
    }
}
impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Code(hidden)")
    }
}

/// A device that someone approved. The host compares `account` with the one it expects, when it
/// knows it, before it stores the token.
#[derive(Debug)]
pub struct Granted {
    pub token: Token,
    pub device: DeviceId,
    pub account: AccountId,
    pub organisation: String,
    /// When the token stops working, as the server writes it (RFC 3339). Absent for never.
    pub expires_at: Option<String>,
}

fn random<const N: usize>() -> Zeroizing<String> {
    let mut bytes = Zeroizing::new([0_u8; N]);
    rand::fill(&mut *bytes).expect("AWS-LC gives random bytes");
    URL_SAFE_NO_PAD.encode(bytes.as_slice()).into()
}

/// The server that gives the tokens.
pub struct SignIn {
    link: Arc<Link>,
}
impl SignIn {
    /// `server` is the address of iterion, whose relay is at `/api/agora` under it.
    pub fn new(server: &str, settings: &Settings) -> Result<Self, Invalid> {
        let link = Link::new(server, None, settings, ANSWER_BYTES)?;
        Ok(Self { link: link.into() })
    }

    /// Draws a new secret, and the page where the owner approves. Without a `door`, that page
    /// shows a code to paste.
    pub fn ask(&self, device: &Device, door: Option<&Door>) -> Result<Approval, Invalid> {
        let verifier = random::<32>();
        // RFC 7636 knows no other digest.
        let challenge = digest::digest(&digest::SHA256, verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(challenge);
        let mut page = format!(
            "{}/agora-auth?code_challenge={challenge}&code_challenge_method=S256",
            self.link.address()
        );
        let mut add = |name: &str, value: &str| {
            page.extend(["&", name, "="]);
            page.extend(utf8_percent_encode(value, NON_ALPHANUMERIC));
        };
        let renewed = match device {
            Device::New(label) => {
                let blank = label.trim().is_empty() || label.contains(char::is_control);
                if blank || label.chars().count() > LABEL {
                    return Err(Invalid("a device has a name of 1 to 80 characters"));
                }
                add("label", label);
                None
            }
            Device::Known(id) => {
                add("device", id.as_str());
                Some((*id).clone())
            }
        };
        if let Some(door) = door {
            add("redirect_uri", &format!("http://127.0.0.1:{}/", door.port));
            let mut state = door.state();
            *state = random::<32>();
            add("state", &state);
        }
        Ok(Approval { link: self.link.clone(), page, verifier, renewed })
    }
}

/// One request to the owner, and the secret that goes with it.
pub struct Approval {
    link: Arc<Link>,
    page: String,
    verifier: Zeroizing<String>,
    renewed: Option<DeviceId>,
}

#[derive(Serialize)]
struct Exchange<'a> {
    code: &'a str,
    code_verifier: &'a str,
}
#[derive(Deserialize)]
struct Given {
    token: Zeroizing<String>,
    device: DeviceId,
    account: AccountId,
    org_id: String,
    expires_at: Option<String>,
}
#[derive(Deserialize)]
struct Refused {
    error_code: String,
}

impl Approval {
    /// The address to show to the owner. **Only to them**: while a `Door` waits, whoever reads it
    /// can answer in their place. The command line of a browser is not a place for it.
    pub fn page(&self) -> &str {
        &self.page
    }

    /// Trades the code for a token. A code serves once.
    pub fn redeem(&self, code: &Code) -> Result<Granted, NoToken> {
        let body = Exchange { code: &code.0, code_verifier: &self.verifier };
        let body = Zeroizing::new(serde_json::to_vec(&body).expect("an exchange is JSON"));
        let foreign = |why| Err(NoToken::Failed(Failure::Foreign(why)));
        let (status, answer) =
            self.link.send("POST", EXCHANGE, Some(&body)).map_err(NoToken::Failed)?;
        if status != 201 {
            let refused = serde_json::from_slice::<Refused>(&answer);
            return match (status, refused.as_ref().map_or("", |r| r.error_code.as_str())) {
                (401, "agora_code_refused") => Err(NoToken::CodeRefused),
                (403, "not_enabled") => Err(NoToken::NotEnabled),
                (429, _) => {
                    let left = self.link.paused(EXCHANGE).unwrap_or_default();
                    Err(NoToken::Failed(Failure::Paused(left)))
                }
                (500.., _) => {
                    let why = format!("the server answers {status}");
                    Err(NoToken::Failed(Failure::Network(why)))
                }
                _ => foreign("it is neither a token nor a refusal"),
            };
        }
        // The reason of the parser is dropped: it can repeat what it read.
        let Ok(given) = serde_json::from_slice::<Given>(&answer) else {
            return foreign("it is not a token");
        };
        let Ok(token) = Token::new(given.token) else {
            return foreign("it is not the token of a device");
        };
        if self.renewed.as_ref().is_some_and(|device| *device != given.device) {
            return foreign("it is the token of another device");
        }
        let Given { device, account, org_id, expires_at, .. } = given;
        Ok(Granted { token, device, account, organisation: org_id, expires_at })
    }
}

/// Where the browser of the owner brings the code, when it runs on this machine: a port that
/// only this machine reaches.
pub struct Door {
    listener: TcpListener,
    port: u16,
    /// Of the last request alone: an old page answers for nobody.
    state: Mutex<Zeroizing<String>>,
}
/// Someone at the door, and what they said so far.
struct Visitor {
    stream: TcpStream,
    head: Zeroizing<Vec<u8>>,
    until: Instant,
}
impl Visitor {
    /// Whether they said all of it. An error when they are gone, too slow or too long.
    fn listen(&mut self) -> io::Result<bool> {
        loop {
            let mut part = Zeroizing::new([0; 4096]);
            // The end is looked for in what is new, and in the three bytes before.
            let from = self.head.len().saturating_sub(3);
            match self.stream.read(&mut *part) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.head.extend_from_slice(&part[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
            if self.head[from..].windows(4).any(|w| w == b"\r\n\r\n") {
                return Ok(true);
            }
            if self.head.len() + part.len() > VISIT_BYTES {
                return Err(ErrorKind::InvalidData.into());
            }
        }
        if Instant::now() < self.until { Ok(false) } else { Err(ErrorKind::TimedOut.into()) }
    }
    fn answer(&mut self, status: &str, text: &str) -> io::Result<()> {
        self.stream.set_nonblocking(false)?;
        self.stream.set_write_timeout(Some(VISIT))?;
        write!(
            self.stream,
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\
             Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{text}",
            text.len()
        )
    }
}
impl Door {
    pub fn open() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        Ok(Self { listener, port, state: Mutex::new(random::<32>()) })
    }
    fn state(&self) -> MutexGuard<'_, Zeroizing<String>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the owner until then. `shown` is what their browser says afterwards.
    pub fn wait(&self, until: Instant, shown: &str) -> Result<Code, NoToken> {
        let broken = |e: io::Error| NoToken::Failed(Failure::Network(e.to_string()));
        // A browser opens connections that it does not use, and anyone can knock: everyone is
        // heard after each arrival.
        let mut visitors: Vec<Visitor> = vec![];
        while Instant::now() < until {
            let came = match self.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(true).map_err(broken)?;
                    if visitors.len() == VISITORS {
                        visitors.remove(0);
                    }
                    let head = Zeroizing::new(Vec::with_capacity(VISIT_BYTES));
                    visitors.push(Visitor { stream, head, until: Instant::now() + VISIT });
                    true
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => false,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::Interrupted | ErrorKind::ConnectionAborted
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(broken(e)),
            };
            let mut answer = None;
            visitors.retain_mut(|visitor| match visitor.listen() {
                Ok(false) => true,
                Ok(true) if answer.is_none() => {
                    // The first line alone: a cookie may hold any byte.
                    let line = visitor.head.split(|b| *b == b'\r').next();
                    let line = line.and_then(|line| std::str::from_utf8(line).ok());
                    answer = line.and_then(|line| self.understand(line));
                    // The answer counts even if the browser is gone.
                    _ = match answer {
                        Some(_) => visitor.answer("200 OK", shown),
                        None => visitor.answer("404 Not Found", ""),
                    };
                    false
                }
                // One that breaks off is not the owner.
                _ => false,
            });
            if let Some(answer) = answer {
                return answer;
            }
            if !came {
                sleep(Duration::from_millis(20));
            }
        }
        Err(NoToken::TooLate)
    }

    /// Only the page of the last request knows the `state`: anyone else is ignored.
    fn understand(&self, head: &str) -> Option<Result<Code, NoToken>> {
        let target = head.strip_prefix("GET /?")?.split(' ').next()?;
        let field =
            |name: &str| target.split('&').find_map(|f| f.strip_prefix(name)?.strip_prefix('='));
        if field("state")? != self.state().as_str() {
            return None;
        }
        match field("error") {
            Some(_) => Some(Err(NoToken::Denied)),
            None => Some(Code::new(field("code")?)),
        }
    }
}
