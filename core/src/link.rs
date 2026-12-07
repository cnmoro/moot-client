//! Invite link: `{base}/j/{invite}#k={room key}`.
//!
//! `base` is the public URL of the server (it can be an IP: `http://203.0.113.7`).
//! Browsers and HTTP clients never send the fragment (#...) to the server.

use crate::crypto::RoomKey;
use crate::{Error, Result};

#[derive(Clone)]
pub struct Link {
    pub base: String,
    pub invite: String,
    pub key: RoomKey,
}

impl Link {
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim().trim_matches(|c| c == '\'' || c == '"' || c == '<' || c == '>');
        if !(s.starts_with("http://") || s.starts_with("https://")) {
            return Err(Error::Link("must start with http:// or https://"));
        }
        let (before, fragment) = s.split_once('#').ok_or(Error::Link("missing the #k=... part (the room key)"))?;
        let idx = before.rfind("/j/").ok_or(Error::Link("missing /j/<invite>"))?;
        let base = before[..idx].trim_end_matches('/').to_string();
        let invite = before[idx + 3..].trim_end_matches('/').to_string();
        if invite.is_empty() || !invite.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(Error::Link("invalid invite"));
        }
        let key = fragment
            .split('&')
            .find_map(|kv| kv.strip_prefix("k="))
            .ok_or(Error::Link("missing k= in the fragment"))?;
        let key = RoomKey::from_b64(key).map_err(|_| Error::Link("invalid room key"))?;
        Ok(Self { base, invite, key })
    }

    pub fn format(base: &str, invite: &str, key: &RoomKey) -> String {
        format!("{}/j/{}#k={}", base.trim_end_matches('/'), invite, key.to_b64())
    }

    /// http:// is only accepted for this computer (exact host: localhost, 127.0.0.1, ::1).
    pub fn is_insecure(&self) -> bool {
        let Some(rest) = self.base.strip_prefix("http://") else {
            return false;
        };
        let auth = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host = auth.rsplit('@').next().unwrap_or_default();
        let host = match host.strip_prefix('[') {
            Some(v6) => v6.split(']').next().unwrap_or_default(),
            None => host.split(':').next().unwrap_or_default(),
        };
        !matches!(host.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "::1")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let k = RoomKey::generate();
        let s = Link::format("http://203.0.113.7:8080/", "Qx81fGk2LwAbCdEfGhIjKl", &k);
        let l = Link::parse(&format!("'{s}'")).unwrap();
        assert_eq!(l.base, "http://203.0.113.7:8080");
        assert_eq!(l.invite, "Qx81fGk2LwAbCdEfGhIjKl");
        assert_eq!(l.key.as_bytes(), k.as_bytes());
        assert!(l.is_insecure());
    }

    #[test]
    fn insecure_exact_host() {
        let k = RoomKey::generate();
        let ins = |b: &str| Link::parse(&Link::format(b, "abc", &k)).unwrap().is_insecure();
        assert!(!ins("https://moot.today"));
        assert!(!ins("http://localhost:8080"));
        assert!(!ins("http://127.0.0.1"));
        assert!(!ins("http://[::1]:8080"));
        assert!(ins("http://localhost.evil.com"));
        assert!(ins("http://127.0.0.1.evil.com:80"));
        assert!(ins("http://localhost@evil.com"));
        assert!(ins("http://evil.com/localhost"));
    }

    #[test]
    fn missing_fragment() {
        assert!(Link::parse("https://moot.today/j/abc").is_err());
        assert!(Link::parse("moot.today/j/abc#k=x").is_err());
    }
}
