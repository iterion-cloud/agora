//! One request to a relay and its answer, whatever carries them.

use std::time::Duration;

/// A larger answer is not one of a relay.
const ANSWER_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub method: &'a str,
    /// What follows the address of the relay.
    pub path: &'a str,
    /// The whole `Authorization` header.
    pub authorization: Option<&'a str>,
    pub body: Option<&'a [u8]>,
}

#[derive(Clone, Debug)]
pub struct Answer {
    pub status: u16,
    /// The `Retry-After` header.
    pub retry_after: Option<String>,
    pub body: Vec<u8>,
}

pub trait Wire: Sync {
    /// Fails only when no answer came.
    fn send(&self, request: &Request) -> Result<Answer, String>;
}

/// A relay at an address, over HTTP.
pub struct Http {
    agent: ureq::Agent,
    address: String,
}

impl Http {
    pub fn new(address: &str) -> Result<Self, String> {
        if !address.starts_with("http://") {
            return Err(
                "the address starts with http://: this program runs beside the relay".into()
            );
        }
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(120)))
            .build();
        Ok(Self { agent: config.into(), address: address.trim_end_matches('/').to_owned() })
    }
}

impl Wire for Http {
    fn send(&self, r: &Request) -> Result<Answer, String> {
        let failed = |e: &dyn std::fmt::Display| format!("{} {}: {e}", r.method, r.path);
        let mut request = ureq::http::Request::builder()
            .method(r.method)
            .uri(format!("{}{}", self.address, r.path));
        if let Some(authorization) = r.authorization {
            request = request.header("authorization", authorization);
        }
        let answer = match r.body {
            Some(body) => {
                let request = request.header("content-type", "application/json").body(body);
                self.agent.run(request.map_err(|e| failed(&e))?)
            }
            None => self.agent.run(request.body(()).map_err(|e| failed(&e))?),
        };
        let mut answer = answer.map_err(|e| failed(&e))?;
        let retry_after = answer.headers().get("retry-after");
        let retry_after = retry_after.and_then(|v| v.to_str().ok()).map(str::to_owned);
        let body = answer.body_mut().with_config().limit(ANSWER_BYTES).read_to_vec();
        Ok(Answer {
            status: answer.status().as_u16(),
            retry_after,
            body: body.map_err(|e| failed(&e))?,
        })
    }
}
