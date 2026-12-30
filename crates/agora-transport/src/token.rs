use crate::Invalid;
use bytes::Bytes;
use std::fmt;
use ureq::http::HeaderValue;
use zeroize::Zeroizing;

const PREFIX: &str = "iag_";

/// The token of a device. It shows itself only to `expose`, and erases itself.
#[derive(Clone)]
pub struct Token(Zeroizing<String>);

/// The characters of tokens and codes: nothing to escape in a header or an address.
pub(crate) fn is_opaque(text: &str) -> bool {
    (1..=256).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Token {
    pub fn new(text: impl Into<Zeroizing<String>>) -> Result<Self, Invalid> {
        let text = text.into();
        if text.strip_prefix(PREFIX).is_some_and(is_opaque) {
            Ok(Self(text))
        } else {
            Err(Invalid("this is not the token of a device"))
        }
    }

    /// The token itself, for the vault of the host.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Every request shares this one copy, erased with the last of them.
    pub(crate) fn header(&self) -> HeaderValue {
        const SCHEME: &str = "Bearer ";
        let mut text = Zeroizing::new(String::with_capacity(SCHEME.len() + self.0.len()));
        text.push_str(SCHEME);
        text.push_str(&self.0);
        let mut value = HeaderValue::from_maybe_shared(Bytes::from_owner(text))
            .expect("letters, digits, `-` and `_`");
        value.set_sensitive(true);
        value
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(hidden)")
    }
}
