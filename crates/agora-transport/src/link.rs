//! One request to one server, and what may go wrong.

use crate::{Invalid, Settings, Token, tls::Tls};
use agora_client::Error;
use agora_contract::relay::{Code, Refusal, read};
use rustls::{AlertDescription, NamedGroup};
use std::{
    fmt,
    io::Read,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};
use ureq::{
    Agent,
    http::{HeaderMap, HeaderValue, Request, Uri, header, uri::Authority},
    unversioned::{
        resolver::DefaultResolver,
        transport::{Connector, TcpConnector},
    },
};
use zeroize::Zeroizing;

pub(crate) const WAIT: &str = "/v0/wait";
/// The one ceiling that `docs/relay.md` puts on waits alone.
const WAITS_PER_DEVICE: &str = "waits_per_device";
/// For a refusal that does not say how long to stay away.
const UNSAID: Duration = Duration::from_secs(10);
/// What Go reads of a body after an early refusal, so that its answer arrives.
const LARGE: usize = 256 * 1024;
/// No server silences a client for longer with one answer.
const LONGEST: Duration = Duration::from_secs(3600);

/// Why there is no answer to give. It never holds the token or a code.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// The network, or a time limit. The server may have received the request.
    Network(String),
    /// No connection that the settings accept: its certificate, its keys or its version.
    Tls(String),
    /// What came is not an answer of the relay.
    Foreign(&'static str),
    /// The server asked to stay away for that long. Nothing was sent, or a `417` refused it.
    Paused(Duration),
    /// Nothing was sent: this is not a request.
    Unsendable,
    /// The relay refuses. Only `wait` says it so.
    Refused(Box<Refusal>),
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(why) => write!(f, "no answer came: {why}"),
            Self::Tls(why) => write!(f, "no secure connection: {why}"),
            Self::Foreign(why) => write!(f, "this is not an answer of the server: {why}"),
            Self::Paused(left) => write!(f, "the server asks to wait {} s", left.as_secs() + 1),
            Self::Unsendable => f.write_str("the method or the path is not one"),
            Self::Refused(refusal) => write!(f, "refused: {:?}", refusal.error_code),
        }
    }
}
impl std::error::Error for Failure {}
impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Network(_) | Failure::Tls(_) | Failure::Paused(_) => Self::Transport,
            Failure::Foreign(_) | Failure::Unsendable => Self::Protocol,
            Failure::Refused(refusal) => Self::Refused(refusal),
        }
    }
}
impl From<ureq::Error> for Failure {
    fn from(e: ureq::Error) -> Self {
        match e {
            ureq::Error::Io(e) => match e.get_ref().and_then(|e| e.downcast_ref()) {
                Some(rustls::Error::AlertReceived(AlertDescription::HandshakeFailure)) => {
                    let why =
                        "the server has no key exchange, or no certificate, of those accepted";
                    Self::Tls(why.into())
                }
                Some(e) => Self::Tls(e.to_string()),
                None => Self::Network(e.to_string()),
            },
            ureq::Error::Tls(why) => Self::Tls(why.into()),
            ureq::Error::Protocol(_) => Self::Foreign("it is not HTTP"),
            ureq::Error::BodyExceedsLimit(_) => Self::Foreign(TOO_LONG),
            ureq::Error::Http(_) | ureq::Error::BadUri(_) => Self::Unsendable,
            e => Self::Network(e.to_string()),
        }
    }
}
const TOO_LONG: &str = "it is too long";

#[derive(Default)]
struct Pauses {
    all: Option<Instant>,
    waits: Option<Instant>,
}

pub(crate) struct Link {
    agent: Agent,
    address: String,
    authorization: Option<HeaderValue>,
    most: u64,
    wait: Duration,
    agreed: Arc<Mutex<Option<NamedGroup>>>,
    pauses: Mutex<Pauses>,
}

/// `ureq` writes the token at the level `trace`. Only the program can take that level out:
/// any crate of it can bring it back.
fn journal(level: log::LevelFilter) -> Result<(), Invalid> {
    match level {
        log::LevelFilter::Trace => {
            Err(Invalid("this program needs `max_level_debug` of `log`: the token would show"))
        }
        _ => Ok(()),
    }
}

