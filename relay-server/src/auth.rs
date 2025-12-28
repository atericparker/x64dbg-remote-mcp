use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::time::{SystemTime, UNIX_EPOCH};

type HmacSha256 = Hmac<Sha256>;

/// Authentication manager for token verification
#[derive(Clone)]
pub struct AuthManager {
    /// Pre-shared key for authentication
    pre_shared_key: String,
    /// Token validity window in seconds
    validity_window_secs: u64,
}

impl AuthManager {
    pub fn new(pre_shared_key: String) -> Self {
        Self {
            pre_shared_key,
            validity_window_secs: 300, // 5 minutes
        }
    }

    pub fn with_validity_window(mut self, secs: u64) -> Self {
        self.validity_window_secs = secs;
        self
    }

    /// Generate a time-limited authentication token
    /// Format: clientId:timestamp:hmac
    pub fn generate_token(&self, client_id: &str) -> String {
        let timestamp = current_timestamp();
        let payload = format!("{}:{}", client_id, timestamp);
        let signature = self.compute_hmac(&payload);
        format!("{}:{}", payload, signature)
    }

    /// Validate a token
    /// Returns the client_id if valid, None otherwise
    pub fn validate_token(&self, token: &str) -> Option<String> {
        let parts: Vec<&str> = token.split(':').collect();
        if parts.len() != 3 {
            tracing::debug!("Invalid token format: expected 3 parts, got {}", parts.len());
            return None;
        }

        let client_id = parts[0];
        let timestamp_str = parts[1];
        let provided_signature = parts[2];

        // Parse timestamp
        let timestamp: u64 = match timestamp_str.parse() {
            Ok(t) => t,
            Err(_) => {
                tracing::debug!("Invalid timestamp in token");
                return None;
            }
        };

        // Check timestamp freshness
        let now = current_timestamp();
        let age = if now > timestamp {
            now - timestamp
        } else {
            timestamp - now
        };

        if age > self.validity_window_secs {
            tracing::debug!(
                "Token expired: age {} > validity window {}",
                age,
                self.validity_window_secs
            );
            return None;
        }

        // Verify HMAC
        let payload = format!("{}:{}", client_id, timestamp);
        let expected_signature = self.compute_hmac(&payload);

        if !constant_time_compare(provided_signature, &expected_signature) {
            tracing::debug!("Token signature mismatch");
            return None;
        }

        Some(client_id.to_string())
    }

    /// Simple token validation (just checks if it matches pre-shared key)
    /// Use this for simple setups where full HMAC isn't needed
    pub fn validate_simple_token(&self, token: &str) -> bool {
        constant_time_compare(token, &self.pre_shared_key)
    }

    /// Compute HMAC-SHA256 signature
    fn compute_hmac(&self, payload: &str) -> String {
        let mut mac =
            HmacSha256::new_from_slice(self.pre_shared_key.as_bytes()).expect("HMAC can take key of any size");
        mac.update(payload.as_bytes());
        let result = mac.finalize();
        hex::encode(result.into_bytes())
    }
}

/// Get current Unix timestamp in seconds
fn current_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("Time went backwards")
        .as_secs()
}

/// Constant-time string comparison to prevent timing attacks
fn constant_time_compare(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }

    let mut result = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        result |= x ^ y;
    }
    result == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_token_generation_and_validation() {
        let auth = AuthManager::new("test-secret".to_string());

        let token = auth.generate_token("vm-1");
        assert!(!token.is_empty());

        let client_id = auth.validate_token(&token);
        assert_eq!(client_id, Some("vm-1".to_string()));
    }

    #[test]
    fn test_simple_token_validation() {
        let auth = AuthManager::new("my-secret-key".to_string());

        assert!(auth.validate_simple_token("my-secret-key"));
        assert!(!auth.validate_simple_token("wrong-key"));
    }

    #[test]
    fn test_invalid_token_format() {
        let auth = AuthManager::new("test-secret".to_string());

        assert!(auth.validate_token("invalid").is_none());
        assert!(auth.validate_token("a:b").is_none());
        assert!(auth.validate_token("a:b:c:d").is_none());
    }
}
