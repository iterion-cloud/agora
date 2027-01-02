//! TLS 1.3 alone, a hybrid key exchange first, and the group that was really agreed on.

use crate::{Invalid, Settings};
use rustls::{
    ClientConfig, ClientConnection, NamedGroup, RootCertStore, SignatureScheme, StreamOwned,
    client::{KeyShareSelection, KeyShareSelector, Resumption},
    crypto::{
        SupportedKxGroup, WebPkiSupportedAlgorithms,
        aws_lc_rs::{self, cipher_suite, kx_group},
    },
    pki_types::{ServerName, SignatureVerificationAlgorithm, alg_id},
};
use std::{
    fmt,
    io::{self, ErrorKind, Read, Write},
    sync::{Arc, LazyLock, Mutex, PoisonError},
};
use ureq::{
    Error,
    unversioned::transport::{
        Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport,
        TransportAdapter,
        time::{Duration, Instant},
    },
};
use zeroize::Zeroize;

type Algorithm = &'static dyn SignatureVerificationAlgorithm;
struct Signatures {
    all: Vec<Algorithm>,
    mapping: Vec<(SignatureScheme, &'static [Algorithm])>,
}
impl Signatures {
    /// Those of AWS-LC without Ed25519, whose curve is weakened, nor P-256 unless asked.
    fn new(p256: bool) -> Self {
        let WebPkiSupportedAlgorithms { all, mapping } =
            aws_lc_rs::default_provider().signature_verification_algorithms;
        let key = |a: &Algorithm| {
            let id = a.public_key_alg_id();
            id != alg_id::ED25519 && (p256 || id != alg_id::ECDSA_P256)
        };
        let scheme = |s: SignatureScheme| {
            s != SignatureScheme::ED25519 && (p256 || s != SignatureScheme::ECDSA_NISTP256_SHA256)
        };
        Self {
            all: all.iter().copied().filter(key).collect(),
            mapping: mapping.iter().copied().filter(|(s, _)| scheme(*s)).collect(),
        }
    }
    fn get(&'static self) -> WebPkiSupportedAlgorithms {
        WebPkiSupportedAlgorithms { all: &self.all, mapping: &self.mapping }
    }
}
static STRONG: LazyLock<Signatures> = LazyLock::new(|| Signatures::new(false));
static WITH_P256: LazyLock<Signatures> = LazyLock::new(|| Signatures::new(true));

/// Sends a key share for the strongest group alone. A server may take any group that came
/// with a share: a second one would let it settle for less. The others cost a round trip.
#[derive(Debug)]
struct StrongestAlone;
impl KeyShareSelector for StrongestAlone {
    fn select_key_shares(
        &self,
        _: Option<usize>,
        _: &[&'static dyn SupportedKxGroup],
    ) -> KeyShareSelection {
        KeyShareSelection::new().with(0)
    }
}

fn config(settings: &Settings, private_only: bool) -> Result<ClientConfig, Invalid> {
    let mut provider = aws_lc_rs::default_provider();
    provider.cipher_suites =
        vec![cipher_suite::TLS13_AES_256_GCM_SHA384, cipher_suite::TLS13_CHACHA20_POLY1305_SHA256];
    provider.kx_groups = vec![kx_group::SECP384R1MLKEM1024, kx_group::X25519MLKEM768];
    if private_only {
        provider.kx_groups = vec![kx_group::SECP384R1MLKEM1024];
        provider.cipher_suites = vec![cipher_suite::TLS13_AES_256_GCM_SHA384];
    } else if settings.accept_classical_key_exchange {
        provider.kx_groups.push(kx_group::SECP384R1);
    }
    let signatures = if settings.accept_p256_certificates { &WITH_P256 } else { &STRONG };
    provider.signature_verification_algorithms = signatures.get();

    let mut roots = if private_only {
        RootCertStore::empty()
    } else {
        RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() }
    };
    for authority in &settings.authorities {
        roots.add(authority.clone()).map_err(|_| Invalid("a private authority is unreadable"))?;
    }
    let mut config = ClientConfig::builder_with_provider(provider.into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| Invalid("TLS 1.3 is missing from this build"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.kx_selector = &StrongestAlone;
    // A session that resumes does not look at the certificate again.
    config.resumption = Resumption::disabled();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Opens TLS on the connection it is given.
#[derive(Debug)]
pub(crate) struct Tls {
    config: Arc<ClientConfig>,
    agreed: Arc<Mutex<Option<NamedGroup>>>,
}
impl Tls {
    pub fn new(settings: &Settings, private_only: bool) -> Result<Self, Invalid> {
        Ok(Self { config: config(settings, private_only)?.into(), agreed: Arc::default() })
    }
    /// Where each request writes the group of the connection that carries it.
    pub fn agreed(&self) -> Arc<Mutex<Option<NamedGroup>>> {
        self.agreed.clone()
    }
}
impl<In: Transport> Connector<In> for Tls {
    type Out = Secured;
    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Secured>, Error> {
        let Some(tcp) = chained else { return Ok(None) };
        let host = details.uri.host().unwrap_or_default();
        let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
        let name = ServerName::try_from(host.to_owned())
            .map_err(|_| Error::Tls("the address names no server"))?;
        let mut conn =
            ClientConnection::new(self.config.clone(), name).map_err(io::Error::other)?;

        // One limit for reaching the server and for agreeing on keys.
        let mut timeout = details.timeout;
        if let (Duration::Exact(limit), Instant::Exact(from), Instant::Exact(now)) =
            (timeout.after, details.now, (details.current_time)())
        {
            timeout.after = Duration::Exact(limit.saturating_sub(now - from));
        }
        let mut sock = TransportAdapter::new(tcp.boxed(), details.current_time.clone());
        sock.set_timeout(timeout);
        conn.complete_io(&mut sock)?;

        let config = details.config;
        let buffers = LazyBuffers::new(config.input_buffer_size(), config.output_buffer_size());
        let agreed = self.agreed.clone();
        Ok(Some(Secured { buffers, stream: StreamOwned { conn, sock }, agreed }))
    }
}

/// A connection whose buffers forget what they carried: the token goes through them.
pub(crate) struct Secured {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
    agreed: Arc<Mutex<Option<NamedGroup>>>,
}
impl Transport for Secured {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }
    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        self.stream.sock.set_timeout(timeout);
        // The group of the connection that carries this request, new or not.
        *self.agreed.lock().unwrap_or_else(PoisonError::into_inner) =
            self.stream.conn.negotiated_key_exchange_group().map(|group| group.name());
        let output = &mut self.buffers.output()[..amount];
        // The flush gives the error that a write may keep for the next call.
        let sent = self.stream.write_all(output).and_then(|()| self.stream.flush());
        output.zeroize();
        Ok(sent?)
    }
    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        self.stream.sock.set_timeout(timeout);
        let read = self.stream.read(self.buffers.input_append_buf());
        // TLS tells a connection that broke from one that ended. `ureq` takes these three
        // kinds for the end of an answer without a length.
        let amount = read.map_err(|e| match e.kind() {
            ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionAborted
            | ErrorKind::ConnectionReset => io::Error::other(e),
            _ => e,
        })?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }
    fn is_open(&mut self) -> bool {
        let tcp = self.stream.sock.get_mut();
        // What was read ahead and that nobody asked for would answer the next request.
        tcp.buffers().input().is_empty() && tcp.is_open()
    }
    fn is_tls(&self) -> bool {
        true
    }
}
impl Drop for Secured {
    fn drop(&mut self) {
        let left = self.buffers.input().len();
        self.buffers.input_consume(left);
        self.buffers.input_append_buf().zeroize();
    }
}
impl fmt::Debug for Secured {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secured")
    }
}
