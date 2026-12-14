//! Copy public peer metadata while the observed HTTPS transfer is connected.
use foreign_types::ForeignTypeRef;
use openssl::{
    asn1::{Asn1Time, Asn1TimeRef},
    nid::Nid,
    ssl::SslRef,
    x509::X509NameRef,
};
use std::{
    ffi::{c_int, c_void},
    net::{Ipv4Addr, Ipv6Addr},
    num::NonZeroUsize,
    ptr,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TlsConnectionInfo {
    pub protocol: String,
    pub cipher: String,
    pub subject_name: String,
    pub issuer: String,
    pub san_list: Vec<String>,
    pub valid_from: i64,
    pub valid_to: i64,
    pub chain: Vec<Vec<u8>>,
}

impl TlsConnectionInfo {
    pub(crate) fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + self.protocol.capacity()
            + self.cipher.capacity()
            + self.subject_name.capacity()
            + self.issuer.capacity()
            + self.san_list.capacity() * std::mem::size_of::<String>()
            + self.san_list.iter().map(String::capacity).sum::<usize>()
            + self.chain.capacity() * std::mem::size_of::<Vec<u8>>()
            + self.chain.iter().map(Vec::capacity).sum::<usize>()
    }
}

// curl-sys does not expose curl_tlssessioninfo or CURLINFO_TLS_SSL_PTR.
// libcurl's OpenSSL backend ID also covers the AWS-LC build used by Moli.
#[repr(C)]
struct TlsSession {
    backend: c_int,
    internals: *mut c_void,
}
const CURLINFO_TLS_SSL_PTR: curl_sys::CURLINFO = curl_sys::CURLINFO_SLIST + 45;
const CURLSSLBACKEND_OPENSSL: c_int = 1;

/// # Safety
/// The caller must be in the pre-request callback of the live easy handle.
/// The SSL pointer is borrowed from libcurl only for this callback.
pub(crate) unsafe fn capture(
    handle: NonZeroUsize,
    include_chain: bool,
) -> Option<TlsConnectionInfo> {
    let mut session: *const TlsSession = ptr::null();
    // SAFETY: this option accepts a pointer to the session-info pointer.
    let code = unsafe {
        curl_sys::curl_easy_getinfo(
            handle.get() as *mut curl_sys::CURL,
            CURLINFO_TLS_SSL_PTR,
            &mut session,
        )
    };
    if code != curl_sys::CURLE_OK {
        return None;
    }
    // SAFETY: the session belongs to the active easy handle.
    let session = unsafe { session.as_ref() }?;
    if session.backend != CURLSSLBACKEND_OPENSSL || session.internals.is_null() {
        return None;
    }
    // SAFETY: CURLINFO_TLS_SSL_PTR on this backend returns SSL*, owned by
    // libcurl. Only owned metadata leaves this function.
    let ssl = unsafe { SslRef::from_ptr(session.internals.cast()) };
    let leaf = ssl.peer_certificate()?;
    // Only the document certificate API needs DER. Other responses share
    // the leaf details with DevTools without copying the entire chain.
    let mut chain = Vec::new();
    if include_chain {
        chain.push(leaf.to_der().ok()?);
        if let Some(peers) = ssl.peer_cert_chain() {
            for peer in peers {
                let der = peer.to_der().ok()?;
                if der != chain[0] {
                    chain.push(der);
                }
            }
        }
    }
    let san_list = leaf
        .subject_alt_names()
        .into_iter()
        .flatten()
        .filter_map(|name| {
            if let Some(dns) = name.dnsname() {
                return Some(dns.to_owned());
            }
            let bytes = name.ipaddress()?;
            match bytes.len() {
                4 => Some(Ipv4Addr::from(<[u8; 4]>::try_from(bytes).ok()?).to_string()),
                16 => Some(Ipv6Addr::from(<[u8; 16]>::try_from(bytes).ok()?).to_string()),
                _ => None,
            }
        })
        .collect();
    Some(TlsConnectionInfo {
        protocol: ssl.version_str().replace("TLSv", "TLS "),
        cipher: ssl.current_cipher()?.name().to_owned(),
        subject_name: common_name(leaf.subject_name()),
        issuer: common_name(leaf.issuer_name()),
        san_list,
        valid_from: unix_seconds(leaf.not_before())?,
        valid_to: unix_seconds(leaf.not_after())?,
        chain,
    })
}

fn common_name(name: &X509NameRef) -> String {
    name.entries_by_nid(Nid::COMMONNAME)
        .next()
        .and_then(|entry| entry.data().as_utf8().ok())
        .map(|name| name.to_string())
        .unwrap_or_default()
}

fn unix_seconds(time: &Asn1TimeRef) -> Option<i64> {
    let delta = Asn1Time::from_unix(0).ok()?.diff(time).ok()?;
    Some(i64::from(delta.days) * 86_400 + i64::from(delta.secs))
}
