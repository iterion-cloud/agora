//! A TLS server on this machine, with an authority made for it alone.
#![allow(dead_code, reason = "each test file takes its part")]
use agora_transport::{
    Https, Settings, Token,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
};
use rcgen::{
    BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, PKCS_ECDSA_P384_SHA384,
    SignatureAlgorithm, date_time_ymd,
};
use rustls::{
    NamedGroup, ServerConfig, ServerConnection, StreamOwned,
    crypto::{
        SupportedKxGroup,
        aws_lc_rs::{self, ALL_KX_GROUPS},
    },
};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

pub const TOKEN: &str = "iag_a-token_of-the-tests";

/// What one server is made of. Change a field to break it.
pub struct Plan {
    pub groups: Vec<&'static dyn SupportedKxGroup>,
    pub key: &'static SignatureAlgorithm,
    /// The key of the authority.
    pub authority: &'static SignatureAlgorithm,
    pub names: Vec<String>,
    pub expired: bool,
}
impl Default for Plan {
    fn default() -> Self {
        Self {
            groups: ALL_KX_GROUPS.to_vec(),
            key: &PKCS_ECDSA_P384_SHA384,
            authority: &PKCS_ECDSA_P384_SHA384,
            names: vec!["127.0.0.1".into()],
            expired: false,
        }
    }
}

/// One request as the server got it.
#[derive(Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub head: String,
    pub body: Vec<u8>,
    pub at: Instant,
    pub group: NamedGroup,
}
impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (n, value) = line.split_once(':')?;
            n.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
    pub fn token(&self) -> Option<&str> {
        self.header("authorization")?.strip_prefix("Bearer ")
    }
}

pub enum Reply {
    Whole(Vec<u8>),
    /// These bytes, then the connection breaks.
    Cut(Vec<u8>),
    /// Nothing for that long, then the connection breaks.
    Silent(Duration),
}
pub fn reply(status: u16, headers: &str, body: &[u8]) -> Reply {
    let mut all =
        format!("HTTP/1.1 {status} Said\r\nContent-Length: {}\r\n{headers}\r\n", body.len())
            .into_bytes();
    all.extend_from_slice(body);
    Reply::Whole(all)
}

pub struct Server {
    pub port: u16,
    pub root: CertificateDer<'static>,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    pub connections: Arc<AtomicUsize>,
}
impl Server {
    pub fn start(answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Self {
        Self::of(Plan::default(), answer)
    }
    pub fn of(plan: Plan, answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Self {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let of_authority = KeyPair::generate_for(plan.authority).unwrap();
        let root = params.self_signed(&of_authority).unwrap().der().clone();
        let issuer = Issuer::new(params, of_authority);

        let own = KeyPair::generate_for(plan.key).unwrap();
        let mut params = CertificateParams::new(plan.names).unwrap();
        if plan.expired {
            params.not_after = date_time_ymd(2001, 1, 1);
            params.not_before = date_time_ymd(2000, 1, 1);
        }
        let certificate = params.signed_by(&own, &issuer).unwrap().der().clone();
        let mut provider = aws_lc_rs::default_provider();
        provider.kx_groups = plan.groups;
        let config = ServerConfig::builder_with_provider(provider.into())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![certificate],
                PrivatePkcs8KeyDer::from(own.serialize_der()).into(),
            )
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (config, answer) = (Arc::new(config), Arc::new(answer));
        let seen = Arc::<Mutex<Vec<Seen>>>::default();
        let connections = Arc::<AtomicUsize>::default();
        let (log, count) = (seen.clone(), connections.clone());
        thread::spawn(move || {
            for tcp in listener.incoming() {
                count.fetch_add(1, Relaxed);
                let (config, answer, log) = (config.clone(), answer.clone(), log.clone());
                thread::spawn(move || {
                    let tls = ServerConnection::new(config).unwrap();
                    serve(StreamOwned::new(tls, tcp.unwrap()), &log, &*answer)
                });
            }
        });
        Self { port, root, seen, connections }
    }
    pub fn origin(&self) -> String {
        format!("https://127.0.0.1:{}", self.port)
    }
    /// The settings of a client that trusts this server.
    pub fn settings(&self) -> Settings {
        Settings { authorities: vec![self.root.clone()], ..Settings::default() }
    }
    pub fn https(&self, settings: &Settings) -> Https {
        self.device(TOKEN, settings)
    }
    pub fn device(&self, token: &str, settings: &Settings) -> Https {
        let token = Token::new(token.to_owned()).unwrap();
        Https::new(&format!("{}/api/agora", self.origin()), &token, settings).unwrap()
    }
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    pub fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

/// `None` once the client is gone, or never agreed on keys.
fn serve(
    mut tls: StreamOwned<ServerConnection, TcpStream>,
    log: &Mutex<Vec<Seen>>,
    answer: &dyn Fn(&Seen) -> Reply,
) -> Option<()> {
    loop {
        let mut bytes = vec![];
        let mut part = [0; 4096];
        let head = loop {
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
            match tls.read(&mut part).ok()? {
                0 => return None,
                n => bytes.extend_from_slice(&part[..n]),
            }
        };
        let mut body = bytes.split_off(head);
        let head = String::from_utf8(bytes).unwrap();
        let mut line = head.split(' ');
        let mut seen = Seen {
            method: line.next().unwrap().to_owned(),
            path: line.next().unwrap().to_owned(),
            head: head.clone(),
            body: vec![],
            at: Instant::now(),
            group: tls.conn.negotiated_key_exchange_group().unwrap().name(),
        };
        let length = seen.header("content-length").map_or(0, |n| n.parse().unwrap());
        while body.len() < length {
            match tls.read(&mut part).ok()? {
                0 => return None,
                n => body.extend_from_slice(&part[..n]),
            }
        }
        seen.body = body;
        log.lock().unwrap().push(seen.clone());
        match answer(&seen) {
            Reply::Whole(bytes) => tls.write_all(&bytes).ok()?,
            Reply::Cut(bytes) => {
                tls.write_all(&bytes).ok()?;
                return None;
            }
            Reply::Silent(time) => {
                thread::sleep(time);
                return None;
            }
        }
    }
}
