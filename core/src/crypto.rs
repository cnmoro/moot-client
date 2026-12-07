//! Moot cryptography. Primitives compatible with libsodium (for the web app):
//!
//! | Use | Primitive |
//! |---|---|
//! | subkey derivation | HKDF-SHA256(ikm = room key, salt = empty, info = label) |
//! | messages and metadata | XChaCha20-Poly1305 (IETF), random 24-byte nonce as prefix |
//! | files | XChaCha20-Poly1305 in 64 KiB chunks (see [`seal_file`]) |
//! | signatures | Ed25519 |

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signer, Verifier};
use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::{b64, Error, Result};

pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 24;
pub const TAG_LEN: usize = 16;

/// HKDF labels.
pub const INFO_MSG: &[u8] = b"moot/v1/msg";
pub const INFO_META: &[u8] = b"moot/v1/meta";

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    OsRng.fill_bytes(&mut b);
    b
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256(data))
}

/// Room key (K). It goes in the link fragment: `#k=<base64url>`.
#[derive(Clone)]
pub struct RoomKey([u8; KEY_LEN]);

impl RoomKey {
    pub fn generate() -> Self {
        Self(random_bytes())
    }
    pub fn from_bytes(b: [u8; KEY_LEN]) -> Self {
        Self(b)
    }
    pub fn from_b64(s: &str) -> Result<Self> {
        Ok(Self(b64::dec_array(s)?))
    }
    pub fn to_b64(&self) -> String {
        b64::enc(self.0)
    }
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    pub fn subkey(&self, info: &[u8]) -> [u8; KEY_LEN] {
        let hk = Hkdf::<Sha256>::new(None, &self.0);
        let mut out = [0u8; KEY_LEN];
        hk.expand(info, &mut out).expect("valid length for HKDF");
        out
    }

    /// Encrypts a message payload. `aad` = [`crate::proto::Header::aad`].
    pub fn seal_message(&self, aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        seal(&self.subkey(INFO_MSG), aad, plaintext)
    }
    pub fn open_message(&self, aad: &[u8], data: &[u8]) -> Result<Vec<u8>> {
        open(&self.subkey(INFO_MSG), aad, data)
    }

    /// Encrypts metadata (room title, invite label, member profile).
    /// AAD = "moot/v1/meta/" + context + room_id (16 bytes).
    pub fn seal_meta(&self, context: &str, room_id: &uuid::Uuid, plaintext: &[u8]) -> Vec<u8> {
        seal(&self.subkey(INFO_META), &meta_aad(context, room_id), plaintext)
    }
    pub fn open_meta(&self, context: &str, room_id: &uuid::Uuid, data: &[u8]) -> Result<Vec<u8>> {
        open(&self.subkey(INFO_META), &meta_aad(context, room_id), data)
    }
}

/// Metadata contexts.
pub mod meta_ctx {
    pub const ROOM: &str = "room";
    pub const INVITE: &str = "invite";
    pub const PROFILE: &str = "profile";
}

pub fn meta_aad(context: &str, room_id: &uuid::Uuid) -> Vec<u8> {
    let mut v = b"moot/v1/meta/".to_vec();
    v.extend_from_slice(context.as_bytes());
    v.extend_from_slice(room_id.as_bytes());
    v
}

/// nonce (24) || ciphertext+tag
pub fn seal(key: &[u8; KEY_LEN], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    seal_with_nonce(key, &random_bytes(), aad, plaintext)
}

/// Same as [`seal`], with an explicit nonce (test vectors only).
pub fn seal_with_nonce(key: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let ct = cipher
        .encrypt(XNonce::from_slice(nonce), Payload { msg: plaintext, aad })
        .expect("encryption does not fail");
    let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ct);
    out
}

