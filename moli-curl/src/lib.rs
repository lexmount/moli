//! Shared libcurl multi scheduler for Moli network requests.

mod connection_timing;
mod dns_adapter;
mod doh;
mod host_resolve;
mod http;
mod network_policy;
mod proxy;
mod runtime;
mod tls;
pub mod websocket;

pub use connection_timing::CurlConnectionTiming;
pub use dns_adapter::{CurlDnsResolution, CurlDnsTiming};
pub use doh::{DnsOverHttps, EchMode};
pub use host_resolve::{HostResolveConfig, HostResolveOverrides};
pub use http::{CurlHttpSender, CurlMultiCompletion, CurlMultiJob, CurlOriginKey, CurlSubmitError};
pub use network_policy::NetworkAddressPolicy;
pub use proxy::{
    ConnectionDnsEndpoint, ConnectionEndpointRole, ConnectionResolution, ProxyRoute, ProxyScheme,
    ProxyTargetResolution, SelectedProxy, select_proxy_route, select_proxy_route_with_env,
};
pub use runtime::{CurlMultiRuntime, CurlMultiRuntimeConfig, CurlTransferId};
#[cfg(feature = "tls-certificate-exceptions")]
pub use tls::CurlTlsCertificateExceptions;
pub use tls::CurlTlsConfig;
