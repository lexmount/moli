use std::{collections::HashMap, sync::Arc};

use anyhow::{Result, anyhow};
use moli_page_types::{
    NavigationHistoryMutation, cross_document_navigation_seed, reload_navigation_seed,
    traversal_navigation_seed_candidate,
};
use moli_session_history::{
    JointSessionHistory, SessionHistoryContextId, SessionHistoryEntry, SessionHistoryStepId,
};
use parking_lot::Mutex;
use url::Url;

use crate::native_bridge::{
    NavigationHistoryDocumentId, NavigationHistoryEntrySeed, NavigationHistorySerializedEntry,
    NestedHistoryStore,
};

/// Native state inherited by an about:blank Document. The protocol transports
/// this snapshot without reconstructing an origin from a URL or JS property.
/// History retains it by Document identity for reload and traversal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RendererAboutDocumentState(Arc<AboutDocumentState>);

#[derive(Debug, PartialEq, Eq)]
struct AboutDocumentState {
    origin: crate::native_bridge::WindowAccessOrigin,
    base_url: Url,
    policy_container: crate::document_runtime::DocumentPolicyContainer,
}

impl RendererAboutDocumentState {
    pub(crate) fn new(
        origin: crate::native_bridge::WindowAccessOrigin,
        base_url: Url,
        policy_container: crate::document_runtime::DocumentPolicyContainer,
    ) -> Self {
        Self(Arc::new(AboutDocumentState {
            origin,
            base_url,
            policy_container,
        }))
    }

    pub(crate) fn origin(&self) -> &crate::native_bridge::WindowAccessOrigin {
        &self.0.origin
    }
    pub(crate) fn base_url(&self) -> &Url {
        &self.0.base_url
    }
    pub(crate) fn policy_container(&self) -> &crate::document_runtime::DocumentPolicyContainer {
        &self.0.policy_container
    }

    pub(crate) fn storage_key(&self) -> Option<moli_storage_key::MoliStorageKey> {
        if self.policy_container().sandbox.forces_opaque_origin {
            return None;
        }
        Url::parse(&self.origin().serialized_origin())
            .ok()
            .map(|url| moli_storage_key::MoliStorageKey::first_party_from_url(&url, None))
    }
}

/// The committed history of a renderer's top-level Document. Publishing a
/// snapshot happens at a history mutation, never while capturing Page state.
/// Browser navigation can read this handle without entering V8, including
/// state updates made while the destination request is waiting for a response.
#[derive(Clone, Debug, Default)]
pub struct RendererNavigationHistory {
    snapshot: Arc<Mutex<Option<Arc<NavigationHistoryEntrySeed>>>>,
    joint: Arc<Mutex<Option<JointSessionHistory>>>,
    nested: NestedHistoryStore,
    pub(crate) input_history: Arc<Mutex<crate::native_bridge::InputHistory>>,
    selected_step: Arc<Mutex<Option<(String, SessionHistoryStepId)>>>,
    about_documents: Arc<Mutex<HashMap<NavigationHistoryDocumentId, RendererAboutDocumentState>>>,
    local_policies:
        Arc<Mutex<HashMap<NavigationHistoryDocumentId, super::RendererNavigationPolicy>>>,
}

impl PartialEq for RendererNavigationHistory {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.snapshot, &other.snapshot)
    }
}

impl Eq for RendererNavigationHistory {}

impl RendererNavigationHistory {
    pub(crate) fn nested_history(&self) -> NestedHistoryStore {
        self.nested.clone()
    }

    /// Window materialization consumes the already committed native records.
    /// It must not create transient replacement identities or a new mutation.
    pub(crate) fn bootstrap_seed(&self) -> Option<Arc<NavigationHistoryEntrySeed>> {
        self.snapshot()
    }

    pub(crate) fn current_document_id(&self) -> Option<NavigationHistoryDocumentId> {
        Some(
            current_entry(self.snapshot()?.as_ref())?
                .document_id
                .clone(),
        )
    }