pub fn open(key: &[u8; KEY_LEN], aad: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < NONCE_LEN + TAG_LEN {
        return Err(Error::Decrypt);
    }
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt(XNonce::from_slice(&data[..NONCE_LEN]), Payload { msg: &data[NONCE_LEN..], aad })
        .map_err(|_| Error::Decrypt)
}

// ---------------------------------------------------------------- files

pub const FILE_CHUNK: usize = 64 * 1024;
const FILE_MAGIC: &[u8; 6] = b"MOOTF1";

/// Format: "MOOTF1" || prefix (16 random bytes) || chunks.
/// Chunk i: XChaCha20-Poly1305(file key, nonce = prefix || u32be(i) || u32be(last ? 1 : 0)),
/// no AAD, over up to 64 KiB of plaintext. The last-chunk flag in the nonce prevents truncation.
pub fn seal_file(key: &[u8; KEY_LEN], data: &[u8]) -> Vec<u8> {
    seal_file_with_prefix(key, &random_bytes(), data)
}

/// Same as [`seal_file`], with an explicit prefix (test vectors only).
pub fn seal_file_with_prefix(key: &[u8; KEY_LEN], prefix: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let prefix = *prefix;
    let mut out = Vec::with_capacity(22 + data.len() + (data.len() / FILE_CHUNK + 1) * TAG_LEN);
    out.extend_from_slice(FILE_MAGIC);
    out.extend_from_slice(&prefix);
    let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(FILE_CHUNK).collect() };
    let n = chunks.len();
    for (i, chunk) in chunks.into_iter().enumerate() {
        let nonce = file_nonce(&prefix, i as u32, i + 1 == n);
        let ct = cipher.encrypt(XNonce::from_slice(&nonce), chunk).expect("encryption does not fail");
        out.extend_from_slice(&ct);
    }
    out
}

pub fn open_file(key: &[u8; KEY_LEN], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < 22 + TAG_LEN || &data[..6] != FILE_MAGIC {
        return Err(Error::Decrypt);
    }
    let cipher = XChaCha20Poly1305::new(key.into());
    let prefix: [u8; 16] = data[6..22].try_into().unwrap();
    let body = &data[22..];
    let chunks: Vec<&[u8]> = body.chunks(FILE_CHUNK + TAG_LEN).collect();
    let n = chunks.len();
    let mut out = Vec::with_capacity(body.len());
    for (i, chunk) in chunks.into_iter().enumerate() {
        let nonce = file_nonce(&prefix, i as u32, i + 1 == n);
        let pt = cipher.decrypt(XNonce::from_slice(&nonce), chunk).map_err(|_| Error::Decrypt)?;
        out.extend_from_slice(&pt);
    }
    Ok(out)
}

fn file_nonce(prefix: &[u8; 16], index: u32, last: bool) -> [u8; NONCE_LEN] {
    let mut n = [0u8; NONCE_LEN];
    n[..16].copy_from_slice(prefix);
    n[16..20].copy_from_slice(&index.to_be_bytes());
    n[20..24].copy_from_slice(&(last as u32).to_be_bytes());
    n
}

// ---------------------------------------------------------------- signatures

pub struct SigningKey(ed25519_dalek::SigningKey);

impl SigningKey {
    pub fn generate() -> Self {
        Self(ed25519_dalek::SigningKey::generate(&mut OsRng))
    }
    pub fn from_b64(s: &str) -> Result<Self> {
        Ok(Self(ed25519_dalek::SigningKey::from_bytes(&b64::dec_array(s)?)))
    }
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(ed25519_dalek::SigningKey::from_bytes(&seed))
    }
    pub fn to_b64(&self) -> String {
        b64::enc(self.0.to_bytes())
    }
    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }
    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        self.0.sign(msg).to_bytes()
    }
}

// ---------------------------------------------------------------- vault (sealed box)

