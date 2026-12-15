//! Chrome's WebSocket opening handshake for `--net-profile chrome`.
//!
//! libcurl would add Accept, Upgrade, Sec-WebSocket-Version and
//! Sec-WebSocket-Key itself, in its own slots. Supplying them as custom
//! headers (libcurl then skips its own) lets the whole request follow
//! Chrome's order. moli-websocket verifies Sec-WebSocket-Accept against the
//! key it reads back from the request libcurl actually sent.

use anyhow::{Result, bail};
use aws_lc_sys as crypto;
use moli_header_field::HeaderFields;

use super::chrome::{self, ChromeRequestKind};

/// Adds the fields Chrome sends and libcurl or Moli would not, then orders
/// the request like Chrome. Existing fields keep their values.
pub(crate) fn apply_chrome_handshake_headers(fields: &mut HeaderFields) -> Result<()> {
    let key = websocket_key()?;
    for (name, value) in [
        ("Connection", "Upgrade".to_owned()),
        ("Pragma", chrome::NO_CACHE.to_owned()),
        ("Cache-Control", chrome::NO_CACHE.to_owned()),
        ("Upgrade", "websocket".to_owned()),
        ("Sec-WebSocket-Version", "13".to_owned()),
        ("Accept-Encoding", chrome::accept_encoding()),
        ("Sec-WebSocket-Key", key),
    ] {
        if !fields
            .iter()
            .any(|(field, _)| field.eq_ignore_ascii_case(name))
        {
            fields.push((name.to_owned(), value.into_bytes()));
        }
    }
    chrome::order_request_headers(ChromeRequestKind::WebSocket, fields);
    Ok(())
}

/// Chrome's CONNECT through an HTTP proxy: Host, Proxy-Connection,
/// User-Agent, then credentials. Supplying the first two as proxy headers
/// stops libcurl from adding `Proxy-Connection: Keep-Alive`, and carries the
/// handshake's User-Agent, which libcurl only sends from CURLOPT_USERAGENT.
pub(crate) fn chrome_connect_headers(fields: &HeaderFields, proxy: &mut Vec<(String, String)>) {
    let present = |proxy: &[(String, String)], name: &str| {
        proxy
            .iter()
            .any(|(field, _)| field.eq_ignore_ascii_case(name))
    };
    let mut leading = Vec::new();
    if !present(proxy, "Proxy-Connection") {
        leading.push(("Proxy-Connection".to_owned(), chrome::CONNECTION.to_owned()));
    }
    if !present(proxy, "User-Agent")
        && let Some((_, agent)) = fields
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("User-Agent"))
    {
        leading.push((
            "User-Agent".to_owned(),
            String::from_utf8_lossy(agent).into_owned(),
        ));
    }
    proxy.splice(0..0, leading);
}

/// RFC 6455 nonce: 16 random bytes, base64.
fn websocket_key() -> Result<String> {
    let mut nonce = [0u8; 16];
    let mut encoded = [0u8; 25];
    // SAFETY: both buffers are valid for the lengths passed; base64 of 16
    // bytes is 24 characters plus the NUL that EVP_EncodeBlock writes.
    unsafe {
        if crypto::RAND_bytes(nonce.as_mut_ptr(), nonce.len()) != 1 {
            bail!("MOLI_NET_PROFILE_WS_KEY_FAILED: RAND_bytes failed");
        }
        let written = crypto::EVP_EncodeBlock(encoded.as_mut_ptr(), nonce.as_ptr(), nonce.len());
        if written != 24 {
            bail!("MOLI_NET_PROFILE_WS_KEY_FAILED: EVP_EncodeBlock wrote {written} bytes");
        }
    }
    Ok(String::from_utf8_lossy(&encoded[..24]).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_follows_chrome_order_and_keeps_caller_values() -> Result<()> {
        let mut fields = HeaderFields::from_utf8(vec![
            ("Origin".to_owned(), "https://a.test".to_owned()),
            ("User-Agent".to_owned(), "UA".to_owned()),
            ("Cookie".to_owned(), "a=1".to_owned()),
            ("Sec-WebSocket-Protocol".to_owned(), "chat".to_owned()),
        ]);
        apply_chrome_handshake_headers(&mut fields)?;
        let names: Vec<_> = fields.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Connection",
                "Pragma",
                "Cache-Control",
                "User-Agent",
                "Upgrade",
                "Origin",
                "Sec-WebSocket-Version",
                "Accept-Encoding",
                "Cookie",
                "Sec-WebSocket-Key",
                "Sec-WebSocket-Protocol",
            ]
        );
        let key = &fields
            .iter()
            .find(|(name, _)| name == "Sec-WebSocket-Key")
            .expect("key")
            .1;
        assert_eq!(key.len(), 24);
        assert!(key.ends_with(b"=="));
        Ok(())
    }

    #[test]
    fn connect_headers_follow_chrome_and_keep_credentials_last() {
        let fields = HeaderFields::from_utf8(vec![("User-Agent".to_owned(), "UA".to_owned())]);
        let mut proxy = vec![("Proxy-Authorization".to_owned(), "Basic x".to_owned())];
        chrome_connect_headers(&fields, &mut proxy);
        assert_eq!(
            proxy,
            [
                ("Proxy-Connection".to_owned(), "keep-alive".to_owned()),
                ("User-Agent".to_owned(), "UA".to_owned()),
                ("Proxy-Authorization".to_owned(), "Basic x".to_owned()),
            ]
        );
    }
}