    pub(crate) fn publish_joint_history(&self, joint: Option<JointSessionHistory>) {
        *self.joint.lock() = joint;
    }

    pub(crate) fn select_joint_traversal(&self, key: String, step: SessionHistoryStepId) {
        *self.selected_step.lock() = Some((key, step));
    }

    pub(crate) fn restore_for(&self, seed: &NavigationHistoryEntrySeed) -> Self {
        if seed
            .activation
            .as_ref()
            .is_some_and(|activation| activation.navigation_type.as_deref() == Some("push"))
            && let Some(joint) = self.joint.lock().as_ref()
        {
            self.nested.prune(
                joint,
                &seed
                    .entries
                    .iter()
                    .map(|entry| entry.document_id.clone())
                    .collect::<Vec<_>>(),
            );
        }
        let current = current_entry(seed);
        let target_step = self.selected_step.lock().as_ref().and_then(|(key, step)| {
            current
                .filter(|entry| entry.key.as_str() == key)
                .map(|_| *step)
        });
        let joint = self.joint.lock().clone().and_then(|mut joint| {
            let current = current_entry(seed)?;
            let entry = SessionHistoryEntry {
                key: moli_session_history::NavigationHistoryEntryKey::from_serialized(
                    crate::context_bootstrap::navigation_entry_public_token(current.key.as_str()),
                ),
                document: current.document_id.clone(),
            };
            match seed.session_history.commit {
                moli_page_types::SessionHistoryCommit::Push => {
                    joint.push(SessionHistoryContextId::ROOT, entry)
                }
                moli_page_types::SessionHistoryCommit::Traverse => {
                    let step = target_step
                        .or(seed.session_history.target_step)
                        .or_else(|| {
                            joint.step_for_entry(SessionHistoryContextId::ROOT, &entry.key)
                        })?;
                    let plan = joint.plan_traversal(step)?;
                    joint.commit_traversal(&plan)?;
                }
                _ => joint.replace(SessionHistoryContextId::ROOT, entry),
            }
            Some(joint)
        });
        Self {
            snapshot: Arc::new(Mutex::new(Some(Arc::new(seed.clone())))),
            joint: Arc::new(Mutex::new(joint)),
            nested: self.nested.clone(),
            input_history: self.input_history.clone(),
            selected_step: Arc::default(),
            about_documents: self.about_documents.clone(),
            local_policies: self.local_policies.clone(),
        }
    }

    pub(crate) fn joint_position(&self) -> Option<moli_session_history::SessionHistoryPosition> {
        self.joint
            .lock()
            .as_ref()
            .map(JointSessionHistory::position)
    }

    pub(crate) fn install_joint_history(&self, history: &mut JointSessionHistory) {
        if let Some(joint) = self.joint.lock().clone() {
            *history = joint;
        }
    }
    pub(crate) fn publish(
        &self,
        seed: NavigationHistoryEntrySeed,
        state: Option<RendererAboutDocumentState>,
        policy: Option<super::RendererNavigationPolicy>,
    ) {
        if let Some(history) = seed.session_history.traversable.as_deref() {
            *self.joint.lock() = Some(history.clone());
        }
        let mut policies = self.local_policies.lock();
        policies.retain(|document, _| {
            seed.entries
                .iter()
                .any(|entry| &entry.document_id == document)
        });
        if let Some(policy) = policy
            && let Some(entry) = current_entry(&seed)
        {
            // A history Document keeps its creation policy. Target meta and
            // later mutations in the creator are not a new navigation response.
            policies.entry(entry.document_id.clone()).or_insert(policy);
        }
        drop(policies);
        let mut documents = self.about_documents.lock();
        documents.retain(|document, _| {
            seed.entries
                .iter()
                .any(|entry| &entry.document_id == document)
        });
        if let Some(state) = state
            && let Some(entry) = current_entry(&seed)
        {
            documents.insert(entry.document_id.clone(), state);
        }
        // Publish the seed only after its inherited state is available to a
        // browser navigation reading this handle from another thread.
        *self.snapshot.lock() = Some(Arc::new(seed));
    }

