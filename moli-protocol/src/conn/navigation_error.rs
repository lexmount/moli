use std::{error::Error, fmt};

pub(crate) use moli_core::network::{NavigationNetworkError, NavigationNetworkErrorKind};

/// A navigation request rejected by `Network.setBlockedURLs`.
///
/// The protocol boundary preserves its canonical error text independently of
/// diagnostic context on other navigation failures.
#[derive(Debug)]
pub(crate) struct NavigationRequestBlocked;

impl fmt::Display for NavigationRequestBlocked {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("net::ERR_BLOCKED_BY_CLIENT")
    }
}

impl Error for NavigationRequestBlocked {}
