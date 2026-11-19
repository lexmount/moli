use super::super::history_runtime::native;
use super::super::history_runtime::state::{push_history_entry, replace_history_entry};
use super::*;
use crate::native_bridge::NavigationHistorySerializedEntry;

pub(crate) fn apply_local_window_location_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    resolved: &url::Url,
    kind: LocationNavigationKind,
    destination: &NavigationHistorySerializedEntry,
) {
    let Some(history) = window_history_for_holder(scope, owner) else {
        return;
    };
    let Some(navigation) = window_navigation_for_holder(scope, owner) else {
        return;
    };
    let previous_entry = navigation_current_entry(scope, owner);
    let current_navigation_index = navigation_current_entry_index(scope, owner).unwrap_or(0);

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
                &destination.id,
                &destination.key,
            );
            set_navigation_entry_document_id(scope, next_entry, destination.document_id.as_str());
            let _ = push_history_entry(scope, history, next_entry);
            if super::super::navigation_window::child_browsing_context_handle_for_runtime_owner(
                scope, owner,
            )
            .is_none()
            {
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
            let entry = create_navigation_entry(
                scope,
                owner,
                resolved.as_str(),
                None,
                current_navigation_index,
                &destination.id,
                &destination.key,
            );
            set_navigation_entry_document_id(scope, entry, destination.document_id.as_str());
            replace_history_entry(scope, history, entry);
            cache_current_history_state(scope, history, state);
            if super::super::navigation_window::child_browsing_context_handle_for_runtime_owner(
                scope, owner,
            )
            .is_none()
            {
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
        LocationNavigationKind::Reload => {
            if let Some(record) = native::history(scope, history) {
                let source_was_initial =
                    super::super::navigation_window::navigation_source_document(scope, owner)
                        == moli_page_types::NavigationSourceDocument::InitialEmpty;
                let mut history = record.borrow_mut();
                let activation =
                    history
                        .current_entry()
                        .map(|entry| moli_history::NavigationActivation {
                            entry: entry.clone(),
                            source_was_initial,
                            from: (!source_was_initial && entry.borrow().document_origin != "null")
                                .then(|| entry.clone()),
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
            LocationNavigationKind::Replace | LocationNavigationKind::Reload => {
                moli_page_types::SessionHistoryCommit::Replace
            }
        },
    );
}
