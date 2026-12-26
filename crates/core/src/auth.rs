use rand::RngCore;
use sha2::{Digest, Sha256};

/// SHA-256 digest of a bearer token as raw bytes.
pub fn hash_token_bytes(raw: &str) -> [u8; 32] {
    Sha256::digest(raw.as_bytes()).into()
}

/// SHA-256 hex digest of a bearer token. The raw token is never persisted.
pub fn hash_token(raw: &str) -> String {
    hex::encode(hash_token_bytes(raw))
}

/// Generate a high-entropy bearer token. Callers must persist only [`hash_token`].
pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    format!("evr_{}", hex::encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_does_not_equal_raw() {
        let raw = "evr_test_token";
        let hashed = hash_token(raw);
        assert_eq!(hashed, hash_token(raw));
        assert_ne!(hashed, raw);
        assert_eq!(hashed.len(), 64);
    }

    #[test]
    fn generated_tokens_are_unique() {
        assert_ne!(generate_token(), generate_token());
    }
}
