use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chacha20poly1305::aead::rand_core::RngCore;
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use thiserror::Error;

const V1_PREFIX: &str = "v1:xchacha20poly1305:";
const NONCE_LEN: usize = 24;

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("invalid key length (expected 32 bytes)")]
    InvalidKeyLength,
    #[error("unsupported or malformed ciphertext format")]
    InvalidFormat,
    #[error("encryption failed")]
    EncryptFailed,
    #[error("decryption failed (wrong key or tampered ciphertext)")]
    DecryptFailed,
    #[error("password length must be between 10 and 128 characters")]
    InvalidPasswordLength,
    #[error("password hashing failed")]
    PasswordHashFailed,
}

/// 256-bit symmetric master key for application-level secret encryption (tokens, webhook secrets).
/// Uses versioned envelopes (`v1:xchacha20poly1305:<base64>`) for crypto agility.
#[derive(Clone)]
pub struct SecretKey([u8; 32]);

impl SecretKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn from_hex(raw: &str) -> Result<Self, CryptoError> {
        let decoded = hex::decode(raw.trim()).map_err(|_| CryptoError::InvalidKeyLength)?;
        let arr: [u8; 32] = decoded
            .try_into()
            .map_err(|_| CryptoError::InvalidKeyLength)?;
        Ok(Self(arr))
    }

    pub fn generate() -> Self {
        let key = XChaCha20Poly1305::generate_key(&mut OsRng);
        Self(key.into())
    }

    pub fn encrypt_string(&self, plaintext: &str) -> Result<String, CryptoError> {
        let cipher = XChaCha20Poly1305::new((&self.0).into());
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let ciphertext = cipher
            .encrypt(&nonce, plaintext.as_bytes())
            .map_err(|_| CryptoError::EncryptFailed)?;

        let mut combined = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        combined.extend_from_slice(nonce.as_slice());
        combined.extend_from_slice(&ciphertext);

        Ok(format!("{V1_PREFIX}{}", B64.encode(combined)))
    }

    pub fn decrypt_string(&self, envelope: &str) -> Result<String, CryptoError> {
        let b64 = envelope
            .strip_prefix(V1_PREFIX)
            .ok_or(CryptoError::InvalidFormat)?;
        let combined = B64.decode(b64).map_err(|_| CryptoError::InvalidFormat)?;
        if combined.len() <= NONCE_LEN {
            return Err(CryptoError::InvalidFormat);
        }

        let (nonce_bytes, ciphertext) = combined.split_at(NONCE_LEN);
        let cipher = XChaCha20Poly1305::new((&self.0).into());
        let plaintext = cipher
            .decrypt(XNonce::from_slice(nonce_bytes), ciphertext)
            .map_err(|_| CryptoError::DecryptFailed)?;

        String::from_utf8(plaintext).map_err(|_| CryptoError::DecryptFailed)
    }
}

/// Lowercase hex-encoded SHA-256 digest (used for content-addressed `BlobStorage`).
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

type HmacSha256 = Hmac<Sha256>;

/// Computes a lowercase hex HMAC-SHA256 signature for outbound webhooks and `ActionCallback`s.
pub fn sign_hmac_sha256(secret: &[u8], payload: &[u8]) -> String {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(payload);
    hex::encode(mac.finalize().into_bytes())
}

/// Constant-time verification of a hex-encoded HMAC-SHA256 signature.
pub fn verify_hmac_sha256(secret: &[u8], payload: &[u8], signature_hex: &str) -> bool {
    let Ok(sig_bytes) = hex::decode(signature_hex.trim()) else {
        return false;
    };
    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(payload);
    mac.verify_slice(&sig_bytes).is_ok()
}

/// Generates a 256-bit CSPRNG opaque bearer token with the given prefix (e.g. `nyar_sess_`).
/// Only the SHA-256 hash (`sha256_hex`) should ever be persisted in the database.
pub fn generate_prefixed_token(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    format!("{prefix}{}", hex::encode(bytes))
}

/// Hashes a user password with Argon2id and a unique 128-bit random salt (OWASP recommended).
/// Enforces length bounds (`10..=128`) to prevent weak passwords and CPU-exhaustion DoS.
pub fn hash_password(password: &str) -> Result<String, CryptoError> {
    let len = password.chars().count();
    if !(10..=128).contains(&len) {
        return Err(CryptoError::InvalidPasswordLength);
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| CryptoError::PasswordHashFailed)
}

/// Verifies a plaintext password against a stored PHC Argon2id hash in constant time.
pub fn verify_password(password: &str, phc_hash: &str) -> bool {
    let len = password.chars().count();
    if len == 0 || len > 128 {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aead_roundtrip_and_tamper_detection() {
        let key = SecretKey::generate();
        let envelope = key.encrypt_string("nyar_app_secret_123").expect("encrypt");
        assert!(envelope.starts_with(V1_PREFIX));

        let plain = key.decrypt_string(&envelope).expect("decrypt");
        assert_eq!(plain, "nyar_app_secret_123");

        // Wrong key must fail
        let other = SecretKey::generate();
        assert!(other.decrypt_string(&envelope).is_err());

        // Tampered byte must fail
        let mut tampered = envelope.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        assert!(key.decrypt_string(&tampered).is_err());
    }

    #[test]
    fn hmac_sign_and_verify() {
        let secret = b"webhook-secret";
        let payload = br#"{"action":"rollback"}"#;
        let sig = sign_hmac_sha256(secret, payload);
        assert!(verify_hmac_sha256(secret, payload, &sig));
        assert!(!verify_hmac_sha256(secret, b"tampered", &sig));
        assert!(!verify_hmac_sha256(b"wrong-secret", payload, &sig));
    }

    #[test]
    fn sha256_digest_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn argon2_password_hash_and_verify() {
        assert!(hash_password("short").is_err());
        let hash = hash_password("correct-horse-battery-staple").expect("hash");
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password("correct-horse-battery-staple", &hash));
        assert!(!verify_password("wrong-password-attempt", &hash));
    }

    #[test]
    fn prefixed_token_has_256_bits_entropy() {
        let t1 = generate_prefixed_token("nyar_sess_");
        let t2 = generate_prefixed_token("nyar_sess_");
        assert!(t1.starts_with("nyar_sess_"));
        assert_eq!(t1.len(), "nyar_sess_".len() + 64);
        assert_ne!(t1, t2);
    }
}
