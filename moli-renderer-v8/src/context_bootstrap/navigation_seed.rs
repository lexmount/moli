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
use moli_session_history::NavigationHistoryEntryKey;
use std::collections::HashMap;

pub(super) fn initial_navigation_history_seed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    href: &str,
) -> NavigationHistoryEntrySeed {
    let top_level = runtime_window_uses_top_level_history_model(scope, window);
    if top_level
        && let Some(host_ptr) = crate::util::context_host_ptr_from_global_bridge(scope)
        && let Some(seed) = unsafe { &*host_ptr }
            .top_level_navigation_history()
            .bootstrap_seed()
    {
        return seed.as_ref().clone();
    }
    page_initial_navigation_history_seed(top_level, href)
}

/// Restore the complete native record before exposing any JS wrapper.
pub(super) fn history_entry_from_snapshot(
    snapshot: &NavigationHistorySerializedEntry,
) -> HistoryEntryRef {
    history_entry_data_from_snapshot(snapshot).into_ref()
}

fn history_entry_data_from_snapshot(snapshot: &NavigationHistorySerializedEntry) -> HistoryEntry {
    HistoryEntry {
        url: snapshot.url.clone(),
        inherited_origin: snapshot.inherited_origin.clone(),
        document_origin: snapshot.document_origin.clone(),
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
}

pub(super) fn build_history_entries_from_seed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    seed: &NavigationHistoryEntrySeed,
) -> (Vec<HistoryEntryRef>, u32) {
    materialize_history_entries(scope, owner, seed, HashMap::new())
}

/// Refresh the active Document without replacing its canonical native records.
/// An explicit snapshot restoration uses fresh records instead, even when its
/// serialized entry identifiers match records from a previous installation.
pub(super) fn refresh_history_entries_from_seed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    seed: &NavigationHistoryEntrySeed,
) -> (Vec<HistoryEntryRef>, u32) {
    let existing = super::history_runtime::native::window_entries(scope, owner)
        .unwrap_or_default()
        .into_iter()
        .map(|entry| {
            let id = entry.borrow().id.clone();
            (id, entry)
        })
        .collect();
    materialize_history_entries(scope, owner, seed, existing)
}

fn materialize_history_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    seed: &NavigationHistoryEntrySeed,
    existing: HashMap<String, HistoryEntryRef>,
) -> (Vec<HistoryEntryRef>, u32) {
    let mut snapshots: Vec<_> = seed.entries.iter().collect();
    snapshots.sort_by_key(|snapshot| snapshot.history_index);
    // Serialized history positions can have gaps after pruning. Native History
    // stores a dense vector, so restore its cursor from the sorted position.
    let current_index = snapshots
        .iter()
        .position(|entry| entry.history_index == seed.current_index)
        .map_or(seed.current_index, |index| index as u32);
    let current_document = snapshots
        .get(current_index as usize)
        .map(|entry| &entry.document_id);
    let entries = snapshots
        .iter()
        .map(|snapshot| {
            let mut restored = history_entry_data_from_snapshot(snapshot);
            if current_document.is_some_and(|document| document == &snapshot.document_id) {
                restored.document_origin = super::navigation_entry::navigation_document_origin(
                    scope,
                    owner,
                    &snapshot.url,
                );
            }
            if let Some(entry) = existing.get(&restored.id).filter(|entry| {
                let entry = entry.borrow();
                entry.key == restored.key && entry.document == restored.document
            }) {
                // Refreshing a live Document's projection must retain its
                // canonical wrapper, listeners, and native-only scroll state.
                restored.scroll_offset = entry.borrow().scroll_offset;
                *entry.borrow_mut() = restored;
                entry.clone()
            } else {
                restored.into_ref()
            }
        })
        .collect();
    (entries, current_index)
}

pub(super) fn history_entry_seed_for_reload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<NavigationHistoryEntrySeed> {
    let history = window_history_for_holder(scope, owner)?;
    let entries = serialize_history_entries(scope, history);
    let current_index = history_index(scope, history);
    let mut seed = reload_navigation_seed(
        entries,
        current_index,
        super::navigation_window::navigation_source_document(scope, owner),
    )?;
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
    let mut entries = serialize_history_entries(scope, history);
    apply_current_document_referrer_policy_to_entry_snapshots(
        scope,
        owner,
        current_index,
        &mut entries,
    );
    let mut candidate = traversal_navigation_seed_candidate(
        entries,
        current_index,
        target_index,
        super::navigation_window::navigation_source_document(scope, owner),
    )?;

    // The candidate already compares Document identities. Distinct Documents
    // can have identical URLs, including URLs that differ only in fragment.
    super::session_history::capture_for_navigation(scope, owner, &mut candidate.seed);
    Some((candidate.target_url, candidate.seed))
}
