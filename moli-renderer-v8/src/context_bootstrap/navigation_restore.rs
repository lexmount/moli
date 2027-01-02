use super::WINDOW_NAVIGATION_SLOT;
use super::history_runtime::native;
use super::navigation_activation::{clear_navigation_activation_cache, set_history_activation};
use super::navigation_result::clear_active_cross_document_navigation_if_matches;
use super::navigation_seed::build_history_entries_from_seed;
use super::navigation_window::window_history_for_holder;
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::native_bridge::NavigationHistoryEntrySeed;
use moli_page_types::{
    BrowserHistoryOperation, BrowserHistoryUpdate, DocumentSequence, SessionHistoryCommit,
};
use moli_session_history::{JointSessionHistory, SessionHistoryContextId, SessionHistoryPosition};
use url::Url;

/// The error document has an internal URL, while history retains the URL to retry.
#[derive(Clone, Copy)]
pub(crate) enum HistoryDestination<'a> {
    Document(&'a Url),
    Redirected(&'a Url),
    ErrorPage(&'a Url),
}

impl<'a> HistoryDestination<'a> {
    pub(crate) fn new(url: &'a Url, unreachable_url: Option<&'a Url>, redirected: bool) -> Self {
        match unreachable_url {
            Some(failed) => Self::ErrorPage(failed),
            None if redirected => Self::Redirected(url),
            None => Self::Document(url),
        }
    }

    pub(crate) fn url(self) -> &'a Url {
        match self {
            Self::Document(url) | Self::Redirected(url) | Self::ErrorPage(url) => url,
        }
    }

    /// Finalize the selected entry after the response arrives. The activation
    /// source is a snapshot of the departing entry and must not change.
    pub(crate) fn apply_to(self, seed: &mut NavigationHistoryEntrySeed) {
        let Some(entry) = seed
            .entries
            .iter_mut()
            .find(|entry| entry.history_index == seed.current_index)
        else {
            return;
        };
        let destination = match self {
            Self::Document(url) | Self::Redirected(url) => Some(url),
            Self::ErrorPage(_) => None,
        };
        let same_url = self.url().as_str() == entry.url;
        if let SessionHistoryCommit::Traverse(sequence) = &mut seed.session_history.commit {
            *sequence = DocumentSequence::for_traversal(
                &entry.url,
                destination,
                matches!(self, Self::Redirected(_)),
            );
            if *sequence == DocumentSequence::Preserve {
                return;
            }
        } else if same_url && destination.is_some() {
            // A reload can retain the same resource after a round trip.
            return;
        }
        let same_origin = Url::parse(&entry.url)
            .is_ok_and(|previous| moli_url::same_origin(&previous, self.url()));
        let replace_identity = match &mut seed.session_history.commit {
            SessionHistoryCommit::Reload(sequence) => {
                *sequence = DocumentSequence::for_reload(&entry.url, destination);
                entry.history_state = None;
                !same_origin
            }
            // Only an error at the original URL keeps its retry slot.
            SessionHistoryCommit::Traverse(_) => destination.is_some() || !same_url,
            SessionHistoryCommit::Attach
            | SessionHistoryCommit::Push
            | SessionHistoryCommit::Replace => false,
        };
        if replace_identity {
            entry.key = moli_session_history::NavigationHistoryEntryKey::allocate();
            entry.id = moli_page_types::NavigationHistoryEntryId::allocate();
        }
        if replace_identity || !same_origin || destination.is_none() {
            entry.inherited_origin = None;
            entry.history_state = None;
            entry.navigation_state = None;
        }
        if matches!(
            seed.session_history.commit,
            SessionHistoryCommit::Reload(DocumentSequence::Replace)
                | SessionHistoryCommit::Traverse(DocumentSequence::Replace)
        ) {
            entry.document_id = moli_session_history::NavigationHistoryDocumentId::allocate();
            entry.scroll_offset = None;
            entry.scroll_restoration = moli_history::ScrollRestoration::Auto;
            // The snapshot already points at the selected step. Replacing
            // that entry must not move the cursor or truncate Forward.
            if let Some(history) = seed.session_history.traversable.as_mut() {
                history.replace(
                    SessionHistoryContextId::ROOT,
                    super::session_history::snapshot_entry_reference(entry),
                );
            }
        }
        entry.url = self.url().to_string();
        if let Some(activation) = &mut seed.activation {
            activation.entry = entry.clone();
        }
    }
}

/// The browser selects the operation. The renderer owns the entry keys and state.
pub(crate) struct BrowserHistoryCommit<'a> {
    pub(crate) destination: HistoryDestination<'a>,
    pub(crate) update: &'a BrowserHistoryUpdate,
}

