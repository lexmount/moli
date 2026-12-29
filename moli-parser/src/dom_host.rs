use std::ops::{Deref, DerefMut};

use moli_dom::native::DomHost;

/// A streaming parser can hand off its own host. A synchronous inert parse
/// borrows the caller's host for the lifetime of the tree builder.
pub(super) enum ParserDomHost<'a> {
    Owned(Box<DomHost>),
    Borrowed(&'a mut DomHost),
}

impl Deref for ParserDomHost<'_> {
    type Target = DomHost;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Owned(dom_host) => dom_host.as_ref(),
            Self::Borrowed(dom_host) => dom_host,
        }
    }
}

impl DerefMut for ParserDomHost<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Owned(dom_host) => dom_host.as_mut(),
            Self::Borrowed(dom_host) => dom_host,
        }
    }
}

impl ParserDomHost<'_> {
    pub(super) fn into_owned(self) -> DomHost {
        let Self::Owned(host) = self else {
            unreachable!("a borrowed document stays in its original DOM host");
        };
        *host
    }
}
