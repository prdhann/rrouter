use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use parking_lot::Mutex;
use rand::RngCore;
use rrouter_core::{Fault, GatewayResult};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use subtle::ConstantTimeEq;

const ENC_PREFIX: &str = "enc:";
const ENC_V2_PREFIX: &str = "enc:v2:";
const ENV_PREFIX: &str = "env:";

const ARGON2_M_COST_KIB: u32 = 19_456;
const ARGON2_T_COST: u32 = 2;
const ARGON2_P_COST: u32 = 1;
const KDF_CACHE_MAX_ENTRIES: usize = 512;

fn is_forbidden_secret_env(var_name: &str) -> bool {
    let trimmed = var_name.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return true;
    }
    trimmed.to_ascii_uppercase().starts_with("RROUTER_")
}

struct CipherInner {
    passphrase: String,
    legacy_key: [u8; 32],
    write_salt: [u8; 16],
    kdf_cache: Mutex<HashMap<[u8; 16], [u8; 32]>>,
}

#[derive(Clone)]
pub struct SecretCipher {
    inner: Option<Arc<CipherInner>>,
}

impl std::fmt::Debug for SecretCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretCipher")
            .field("enabled", &self.inner.is_some())
            .finish()
    }
}

fn derive_argon2id_key(passphrase: &str, salt: &[u8; 16]) -> GatewayResult<[u8; 32]> {
    let params = Params::new(ARGON2_M_COST_KIB, ARGON2_T_COST, ARGON2_P_COST, Some(32))
        .map_err(|_| Fault::internal("failed to initialize Argon2id KDF parameters"))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; 32];
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|_| Fault::internal("Argon2id key derivation failed"))?;
    Ok(out)
}

impl SecretCipher {
    pub fn from_env() -> Self {
        match std::env::var("RROUTER_MASTER_KEY") {
            Ok(raw) if !raw.trim().is_empty() => Self::from_passphrase(raw.trim()),
            _ => Self { inner: None },
        }
    }

    pub fn from_passphrase(passphrase: &str) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(passphrase.as_bytes());
        let digest = hasher.finalize();
        let mut legacy_key = [0u8; 32];
        legacy_key.copy_from_slice(&digest);

