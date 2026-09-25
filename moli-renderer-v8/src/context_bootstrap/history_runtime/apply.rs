use super::super::location_runtime::{location_href_slot, sync_location_object};
use super::super::navigation_entry::{
    cache_current_history_state, history_entries, history_index, navigation_current_entry,
    navigation_entries_share_document, set_history_index,
};
use super::super::navigation_events::{
    dispatch_navigation_currententrychange, dispatch_popstate_event,
    queue_hash_change_for_runtime_owner,
};
use super::super::navigation_mutation::sync_same_document_navigation_commit;
use super::super::navigation_serialize::sync_navigation_entry_seed_from_owner;
use super::super::navigation_window::{
    navigation_document_has_opaque_origin, runtime_window_is_global, runtime_window_owner,
    window_location_for_holder, window_navigation_for_holder,
};
use super::super::*;
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::script_vm::perform_window_microtask_checkpoint;

pub(in crate::context_bootstrap) struct AppliedHistoryEntry<'s> {
    pub(in crate::context_bootstrap) owner: v8::Local<'s, v8::Object>,
    pub(in crate::context_bootstrap) state: v8::Local<'s, v8::Value>,
    pub(in crate::context_bootstrap) old_url: Option<String>,
    pub(in crate::context_bootstrap) url: String,
    pub(in crate::context_bootstrap) parsed_url: url::Url,
    pub(in crate::context_bootstrap) resolved_entry: v8::Local<'s, v8::Value>,
    previous_history_index: u32,
    history_index: u32,
    entry: v8::Local<'s, v8::Object>,
    pub(in crate::context_bootstrap) previous_entry: Option<v8::Local<'s, v8::Object>>,
}

pub(in crate::context_bootstrap) struct PreparedHistoryEntry<'s> {
    history: v8::Local<'s, v8::Object>,
    location: v8::Local<'s, v8::Object>,
    applied: AppliedHistoryEntry<'s>,
}

/// Resolve every fallible input before any participant changes its live view.
pub(in crate::context_bootstrap) fn prepare_local_history_entry_commit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    history: v8::Local<'s, v8::Object>,
    index: u32,
) -> Option<PreparedHistoryEntry<'s>> {
    let owner = runtime_window_owner(scope, history);
    let previous_history_index = history_index(scope, history);
    let previous_entry = navigation_current_entry(scope, owner);
    let old_url = window_location_for_holder(scope, owner)
        .and_then(|location| location_href_slot(scope, location));
    let entries = history_entries(scope, history)?;
    let record = entries.get(index as usize)?;
    let (url, snapshot) = {
        let record = record.borrow();
        (record.url.clone(), record.history_state.clone())
    };
    let context = history.get_creation_context(scope)?;
    let state = {
        let scope = &mut v8::ContextScope::new(scope, context);
        snapshot
            .as_ref()
            .and_then(|state| crate::structured_clone::deserialize_history_state(scope, state))
            .unwrap_or_else(|| v8::null(scope).into())
    };
    let entry = entry_wrappers::for_window(scope, owner, record.clone());
    let location = window_location_for_holder(scope, owner)?;
    let parsed_url = url::Url::parse(&url).ok()?;
    Some(PreparedHistoryEntry {
        history,
        location,
        applied: AppliedHistoryEntry {
            owner,
            state,
            old_url,
            url,
            parsed_url,
            resolved_entry: v8::undefined(scope).into(),
            previous_history_index,
            history_index: index,
            entry,
            previous_entry,
        },
    })
}

/// No author callbacks or fallible lookups are allowed in the commit phase.
pub(in crate::context_bootstrap) fn commit_prepared_history_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prepared: PreparedHistoryEntry<'s>,
    protocol_navigation_type: Option<&str>,
) -> AppliedHistoryEntry<'s> {
    let PreparedHistoryEntry {
        history,
        location,
        mut applied,
    } = prepared;
    set_history_index(scope, history, applied.history_index);
    cache_current_history_state(scope, history, applied.state);
    sync_location_object(scope, location, &applied.url);
    applied.resolved_entry = navigation_current_entry(scope, applied.owner)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into());
    sync_navigation_entry_seed_from_owner(scope, applied.owner);
    sync_same_document_navigation_commit(
        scope,
        applied.owner,
        &applied.url,
        protocol_navigation_type.unwrap_or("fragment"),
        protocol_navigation_type.is_some()
            && applied.previous_history_index != applied.history_index,
    );
    applied
}

