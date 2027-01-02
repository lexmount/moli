use moli_core::page::SessionHistoryUpdateKind;
use moli_page_types::{
    BrowserHistoryOperation, BrowserHistoryUpdate, CommittedHistoryEntry, NavigationHistoryMutation,
};
use moli_session_history::{
    NavigationHistoryDocumentId, SessionHistoryContextId, SessionHistoryPosition,
    SessionHistoryStepId,
};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageNavigationHistoryEntry {
    pub id: i32,
    pub step: Option<SessionHistoryStepId>,
    pub url: String,
    pub user_typed_url: String,
    pub title: String,
    pub transition_type: String,
    pub document_id: NavigationHistoryDocumentId,
    pub browsing_context_group: Option<moli_core::page::RendererBrowsingContextGroup>,
}

/// Every joint step has a distinct CDP id, but a child push continues to
/// reference the same main-frame entry. Only the CDP snapshot flattens them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HistoryStep {
    id: i32,
    step: Option<SessionHistoryStepId>,
    root: usize,
    transition_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RootEntry {
    saved: Option<Arc<moli_page_types::NavigationHistorySerializedEntry>>,
    url: String,
    user_typed_url: String,
    title: String,
    document_id: NavigationHistoryDocumentId,
    browsing_context_group: Option<moli_core::page::RendererBrowsingContextGroup>,
}

impl From<PageNavigationHistoryEntry> for RootEntry {
    fn from(entry: PageNavigationHistoryEntry) -> Self {
        Self {
            saved: None,
            url: entry.url,
            user_typed_url: entry.user_typed_url,
            title: entry.title,
            document_id: entry.document_id,
            browsing_context_group: entry.browsing_context_group,
        }
    }
}

/// Selection frozen with a navigation; redirects only determine whether its
/// final site still belongs to the previous browsing context group.
#[derive(Clone, Debug)]
pub(crate) struct NavigationBrowsingContextGroup {
    current: moli_core::page::RendererBrowsingContextGroup,
    cross_site_replacement: Option<(url::Url, moli_core::page::RendererBrowsingContextGroup)>,
}

