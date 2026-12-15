//! Chrome ClientHello through libcurl's SSL_CTX callback and AWS-LC's
//! BoringSSL-compatible client APIs. No libcurl source change is needed here.

use std::{
    ffi::{c_int, c_void},
    ptr,
};

use anyhow::{Result, bail};
use aws_lc_sys as ssl;
use curl::easy::{Easy2, Handler};
use tracing::error;

use super::chrome;

/// Coded log field for TLS profile setup failures.
const TLS_SETUP_FAILED: &str = "MOLI_NET_PROFILE_TLS_SETUP_FAILED";

/// Replace curl-rust's SSL_CTX callback with the Chrome one. curl-rust's
/// default callback only imports the Windows store for OpenSSL 1.0.2/1.1.0,
/// so with AWS-LC it is a no-op and nothing is lost by replacing it.
pub(super) fn install_chrome_ssl_ctx_callback<H: Handler>(easy: &mut Easy2<H>) -> Result<()> {
    let callback: curl_sys::curl_ssl_ctx_callback = chrome_ssl_ctx;
    register_profile_marker(callback);
    // SAFETY: CURLOPT_SSL_CTX_FUNCTION takes a callback with exactly this ABI;
    // the callback ignores CURLOPT_SSL_CTX_DATA, which curl-rust still owns.
    let code = unsafe {
        curl_sys::curl_easy_setopt(easy.raw(), curl_sys::CURLOPT_SSL_CTX_FUNCTION, callback)
    };
    if code != curl_sys::CURLE_OK {
        bail!(
            "{TLS_SETUP_FAILED}: CURLOPT_SSL_CTX_FUNCTION rejected: {}",
            curl::Error::new(code)
        );
    }
    Ok(())
}

unsafe extern "C" {
    /// Defined by the patched lib/http.c of the vendored curl-sys
    /// (moli_net_profile.c): handles whose SSL_CTX callback is `marker` use
    /// the Chrome request layout.
    fn curl_moli_set_chrome_profile_marker(marker: curl_sys::curl_ssl_ctx_callback);
}

/// Tell the bundled libcurl which callback marks a Chrome-profile handle.
/// Runs before the first Chrome handle gets its callback.
fn register_profile_marker(callback: curl_sys::curl_ssl_ctx_callback) {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    // SAFETY: the setter only stores the function pointer atomically.
    REGISTERED.call_once(|| unsafe { curl_moli_set_chrome_profile_marker(callback) });
}

extern "C" fn chrome_ssl_ctx(
    _easy: *mut curl_sys::CURL,
    ssl_ctx: *mut c_void,
    _data: *mut c_void,
) -> curl_sys::CURLcode {
    // SAFETY: libcurl passes the connection's fresh AWS-LC SSL_CTX.
    match unsafe { configure_chrome_ssl_ctx(ssl_ctx.cast()) } {
        Ok(()) => curl_sys::CURLE_OK,
        Err(step) => {
            error!(
                code = TLS_SETUP_FAILED,
                step, "Chrome TLS profile setup failed"
            );
            curl_sys::CURLE_SSL_CIPHER
        }
    }
}

/// Applies every Chrome ClientHello knob. Returns the failing step name.
unsafe fn configure_chrome_ssl_ctx(ctx: *mut ssl::SSL_CTX) -> Result<(), &'static str> {
    // SAFETY: `ctx` is a live SSL_CTX that libcurl has not used for a
    // handshake yet; all pointers passed below outlive the calls.
    unsafe {
        if ssl::SSL_CTX_set_strict_cipher_list(ctx, chrome::TLS12_CIPHERS.as_ptr()) != 1 {
            return Err("cipher_list");
        }
        if ssl::SSL_CTX_set1_groups_list(ctx, chrome::GROUPS.as_ptr()) != 1 {
            return Err("supported_groups");
        }
        if ssl::SSL_CTX_set_verify_algorithm_prefs(
            ctx,
            chrome::SIGNATURE_ALGORITHMS.as_ptr(),
            chrome::SIGNATURE_ALGORITHMS.len(),
        ) != 1
        {
            return Err("signature_algorithms");
        }
        ssl::SSL_CTX_set_grease_enabled(ctx, 1);
        ssl::SSL_CTX_set_permute_extensions(ctx, 1);
        ssl::SSL_CTX_enable_ocsp_stapling(ctx);
        ssl::SSL_CTX_enable_signed_cert_timestamps(ctx);
        // libcurl sets SSL_OP_NO_TICKET before this callback; Chrome offers
        // an empty session_ticket extension.
        ssl::SSL_CTX_clear_options(ctx, ssl::SSL_OP_NO_TICKET as u32);
        if ssl::SSL_CTX_add_cert_compression_alg(
            ctx,
            chrome::CERT_COMPRESSION_BROTLI,
            None,
            Some(decompress_brotli),
        ) != 1
        {
            return Err("compress_certificate");
        }
        // ALPS and ECH GREASE are per-SSL settings, and libcurl creates the
        // SSL only after this callback. HANDSHAKE_START fires before AWS-LC
        // builds the ClientHello (ssl/handshake_client.cc do_start_connect).
        ssl::SSL_CTX_set_info_callback(ctx, Some(chrome_info_callback));
    }
    Ok(())
}

unsafe extern "C" fn chrome_info_callback(ssl: *const ssl::SSL, kind: c_int, _value: c_int) {
    if kind != ssl::SSL_CB_HANDSHAKE_START as c_int {
        return;
    }
    // SAFETY: AWS-LC hands the callback the SSL that is starting its client
    // handshake; the ClientHello has not been built yet, so per-SSL client
    // configuration may still change. The const is BoringSSL's API shape.
    unsafe {
        if ssl::SSL_is_server(ssl) != 0 {
            return;
        }
        let ssl = ssl.cast_mut();
        let settings = chrome::h2_settings_payload();
        if ssl::SSL_add_application_settings(
            ssl,
            chrome::ALPS_PROTOCOL.as_ptr(),
            chrome::ALPS_PROTOCOL.len(),
            settings.as_ptr(),
            settings.len(),
        ) != 1
        {
            // The ClientHello then simply lacks ALPS; the handshake still works.
            error!(
                code = TLS_SETUP_FAILED,
                step = "application_settings",
                "ALPS setup failed"
            );
        }
        ssl::SSL_set_alps_use_new_codepoint(ssl, 1);
        ssl::SSL_set_enable_ech_grease(ssl, 1);
    }
}

/// RFC 8879 brotli certificate decompression for AWS-LC.
unsafe extern "C" fn decompress_brotli(
    _ssl: *mut ssl::SSL,
    out: *mut *mut ssl::CRYPTO_BUFFER,
    uncompressed_len: usize,
    input: *const u8,
    input_len: usize,
) -> c_int {
    let mut data = ptr::null_mut();
    // SAFETY: AWS-LC bounds `uncompressed_len` before calling; on success the
    // CRYPTO_BUFFER owns `uncompressed_len` writable bytes at `data`.
    unsafe {
        let buffer = ssl::CRYPTO_BUFFER_alloc(&mut data, uncompressed_len);
        if buffer.is_null() {
            return 0;
        }
        let mut decoded_len = uncompressed_len;
        let result = brotlic_sys::BrotliDecoderDecompress(input_len, input, &mut decoded_len, data);
        if result != brotlic_sys::BrotliDecoderResult_BROTLI_DECODER_RESULT_SUCCESS
            || decoded_len != uncompressed_len
        {
            ssl::CRYPTO_BUFFER_free(buffer);
            return 0;
        }
        *out = buffer;
    }
    1
}
