use axum::http::{HeaderMap, header};
use sha2::{Digest, Sha256};

pub fn extract_bearer_token(header_value: Option<&str>) -> Option<&str> {
    let raw = header_value?;
    let token = raw.strip_prefix("Bearer ")?.trim();
    if token.is_empty() { None } else { Some(token) }
}

pub fn is_authorized(header_value: Option<&str>, bridge_key: &str) -> bool {
    if bridge_key.is_empty() {
        return false;
    }
    let Some(token) = extract_bearer_token(header_value) else {
        return false;
    };

    let actual_digest = Sha256::digest(token.as_bytes());
    let expected_digest = Sha256::digest(bridge_key.as_bytes());
    constant_time_eq_32(&actual_digest, &expected_digest)
}

pub fn verify_headers(headers: &HeaderMap, bridge_key: &str) -> Result<(), &'static str> {
    let header = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());

    if is_authorized(header, bridge_key) {
        Ok(())
    } else {
        Err("unauthorized")
    }
}

fn constant_time_eq_32(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    std::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_requires_matching_bearer_token() {
        assert!(is_authorized(Some("Bearer secret"), "secret"));
        assert!(!is_authorized(Some("Bearer wrong"), "secret"));
        assert!(!is_authorized(Some("Basic secret"), "secret"));
        assert!(!is_authorized(Some("Bearer "), "secret"));
        assert!(!is_authorized(None, "secret"));
        assert!(!is_authorized(Some("Bearer secret"), ""));
    }
}
