//! Control-plane authentication policy for the protocol server listener.
//!
//! Every limit, the environment variable name and every machine-readable error
//! code live here so the CLI, the request guard and startup checks share them.
//!
//! The design (Host and Origin first, then an `Authorization: Bearer` token
//! compared in constant time, and refusing a non-loopback bind without a
//! token) follows Obscura's `control_refusal` (Apache-2.0). This module is an
//! independent implementation; no Obscura code was copied.

use std::{fmt, net::IpAddr, sync::Arc};

use serde_json::{Value, json};

/// Minimum accepted token length in bytes after trimming surrounding whitespace.
pub const MIN_CDP_TOKEN_BYTES: usize = 32;
/// Environment variable read when `--cdp-token-file` is absent.
pub const CDP_TOKEN_ENV: &str = "MOLI_CDP_TOKEN";
/// CLI flag that names a file holding the token.
pub const CDP_TOKEN_FILE_FLAG: &str = "--cdp-token-file";
/// CLI flag that accepts a non-loopback bind without a token.
pub const ALLOW_UNAUTHENTICATED_REMOTE_FLAG: &str = "--allow-unauthenticated-remote";

/// A configured control-plane bearer token. `Debug` never prints the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct ControlToken(Arc<[u8]>);

impl fmt::Debug for ControlToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ControlToken(<redacted>)")
    }
}

impl ControlToken {
    /// Validates one token source. `source` names where it came from so the
    /// operator can fix the right place; it never contains the value.
    pub fn parse(raw: &[u8], source: &'static str) -> Result<Self, ControlPlaneError> {
        let token = raw.trim_ascii();
        // HTTP clients can only send visible ASCII in a credential; anything
        // else would make the server unreachable rather than protected.
        if let Some(position) = token.iter().position(|byte| !byte.is_ascii_graphic()) {
            return Err(ControlPlaneError::TokenInvalidByte { source, position });
        }
        if token.len() < MIN_CDP_TOKEN_BYTES {
            return Err(ControlPlaneError::TokenTooShort {
                source,
                actual_length: token.len(),
                min_length: MIN_CDP_TOKEN_BYTES,
            });
        }
        Ok(Self(token.into()))
    }

    /// Picks the token source: the file wins over the environment variable.
    /// Returns `None` when neither is configured.
    pub fn resolve(
        file_contents: Option<&[u8]>,
        env_value: Option<&[u8]>,
    ) -> Result<Option<Self>, ControlPlaneError> {
        match (file_contents, env_value) {
            (Some(contents), _) => Self::parse(contents, CDP_TOKEN_FILE_FLAG).map(Some),
            (None, Some(value)) => Self::parse(value, CDP_TOKEN_ENV).map(Some),
            (None, None) => Ok(None),
        }
    }

    /// Compares a presented credential without an early exit on the first
    /// differing byte. The length is not secret: the operator fixes it and it
    /// is at least `MIN_CDP_TOKEN_BYTES`.
    pub(crate) fn matches(&self, presented: &[u8]) -> bool {
        if presented.len() != self.0.len() {
            return false;
        }
        let difference = self
            .0
            .iter()
            .zip(presented)
            .fold(0_u8, |acc, (expected, actual)| acc | (expected ^ actual));
        std::hint::black_box(difference) == 0
    }

    /// Checks the request's `Authorization` header values. Only the bearer
    /// scheme in a header is accepted, never a query string or cookie.
    pub(crate) fn authorize<'a>(
        &self,
        mut values: impl Iterator<Item = &'a [u8]>,
    ) -> Result<(), AuthRefusal> {
        let Some(value) = values.next() else {
            return Err(AuthRefusal::Missing);
        };
        if values.next().is_some() {
            return Err(AuthRefusal::Malformed);
        }
        let Some(separator) = value.iter().position(|byte| *byte == b' ') else {
            return Err(AuthRefusal::Malformed);
        };
        let (scheme, credential) = value.split_at(separator);
        // RFC 9110 auth schemes are case-insensitive; 1*SP precedes the token.
        if !scheme.eq_ignore_ascii_case(b"bearer") {
            return Err(AuthRefusal::Malformed);
        }
        if self.matches(credential.trim_ascii_start()) {
            Ok(())
        } else {
            Err(AuthRefusal::Rejected)
        }
    }
}