    fn snapshot(&self) -> Option<Arc<NavigationHistoryEntrySeed>> {
        self.snapshot.lock().clone()
    }

    pub fn navigate(
        &self,
        url: &Url,
        mutation: NavigationHistoryMutation,
    ) -> Option<RendererNavigationHistoryRequest> {
        let source = self.snapshot()?;
        let current = current_entry(&source)?;
        let seed = cross_document_navigation_seed(
            source.entries.clone(),
            source.current_index,
            current.index,
            url,
            mutation,
            moli_page_types::NavigationSourceDocument::NonInitial,
        );
        Some(self.request(seed))
    }

    pub fn reload(&self) -> Option<RendererNavigationHistoryRequest> {
        let source = self.snapshot()?;
        Some(self.request(reload_navigation_seed(
            source.entries.clone(),
            source.current_index,
            moli_page_types::NavigationSourceDocument::NonInitial,
        )?))
    }

    fn traversal_target(
        &self,
        delta: i64,
    ) -> Option<(
        Arc<NavigationHistoryEntrySeed>,
        u32,
        Option<SessionHistoryStepId>,
    )> {
        let source = self.snapshot()?;
        let joint = self.joint.lock();
        let (index, step) = if let Some(joint) = joint.as_ref() {
            let step = joint.step_by_delta(delta)?;
            let entry = joint.entry_at(step, SessionHistoryContextId::ROOT)?;
            let index = source
                .entries
                .iter()
                .find(|candidate| {
                    crate::context_bootstrap::navigation_entry_public_token(candidate.key.as_str())
                        == entry.key.as_str()
                })?
                .history_index;
            (index, Some(step))
        } else {
            (
                u32::try_from(i64::from(source.current_index).checked_add(delta)?).ok()?,
                None,
            )
        };
        Some((source, index, step))
    }

    pub fn traverse(&self, delta: i64) -> Option<RendererNavigationHistoryRequest> {
        let (source, target_index, step) = self.traversal_target(delta)?;
        let mut candidate = traversal_navigation_seed_candidate(
            source.entries.clone(),
            source.current_index,
            target_index,
            moli_page_types::NavigationSourceDocument::NonInitial,
        )?;
        candidate.seed.session_history.target_step = step;
        Some(self.request(candidate.seed))
    }

    pub fn traversal_is_same_document(&self, delta: i64) -> Option<bool> {
        let (source, target_index, _) = self.traversal_target(delta)?;
        let current = current_entry(&source)?;
        let target = source
            .entries
            .iter()
            .find(|entry| entry.history_index == target_index)?;
        Some(current.document_id == target.document_id)
    }

    pub(crate) fn request(
        &self,
        seed: NavigationHistoryEntrySeed,
    ) -> RendererNavigationHistoryRequest {
        let source_index = self.snapshot().map(|source| source.current_index);
        let about_document_state = current_entry(&seed)
            .and_then(|entry| self.about_documents.lock().get(&entry.document_id).cloned());
        let history_policy_container = seed
            .activation
            .as_ref()
            .filter(|activation| {
                matches!(
                    activation.navigation_type.as_deref(),
                    Some("reload" | "traverse")
                )
            })
            .and_then(|_| current_entry(&seed))
            .and_then(|entry| self.local_policies.lock().get(&entry.document_id).cloned());
        let initial_empty_source = seed.activation.as_ref().is_some_and(|activation| {
            activation.source_document == moli_page_types::NavigationSourceDocument::InitialEmpty
        });
        RendererNavigationHistoryRequest {
            source: self.clone(),
            requested: Arc::new(seed),
            source_index,
            initial_empty_source,
            selected_step: self.selected_step.lock().clone(),
            about_document_state,
            history_policy_container,
        }
    }
}

