//! All binary data in the API and in links uses base64url without padding.
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;

pub fn enc(data: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

pub fn dec(s: &str) -> crate::Result<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .map_err(|_| crate::Error::Base64)
}

pub fn dec_array<const N: usize>(s: &str) -> crate::Result<[u8; N]> {
    dec(s)?.try_into().map_err(|_| crate::Error::Length("array"))
}

/// serde helper: Vec<u8> <-> base64url
pub mod serde_bytes {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::enc(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        super::dec(&s).map_err(serde::de::Error::custom)
    }
}

/// serde helper: Option<Vec<u8>> <-> base64url | null
pub mod serde_opt_bytes {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(b) => s.serialize_some(&super::enc(b)),
            None => s.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        let s: Option<String> = Option::deserialize(d)?;
        s.map(|s| super::dec(&s).map_err(serde::de::Error::custom)).transpose()
    }
}