/// Why a request was refused with 401. The body never echoes the credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuthRefusal {
    Missing,
    Malformed,
    Rejected,
}

impl AuthRefusal {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Missing => "cdp_auth_missing",
            Self::Malformed => "cdp_auth_malformed",
            Self::Rejected => "cdp_auth_rejected",
        }
    }

    pub(crate) fn to_json(self) -> Value {
        let message = match self {
            Self::Missing => "this control port requires an `Authorization: Bearer <token>` header",
            Self::Malformed => "send exactly one `Authorization` header using the Bearer scheme",
            Self::Rejected => "the bearer token does not match the configured control token",
        };
        json!({
            "error": self.code(),
            "message": message,
            "token_sources": [CDP_TOKEN_FILE_FLAG, CDP_TOKEN_ENV],
        })
    }
}

/// Startup refusal. `Display` renders a single-line JSON object with a code,
/// a message, and actual/limit values where they apply; never the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlPlaneError {
    TokenTooShort {
        source: &'static str,
        actual_length: usize,
        min_length: usize,
    },
    TokenInvalidByte {
        source: &'static str,
        position: usize,
    },
    UnauthenticatedRemoteBind {
        host: String,
    },
}

impl ControlPlaneError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::TokenTooShort { .. } => "cdp_token_too_short",
            Self::TokenInvalidByte { .. } => "cdp_token_invalid_byte",
            Self::UnauthenticatedRemoteBind { .. } => "cdp_unauthenticated_remote_bind",
        }
    }

    pub fn to_json(&self) -> Value {
        let code = self.code();
        match self {
            Self::TokenTooShort {
                source,
                actual_length,
                min_length,
            } => json!({
                "error": code,
                "message": format!(
                    "the CDP control token from {source} is too short; \
                     use at least {min_length} bytes, e.g. `openssl rand -hex 32`"
                ),
                "source": source,
                "actual_length": actual_length,
                "min_length": min_length,
            }),
            Self::TokenInvalidByte { source, position } => json!({
                "error": code,
                "message": format!(
                    "the CDP control token from {source} contains a byte that is not \
                     visible ASCII (0x21-0x7E)"
                ),
                "source": source,
                "position": position,
            }),
            Self::UnauthenticatedRemoteBind { host } => json!({
                "error": code,
                "message": format!(
                    "refusing to serve the control port on non-loopback host {host} without \
                     authentication; set {CDP_TOKEN_ENV} or {CDP_TOKEN_FILE_FLAG}, or pass \
                     {ALLOW_UNAUTHENTICATED_REMOTE_FLAG} to accept the risk"
                ),
                "host": host,
                "allowed_without_token": "loopback addresses or localhost",
            }),
        }
    }
}

impl fmt::Display for ControlPlaneError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.to_json())
    }
}

impl std::error::Error for ControlPlaneError {}

/// How the configured listener is exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exposure {
    /// Loopback bind: unchanged behaviour, token optional.
    Loopback,
    /// Any bind with a token configured.
    Authenticated,
    /// Non-loopback bind without a token, accepted by explicit opt-out.
    UnauthenticatedRemote,
}

/// Whether `host` (as given to `--host`) only ever binds a loopback address.
/// Host names other than `localhost` count as remote because their resolution
/// is outside the server's control.
pub fn host_is_loopback(host: &str) -> bool {
    let literal = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    match literal.parse::<IpAddr>() {
        Ok(ip) => ip.to_canonical().is_loopback(),
        Err(_) => literal.eq_ignore_ascii_case("localhost"),
    }
}