        let mut write_salt = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut write_salt);

        Self {
            inner: Some(Arc::new(CipherInner {
                passphrase: passphrase.to_string(),
                legacy_key,
                write_salt,
                kdf_cache: Mutex::new(HashMap::new()),
            })),
        }
    }

    pub fn disabled() -> Self {
        Self { inner: None }
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }

    pub fn is_legacy_v1_ref(secret_ref: &str) -> bool {
        let trimmed = secret_ref.trim();
        trimmed.starts_with(ENC_PREFIX) && !trimmed.starts_with(ENC_V2_PREFIX)
    }

    pub fn is_argon2_v2_ref(secret_ref: &str) -> bool {
        secret_ref.trim().starts_with(ENC_V2_PREFIX)
    }

    fn key_for_salt(&self, salt: &[u8; 16]) -> GatewayResult<[u8; 32]> {
        let inner = self.inner.as_ref().ok_or_else(|| {
            Fault::internal(
                "provider uses encrypted secret but RROUTER_MASTER_KEY is not configured",
            )
        })?;
        if let Some(&cached) = inner.kdf_cache.lock().get(salt) {
            return Ok(cached);
        }
        let derived = derive_argon2id_key(&inner.passphrase, salt)?;
        let mut cache = inner.kdf_cache.lock();
        if cache.len() >= KDF_CACHE_MAX_ENTRIES {
            cache.clear();
        }
        cache.insert(*salt, derived);
        Ok(derived)
    }

    pub fn encrypt(&self, plaintext: &str) -> GatewayResult<String> {
        let inner = self.inner.as_ref().ok_or_else(|| {
            Fault::bad_request(
                "encrypted secrets are disabled: set RROUTER_MASTER_KEY or use env:VAR_NAME",
            )
        })?;
        let salt = inner.write_salt;
        let key = self.key_for_salt(&salt)?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|_| Fault::internal("failed to initialize secret cipher"))?;
        let mut nonce_bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|_| Fault::internal("failed to encrypt secret"))?;
        let mut combined = Vec::with_capacity(16 + 12 + ciphertext.len());
        combined.extend_from_slice(&salt);
        combined.extend_from_slice(&nonce_bytes);
        combined.extend_from_slice(&ciphertext);
        Ok(format!("{ENC_V2_PREFIX}{}", B64.encode(combined)))
    }

    pub fn encrypt_legacy_v1(&self, plaintext: &str) -> GatewayResult<String> {
        let inner = self.inner.as_ref().ok_or_else(|| {
            Fault::bad_request(
                "encrypted secrets are disabled: set RROUTER_MASTER_KEY or use env:VAR_NAME",
            )
        })?;
        let cipher = Aes256Gcm::new_from_slice(&inner.legacy_key)
            .map_err(|_| Fault::internal("failed to initialize secret cipher"))?;
        let mut nonce_bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|_| Fault::internal("failed to encrypt secret"))?;
        let mut combined = Vec::with_capacity(12 + ciphertext.len());
        combined.extend_from_slice(&nonce_bytes);
        combined.extend_from_slice(&ciphertext);
        Ok(format!("{ENC_PREFIX}{}", B64.encode(combined)))
    }

    pub fn resolve(&self, secret_ref: &str) -> GatewayResult<Option<String>> {
        let trimmed = secret_ref.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if let Some(var_name) = trimmed.strip_prefix(ENV_PREFIX) {
            let var_name = var_name.trim();
            if is_forbidden_secret_env(var_name) {
                return Err(Fault::bad_request(format!(
                    "secret_ref cannot reference internal or invalid env var `{var_name}`"
                )));
            }
            let val = std::env::var(var_name).map_err(|_| {
                Fault::internal(format!("provider secret env var `{var_name}` is not set"))
            })?;
            return Ok(Some(val));
        }
        if let Some(encoded) = trimmed.strip_prefix(ENC_V2_PREFIX) {
            let combined = B64
                .decode(encoded.trim())
                .map_err(|_| Fault::internal("corrupted encrypted provider secret"))?;
            if combined.len() <= 28 {
                return Err(Fault::internal("corrupted encrypted provider secret"));
            }
            let mut salt = [0u8; 16];
            salt.copy_from_slice(&combined[..16]);
            let nonce_bytes = &combined[16..28];
            let ciphertext = &combined[28..];
            let key = self.key_for_salt(&salt)?;
            let cipher = Aes256Gcm::new_from_slice(&key)
                .map_err(|_| Fault::internal("failed to initialize secret cipher"))?;
            let plaintext = cipher
                .decrypt(Nonce::from_slice(nonce_bytes), ciphertext)
                .map_err(|_| {
                    Fault::internal("failed to decrypt provider secret (wrong master key?)")
                })?;
            let secret = String::from_utf8(plaintext)
                .map_err(|_| Fault::internal("decrypted secret is not valid UTF-8"))?;
            return Ok(Some(secret));
        }
        if let Some(encoded) = trimmed.strip_prefix(ENC_PREFIX) {
            let inner = self.inner.as_ref().ok_or_else(|| {
                Fault::internal(
                    "provider uses encrypted secret but RROUTER_MASTER_KEY is not configured",
                )
            })?;
            let combined = B64
                .decode(encoded.trim())
                .map_err(|_| Fault::internal("corrupted encrypted provider secret"))?;
            if combined.len() <= 12 {
                return Err(Fault::internal("corrupted encrypted provider secret"));
            }
            let (nonce_bytes, ciphertext) = combined.split_at(12);
            let cipher = Aes256Gcm::new_from_slice(&inner.legacy_key)
                .map_err(|_| Fault::internal("failed to initialize secret cipher"))?;
            let plaintext = cipher
                .decrypt(Nonce::from_slice(nonce_bytes), ciphertext)
                .map_err(|_| {
                    Fault::internal("failed to decrypt provider secret (wrong master key?)")
                })?;
            let secret = String::from_utf8(plaintext)
                .map_err(|_| Fault::internal("decrypted secret is not valid UTF-8"))?;
            return Ok(Some(secret));
        }
        Err(Fault::bad_request(
            "secret_ref must be empty, start with `env:`, or be stored via encrypted secret endpoint",
        ))
    }

    pub fn validate_ref(&self, secret_ref: &str) -> GatewayResult<()> {
        let trimmed = secret_ref.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        if trimmed.starts_with(ENV_PREFIX) {
            let var_name = trimmed.trim_start_matches(ENV_PREFIX).trim();
            if var_name.is_empty() {
                return Err(Fault::bad_request(
                    "env: secret reference requires a variable name",
                ));
            }
            if is_forbidden_secret_env(var_name) {
                return Err(Fault::bad_request(format!(
                    "secret_ref cannot reference internal or invalid env var `{var_name}`"
                )));
            }
            return Ok(());
        }
        if trimmed.starts_with(ENC_PREFIX) {
            if !self.is_enabled() {
                return Err(Fault::bad_request(
                    "encrypted secret requires RROUTER_MASTER_KEY to be set",
                ));
            }
            return Ok(());
        }
        Err(Fault::bad_request(
            "secret_ref must be `env:VAR_NAME`, `enc:...`, or empty",
        ))
    }
}

