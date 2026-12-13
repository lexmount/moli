//! Bounded process-level DNS resolution for Moli network runtimes.
//!
//! This crate owns DNS lookup identity, positive caching, in-flight lookup
//! coalescing, and the bounded worker pool for system DNS and DoH. It deliberately
//! does not know about HTTP proxy policy, libcurl handles, browser pages, or
//! renderer lifecycle. Callers decide whether a request should use this
//! resolver and how a successful address list is installed on their transport.

mod doh;
mod identity;
mod lookup;
mod positive_cache;
mod service;
mod state;
mod worker_pool;

#[cfg(test)]
mod tests;

pub use doh::{DohQuery, DohResponse};
pub use identity::{DnsCachePartition, DnsTarget};
pub use lookup::{DnsAnswer, DnsAnswerResult, DnsLookupResult};
pub use service::DnsResolverService;
