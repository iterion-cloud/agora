//! The identifiers of Agora, drawn as its formats ask: 16 random bytes, in 32
//! lower-case hexadecimal digits, never given again.

use std::fmt;

use agora_contract::ids::{AgentId, DeviceId, LogId, MessageId, PersonId, RequestId};
use openmls_traits::random::OpenMlsRand;

/// The generator failed, so no identifier was drawn. One drawn by a generator
/// that failed is never handed out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drawn(String);

impl fmt::Display for Drawn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no identifier was drawn: {}", self.0)
    }
}

impl std::error::Error for Drawn {}

fn draw<P: OpenMlsRand>(rand: &P) -> Result<String, Drawn> {
    let bytes: [u8; 16] = rand.random_array().map_err(|why| Drawn(why.to_string()))?;
    let mut text = String::with_capacity(32);
    for byte in bytes {
        // Writing to a `String` cannot fail.
        fmt::Write::write_fmt(&mut text, format_args!("{byte:02x}")).expect("a String takes it");
    }
    Ok(text)
}

macro_rules! drawn {
    ($($name:ident => $of:ident),*) => {$(
        /// Draws an identifier: 16 bytes of the generator, never given again.
        pub fn $name<P: OpenMlsRand>(rand: &P) -> Result<$of, Drawn> {
            draw(rand).and_then(|text| $of::try_from(text).map_err(|why| Drawn(why.to_string())))
        }
    )*};
}

drawn! {
    log => LogId,
    device => DeviceId,
    request => RequestId,
    message => MessageId,
    person => PersonId,
    agent => AgentId
}
