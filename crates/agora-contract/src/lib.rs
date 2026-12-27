//! The formats of Agora. This crate opens no connection and encrypts nothing:
//! it says what the bytes mean, and refuses the ones that mean nothing.
//!
//! Every rule here has a vector in `vectors/`, and every JSON document has a
//! schema in `schemas/`. The prose is in `docs/`.

pub mod claims;
pub mod config;
pub mod directory;
mod encode;
pub mod frame;
pub mod harness;
pub mod ids;
mod json;
pub mod message;
pub mod policy;
pub mod relay;

pub use encode::Fields;
pub use json::{DEPTH, Malformed};

/// Reads an optional field that may be absent but never `null`, so that the
/// types and the schemas agree.
fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}
