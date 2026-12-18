//! Transport metadata collected only for fully observed HTTP transfers.
use std::{
    ffi::c_long,
    num::{NonZeroU64, NonZeroUsize},
    time::{Duration, Instant},
};

use crate::{NetworkConnectionInfo, NetworkResponseTiming};

// curl-sys does not expose these CURLINFO_OFF_T selectors from curl.h.
#[repr(u32)]
enum TransferInfo {
    NameLookup = 51,
    Connect = 52,
    PreTransfer = 53,
    StartTransfer = 54,
    AppConnect = 56,
    ConnectionId = 64,
    PostTransfer = 67,
}

/// Only used from the callbacks of the easy handle that owns this handler.
pub(super) struct NetworkObservationHandle {
    pub(super) easy: NonZeroUsize,
    #[cfg(feature = "tls-observation")]
    pub(super) tls_include_chain: Option<bool>,
}

impl NetworkObservationHandle {
    fn info(&self, field: TransferInfo) -> Option<u64> {
        const CURLINFO_OFF_T: curl_sys::CURLINFO = 0x600000;
        let mut value: curl_sys::curl_off_t = 0;
        // SAFETY: the handle is live on this callback's thread. Every selector
        // in TransferInfo takes a curl_off_t output pointer.
        let code = unsafe {
            curl_sys::curl_easy_getinfo(
                self.easy.get() as *mut curl_sys::CURL,
                CURLINFO_OFF_T + field as curl_sys::CURLINFO,
                &mut value,
            )
        };
        if code != curl_sys::CURLE_OK {
            return None;
        }
        u64::try_from(value).ok()
    }

    pub(super) fn connection(&self, primary_ip: &str, primary_port: u16) -> NetworkConnectionInfo {
        let mut connects: c_long = 0;
        // SAFETY: called from prereq on this easy handle. NUM_CONNECTS takes a long*.
        let code = unsafe {
            curl_sys::curl_easy_getinfo(
                self.easy.get() as *mut curl_sys::CURL,
                curl_sys::CURLINFO_NUM_CONNECTS,
                &mut connects,
            )
        };
        NetworkConnectionInfo {
            id: self
                .info(TransferInfo::ConnectionId)
                .map(|id| NonZeroU64::MIN.saturating_add(id)),
            reused: code == curl_sys::CURLE_OK && connects == 0,
            peer: primary_ip
                .parse()
                .ok()
                .map(|ip| std::net::SocketAddr::new(ip, primary_port)),
            timing: None,
            #[cfg(feature = "tls-observation")]
            tls: self.tls_include_chain.and_then(|include_chain| {
                // SAFETY: prereq runs after the TLS handshake, before the request.
                unsafe { crate::tls_observation::capture(self.easy, include_chain) }
                    .map(std::sync::Arc::new)
            }),
        }
    }

    pub(super) fn timing(&self) -> Option<NetworkResponseTiming> {
        // Anchor libcurl's transfer offsets on the first response byte, even
        // when an informational response precedes the final header block.
        let now = Instant::now();
        let headers_start_us = self
            .info(TransferInfo::StartTransfer)
            .filter(|&us| us > 0)?;
        let request_start = now.checked_sub(Duration::from_micros(headers_start_us))?;
        let send_start_us = self.info(TransferInfo::PreTransfer).unwrap_or_default();
        Some(NetworkResponseTiming {
            request_start,
            dns_end_us: self.info(TransferInfo::NameLookup).unwrap_or_default(),
            connect_end_us: self.info(TransferInfo::Connect).unwrap_or_default(),
            tls_end_us: self.info(TransferInfo::AppConnect).unwrap_or_default(),
            send_start_us,
            send_end_us: self
                .info(TransferInfo::PostTransfer)
                .unwrap_or_default()
                .max(send_start_us),
            headers_start_us,
            headers_end_us: headers_start_us,
        })
    }
}
