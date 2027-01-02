//! Two fixed routes, an independent private TLS root and no home credentials.
use crate::{Failure, Invalid, Settings, link::Link, pki_types::CertificateDer};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Challenge {
    challenge: String,
}

/// One explicitly configured, private shared channel service. Use an address
/// and a trust anchor confirmed out of band by the local operator. Do not
/// take them from an invitation, a note or an HTTP response.
pub struct SharedHttps(Link);

impl SharedHttps {
    pub fn new(address: &str, root: CertificateDer<'static>) -> Result<Self, Invalid> {
        let settings = Settings {
            authorities: vec![root],
            answer: Duration::from_secs(45),
            ..Settings::default()
        };
        Ok(Self(Link::private(address, &settings)?))
    }

    pub fn challenge(&self) -> Result<[u8; 32], Failure> {
        let (status, data) = self.0.send("POST", "/challenge", Some(&[]))?;
        let invalid = Failure::Foreign("invalid shared challenge");
        if status != 200 {
            return Err(invalid);
        }
        let value: Challenge = serde_json::from_slice(&data).map_err(|_| invalid.clone())?;
        STANDARD.decode(value.challenge).ok().and_then(|v| v.try_into().ok()).ok_or(invalid)
    }

    /// Submit the signed request exactly once. A transport failure leaves
    /// the outcome uncertain. Recheck status before preparing a new attempt.
    pub fn operate(&self, signed: &[u8]) -> Result<(u16, Vec<u8>), Failure> {
        let (status, mut body) = self.0.send("POST", "/operate", Some(signed))?;
        if !matches!(status, 200 | 400 | 403 | 409 | 503) {
            return Err(Failure::Foreign("unexpected shared operation response"));
        }
        Ok((status, std::mem::take(&mut *body)))
    }
}