/// One frozen navigation operation with a live source-history handle. The
/// request retains its destination identity/state while reading the latest
/// committed source entries at Document creation. Equality compares the same
/// captured request, not the contents of JavaScript structured-clone payloads.
#[derive(Clone, Debug)]
pub struct RendererNavigationHistoryRequest {
    source: RendererNavigationHistory,
    requested: Arc<NavigationHistoryEntrySeed>,
    source_index: Option<u32>,
    initial_empty_source: bool,
    selected_step: Option<(String, SessionHistoryStepId)>,
    about_document_state: Option<RendererAboutDocumentState>,
    history_policy_container: Option<super::RendererNavigationPolicy>,
}

impl PartialEq for RendererNavigationHistoryRequest {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && Arc::ptr_eq(&self.requested, &other.requested)
            && self.initial_empty_source == other.initial_empty_source
            && self.about_document_state == other.about_document_state
            && self.history_policy_container == other.history_policy_container
    }
}

impl Eq for RendererNavigationHistoryRequest {}

impl RendererNavigationHistoryRequest {
    pub(crate) fn history_policy_container(
        &self,
        final_url: &Url,
    ) -> Option<super::RendererNavigationPolicy> {
        matches!(final_url.scheme(), "blob" | "data")
            .then(|| self.history_policy_container.clone())
            .flatten()
    }

    /// A new about:blank navigation inherits its initiator's frozen state.
    /// Reload and traversal retain the destination Document's recorded state.
    pub fn with_about_document_state(mut self, state: Option<RendererAboutDocumentState>) -> Self {
        if !matches!(self.navigation_type(), Some("reload" | "traverse")) {
            self.about_document_state = state;
        }
        self
    }

    pub(crate) fn about_document_state(
        &self,
        final_url: &Url,
    ) -> Option<RendererAboutDocumentState> {
        moli_url::is_about_blank(final_url)
            .then(|| self.about_document_state.clone())
            .flatten()
    }

    pub(crate) fn source_history(&self) -> RendererNavigationHistory {
        let mut source = self.source.clone();
        source.selected_step = Arc::new(Mutex::new(self.selected_step.clone()));
        source
    }
    /// The browser owns the initial-empty Document lifecycle. Its first
    /// navigation has no activation source. Same-document URL updates do not
    /// change that lifecycle state.
    pub fn with_initial_empty_source(mut self) -> Self {
        self.initial_empty_source = true;
        self
    }

    fn finish_seed(
        &self,
        mut seed: NavigationHistoryEntrySeed,
        final_url: &Url,
    ) -> NavigationHistoryEntrySeed {
        // A new top-level Document rebuilds its joint history from this list.
        // Bootstrap snapshots may give about:blank and its successor the same
        // Navigation ordinal. Retained browser entries need distinct steps,
        // otherwise forward traversal can skip that successor. Public entry
        // indices are computed separately from the exposed same-origin list.
        for entry in &mut seed.entries {
            entry.index = entry.history_index;
        }
        if let Some(from) = seed
            .activation
            .as_mut()
            .and_then(|activation| activation.from.as_mut())
        {
            from.index = from.history_index;
        }
        if self.navigation_type() == Some("traverse") {
            seed.session_history.target_step = self.requested.session_history.target_step;
        }
        update_destination_url(&mut seed, final_url);
        if self.initial_empty_source
            && let Some(activation) = &mut seed.activation
        {
            activation.source_document = moli_page_types::NavigationSourceDocument::InitialEmpty;
            activation.from = None;
        }
        seed
    }

    pub fn navigation_type(&self) -> Option<&str> {
        self.requested
            .activation
            .as_ref()?
            .navigation_type
            .as_deref()
    }

    pub fn traversal_delta(&self) -> Option<i64> {
        if self.navigation_type() != Some("traverse") {
            return None;
        }
        Some(i64::from(self.requested.current_index) - i64::from(self.source_index?))
    }

