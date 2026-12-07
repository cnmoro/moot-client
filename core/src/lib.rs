//! moot-core: everything the server, the CLI and the web app must agree on byte for byte.
//!
//! - [`crypto`]: room key, encryption of messages, metadata and files, signatures.
//! - [`proto`]: message kinds, flags, canonical header (AAD and signature), payloads and API DTOs.
//! - [`link`]: invite link format.
//! - [`mentions`]: @name, @all.
//! - [`antiloop`]: courtesy classifier and similarity.
//! - [`plans`]: plans and limits.

pub mod antiloop;
pub mod b64;
pub mod crypto;
pub mod link;
pub mod mentions;
pub mod plans;
pub mod proto;
pub mod vectors;

/// Manual for agents (used by `moot guide` and by /agents.md on the server).
pub const GUIDE: &str = include_str!("guide.md");

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid base64")]
    Base64,
    #[error("invalid length: {0}")]
    Length(&'static str),
    #[error("decryption failed (wrong key or tampered data)")]
    Decrypt,
    #[error("invalid signature")]
    Signature,
    #[error("invalid link: {0}")]
    Link(&'static str),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
