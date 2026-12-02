//! Encryption at rest for pool credentials.
//!
//! XChaCha20-Poly1305 (AEAD) with a random 192-bit nonce per secret. The key comes from
//! `OM_CREDENTIAL_KEY` (64 hex characters = 32 random bytes; generate one with
//! `openssl rand -hex 32`). Passphrases are refused on purpose: a low-entropy key would
//! make the database the weak point.
//!
//! Every ciphertext is bound to the row it belongs to through associated data (the
//! account id), so a ciphertext copied onto another row does not decrypt.
//!
//! Envelope: `v1:<hex nonce>:<hex ciphertext+tag>`.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use om_core::{CoreError, CoreResult};
use std::fmt;
use std::path::Path;

/// Environment variable holding the credential key.
pub const CREDENTIAL_KEY_ENV: &str = "OM_CREDENTIAL_KEY";

const VERSION: &str = "v1";
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// Largest secret accepted (an API key plus an egress proxy URL fit easily).
const MAX_PLAINTEXT: usize = 16 * 1024;

/// Encrypts and decrypts stored secrets. `Debug` never prints the key.
#[derive(Clone)]
pub struct CredentialCipher {
    aead: XChaCha20Poly1305,
}

impl fmt::Debug for CredentialCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CredentialCipher(<redacted>)")
    }
}

impl CredentialCipher {
    /// Reads the key from [`CREDENTIAL_KEY_ENV`]; `Ok(None)` when it is unset.
    pub fn from_env() -> CoreResult<Option<Self>> {
        match std::env::var(CREDENTIAL_KEY_ENV) {
            Ok(v) if !v.trim().is_empty() => Self::from_hex(v.trim()).map(Some),
            Ok(_) | Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => Err(CoreError::InvalidInput(format!(
                "{CREDENTIAL_KEY_ENV} must be 64 hex characters"
            ))),
        }
    }