pub(in crate::context_bootstrap) fn finish_history_entry_commit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    applied: &AppliedHistoryEntry<'s>,
) {
    let key =
        super::super::session_history::entry_reference(scope, applied.entry).map(|entry| entry.key);
    super::super::session_history_traversal::finish_entry(scope, applied.owner, key.as_ref());
}

pub(in crate::context_bootstrap) fn dispatch_history_entry_currententrychange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    applied: &AppliedHistoryEntry<'s>,
) {
    if !navigation_document_has_opaque_origin(scope, applied.owner)
        && let Some(navigation) = window_navigation_for_holder(scope, applied.owner)
    {
        dispatch_navigation_currententrychange(
            scope,
            navigation,
            applied.previous_entry,
            Some("traverse"),
        );
    }
}

pub(in crate::context_bootstrap) fn dispatch_history_entry_post_commit_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    applied: &AppliedHistoryEntry<'s>,
    dispatch_popstate: bool,
    restore_scroll: bool,
) {
    if runtime_window_is_global(scope, applied.owner) {
        let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
            return;
        };
        if dispatch_popstate {
            dispatch_popstate_event(scope, host_ptr, applied.owner, applied.state);
            perform_window_microtask_checkpoint(scope);
            if restore_scroll {
                restore_traversal_scroll(scope, applied);
            }
            queue_hash_change_for_runtime_owner(
                scope,
                applied.owner,
                applied.old_url.as_deref(),
                &applied.url,
            );
        }
    } else if dispatch_popstate && let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        dispatch_popstate_event(scope, host_ptr, applied.owner, applied.state);
        perform_window_microtask_checkpoint(scope);
        if restore_scroll {
            restore_traversal_scroll(scope, applied);
        }
        queue_hash_change_for_runtime_owner(
            scope,
            applied.owner,
            applied.old_url.as_deref(),
            &applied.url,
        );
        let entries_share_document = applied.previous_entry.is_some_and(|previous_entry| {
            navigation_entries_share_document(scope, previous_entry, applied.entry)
        });
        let is_same_document_traversal = entries_share_document
            || applied
                .old_url
                .as_deref()
                .and_then(|old_url| url::Url::parse(old_url).ok())
                .is_some_and(|old_url| moli_url::equal_ignoring_fragment(&old_url, &applied.parsed_url));
        if let Some(child_handle) =
            super::super::navigation_window::child_browsing_context_handle_for_runtime_owner(
                scope,
                applied.owner,
            )
            && !is_same_document_traversal
        {
            unsafe { &mut *host_ptr }.queue_child_browsing_context_navigation_without_seed_update(
                scope,
                child_handle,
                &applied.url,
                None,
                None,
            );
        }
    }
    // Release queued traversals only after this document's callbacks have run
    // and its hashchange notification has entered the DOM-manipulation queue.
    finish_history_entry_commit(scope, applied);
}

fn restore_traversal_scroll<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    applied: &AppliedHistoryEntry<'s>,
) {
    if navigation_document_has_opaque_origin(scope, applied.owner)
        || !navigation_current_entry(scope, applied.owner)
            .is_some_and(|entry| entry.strict_equals(applied.entry.into()))
        || !super::native::entry(scope, applied.entry).is_some_and(|entry| {
            entry.borrow().scroll_restoration == moli_history::ScrollRestoration::Auto
        })
    {
        return;
    }

    let Some(navigation) = window_navigation_for_holder(scope, applied.owner) else {
        return;
    };
    // A live anchor can have moved since the entry was saved. A missing anchor
    // or the special top destination still uses the entry's saved position.
    let has_anchor = applied.parsed_url.fragment().is_some()
        && window_accessors::window_current_document(scope, applied.owner).is_some_and(
            |(host, document)| {
                unsafe { &*host }
                    .dom_host()
                    .document_target_element(document)
                    .is_some()
            },
        );
    if super::super::navigation_events::navigation_has_active_scroll_event(scope, navigation)
        || has_anchor
        || !super::super::navigation_entry::restore_current_navigation_entry_scroll_position(
            scope,
            applied.owner,
        )
    {
        super::super::navigation_lifecycle::perform_navigation_scroll_if_needed(
            scope,
            navigation,
            &applied.url,
            true,
        );
    }
}
