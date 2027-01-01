use super::navigation_entry::{history_index, navigation_entry_public_token};
use super::navigation_serialize::{
    apply_current_document_referrer_policy_to_entry_snapshots, serialize_history_entries,
};
use super::navigation_window::{
    runtime_window_uses_top_level_history_model, window_history_for_holder,
};
use crate::native_bridge::{NavigationHistoryEntrySeed, NavigationHistorySerializedEntry};
use moli_history::{HistoryEntry, HistoryEntryRef};
use moli_page_types::{
    initial_navigation_history_seed as page_initial_navigation_history_seed,
    reload_navigation_seed, traversal_navigation_seed_candidate,
};
use moli_session_history::{
    NavigationHistoryEntryKey, SessionHistoryContextId, SessionHistoryStepId,
};

pub(super) fn initial_navigation_history_seed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    href: &str,
) -> NavigationHistoryEntrySeed {
    page_initial_navigation_history_seed(
        runtime_window_uses_top_level_history_model(scope, window),
        href,
    )
}

/// Restore the complete native record before exposing any JS wrapper.
pub(super) fn history_entry_from_snapshot(
    snapshot: &NavigationHistorySerializedEntry,
) -> HistoryEntryRef {
    HistoryEntry {
        url: snapshot.url.clone(),
        inherited_origin: snapshot.inherited_origin.clone(),
        referrer_policy: snapshot.referrer_policy.clone(),
        history_state: snapshot.history_state.clone(),
        navigation_state: snapshot.navigation_state.clone(),
        id: navigation_entry_public_token(&snapshot.id),
        key: NavigationHistoryEntryKey::from_serialized(navigation_entry_public_token(
            &snapshot.key,
        )),
        document: snapshot.document_id.clone(),
        index: snapshot.index,
        scroll_restoration: snapshot.scroll_restoration,
        scroll_offset: snapshot.scroll_offset,
    }
    .into_ref()
}

pub(super) fn build_history_entries_from_seed(
    seed: &NavigationHistoryEntrySeed,
) -> Vec<HistoryEntryRef> {
    let mut snapshots: Vec<_> = seed.entries.iter().collect();
    snapshots.sort_by_key(|snapshot| snapshot.history_index);
    snapshots
        .into_iter()
        .map(history_entry_from_snapshot)
        .collect()
}

pub(super) fn history_entry_seed_for_reload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<NavigationHistoryEntrySeed> {
    let history = window_history_for_holder(scope, owner)?;
    let entries = serialize_history_entries(scope, history);
    let current_index = history_index(scope, history);
    let mut seed = reload_navigation_seed(entries, current_index)?;
    super::session_history::capture_for_navigation(scope, owner, &mut seed);
    Some(seed)
}

pub(super) fn history_entry_seed_for_traversal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    current_index: u32,
    target_index: u32,
) -> Option<(url::Url, NavigationHistoryEntrySeed)> {
    let history = window_history_for_holder(scope, owner)?;
    let entries = traversal_entries(scope, owner, history, current_index);
    let mut candidate = traversal_navigation_seed_candidate(entries, current_index, target_index)?;
    super::session_history::capture_for_navigation(scope, owner, &mut candidate.seed);
    Some((candidate.target_url, candidate.seed))
}

/// The outgoing popup remains active during the fetch. Capture its latest
/// state and activation source, and reject a destination pruned in the meantime.
pub(crate) fn popup_history_seed_for_traversal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    target_key: &NavigationHistoryEntryKey,
    target_step: Option<SessionHistoryStepId>,
) -> Option<NavigationHistoryEntrySeed> {
    let history = window_history_for_holder(scope, owner)?;
    let current_index = history_index(scope, history);
    let entries = traversal_entries(scope, owner, history, current_index);
    let target_index = entries
        .iter()
        .find(|entry| entry.key == *target_key)?
        .history_index;
    let mut seed = traversal_navigation_seed_candidate(entries, current_index, target_index)?.seed;
    seed.session_history.target_step = target_step;
    super::session_history::capture_for_navigation(scope, owner, &mut seed);
    let joint = seed.session_history.traversable.as_deref()?;
    if joint.entry(SessionHistoryContextId::ROOT)?.key != *target_key
        || target_step.is_some_and(|step| joint.current_step() != step)
    {
        return None;
    }
    Some(seed)
}

fn traversal_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    history: v8::Local<'s, v8::Object>,
    current_index: u32,
) -> Vec<NavigationHistorySerializedEntry> {
    let mut entries = serialize_history_entries(scope, history);
    apply_current_document_referrer_policy_to_entry_snapshots(
        scope,
        owner,
        current_index,
        &mut entries,
    );
    entries
}
