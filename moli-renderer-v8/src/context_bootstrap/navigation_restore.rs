use super::WINDOW_NAVIGATION_SLOT;
use super::history_runtime::native;
use super::navigation_activation::{clear_navigation_activation_cache, set_history_activation};
use super::navigation_result::clear_active_cross_document_navigation_if_matches;
use super::navigation_seed::build_history_entries_from_seed;
use super::navigation_window::window_history_for_holder;
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::native_bridge::NavigationHistoryEntrySeed;
use moli_session_history::SessionHistoryPosition;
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

/// The browser supplies the committed position. An auxiliary page replaces
/// its initial blank, so later commits must also carry ordinary entries
/// after the last inherited origin has disappeared.
pub(crate) struct BrowserHistoryCommit<'a> {
    pub(crate) url: &'a Url,
    pub(crate) position: SessionHistoryPosition,
    pub(crate) auxiliary: bool,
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
        let mut seed = self.seed(entries, current)?;
        super::session_history::capture_for_navigation(scope, owner, &mut seed);
        Some(seed)
    }

    /// Keep the outgoing native history without materializing a V8 realm.
    pub(crate) fn capture_pending(
        &self,
        previous: Option<&NavigationHistoryEntrySeed>,
    ) -> Option<NavigationHistoryEntrySeed> {
        let mut seed = if let Some(previous) = previous {
            self.seed(previous.entries.clone(), previous.current_index)?
        } else if self.auxiliary && self.position == SessionHistoryPosition::INITIAL {
            moli_page_types::initial_navigation_history_seed(false, self.url.as_str())
        } else {
            return None;
        };
        if self.auxiliary {
            let snapshot = previous
                .and_then(|seed| seed.session_history.traversable.as_deref())
                .cloned()
                .unwrap_or_default();
            super::session_history::capture_root_for_navigation(snapshot, &mut seed);
        }
        Some(seed)
    }

    fn seed(
        &self,
        entries: Vec<moli_page_types::NavigationHistorySerializedEntry>,
        current: u32,
    ) -> Option<NavigationHistoryEntrySeed> {
        if !self.auxiliary
            && !entries.iter().any(|entry| {
                entry
                    .inherited_origin
                    .as_deref()
                    .is_some_and(|origin| origin != "null")
            })
        {
            return None;
        }
        let navigation_index = entries
            .iter()
            .find(|entry| entry.history_index == current)?
            .index;
        let position = self.position;
        let url = self.url;
        let target = u32::try_from(position.index()).ok()?;
        let seed = if position.length() == entries.len()
            && entries
                .iter()
                .any(|entry| entry.history_index == target && entry.url == url.as_str())
        {
            if current == target {
                moli_page_types::reload_navigation_seed(entries, current)?
            } else {
                moli_page_types::traversal_navigation_seed_candidate(entries, current, target)?.seed
            }
        } else {
            let mutation = if target == current && position.length() == entries.len() {
                moli_page_types::NavigationHistoryMutation::Replace
            } else if target == current.checked_add(1)?
                && position.length() == position.index().checked_add(1)?
            {
                moli_page_types::NavigationHistoryMutation::Push
            } else {
                return None;
            };
            moli_page_types::cross_document_navigation_seed(
                entries,
                current,
                navigation_index,
                url,
                mutation,
            )
        };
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
