use super::location_navigation::LocationNavigationKind;
use super::location_runtime::sync_location_object;
use super::navigation_activation::clear_navigation_activation_cache;
use super::navigation_entry::{
    cache_current_history_state, copy_navigation_entry_document_id, create_navigation_entry,
    navigation_current_entry, navigation_current_entry_index, navigation_entry_key_value,
    navigation_entry_url_value, new_navigation_entry_id, new_navigation_entry_key,
    set_navigation_entry_document_id,
};
use super::navigation_entry_state::{
    set_navigation_entry_serialized_state, set_navigation_entry_state,
};
use super::navigation_events::{
    dispatch_navigation_currententrychange, dispatch_navigation_entry_dispose,
};
use super::navigation_serialize::{
    sync_child_navigation_entry_seed_from_owner,
    sync_child_pending_navigation_entry_seed_from_owner,
};
use super::navigation_window::{
    runtime_window_is_global, window_history_for_holder, window_location_for_holder,
    window_navigation_for_holder,
};
use super::*;

mod document_front;
mod local;
mod same_document;

pub(super) use document_front::{
    sync_local_document_front_from_window, sync_same_document_navigation_commit,
};
pub(crate) use local::apply_local_window_location_navigation;
pub(super) use same_document::{
    apply_navigation_navigate_same_document, update_navigation_current_entry_for_same_document,
};