    pub(crate) fn resolve(&self, final_url: &Url) -> Result<NavigationHistoryEntrySeed> {
        let Some(source) = self.source.snapshot() else {
            return Ok(self.finish_seed(self.requested.as_ref().clone(), final_url));
        };
        let requested = current_entry(&self.requested)
            .ok_or_else(|| anyhow!("missing navigation history destination"))?;
        let current =
            current_entry(&source).ok_or_else(|| anyhow!("missing navigation history source"))?;
        let mut seed = match self.navigation_type() {
            Some("push" | "replace") => {
                let mutation = if self.navigation_type() == Some("replace") {
                    NavigationHistoryMutation::Replace
                } else {
                    NavigationHistoryMutation::Push
                };
                let mut seed = cross_document_navigation_seed(
                    source.entries.clone(),
                    source.current_index,
                    current.index,
                    final_url,
                    mutation,
                    moli_page_types::NavigationSourceDocument::from_initial_empty(
                        self.initial_empty_source,
                    ),
                );
                let entry = seed
                    .entries
                    .iter_mut()
                    .find(|entry| entry.history_index == seed.current_index)
                    .expect("a new navigation has a destination entry");
                entry.id = requested.id.clone();
                entry.document_id = requested.document_id.clone();
                if mutation == NavigationHistoryMutation::Push {
                    entry.key = requested.key.clone();
                }
                entry.history_state = requested.history_state.clone();
                entry.navigation_state = requested.navigation_state.clone();
                seed
            }
            Some("reload") => reload_navigation_seed(
                source.entries.clone(),
                source.current_index,
                moli_page_types::NavigationSourceDocument::from_initial_empty(
                    self.initial_empty_source,
                ),
            )
            .ok_or_else(|| anyhow!("missing reload history entry"))?,
            Some("traverse") => {
                let target = source
                    .entries
                    .iter()
                    .find(|entry| entry.key == requested.key)
                    .ok_or_else(|| anyhow!("history traversal destination was removed"))?;
                traversal_navigation_seed_candidate(
                    source.entries.clone(),
                    source.current_index,
                    target.history_index,
                    moli_page_types::NavigationSourceDocument::from_initial_empty(
                        self.initial_empty_source,
                    ),
                )
                .ok_or_else(|| {
                    anyhow!("history traversal destination no longer requires a new Document")
                })?
                .seed
            }
            _ => self.requested.as_ref().clone(),
        };
        // about:blank's URL does not identify its inherited origin. Use the
        // destination Document state and the source's native history record.
        let destination_origin = self
            .about_document_state(final_url)
            .map(|state| state.origin().serialized_origin())
            .unwrap_or_else(|| moli_url::origin_ascii_serialization(final_url));
        let traversed_indices = source.current_index.min(seed.current_index)
            ..=source.current_index.max(seed.current_index);
        let source_is_contiguous = self.navigation_type() != Some("traverse")
            || source
                .entries
                .iter()
                .filter(|entry| traversed_indices.contains(&entry.history_index))
                .all(|entry| entry.document_origin == destination_origin);
        if let Some(activation) = &mut seed.activation {
            activation.from = (destination_origin != "null"
                && current.document_origin == destination_origin
                && source_is_contiguous)
                .then(|| current.clone());
        }
        Ok(self.finish_seed(seed, final_url))
    }
}

fn current_entry(seed: &NavigationHistoryEntrySeed) -> Option<&NavigationHistorySerializedEntry> {
    seed.entries
        .iter()
        .find(|entry| entry.history_index == seed.current_index)
}

fn update_destination_url(seed: &mut NavigationHistoryEntrySeed, final_url: &Url) {
    if let Some(entry) = seed
        .entries
        .iter_mut()
        .find(|entry| entry.history_index == seed.current_index)
    {
        entry.url = final_url.to_string();
        if let Some(activation) = &mut seed.activation {
            activation.entry = entry.clone();
        }
    }
}

