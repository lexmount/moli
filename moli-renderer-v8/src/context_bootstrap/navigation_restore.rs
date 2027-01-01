use super::WINDOW_NAVIGATION_SLOT;
use super::history_runtime::native;
use super::navigation_activation::{clear_navigation_activation_cache, set_history_activation};
use super::navigation_result::clear_active_cross_document_navigation_if_matches;
use super::navigation_seed::build_history_entries_from_seed;
use super::navigation_window::window_history_for_holder;
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::native_bridge::NavigationHistoryEntrySeed;
use moli_page_types::{BrowserHistoryOperation, BrowserHistoryUpdate};
use moli_session_history::{JointSessionHistory, SessionHistoryContextId, SessionHistoryPosition};
use url::Url;

/// Keep the destination's identity and the source snapshot when a navigation
/// lands on a redirect target. Cross-origin state belongs to the old URL.
pub(crate) fn update_history_entry_after_redirect(
    seed: &mut NavigationHistoryEntrySeed,
    final_url: &Url,
) {
    let Some(entry) = seed
        .entries
        .iter_mut()
        .find(|entry| entry.history_index == seed.current_index)
    else {
        return;
    };
    if entry.url == final_url.as_str() {
        return;
    }
    if !Url::parse(&entry.url).is_ok_and(|url| moli_url::same_origin(&url, final_url)) {
        entry.inherited_origin = None;
        entry.history_state = None;
        entry.navigation_state = None;
    }
    entry.url = final_url.to_string();
    if let Some(activation) = &mut seed.activation {
        activation.entry = entry.clone();
    }
}

/// The browser selects the operation. The renderer owns the entry keys and state.
pub(crate) struct BrowserHistoryCommit<'a> {
    pub(crate) url: &'a Url,
    pub(crate) update: BrowserHistoryUpdate,
}

impl BrowserHistoryCommit<'_> {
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
        entries: Vec<moli_page_types::NavigationHistorySerializedEntry>,
        current: u32,
        history: JointSessionHistory,
    ) -> Option<NavigationHistoryEntrySeed> {
        let mut seed = match self.update.operation {
            BrowserHistoryOperation::Navigate(mutation) => {
                let navigation_index = entries
                    .iter()
                    .find(|entry| entry.history_index == current)?
                    .index;
                moli_page_types::cross_document_navigation_seed(
                    entries,
                    current,
                    navigation_index,
                    self.url,
                    mutation,
                )
            }
            BrowserHistoryOperation::ReplaceInitial => {
                moli_page_types::cross_document_navigation_seed(
                    Vec::new(),
                    0,
                    0,
                    self.url,
                    moli_page_types::NavigationHistoryMutation::Replace,
                )
            }
            BrowserHistoryOperation::Reload => {
                moli_page_types::reload_navigation_seed(entries, current)?
            }
            BrowserHistoryOperation::Traverse => {
                // A joint step can belong to a child. Resolve the root key at that step
                // instead of indexing the root's entries with the joint cursor.
                let delta = i64::try_from(self.update.position.index()).ok()?
                    - i64::try_from(history.position().index()).ok()?;
                let step = history.step_by_delta(delta)?;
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
        update_history_entry_after_redirect(&mut seed, self.url);
        super::session_history::capture_root_for_navigation(history, &mut seed);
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