impl BrowserHistoryCommit<'_> {
    pub(crate) fn bind_entry(
        update: &BrowserHistoryUpdate,
        url: &str,
        seed: &mut Option<NavigationHistoryEntrySeed>,
    ) {
        let seed = seed.get_or_insert_with(|| {
            let mut initial = moli_page_types::initial_navigation_history_seed(true, url);
            super::session_history::capture_root_for_navigation(
                JointSessionHistory::new(update.position),
                &mut initial,
            );
            initial
        });
        if let Some(entry) = moli_page_types::CommittedHistoryEntry::from_seed(seed) {
            update.commit(entry);
        }
    }

    pub(crate) fn capture_window(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<NavigationHistoryEntrySeed> {
        let owner = scope.get_current_context().global(scope);
        let history = window_history_for_holder(scope, owner)?;
        let entries = super::navigation_serialize::serialize_history_entries(scope, history);
        let current = super::navigation_entry::history_index(scope, history);
        let snapshot = super::session_history::root_history_for_navigation(scope, owner)?;
        self.seed(entries, current, snapshot)
    }

    /// Keep the outgoing native history without materializing a V8 realm.
    pub(crate) fn capture_pending(
        &self,
        previous: Option<&NavigationHistoryEntrySeed>,
        host: &crate::native_bridge::PageScriptHost,
        position: Option<SessionHistoryPosition>,
    ) -> Option<NavigationHistoryEntrySeed> {
        let position = position.unwrap_or(SessionHistoryPosition::INITIAL);
        let mut previous = previous.cloned().unwrap_or_else(|| {
            moli_page_types::initial_navigation_history_seed(false, host.document_url().as_str())
        });
        super::navigation_serialize::capture_inherited_origin(
            &mut previous.entries,
            previous.current_index,
            || {
                host.current_main_document_resource_loader()
                    .map(|loader| loader.fetch_context().origin().to_owned())
            },
        );
        if previous.session_history.traversable.is_none() {
            super::session_history::capture_root_for_navigation(
                JointSessionHistory::new(position),
                &mut previous,
            );
        }
        self.seed(
            previous.entries,
            previous.current_index,
            *previous.session_history.traversable?,
        )
    }

    fn seed(
        &self,
        mut entries: Vec<moli_page_types::NavigationHistorySerializedEntry>,
        current: u32,
        mut history: JointSessionHistory,
    ) -> Option<NavigationHistoryEntrySeed> {
        let history_url = self.destination.url();
        let navigate = |entries: Vec<moli_page_types::NavigationHistorySerializedEntry>,
                        mutation| {
            let index = entries
                .iter()
                .find(|entry| entry.history_index == current)?
                .index;
            Some(moli_page_types::cross_document_navigation_seed(
                entries,
                current,
                index,
                history_url,
                mutation,
            ))
        };
        let mut seed = match &self.update.operation {
            BrowserHistoryOperation::Navigate(mutation) => navigate(entries, *mutation)?,
            BrowserHistoryOperation::ReplaceInitial => {
                moli_page_types::cross_document_navigation_seed(
                    Vec::new(),
                    0,
                    0,
                    history_url,
                    moli_page_types::NavigationHistoryMutation::Replace,
                )
            }
            BrowserHistoryOperation::Reload => {
                moli_page_types::reload_navigation_seed(entries, current)?
            }
            BrowserHistoryOperation::Traverse {
                step: Some(step),
                saved,
            } if !history.contains_step(*step) => {
                // The response is already in flight when a push removes its
                // destination. Append the selected item after the live cursor.
                let Some(mut entry) = saved.as_deref().cloned() else {
                    let mut seed =
                        navigate(entries, moli_page_types::NavigationHistoryMutation::Push)?;
                    super::session_history::capture_root_for_navigation(history, &mut seed);
                    return Some(seed);
                };
                let index = entries.iter().find(|e| e.history_index == current)?.index + 1;
                let target_index = current + 1;
                entries.retain(|e| e.history_index <= current);
                entry.history_index = target_index;
                entry.index = index;
                history.push(
                    SessionHistoryContextId::ROOT,
                    super::session_history::snapshot_entry_reference(&entry),
                );
                entries.push(entry);
                let mut seed = moli_page_types::traversal_navigation_seed_candidate(
                    entries,
                    current,
                    target_index,
                )?
                .seed;
                seed.session_history.target_step = Some(history.current_step());
                seed
            }
            BrowserHistoryOperation::Traverse { step: target, .. } => {
                // Only browser placeholders lack a renderer step. Never
                // reinterpret a retired step as a new occupant of its index.
                let step = match target {
                    Some(step) => *step,
                    None => history.step_at(self.update.position.index())?,
                };
                let target = history
                    .entries_at(step)?
                    .remove(&SessionHistoryContextId::ROOT)?;
                let index = entries
                    .iter()
                    .find(|entry| {
                        super::navigation_entry::navigation_entry_public_token(entry.key.as_str())
                            == target.key.as_str()
                    })?
                    .history_index;
                let mut seed =
                    moli_page_types::traversal_navigation_seed_candidate(entries, current, index)?
                        .seed;
                seed.session_history.target_step = Some(step);
                seed
            }
        };
        // Select by the original key before a redirect can replace it.
        super::session_history::capture_root_for_navigation(history, &mut seed);
        self.destination.apply_to(&mut seed);
        Some(seed)
    }
}

