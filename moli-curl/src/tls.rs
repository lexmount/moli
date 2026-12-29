use std::{
    ffi::{c_int, c_void},
    fmt,
    path::PathBuf,
    ptr::{self, NonNull},
};

use anyhow::{Context, Result};
use curl::easy::{Easy2, Handler};
use url::Url;

#[cfg(any(target_os = "android", test))]
mod android;

#[cfg(feature = "tls-certificate-exceptions")]
mod exceptions;

#[cfg(feature = "tls-certificate-exceptions")]
pub use exceptions::CurlTlsCertificateExceptions;

#[cfg(target_env = "ohos")]
const OHOS_SYSTEM_CA_PATH: &str = "/etc/security/certificates";

// curl-sys does not expose curl_tlssessioninfo or CURLINFO_TLS_SSL_PTR.
// libcurl's OpenSSL backend ID also covers the AWS-LC build used by Moli.
#[repr(C)]
struct TlsSession {
    backend: c_int,
    internals: *mut c_void,
}
const CURLINFO_TLS_SSL_PTR: curl_sys::CURLINFO = curl_sys::CURLINFO_SLIST + 45;
const CURLSSLBACKEND_OPENSSL: c_int = 1;

/// Borrow the TLS session associated with a live libcurl transfer.
///
/// # Safety
/// `easy` must be a live handle on its owning thread. The returned SSL
/// pointer is borrowed only until libcurl next advances or detaches it.
pub unsafe fn active_tls_session(easy: *mut curl_sys::CURL) -> Option<NonNull<openssl_sys::SSL>> {
    let mut session: *const TlsSession = ptr::null();
    // SAFETY: this option accepts a pointer to the session-info pointer.
    let code = unsafe { curl_sys::curl_easy_getinfo(easy, CURLINFO_TLS_SSL_PTR, &mut session) };
    if code != curl_sys::CURLE_OK {
        return None;
    }
    // SAFETY: the session belongs to the active easy handle.
    let session = unsafe { session.as_ref() }?;
    if session.backend != CURLSSLBACKEND_OPENSSL {
        return None;
    }
    NonNull::new(session.internals.cast())
}

pub(crate) fn negotiated_h2<H: Handler>(handle: &curl::multi::Easy2Handle<H>) -> bool {
    // SAFETY: the owner is between multi.perform calls and holds the handle
    // throughout the read. No TLS pointer or ALPN bytes escape this function.
    unsafe {
        let Some(ssl) = active_tls_session(handle.raw()) else {
            return false;
        };
        let mut protocol = ptr::null();
        let mut len = 0;
        openssl_sys::SSL_get0_alpn_selected(ssl.as_ptr(), &mut protocol, &mut len);
        len == 2 && !protocol.is_null() && std::slice::from_raw_parts(protocol, 2) == b"h2"
    }
}

/// Owned TLS settings shared by HTTP and WebSocket connections.
#[derive(Clone, PartialEq, Eq)]
pub struct CurlTlsConfig {
    /// Verify both the server certificate chain and hostname.
    pub verify: bool,
    pub ca_cert: Option<PathBuf>,
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
    pub client_cert_password: Option<String>,
    #[cfg(feature = "tls-certificate-exceptions")]
    pub certificate_exceptions: Option<CurlTlsCertificateExceptions>,
}

impl Default for CurlTlsConfig {
    fn default() -> Self {
        Self {
            verify: true,
            ca_cert: None,
            client_cert: None,
            client_key: None,
            client_cert_password: None,
            #[cfg(feature = "tls-certificate-exceptions")]
            certificate_exceptions: None,
        }
    }
}

