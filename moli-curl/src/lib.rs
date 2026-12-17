//! Shared libcurl multi scheduler for Moli network requests.

mod dns_adapter;
mod doh;
mod host_resolve;
mod http;
pub mod net_profile;
mod network_policy;
mod proxy;
mod runtime;
mod tls;
pub mod websocket;

pub use dns_adapter::CurlDnsResolution;
pub use doh::{DnsOverHttps, EchMode};
pub use host_resolve::{HostResolveConfig, HostResolveOverrides};
pub use http::{CurlHttpSender, CurlMultiCompletion, CurlMultiJob, CurlOriginKey, CurlSubmitError};
pub use net_profile::NetProfile;
pub use network_policy::NetworkAddressPolicy;
pub use proxy::{
    ConnectionDnsEndpoint, ConnectionEndpointRole, ConnectionResolution, ProxyRoute, ProxyScheme,
    ProxyTargetResolution, SelectedProxy, select_proxy_route, select_proxy_route_with_env,
};
pub use runtime::{CurlMultiRuntime, CurlMultiRuntimeConfig, CurlTransferId};
#[cfg(feature = "tls-certificate-exceptions")]
pub use tls::CurlTlsCertificateExceptions;
pub use tls::CurlTlsConfig;