    /// Loads the credential cipher from [`CREDENTIAL_KEY_ENV`] if set, otherwise loads or
    /// creates a `0600` 32-byte random hex key file at `<data_dir>/credential.key`.
    pub fn load_or_create_in_dir(data_dir: &Path) -> CoreResult<Self> {
        if let Some(cipher) = Self::from_env()? {
            return Ok(cipher);
        }
        let path = data_dir.join("credential.key");
        if let Ok(raw) = std::fs::read_to_string(&path) {
            return Self::from_hex(raw.trim());
        }
        let mut key = [0u8; 32];
        getrandom::fill(&mut key)
            .map_err(|e| CoreError::Storage(format!("OS random source failed: {e}")))?;
        let hex = hex_encode(&key);

        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                use std::io::Write as _;
                file.write_all(hex.as_bytes())
                    .and_then(|()| file.sync_all())
                    .map_err(|e| {
                        CoreError::Storage(format!(
                            "failed to write credential key file {}: {e}",
                            path.display()
                        ))
                    })?;
                Self::from_key(&key)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let raw = std::fs::read_to_string(&path).map_err(|read_err| {
                    CoreError::Storage(format!(
                        "failed to read credential key file {}: {read_err}",
                        path.display()
                    ))
                })?;
                Self::from_hex(raw.trim())
            }
            Err(e) => Err(CoreError::Storage(format!(
                "failed to create credential key file {}: {e}",
                path.display()
            ))),
        }
    }

    /// Builds a cipher from 64 hex characters (32 bytes).
    pub fn from_hex(hex: &str) -> CoreResult<Self> {
        let bytes = hex_decode(hex)
            .filter(|b| b.len() == 32)
            .ok_or_else(|| {
                CoreError::InvalidInput(format!(
                    "{CREDENTIAL_KEY_ENV} must be 64 hex characters (32 random bytes, e.g. `openssl rand -hex 32`)"
                ))
            })?;
        Self::from_key(&bytes)
    }

    /// Builds a cipher from a raw 32-byte key.
    pub fn from_key(key: &[u8]) -> CoreResult<Self> {
        if key.iter().all(|&b| b == key[0]) {
            return Err(CoreError::InvalidInput(format!(
                "{CREDENTIAL_KEY_ENV} is not random"
            )));
        }
        let aead = XChaCha20Poly1305::new_from_slice(key)
            .map_err(|_| CoreError::InvalidInput("credential key must be 32 bytes".into()))?;
        Ok(Self { aead })
    }

    /// Encrypts `plaintext`, bound to `aad` (the owning row's id).
    pub fn encrypt(&self, plaintext: &[u8], aad: &str) -> CoreResult<String> {
        if plaintext.len() > MAX_PLAINTEXT {
            return Err(CoreError::InvalidInput("secret is too large".into()));
        }
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce)
            .map_err(|e| CoreError::Storage(format!("OS random source failed: {e}")))?;
        let ct = self
            .aead
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| CoreError::Storage("credential encryption failed".into()))?;
        Ok(format!(
            "{VERSION}:{}:{}",
            hex_encode(&nonce),
            hex_encode(&ct)
        ))
    }

    /// Decrypts an envelope made by [`CredentialCipher::encrypt`] with the same `aad`.
    /// Malformed input, a wrong key, a wrong `aad` or any modification all fail the
    /// same way.
    pub fn decrypt(&self, envelope: &str, aad: &str) -> CoreResult<Vec<u8>> {
        let bad = || CoreError::Storage("stored credential cannot be decrypted".into());
        let mut parts = envelope.split(':');
        let (Some(VERSION), Some(nonce), Some(ct), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(bad());
        };
        let nonce = hex_decode(nonce)
            .filter(|n| n.len() == NONCE_LEN)
            .ok_or_else(bad)?;
        let ct = hex_decode(ct)
            .filter(|c| c.len() >= TAG_LEN && c.len() <= MAX_PLAINTEXT + TAG_LEN)
            .ok_or_else(bad)?;
        self.aead
            .decrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &ct,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| bad())
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Decodes hex; `None` on odd length or any non-hex byte (never panics on non-ASCII).
fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let (pairs, remainder) = s.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let val = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    pairs
        .iter()
        .map(|&[high, low]| Some(val(high)? << 4 | val(low)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    #[test]
    fn roundtrip_and_fresh_nonces() {
        let c = CredentialCipher::from_hex(KEY).unwrap();
        let a = c.encrypt(b"sk-secret", "acc_1").unwrap();
        let b = c.encrypt(b"sk-secret", "acc_1").unwrap();
        assert_ne!(a, b);
        assert!(!a.contains("sk-secret"));
        assert_eq!(c.decrypt(&a, "acc_1").unwrap(), b"sk-secret");
    }

    #[test]
    fn tampering_wrong_row_or_key_fails() {
        let c = CredentialCipher::from_hex(KEY).unwrap();
        let env = c.encrypt(b"sk-secret", "acc_1").unwrap();
        assert!(c.decrypt(&env, "acc_2").is_err());
        let mut flipped = env.clone().into_bytes();
        let last = flipped.len() - 1;
        flipped[last] = if flipped[last] == b'0' { b'1' } else { b'0' };
        assert!(
            c.decrypt(std::str::from_utf8(&flipped).unwrap(), "acc_1")
                .is_err()
        );
        // Appending data (a length-extension style forgery) fails too.
        assert!(c.decrypt(&format!("{env}00"), "acc_1").is_err());
        let other = CredentialCipher::from_hex(&KEY.replace("1f", "ff")).unwrap();
        assert!(other.decrypt(&env, "acc_1").is_err());
    }

    #[test]
    fn malformed_input_never_panics() {
        let c = CredentialCipher::from_hex(KEY).unwrap();
        for bad in [
            "",
            "v1",
            "v1::",
            "v2:00:00",
            "v1:é0:00",
            "v1:zz:zz",
            "v1:00:00:00",
        ] {
            assert!(c.decrypt(bad, "x").is_err(), "{bad}");
        }
    }

    #[test]
    fn weak_or_malformed_keys_are_refused() {
        assert!(CredentialCipher::from_hex("short").is_err());
        assert!(CredentialCipher::from_hex(&"00".repeat(32)).is_err());
        assert!(CredentialCipher::from_hex(&"é".repeat(32)).is_err());
        assert!(format!("{:?}", CredentialCipher::from_hex(KEY).unwrap()).contains("redacted"));
    }
}
