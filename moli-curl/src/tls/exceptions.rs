use std::{collections::HashMap, ffi::CStr, ptr, sync::Arc};

use anyhow::{Context, Result, ensure};
use curl::easy::{Easy2, Handler};
use openssl::{base64::encode_block, sha::sha256, x509::X509};
use parking_lot::RwLock;
use url::{Host, Url};

type Endpoint = (Host<String>, u16);

/// In-memory approvals for TLS origins in a single browser session.
#[derive(Clone, Debug, Default)]
pub struct CurlTlsCertificateExceptions(Arc<RwLock<HashMap<Endpoint, Arc<str>>>>);

impl PartialEq for CurlTlsCertificateExceptions {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CurlTlsCertificateExceptions {}

impl CurlTlsCertificateExceptions {
    pub fn contains(&self, url: &Url) -> bool {
        self.pin(url).is_some()
    }

    pub(super) fn pin(&self, url: &Url) -> Option<Arc<str>> {
        let approvals = self.0.read();
        if approvals.is_empty() {
            return None;
        }
        approvals.get(&endpoint(url)?).cloned()
    }

    /// Remember the server's key from a completed, connection-only TLS probe.
    pub fn approve<H: Handler>(&self, url: &Url, probe: &Easy2<H>) -> Result<()> {
        let endpoint = endpoint(url).context("certificate exception requires a TLS origin")?;
        let certificate = leaf_certificate(probe)?;
        let key = certificate.public_key()?.public_key_to_der()?;
        let pin = format!("sha256//{}", encode_block(&sha256(&key)));
        let mut approvals = self.0.write();
        let approved = approvals
            .entry(endpoint)
            .or_insert_with(|| Arc::from(pin.as_str()));
        ensure!(approved.as_ref() == pin, "the approved server key changed");
        Ok(())
    }
}

fn endpoint(url: &Url) -> Option<Endpoint> {
    if matches!(url.scheme(), "https" | "wss") {
        Some((url.host()?.to_owned(), url.port_or_known_default()?))
    } else {
        None
    }
}

fn leaf_certificate<H: Handler>(easy: &Easy2<H>) -> Result<X509> {
    let mut info: *mut curl_sys::curl_certinfo = ptr::null_mut();
    // SAFETY: libcurl accepts a pointer to a curl_certinfo pointer for this
    // option. The handle owns the returned data until another use or cleanup.
    let result =
        unsafe { curl_sys::curl_easy_getinfo(easy.raw(), curl_sys::CURLINFO_CERTINFO, &mut info) };
    if result != curl_sys::CURLE_OK {
        return Err(curl::Error::new(result)).context("read the TLS peer certificate");
    }
    // SAFETY: a non-null result refers to the live easy handle's certificate
    // info. Each entry is a libcurl-owned list of NUL-terminated strings.
    let info = unsafe { info.as_ref() }.context("TLS probe returned no certificate info")?;
    ensure!(
        info.num_of_certs > 0 && !info.certinfo.is_null(),
        "TLS probe returned no certificates"
    );
    // SAFETY: the count and pointer were checked above, so entry zero exists.
    let mut field = unsafe { *info.certinfo };
    // SAFETY: each link is either NULL or a live list node owned by libcurl.
    while let Some(entry) = unsafe { field.as_ref() } {
        // SAFETY: libcurl stores a NUL-terminated string in every list node.
        let value = unsafe { CStr::from_ptr(entry.data) }.to_bytes();
        if let Some(pem) = value.strip_prefix(b"Cert:") {
            return X509::from_pem(pem).context("parse the TLS peer certificate");
        }
        field = entry.next;
    }
    anyhow::bail!("TLS probe did not provide the leaf certificate")
}