pub fn hash_secret(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    ab.ct_eq(bb).into()
}

pub fn generate_client_key() -> String {
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    format!("rr_live_{}", hex::encode(bytes))
}

pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let cipher = SecretCipher::from_passphrase("super-secret-master-key");
        let enc = cipher.encrypt("sk-test-12345").unwrap();
        assert!(enc.starts_with("enc:"));
        assert!(!enc.contains("sk-test-12345"));
        let dec = cipher.resolve(&enc).unwrap();
        assert_eq!(dec.as_deref(), Some("sk-test-12345"));
    }

    #[test]
    fn wrong_master_key_fails_cleanly() {
        let c1 = SecretCipher::from_passphrase("key-one");
        let c2 = SecretCipher::from_passphrase("key-two");
        let enc = c1.encrypt("secret").unwrap();
        assert!(c2.resolve(&enc).is_err());
    }

    #[test]
    fn disabled_cipher_rejects_encrypt() {
        let cipher = SecretCipher::disabled();
        assert!(cipher.encrypt("abc").is_err());
    }

    #[test]
    fn constant_time_and_hash() {
        let key = generate_client_key();
        assert!(key.starts_with("rr_live_"));
        let h1 = hash_secret(&key);
        let h2 = hash_secret(&key);
        assert!(constant_time_eq(&h1, &h2));
        assert!(!constant_time_eq(&h1, "different"));
    }

    #[test]
    fn f26_internal_env_vars_rejected_in_secret_ref() {
        let cipher = SecretCipher::from_passphrase("master");
        assert!(cipher.validate_ref("env:RROUTER_MASTER_KEY").is_err());
        assert!(cipher.validate_ref("env:RROUTER_ADMIN_PASSWORD").is_err());
        assert!(cipher.validate_ref("env:rrouter_admin_user").is_err());
        assert!(cipher.resolve("env:RROUTER_MASTER_KEY").is_err());
        assert!(cipher.validate_ref("env:OPENAI_API_KEY").is_ok());
    }

    #[test]
    fn f27_argon2id_encrypts_v2_and_roundtrips_legacy_sha256() {
        let cipher = SecretCipher::from_passphrase("human-passphrase-123");
        let enc_v2 = cipher.encrypt("sk-argon2-secret").unwrap();
        assert!(
            enc_v2.starts_with("enc:v2:"),
            "new ciphertexts must use Argon2id v2 envelope `enc:v2:...`, got: {enc_v2}"
        );
        assert!(SecretCipher::is_argon2_v2_ref(&enc_v2));
        assert!(!SecretCipher::is_legacy_v1_ref(&enc_v2));
        assert_eq!(
            cipher.resolve(&enc_v2).unwrap().as_deref(),
            Some("sk-argon2-secret")
        );

        // Fresh instance with same passphrase decrypts enc:v2: using embedded salt
        let cipher_same = SecretCipher::from_passphrase("human-passphrase-123");
        assert_eq!(
            cipher_same.resolve(&enc_v2).unwrap().as_deref(),
            Some("sk-argon2-secret")
        );

        // Wrong passphrase rejects enc:v2:
        let cipher_wrong = SecretCipher::from_passphrase("wrong-passphrase");
        assert!(cipher_wrong.resolve(&enc_v2).is_err());

        // Legacy v1 SHA-256 ciphertext still decrypts seamlessly
        let enc_v1 = cipher.encrypt_legacy_v1("sk-legacy-sha256").unwrap();
        assert!(SecretCipher::is_legacy_v1_ref(&enc_v1));
        assert_eq!(
            cipher_same.resolve(&enc_v1).unwrap().as_deref(),
            Some("sk-legacy-sha256")
        );
    }
}