/// Decides before binding whether the listener may start.
pub fn check_exposure(
    host: &str,
    token_configured: bool,
    allow_unauthenticated_remote: bool,
) -> Result<Exposure, ControlPlaneError> {
    if token_configured {
        Ok(Exposure::Authenticated)
    } else if host_is_loopback(host) {
        Ok(Exposure::Loopback)
    } else if allow_unauthenticated_remote {
        Ok(Exposure::UnauthenticatedRemote)
    } else {
        Err(ControlPlaneError::UnauthenticatedRemoteBind {
            host: host.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &[u8] = b"0123456789abcdef0123456789abcdef";

    #[test]
    fn token_is_trimmed_and_must_reach_the_minimum_length() {
        let token = ControlToken::parse(b"  0123456789abcdef0123456789abcdef\n", CDP_TOKEN_ENV)
            .expect("32 bytes after trimming");
        assert!(token.matches(GOOD));
        let error = ControlToken::parse(b"short-token \n", CDP_TOKEN_FILE_FLAG).unwrap_err();
        assert_eq!(
            error,
            ControlPlaneError::TokenTooShort {
                source: CDP_TOKEN_FILE_FLAG,
                actual_length: 11,
                min_length: MIN_CDP_TOKEN_BYTES,
            }
        );
        let json = error.to_json();
        assert_eq!(json["error"], "cdp_token_too_short");
        assert_eq!(json["actual_length"], 11);
        assert_eq!(json["min_length"], 32);
        assert!(!error.to_string().contains("short-token"), "{error}");
        assert!(ControlToken::parse(&GOOD[..31], CDP_TOKEN_ENV).is_err());
        assert!(ControlToken::parse(b"", CDP_TOKEN_ENV).is_err());
    }

    #[test]
    fn token_rejects_bytes_a_client_cannot_send() {
        for raw in [
            &b"0123456789abcdef 0123456789abcdef"[..],
            b"0123456789abcdef\x000123456789abcdef",
            b"0123456789abcdef\xff0123456789abcdef",
        ] {
            let error = ControlToken::parse(raw, CDP_TOKEN_ENV).unwrap_err();
            assert_eq!(error.code(), "cdp_token_invalid_byte");
            assert_eq!(error.to_json()["position"], 16);
        }
    }

    #[test]
    fn token_file_takes_precedence_over_the_environment() {
        let file = b"ffffffffffffffffffffffffffffffff\n";
        let token = ControlToken::resolve(Some(file), Some(GOOD))
            .unwrap()
            .unwrap();
        assert!(token.matches(b"ffffffffffffffffffffffffffffffff"));
        assert!(!token.matches(GOOD));
        let token = ControlToken::resolve(None, Some(GOOD)).unwrap().unwrap();
        assert!(token.matches(GOOD));
        assert_eq!(ControlToken::resolve(None, None).unwrap(), None);
        // A bad file is an error even when the environment holds a good token.
        let error = ControlToken::resolve(Some(b"short"), Some(GOOD)).unwrap_err();
        assert_eq!(error.to_json()["source"], CDP_TOKEN_FILE_FLAG);
    }

    #[test]
    fn token_comparison_requires_every_byte_and_the_exact_length() {
        let token = ControlToken::parse(GOOD, CDP_TOKEN_ENV).unwrap();
        assert!(token.matches(GOOD));
        assert!(!token.matches(b"0123456789abcdef0123456789abcdeF"));
        assert!(!token.matches(b"X123456789abcdef0123456789abcdef"));
        assert!(!token.matches(&GOOD[..31]));
        assert!(!token.matches(b"0123456789abcdef0123456789abcdef0"));
        assert!(!token.matches(b""));
        assert_eq!(format!("{token:?}"), "ControlToken(<redacted>)");
    }

    #[test]
    fn non_loopback_bind_requires_a_token_or_an_explicit_opt_out() {
        for host in [
            "127.0.0.1",
            "127.0.0.2",
            "::1",
            "[::1]",
            "localhost",
            "LOCALHOST",
        ] {
            assert!(host_is_loopback(host), "{host}");
            assert_eq!(check_exposure(host, false, false), Ok(Exposure::Loopback));
        }
        for host in [
            "0.0.0.0",
            "::",
            "192.168.1.20",
            "example.test",
            "app.localhost",
        ] {
            assert!(!host_is_loopback(host), "{host}");
            let error = check_exposure(host, false, false).unwrap_err();
            assert_eq!(error.code(), "cdp_unauthenticated_remote_bind");
            assert_eq!(error.to_json()["host"], host);
            assert_eq!(
                check_exposure(host, false, true),
                Ok(Exposure::UnauthenticatedRemote)
            );
            assert_eq!(
                check_exposure(host, true, false),
                Ok(Exposure::Authenticated)
            );
        }
        assert!(host_is_loopback("::ffff:127.0.0.1"));
    }
}
