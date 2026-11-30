//! Content hashes: the key a fleet variant or value is chosen by.
//!
//! The fleet merge breaks a tie between payloads by the hash of the
//! compared value, and refine names a variant by the same hash, so the
//! type lives here, where both can reach it.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A SHA-256 digest in lowercase hex: 64 characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ContentHash(String);

impl ContentHash {
    pub fn new(s: impl Into<String>) -> Result<Self, String> {
        let s = s.into();
        if s.len() != 64 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "invalid content hash: expected 64 hex chars, got {} chars",
                s.len()
            ));
        }
        Ok(Self(s))
    }

    pub fn from_content(content: &[u8]) -> Self {
        Self(format!("{:x}", Sha256::digest(content)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The hash of a stored value: SHA-256 of its JSON serialization
/// (`serde_json::to_string`). A fleet breaks a tie between two payloads
/// or values by it, and a value option is named by it.
pub fn value_hash<T: Serialize>(value: &T) -> ContentHash {
    // Every type this hashes is plain data with string keys, which
    // `serde_json` always serializes; an empty string stands in if one
    // ever does not.
    ContentHash::from_content(serde_json::to_string(value).unwrap_or_default().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_hash_is_sha256_of_the_json() {
        let value = vec!["a".to_string()];
        assert_eq!(value_hash(&value), ContentHash::from_content(br#"["a"]"#));
    }
}