impl NavigationBrowsingContextGroup {
    pub(crate) fn resolve(
        &self,
        final_url: &url::Url,
    ) -> moli_core::page::RendererBrowsingContextGroup {
        if let Some((previous_url, replacement)) = &self.cross_site_replacement
            && !moli_url::is_about_blank(final_url)
            && !matches!(final_url.scheme(), "data" | "file")
            && !moli_site::same_site_urls(previous_url, final_url, true)
        {
            return replacement.clone();
        }
        self.current.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingNavigationHistoryUpdate {
    Append(&'static str),
    ReplaceCurrent(&'static str),
    ReloadCurrent {
        transition_type: Option<&'static str>,
    },
    ReplaceInitialEmptyDocument(&'static str),
    TraverseToEntry {
        entry_id: i32,
        step: Option<SessionHistoryStepId>,
        saved: Option<Arc<moli_page_types::NavigationHistorySerializedEntry>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetNavigationHistoryState {
    steps: Vec<HistoryStep>,
    roots: Vec<RootEntry>,
    current_index: Option<usize>,
    next_entry_id: i32,

    pending_update: Option<PendingNavigationHistoryUpdate>,
    initial_auxiliary_document_entry: bool,
    /// The Document whose commit has already been recorded in history.
    pub(crate) recorded_document: Option<(
        super::identity::RendererPageResidenceIdentity,
        moli_core::page::RendererDocumentToken,
    )>,
}

impl Default for TargetNavigationHistoryState {
    fn default() -> Self {
        Self {
            steps: Vec::new(),
            roots: Vec::new(),
            current_index: None,
            next_entry_id: 1,

            pending_update: None,
            initial_auxiliary_document_entry: false,
            recorded_document: None,
        }
    }
}

impl TargetNavigationHistoryState {
    pub(super) fn entry_for_page_snapshot(
        &mut self,
        page_snapshot: (String, String),
    ) -> PageNavigationHistoryEntry {
        let (url, title) = page_snapshot;
        PageNavigationHistoryEntry {
            id: self.allocate_entry_id(),
            user_typed_url: url.clone(),
            url,
            title,
            transition_type: "typed".to_owned(),
            step: None,
            document_id: NavigationHistoryDocumentId::allocate(),
            browsing_context_group: None,
        }
    }

    pub(super) fn reconcile_page_snapshot(
        &mut self,
        page_snapshot: Option<(String, String)>,
        committed_title: Option<&str>,
    ) {
        let Some(mut page_snapshot) = page_snapshot else {
            return;
        };
        if let Some(title) = committed_title {
            page_snapshot.1 = title.to_owned();
        }
        if !self.is_empty() {
            let (_, title) = page_snapshot;
            self.refresh_current_entry_title(title);
            return;
        }
        let entry = self.entry_for_page_snapshot(page_snapshot);
        self.seed_entry(entry);
    }

    pub(crate) fn browsing_context_group_for_navigation(
        &self,
        current: moli_core::page::RendererBrowsingContextGroup,
        current_url: Option<&url::Url>,
        browser_initiated: bool,
    ) -> NavigationBrowsingContextGroup {
        if let Some(PendingNavigationHistoryUpdate::TraverseToEntry { entry_id: id, .. }) =
            self.pending_update
            && let Some(group) = self
                .steps
                .iter()
                .find(|entry| entry.id == id)
                .and_then(|step| self.roots[step.root].browsing_context_group.clone())
        {
            return NavigationBrowsingContextGroup {
                current: group,
                cross_site_replacement: None,
            };
        }
        let force_swap = browser_initiated
            && matches!(
                self.pending_update,
                None | Some(PendingNavigationHistoryUpdate::Append(
                    "typed" | "auto_bookmark" | "generated" | "keyword"
                ))
            );
        let cross_site_replacement = current_url
            .filter(|url| force_swap && !moli_url::is_about_blank(url))
            .map(|url| {
                (
                    url.clone(),
                    moli_core::page::RendererBrowsingContextGroup::default(),
                )
            });
        NavigationBrowsingContextGroup {
            current,
            cross_site_replacement,
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    pub(crate) fn browser_history_update(&self) -> BrowserHistoryUpdate {
        use BrowserHistoryOperation::{Navigate, Reload, ReplaceInitial, Traverse};
        use NavigationHistoryMutation::{Push, Replace};
        use PendingNavigationHistoryUpdate as Pending;

        let current = self.current_index.unwrap_or(0);
        let length = self.steps.len().max(1);
        let (operation, index, length) = match &self.pending_update {
            Some(Pending::ReloadCurrent { .. }) => (Reload, current, length),
            Some(Pending::ReplaceInitialEmptyDocument(_)) => (ReplaceInitial, current, length),
            Some(Pending::ReplaceCurrent(_)) => (Navigate(Replace), current, length),
            Some(Pending::TraverseToEntry {
                entry_id,
                step,
                saved,
            }) => {
                // Fetch continuation can prepare the response after the
                // original step was pruned. Retain the admitted selection.
                let (index, length) = self
                    .steps
                    .iter()
                    .position(|entry| entry.id == *entry_id)
                    .map_or((current + 1, current + 2), |index| (index, length));
                (
                    Traverse {
                        step: *step,
                        saved: saved.clone(),
                    },
                    index,
                    length,
                )
            }
            Some(Pending::Append(_)) | None => {
                let index = self.current_index.map_or(0, |index| index + 1);
                (Navigate(Push), index, index + 1)
            }
        };
        BrowserHistoryUpdate::new(
            operation,
            SessionHistoryPosition::new(index, length)
                .expect("browser session history position must be valid"),
            false,
        )
    }

    pub(crate) fn allocate_entry_id(&mut self) -> i32 {
        let id = self.next_entry_id;
        self.next_entry_id = self
            .next_entry_id
            .checked_add(1)
            .expect("Page navigation history entry id overflow");
        id
    }

    fn truncate_forward(&mut self) {
        if let Some(index) = self.current_index {
            self.steps.truncate(index + 1);
            self.roots.truncate(self.steps[index].root + 1);
        }
    }

    fn replace_current_entry(&mut self, mut entry: PageNavigationHistoryEntry) {
        let Some(index) = self.current_index else {
            self.seed_entry(entry);
            return;
        };
        let step = &mut self.steps[index];
        step.step = entry.step.or(step.step);
        step.transition_type = std::mem::take(&mut entry.transition_type);
        self.roots[step.root] = entry.into();
    }

    pub(crate) fn mark_reload(&mut self) {
        self.pending_update = Some(PendingNavigationHistoryUpdate::ReloadCurrent {
            transition_type: Some("reload"),
        });
    }

    pub(crate) fn mark_auxiliary_navigation(
        &mut self,
        kind: moli_core::page::RendererAuxiliaryNavigationKind,
    ) {
        use moli_core::page::RendererAuxiliaryNavigationKind;
        self.pending_update = Some(match kind {
            RendererAuxiliaryNavigationKind::Assign => {
                PendingNavigationHistoryUpdate::Append("link")
            }
            RendererAuxiliaryNavigationKind::Replace => {
                PendingNavigationHistoryUpdate::ReplaceCurrent("link")
            }
            RendererAuxiliaryNavigationKind::Reload => {
                PendingNavigationHistoryUpdate::ReloadCurrent {
                    transition_type: None,
                }
            }
        });
    }

    pub(crate) fn mark_replace_initial_empty_document(&mut self, transition_type: &'static str) {
        self.pending_update = Some(PendingNavigationHistoryUpdate::ReplaceInitialEmptyDocument(
            transition_type,
        ));
    }

    pub(crate) fn mark_traverse_to_entry(&mut self, entry_id: i32) {
        self.pending_update = self
            .steps
            .iter()
            .find(|step| step.id == entry_id)
            .map(|target| {
                let saved = self.roots[target.root].saved.clone();
                PendingNavigationHistoryUpdate::TraverseToEntry {
                    entry_id,
                    step: target.step,
                    saved,
                }
            });
    }

    pub(crate) fn mark_viewport_commit(
        &mut self,
        commit: moli_page_types::SessionHistoryCommit,
        position: moli_session_history::SessionHistoryPosition,
    ) {
        use moli_page_types::SessionHistoryCommit;
        self.pending_update = match commit {
            SessionHistoryCommit::Push => None,
            SessionHistoryCommit::Reload(_) => {
                Some(PendingNavigationHistoryUpdate::ReloadCurrent {
                    transition_type: None,
                })
            }
            SessionHistoryCommit::Attach | SessionHistoryCommit::Replace => {
                Some(PendingNavigationHistoryUpdate::ReplaceCurrent("link"))
            }
            SessionHistoryCommit::Traverse(_) => self.steps.get(position.index()).map(|entry| {
                PendingNavigationHistoryUpdate::TraverseToEntry {
                    entry_id: entry.id,
                    step: entry.step,
                    saved: None,
                }
            }),
        };
    }

    pub(crate) fn clear_pending_update(&mut self) {
        self.pending_update = None;
    }

    pub(crate) fn is_pending_reload(&self) -> bool {
        matches!(
            self.pending_update,
            Some(PendingNavigationHistoryUpdate::ReloadCurrent { .. })
        )
    }

    pub(crate) fn entry_url(&self, entry_id: i32) -> Option<String> {
        self.steps
            .iter()
            .find(|step| step.id == entry_id)
            .map(|step| self.roots[step.root].url.clone())
    }

    pub(crate) fn shares_current_root(&self, index: usize) -> bool {
        self.current_index.is_some_and(|current| {
            self.steps
                .get(index)
                .is_some_and(|step| self.steps[current].root == step.root)
        })
    }

    pub(crate) fn refresh_current_entry_title(&mut self, title: String) -> bool {
        let Some(index) = self.current_index else {
            return false;
        };
        let root = &mut self.roots[self.steps[index].root];
        if root.title == title {
            return false;
        }
        root.title = title;
        true
    }

    pub(crate) fn position(&self) -> (usize, usize) {
        (self.current_index.unwrap_or(0), self.steps.len())
    }

    pub(crate) fn snapshot(&self) -> (usize, Vec<PageNavigationHistoryEntry>) {
        let entries = self
            .steps
            .iter()
            .map(|step| {
                let root = &self.roots[step.root];
                PageNavigationHistoryEntry {
                    id: step.id,
                    step: step.step,
                    transition_type: step.transition_type.clone(),
                    url: root.url.clone(),
                    user_typed_url: root.user_typed_url.clone(),
                    title: root.title.clone(),
                    document_id: root.document_id.clone(),
                    browsing_context_group: root.browsing_context_group.clone(),
                }
            })
            .collect();
        (self.position().0, entries)
    }

    pub(crate) fn can_prune_all_but_current(&self) -> bool {
        !matches!(
            self.pending_update,
            Some(PendingNavigationHistoryUpdate::TraverseToEntry { .. })
        ) && self
            .current_index
            .is_some_and(|current_index| current_index < self.steps.len())
    }

    pub(crate) fn prune_all_but_current(&mut self) -> bool {
        if !self.can_prune_all_but_current() {
            return false;
        }
        let Some(current_index) = self.current_index else {
            return false;
        };
        let mut current = self.steps.swap_remove(current_index);
        let root = self.roots.swap_remove(current.root);
        current.root = 0;
        self.steps = vec![current];
        self.roots = vec![root];
        self.current_index = Some(0);
        true
    }

    pub(crate) fn mark_auxiliary_document_entry(&mut self, initial_empty: bool) {
        assert_eq!(
            self.steps.len(),
            1,
            "an auxiliary initial Document has one placeholder"
        );
        let entry = &mut self.steps[0];
        if initial_empty {
            self.roots[entry.root].user_typed_url.clear();
        }
        entry.transition_type = "link".to_owned();
        self.initial_auxiliary_document_entry = initial_empty;
    }

    pub(crate) fn has_initial_auxiliary_document_entry(&self) -> bool {
        // document.open() ends the initial Document loading state, but does
        // not commit a session-history entry. Its placeholder is still
        // replaced by the first cross-document navigation.
        self.initial_auxiliary_document_entry
    }

    pub(crate) fn seed_entry(&mut self, mut entry: PageNavigationHistoryEntry) {
        self.truncate_forward();
        self.current_index = Some(self.steps.len());
        self.steps.push(HistoryStep {
            id: entry.id,
            step: entry.step,
            root: self.roots.len(),
            transition_type: std::mem::take(&mut entry.transition_type),
        });
        self.roots.push(entry.into());
    }

    pub(crate) fn record_loaded_entry(
        &mut self,
        mut entry: PageNavigationHistoryEntry,
        committed: Option<&CommittedHistoryEntry>,
    ) {
        use PendingNavigationHistoryUpdate::*;
        self.initial_auxiliary_document_entry = false;
        if let Some(identity) = committed {
            if let Some(first) = self.steps.first_mut()
                && first.step.is_none()
                && let Some((step, document)) = &identity.initial
            {
                first.step = Some(*step);
                let placeholder = self.roots[first.root].document_id.clone();
                for root in self
                    .roots
                    .iter_mut()
                    .filter(|root| root.document_id == placeholder)
                {
                    root.document_id.clone_from(document);
                }
            }
            entry.step = Some(identity.step);
            entry.document_id = identity.document_id.clone();
        }
        let update = self.pending_update.take();
        let transition = match &update {
            Some(
                Append(transition)
                | ReplaceInitialEmptyDocument(transition)
                | ReplaceCurrent(transition),
            ) => Some(*transition),
            Some(ReloadCurrent { transition_type }) => *transition_type,
            _ => None,
        };
        if let Some(transition) = transition {
            entry.transition_type = transition.to_owned();
        }
        let index = match &update {
            Some(TraverseToEntry { entry_id, .. }) => {
                self.steps.iter().position(|step| step.id == *entry_id)
            }
            Some(ReplaceCurrent(_) | ReloadCurrent { .. } | ReplaceInitialEmptyDocument(_)) => {
                self.current_index
            }
            _ => None,
        };
        let Some(index) = index else {
            self.seed_entry(entry);
            return;
        };
        let target = &self.steps[index];
        if let Some(identity) = committed {
            // The renderer's root list excludes joint steps made by children.
            // Zip from the end to ignore any browser-only initial placeholder.
            for (root, saved) in self.roots[target.root + 1..]
                .iter_mut()
                .rev()
                .zip(&identity.forward)
            {
                if root.document_id == saved.document_id {
                    root.saved = Some(saved.clone());
                }
            }
        }
        let root = &self.roots[target.root];
        if !matches!(update, Some(ReplaceInitialEmptyDocument(_))) {
            entry.user_typed_url.clone_from(&root.user_typed_url);
        }
        if transition.is_none() {
            entry.transition_type.clone_from(&target.transition_type);
        }
        if matches!(update, Some(TraverseToEntry { .. } | ReloadCurrent { .. })) {
            if committed.is_none() {
                entry.document_id.clone_from(&root.document_id);
            }
            if root.document_id == entry.document_id {
                entry
                    .browsing_context_group
                    .clone_from(&root.browsing_context_group);
            }
        }
        self.current_index = Some(index);
        self.replace_current_entry(entry);
    }

    #[cfg(test)]
    pub(crate) fn record_session_history_update(
        &mut self,
        url: String,
        title: String,
        kind: SessionHistoryUpdateKind,
    ) -> bool {
        self.apply_session_history_update(url, title, kind, SessionHistoryContextId::ROOT, None)
    }

    pub(crate) fn apply_session_history_update(
        &mut self,
        url: String,
        title: String,
        history_update: SessionHistoryUpdateKind,
        context: SessionHistoryContextId,
        step: Option<SessionHistoryStepId>,
    ) -> bool {
        match history_update {
            SessionHistoryUpdateKind::Push
                if context != SessionHistoryContextId::ROOT
                    && let Some(index) = self.current_index =>
            {
                self.truncate_forward();
                let id = self.allocate_entry_id();
                self.current_index = Some(self.steps.len());
                self.steps.push(HistoryStep {
                    id,
                    step,
                    root: self.steps[index].root,
                    transition_type: "link".to_owned(),
                });
                true
            }
            SessionHistoryUpdateKind::Push | SessionHistoryUpdateKind::Replace => {
                let id = self.allocate_entry_id();
                let root = self
                    .current_index
                    .map(|index| &self.roots[self.steps[index].root]);
                let entry = PageNavigationHistoryEntry {
                    id,
                    step,
                    url,
                    user_typed_url: root
                        .map(|root| root.user_typed_url.clone())
                        .unwrap_or_default(),
                    title,
                    transition_type: "link".to_owned(),
                    document_id: root.map_or_else(NavigationHistoryDocumentId::allocate, |root| {
                        root.document_id.clone()
                    }),
                    browsing_context_group: root
                        .and_then(|root| root.browsing_context_group.clone()),
                };
                if history_update == SessionHistoryUpdateKind::Push {
                    self.seed_entry(entry);
                } else {
                    self.replace_current_entry(entry);
                }
                true
            }
            SessionHistoryUpdateKind::RemoveChildSteps { indices } => {
                self.remove_child_history_steps(&indices)
            }
            SessionHistoryUpdateKind::PruneAllButCurrent => self.prune_all_but_current(),
            SessionHistoryUpdateKind::Traverse { delta } => {
                let Some(current_index) = self.current_index else {
                    return false;
                };
                let Ok(current_index) = i64::try_from(current_index) else {
                    return false;
                };
                let Some(target_index) = current_index.checked_add(delta) else {
                    return false;
                };
                let Ok(target_index) = usize::try_from(target_index) else {
                    return false;
                };
                let Some(target_entry) = self.steps.get(target_index) else {
                    return false;
                };
                debug_assert_eq!(
                    self.roots[target_entry.root].url, url,
                    "renderer/browser same-document traversal URL drift: current_index={current_index}, delta={delta}, target_index={target_index}, browser_target_url={}, renderer_target_url={url}",
                    self.roots[target_entry.root].url,
                );
                self.current_index = Some(target_index);
                true
            }
        }
    }

    fn remove_child_history_steps(&mut self, indices: &[usize]) -> bool {
        let Some(current_index) = self.current_index else {
            return false;
        };
        // The indices describe one pre-removal snapshot. Validate the entire
        // batch before changing either the list or its cursor.
        if indices.is_empty()
            || indices[0] == 0
            || indices[indices.len() - 1] >= self.steps.len()
            || !indices.windows(2).all(|pair| pair[0] < pair[1])
        {
            return false;
        }
        let mut removed = indices.iter().copied().peekable();
        let mut old_index = 0;
        self.steps.retain(|_| {
            let keep = removed.next_if_eq(&old_index).is_none();
            old_index += 1;
            keep
        });
        // A removed current step shares the preceding step's surviving entries.
        self.current_index =
            Some(current_index - indices.partition_point(|&step| step <= current_index));
        if let Some(PendingNavigationHistoryUpdate::TraverseToEntry { entry_id, .. }) =
            self.pending_update
            && !self.steps.iter().any(|entry| entry.id == entry_id)
        {
            self.pending_update = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_operation_is_independent_of_the_destination_position() {
        use BrowserHistoryOperation::{Navigate, Reload, ReplaceInitial, Traverse};
        use NavigationHistoryMutation::{Push, Replace};
        use moli_core::page::RendererAuxiliaryNavigationKind;

        let mut history = TargetNavigationHistoryState::default();
        history.mark_replace_initial_empty_document("link");
        assert_eq!(history.browser_history_update().operation, ReplaceInitial);
        history.clear_pending_update();
        for path in ["a", "b"] {
            assert!(history.record_session_history_update(
                format!("https://example.test/{path}"),
                path.to_owned(),
                SessionHistoryUpdateKind::Push,
            ));
        }
        let forward_id = history.snapshot().1[1].id;
        assert!(history.record_session_history_update(
            "https://example.test/a".to_owned(),
            String::new(),
            SessionHistoryUpdateKind::Traverse { delta: -1 },
        ));
        let push = history.browser_history_update();
        assert_eq!(push.operation, Navigate(Push));
        history.mark_traverse_to_entry(forward_id);
        assert_eq!(
            history.browser_history_update(),
            BrowserHistoryUpdate::new(
                Traverse {
                    step: None,
                    saved: None
                },
                push.position,
                false
            )
        );
        history.mark_traverse_to_entry(-1);
        assert_eq!(history.browser_history_update(), push);

        history.mark_auxiliary_navigation(RendererAuxiliaryNavigationKind::Replace);
        let replace = history.browser_history_update();
        assert_eq!(replace.operation, Navigate(Replace));
        history.mark_reload();
        let reload = BrowserHistoryUpdate::new(Reload, replace.position, false);
        assert_eq!(history.browser_history_update(), reload);
        history.mark_auxiliary_navigation(RendererAuxiliaryNavigationKind::Reload);
        assert_eq!(history.browser_history_update(), reload);
    }

    #[test]
    fn viewport_restoration_uses_the_sequence_from_the_committed_document() {
        use moli_page_types::{
            DocumentSequence,
            SessionHistoryCommit::{Reload, Traverse},
        };
        let mut history = TargetNavigationHistoryState::default();
        let url = "https://example.test/b";
        // All three steps have the same URL. Only the last two share a root.
        for index in 0..3 {
            let context = if index == 2 {
                SessionHistoryContextId::allocate()
            } else {
                SessionHistoryContextId::ROOT
            };
            assert!(history.apply_session_history_update(
                url.to_owned(),
                String::new(),
                SessionHistoryUpdateKind::Push,
                context,
                Some(SessionHistoryStepId::from_raw(index + 1)),
            ));
        }
        assert_eq!(history.roots.len(), 2);
        let position = SessionHistoryPosition::new(2, 4).unwrap();
        let last =
            history.entry_for_page_snapshot(("https://example.test/c".into(), String::new()));
        history.seed_entry(last);
        for sequence in [DocumentSequence::Preserve, DocumentSequence::Replace] {
            for (commit, source) in [(Reload(sequence), 2), (Traverse(sequence), 3)] {
                let mut state = history.clone();
                state.current_index = Some(source);
                state.mark_viewport_commit(commit, position);
                let entry = state.entry_for_page_snapshot((url.to_owned(), String::new()));
                // The viewport can publish a commit before its URL watch is delivered.
                state.record_loaded_entry(
                    entry,
                    Some(&CommittedHistoryEntry {
                        step: history.steps[2].step.unwrap(),
                        initial: None,
                        forward: Default::default(),
                        document_id: if sequence == DocumentSequence::Preserve {
                            history.roots[1].document_id.clone()
                        } else {
                            NavigationHistoryDocumentId::allocate()
                        },
                    }),
                );
                state.refresh_current_entry_title("updated".to_owned());
                let (index, entries) = state.snapshot();
                assert_eq!((index, entries.len()), (2, 4));
                assert!(entries[0].title.is_empty());
                assert_eq!(entries[1].title, "updated");
                assert_eq!(entries[2].title, "updated");
                assert_eq!(entries[1].id, history.steps[1].id);
                assert_eq!(entries[2].id, history.steps[2].id);
                assert_eq!(entries[1].document_id, entries[2].document_id);
                assert_eq!(
                    entries[0].document_id == entries[1].document_id,
                    sequence == DocumentSequence::Preserve
                );
            }
        }
    }

    #[test]
    fn same_document_traversal_moves_cursor_without_allocating_or_appending() {
        let mut history = TargetNavigationHistoryState::default();
        assert!(history.record_session_history_update(
            "https://example.test/a".to_owned(),
            "A".to_owned(),
            SessionHistoryUpdateKind::Push,
        ));
        assert!(history.record_session_history_update(
            "https://example.test/b".to_owned(),
            "B".to_owned(),
            SessionHistoryUpdateKind::Push,
        ));

        assert!(history.record_session_history_update(
            "https://example.test/a".to_owned(),
            "ignored during traversal".to_owned(),
            SessionHistoryUpdateKind::Traverse { delta: -1 },
        ));
        let (current_index, entries) = history.snapshot();
        assert_eq!(current_index, 0);
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            vec![1, 2]
        );

        assert!(history.record_session_history_update(
            "https://example.test/c".to_owned(),
            "C".to_owned(),
            SessionHistoryUpdateKind::Push,
        ));
        let (current_index, entries) = history.snapshot();
        assert_eq!(current_index, 1);
        assert_eq!(
            entries
                .iter()
                .map(|entry| (entry.id, entry.url.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "https://example.test/a"), (3, "https://example.test/c")],
            "a traversal must neither allocate an id nor survive as a forward entry after push"
        );
    }

    #[test]
    fn same_document_replace_preserves_entry_id_and_out_of_range_traverse_is_atomic() {
        let mut history = TargetNavigationHistoryState::default();
        assert!(history.record_session_history_update(
            "https://example.test/a".to_owned(),
            "A".to_owned(),
            SessionHistoryUpdateKind::Push,
        ));
        assert!(history.record_session_history_update(
            "https://example.test/replaced".to_owned(),
            "Replaced".to_owned(),
            SessionHistoryUpdateKind::Replace,
        ));
        let before = history.snapshot();
        assert_eq!(before.0, 0);
        assert_eq!(before.1[0].id, 1);
        assert_eq!(before.1[0].url, "https://example.test/replaced");

        assert!(!history.record_session_history_update(
            "https://example.test/missing".to_owned(),
            String::new(),
            SessionHistoryUpdateKind::Traverse { delta: -1 },
        ));
        assert_eq!(history.snapshot(), before);
    }

    #[test]
    fn removing_child_steps_retains_browser_entry_ids_and_rebases_cursor() {
        let mut history = TargetNavigationHistoryState::default();
        let url = "https://example.test/a";
        for _ in 0..5 {
            assert!(history.record_session_history_update(
                url.to_owned(),
                String::new(),
                SessionHistoryUpdateKind::Push,
            ));
        }
        assert!(history.record_session_history_update(
            url.to_owned(),
            String::new(),
            SessionHistoryUpdateKind::Traverse { delta: -1 },
        ));
        history.mark_traverse_to_entry(2);
        let before = history.snapshot();
        for invalid in [&[][..], &[0], &[1, 1], &[3, 1], &[1, 5]] {
            assert!(!history.remove_child_history_steps(invalid));
            assert_eq!(history.snapshot(), before);
        }
        assert!(history.record_session_history_update(
            url.to_owned(),
            String::new(),
            SessionHistoryUpdateKind::RemoveChildSteps {
                indices: Box::new([1, 3]),
            },
        ));
        let (index, entries) = history.snapshot();
        assert_eq!(index, 1);
        assert_eq!(
            entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            [1, 3, 5]
        );
        assert!(history.pending_update.is_none());
    }

    #[test]
    fn browser_navigation_group_selection_respects_transition_and_final_destination() {
        let group = moli_core::page::RendererBrowsingContextGroup::default();
        let original = url::Url::parse("https://a.example.test/start").unwrap();
        let mut history = TargetNavigationHistoryState::default();
        let selection =
            history.browsing_context_group_for_navigation(group.clone(), Some(&original), true);
        for destination in [
            "https://b.example.test/redirected",
            "about:blank",
            "data:text/html,local",
            "file:///tmp/local.html",
        ] {
            assert_eq!(
                selection.resolve(&url::Url::parse(destination).unwrap()),
                group,
                "{destination} must retain the group"
            );
        }
        let cross_site = url::Url::parse("https://other.test/final").unwrap();
        let replacement = selection.resolve(&cross_site);
        assert_ne!(replacement, group);
        assert_eq!(selection.resolve(&cross_site), replacement);

        for transition in ["link", "auto_toplevel", "form_submit", "reload"] {
            history.pending_update = Some(PendingNavigationHistoryUpdate::Append(transition));
            assert_eq!(
                history
                    .browsing_context_group_for_navigation(group.clone(), Some(&original), true)
                    .resolve(&cross_site),
                group,
                "{transition} must retain the group"
            );
        }
        history.pending_update = Some(PendingNavigationHistoryUpdate::Append("typed"));
        assert_eq!(
            history
                .browsing_context_group_for_navigation(group.clone(), Some(&original), false)
                .resolve(&cross_site),
            group,
            "renderer navigation must retain the group"
        );
    }

    #[test]
    fn title_refresh_updates_only_current_entry_metadata() {
        let mut history = TargetNavigationHistoryState::default();
        let first_id = history.allocate_entry_id();
        history.seed_entry(PageNavigationHistoryEntry {
            id: first_id,
            url: "https://example.test/a".to_owned(),
            user_typed_url: "https://example.test/a".to_owned(),
            title: String::new(),
            transition_type: "typed".to_owned(),
            step: None,
            document_id: NavigationHistoryDocumentId::allocate(),
            browsing_context_group: None,
        });
        let before = history.snapshot().1[0].clone();

        assert!(history.refresh_current_entry_title("A".to_owned()));
        assert!(!history.refresh_current_entry_title("A".to_owned()));

        let refreshed = &history.snapshot().1[0];
        assert_eq!(refreshed.title, "A");
        assert_eq!(refreshed.id, before.id);
        assert_eq!(refreshed.url, before.url);
        assert_eq!(refreshed.user_typed_url, before.user_typed_url);
        assert_eq!(refreshed.document_id, before.document_id);
    }
}
