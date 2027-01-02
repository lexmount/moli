use super::*;
use crate::native_bridge::NavigationHistoryEntrySeed;
use moli_page_types::SessionHistoryCommit;

/// A popup reuses its Window. Publish the new Document's history before
/// dispatching a potentially reentrant currententrychange.
pub(crate) fn commit_popup_navigation_history<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    mut seed: NavigationHistoryEntrySeed,
) -> bool {
    let event = match seed.session_history.commit {
        SessionHistoryCommit::Push => Some("push"),
        SessionHistoryCommit::Replace => Some("replace"),
        _ => None,
    };
    let previous = event.and_then(|_| navigation_current_entry(scope, owner));
    super::super::navigation_serialize::capture_inherited_origin(
        &mut seed.entries,
        seed.current_index,
        || super::super::navigation_projection::current_document_origin(scope, owner),
    );
    if let Some(activation) = &mut seed.activation
        && let Some(current) = seed
            .entries
            .iter()
            .find(|entry| entry.history_index == seed.current_index)
    {
        activation
            .entry
            .inherited_origin
            .clone_from(&current.inherited_origin);
    }
    super::super::install_navigation_bootstrap_entry_for_holder(scope, owner, &seed);
    let Some(kind) = event else {
        return false;
    };
    let Some(navigation) = window_navigation_for_holder(scope, owner) else {
        return false;
    };
    dispatch_navigation_currententrychange(scope, navigation, previous, Some(kind));
    true
}
