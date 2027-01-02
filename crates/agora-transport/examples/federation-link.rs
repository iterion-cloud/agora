//! Test pipe for an ephemeral loopback service. Accept no host credentials.
use agora_transport::SharedHttps;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    port: u16,
    root: String,
}

fn exchange() -> Option<()> {
    let mut lines = io::stdin().lock().lines();
    let service: Service = serde_json::from_str(&lines.next()?.ok()?).ok()?;
    let root = STANDARD.decode(service.root).ok()?;
    let link =
        SharedHttps::new(&format!("https://127.0.0.1:{}", service.port), root.into()).ok()?;
    let nonce = link.challenge().ok()?;
    let mut out = io::stdout().lock();
    writeln!(out, "{}", STANDARD.encode(nonce)).ok()?;
    out.flush().ok()?;
    let signed = lines.next()?.ok()?;
    let (status, body) = link.operate(signed.as_bytes()).ok()?;
    if status != 200 {
        return None;
    }
    out.write_all(&body).ok()?;
    out.flush().ok()
}

fn main() {
    if exchange().is_none() {
        std::process::exit(1);
    }
}