/// Seals data to a vault's X25519 public key (compatible with libsodium's crypto_box_seal).
/// The owner's CLI uses it to wrap the key of a room it creates (moot new).
pub fn seal_to_vault(public: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let pk: [u8; 32] = public.try_into().map_err(|_| Error::Length("vault public key"))?;
    crypto_box::PublicKey::from(pk).seal(&mut OsRng, data).map_err(|_| Error::Decrypt)
}

/// Opens a sealed box (tests and tools only; the browser opens it with libsodium).
pub fn open_from_vault(secret: &[u8; 32], data: &[u8]) -> Result<Vec<u8>> {
    crypto_box::SecretKey::from(*secret).unseal(data).map_err(|_| Error::Decrypt)
}

/// Generates a vault key pair (secret, public). Tests only.
pub fn vault_keypair() -> ([u8; 32], [u8; 32]) {
    let sk = crypto_box::SecretKey::generate(&mut OsRng);
    (sk.to_bytes(), *sk.public_key().as_bytes())
}

pub fn verify(public: &[u8], msg: &[u8], sig: &[u8]) -> Result<()> {
    let pk: [u8; 32] = public.try_into().map_err(|_| Error::Length("public key"))?;
    let sig: [u8; 64] = sig.try_into().map_err(|_| Error::Length("signature"))?;
    let vk = ed25519_dalek::VerifyingKey::from_bytes(&pk).map_err(|_| Error::Signature)?;
    vk.verify(msg, &ed25519_dalek::Signature::from_bytes(&sig)).map_err(|_| Error::Signature)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_roundtrip_and_tamper() {
        let k = RoomKey::generate();
        let ct = k.seal_message(b"aad", b"ola");
        assert_eq!(k.open_message(b"aad", &ct).unwrap(), b"ola");
        assert!(k.open_message(b"outro", &ct).is_err());
        let other = RoomKey::generate();
        assert!(other.open_message(b"aad", &ct).is_err());
    }

    #[test]
    fn meta_bound_to_context_and_room() {
        let k = RoomKey::generate();
        let r1 = uuid::Uuid::new_v4();
        let r2 = uuid::Uuid::new_v4();
        let ct = k.seal_meta(meta_ctx::ROOM, &r1, b"x");
        assert!(k.open_meta(meta_ctx::ROOM, &r1, &ct).is_ok());
        assert!(k.open_meta(meta_ctx::PROFILE, &r1, &ct).is_err());
        assert!(k.open_meta(meta_ctx::ROOM, &r2, &ct).is_err());
    }

    #[test]
    fn file_roundtrip_sizes_and_truncation() {
        let key: [u8; 32] = random_bytes();
        for size in [0usize, 1, FILE_CHUNK - 1, FILE_CHUNK, FILE_CHUNK + 1, 3 * FILE_CHUNK + 7] {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let ct = seal_file(&key, &data);
            assert_eq!(open_file(&key, &ct).unwrap(), data, "size {size}");
        }
        let data = vec![7u8; 3 * FILE_CHUNK];
        let ct = seal_file(&key, &data);
        let truncated = &ct[..22 + 2 * (FILE_CHUNK + TAG_LEN)];
        assert!(open_file(&key, truncated).is_err(), "truncation must fail");
    }

    #[test]
    fn vault_seal_roundtrip() {
        let (sk, pk) = vault_keypair();
        let ct = seal_to_vault(&pk, b"chave").unwrap();
        assert_eq!(ct.len(), 32 + 16 + 5);
        assert_eq!(open_from_vault(&sk, &ct).unwrap(), b"chave");
        let (sk2, _) = vault_keypair();
        assert!(open_from_vault(&sk2, &ct).is_err());
    }

    #[test]
    fn signatures() {
        let sk = SigningKey::generate();
        let sig = sk.sign(b"m");
        assert!(verify(&sk.public(), b"m", &sig).is_ok());
        assert!(verify(&sk.public(), b"n", &sig).is_err());
        let sk2 = SigningKey::from_b64(&sk.to_b64()).unwrap();
        assert_eq!(sk2.public(), sk.public());
    }
}
