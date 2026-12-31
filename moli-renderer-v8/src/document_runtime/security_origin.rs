use super::{DocumentPolicyContainer, DocumentSandboxPolicy};
use moli_url::WebOrigin;
use url::Url;

/// The effective authority of a committed Document. A sandboxed origin
/// retains no tuple to be recovered by a loader or a later document.open().
/// Opaque Window identity is owned by the LocalWindow, never by the serialized
/// value "null".
#[derive(Clone, Debug)]
pub(crate) enum DocumentOrigin {
    Resolved(WebOrigin),
    Sandboxed,
}

impl DocumentOrigin {
    pub(crate) fn resolve(policy: DocumentSandboxPolicy, candidate: &str) -> Self {
        Self::from_candidate(policy, WebOrigin::from_serialized(candidate))
    }

    fn from_candidate(policy: DocumentSandboxPolicy, origin: WebOrigin) -> Self {
        if policy.forces_opaque_origin {
            Self::Sandboxed
        } else {
            Self::Resolved(origin)
        }
    }

    pub(crate) fn web_origin(&self) -> &WebOrigin {
        match self {
            Self::Resolved(origin) => origin,
            Self::Sandboxed => &WebOrigin::Opaque,
        }
    }

    pub(crate) fn serialized(&self) -> &str {
        self.web_origin().ascii_serialization()
    }
}

/// Origin and policy are installed in the same transition. Consumers cannot
/// replace either field independently.
#[derive(Clone, Debug)]
pub(crate) struct CommittedDocumentSecurity {
    origin: DocumentOrigin,
    policy: DocumentPolicyContainer,
}

impl CommittedDocumentSecurity {
    pub(crate) fn for_navigation(
        url: &Url,
        inherited: Option<&str>,
        policy: DocumentPolicyContainer,
    ) -> Self {
        let candidate =
            inherited.map_or_else(|| WebOrigin::from_url(url), WebOrigin::from_serialized);
        Self {
            origin: DocumentOrigin::from_candidate(policy.sandbox, candidate),
            policy,
        }
    }

    pub(crate) fn new(candidate: &str, policy: DocumentPolicyContainer) -> Self {
        Self {
            origin: DocumentOrigin::resolve(policy.sandbox, candidate),
            policy,
        }
    }

    /// Some main-frame navigations finish installing their response policy
    /// after the initial loader is bound. Preserve any inherited origin unless
    /// the sandbox actually changes the origin requirement.
    pub(crate) fn finalize_navigation_policy(
        &mut self,
        url: &Url,
        policy: DocumentPolicyContainer,
    ) -> Option<DocumentOrigin> {
        if self.policy.sandbox.forces_opaque_origin == policy.sandbox.forces_opaque_origin {
            self.policy = policy;
            return None;
        }
        *self = Self::for_navigation(url, None, policy);
        Some(self.origin.clone())
    }

    pub(crate) fn origin(&self) -> &DocumentOrigin {
        &self.origin
    }

    pub(crate) fn policy(&self) -> &DocumentPolicyContainer {
        &self.policy
    }
}