impl Link {
    pub fn new(
        address: &str,
        token: Option<&Token>,
        settings: &Settings,
        most: u64,
    ) -> Result<Self, Invalid> {
        Self::connect(address, token, settings, most, false)
    }

    pub(crate) fn private(address: &str, settings: &Settings) -> Result<Self, Invalid> {
        Self::connect(address, None, settings, settings.answer_bytes, true)
    }

    fn connect(
        address: &str,
        token: Option<&Token>,
        settings: &Settings,
        most: u64,
        private_only: bool,
    ) -> Result<Self, Invalid> {
        let address = address.trim_end_matches('/');
        let uri: Uri = address.parse().map_err(|_| Invalid("the address is not one"))?;
        if uri.scheme_str() != Some("https") {
            return Err(Invalid("the address starts with https://"));
        }
        // A name or a number of a machine has at least a letter or a digit.
        let named = |a: &Authority| a.host().contains(|c: char| c.is_ascii_alphanumeric());
        let named = uri.authority().is_some_and(|a| named(a) && !a.as_str().contains('@'));
        journal(log::STATIC_MAX_LEVEL)?;
        if !named || address.contains(['?', '#']) {
            return Err(Invalid("the address is a server and a path, nothing more"));
        }
        // `http` drops what is neither the name nor the port, and `ureq` goes where the rest says.
        let whole = |a: &Authority| match a.port() {
            Some(port) => a.as_str() == format!("{}:{}", a.host(), port.as_str()),
            None => a.as_str() == a.host(),
        };
        if !uri.authority().is_some_and(whole) {
            return Err(Invalid("the port is not one"));
        }
        let tls = Tls::new(settings, private_only)?;
        let agreed = tls.agreed();
        let config = Agent::config_builder()
            .https_only(true)
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            // A proxy of the environment is not a setting of this program.
            .proxy(None)
            .user_agent("agora")
            .timeout_resolve(Some(settings.connect))
            .timeout_connect(Some(settings.connect))
            .timeout_send_request(Some(settings.answer))
            .timeout_await_100(Some(Duration::from_secs(5)))
            .timeout_send_body(Some(settings.transfer))
            .timeout_recv_response(Some(settings.answer))
            .timeout_recv_body(Some(settings.transfer))
            .build();
        let connector = Connector::<()>::chain(TcpConnector::default(), tls);
        Ok(Self {
            agent: Agent::with_parts(config, connector, DefaultResolver::default()),
            address: address.to_owned(),
            authorization: token.map(Token::header),
            most,
            wait: settings.wait,
            agreed,
            pauses: Mutex::default(),
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn key_exchange(&self) -> Option<NamedGroup> {
        *self.agreed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How long the server still asks to stay away.
    pub fn paused(&self, path: &str) -> Option<Duration> {
        let pauses = self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
        let until = pauses.all.max(pauses.waits.filter(|_| path == WAIT))?;
        until.checked_duration_since(Instant::now()).filter(|left| !left.is_zero())
    }

    fn pause(&self, headers: &HeaderMap, body: &[u8]) {
        let until = Some(Instant::now() + delay(headers));
        let of_waits = |r: Refusal| {
            r.error_code == Code::RateExceeded && r.setting.as_deref() == Some(WAITS_PER_DEVICE)
        };
        let mut pauses = self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
        let which =
            if read(body).is_ok_and(of_waits) { &mut pauses.waits } else { &mut pauses.all };
        *which = until.max(*which);
    }

    pub fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Zeroizing<Vec<u8>>), Failure> {
        // Any other path would continue the name of the server.
        if !path.starts_with('/') || !["GET", "POST", "PUT", "DELETE"].contains(&method) {
            return Err(Failure::Unsendable);
        }
        if let Some(left) = self.paused(path) {
            return Err(Failure::Paused(left));
        }
        let (long, asked) = ((path == WAIT).then_some(self.wait), Instant::now());
        let once = |expect: bool| {
            let mut request = Request::builder()
                .method(method)
                .uri(format!("{}{path}", self.address))
                .header(header::ACCEPT, "application/json")
                .header(header::ACCEPT_ENCODING, "identity")
                .header(header::CACHE_CONTROL, "no-cache, no-store");
            if let Some(authorization) = &self.authorization {
                request = request.header(header::AUTHORIZATION, authorization.clone());
            }
            match body {
                Some(body) => {
                    if expect {
                        request = request.header(header::EXPECT, "100-continue");
                    }
                    let request = request.header(header::CONTENT_TYPE, "application/json");
                    self.run(request.body(body), long)
                }
                None => self.run(request.body(()), long),
            }
        };
        // A refusal that comes before the end of a body is lost with the connection: the server
        // says first whether it takes a large one.
        let large = body.is_some_and(|body| body.len() > LARGE);
        let mut answer = once(large)?;
        // Something on the way knows no expectation. That says nothing of the request.
        if large && answer.status() == 417 {
            // Another request may have been told to stay away meanwhile.
            if let Some(left) = self.paused(path) {
                return Err(Failure::Paused(left));
            }
            answer = once(false)?;
        }
        // Read before the body: an answer is dated when it starts.
        let own = asked.elapsed().as_secs() + 2;
        let status = answer.status().as_u16();
        let body = self.body(&mut answer);
        if status == 429 {
            self.pause(answer.headers(), body.as_ref().map_or(&[][..], |b| &b[..]));
        }
        // A cache says how old its answer is, a refusal included. It answers nothing but a GET.
        // Some proxies date all that they pass on, and add two durations in whole seconds: an
        // answer no older than its request, and two seconds, may be its own.
        let old = |age: &HeaderValue| {
            let age = age.to_str().ok().and_then(|age| age.trim().parse::<u64>().ok());
            age.is_none_or(|age| age > own)
        };
        if method == "GET" && answer.headers().get(header::AGE).is_some_and(old) {
            return Err(Failure::Foreign("it comes from a cache"));
        }
        match body {
            // The page of an intermediary: its status says enough.
            Err(Failure::Foreign(TOO_LONG)) if status >= 400 => Ok((status, Zeroizing::default())),
            body => Ok((status, body?)),
        }
    }

    fn body(
        &self,
        answer: &mut ureq::http::Response<ureq::Body>,
    ) -> Result<Zeroizing<Vec<u8>>, Failure> {
        let length = answer.body().content_length();
        if length.is_some_and(|n| n > self.most) {
            return Err(Failure::Foreign(TOO_LONG));
        }
        // Room for all of it when its length is known: growing would leave copies behind.
        let room = length.unwrap_or(1 << 14).min(self.most) as usize;
        let mut bytes = Zeroizing::new(Vec::with_capacity(room));
        let body = answer.body_mut().with_config().limit(self.most);
        body.reader().read_to_end(&mut bytes).map_err(ureq::Error::from)?;
        Ok(bytes)
    }

    fn run(
        &self,
        request: Result<Request<impl ureq::AsSendBody>, ureq::http::Error>,
        long: Option<Duration>,
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        let mut request = request?;
        if long.is_some() {
            request = self.agent.configure_request(request).timeout_recv_response(long).build();
        }
        self.agent.run(request)
    }
}

/// What `Retry-After` asks for, in seconds or as a date. A date is read by the clock that
/// wrote it, which may not be the one of this device.
fn delay(headers: &HeaderMap) -> Duration {
    let field = |name| headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim);
    let date = |text| httpdate::parse_http_date(text).ok();
    let now = || field(header::DATE).and_then(date).unwrap_or_else(SystemTime::now);
    let asked = field(header::RETRY_AFTER).and_then(|text| match text.parse() {
        Ok(seconds) => Some(Duration::from_secs(seconds)),
        Err(_) => Some(date(text)?.duration_since(now()).unwrap_or_default()),
    });
    asked.unwrap_or(UNSAID).min(LONGEST)
}

#[cfg(test)]
mod tests {
    use super::*;
    use log::LevelFilter::{Debug, Off, Trace};

    #[test]
    fn a_program_that_can_show_the_token_does_not_connect() {
        assert!(journal(Trace).is_err());
        assert_eq!([Debug, Off].map(journal), [Ok(()); 2]);
    }
}