impl fmt::Debug for CurlTlsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CurlTlsConfig")
            .field("verify", &self.verify)
            .field("ca_cert", &self.ca_cert)
            .field("client_cert", &self.client_cert)
            .field("client_key", &self.client_key)
            .field(
                "client_cert_password",
                &self.client_cert_password.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl CurlTlsConfig {
    /// Install origin TLS settings on a fresh handle before its first TLS transfer.
    ///
    /// The caller decides whether credentials are allowed for the current URL.
    /// CA trust applies even when the client identity is omitted. Using a fresh
    /// handle lets curl isolate reusable connections by their TLS settings.
    pub fn configure<H: Handler>(
        &self,
        easy: &mut Easy2<H>,
        include_client_identity: bool,
    ) -> Result<()> {
        self.configure_origin(easy, include_client_identity, self.verify)
    }

    pub fn configure_for_url<H: Handler>(
        &self,
        easy: &mut Easy2<H>,
        url: &Url,
        include_client_identity: bool,
    ) -> Result<()> {
        #[cfg(feature = "tls-certificate-exceptions")]
        if let Some(pin) = self
            .certificate_exceptions
            .as_ref()
            .and_then(|store| store.pin(url))
        {
            self.configure_origin(easy, false, false)?;
            easy.pinned_public_key(&pin)
                .context("failed to configure the approved server public key")?;
            return Ok(());
        }
        #[cfg(not(feature = "tls-certificate-exceptions"))]
        let _ = url;
        self.configure(easy, include_client_identity)
    }

    /// Configure only the trust sources shared by origin TLS and DoH.
    pub(crate) fn configure_ca_sources<H: Handler>(&self, easy: &mut Easy2<H>) -> Result<()> {
        if let Some(ca_cert) = &self.ca_cert {
            easy.cainfo(ca_cert).with_context(|| {
                format!(
                    "failed to configure curl CA certificate `{}`",
                    ca_cert.display()
                )
            })?;
            // An explicit file also overrides SSL_CERT_DIR on these platforms.
            #[cfg(any(target_os = "macos", target_env = "ohos", target_os = "android"))]
            clear_ca_directory(easy, curl_sys::CURLOPT_CAPATH)?;
            return Ok(());
        }
        #[cfg(target_os = "android")]
        if std::env::var_os("SSL_CERT_FILE").is_none()
            && std::env::var_os("SSL_CERT_DIR").is_none()
            && let Some(roots) = android::system_roots()?
        {
            easy.ssl_cainfo_blob(roots)
                .context("configure Android CA certificates")?;
        }
        #[cfg(target_env = "ohos")]
        if std::env::var_os("SSL_CERT_FILE").is_none() && std::env::var_os("SSL_CERT_DIR").is_none()
        {
            easy.capath(OHOS_SYSTEM_CA_PATH)
                .context("configure HarmonyOS system CA certificates")?;
        }
        Ok(())
    }

    fn configure_origin<H: Handler>(
        &self,
        easy: &mut Easy2<H>,
        include_client_identity: bool,
        verify: bool,
    ) -> Result<()> {
        easy.ssl_verify_peer(verify)
            .context("failed to configure curl TLS peer verification")?;
        easy.ssl_verify_host(verify)
            .context("failed to configure curl TLS host verification")?;
        if verify {
            self.configure_ca_sources(easy)?;
        }
        if include_client_identity {
            if let Some(client_cert) = &self.client_cert {
                easy.ssl_cert(client_cert).with_context(|| {
                    format!(
                        "failed to configure curl client certificate `{}`",
                        client_cert.display()
                    )
                })?;
                let cert_type = match client_cert
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("p12" | "pfx") => "P12",
                    Some("cer" | "der") => "DER",
                    _ => "PEM",
                };
                easy.ssl_cert_type(cert_type)
                    .context("failed to configure curl client certificate type")?;
            }
            if let Some(client_key) = &self.client_key {
                easy.ssl_key(client_key).with_context(|| {
                    format!(
                        "failed to configure curl client private key `{}`",
                        client_key.display()
                    )
                })?;
                easy.ssl_key_type("PEM")
                    .context("failed to configure curl client private key type")?;
            }
            if let Some(password) = &self.client_cert_password {
                easy.key_password(password)
                    .context("failed to configure curl client certificate password")?;
            }
        }
        Ok(())
    }

    /// Install certificate-chain and hostname verification for an HTTPS proxy.
    ///
    /// libcurl keeps proxy TLS settings separate from origin TLS settings. The
    /// configured CA is shared, but client identities remain origin-only unless
    /// a dedicated proxy identity is added in the future.
    pub fn configure_https_proxy<H: Handler>(&self, easy: &mut Easy2<H>) -> Result<()> {
        easy.proxy_ssl_verify_peer(self.verify)
            .context("failed to configure curl HTTPS proxy peer verification")?;
        easy.proxy_ssl_verify_host(self.verify)
            .context("failed to configure curl HTTPS proxy host verification")?;
        if self.verify
            && let Some(ca_cert) = &self.ca_cert
        {
            let path = ca_cert.to_str().with_context(|| {
                format!(
                    "curl HTTPS proxy CA certificate path is not valid UTF-8: `{}`",
                    ca_cert.display()
                )
            })?;
            easy.proxy_cainfo(path).with_context(|| {
                format!(
                    "failed to configure curl HTTPS proxy CA certificate `{}`",
                    ca_cert.display()
                )
            })?;
        }
        #[cfg(any(target_os = "macos", target_env = "ohos", target_os = "android"))]
        if self.ca_cert.is_some() {
            clear_ca_directory(easy, curl_sys::CURLOPT_PROXY_CAPATH)?;
        } else if self.verify {
            // curl-rust applies explicit certificate environment variables
            // to the origin. Share the same trust sources with HTTPS proxies.
            let file = std::env::var_os("SSL_CERT_FILE");
            let directory = std::env::var_os("SSL_CERT_DIR");
            if let Some(file) = &file {
                easy.proxy_cainfo(file.to_str().context("SSL_CERT_FILE is not valid UTF-8")?)
                    .context("failed to configure HTTPS proxy SSL_CERT_FILE")?;
            }
            if let Some(directory) = &directory {
                easy.proxy_capath(std::path::Path::new(directory))
                    .context("failed to configure HTTPS proxy SSL_CERT_DIR")?;
            }
            #[cfg(target_os = "android")]
            if file.is_none()
                && directory.is_none()
                && let Some(roots) = android::system_roots()?
            {
                easy.proxy_ssl_cainfo_blob(roots)
                    .context("configure Android CA certificates for the proxy")?;
            }
            #[cfg(target_env = "ohos")]
            if file.is_none() && directory.is_none() {
                easy.proxy_capath(OHOS_SYSTEM_CA_PATH)
                    .context("configure HarmonyOS system CA certificates for the proxy")?;
            }
        }
        Ok(())
    }
}

#[cfg(any(target_os = "macos", target_env = "ohos", target_os = "android"))]
fn clear_ca_directory<H: Handler>(easy: &mut Easy2<H>, option: curl_sys::CURLoption) -> Result<()> {
    // SAFETY: the caller supplies a CA directory string option, `easy` is
    // exclusively borrowed, and libcurl accepts NULL to clear this setting.
    let result = unsafe {
        curl_sys::curl_easy_setopt(easy.raw(), option, std::ptr::null::<std::ffi::c_char>())
    };
    if result != curl_sys::CURLE_OK {
        return Err(curl::Error::new(result)).context("failed to clear curl CA directory override");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_omits_client_certificate_password() {
        let config = CurlTlsConfig {
            client_cert_password: Some("private-certificate-password".to_owned()),
            ..CurlTlsConfig::default()
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("private-certificate-password"));
        assert!(debug.contains("[REDACTED]"));
    }
}