pub(crate) fn install_navigation_bootstrap_entry(
    scope: &mut v8::PinScope<'_, '_>,
    entry_seed: &NavigationHistoryEntrySeed,
) {
    let global = scope.get_current_context().global(scope);
    install_navigation_bootstrap_entry_for_holder(scope, global, entry_seed);
}

pub(crate) fn install_navigation_bootstrap_entry_for_holder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    entry_seed: &NavigationHistoryEntrySeed,
) {
    if super::history_runtime::state::window_has_shared_history(scope, owner) {
        return;
    }
    install_navigation_entry_view_for_holder(scope, owner, entry_seed);
    commit_navigation_history_for_document(scope, owner, entry_seed);
}

/// Document installation is the authoritative boundary, including commits
/// that reuse an initial Window and therefore do not initialize a new realm.
pub(crate) fn commit_navigation_history_for_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    entry_seed: &NavigationHistoryEntrySeed,
) {
    super::session_history::initialize(scope, owner, entry_seed);
    super::session_history::restore(scope, owner, entry_seed);
}

/// Refresh a Document's projection without mutating the shared traversable.
/// During an accepted cross-Document traversal this can still be the outgoing
/// Document's view. Only document bootstrap or an explicit history operation
/// may commit a session history transition.
pub(crate) fn install_navigation_entry_view_for_holder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    entry_seed: &NavigationHistoryEntrySeed,
) {
    if super::history_runtime::state::window_has_shared_history(scope, owner) {
        return;
    }
    let Some(history) = native::window_history(scope, owner) else {
        return;
    };
    let entries = build_history_entries_from_seed(entry_seed);
    entry_wrappers::prune_for_window(scope, owner, &entries);
    {
        // Restoring native records invalidates the realm-local state caches.
        // Leave structured-clone deserialization to the first History.state read.
        let mut history = history.borrow_mut();
        history.restore_entries(entries);
        history.set_current_index(entry_seed.current_index);
        set_history_activation(&mut history, entry_seed.activation.as_ref());
    }
    if let Some(navigation) = crate::util::get_private_object(scope, owner, WINDOW_NAVIGATION_SLOT)
    {
        if let Some(snapshot) = entry_seed
            .entries
            .iter()
            .find(|entry| entry.history_index == entry_seed.current_index)
        {
            clear_active_cross_document_navigation_if_matches(scope, navigation, &snapshot.url);
        }
        clear_navigation_activation_cache(scope, navigation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_bootstrap::session_history::{
        capture_root_for_navigation, snapshot_entry_reference,
    };
    use moli_history::SerializedScriptValue;
    use moli_page_types::{initial_navigation_history_seed, reload_navigation_seed};

    #[test]
    fn reload_updates_the_entry_and_joint_history_together() {
        let original = Url::parse("https://example.test/b").unwrap();
        let fragment = original.join("#changed").unwrap();
        let same_origin = original.join("/redirected").unwrap();
        let cross_site = Url::parse("https://other.test/b").unwrap();
        let mut entries = initial_navigation_history_seed(false, original.as_str()).entries;
        entries[0].history_state = Some(SerializedScriptValue::new(vec![1], ()));
        entries[0].navigation_state = Some(SerializedScriptValue::new(vec![2], ()));
        let before = &entries[0];
        for (target, sequence, keep_identity, keep_navigation_state) in [
            (
                HistoryDestination::Document(&fragment),
                DocumentSequence::Preserve,
                true,
                true,
            ),
            (
                HistoryDestination::Document(&same_origin),
                DocumentSequence::Replace,
                true,
                true,
            ),
            (
                HistoryDestination::Document(&cross_site),
                DocumentSequence::Replace,
                false,
                false,
            ),
            (
                HistoryDestination::ErrorPage(&original),
                DocumentSequence::Replace,
                true,
                false,
            ),
        ] {
            let mut seed = reload_navigation_seed(entries.clone(), 0).unwrap();
            capture_root_for_navigation(JointSessionHistory::default(), &mut seed);
            target.apply_to(&mut seed);
            let current = &seed.entries[0];
            assert_eq!(
                seed.session_history.commit,
                SessionHistoryCommit::Reload(sequence)
            );
            assert_eq!(current.url, target.url().as_str());
            assert_eq!(current.key == before.key, keep_identity);
            assert_eq!(current.id == before.id, keep_identity);
            assert_eq!(
                current.document_id == before.document_id,
                sequence == DocumentSequence::Preserve
            );
            assert!(current.history_state.is_none());
            assert_eq!(current.navigation_state.is_some(), keep_navigation_state);
            let activation = seed.activation.unwrap();
            assert_eq!(activation.from.as_ref(), Some(before));
            assert_eq!(&activation.entry, current);
            let history = seed.session_history.traversable.unwrap();
            let root = history.entry(SessionHistoryContextId::ROOT).unwrap();
            assert_eq!(root, &snapshot_entry_reference(current));
        }
    }
}
