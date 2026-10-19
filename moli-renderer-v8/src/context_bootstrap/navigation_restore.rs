use super::WINDOW_NAVIGATION_SLOT;
use super::history_runtime::native;
use super::navigation_activation::{clear_navigation_activation_cache, set_history_activation};
use super::navigation_result::clear_active_cross_document_navigation_if_matches;
use super::navigation_seed::{build_history_entries_from_seed, refresh_history_entries_from_seed};
use super::navigation_window::window_history_for_holder;
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::native_bridge::NavigationHistoryEntrySeed;

/// Preserve committed inherited-origin entries when a browser navigation
/// replaces their Document. The browser's position determines the history
/// operation; unsupported joint-history positions keep the existing path.
pub(crate) fn capture_inherited_history_for_browser_commit(
    scope: &mut v8::PinScope<'_, '_>,
    url: &url::Url,
    position: moli_session_history::SessionHistoryPosition,
) -> Option<NavigationHistoryEntrySeed> {
    let owner = scope.get_current_context().global(scope);
    let history = window_history_for_holder(scope, owner)?;
    let entries = super::navigation_serialize::serialize_history_entries(scope, history);
    let current = super::navigation_entry::history_index(scope, history);
    let navigation_index =
        super::navigation_entry::navigation_current_entry_index(scope, owner).unwrap_or(0);
    let mut seed = inherited_history_seed_for_browser_commit(
        entries,
        current,
        navigation_index,
        url,
        position,
        super::navigation_window::navigation_source_document(scope, owner),
    )?;
    super::session_history::capture_for_navigation(scope, owner, &mut seed);
    Some(seed)
}

pub(crate) fn inherited_history_seed_for_browser_commit(
    entries: Vec<moli_page_types::NavigationHistorySerializedEntry>,
    current: u32,
    navigation_index: u32,
    url: &url::Url,
    position: moli_session_history::SessionHistoryPosition,
    source_document: moli_page_types::NavigationSourceDocument,
) -> Option<NavigationHistoryEntrySeed> {
    if !entries.iter().any(|entry| {
        entry
            .inherited_origin
            .as_deref()
            .is_some_and(|origin| origin != "null")
    }) {
        return None;
    }
    let target = u32::try_from(position.index()).ok()?;
    let seed = if position.length() == entries.len()
        && entries
            .iter()
            .any(|entry| entry.history_index == target && entry.url == url.as_str())
    {
        if current == target {
            moli_page_types::reload_navigation_seed(entries, current, source_document)?
        } else {
            moli_page_types::traversal_navigation_seed_candidate(
                entries,
                current,
                target,
                source_document,
            )?
            .seed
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
            source_document,
        )
    };
    Some(seed)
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
    install_navigation_entry_projection(scope, owner, entry_seed, EntryProjection::Restore);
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
    install_navigation_entry_projection(scope, owner, entry_seed, EntryProjection::Refresh);
}

enum EntryProjection {
    Restore,
    Refresh,
}

fn install_navigation_entry_projection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    entry_seed: &NavigationHistoryEntrySeed,
    projection: EntryProjection,
) {
    if super::history_runtime::state::window_has_shared_history(scope, owner) {
        return;
    }
    let Some(history) = native::window_history(scope, owner) else {
        return;
    };
    if let Some(navigation) = crate::util::get_private_object(scope, owner, WINDOW_NAVIGATION_SLOT)
        && !super::navigation_window::navigation_belongs_to_current_local_window(scope, navigation)
    {
        use super::window_lazy_surface::{
            WindowLazySurface, rematerialize_window_lazy_surface_if_cached,
        };
        if rematerialize_window_lazy_surface_if_cached(scope, owner, WindowLazySurface::Navigation)
            .is_err()
        {
            return;
        }
    }
    let previous_entry = history.borrow().current_entry().cloned();
    let previous_state = history.borrow().state();
    let (entries, current_index) = match projection {
        EntryProjection::Restore => build_history_entries_from_seed(scope, owner, entry_seed),
        EntryProjection::Refresh => refresh_history_entries_from_seed(scope, owner, entry_seed),
    };
    let current_state_changed = previous_entry
        .as_ref()
        .zip(entries.get(current_index as usize))
        .is_some_and(|(previous, current)| {
            std::rc::Rc::ptr_eq(previous, current)
                && previous_state != current.borrow().history_state
        });
    entry_wrappers::prune_for_window(scope, owner, &entries);
    {
        // Restoring native records invalidates the realm-local state caches.
        // Leave structured-clone deserialization to the first History.state read.
        let mut history = history.borrow_mut();
        history.restore_entries(entries);
        history.set_current_index(current_index);
        if current_state_changed {
            history.invalidate_state_cache();
        }
        set_history_activation(&mut history, entry_seed.activation.as_ref());
    }
    if let Some(navigation) = crate::util::get_private_object(scope, owner, WINDOW_NAVIGATION_SLOT)
    {
        super::navigation_window::bind_navigation_owner(scope, navigation, owner);
        if let Some(snapshot) = entry_seed
            .entries
            .iter()
            .find(|entry| entry.history_index == entry_seed.current_index)
        {
            clear_active_cross_document_navigation_if_matches(scope, navigation, &snapshot.url);
        }
        clear_navigation_activation_cache(scope, navigation);
    }
    if let Some(entry) = &entry_seed.session_history.admitted_entry {
        // An accepted child load may reuse a Window whose Document committed
        // before this projection was refreshed. Prune only the installed view.
        super::session_history_traversal::finish_entry(scope, owner, Some(&entry.key));
    }
    super::navigation_serialize::publish_top_level_navigation_history(scope, owner);
}
