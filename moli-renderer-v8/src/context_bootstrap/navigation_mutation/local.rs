use super::super::history_runtime::native;
use super::super::history_runtime::state::{push_history_entry, replace_history_entry};
use super::super::{
    HistoryDestination, install_navigation_bootstrap_entry_for_holder,
    navigation_seed::history_entry_seed_for_reload,
};
use super::*;

/// Returns whether this step attempted to dispatch `currententrychange`.
pub(crate) fn apply_local_window_location_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    destination: HistoryDestination<'_>,
    kind: LocationNavigationKind,
) -> bool {
    let resolved = destination.url();
    let Some(history) = window_history_for_holder(scope, owner) else {
        return false;
    };
    let Some(navigation) = window_navigation_for_holder(scope, owner) else {
        return false;
    };
    let previous_entry = navigation_current_entry(scope, owner);
    let current_navigation_index = navigation_current_entry_index(scope, owner).unwrap_or(0);
    let is_child =
        super::super::navigation_window::child_browsing_context_handle_for_runtime_owner(
            scope, owner,
        )
        .is_some();

    match kind {
        LocationNavigationKind::Assign => {
            let next_navigation_index = current_navigation_index + 1;
            let state = v8::null(scope).into();
            let next_entry = create_navigation_entry(
                scope,
                owner,
                resolved.as_str(),
                None,
                next_navigation_index,
                &new_navigation_entry_id(),
                &new_navigation_entry_key(),
            );
            assign_document_to_entry(scope, owner, next_entry, resolved);
            let _ = push_history_entry(scope, history, next_entry);
            if !is_child {
                super::super::session_history::commit(
                    scope,
                    owner,
                    next_entry,
                    moli_page_types::SessionHistoryCommit::Push,
                );
            }
            cache_current_history_state(scope, history, state);
            dispatch_navigation_currententrychange(scope, navigation, previous_entry, Some("push"));
        }
        LocationNavigationKind::Replace => {
            let state = v8::null(scope).into();
            let key = previous_entry
                .filter(|entry| replacement_keeps_navigation_key(scope, *entry, resolved))
                .and_then(|entry| navigation_entry_key_value(scope, entry))
                .unwrap_or_else(|| new_navigation_entry_key().as_str().to_owned());
            let entry = create_navigation_entry(
                scope,
                owner,
                resolved.as_str(),
                None,
                current_navigation_index,
                &new_navigation_entry_id(),
                &key,
            );
            assign_document_to_entry(scope, owner, entry, resolved);
            replace_history_entry(scope, history, entry);
            cache_current_history_state(scope, history, state);
            if !is_child {
                super::super::session_history::commit(
                    scope,
                    owner,
                    entry,
                    moli_page_types::SessionHistoryCommit::Replace,
                );
            }
            dispatch_navigation_currententrychange(
                scope,
                navigation,
                previous_entry,
                Some("replace"),
            );
        }
        // A child reload is only queued here. Its outgoing Window keeps its
        // activation until a new document actually commits.
        LocationNavigationKind::Reload if is_child => {}
        LocationNavigationKind::Reload => {
            // A redirected reload replaces the current destination in place.
            // Reuse the traversal rules for the entry and its activation.
            if (matches!(destination, HistoryDestination::ErrorPage(_))
                || previous_entry
                    .and_then(|entry| navigation_entry_url_value(scope, entry))
                    .is_some_and(|url| url != resolved.as_str()))
                && let Some(mut seed) = history_entry_seed_for_reload(scope, owner)
            {
                destination.apply_to(&mut seed);
                install_navigation_bootstrap_entry_for_holder(scope, owner, &seed);
            } else if let Some(record) = native::history(scope, history) {
                let mut history = record.borrow_mut();
                let activation =
                    history
                        .current_entry()
                        .map(|entry| moli_history::NavigationActivation {
                            entry: entry.clone(),
                            from: Some(entry.clone()),
                            navigation_type: Some("reload".to_owned()),
                        });
                history.set_activation(activation);
            }
            clear_navigation_activation_cache(scope, navigation);
        }
    }
    sync_child_pending_navigation_entry_seed_from_owner(
        scope,
        owner,
        match kind {
            LocationNavigationKind::Assign => moli_page_types::SessionHistoryCommit::Push,
            LocationNavigationKind::Replace => moli_page_types::SessionHistoryCommit::Replace,
            LocationNavigationKind::Reload => moli_page_types::SessionHistoryCommit::Reload(
                moli_page_types::DocumentSequence::Preserve,
            ),
        },
    );
    kind != LocationNavigationKind::Reload
}

fn assign_document_to_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    entry: v8::Local<'s, v8::Object>,
    resolved: &url::Url,
) {
    let document_id = moli_session_history::NavigationHistoryDocumentId::allocate();
    set_navigation_entry_document_id(scope, entry, document_id.as_str());
    // Popups commit in place, without the serialization step that normally
    // captures an about:blank document's inherited origin before leaving it.
    if moli_url::is_about_blank(resolved)
        && crate::native_bridge::lightweight_popup_id_from_window(scope, owner).is_some()
        && let Some(entry) = native::entry(scope, entry)
    {
        entry.borrow_mut().inherited_origin =
            super::super::navigation_projection::current_document_origin(scope, owner);
    }
}

fn replacement_keeps_navigation_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    previous_entry: v8::Local<'s, v8::Object>,
    resolved: &url::Url,
) -> bool {
    navigation_entry_url_value(scope, previous_entry)
        .and_then(|url| url::Url::parse(&url).ok())
        .is_some_and(|previous_url| moli_url::same_origin(&previous_url, resolved))
}