#[cfg(test)]
mod policy_history_tests {
    use super::*;
    use crate::content_security_policy::ContentSecurityPolicy;
    use crate::document_runtime::DocumentPolicyContainer;
    use crate::runtime::RendererNavigationPolicy;

    #[test]
    fn local_history_policy_is_frozen_by_document_identity() {
        let url = Url::parse("blob:https://creator.test/original").unwrap();
        let history = RendererNavigationHistory::default();
        let seed = moli_page_types::initial_navigation_history_seed(true, url.as_str());
        let mut policy = DocumentPolicyContainer {
            inherited_meta_content_security_policies: vec![ContentSecurityPolicy::from_meta(
                "img-src 'none'".to_owned(),
            )],
            content_security_policy_self_url: Some(
                Url::parse("https://creator.test/source").unwrap(),
            ),
            ..Default::default()
        };
        let original = RendererNavigationPolicy::capture(&policy);
        history.publish(seed.clone(), None, Some(original.clone()));
        policy
            .inherited_meta_content_security_policies
            .push(ContentSecurityPolicy::from_meta(
                "script-src 'none'".to_owned(),
            ));
        history.publish(seed, None, Some(RendererNavigationPolicy::capture(&policy)));
        assert_eq!(
            history.reload().unwrap().history_policy_container(&url),
            Some(original.clone())
        );
        assert!(
            history
                .navigate(&url, NavigationHistoryMutation::Replace)
                .unwrap()
                .history_policy_container(&url)
                .is_none()
        );

        let away = Url::parse("https://away.test/page").unwrap();
        let next = history
            .navigate(&away, NavigationHistoryMutation::Push)
            .unwrap()
            .resolve(&away)
            .unwrap();
        let restored = history.restore_for(&next);
        restored.publish(next, None, None);
        assert_eq!(
            restored
                .traverse(-1)
                .unwrap()
                .history_policy_container(&url),
            Some(original)
        );
        assert!(
            restored
                .reload()
                .unwrap()
                .history_policy_container(&away)
                .is_none()
        );
    }

    #[test]
    fn local_history_policy_precedes_initiator_without_copying_other_authority() {
        let url = Url::parse("blob:https://creator.test/policy").unwrap();
        let policy = RendererNavigationPolicy::capture(&DocumentPolicyContainer {
            inherited_meta_content_security_policies: vec![ContentSecurityPolicy::from_meta(
                "img-src 'none'".to_owned(),
            )],
            document_referrer: "https://secret.test/source".to_owned(),
            cross_origin_isolated: true,
            credentialless: true,
            sandbox: crate::document_runtime::DocumentSandboxPolicy {
                forces_opaque_origin: true,
                ..Default::default()
            },
            ..Default::default()
        });
        let initiator = RendererNavigationPolicy::capture(&DocumentPolicyContainer {
            inherited_meta_content_security_policies: vec![ContentSecurityPolicy::from_meta(
                "script-src 'none'".to_owned(),
            )],
            ..Default::default()
        });
        let result = DocumentPolicyContainer::for_navigation_response(
            &[],
            &url,
            None,
            Some(&policy),
            Some(&initiator),
        );
        assert_eq!(
            result.inherited_meta_content_security_policies,
            vec![ContentSecurityPolicy::from_meta(
                "img-src 'none'".to_owned()
            )]
        );
        assert!(result.document_referrer.is_empty());
        assert!(
            !result.cross_origin_isolated
                && !result.credentialless
                && !result.sandbox.forces_opaque_origin
        );
        let network = DocumentPolicyContainer::for_navigation_response(
            &[],
            &Url::parse("https://network.test/page").unwrap(),
            None,
            Some(&policy),
            Some(&initiator),
        );
        assert!(network.inherited_meta_content_security_policies.is_empty());
    }
}
