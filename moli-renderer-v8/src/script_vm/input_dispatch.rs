use anyhow::Result;
use moli_file_api::data_transfer::{
    drag_operations_mask_from_effect_allowed, drop_effect_allowed_by_effect_allowed,
    preferred_drop_effect_from_mask,
};
use moli_input::InputModifiers;
use moli_layout::{LayoutPoint, LayoutTransform2D};
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use style::selector_parser::PseudoElement;

#[cfg(feature = "ace-protocol")]
mod ace_page_tasks;
mod boundary;
#[cfg(feature = "molio")]
mod cursor;
mod document_selection;
mod drag_source;
mod stationary;
mod text_boundaries;
mod text_control_selection;
mod touch_tap;
mod wheel;
use boundary::update_mouse_boundary;
use document_selection::DocumentMouseSelection;
pub(super) use document_selection::PendingSelectionCollapse;
use drag_source::dispatch_drag_source_event;
use text_control_selection::TextControlMouseSelection;
use touch_tap::dispatch_touch_tap_activation;

use super::input_dispatch_outcome;
use super::input_helpers::{
    InputTargetPath, MouseFrameCapture, MouseFrameCaptureOwner, mouse_button_mask,
    single_changed_mouse_button,
};
use super::inspector::{
    current_selection_state, is_space_key, key_target_info, option_is_disabled, radio_group_members,
};
use super::{
    ActiveDragSession, ActiveScrollbarDrag, ActiveTouchPoint, PendingDragGesture, PendingTouchTap,
    ScriptVm, TouchTapState,
};
use crate::context_bootstrap::DragDataStoreMode;
use crate::document_runtime::DomHandle;
use crate::dom::{
    forms::{InputStepDirection, InputType},
    native::{Node, SelectedFile},
};
use crate::native_bridge::document::editing_history::perform_history_shortcut;
use crate::native_bridge::document::{
    editing_host_for_input, is_plaintext_editing_host, perform_inline_style_shortcut,
    select_all_in_document,
};
use crate::native_bridge::element::{
    ClickEventSource, InputEventCoordinates, InputHit, InputHitTestMode, InputHitTestPolicy,
    InputSurfaceHit, NodePublicEventDispatchOutcome, StyleObservation, TextEditInputType,
    TextInputSource, TouchEventPoint, WheelScrollTarget, activate_handle_after_pointer_release,
    activate_handle_after_touch_release, activate_handle_via_keyboard,
    cache_input_files_from_selected_files, captured_frame_input_surface_hit_test,
    construct_drag_event_with_related_target, construct_keyboard_event,
    construct_mouse_event_with_detail_for_target,
    construct_mouse_event_with_related_target_for_target,
    construct_pointer_event_with_related_target_for_target,
    construct_sampled_pointer_event_for_target, construct_simple_event,
    construct_touch_event_with_points, construct_wheel_event_for_target,
    contenteditable_editing_host, dispatch_click_event, dispatch_public_event,
    dispatch_selectstart, drag_start_frame_input_surface_hit_test, draggable_source_at_point,
    focus_target_is_available, input_surface_hit_test, is_disabled_form_control, is_focusable,
    light_dismiss_dialogs_for_pointer_event, light_dismiss_popovers_for_pointer_event,
    observable_caret_position, observable_input_hit_test, perform_auxiliary_link_default_action,
    perform_clipboard_key_default_action, perform_drop_default_action,
    perform_implicit_submission_from_control, perform_latched_wheel_scroll_default_action,
    perform_mouse_focus_default_action, perform_number_input_step,
    perform_scrollbar_scroll_default_action, perform_text_input,
    perform_wheel_scroll_default_action, replace_contenteditable_selection,
    replace_text_control_selection, select_picker_tab_target, update_focus,
};
use crate::native_bridge::{
    BoundaryOrigin, BoundaryTransition, CurrentInputEvent, CurrentInputEventScope,
    DocumentSelectionSnapshot, HoverSample, MouseReleaseFollowUp, PageScriptHost,
    PointerCaptureDispatchEvent, PublishedFrameGeometry, SelectionBoundarySnapshot,
    WindowDocumentTaskTarget, node_owner_document_relevant_context,
};
use crate::runtime::{
    RendererDragData, RendererInputDispatchOutcome, RendererInterceptedDrag,
    RendererPointerEventProperties, RendererTouchPoint, RendererViewportPointerSample,
    RendererWheelDispatchOutcome,
};
use crate::util::node_wrapper_from_handle;
#[cfg(feature = "molio")]
use crate::{
    context_bootstrap::viewport_edit::{self, ViewportEditing},
    host::EventTargetHandle,
    native_bridge::OwnerDispatchScope,
    runtime::RendererViewportEditAction,
};

fn related_target_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: Option<DomHandle>,
) -> Option<v8::Local<'s, v8::Value>> {
    node_wrapper_from_handle(scope, handle?).map(Into::into)
}

#[derive(Clone, Copy)]
enum KeyDefaultAction<'a> {
    Raw,
    InsertText(&'a str),
    #[cfg(feature = "molio")]
    ViewportClipboard,
}

/// Native input arrives in root viewport coordinates. The headless input
/// adapters use the root point as the screen point when no screen is modeled.
#[derive(Clone, Copy, Default)]
pub(super) struct InputPosition {
    root: (f64, f64),
    screen: (f64, f64),
}

impl InputPosition {
    fn headless(x: f64, y: f64) -> Self {
        Self {
            root: (x, y),
            screen: (x, y),
        }
    }

    fn layout_point(self) -> LayoutPoint {
        LayoutPoint::new(self.root.0 as f32, self.root.1 as f32)
    }

    fn coordinates(self, transform: Option<LayoutTransform2D>) -> InputEventCoordinates {
        let (client_x, client_y) = transform
            .filter(|transform| *transform != LayoutTransform2D::IDENTITY)
            .map_or(self.root, |transform| {
                let point = transform.map_point(self.layout_point());
                (f64::from(point.x), f64::from(point.y))
            });
        InputEventCoordinates {
            screen_x: self.screen.0,
            screen_y: self.screen.1,
            client_x,
            client_y,
            movement: (0., 0.),
        }
    }

    fn for_target(
        self,
        runtime: &PageScriptHost,
        target: DomHandle,
        fallback_sample: Option<&PublishedFrameGeometry>,
    ) -> InputEventCoordinates {
        self.coordinates(Self::target_transform(runtime, target, fallback_sample))
    }

    fn target_transform(
        runtime: &PageScriptHost,
        target: DomHandle,
        fallback_sample: Option<&PublishedFrameGeometry>,
    ) -> Option<LayoutTransform2D> {
        runtime
            .dom_host()
            .owner_document_handle(target)
            .and_then(|document| runtime.input_frame_transform(document, fallback_sample))
    }
}

pub(super) enum PrimaryMouseGesture {
    DragCandidate(PendingDragGesture),
    ControlSelection(TextControlMouseSelection),
    RangeInput,
    DocumentSelection(DocumentMouseSelection),
}

#[derive(Clone, Copy)]
struct InputDocument {
    handle: DomHandle,
    owner: WindowDocumentTaskTarget,
}

impl InputDocument {
    fn for_target(runtime: &PageScriptHost, target: DomHandle) -> Option<Self> {
        let handle = runtime.dom_host().owner_document_handle(target)?;
        Some(Self {
            handle,
            owner: runtime.input_owner_for_document(handle)?,
        })
    }

    fn is_current(self, runtime: &PageScriptHost) -> bool {
        runtime.input_document_for_owner(self.owner) == Some(self.handle)
    }

    fn contains(self, runtime: &PageScriptHost, target: DomHandle) -> bool {
        self.is_current(runtime)
            && runtime.dom_host().is_connected(target)
            && runtime.dom_host().owner_document_handle(target) == Some(self.handle)
    }
}

fn drag_related_target_in_document(
    runtime: &crate::native_bridge::PageScriptHost,
    document: DomHandle,
    mut related: DomHandle,
) -> Option<DomHandle> {
    loop {
        let related_document = runtime.dom_host().owner_document_handle(related)?;
        if related_document == document {
            return Some(related);
        }
        related = runtime.child_browsing_context_host_for_document_handle(related_document)?;
    }
}

fn create_drag_data_transfer_view_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    target: DomHandle,
    store: &crate::context_bootstrap::NativeDragDataStore,
    mode: DragDataStoreMode,
    drop_effect: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let context =
        crate::native_bridge::node_owner_document_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    crate::context_bootstrap::create_drag_data_transfer_view(scope, store, mode, drop_effect)
}

#[allow(clippy::too_many_arguments)]
fn dispatch_native_drag_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    event_type: &str,
    target: DomHandle,
    related: Option<DomHandle>,
    coordinates: InputEventCoordinates,
    transfer: v8::Local<'s, v8::Object>,
    modifiers: u8,
) -> Option<crate::native_bridge::element::NodePublicEventDispatchOutcome> {
    let (coordinates, related) = {
        let runtime = unsafe { &*runtime_ptr };
        let dom = runtime.dom_host();
        let document = dom.owner_document_handle(target)?;
        let transform = runtime.input_frame_transform(document, None)?;
        let client = transform.map_point(moli_layout::LayoutPoint::new(
            coordinates.screen_x as f32,
            coordinates.screen_y as f32,
        ));
        let related =
            related.and_then(|related| drag_related_target_in_document(runtime, document, related));
        (
            coordinates.with_client(f64::from(client.x), f64::from(client.y)),
            related,
        )
    };
    let context =
        crate::native_bridge::node_owner_document_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let related = related_target_value(scope, related);
    let event = construct_drag_event_with_related_target(
        scope,
        event_type,
        coordinates,
        transfer.into(),
        related,
        modifiers,
    )?;
    Some(dispatch_public_event(scope, runtime_ptr, target, event))
}

#[derive(Clone, Copy)]
enum DragFinishReason {
    Dropped,
    DropFailed,
    Canceled,
    Rejected,
}

/// Take the session before calling script so every exit path ends it once.
fn finish_drag_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    active: &mut Option<ActiveDragSession>,
    reason: DragFinishReason,
    coordinates: InputEventCoordinates,
    modifiers: u8,
) {
    let Some(session) = active.take() else {
        return;
    };
    if matches!(
        reason,
        DragFinishReason::Canceled | DragFinishReason::Rejected
    ) && let Some(target) = session.target
    {
        if !session.intercepted {
            dispatch_drag_source_event(scope, runtime_ptr, &session, coordinates, modifiers);
        }
        if let Some(data_transfer) = create_drag_data_transfer_view_for_target(
            scope,
            runtime_ptr,
            target,
            &session.data_store,
            DragDataStoreMode::Protected,
            "none",
        ) {
            let _ = dispatch_native_drag_event(
                scope,
                runtime_ptr,
                "dragleave",
                target,
                None,
                coordinates,
                data_transfer,
                modifiers,
            );
            crate::context_bootstrap::finish_drag_data_transfer_view(scope, data_transfer);
        }
    }
    if let Some(source) = session.source
        && let Some(source_transfer) = session.source_transfer.as_ref()
    {
        let data_transfer = v8::Local::new(scope, source_transfer);
        // The source keeps its identity and protected original metadata.
        // Only the final operation is published back to dragend listeners;
        // source data never becomes readable during the target's drop.
        let effect = if matches!(reason, DragFinishReason::Dropped) {
            session.drop_effect.as_str()
        } else {
            "none"
        };
        crate::context_bootstrap::native_set_drag_drop_effect(scope, data_transfer, effect);
        let _ = dispatch_native_drag_event(
            scope,
            runtime_ptr,
            "dragend",
            source,
            None,
            coordinates,
            data_transfer,
            modifiers,
        );
        crate::context_bootstrap::finish_drag_data_transfer_view(scope, data_transfer);
    }
    unsafe { &mut *runtime_ptr }.clear_mouse_presses();
}

fn author_drag_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transfer: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let allowed = crate::context_bootstrap::native_data_transfer_effect_allowed(scope, transfer);
    let operation = crate::context_bootstrap::native_data_transfer_drop_effect(scope, transfer);
    drop_effect_allowed_by_effect_allowed(Some(&allowed), &operation).then_some(operation)
}

fn accepted_drag_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    target: DomHandle,
    transfer: v8::Local<'s, v8::Object>,
    canceled: bool,
) -> Option<String> {
    if canceled {
        return author_drag_operation(scope, transfer);
    }
    let allowed = crate::context_bootstrap::native_data_transfer_effect_allowed(scope, transfer);
    (crate::native_bridge::element::accepts_drop_default_action(
        scope,
        runtime_ptr,
        target,
        transfer,
    ) && drop_effect_allowed_by_effect_allowed(Some(&allowed), "copy"))
    .then(|| "copy".to_owned())
}

/// One renderer update owns one target view. A transition delivers enter before
/// leave using that view; a later update delivers over using a new view.
fn update_drag_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    session: &mut ActiveDragSession,
    target: Option<DomHandle>,
    coordinates: InputEventCoordinates,
    modifiers: u8,
) {
    session.coordinates = coordinates;
    session.modifiers = modifiers;
    session.drop_allowed = false;
    session.drop_effect = "none".to_owned();
    let target_document = target.and_then(|target| {
        unsafe { &*runtime_ptr }
            .dom_host()
            .owner_document_handle(target)
    });
    if target.is_some() && (session.target != target || !session.only_drag_over_next) {
        dispatch_drag_source_event(scope, runtime_ptr, session, coordinates, modifiers);
    }
    let Some(view_target) = target.or(session.target) else {
        return;
    };
    // Blink shares the transition view between enter and leave, even across
    // Documents. Its wrapper belongs to the newly entered Window; each Event
    // itself belongs to its receiver's Window.
    let Some(transfer) = create_drag_data_transfer_view_for_target(
        scope,
        runtime_ptr,
        view_target,
        &session.data_store,
        DragDataStoreMode::Protected,
        "none",
    ) else {
        return;
    };
    let allowed = crate::context_bootstrap::native_data_transfer_effect_allowed(scope, transfer);
    crate::context_bootstrap::native_set_drag_drop_effect(
        scope,
        transfer,
        preferred_drop_effect_from_mask(drag_operations_mask_from_effect_allowed(&allowed)),
    );
    let mut operation = None;
    if session.target != target {
        if let Some(target) = target
            && let Some(dispatched) = dispatch_native_drag_event(
                scope,
                runtime_ptr,
                "dragenter",
                target,
                session.target,
                coordinates,
                transfer,
                modifiers,
            )
        {
            let canceled = !dispatched.allows_default();
            operation = accepted_drag_operation(scope, runtime_ptr, target, transfer, canceled);
        }
        if let Some(previous) = session.target {
            crate::context_bootstrap::native_set_drag_drop_effect(scope, transfer, "none");
            let _ = dispatch_native_drag_event(
                scope,
                runtime_ptr,
                "dragleave",
                previous,
                target,
                coordinates,
                transfer,
                modifiers,
            );
        }
        session.target = target;
        session.only_drag_over_next = target.is_some();
    } else if let Some(target) = target
        && let Some(dispatched) = dispatch_native_drag_event(
            scope,
            runtime_ptr,
            "dragover",
            target,
            None,
            coordinates,
            transfer,
            modifiers,
        )
    {
        let canceled = !dispatched.allows_default();
        operation = accepted_drag_operation(scope, runtime_ptr, target, transfer, canceled);
        session.only_drag_over_next = false;
    }
    crate::context_bootstrap::finish_drag_data_transfer_view(scope, transfer);
    if !target
        .zip(target_document)
        .is_some_and(|(target, document)| {
            let host = unsafe { &*runtime_ptr }.dom_host();
            host.is_connected(target) && host.owner_document_handle(target) == Some(document)
        })
    {
        session.target = None;
        session.only_drag_over_next = false;
        return;
    }
    if let Some(operation) = operation {
        session.drop_allowed = true;
        session.drop_effect = operation;
    }
}

fn drop_drag_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    session: &mut ActiveDragSession,
    coordinates: InputEventCoordinates,
    modifiers: u8,
) -> DragFinishReason {
    let Some(target) = session.target.filter(|_| session.drop_allowed) else {
        return DragFinishReason::Rejected;
    };
    let host = unsafe { &*runtime_ptr }.dom_host();
    let Some(document) = host
        .owner_document_handle(target)
        .filter(|_| host.is_connected(target))
    else {
        return DragFinishReason::Rejected;
    };
    let Some(transfer) = create_drag_data_transfer_view_for_target(
        scope,
        runtime_ptr,
        target,
        &session.data_store,
        DragDataStoreMode::ReadOnly,
        &session.drop_effect,
    ) else {
        return DragFinishReason::Rejected;
    };
    let Some(dispatched) = dispatch_native_drag_event(
        scope,
        runtime_ptr,
        "drop",
        target,
        None,
        coordinates,
        transfer,
        modifiers,
    ) else {
        crate::context_bootstrap::finish_drag_data_transfer_view(scope, transfer);
        return DragFinishReason::Rejected;
    };
    let default_allowed = dispatched.allows_default();
    let requested_effect =
        crate::context_bootstrap::native_data_transfer_drop_effect(scope, transfer);
    let allowed = crate::context_bootstrap::native_data_transfer_effect_allowed(scope, transfer);
    crate::context_bootstrap::finish_drag_data_transfer_view(scope, transfer);
    if !default_allowed {
        if drop_effect_allowed_by_effect_allowed(Some(&allowed), &requested_effect) {
            session.drop_effect = requested_effect;
            return DragFinishReason::Dropped;
        }
        session.drop_effect = "none".to_owned();
        return DragFinishReason::DropFailed;
    }
    let host = unsafe { &*runtime_ptr }.dom_host();
    if !host.is_connected(target) || host.owner_document_handle(target) != Some(document) {
        session.drop_effect = "none".to_owned();
        return DragFinishReason::DropFailed;
    }
    let mut completed = false;
    if let Some(default_transfer) = create_drag_data_transfer_view_for_target(
        scope,
        runtime_ptr,
        target,
        &session.data_store,
        DragDataStoreMode::ReadOnly,
        &session.drop_effect,
    ) {
        // The DOM drop view is already disabled before beforeinput/input run.
        // The existing editing code consumes a private view of the same store.
        completed = perform_drop_default_action(scope, runtime_ptr, target, default_transfer);
        crate::context_bootstrap::finish_drag_data_transfer_view(scope, default_transfer);
    }
    if completed {
        DragFinishReason::Dropped
    } else {
        session.drop_effect = "none".to_owned();
        DragFinishReason::DropFailed
    }
}

fn draggable_element(runtime: &PageScriptHost, start: DomHandle) -> Option<DomHandle> {
    let host = runtime.dom_host();
    let mut current = Some(start);
    while let Some(handle) = current {
        if host
            .element(handle)
            .is_some_and(|element| element.is_draggable())
        {
            return Some(handle);
        }
        current = host
            .parent_node(handle)
            .or_else(|| host.shadow_root_host(handle));
    }
    None
}

fn native_drag_source(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    gesture: PendingDragGesture,
) -> Option<(DomHandle, RendererDragData)> {
    let runtime = unsafe { &*runtime_ptr };
    let host = runtime.dom_host();
    let point = moli_layout::LayoutPoint::new(gesture.x as f32, gesture.y as f32);
    let root_point = gesture.root_to_frame.inverse()?.map_point(point);
    let hit = drag_start_frame_input_surface_hit_test(
        runtime,
        gesture.document,
        root_point,
        gesture.root_to_frame,
    )
    .ok()?
    .input?;
    if host.owner_document_handle(hit.handle) != Some(gesture.document) {
        return None;
    }
    // A mousedown listener can move or replace a child. Resolve the new hit
    // at the press point, but never reuse a removed and reinserted target
    // on the strength of another button's press.
    if hit.handle == gesture.press_target && runtime.mouse_press_target(0) != Some(hit.handle) {
        return None;
    }
    let candidate = draggable_source_at_point(runtime, gesture.document, point).ok()?;
    if candidate.is_none_or(|handle| !host.is_html_element_named(handle, "img"))
        && let Some(data) = super::native_drag_data::selection_drag_data_at_point(
            scope,
            runtime_ptr,
            hit.handle,
            gesture.x,
            gesture.y,
        )
    {
        return Some((hit.handle, data));
    }
    let source = candidate?;
    Some((
        source,
        super::native_drag_data::element_drag_data(runtime, source),
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectNavigation {
    First,
    Previous,
    Next,
    Last,
}

fn select_navigation_target(
    runtime: &PageScriptHost,
    select: DomHandle,
    highlighted: Option<DomHandle>,
    navigation: SelectNavigation,
    enabled: impl Fn(&DomHandle) -> bool,
) -> Option<DomHandle> {
    let host = runtime.dom_host();
    let options = host.select_option_elements(select);
    match navigation {
        SelectNavigation::First => return options.into_iter().find(enabled),
        SelectNavigation::Last => return options.into_iter().rev().find(enabled),
        SelectNavigation::Previous | SelectNavigation::Next => {}
    }
    let current = highlighted
        .or_else(|| {
            host.select_selected_option_elements(select)
                .first()
                .copied()
        })
        .and_then(|option| options.iter().position(|&candidate| candidate == option));
    if navigation == SelectNavigation::Next {
        options[current.map_or(0, |index| index + 1)..]
            .iter()
            .copied()
            .find(enabled)
    } else {
        options[..current.unwrap_or(options.len())]
            .iter()
            .rev()
            .copied()
            .find(enabled)
    }
}

fn focus_on_primary_press(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    if let Some(open) = runtime.dom_host().open_select_picker() {
        if target != open && runtime.dom_host().shadow_including_contains(open, target) {
            // An option press focuses it. Activation decides whether to close.
            perform_mouse_focus_default_action(scope, runtime_ptr, target);
            return;
        }
        runtime.hide_select_picker();
        if open == target {
            perform_mouse_focus_default_action(scope, runtime_ptr, target);
            return;
        }
    }

    // An option receives the initial focus directly in a custom picker.
    if runtime.can_open_select_picker(target) && runtime.uses_base_select_picker(target) {
        runtime.set_pointer_focus(true);
        PageScriptHost::show_select_picker(scope, runtime_ptr, target);
        return;
    }
    perform_mouse_focus_default_action(scope, runtime_ptr, target);
    if unsafe { &*runtime_ptr }.active_element_handle() == Some(target) {
        PageScriptHost::show_select_picker(scope, runtime_ptr, target);
    }
}

fn select_keydown(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    key: &str,
    modifiers: InputModifiers,
) -> bool {
    let runtime = unsafe { &mut *runtime_ptr };
    let open = runtime.dom_host().open_select_picker();
    let native_picker = open.filter(|&select| !runtime.uses_base_select_picker(select));
    let alt = modifiers.contains(InputModifiers::ALT);
    if let Some(select) = open
        && native_picker.is_none()
        && matches!(key, "escape" | "tab")
    {
        if key == "tab"
            && let Some(target) = select_picker_tab_target(
                runtime,
                select,
                runtime.active_element_handle(),
                modifiers.contains(InputModifiers::SHIFT),
            )
        {
            update_focus(scope, runtime_ptr, Some(target));
        } else {
            PageScriptHost::close_base_select_picker(scope, runtime_ptr, select);
        }
        return true;
    }
    // A button or link inside an option keeps its own activation keys. Arrow
    // navigation starts at the containing option, even when it isn't selected.
    let host = runtime.dom_host();
    let horizontal_arrow = matches!(key, "arrowleft" | "left" | "arrowright" | "right");
    let option_target = if open.is_some()
        && native_picker.is_none()
        && (horizontal_arrow || matches!(key, "arrowup" | "up" | "arrowdown" | "down"))
        && host.element(handle).is_some_and(|element| {
            element.is_html_element("button") || element.is_html_element("a")
        }) {
        host.focus_within_ancestors(Some(handle))
            .take_while(|&node| Some(node) != open)
            .find(|&node| host.is_html_element_named(node, "option"))
            .unwrap_or(handle)
    } else {
        handle
    };
    let select = if let Some(select) = native_picker {
        // Close before firing events so listeners observe the committed state.
        // Escape accepts the highlight without clicking or closing the dialog.
        if matches!(key, "escape" | "enter" | "tab") {
            let highlighted = runtime.dom_host().select_picker_highlight();
            runtime.hide_select_picker();
            if let Some(option) = highlighted {
                pick_select_option_from_keyboard(scope, runtime_ptr, select, option);
            }
            if key != "escape" {
                activate_handle_via_keyboard(scope, runtime_ptr, select, modifiers.bits());
            }
            return true;
        }
        if alt || is_space_key(key) || key == "f4" {
            return true;
        }
        select
    } else if let Some(select) = runtime.focusable_option_select(option_target) {
        if modifiers != InputModifiers::NONE
            || runtime.active_element_handle() != Some(handle)
            || !is_focusable(runtime, handle)
        {
            return false;
        }
        if is_space_key(key) || key == "enter" {
            // Multiple pickers toggle one option at a time, like listboxes.
            // Only a single-choice picker commits and closes on activation.
            if open == Some(select) && !host.has_attribute(select, "multiple") {
                // The input and change events run while the popup is still open.
                pick_select_option_from_keyboard(scope, runtime_ptr, select, handle);
                PageScriptHost::close_base_select_picker(scope, runtime_ptr, select);
            } else {
                activate_handle_via_keyboard(scope, runtime_ptr, handle, modifiers.bits());
            }
            return true;
        }
        select
    } else {
        let Some(element) = runtime.dom_host().element(handle) else {
            return false;
        };
        if !element.is_html_select()
            || runtime.active_element_handle() != Some(handle)
            || is_disabled_form_control(runtime, handle)
        {
            return false;
        }
        if is_space_key(key) || key == "f4" || (alt && matches!(key, "arrowdown" | "arrowup")) {
            return PageScriptHost::show_select_picker(scope, runtime_ptr, handle);
        }
        if key == "enter"
            && modifiers == InputModifiers::NONE
            && runtime.uses_base_select_picker(handle)
        {
            // Enter never submits the form from a customizable select.
            return cfg!(target_os = "macos")
                || PageScriptHost::show_select_picker(scope, runtime_ptr, handle);
        }
        // Script can refocus the select while the picker stays open. Only
        // an option can navigate the open picker with the arrow keys.
        if modifiers != InputModifiers::NONE || open == Some(handle) {
            return false;
        }
        handle
    };

    let option_focused = native_picker.is_none() && select != handle;
    let in_picker = option_focused && open == Some(select);
    let navigation = match key {
        "home" => SelectNavigation::First,
        "end" => SelectNavigation::Last,
        "arrowdown" | "down" => SelectNavigation::Next,
        "arrowup" | "up" => SelectNavigation::Previous,
        _ if horizontal_arrow && (in_picker || runtime.can_open_select_picker(select)) => {
            let style = StyleObservation::new(runtime).read(select);
            // The picker can have a different block direction from its button.
            // Left and Right only move option focus when the picker is vertical.
            let right_to_left = if in_picker {
                let Some(picker) = style
                    .pseudo_computed_values(&PseudoElement::Picker)
                    .filter(|style| style.writing_mode.is_vertical())
                else {
                    return false;
                };
                picker.writing_mode.is_vertical_rl()
            } else {
                style
                    .computed_values()
                    .is_some_and(|style| style.writing_mode.is_vertical_rl())
            };
            if matches!(key, "arrowleft" | "left") == right_to_left {
                SelectNavigation::Next
            } else {
                SelectNavigation::Previous
            }
        }
        _ if native_picker.is_some() && key.chars().count() == 1 => {
            if let Some(option) = runtime.select_type_ahead_target(select, key) {
                runtime.dom_host().highlight_select_picker_option(option);
            }
            return true;
        }
        _ => return false,
    };
    let highlighted = if option_focused {
        Some(option_target)
    } else {
        runtime.dom_host().select_picker_highlight()
    };
    // A closed custom picker keeps focus on the select. Its options must
    // still be visible to participate in keyboard navigation.
    let closed_custom = open.is_none() && runtime.uses_base_select_picker(select);
    let enabled = |&option: &DomHandle| {
        if option_focused {
            is_focusable(runtime, option)
        } else {
            !option_is_disabled(runtime, option)
                && (!closed_custom || focus_target_is_available(runtime, option))
        }
    };
    if let Some(option) =
        select_navigation_target(runtime, select, highlighted, navigation, enabled)
    {
        if option_focused {
            update_focus(scope, runtime_ptr, Some(option));
        } else if native_picker.is_some() {
            runtime.dom_host().highlight_select_picker_option(option);
        } else {
            pick_select_option_from_keyboard(scope, runtime_ptr, select, option);
        }
    }
    true
}

fn pick_select_option_from_keyboard(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    select: DomHandle,
    option: DomHandle,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    if !runtime.pick_select_option(scope, runtime_ptr, select, option) {
        return;
    }
    runtime.set_user_validity(select, true);
    if let Some(event) = construct_simple_event(scope, "input", true, false, true) {
        let _ = dispatch_public_event(scope, runtime_ptr, select, event);
    }
    if let Some(event) = construct_simple_event(scope, "change", true, false, false) {
        let _ = dispatch_public_event(scope, runtime_ptr, select, event);
    }
}

fn update_editing_selection_for_keyboard(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    key: &str,
    extend: bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let host = editing_host_for_input(runtime, handle)?;
    let document = runtime.dom_host().owner_document_handle(host)?;
    let current = runtime.document_selection_range(document)?;
    let next_focus = |runtime: &PageScriptHost| {
        crate::context_bootstrap::keyboard_editing_caret(
            runtime, document, host, current, key, extend,
        )
    };
    let focus = next_focus(runtime)?;
    let anchor = if !extend {
        focus
    } else if runtime.document_selection_is_backward(document) {
        current.end
    } else {
        current.start
    };
    if extend && current.start == current.end {
        let focused = runtime.focused_document_and_element();
        if !dispatch_selectstart(scope, runtime_ptr, anchor.container) {
            return Some(());
        }
        // The listener may replace the text, change selection or leave this editor.
        let runtime = unsafe { &*runtime_ptr };
        if runtime.document_selection_range(document) != Some(current)
            || runtime.focused_document_and_element() != focused
            || next_focus(runtime) != Some(focus)
        {
            return Some(());
        }
    }
    let backward = anchor != focus
        && crate::range_boundary::point_order_in_dom(
            unsafe { &*runtime_ptr }.dom_host(),
            anchor.container,
            anchor.offset,
            focus.container,
            focus.offset,
        )?
        .is_gt();
    let (start, end) = if backward {
        (focus, anchor)
    } else {
        (anchor, focus)
    };
    let context = node_owner_document_relevant_context(scope, runtime_ptr, host)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    crate::context_bootstrap::restore_editing_selection(
        scope,
        runtime_ptr,
        document,
        host,
        DocumentSelectionSnapshot { start, end },
        backward,
    );
    Some(())
}

enum MouseSelectionAction {
    Press { button: i32, shift: bool },
    Drag { origin: DomHandle },
}

fn update_editing_selection_for_mouse(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    hit: InputHit,
    root_point: LayoutPoint,
    action: MouseSelectionAction,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let document = dom.owner_document_handle(hit.handle)?;
    let host = contenteditable_editing_host(runtime, hit.handle)?;
    let focused = runtime.document_focused_area(document)?;
    let on_link =
        dom.element(focused)?.hyperlink_href().is_some() && dom.dom().contains(focused, hit.handle);
    // Focus handlers may have moved focus or removed the original target.
    if !dom.is_connected(hit.handle) || (focused != host && !on_link) {
        return None;
    }
    let extend = match action {
        MouseSelectionAction::Press { shift, .. } => shift && !on_link,
        MouseSelectionAction::Drag { origin } if host == origin && focused == host => true,
        MouseSelectionAction::Drag { .. } => return None,
    };
    let point = hit.root_to_frame.map_point(root_point);
    let position = observable_caret_position(runtime, document, point).ok()??;
    // The nearest text can be in another editor or a non-editable island.
    if contenteditable_editing_host(runtime, position.source) != Some(host) {
        return None;
    }
    let caret = match position.utf16_offset {
        Some(offset) => SelectionBoundarySnapshot {
            container: position.source,
            offset: u32::try_from(offset).ok()?,
        },
        None if position.source == hit.handle => {
            crate::context_bootstrap::empty_editing_caret(runtime, hit.handle)?
        }
        None => return None,
    };
    let order = |boundary: SelectionBoundarySnapshot| {
        crate::range_boundary::point_order_in_dom(
            dom,
            boundary.container,
            boundary.offset,
            caret.container,
            caret.offset,
        )
    };
    let current = runtime.document_selection_range(document);
    let was_backward = runtime.document_selection_is_backward(document);
    let mut selection = DocumentSelectionSnapshot {
        start: caret,
        end: caret,
    };
    let mut backward = false;
    if extend {
        let anchor = current
            .map(|range| if was_backward { range.end } else { range.start })
            .filter(|anchor| contenteditable_editing_host(runtime, anchor.container) == Some(host));
        if let Some(anchor) = anchor {
            backward = order(anchor)?.is_gt();
            if backward {
                selection.end = anchor;
            } else {
                selection.start = anchor;
            }
        } else if matches!(action, MouseSelectionAction::Drag { .. }) {
            // A listener removed the selection or moved it out of this editor.
            return None;
        }
    } else if let Some(range) = current
        && range.start != range.end
        && order(range.start)?.is_le()
        && order(range.end)?.is_ge()
    {
        // Preserve a press inside the selection for dragging or the context menu.
        return None;
    }
    if current != Some(selection) || backward != was_backward {
        let context = node_owner_document_relevant_context(scope, runtime_ptr, host)?;
        let scope = &mut v8::ContextScope::new(scope, context);
        crate::context_bootstrap::restore_editing_selection(
            scope,
            runtime_ptr,
            document,
            host,
            selection,
            backward,
        );
    }
    if matches!(action, MouseSelectionAction::Press { button: 0, .. }) && !on_link {
        unsafe { &mut *runtime_ptr }.set_mouse_selection_host(Some(host));
    }
    Some(())
}

fn tracks_mouse_hover_for_event(event_name: &str) -> bool {
    matches!(event_name, "mousedown" | "mouseup" | "mousemove")
}

fn pointer_event_name_for_mouse_event(
    event_name: &str,
    previous_buttons: i32,
    buttons: i32,
) -> Option<&'static str> {
    match event_name {
        "mousedown" if previous_buttons != 0 => Some("pointermove"),
        "mousedown" => Some("pointerdown"),
        "mouseup" if buttons != 0 => Some("pointermove"),
        "mouseup" => Some("pointerup"),
        "mousemove" => Some("pointermove"),
        _ => None,
    }
}

fn pointer_event_name_for_touch_event(event_name: &str) -> Option<&'static str> {
    match event_name {
        "touchstart" => Some("pointerdown"),
        "touchmove" => Some("pointermove"),
        "touchend" => Some("pointerup"),
        "touchcancel" => Some("pointercancel"),
        _ => None,
    }
}

fn can_suppress_compat_mouse_event(event_name: &str) -> bool {
    matches!(event_name, "mousedown" | "mouseup" | "mousemove")
}

const TOUCH_POINTER_ID: i32 = 2;
// Match the default Chromium touch slop in CSS pixels. A contact that leaves
// this radius cannot become a tap, even if it returns to its starting point.
const TOUCH_TAP_SLOP: f64 = 16.0;

struct TouchTapRelease {
    position: InputPosition,
    target: DomHandle,
    captured: bool,
}

pub(crate) enum MouseDispatchCompletion {
    FinishTurn,
    DeferToBatch,
    #[cfg(feature = "molio")]
    FinishViewportTurn,
}

pub(crate) struct MousePointerInput {
    pub(crate) properties: RendererPointerEventProperties,
    pub(crate) previous_position: Option<(f64, f64)>,
    pub(crate) samples: Vec<RendererViewportPointerSample>,
}

impl From<RendererPointerEventProperties> for MousePointerInput {
    fn from(properties: RendererPointerEventProperties) -> Self {
        Self {
            properties,
            previous_position: None,
            samples: Vec::new(),
        }
    }
}

impl MousePointerInput {
    fn move_samples(
        &self,
        event_name: &str,
        transform: LayoutTransform2D,
        single: Option<(InputEventCoordinates, std::time::Instant)>,
    ) -> impl Iterator<Item = (InputEventCoordinates, std::time::Instant)> + '_ {
        let mut previous = self.previous_position;
        let samples = if event_name == "mousemove" {
            self.samples.as_slice()
        } else {
            &[]
        };
        samples
            .iter()
            .map(move |sample| {
                let (x, y) = sample.position;
                let (px, py) = previous.replace((x, y)).unwrap_or((x, y));
                let point = InputPosition::headless(x, y)
                    .coordinates(Some(transform))
                    .with_movement((x - px, y - py));
                (point, sample.sampled_at)
            })
            .chain(single.filter(|_| samples.is_empty()))
    }

    fn movement(&self, screen_delta: (f64, f64)) -> (f64, f64) {
        let Some(last) = self.samples.last() else {
            return screen_delta;
        };
        let start = self.previous_position.unwrap_or(self.samples[0].position);
        (last.position.0 - start.0, last.position.1 - start.1)
    }
}

pub(crate) struct WheelDispatchOptions {
    /// Overrides the default action for this sample without changing which
    /// scroll box the wheel controller will latch for subsequent events.
    pub(crate) scroll_target: Option<WheelScrollTarget>,
    pub(crate) button: i32,
    /// An omitted value retains the currently pressed buttons.
    pub(crate) buttons: Option<i32>,
    pub(crate) click_count: i32,
    pub(crate) pointer: RendererPointerEventProperties,
    pub(crate) intercept_drags: bool,
    pub(crate) completion: MouseDispatchCompletion,
}

struct WheelDispatch {
    hit: InputSurfaceHit,
    prepared: crate::wheel_input::PreparedWheel,
    override_target: Option<WheelScrollTarget>,
}

impl Default for WheelDispatchOptions {
    fn default() -> Self {
        Self {
            scroll_target: None,
            button: -1,
            buttons: None,
            click_count: 0,
            pointer: RendererPointerEventProperties::default(),
            intercept_drags: false,
            completion: MouseDispatchCompletion::FinishTurn,
        }
    }
}

#[derive(Clone, Copy)]
struct PreparedMouseInputDispatch {
    button: i32,
    buttons: i32,
    pointer_event_name: Option<&'static str>,
}

fn dispatch_double_click(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    coordinates: InputEventCoordinates,
    count: i32,
    button: i32,
    buttons: i32,
    modifiers: u8,
) {
    if let Some(event) = construct_mouse_event_with_detail_for_target(
        scope,
        runtime_ptr,
        target,
        "dblclick",
        coordinates,
        count,
        button,
        buttons,
        modifiers,
    ) {
        let _ = dispatch_public_event(scope, runtime_ptr, target, event);
    }
}

fn touch_pointer_id(touch_id: i32) -> i32 {
    TOUCH_POINTER_ID.saturating_add(touch_id.max(0))
}

fn button_for_touch_pointer_event(event_name: &str) -> i32 {
    match event_name {
        "touchstart" | "touchend" => 0,
        _ => -1,
    }
}

fn buttons_for_touch_pointer_event(event_name: &str) -> i32 {
    match event_name {
        "touchend" | "touchcancel" => 0,
        _ => 1,
    }
}

fn touch_tap_is_live(runtime: &crate::native_bridge::PageScriptHost, tap: PendingTouchTap) -> bool {
    runtime.dom_host().is_connected(tap.target) && touch_tap_document_is_live(runtime, tap)
}

fn touch_tap_document_is_live(runtime: &PageScriptHost, tap: PendingTouchTap) -> bool {
    runtime.dom_host().owner_document_handle(tap.target) == Some(tap.document)
        // Compatibility mouse events hit-test again after pointerup. A tap
        // that dismissed a modal must not activate the page it uncovered.
        && runtime.dom_host().active_modal_dialog_for_document(tap.document) == tap.modal_dialog
        && runtime
            .document_execution_context_for_node(tap.target)
            .is_some()
}

fn touch_pointer_properties(
    event_name: &str,
    pointer_id: i32,
    is_primary: bool,
) -> RendererPointerEventProperties {
    RendererPointerEventProperties {
        pointer_id,
        pointer_type: "touch".to_owned(),
        is_primary,
        pressure: match event_name {
            "touchend" | "touchcancel" => 0.0,
            _ => 0.5,
        },
        ..RendererPointerEventProperties::default()
    }
}

fn dispatch_native_pointer_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    target: DomHandle,
    event_name: &str,
    event: v8::Local<'s, v8::Object>,
    pointer: &RendererPointerEventProperties,
) -> NodePublicEventDispatchOutcome {
    // The native event recipient determines the pointer's active document. Authored
    // dispatchEvent() and compatibility mouse events must not change this identity.
    let pointer_id = pointer.pointer_id;
    let runtime = unsafe { &mut *runtime_ptr };
    runtime.record_pointer_input_target(pointer_id, target);
    // Initial pointerover/enter precede implicit capture. A pointerdown listener
    // can inspect, release or transfer the pending capture immediately.
    if event_name == "pointerdown" && pointer.pointer_type == "touch" {
        runtime.set_pending_pointer_capture_target(pointer_id, target);
    }
    light_dismiss_popovers_for_pointer_event(scope, runtime_ptr, event_name, target, pointer_id);
    light_dismiss_dialogs_for_pointer_event(scope, runtime_ptr, event_name, target, event);
    dispatch_public_event(scope, runtime_ptr, target, event)
}

fn inherit_pointer_input_timestamp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    trigger: &mut Option<v8::Local<'s, v8::Object>>,
) {
    if let Some(source) = *trigger {
        moli_webapi::events::state::inherit_event_time_stamp(scope, event, source);
    } else {
        *trigger = Some(event);
    }
}

fn dispatch_pointer_capture_events<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    pointer_id: i32,
    events: &[PointerCaptureDispatchEvent],
    coordinates: InputEventCoordinates,
    button: i32,
    buttons: i32,
    pointer: &RendererPointerEventProperties,
    modifiers: u8,
    trigger: &mut Option<v8::Local<'s, v8::Object>>,
) {
    for capture_event in events {
        if capture_event.pending.is_some_and(|capture| {
            !unsafe { &*runtime_ptr }.pointer_capture_target_is_current(capture)
        }) {
            continue;
        }
        if let Some(event) = construct_pointer_event_with_related_target_for_target(
            scope,
            runtime_ptr,
            capture_event.target,
            capture_event.event_name,
            coordinates,
            button,
            buttons,
            pointer,
            None,
            modifiers,
        ) {
            inherit_pointer_input_timestamp(scope, event, trigger);
            let _ = dispatch_native_pointer_event(
                scope,
                runtime_ptr,
                capture_event.target,
                capture_event.event_name,
                event,
                pointer,
            );
        }
        if let Some(capture) = capture_event.pending {
            let lost_target =
                unsafe { &mut *runtime_ptr }.finish_pointer_capture_transition(pointer_id, capture);
            if let Some(lost_target) = lost_target
                && let Some(event) = construct_pointer_event_with_related_target_for_target(
                    scope,
                    runtime_ptr,
                    lost_target,
                    "lostpointercapture",
                    coordinates,
                    button,
                    buttons,
                    pointer,
                    None,
                    modifiers,
                )
            {
                inherit_pointer_input_timestamp(scope, event, trigger);
                let _ = dispatch_native_pointer_event(
                    scope,
                    runtime_ptr,
                    lost_target,
                    "lostpointercapture",
                    event,
                    pointer,
                );
            }
        }
    }
}

/// Capture can move the input to a different document. Keep the last frame
/// projection when a listener has invalidated the current publication.
fn pointer_hit(
    runtime: &PageScriptHost,
    id: i32,
    handle: DomHandle,
    hit: Option<InputHit>,
) -> InputHit {
    let document = runtime.dom_host().owner_document_handle(handle);
    let same_document =
        |hit: &InputHit| runtime.dom_host().owner_document_handle(hit.handle) == document;
    let root_to_frame = hit
        .filter(same_document)
        .or_else(|| runtime.pointer_origin(id).hit().filter(same_document))
        .map(|hit| hit.root_to_frame)
        .or_else(|| document.and_then(|doc| runtime.input_frame_transform(doc, None)))
        .unwrap_or(LayoutTransform2D::IDENTITY);
    InputHit {
        handle,
        root_to_frame,
    }
}

#[derive(Clone, Copy)]
struct HoveringPointerInput<'a> {
    position: InputPosition,
    button: i32,
    buttons: i32,
    pointer: &'a RendererPointerEventProperties,
    modifiers: u8,
}

struct PointerMoveRetarget {
    capture_events: Vec<PointerCaptureDispatchEvent>,
    retired_frame: bool,
}

impl HoveringPointerInput<'_> {
    /// A raw update precedes the regular move. Its listeners can redirect that
    /// move by changing capture or by detaching the current target or frame.
    fn dispatch_raw_update<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        runtime_ptr: *mut PageScriptHost,
        target: DomHandle,
        coordinates: InputEventCoordinates,
        samples: impl Iterator<Item = (InputEventCoordinates, std::time::Instant)>,
        trigger: &mut Option<v8::Local<'s, v8::Object>>,
    ) -> Option<PointerMoveRetarget> {
        let runtime = unsafe { &*runtime_ptr };
        if !runtime.dom_host().is_connected(target)
            || !runtime.has_listener_on_event_path(runtime_ptr, target, "pointerrawupdate", true)
        {
            return None;
        }
        let document = InputDocument::for_target(runtime, target)?;
        let pointer_id = self.pointer.pointer_id;
        // Removal during the initial boundary events belongs to the next sample.
        let origin = runtime.pointer_origin(pointer_id);
        let event = construct_sampled_pointer_event_for_target(
            scope,
            runtime_ptr,
            target,
            "pointerrawupdate",
            coordinates,
            self.button,
            self.buttons,
            self.pointer,
            None,
            self.modifiers,
            samples,
        )?;
        inherit_pointer_input_timestamp(scope, event, trigger);
        let _ = dispatch_native_pointer_event(
            scope,
            runtime_ptr,
            target,
            "pointerrawupdate",
            event,
            self.pointer,
        );
        let runtime = unsafe { &mut *runtime_ptr };
        let capture_events = runtime.process_pending_pointer_capture(pointer_id);
        let retired_frame = document.owner.dispatch_scope().child_window().is_some()
            && !document.is_current(runtime);
        (retired_frame
            || !capture_events.is_empty()
            || runtime.pointer_origin(pointer_id) != origin)
            .then_some(PointerMoveRetarget {
                capture_events,
                retired_frame,
            })
    }

    /// Enter the capturing element before `gotpointercapture`; deliver
    /// `lostpointercapture` before returning to hit testing on release.
    fn dispatch_capture_events<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        runtime_ptr: *mut crate::native_bridge::PageScriptHost,
        events: &[PointerCaptureDispatchEvent],
        hover_surface: Option<InputSurfaceHit>,
        trigger: &mut Option<v8::Local<'s, v8::Object>>,
    ) {
        let hit = hover_surface.and_then(|surface| surface.input);
        for event in events {
            let target = pointer_hit(
                unsafe { &*runtime_ptr },
                self.pointer.pointer_id,
                event.target,
                hit,
            );
            if event.pending.is_some_and(|capture| {
                unsafe { &*runtime_ptr }.pointer_capture_target_is_current(capture)
            }) {
                if hover_surface.is_some() {
                    unsafe { &mut *runtime_ptr }.set_hovered_element_for_input(Some(event.target));
                }
                self.update_boundary(scope, runtime_ptr, Some(target));
            }
            dispatch_pointer_capture_events(
                scope,
                runtime_ptr,
                self.pointer.pointer_id,
                std::slice::from_ref(event),
                self.position.coordinates(Some(target.root_to_frame)),
                self.button,
                self.buttons,
                self.pointer,
                self.modifiers,
                trigger,
            );
        }
        // Touch resolves its destination after capture listeners run, without
        // changing the hover state of the mouse.
        let Some(surface_hit) = hover_surface else {
            return;
        };
        let capture =
            unsafe { &*runtime_ptr }.active_pointer_capture_target(self.pointer.pointer_id);
        let runtime = unsafe { &*runtime_ptr };
        let current = capture
            .map(|handle| pointer_hit(runtime, self.pointer.pointer_id, handle, hit))
            .or_else(|| hit.filter(|hit| runtime.dom_host().is_connected(hit.handle)))
            .or_else(|| hit.and_then(|_| runtime.pointer_origin(self.pointer.pointer_id).hit()));
        let style_handle = if current == hit && capture.is_none() {
            surface_hit.hover_source()
        } else {
            current.map(|hit| hit.handle)
        };
        unsafe { &mut *runtime_ptr }.set_hovered_element_for_input(style_handle);
        self.update_boundary(scope, runtime_ptr, current);
    }
}

#[cfg(feature = "molio")]
fn dispatch_cancel_mouseup(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    owner: WindowDocumentTaskTarget,
    position: InputPosition,
    sampled: Option<&PublishedFrameGeometry>,
    (button, buttons): (i32, i32),
    modifiers: u8,
) {
    let runtime = unsafe { &*runtime_ptr };
    // Pointer listeners may retire an iframe before the compatibility event.
    let Some(document) = runtime.input_document_for_owner(owner) else {
        return;
    };
    let coordinates = position.coordinates(runtime.input_frame_transform(document, sampled));
    let Some(event) = construct_mouse_event_with_detail_for_target(
        scope,
        runtime_ptr,
        document,
        "mouseup",
        coordinates,
        0,
        button,
        buttons,
        modifiers,
    ) else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    match owner.dispatch_scope() {
        OwnerDispatchScope::Top => {
            let _ = runtime.dispatch_public_event_best_effort(
                scope,
                runtime_ptr,
                EventTargetHandle::Window,
                event,
                "pointer cancel mouseup",
            );
        }
        OwnerDispatchScope::Child(frame) => {
            runtime.dispatch_child_window_event(scope, frame, "mouseup", event);
        }
        OwnerDispatchScope::LightweightPopup(popup) => {
            let _ = runtime.dispatch_lightweight_popup_window_event(scope, popup, "mouseup", event);
        }
    }
}

fn release_pointer_capture_after_pointer_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    pointer_id: i32,
    coordinates: InputEventCoordinates,
    button: i32,
    buttons: i32,
    pointer: &RendererPointerEventProperties,
    modifiers: u8,
    trigger: &mut Option<v8::Local<'s, v8::Object>>,
) {
    let release_capture_events = {
        let runtime = unsafe { &mut *runtime_ptr };
        runtime.release_pending_pointer_capture_target(pointer_id);
        runtime.process_pending_pointer_capture(pointer_id)
    };
    dispatch_pointer_capture_events(
        scope,
        runtime_ptr,
        pointer_id,
        &release_capture_events,
        coordinates,
        button,
        buttons,
        pointer,
        modifiers,
        trigger,
    );
}

fn prepare_touch_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    identifier: i32,
    point: ActiveTouchPoint,
    event_target: DomHandle,
    sampled: Option<&PublishedFrameGeometry>,
) -> Option<TouchEventPoint<'s>> {
    let runtime = unsafe { &mut *runtime_ptr };
    let handle = point.target;
    let coordinates =
        InputPosition::headless(point.x, point.y).for_target(runtime, handle, sampled);
    let dom = runtime.dom_host();
    let (scroll_x, scroll_y) = dom
        .owner_document_handle(handle)
        .and_then(|document| dom.dom().document_element_handle_for_document(document))
        .map_or((0.0, 0.0), |root| runtime.scroll_position(root));
    // A different contact may have lost its shadow ancestors since touchstart.
    // The touch's coordinates and targetTouches membership still use the original.
    let visible = if handle != event_target
        && point.outer_target != handle
        && !dom.is_connected_to_document(handle)
    {
        point.outer_target
    } else {
        handle
    };
    let target = runtime
        .native_bridge_mut()
        .wrap_handle(scope, runtime_ptr, visible)?;
    Some(TouchEventPoint {
        identifier,
        coordinates,
        page: (
            coordinates.client_x + scroll_x,
            coordinates.client_y + scroll_y,
        ),
        target,
        is_target_touch: handle == event_target,
    })
}

#[cfg(feature = "molio")]
impl ScriptVm {
    pub(crate) fn viewport_selected_text(&mut self) -> Result<Option<String>> {
        self.with_default_context_scope(|scope, host| {
            Ok(viewport_edit::selected_viewport_text(scope, host))
        })
    }

    pub(crate) fn dispatch_viewport_clipboard(
        &mut self,
        editing: &mut ViewportEditing,
        action: Option<crate::runtime::RendererViewportClipboardAction>,
        source: crate::runtime::RendererViewportClipboardSource,
        sequence: Option<u64>,
    ) -> Result<crate::runtime::RendererViewportClipboardResult> {
        let result = self.with_native_callback_scope(|scope, host| {
            let document =
                sequence.and_then(|_| viewport_edit::clipboard_document(unsafe { &*host }));
            let outcome = action
                .and_then(|action| editing.clipboard_action(scope, host, source, action))
                .unwrap_or(crate::runtime::RendererViewportClipboardResult::Canceled);
            Ok((outcome, document))
        });
        let (outcome, document) = self.finish_input_event_dispatch_turn(result)?;
        // The next queued edit depends on the live editor even when this edit was canceled.
        if let (Some(sequence), Some(document)) = (sequence, document) {
            self.with_default_context_scope(|scope, host| {
                editing.complete_clipboard_edit(scope, host, document, sequence);
                Ok(())
            })?;
        }
        Ok(outcome)
    }

    pub(crate) fn viewport_editor_snapshot(
        &mut self,
        editing: &ViewportEditing,
    ) -> Option<crate::runtime::RendererViewportEditor> {
        self.with_current_main_world_scope(|scope, host| {
            unsafe { &*host }.ensure_observable_layout()?;
            Ok(editing.snapshot(scope, host))
        })
        .ok()
        .flatten()
        .flatten()
    }

    pub(crate) fn apply_viewport_editor_input(
        &mut self,
        editing: &mut ViewportEditing,
        edit: crate::runtime::RendererViewportEdit,
    ) -> Result<bool> {
        let result = if matches!(
            edit.action,
            RendererViewportEditAction::Cut { .. } | RendererViewportEditAction::Paste { .. }
        ) {
            self.with_native_callback_scope(|scope, host| Ok(editing.apply(scope, host, edit)))
        } else {
            self.with_default_context_scope(|scope, host| Ok(editing.apply(scope, host, edit)))
        };
        self.finish_input_command_checkpoint(result)
    }
}

impl ScriptVm {
    /// Completes one JS-capable input protocol command.
    ///
    /// Entering a V8 realm only authorizes the command body; it is not a task
    /// boundary. Input commands therefore submit their Page-agent checkpoint
    /// explicitly after all synchronous dispatch/default-action state has been
    /// settled. If the body failed after partially entering author code, the
    /// checkpoint still runs, while the original body error remains primary.
    fn finish_input_command_checkpoint<T>(&mut self, result: Result<T>) -> Result<T> {
        let checkpoint = self.perform_owner_lane_task_microtask_checkpoints();
        match result {
            Ok(value) => {
                checkpoint?;
                Ok(value)
            }
            Err(error) => {
                if let Err(checkpoint_error) = checkpoint {
                    tracing::warn!(
                        %checkpoint_error,
                        "input command body and command-end checkpoint both failed"
                    );
                }
                Err(error)
            }
        }
    }

    fn finish_input_event_dispatch_turn<T>(&mut self, result: Result<T>) -> Result<T> {
        let result = self.finish_input_command_checkpoint(result);
        if result.is_ok() {
            self.sync_child_browsing_context_records();
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn dispatch_mouse_event_at_point(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        button: i32,
        buttons: Option<i32>,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<RendererInputDispatchOutcome> {
        self.dispatch_mouse_event_at_point_with_pointer(
            x,
            y,
            event_name,
            button,
            buttons,
            0,
            delta_x,
            delta_y,
            RendererPointerEventProperties::default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn dispatch_mouse_event_at_point_with_pointer(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        button: i32,
        buttons: Option<i32>,
        click_count: i32,
        delta_x: f64,
        delta_y: f64,
        pointer: RendererPointerEventProperties,
    ) -> Result<RendererInputDispatchOutcome> {
        self.dispatch_mouse_event_at_point_with_pointer_and_modifiers(
            x,
            y,
            event_name,
            button,
            buttons,
            click_count,
            delta_x,
            delta_y,
            pointer,
            0,
            false,
        )
    }

    #[cfg(test)]
    pub(crate) fn dispatch_mouse_event_at_point_with_pointer_and_modifiers(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        button: i32,
        buttons: Option<i32>,
        click_count: i32,
        delta_x: f64,
        delta_y: f64,
        pointer: RendererPointerEventProperties,
        modifiers: u8,
        intercept_drags: bool,
    ) -> Result<RendererInputDispatchOutcome> {
        self.dispatch_mouse_input(
            x,
            y,
            event_name,
            button,
            buttons,
            click_count,
            delta_x,
            delta_y,
            pointer,
            modifiers,
            intercept_drags,
            MouseDispatchCompletion::FinishTurn,
        )
    }

    pub(crate) fn dispatch_mouse_input(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        button: i32,
        buttons: Option<i32>,
        click_count: i32,
        delta_x: f64,
        delta_y: f64,
        pointer: impl Into<MousePointerInput>,
        modifiers: u8,
        intercept_drags: bool,
        completion: MouseDispatchCompletion,
    ) -> Result<RendererInputDispatchOutcome> {
        let pointer = pointer.into();
        if event_name == "wheel" {
            return self.dispatch_direct_wheel(
                (x, y),
                (delta_x, delta_y),
                modifiers,
                WheelDispatchOptions {
                    scroll_target: None,
                    button,
                    buttons,
                    click_count,
                    pointer: pointer.properties,
                    intercept_drags,
                    completion,
                },
            );
        }
        self.dispatch_mouse_input_to_target(
            x,
            y,
            event_name,
            button,
            buttons,
            click_count,
            delta_x,
            delta_y,
            pointer,
            modifiers,
            intercept_drags,
            completion,
            None,
        )
    }

    fn dispatch_mouse_input_to_target(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        button: i32,
        buttons: Option<i32>,
        click_count: i32,
        delta_x: f64,
        delta_y: f64,
        pointer: MousePointerInput,
        modifiers: u8,
        intercept_drags: bool,
        completion: MouseDispatchCompletion,
        wheel: Option<WheelDispatch>,
    ) -> Result<RendererInputDispatchOutcome> {
        let (surface_hit, prepared_wheel, override_target) = if let Some(wheel) = wheel {
            (wheel.hit, Some(wheel.prepared), wheel.override_target)
        } else {
            let capture_main_frame = match completion {
                #[cfg(feature = "molio")]
                MouseDispatchCompletion::FinishViewportTurn => false,
                MouseDispatchCompletion::FinishTurn | MouseDispatchCompletion::DeferToBatch => true,
            };
            (
                self.pointer_mouse_input_surface_hit(
                    x,
                    y,
                    event_name,
                    button,
                    buttons,
                    pointer.properties.pointer_id,
                    capture_main_frame,
                )?,
                None,
                None,
            )
        };
        let wheel_cancelable = prepared_wheel.as_ref().is_none_or(|wheel| wheel.cancelable);
        let wheel_scroll_target = override_target.as_ref().or_else(|| {
            prepared_wheel
                .as_ref()
                .and_then(|wheel| wheel.scroll_target.as_ref())
        });
        let prepared = self.prepare_mouse_input_dispatch(
            event_name,
            button,
            buttons,
            pointer.properties.pointer_id,
        );
        let released_all = event_name == "mouseup" && prepared.buttons == 0;
        let idle_move = event_name == "mousemove" && prepared.buttons == 0;
        if released_all || idle_move {
            let mut host = self._context_host.borrow_mut();
            host.release_pointer_buttons(pointer.properties.pointer_id);
            #[cfg(feature = "molio")]
            let _ = host.take_compat_mouse_press_owners();
        }
        #[cfg(feature = "molio")]
        if event_name == "mouseup" && !released_all {
            self._context_host
                .borrow_mut()
                .set_compat_mouse_press_owner(prepared.button, None);
        }
        if idle_move {
            self.suppress_compat_mouse_events = false;
        }
        let _current_input_event = CurrentInputEventScope::enter(
            Rc::clone(&self._context_host),
            CurrentInputEvent::mouse(event_name, prepared.button, modifiers),
        );
        let released_button = (event_name == "mouseup").then_some(prepared.button);
        let result = self.dispatch_mouse_event_at_point_with_pointer_and_modifiers_body(
            x,
            y,
            event_name,
            prepared,
            surface_hit,
            click_count,
            delta_x,
            delta_y,
            pointer,
            modifiers,
            intercept_drags,
            wheel_cancelable,
            wheel_scroll_target,
        );
        if let Some(button) = released_button {
            if button == 0 || released_all {
                self.primary_mouse_gesture = None;
            }
            self._context_host
                .borrow_mut()
                .clear_mouse_button_press(button);
        }
        if released_all {
            self.suppress_compat_mouse_events = false;
        }
        // Capture the actual ACK before a checkpoint error can replace the
        // command result. Keep the input scope through the entire checkpoint.
        let wheel_outcome = result.as_ref().ok().and_then(|outcome| outcome.wheel);
        let result = match completion {
            MouseDispatchCompletion::FinishTurn => self.finish_input_event_dispatch_turn(result),
            MouseDispatchCompletion::DeferToBatch => result,
            #[cfg(feature = "molio")]
            MouseDispatchCompletion::FinishViewportTurn => {
                self.finish_input_event_dispatch_turn(result)
            }
        };
        if let Some(prepared) = prepared_wheel {
            let document = self.wheel_document_owner();
            self.wheel_input
                .borrow_mut()
                .acknowledge(prepared, wheel_outcome, document);
        }
        result
    }

    #[cfg(feature = "molio")]
    pub(crate) fn cancel_viewport_mouse(
        &mut self,
        (x, y): (f64, f64),
        modifiers: u8,
    ) -> Result<()> {
        let pressed_buttons = std::mem::take(&mut self.pressed_mouse_buttons);
        self._context_host
            .borrow_mut()
            .set_pointer_active_element_for_input(None);
        let pointer = RendererPointerEventProperties::default();
        let pointer_id = pointer.pointer_id;
        self.mouse_frame_captures.remove(&pointer_id);
        self.primary_mouse_gesture = None;
        self.active_scrollbar_drag = None;

        let _current_input_event = CurrentInputEventScope::enter(
            Rc::clone(&self._context_host),
            CurrentInputEvent::mouse("pointercancel", -1, modifiers),
        );
        let active_drag: *mut Option<ActiveDragSession> = &mut self.active_drag_session;
        let result = self.with_default_context_scope(|scope, runtime_ptr| {
            let runtime = move || unsafe { &*runtime_ptr };
            let sampled = runtime().published_frame_geometry();
            let presses = unsafe { &mut *runtime_ptr }.take_compat_mouse_press_owners();
            // Native dragging has already canceled the DOM pointer stream.
            let active_drag = unsafe { &mut *active_drag };
            if let Some(session) = active_drag.as_ref() {
                finish_drag_session(
                    scope,
                    runtime_ptr,
                    active_drag,
                    DragFinishReason::Canceled,
                    session.coordinates,
                    session.modifiers,
                );
            }

            if runtime().pointer_buttons_active(pointer_id) {
                let position = InputPosition::headless(x, y);
                let released_button = single_changed_mouse_button(pressed_buttons).unwrap_or(0);
                let coordinates_for = |target: Option<DomHandle>| {
                    target.map_or_else(
                        || position.coordinates(None),
                        |target| position.for_target(runtime(), target, sampled.as_deref()),
                    )
                };
                let last_target = || {
                    runtime()
                        .pointer_origin(pointer_id)
                        .target()
                        .or_else(|| runtime().mouse_origin().target())
                        .or_else(|| runtime().mouse_press_target(released_button))
                        .filter(|target| runtime().dom_host().is_connected(*target))
                };
                let hover_input = HoveringPointerInput {
                    position,
                    button: -1,
                    buttons: 0,
                    pointer: &pointer,
                    modifiers,
                };
                let surface = last_target().map_or_else(InputSurfaceHit::default, |target| {
                    let transform =
                        runtime()
                            .dom_host()
                            .owner_document_handle(target)
                            .and_then(|document| {
                                runtime().input_frame_transform(document, sampled.as_deref())
                            });
                    InputSurfaceHit::target(
                        target,
                        transform.unwrap_or(LayoutTransform2D::IDENTITY),
                    )
                });
                let events = {
                    let runtime = unsafe { &mut *runtime_ptr };
                    runtime.release_pointer_buttons(pointer_id);
                    runtime.process_pending_pointer_capture(pointer_id)
                };
                let mut trigger = None;
                hover_input.dispatch_capture_events(
                    scope,
                    runtime_ptr,
                    &events,
                    Some(surface),
                    &mut trigger,
                );
                let target = runtime()
                    .active_pointer_capture_target(pointer_id)
                    .or_else(last_target);
                let coordinates = coordinates_for(target);
                if let Some(target) = target
                    && let Some(event) = construct_pointer_event_with_related_target_for_target(
                        scope,
                        runtime_ptr,
                        target,
                        "pointercancel",
                        coordinates,
                        -1,
                        0,
                        &pointer,
                        None,
                        modifiers,
                    )
                {
                    inherit_pointer_input_timestamp(scope, event, &mut trigger);
                    let _ = dispatch_public_event(scope, runtime_ptr, target, event);
                }
                // End every observed compatibility press at its owning Window.
                let mut buttons = presses
                    .iter()
                    .enumerate()
                    .filter(|(_, owner)| owner.is_some())
                    .fold(0, |buttons, (button, _)| {
                        buttons | mouse_button_mask(button as i32)
                    });
                for (button, owner) in presses.into_iter().enumerate() {
                    if let Some(owner) = owner {
                        let button = button as i32;
                        buttons &= !mouse_button_mask(button);
                        dispatch_cancel_mouseup(
                            scope,
                            runtime_ptr,
                            owner,
                            position,
                            sampled.as_deref(),
                            (button, buttons),
                            modifiers,
                        );
                    }
                }
                release_pointer_capture_after_pointer_end(
                    scope,
                    runtime_ptr,
                    pointer_id,
                    coordinates,
                    -1,
                    0,
                    &pointer,
                    modifiers,
                    &mut trigger,
                );
                hover_input.update_boundary(scope, runtime_ptr, None);
                unsafe { &mut *runtime_ptr }.set_hovered_element_for_input(None);
                unsafe { &mut *runtime_ptr }.clear_mouse_input_state();
            } else {
                unsafe { &mut *runtime_ptr }.clear_mouse_presses();
            }
            Ok(())
        });
        self.suppress_compat_mouse_events = false;
        self.finish_input_event_dispatch_turn(result)
    }

    pub(crate) fn begin_batched_mouse_event_dispatch(&mut self) {
        self._context_host
            .borrow_mut()
            .begin_scroll_observable_effect_batch();
    }

    pub(crate) fn finish_batched_mouse_event_dispatch(
        &mut self,
        dispatch_result: Result<()>,
        commit_effects: bool,
    ) -> Result<()> {
        let effects = self
            ._context_host
            .borrow_mut()
            .finish_scroll_observable_effect_batch();
        let effects_result = match effects.filter(|_| commit_effects) {
            Some(effects) => self.with_default_context_scope(|scope, runtime_ptr| {
                crate::native_bridge::element::apply_scroll_observable_effects(
                    scope,
                    runtime_ptr,
                    effects,
                );
                Ok(())
            }),
            None => Ok(()),
        };
        let result = match (dispatch_result, effects_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(dispatch_error), Ok(())) => Err(dispatch_error),
            (Ok(()), Err(effects_error)) => Err(effects_error),
            (Err(dispatch_error), Err(effects_error)) => Err(anyhow::anyhow!(
                "batched input dispatch failed ({dispatch_error:#}) and its derived scroll effects also failed ({effects_error:#})"
            )),
        };
        self.finish_input_event_dispatch_turn(result)
    }

    pub(crate) fn mouse_input_surface_hit(
        &self,
        x: f64,
        y: f64,
        event_name: &str,
    ) -> Result<crate::native_bridge::element::InputSurfaceHit> {
        Ok(input_surface_hit_test(
            &self._context_host.borrow(),
            self.document_runtime.document_handle(),
            moli_layout::LayoutPoint::new(x as f32, y as f32),
            InputHitTestPolicy::INTERACTIVE,
            match event_name {
                "wheel" => InputHitTestMode::Wheel,
                "mousedown" | "mouseup" | "mousemove" => InputHitTestMode::Mouse,
                _ => InputHitTestMode::Dom,
            },
        )?)
    }

    fn prepare_mouse_input_dispatch(
        &mut self,
        event_name: &str,
        button: i32,
        buttons: Option<i32>,
        pointer_id: i32,
    ) -> PreparedMouseInputDispatch {
        let previous_pressed_buttons = self.pressed_mouse_buttons;
        // Moving does not change a button, even when the input protocol carries
        // the held button. Chorded down/up still report their changed button.
        let button = if event_name == "mousemove" {
            -1
        } else if button >= 0 {
            button
        } else {
            match event_name {
                "mousedown" => buttons
                    .and_then(|current_buttons| {
                        single_changed_mouse_button(current_buttons & !previous_pressed_buttons)
                    })
                    .unwrap_or(-1),
                "mouseup" => buttons
                    .and_then(|current_buttons| {
                        single_changed_mouse_button(previous_pressed_buttons & !current_buttons)
                    })
                    .or_else(|| single_changed_mouse_button(previous_pressed_buttons))
                    .unwrap_or(-1),
                _ => button,
            }
        };
        let button_mask = mouse_button_mask(button);
        if let Some(explicit_buttons) = buttons {
            self.pressed_mouse_buttons = explicit_buttons;
        } else {
            match event_name {
                "mousedown" => {
                    if button_mask != 0 {
                        self.pressed_mouse_buttons |= button_mask;
                    }
                }
                "mouseup" if button_mask != 0 => {
                    self.pressed_mouse_buttons &= !button_mask;
                }
                _ => {}
            }
        }
        let buttons = buttons.unwrap_or(self.pressed_mouse_buttons);
        #[cfg(feature = "molio")]
        if event_name == "mousedown" {
            self._context_host
                .borrow_mut()
                .set_compat_mouse_press_owner(button, None);
        }
        let primary_release = event_name == "mouseup" && button == 0;
        if (event_name == "mousedown" && button == 0)
            || (buttons & 1 == 0 && !primary_release)
            || (button != 0
                && matches!(event_name, "mousedown" | "mouseup")
                && matches!(self.primary_mouse_gesture, Some(PrimaryMouseGesture::DragCandidate(press)) if press.deferred_caret.is_none()))
        {
            self.primary_mouse_gesture = None;
        }
        // Keep the changed button's native press until release callbacks finish;
        // a synchronous removal must still be able to invalidate that press.
        if matches!(event_name, "mousedown" | "mouseup" | "mousemove") {
            self._context_host
                .borrow_mut()
                .retain_mouse_presses(buttons, (event_name == "mouseup").then_some(button));
        }
        // The final release has already been hit tested in the captured frame.
        // Clear its ownership before callbacks can start another input sequence.
        if matches!(event_name, "mouseup" | "mousemove") && buttons == 0 {
            self.mouse_frame_captures.remove(&pointer_id);
        }
        PreparedMouseInputDispatch {
            button,
            buttons,
            pointer_event_name: pointer_event_name_for_mouse_event(
                event_name,
                previous_pressed_buttons,
                buttons,
            ),
        }
    }

    fn captured_mouse_frame_document(
        &self,
        pointer_id: i32,
        capture: MouseFrameCapture,
    ) -> Option<DomHandle> {
        let host = self._context_host.borrow();
        let (frame, owner) = match capture.owner {
            MouseFrameCaptureOwner::Main(owner) => {
                // Hit testing precedes lostpointercapture. Resume normal frame
                // delegation on this sample when the main document releases
                // capture. A press inside a child keeps its own frame route.
                if host.pointer_capture_release_pending(pointer_id) {
                    return None;
                }
                return (host.current_main_document_task_owner() == Some(owner))
                    .then(|| self.document_runtime.document_handle());
            }
            MouseFrameCaptureOwner::Child { frame, owner } => (frame, owner),
        };
        if host.current_child_frame_lane_task_owner(frame) != Some(owner) {
            return None;
        }
        let captured_document = host.child_browsing_context_document_handle(frame)?;
        let mut document = captured_document;
        let mut visited = HashSet::new();
        while document != self.document_runtime.document_handle() {
            if !visited.insert(document) {
                return None;
            }
            let frame = host.child_browsing_context_host_for_document_handle(document)?;
            if !host.dom_host().is_connected(frame) {
                return None;
            }
            document = host.dom_host().owner_document_handle(frame)?;
        }
        Some(captured_document)
    }

    fn pointer_mouse_input_surface_hit(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        button: i32,
        buttons: Option<i32>,
        pointer_id: i32,
        capture_main_frame: bool,
    ) -> Result<crate::native_bridge::element::InputSurfaceHit> {
        if !matches!(event_name, "mousedown" | "mouseup" | "mousemove") {
            return self.mouse_input_surface_hit(x, y, event_name);
        }
        let first_press = event_name == "mousedown" && self.pressed_mouse_buttons == 0;
        if first_press
            || (event_name == "mousemove" && buttons == Some(0))
            || self
                ._context_host
                .borrow()
                .pointer_capture_document_has_retired(pointer_id)
        {
            self.mouse_frame_captures.remove(&pointer_id);
        }
        if let Some(capture) = self.mouse_frame_captures.get(&pointer_id).copied() {
            if let Some(document) = self.captured_mouse_frame_document(pointer_id, capture) {
                return Ok(captured_frame_input_surface_hit_test(
                    &self._context_host.borrow(),
                    document,
                    moli_layout::LayoutPoint::new(x as f32, y as f32),
                    capture.root_to_frame,
                    true,
                )?);
            }
            self.mouse_frame_captures.remove(&pointer_id);
        }
        let hit = self.mouse_input_surface_hit(x, y, event_name)?;
        let held = buttons.unwrap_or_else(|| mouse_button_mask(button));
        // A right press alone must leave mouseup free to hit another document.
        // Explicit pointer capture is handled separately during dispatch.
        if first_press && held != 0 && held != mouse_button_mask(2) {
            let host = self._context_host.borrow();
            if let Some(input) = hit.input {
                let capture = host
                    .dom_host()
                    .owner_document_handle(input.handle)
                    .and_then(|document| {
                        let owner = if document == self.document_runtime.document_handle() {
                            if !capture_main_frame {
                                return None;
                            }
                            MouseFrameCaptureOwner::Main(host.current_main_document_task_owner()?)
                        } else {
                            let frame =
                                host.child_browsing_context_host_for_document_handle(document)?;
                            MouseFrameCaptureOwner::Child {
                                frame,
                                owner: host.current_child_frame_lane_task_owner(frame)?,
                            }
                        };
                        Some(MouseFrameCapture {
                            owner,
                            root_to_frame: input.root_to_frame,
                        })
                    });
                if let Some(capture) = capture {
                    self.mouse_frame_captures.insert(pointer_id, capture);
                }
            }
        }
        Ok(hit)
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_mouse_event_at_point_with_pointer_and_modifiers_body(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        prepared: PreparedMouseInputDispatch,
        surface_hit: crate::native_bridge::element::InputSurfaceHit,
        click_count: i32,
        delta_x: f64,
        delta_y: f64,
        input: MousePointerInput,
        modifiers: u8,
        intercept_drags: bool,
        wheel_cancelable: bool,
        wheel_scroll_target: Option<&WheelScrollTarget>,
    ) -> Result<RendererInputDispatchOutcome> {
        if event_name == "mousedown"
            && matches!(
                self._context_host.borrow().touch_tap,
                Some(TouchTapState::Clicked { .. })
            )
        {
            self._context_host.borrow_mut().clear_touch_tap();
        }
        let PreparedMouseInputDispatch {
            button,
            buttons,
            pointer_event_name,
        } = prepared;
        let tracks_hover = tracks_mouse_hover_for_event(event_name);
        if tracks_hover {
            // An outside move, native control or drag retires the DOM cursor.
            self._context_host.borrow_mut().set_hover_sample(None);
        }

        if self
            .active_drag_session
            .as_ref()
            .is_some_and(|session| session.intercepted && !intercept_drags)
            || event_name == "mousedown" && button == 0
            || event_name == "mousemove" && buttons & 1 == 0
        {
            self.finish_active_drag(DragFinishReason::Canceled, modifiers)?;
        }

        // Native dragging owns the pointer stream until the drag ends. The
        // threshold-crossing move has already sent pointercancel; further
        // moves and the native release drive dragging rather than DOM mouse
        // input. A later explicit CDP release after replay ends is normal input.
        if matches!(event_name, "mousemove" | "mouseup")
            && self
                .active_drag_session
                .as_ref()
                .is_some_and(|session| session.source.is_some())
        {
            let hit = surface_hit.input;
            let target = hit.map(|hit| hit.handle);
            let local = hit.map(|hit| {
                hit.root_to_frame
                    .map_point(moli_layout::LayoutPoint::new(x as f32, y as f32))
            });
            let coordinates = local
                .map(|point| {
                    InputEventCoordinates::from_root(x, y)
                        .with_client(f64::from(point.x), f64::from(point.y))
                })
                .unwrap_or_else(|| InputEventCoordinates::from_root(x, y));
            let active = &mut self.active_drag_session as *mut Option<ActiveDragSession>;
            self.with_default_context_scope(|scope, runtime_ptr| {
                let active = unsafe { &mut *active };
                if let Some(session) = active.as_mut() {
                    session.coordinates = coordinates;
                    if !session.intercepted {
                        update_drag_target(
                            scope,
                            runtime_ptr,
                            session,
                            target,
                            coordinates,
                            modifiers,
                        );
                    }
                    if event_name == "mouseup" && button == 0 {
                        let reason = if session.intercepted {
                            DragFinishReason::Rejected
                        } else {
                            drop_drag_target(scope, runtime_ptr, session, coordinates, modifiers)
                        };
                        finish_drag_session(
                            scope,
                            runtime_ptr,
                            active,
                            reason,
                            coordinates,
                            modifiers,
                        );
                    }
                }
                Ok(())
            })?;
            return Ok(input_dispatch_outcome(true));
        }

        if let Some(outcome) =
            self.dispatch_active_scrollbar_mouse_event(x, y, event_name, button, buttons)?
        {
            return Ok(outcome);
        }

        let root_point = moli_layout::LayoutPoint::new(x as f32, y as f32);
        if let Some(control) = surface_hit.control {
            if event_name == "mouseup" && button == 0 {
                self.finish_active_drag(DragFinishReason::Rejected, modifiers)?;
            }
            return self.dispatch_native_scrollbar_hit(control, event_name, button);
        }
        let hit = if event_name == "wheel" {
            surface_hit.document_or_element()
        } else {
            surface_hit.input
        };
        let hit_handle = hit.map(|hit| hit.handle);
        let pointer = &input.properties;
        let pointer_id = pointer.pointer_id;
        let mut movement = (0., 0.);
        let mut pending_pointer_capture_events = Vec::new();
        if pointer_event_name.is_some() {
            let mut context_host = self._context_host.borrow_mut();
            if event_name == "mousemove" && buttons == 0 {
                context_host.release_pending_pointer_capture_target(pointer_id);
            }
            let screen_delta = context_host.update_pointer_input(pointer_id, buttons, (x, y));
            if event_name == "mousemove" {
                // Raw, pointer and compatibility events share a single input sample.
                movement = input.movement(screen_delta);
            }
            pending_pointer_capture_events =
                context_host.process_pending_pointer_capture(pointer_id);
        }
        let capture_handle = pointer_event_name
            .is_some()
            .then(|| {
                self._context_host
                    .borrow()
                    .active_pointer_capture_target(pointer_id)
            })
            .flatten();
        let mut release_mouse = false;
        let release_hit_path = (pointer_event_name == Some("pointerup"))
            .then(|| {
                hit.and_then(|hit| {
                    InputTargetPath::capture_composed(&self._context_host.borrow(), hit.handle)
                })
            })
            .flatten();
        use crate::native_bridge::element::range_input;
        use PrimaryMouseGesture::{ControlSelection, DocumentSelection, DragCandidate, RangeInput};
        let position = InputPosition::headless(x, y);
        let mut gesture = self.primary_mouse_gesture.take();
        let mut drag_start = None;
        if event_name == "mousemove"
            && buttons & 1 != 0
            && self.active_drag_session.is_none()
            && let Some(DragCandidate(press)) = &gesture
        {
            let point = press.root_to_frame.map_point(root_point);
            let threshold = if cfg!(target_os = "macos") { 3.0 } else { 4.0 };
            if (f64::from(point.x).floor() - press.x.floor()).abs() >= threshold
                || (f64::from(point.y).floor() - press.y.floor()).abs() >= threshold
            {
                // A canceled dragstart still consumes the original press.
                drag_start = Some(*press);
                gesture = None;
            }
        }

        if event_name == "mousedown" && button >= 0 {
            let mut host = self._context_host.borrow_mut();
            host.clear_mouse_button_press(button);
            if let Some(handle) = capture_handle.or(hit_handle) {
                host.begin_mouse_press(handle, button);
                if button == 0
                    && buttons & 1 != 0
                    && click_count <= 1
                    && let Some(document) = host.dom_host().owner_document_handle(handle)
                    && let Some(root_to_frame) = hit
                        .filter(|hit| {
                            host.dom_host().owner_document_handle(hit.handle) == Some(document)
                        })
                        .map(|hit| hit.root_to_frame)
                        .or_else(|| host.input_frame_transform(document, None))
                {
                    let point = root_to_frame.map_point(root_point);
                    gesture = Some(DragCandidate(PendingDragGesture {
                        position,
                        deferred_caret: None,
                        press_target: handle,
                        document,
                        x: f64::from(point.x),
                        y: f64::from(point.y),
                        root_to_frame,
                    }));
                }
            }
        }

        let active_drag_session: *mut Option<ActiveDragSession> = &mut self.active_drag_session;
        let intercepted_drag = Cell::new(None);
        // Let drag detection claim a selected range or a draggable element
        // before extending the caret to the current mouse position.
        let may_extend_selection = event_name == "mousemove" && buttons == 1 && gesture.is_none();
        let mouse_down_allows_drag = Cell::new(true);
        let native_drag_started = Cell::new(false);

        let mut suppress_compat_mouse_events = self.suppress_compat_mouse_events;
        if event_name == "mousemove" && buttons == 0 {
            suppress_compat_mouse_events = false;
        }

        // A direct move has one sample even when the embedder supplied no batch.
        // Raw and regular updates share its time, but may target different frames.
        let move_time = (pointer_event_name == Some("pointermove")).then(|| {
            input
                .samples
                .last()
                .map_or_else(std::time::Instant::now, |sample| sample.sampled_at)
        });
        let hover_input = HoveringPointerInput {
            position: InputPosition::headless(x, y),
            button,
            buttons,
            pointer,
            modifiers,
        };

        let result = self.with_default_context_scope(|scope, runtime_ptr| {
            let mut pointer_trigger = None;
            let drag_start = drag_start.and_then(|gesture| {
                let start_root =
                    gesture
                        .root_to_frame
                        .inverse()?
                        .map_point(moli_layout::LayoutPoint::new(
                            gesture.x as f32,
                            gesture.y as f32,
                        ));
                let start_coordinates = InputEventCoordinates::from_root(
                    f64::from(start_root.x),
                    f64::from(start_root.y),
                )
                .with_client(gesture.x, gesture.y);
                native_drag_source(scope, runtime_ptr, gesture)
                    .map(|(source, data)| (source, data, start_coordinates))
            });
            if drag_start.is_some() {
                unsafe { &mut *runtime_ptr }.set_mouse_selection_host(None);
            }
            if tracks_hover {
                hover_input.dispatch_capture_events(
                    scope,
                    runtime_ptr,
                    &pending_pointer_capture_events,
                    Some(surface_hit),
                    &mut pointer_trigger,
                );
            }
            let Some(handle) = unsafe { &*runtime_ptr }
                .active_pointer_capture_target(pointer_id)
                .filter(|_| pointer_event_name.is_some())
                .or(hit_handle)
            else {
                return Ok(input_dispatch_outcome(false));
            };
            let mut pointer_dispatch_target =
                pointer_hit(unsafe { &*runtime_ptr }, pointer_id, handle, hit);
            let raw_point = pointer_dispatch_target.root_to_frame.map_point(root_point);
            let raw_coordinates = InputEventCoordinates::from_root(x, y)
                .with_client(f64::from(raw_point.x), f64::from(raw_point.y))
                .with_movement(movement);
            // Chorded button changes also produce pointermove. Only a delivered
            // raw update can process pending capture again before that move.
            if pointer_event_name == Some("pointermove")
                && let Some(change) = hover_input.dispatch_raw_update(
                    scope,
                    runtime_ptr,
                    pointer_dispatch_target.handle,
                    raw_coordinates,
                    input.move_samples(
                        event_name,
                        pointer_dispatch_target.root_to_frame,
                        move_time.map(|time| (raw_coordinates, time)),
                    ),
                    &mut pointer_trigger,
                )
            {
                // A detached frame cannot receive the remaining move. Resolve
                // the target and its local coordinates without replaying raw input.
                let move_hit = if change.retired_frame {
                    let runtime = unsafe { &*runtime_ptr };
                    input_surface_hit_test(
                        runtime,
                        runtime.document_handle(),
                        root_point,
                        InputHitTestPolicy::INTERACTIVE,
                        InputHitTestMode::Mouse,
                    )?
                } else {
                    surface_hit
                };
                hover_input.dispatch_capture_events(
                    scope,
                    runtime_ptr,
                    &change.capture_events,
                    Some(move_hit),
                    &mut pointer_trigger,
                );
                let Some(target) = unsafe { &*runtime_ptr }.pointer_origin(pointer_id).hit() else {
                    return Ok(input_dispatch_outcome(false));
                };
                pointer_dispatch_target = target;
            }
            let pointer_dispatch_handle = pointer_dispatch_target.handle;
            let client_point = pointer_dispatch_target.root_to_frame.map_point(root_point);
            let client_x = f64::from(client_point.x);
            let client_y = f64::from(client_point.y);
            let coordinates =
                InputEventCoordinates::from_root(x, y).with_client(client_x, client_y);
            if tracks_hover {
                update_mouse_boundary(
                    scope,
                    runtime_ptr,
                    Some(pointer_dispatch_target),
                    hover_input.position,
                    button,
                    buttons,
                    modifiers,
                );
            }
            // A mouseover/enter listener may have reattached the hit before
            // this move. A removal by pointermove itself must still retarget
            // its compatibility event to the surviving ancestor.
            let reentered = (event_name == "mousemove")
                .then(|| unsafe { &*runtime_ptr }.reconnected_mouse_target())
                .flatten();
            let pointer_was_captured = unsafe { &*runtime_ptr }
                .active_pointer_capture_target(pointer_id)
                .is_some();
            let captured_release = pointer_event_name == Some("pointerup") && pointer_was_captured;
            let pointer_coordinates = coordinates.with_movement(movement);
            if let Some(pointer_event_name) = pointer_event_name
                && let Some(event) = construct_sampled_pointer_event_for_target(
                    scope,
                    runtime_ptr,
                    pointer_dispatch_handle,
                    pointer_event_name,
                    pointer_coordinates,
                    button,
                    buttons,
                    pointer,
                    None,
                    modifiers,
                    input.move_samples(
                        event_name,
                        pointer_dispatch_target.root_to_frame,
                        move_time.map(|time| (pointer_coordinates, time)),
                    ),
                )
            {
                if pointer_event_name != "pointermove"
                    && let Some(sample) = input.samples.last()
                    && let Some(clock) = moli_webapi::performance::clock::current(scope)
                {
                    let time = clock
                        .relative_millis(moli_time::monotonic_epoch_millis_at(sample.sampled_at));
                    moli_webapi::events::state::set_event_time_stamp(scope, event, time);
                }
                inherit_pointer_input_timestamp(scope, event, &mut pointer_trigger);
                if (pointer_event_name == "pointerdown" && pointer.pointer_type == "mouse")
                    || (pointer_event_name == "pointerup" && pointer.pointer_type != "mouse")
                {
                    unsafe { &mut *runtime_ptr }
                        .notify_input_user_activation(pointer_dispatch_handle);
                }
                let dispatched = dispatch_native_pointer_event(
                    scope,
                    runtime_ptr,
                    pointer_dispatch_handle,
                    pointer_event_name,
                    event,
                    pointer,
                );
                if pointer_event_name == "pointerdown" && !dispatched.allows_default() {
                    suppress_compat_mouse_events = true;
                    mouse_down_allows_drag.set(false);
                    if button == 0 {
                        gesture = None;
                    }
                }
            }
            let suppress_current_mouse_event =
                suppress_compat_mouse_events && can_suppress_compat_mouse_event(event_name);
            let mouse_dispatch_handle = if pointer_event_name.is_some() {
                unsafe { &mut *runtime_ptr }.compatibility_mouse_target(reentered)
            } else {
                Some(pointer_dispatch_handle)
            };
            if !suppress_current_mouse_event {
                let host = unsafe { &*runtime_ptr };
                let mut mouse_coordinates = coordinates;
                if let Some(target) = mouse_dispatch_handle
                    && host.layout_policy().is_realtime()
                {
                    host.ensure_observable_layout()?;
                    mouse_coordinates =
                        InputPosition::headless(x, y).for_target(host, target, None);
                }
                let client_point = moli_layout::LayoutPoint::new(
                    mouse_coordinates.client_x as f32,
                    mouse_coordinates.client_y as f32,
                );
                let event = match mouse_dispatch_handle {
                    Some(mouse_dispatch_handle) if event_name == "wheel" => {
                        construct_wheel_event_for_target(
                            scope,
                            runtime_ptr,
                            mouse_dispatch_handle,
                            event_name,
                            mouse_coordinates,
                            delta_x,
                            delta_y,
                            buttons,
                            modifiers,
                            wheel_cancelable,
                        )
                    }
                    Some(target) => construct_mouse_event_with_detail_for_target(
                        scope,
                        runtime_ptr,
                        target,
                        event_name,
                        mouse_coordinates.with_movement(movement),
                        if matches!(event_name, "mousedown" | "mouseup") {
                            click_count.max(0)
                        } else {
                            0
                        },
                        button,
                        buttons,
                        modifiers,
                    ),
                    None => None,
                };
                if let Some(event) = event
                    && let Some(mouse_dispatch_handle) = mouse_dispatch_handle
                {
                    if !input.samples.is_empty()
                        && let Some(source) = pointer_trigger
                    {
                        moli_webapi::events::state::inherit_event_time_stamp(scope, event, source);
                    }
                    if event_name == "mousedown" && pointer_event_name != Some("pointerdown") {
                        unsafe { &mut *runtime_ptr }
                            .notify_input_user_activation(mouse_dispatch_handle);
                    }
                    #[cfg(feature = "molio")]
                    if event_name == "mousedown" {
                        // The element can disappear or later moves can reach another
                        // frame while the Window still owns the mouse press.
                        let runtime = unsafe { &*runtime_ptr };
                        let owner = runtime
                            .dom_host()
                            .owner_document_handle(mouse_dispatch_handle)
                            .and_then(|document| runtime.input_owner_for_document(document));
                        unsafe { &mut *runtime_ptr }.set_compat_mouse_press_owner(button, owner);
                    }
                    let dispatched =
                        dispatch_public_event(scope, runtime_ptr, mouse_dispatch_handle, event);
                    if event_name == "wheel" {
                        let wheel = if dispatched.allows_default() {
                            let scrolled = if delta_x == 0.0 && delta_y == 0.0 {
                                false
                            } else if let Some(scroll_target) = wheel_scroll_target {
                                perform_latched_wheel_scroll_default_action(
                                    scope,
                                    runtime_ptr,
                                    scroll_target,
                                    delta_x,
                                    delta_y,
                                )?
                            } else {
                                perform_wheel_scroll_default_action(
                                    scope,
                                    runtime_ptr,
                                    pointer_dispatch_handle,
                                    delta_x,
                                    delta_y,
                                )?
                            };
                            if scrolled {
                                RendererWheelDispatchOutcome::Scrolled
                            } else {
                                RendererWheelDispatchOutcome::Unconsumed
                            }
                        } else {
                            RendererWheelDispatchOutcome::Canceled
                        };
                        return Ok(RendererInputDispatchOutcome {
                            wheel: Some(wheel),
                            ..input_dispatch_outcome(true)
                        });
                    }
                    if !dispatched.allows_default() {
                        if event_name == "mousedown" {
                            mouse_down_allows_drag.set(false);
                            if button == 0 {
                                gesture = None;
                            }
                        }
                    } else if event_name == "mousedown" {
                        // Chromium transfers mouse focus only after the
                        // pointer/mouse down events have run and only when
                        // their default action was not canceled. Focus the
                        // actual hit target rather than a pointer-capture
                        // target retained from an earlier event.
                        let runtime = move || unsafe { &*runtime_ptr };
                        let focus_target = hit_handle.unwrap_or(handle);
                        let select_document_text = button == 0
                            && click_count <= 1
                            && modifiers == 0
                            && mouse_dispatch_handle == focus_target
                            && runtime().layout_policy().is_realtime();
                        // Sample after mousedown handlers, immediately before focus callbacks.
                        let selection_before_focus = if select_document_text {
                            runtime()
                                .dom_host()
                                .owner_document_handle(focus_target)
                                .and_then(|document| runtime().mouse_selection_snapshot(document))
                        } else {
                            None
                        };
                        unsafe { &mut *runtime_ptr }
                            .track_control_range_for_mouse_focus(focus_target);
                        if button == 0 {
                            focus_on_primary_press(scope, runtime_ptr, focus_target);
                        } else {
                            perform_mouse_focus_default_action(scope, runtime_ptr, focus_target);
                        }
                        let untouched_range =
                            unsafe { &mut *runtime_ptr }.take_untouched_control_range();
                        if button == 0 {
                            if unsafe { &mut *runtime_ptr }.begin_range_drag(focus_target) {
                                gesture = Some(RangeInput);
                                let point = position.for_target(runtime(), focus_target, None);
                                range_input::drag_to(
                                    scope,
                                    runtime_ptr,
                                    focus_target,
                                    point.client_x,
                                    point.client_y,
                                );
                            } else if let Some(selection) = TextControlMouseSelection::begin(
                                scope,
                                runtime_ptr,
                                focus_target,
                                position,
                                click_count,
                                InputModifiers::from_bits(modifiers),
                                untouched_range,
                            )? {
                                gesture = Some(ControlSelection(selection));
                            } else if select_document_text
                                && let Some(DragCandidate(press)) = &mut gesture
                                && let Some(selection) = document_selection::begin(
                                    scope,
                                    runtime_ptr,
                                    focus_target,
                                    surface_hit,
                                    client_point,
                                    selection_before_focus,
                                    press,
                                )?
                            {
                                gesture = Some(DocumentSelection(selection));
                            }
                        }
                        if !select_document_text
                            && matches!(button, 0..=2)
                            && click_count <= 1
                            && matches!(modifiers, 0 | 8)
                            && let Some(hit) = hit
                        {
                            let _ = update_editing_selection_for_mouse(
                                scope,
                                runtime_ptr,
                                hit,
                                root_point,
                                MouseSelectionAction::Press {
                                    button,
                                    shift: modifiers & 8 != 0,
                                },
                            );
                        }
                    } else if event_name == "mouseup" && button == 0 {
                        match gesture.take() {
                            Some(ControlSelection(selection)) => {
                                selection.release(scope, runtime_ptr, position)?
                            }
                            Some(DragCandidate(PendingDragGesture {
                                position: press,
                                deferred_caret: Some(caret),
                                ..
                            })) if press.root == position.root
                                && unsafe { &*runtime_ptr }.mouse_press_target(0)
                                    == Some(mouse_dispatch_handle) =>
                            {
                                caret.release(scope, runtime_ptr, client_point)?;
                            }
                            _ => {}
                        }
                    } else if event_name == "mousemove" && buttons & 1 != 0 && !may_extend_selection
                    {
                        let active = match &mut gesture {
                            Some(RangeInput) => {
                                let host = unsafe { &*runtime_ptr };
                                if let Some(target) = host.range_drag_target() {
                                    let point = position.for_target(host, target, None);
                                    range_input::drag_to(
                                        scope,
                                        runtime_ptr,
                                        target,
                                        point.client_x,
                                        point.client_y,
                                    );
                                    true
                                } else {
                                    false
                                }
                            }
                            Some(ControlSelection(selection)) => {
                                selection.extend(scope, runtime_ptr, position)?
                            }
                            Some(DocumentSelection(selection)) => {
                                selection.extend(scope, runtime_ptr, position, hit_handle)?
                            }
                            _ => true,
                        };
                        if !active {
                            gesture = None;
                        }
                    } else if may_extend_selection
                        && !pointer_was_captured
                        && let Some(hit) = hit
                        && let Some(origin) = unsafe { &*runtime_ptr }.mouse_selection_host()
                    {
                        let _ = update_editing_selection_for_mouse(
                            scope,
                            runtime_ptr,
                            hit,
                            root_point,
                            MouseSelectionAction::Drag { origin },
                        );
                    }
                }
            }
            if event_name == "mouseup" && button == 0 {
                range_input::finish_drag(scope, runtime_ptr);
            }
            let captured_click_target = if event_name == "mouseup" {
                unsafe { &*runtime_ptr }.pointer_capture_target_for_click(pointer_id)
            } else {
                None
            };
            if pointer_event_name == Some("pointerup") {
                release_pointer_capture_after_pointer_end(
                    scope,
                    runtime_ptr,
                    pointer_id,
                    coordinates,
                    button,
                    buttons,
                    pointer,
                    modifiers,
                    &mut pointer_trigger,
                );
                if captured_release {
                    let runtime = unsafe { &*runtime_ptr };
                    let released_hit = match input_surface_hit_test(
                        runtime,
                        runtime.document_handle(),
                        root_point,
                        InputHitTestPolicy::INTERACTIVE,
                        InputHitTestMode::Mouse,
                    ) {
                        Ok(surface) => surface,
                        // Author callbacks can invalidate a published tree while
                        // this input is still dispatching. Retarget its saved
                        // native path without triggering an implicit render.
                        Err(moli_layout::LayoutError::NoLayoutSnapshot) => release_hit_path
                            .as_ref()
                            .and_then(|path| path.resolve(runtime))
                            .zip(hit)
                            .map_or_else(InputSurfaceHit::default, |(handle, hit)| {
                                InputSurfaceHit::target(handle, hit.root_to_frame)
                            }),
                        Err(error) => return Err(error.into()),
                    };
                    hover_input.dispatch_capture_events(
                        scope,
                        runtime_ptr,
                        &[],
                        Some(released_hit),
                        &mut pointer_trigger,
                    );
                    release_mouse = true;
                }
            }
            if let Some((drag_start_handle, initial_data, start_coordinates)) = drag_start
                && !suppress_current_mouse_event
                && let Some(data_store) =
                    crate::context_bootstrap::create_native_drag_data_store(scope)
                && crate::context_bootstrap::populate_native_drag_data_store(
                    scope,
                    &data_store,
                    &initial_data,
                )
                .is_some()
                && let Some(data_transfer) = create_drag_data_transfer_view_for_target(
                    scope,
                    runtime_ptr,
                    drag_start_handle,
                    &data_store,
                    DragDataStoreMode::ReadWrite,
                    "none",
                )
            {
                let source_document = unsafe { &*runtime_ptr }
                    .dom_host()
                    .owner_document_handle(drag_start_handle);
                let allowed = dispatch_native_drag_event(
                    scope,
                    runtime_ptr,
                    "dragstart",
                    drag_start_handle,
                    None,
                    start_coordinates,
                    data_transfer,
                    modifiers,
                )
                .is_some_and(|outcome| outcome.allows_default());
                if allowed
                    && source_document.is_some()
                    && unsafe { &*runtime_ptr }
                        .dom_host()
                        .is_connected(drag_start_handle)
                    && unsafe { &*runtime_ptr }
                        .dom_host()
                        .owner_document_handle(drag_start_handle)
                        == source_document
                {
                    // Snapshot only an accepted intercepted drag, before any
                    // subsequent pointer callbacks can change its source.
                    let intercepted = intercept_drags.then(|| {
                        let (items, drag_operations_mask) =
                            crate::context_bootstrap::read_string_drag_data(scope, &data_store);
                        RendererInterceptedDrag {
                            items,
                            drag_operations_mask,
                        }
                    });
                    let source_transfer = v8::Global::new(scope, data_transfer);
                    // Chromium keeps the source's original metadata readable
                    // until dragend, while denying its data during target drop.
                    crate::context_bootstrap::protect_native_drag_source_view(scope, data_transfer);
                    *unsafe { &mut *active_drag_session } = Some(ActiveDragSession {
                        data_store,
                        source_transfer: Some(source_transfer),
                        drop_effect: "none".to_owned(),
                        drop_allowed: false,
                        source: Some(drag_start_handle),
                        intercepted: intercept_drags,
                        target: None,
                        only_drag_over_next: false,
                        coordinates,
                        modifiers,
                    });
                    // The drag threshold can be crossed over a different element.
                    // Cancel the original press unless capture redirected it or a
                    // listener removed it during dragstart.
                    let host = unsafe { &mut *runtime_ptr };
                    let cancel_target = host
                        .active_pointer_capture_target(pointer_id)
                        .or_else(|| host.mouse_press_target(0))
                        .or_else(|| host.pointer_origin(pointer_id).target())
                        .unwrap_or(drag_start_handle);
                    host.cancel_mouse_presses();
                    let mut cancel_pointer = pointer.clone();
                    cancel_pointer.pressure = 0.0;
                    let mut cancel_trigger = None;
                    if let Some(event) = construct_pointer_event_with_related_target_for_target(
                        scope,
                        runtime_ptr,
                        cancel_target,
                        "pointercancel",
                        coordinates,
                        -1,
                        0,
                        &cancel_pointer,
                        None,
                        modifiers,
                    ) {
                        cancel_trigger = Some(event);
                        let _ = dispatch_public_event(scope, runtime_ptr, cancel_target, event);
                    }
                    release_pointer_capture_after_pointer_end(
                        scope,
                        runtime_ptr,
                        pointer_id,
                        coordinates,
                        -1,
                        0,
                        &cancel_pointer,
                        modifiers,
                        &mut cancel_trigger,
                    );
                    HoveringPointerInput {
                        pointer: &cancel_pointer,
                        button: -1,
                        buttons: 0,
                        ..hover_input
                    }
                    .update_boundary(scope, runtime_ptr, None);
                    native_drag_started.set(true);
                    if let Some(intercepted) = intercepted {
                        intercepted_drag.set(Some(intercepted));
                    }
                } else {
                    crate::context_bootstrap::finish_drag_data_transfer_view(scope, data_transfer);
                }
            }
            if event_name == "mousemove"
                && buttons & 1 != 0
                && let Some(session) = unsafe { &mut *active_drag_session }.as_mut()
                && !session.intercepted
            {
                update_drag_target(
                    scope,
                    runtime_ptr,
                    session,
                    hit_handle,
                    coordinates,
                    modifiers,
                );
            }
            if event_name == "mouseup" && button == 0 {
                let active = unsafe { &mut *active_drag_session };
                let mut reason = DragFinishReason::Rejected;
                if let Some(session) = active.as_mut()
                    && !session.intercepted
                {
                    // Revalidate against the release target. Acceptance from
                    // a previously hovered element must never authorize it.
                    update_drag_target(
                        scope,
                        runtime_ptr,
                        session,
                        hit_handle,
                        coordinates,
                        modifiers,
                    );
                    reason = drop_drag_target(scope, runtime_ptr, session, coordinates, modifiers);
                }
                finish_drag_session(scope, runtime_ptr, active, reason, coordinates, modifiers);
            }
            // Keep the host-owned press alive through the release listeners;
            // synchronous DOM removals can invalidate it before click targeting.
            let follow_up = if event_name == "mouseup" {
                mouse_dispatch_handle.and_then(|target| {
                    unsafe { &mut *runtime_ptr }.mouse_release_follow_up(
                        target,
                        button,
                        captured_click_target,
                    )
                })
            } else {
                None
            };
            let click_source = ClickEventSource::from(pointer);
            match follow_up {
                Some(MouseReleaseFollowUp::ActivateViaClick(click_target)) => {
                    if buttons == 0 {
                        suppress_compat_mouse_events = false;
                    }
                    let outcome = activate_handle_after_pointer_release(
                        scope,
                        runtime_ptr,
                        click_target,
                        coordinates,
                        button,
                        buttons,
                        click_count.max(1),
                        modifiers,
                        click_source,
                    );
                    if click_count == 2 {
                        dispatch_double_click(
                            scope,
                            runtime_ptr,
                            click_target,
                            coordinates,
                            click_count,
                            button,
                            buttons,
                            modifiers,
                        );
                    }
                    return Ok(outcome);
                }
                Some(MouseReleaseFollowUp::Auxiliary) => {
                    if buttons == 0 {
                        suppress_compat_mouse_events = false;
                    }
                    let had_pending_top_level_navigation_before_event =
                        unsafe { &*runtime_ptr }.has_pending_location_navigation();
                    let pending_child_navigations_before_event = unsafe { &*runtime_ptr }
                        .pending_live_child_browsing_context_navigation_snapshot();
                    let mut pending_download = None;
                    // Platforms may show the context menu before or after mouseup.
                    // Keep our release-time policy; cancellation does not suppress auxclick.
                    #[cfg(feature = "molio")]
                    let mut context_menu = None;
                    if button == 2
                        && dispatch_click_event(
                            scope,
                            runtime_ptr,
                            handle,
                            "contextmenu",
                            coordinates,
                            0,
                            button,
                            buttons,
                            modifiers,
                            click_source,
                        )
                        .is_some_and(|event| event.allows_default())
                    {
                        #[cfg(feature = "molio")]
                        {
                            context_menu = crate::native_bridge::element::viewport_context_menu(
                                scope,
                                runtime_ptr,
                                handle,
                                coordinates,
                            );
                        }
                    }
                    if let Some(click_target) = unsafe { &mut *runtime_ptr }
                        .take_mouse_click_target(
                            mouse_dispatch_handle.unwrap_or(pointer_dispatch_handle),
                            button,
                            captured_click_target,
                        )
                        && let Some(dispatched) = dispatch_click_event(
                            scope,
                            runtime_ptr,
                            click_target,
                            "auxclick",
                            coordinates,
                            click_count.max(1),
                            button,
                            buttons,
                            modifiers,
                            click_source,
                        )
                        && dispatched.allows_default()
                    {
                        pending_download = perform_auxiliary_link_default_action(
                            scope,
                            runtime_ptr,
                            click_target,
                            button,
                            modifiers,
                            &pending_child_navigations_before_event,
                        );
                    }
                    return Ok(RendererInputDispatchOutcome {
                        handled: true,
                        #[cfg(feature = "molio")]
                        context_menu,
                        wheel: None,
                        triggered_top_level_navigation:
                            !had_pending_top_level_navigation_before_event
                                && unsafe { &*runtime_ptr }.has_pending_location_navigation(),
                        pending_download,
                        pending_file_chooser: None,
                        intercepted_drag: None,
                    });
                }
                None => {}
            }
            if event_name == "mouseup" && buttons == 0 {
                suppress_compat_mouse_events = false;
            }
            Ok(input_dispatch_outcome(true))
        });
        if release_mouse {
            self.with_default_context_scope(|scope, runtime_ptr| {
                let current = unsafe { &*runtime_ptr }.pointer_origin(pointer_id).hit();
                update_mouse_boundary(
                    scope,
                    runtime_ptr,
                    current,
                    hover_input.position,
                    button,
                    buttons,
                    modifiers,
                );
                Ok(())
            })?;
        }
        if native_drag_started.get() {
            self.mouse_frame_captures.remove(&pointer_id);
        } else if tracks_hover
            && result.is_ok()
            && self._context_host.borrow().layout_policy().is_realtime()
        {
            let mut host = self._context_host.borrow_mut();
            host.set_hover_sample(Some(HoverSample {
                position: (x, y),
                pointer: input.properties,
                buttons,
                modifiers,
            }));
            // A release or click can remove the hit. Settle the exposed
            // target before another input can move away ahead of the frame.
            if event_name == "mouseup"
                && buttons == 0
                && (matches!(
                    host.pointer_origin(pointer_id),
                    BoundaryOrigin::RemovedChildOf(_)
                ) || matches!(host.mouse_origin(), BoundaryOrigin::RemovedChildOf(_)))
            {
                drop(host);
                self.with_default_context_scope(Self::refresh_stationary_pointer)?;
            }
        }
        self.suppress_compat_mouse_events = suppress_compat_mouse_events;
        self.primary_mouse_gesture = gesture;
        if !mouse_down_allows_drag.get()
            && matches!(
                self.mouse_frame_captures
                    .get(&pointer_id)
                    .map(|capture| capture.owner),
                Some(MouseFrameCaptureOwner::Main(_))
            )
        {
            // A canceled pointerdown produces no compatibility mousedown
            // that could establish mouse capture in the main frame.
            self.mouse_frame_captures.remove(&pointer_id);
        }
        result.map(|mut outcome| {
            outcome.intercepted_drag = intercepted_drag.take();
            outcome
        })
    }

    fn finish_active_drag(&mut self, reason: DragFinishReason, modifiers: u8) -> Result<()> {
        self.primary_mouse_gesture = None;
        let Some(session) = self.active_drag_session.as_ref() else {
            // Ordinary non-primary mouse input also checks for an old drag.
            // Its independent button presses must survive that no-op check.
            return Ok(());
        };
        let coordinates = session.coordinates;
        let layout = self._context_host.borrow().ensure_observable_layout();
        self._context_host.borrow_mut().clear_mouse_presses();
        let active = &mut self.active_drag_session as *mut Option<ActiveDragSession>;
        self.with_default_context_scope(|scope, runtime_ptr| {
            // SAFETY: with_default_context_scope runs synchronously under
            // the exclusive ScriptVm borrow, without aliasing this field.
            finish_drag_session(
                scope,
                runtime_ptr,
                unsafe { &mut *active },
                reason,
                coordinates,
                modifiers,
            );
            Ok(())
        })?;
        match layout {
            Ok(()) | Err(moli_layout::LayoutError::NoLayoutRoot) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn cancel_dragging(&mut self) -> Result<RendererInputDispatchOutcome> {
        let modifiers = self
            .active_drag_session
            .as_ref()
            .map(|session| session.modifiers)
            .unwrap_or(0);
        let result = self
            .finish_active_drag(DragFinishReason::Canceled, modifiers)
            .map(|()| input_dispatch_outcome(true));
        self.finish_input_event_dispatch_turn(result)
    }

    fn dispatch_active_scrollbar_mouse_event(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        button: i32,
        buttons: i32,
    ) -> Result<Option<RendererInputDispatchOutcome>> {
        let Some(drag) = self.active_scrollbar_drag else {
            return Ok(None);
        };
        match event_name {
            "mousemove" if buttons & 1 != 0 => {
                let local = drag
                    .viewport_to_local
                    .map_point(moli_layout::LayoutPoint::new(x as f32, y as f32));
                let coordinate = match drag.scrollbar.axis {
                    moli_layout::LayoutScrollbarAxis::Horizontal => local.x,
                    moli_layout::LayoutScrollbarAxis::Vertical => local.y,
                };
                let target = (drag.scrollbar.current_offset
                    + (coordinate - drag.pointer_origin) * drag.scrollbar.drag_ratio())
                .clamp(drag.scrollbar.minimum_offset, drag.scrollbar.maximum_offset);
                self.with_default_context_scope(|scope, runtime_ptr| {
                    perform_scrollbar_scroll_default_action(
                        scope,
                        runtime_ptr,
                        drag.source,
                        drag.scrollbar.axis,
                        f64::from(target),
                    );
                    Ok(())
                })?;
                Ok(Some(input_dispatch_outcome(true)))
            }
            "mouseup" if button == 0 => {
                self.active_scrollbar_drag = None;
                Ok(Some(input_dispatch_outcome(true)))
            }
            "mousemove" => {
                self.active_scrollbar_drag = None;
                Ok(None)
            }
            _ => Ok(Some(input_dispatch_outcome(true))),
        }
    }

    fn dispatch_native_scrollbar_hit(
        &mut self,
        mut hit: moli_layout::LayoutScrollbarHit<DomHandle>,
        event_name: &str,
        button: i32,
    ) -> Result<RendererInputDispatchOutcome> {
        if event_name == "mousedown" && button == 0 {
            // Geometry and range come from the rendered snapshot. Apply each
            // new scroll action to the live offset, even before the next paint.
            let position = self._context_host.borrow().layout_scroll_offset(hit.source);
            hit.scrollbar.current_offset = match hit.scrollbar.axis {
                moli_layout::LayoutScrollbarAxis::Horizontal => position.x,
                moli_layout::LayoutScrollbarAxis::Vertical => position.y,
            };
            match hit.part {
                moli_layout::LayoutScrollbarPart::Thumb => {
                    self.active_scrollbar_drag = Some(ActiveScrollbarDrag {
                        source: hit.source,
                        scrollbar: hit.scrollbar,
                        pointer_origin: hit.scrollbar.local_axis_coordinate(hit.local_point),
                        viewport_to_local: hit.viewport_to_local,
                    });
                }
                part => {
                    let target = match part {
                        moli_layout::LayoutScrollbarPart::BackTrack => {
                            hit.scrollbar.page_target(false)
                        }
                        moli_layout::LayoutScrollbarPart::ForwardTrack => {
                            hit.scrollbar.page_target(true)
                        }
                        moli_layout::LayoutScrollbarPart::Thumb => unreachable!(),
                    };
                    self.with_default_context_scope(|scope, runtime_ptr| {
                        perform_scrollbar_scroll_default_action(
                            scope,
                            runtime_ptr,
                            hit.source,
                            hit.scrollbar.axis,
                            f64::from(target),
                        );
                        Ok(())
                    })?;
                }
            }
        }
        Ok(input_dispatch_outcome(true))
    }

    #[cfg(test)]
    pub(crate) fn dispatch_touch_event_at_point(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        activate: bool,
    ) -> Result<RendererInputDispatchOutcome> {
        self.dispatch_touch_event_at_points(
            &[RendererTouchPoint { id: 0, x, y }],
            event_name,
            activate,
        )
    }

    pub(crate) fn dispatch_touch_event_at_points(
        &mut self,
        points: &[RendererTouchPoint],
        event_name: &str,
        activate: bool,
    ) -> Result<RendererInputDispatchOutcome> {
        let result = self.dispatch_touch_changed_points(points, event_name, activate);
        self.finish_input_event_dispatch_turn(result)
    }

    fn dispatch_touch_changed_points(
        &mut self,
        points: &[RendererTouchPoint],
        event_name: &str,
        activate: bool,
    ) -> Result<RendererInputDispatchOutcome> {
        // synthesizeTapGesture supplies a complete gesture rather than a raw
        // end packet. Both APIs finish through the same tap recognition path.
        if activate
            && event_name == "touchend"
            && let [point] = points
            && !self.active_touch_points.contains_key(&point.id)
        {
            let started = self.dispatch_touch_changed_event(points, "touchstart")?;
            if !started.handled
                || started.triggered_top_level_navigation
                || started.pending_download.is_some()
                || started.pending_file_chooser.is_some()
            {
                return Ok(started);
            }
        }
        if points.is_empty() && matches!(event_name, "touchend" | "touchcancel") {
            let ending_points = self.active_touch_contact_samples();
            return self.dispatch_touch_changed_event(&ending_points, event_name);
        }
        self.dispatch_touch_changed_event(points, event_name)
    }

    fn active_touch_contact_samples(&self) -> Vec<RendererTouchPoint> {
        self.active_touch_points
            .iter()
            .map(|(id, point)| RendererTouchPoint {
                id: *id,
                x: point.x,
                y: point.y,
            })
            .collect()
    }

    pub(crate) fn dispatch_touch_contact_updates(
        &mut self,
        points: &[RendererTouchPoint],
        event_name: &str,
    ) -> Result<RendererInputDispatchOutcome> {
        let result = self.dispatch_touch_contact_updates_in_command(points, event_name);
        self.finish_input_event_dispatch_turn(result)
    }

    fn dispatch_touch_contact_updates_in_command(
        &mut self,
        points: &[RendererTouchPoint],
        event_name: &str,
    ) -> Result<RendererInputDispatchOutcome> {
        if event_name == "touchcancel" {
            let ending_points = self.active_touch_contact_samples();
            return self.dispatch_touch_changed_event(&ending_points, event_name);
        }
        let points = if event_name == "touchend" && points.is_empty() {
            self.active_touch_contact_samples()
        } else {
            // CDP orders changed contacts by identifier, independently of the
            // packet order. An omitted contact remains in the native state.
            points
                .iter()
                .map(|point| (point.id, *point))
                .collect::<std::collections::BTreeMap<_, _>>()
                .into_values()
                .collect()
        };
        let mut handled = false;
        for point in points {
            let active = self.active_touch_points.get(&point.id);
            let kind = match event_name {
                "touchstart" | "touchmove" => {
                    if active.is_some_and(|active| {
                        (active.x as f32, active.y as f32) == (point.x as f32, point.y as f32)
                    }) {
                        continue;
                    }
                    if active.is_some() {
                        "touchmove"
                    } else {
                        "touchstart"
                    }
                }
                _ => event_name,
            };
            let outcome = self.dispatch_touch_changed_event(&[point], kind)?;
            if outcome.triggered_top_level_navigation
                || outcome.pending_download.is_some()
                || outcome.pending_file_chooser.is_some()
            {
                return Ok(outcome);
            }
            handled |= outcome.handled;
        }
        Ok(input_dispatch_outcome(handled))
    }

    fn dispatch_touch_changed_event(
        &mut self,
        points: &[RendererTouchPoint],
        event_name: &str,
    ) -> Result<RendererInputDispatchOutcome> {
        if points.is_empty() {
            return Ok(input_dispatch_outcome(false));
        }

        let is_end = matches!(event_name, "touchend" | "touchcancel");
        let was_empty = self.active_touch_points.is_empty();
        let mut changed_points = Vec::new();
        for point in points {
            let surface = input_surface_hit_test(
                &self._context_host.borrow(),
                self.document_runtime.document_handle(),
                moli_layout::LayoutPoint::new(point.x as f32, point.y as f32),
                InputHitTestPolicy::INTERACTIVE,
                InputHitTestMode::Dom,
            )?;
            let previous = self.active_touch_points.get(&point.id).copied();
            let target = match event_name {
                "touchstart" if previous.is_none() => surface.input.map(|hit| hit.handle),
                "touchmove" if previous.is_some_and(|p| p.x != point.x || p.y != point.y) => {
                    previous.map(|p| p.target)
                }
                "touchend" | "touchcancel" => previous.map(|p| p.target),
                _ => None,
            };
            if let Some(target) = target {
                // Snapshot the outer target before pointer or touch listeners
                // can detach a node or an intermediate shadow host.
                let contact = ActiveTouchPoint {
                    x: point.x,
                    y: point.y,
                    target,
                    outer_target: previous.map_or_else(
                        || {
                            self._context_host
                                .borrow()
                                .dom_host()
                                .retarget(target, None)
                        },
                        |contact| contact.outer_target,
                    ),
                    is_primary: previous
                        .map_or(was_empty && changed_points.is_empty(), |contact| {
                            contact.is_primary
                        }),
                };
                changed_points.push((*point, contact, document_selection::painted_text(surface)));
            }
        }
        if changed_points.is_empty() {
            return Ok(input_dispatch_outcome(false));
        }

        let previous = self._context_host.borrow().touch_tap;
        let mut tap = match previous {
            Some(TouchTapState::Pending(tap)) => Some(tap),
            _ => None,
        };
        if event_name == "touchstart"
            && was_empty
            && let [(point, ActiveTouchPoint { target, .. }, _)] = changed_points.as_slice()
            && let Some(document) = self
                ._context_host
                .borrow()
                .dom_host()
                .owner_document_handle(*target)
        {
            tap = Some(PendingTouchTap {
                long_press: None,
                click_count: touch_tap::next_click_count(
                    previous, *target, document, point.x, point.y,
                ),
                id: point.id,
                target: *target,
                removed_from: None,
                document,
                modal_dialog: self
                    ._context_host
                    .borrow()
                    .dom_host()
                    .active_modal_dialog_for_document(document),
                start_x: point.x,
                start_y: point.y,
                suppress_mouse: false,
            });
        }
        if event_name == "touchcancel" {
            tap = None;
        }
        if let Some(candidate) = tap
            && changed_points.iter().any(|(p, ..)| {
                p.id == candidate.id
                    && (p.x - candidate.start_x).powi(2) + (p.y - candidate.start_y).powi(2)
                        >= TOUCH_TAP_SLOP * TOUCH_TAP_SLOP
            })
        {
            tap = None;
        }
        match event_name {
            "touchstart" | "touchmove" => {
                for (point, contact, _) in &changed_points {
                    self.active_touch_points.insert(point.id, *contact);
                }
                if self.active_touch_points.len() > 1 {
                    tap = None;
                }
            }
            "touchend" | "touchcancel" => {
                for (point, ..) in &changed_points {
                    self.active_touch_points.remove(&point.id);
                }
            }
            _ => {}
        }

        let pointer_event_name = pointer_event_name_for_touch_event(event_name);
        let button = button_for_touch_pointer_event(event_name);
        let buttons = buttons_for_touch_pointer_event(event_name);
        let active_snapshot = self
            .active_touch_points
            .iter()
            .map(|(id, point)| (*id, *point))
            .collect::<Vec<_>>();
        let mut completed_tap = None;
        let document = self.document_runtime.document_handle();
        let sampled = self._context_host.borrow().published_frame_geometry();
        let result = self.with_default_context_scope(|scope, runtime_ptr| {
            let mut tap_release = None;
            for (point, contact, _) in &changed_points {
                let target = contact.target;
                let pointer_id = touch_pointer_id(point.id);
                let pointer = touch_pointer_properties(event_name, pointer_id, contact.is_primary);
                let runtime = move || unsafe { &*runtime_ptr };
                if runtime().layout_policy().is_realtime() {
                    runtime().ensure_observable_layout()?;
                }
                let move_time = (event_name == "touchmove").then(std::time::Instant::now);
                let mut pointer_trigger = None;
                let mut movement = (0., 0.);
                let mut pending_capture_events = {
                    let runtime = unsafe { &mut *runtime_ptr };
                    let screen_delta =
                        runtime.update_pointer_input(pointer_id, buttons, (point.x, point.y));
                    if event_name == "touchmove" {
                        movement = screen_delta;
                    }
                    runtime.process_pending_pointer_capture(pointer_id)
                };
                let touch = HoveringPointerInput {
                    position: InputPosition::headless(point.x, point.y),
                    button,
                    buttons,
                    pointer: &pointer,
                    modifiers: 0,
                };
                let mut raw_time = move_time;
                let (pointer_handle, capture, coordinates) = loop {
                    touch.dispatch_capture_events(
                        scope,
                        runtime_ptr,
                        &pending_capture_events,
                        None,
                        &mut pointer_trigger,
                    );
                    // Capture callbacks can disconnect the target or release capture.
                    // Resolve the pointer destination afterwards; Touch.target stays fixed.
                    let runtime = unsafe { &*runtime_ptr };
                    let capture = runtime.active_pointer_capture_target(pointer_id);
                    let pointer_handle = if let Some(captured) = capture {
                        captured
                    } else if event_name == "touchstart" {
                        target
                    } else {
                        observable_input_hit_test(
                            runtime,
                            document,
                            moli_layout::LayoutPoint::new(point.x as f32, point.y as f32),
                        )?
                        .map_or(target, |hit| hit.handle)
                    };
                    let root_to_frame = runtime
                        .dom_host()
                        .owner_document_handle(pointer_handle)
                        .and_then(|doc| runtime.input_frame_transform(doc, sampled.as_deref()))
                        .unwrap_or(LayoutTransform2D::IDENTITY);
                    touch.update_boundary(
                        scope,
                        runtime_ptr,
                        Some(InputHit {
                            handle: pointer_handle,
                            root_to_frame,
                        }),
                    );
                    let coordinates = touch
                        .position
                        .for_target(unsafe { &*runtime_ptr }, pointer_handle, sampled.as_deref())
                        .with_movement(movement);
                    // Resolve the move again only if the raw update redirected it.
                    // Consume the raw sample once, keeping its time for pointermove.
                    if let Some(time) = raw_time.take()
                        && let Some(change) = touch.dispatch_raw_update(
                            scope,
                            runtime_ptr,
                            pointer_handle,
                            coordinates,
                            std::iter::once((coordinates, time)),
                            &mut pointer_trigger,
                        )
                    {
                        pending_capture_events = change.capture_events;
                        continue;
                    }
                    break (pointer_handle, capture, coordinates);
                };
                if let Some(pointer_event_name) = pointer_event_name
                    && let Some(event) = construct_sampled_pointer_event_for_target(
                        scope,
                        runtime_ptr,
                        pointer_handle,
                        pointer_event_name,
                        coordinates,
                        button,
                        buttons,
                        &pointer,
                        None,
                        0,
                        move_time.map(|time| (coordinates, time)).into_iter(),
                    )
                {
                    inherit_pointer_input_timestamp(scope, event, &mut pointer_trigger);
                    if pointer_event_name == "pointerup" {
                        // A pointerup listener can release capture before the tap
                        // generates click. Keep the target used for this dispatch.
                        if tap.is_some_and(|candidate| candidate.id == point.id) {
                            tap_release = Some(TouchTapRelease {
                                position: touch.position,
                                target: pointer_handle,
                                captured: capture.is_some(),
                            });
                        }
                        unsafe { &mut *runtime_ptr }.notify_input_user_activation(pointer_handle);
                    }
                    let dispatched = dispatch_native_pointer_event(
                        scope,
                        runtime_ptr,
                        pointer_handle,
                        pointer_event_name,
                        event,
                        &pointer,
                    );
                    if event_name == "touchstart"
                        && !dispatched.allows_default()
                        && let Some(candidate) = &mut tap
                        && candidate.id == point.id
                    {
                        candidate.suppress_mouse = true;
                    }
                }
                if is_end {
                    release_pointer_capture_after_pointer_end(
                        scope,
                        runtime_ptr,
                        pointer_id,
                        InputEventCoordinates::from_root(point.x, point.y),
                        button,
                        buttons,
                        &pointer,
                        0,
                        &mut pointer_trigger,
                    );
                    touch.update_boundary(scope, runtime_ptr, None);
                    unsafe { &mut *runtime_ptr }.finish_touch_pointer_input(pointer_id);
                }
            }
            if unsafe { &*runtime_ptr }.layout_policy().is_realtime() {
                unsafe { &*runtime_ptr }.ensure_observable_layout()?;
            }
            let mut event_targets = Vec::new();
            for (_, contact, _) in &changed_points {
                if !event_targets.contains(&contact.target) {
                    event_targets.push(contact.target);
                }
            }
            for event_target in event_targets {
                let mut active_event_points = Vec::with_capacity(active_snapshot.len());
                for (id, point) in &active_snapshot {
                    let Some(point) = prepare_touch_point(
                        scope,
                        runtime_ptr,
                        *id,
                        *point,
                        event_target,
                        sampled.as_deref(),
                    ) else {
                        return Ok(input_dispatch_outcome(false));
                    };
                    active_event_points.push(point);
                }
                let mut changed_event_points = Vec::with_capacity(changed_points.len());
                for (point, contact, _) in &changed_points {
                    let Some(point) = prepare_touch_point(
                        scope,
                        runtime_ptr,
                        point.id,
                        *contact,
                        event_target,
                        sampled.as_deref(),
                    ) else {
                        return Ok(input_dispatch_outcome(false));
                    };
                    changed_event_points.push(point);
                }

                if let Some(event) = construct_touch_event_with_points(
                    scope,
                    event_name,
                    &active_event_points,
                    &changed_event_points,
                ) && !dispatch_public_event(scope, runtime_ptr, event_target, event)
                    .allows_default()
                {
                    tap = None;
                }
            }
            if event_name == "touchstart"
                && let [(_, _, Some(source))] = changed_points.as_slice()
                && let Some(candidate) = &mut tap
                && touch_tap_is_live(unsafe { &*runtime_ptr }, *candidate)
            {
                candidate.schedule_long_press(scope, unsafe { &mut *runtime_ptr }, *source);
            }
            if let Some(release) = tap_release
                && let Some(candidate) = tap.take()
            {
                let (outcome, click) =
                    dispatch_touch_tap_activation(scope, runtime_ptr, candidate, release)?;
                completed_tap = click;
                return Ok(outcome);
            }
            Ok(input_dispatch_outcome(true))
        });
        if is_end && result.is_err() {
            let mut host = self._context_host.borrow_mut();
            for (point, ..) in &changed_points {
                host.finish_touch_pointer_input(touch_pointer_id(point.id));
            }
        }
        let mut host = self._context_host.borrow_mut();
        if let Some(mut candidate) = tap.filter(|candidate| {
            self.active_touch_points.contains_key(&candidate.id)
                && touch_tap_document_is_live(&host, *candidate)
        }) {
            // Save the removal before a move updates the pointer boundary.
            // Touch.target itself stays on the original contact throughout.
            if event_name == "touchstart"
                && let BoundaryOrigin::RemovedChildOf(parent) =
                    host.pointer_origin(touch_pointer_id(candidate.id))
            {
                candidate.removed_from = Some(parent.handle);
            }
            host.touch_tap = Some(TouchTapState::Pending(candidate));
        } else {
            host.clear_touch_tap();
            host.touch_tap = completed_tap;
        }
        result
    }

    pub(crate) fn dispatch_drag_event_at_point(
        &mut self,
        x: f64,
        y: f64,
        event_name: &str,
        data: RendererDragData,
        modifiers: u8,
    ) -> Result<RendererInputDispatchOutcome> {
        if matches!(event_name, "dragleave" | "dragcancel") {
            let result = self
                .finish_active_drag(DragFinishReason::Canceled, modifiers)
                .map(|()| input_dispatch_outcome(true));
            return self.finish_input_event_dispatch_turn(result);
        }
        let hit = observable_input_hit_test(
            &self._context_host.borrow(),
            self.document_runtime.document_handle(),
            moli_layout::LayoutPoint::new(x as f32, y as f32),
        )?;
        let target = hit.map(|hit| hit.handle);
        let local = hit.map(|hit| {
            hit.root_to_frame
                .map_point(moli_layout::LayoutPoint::new(x as f32, y as f32))
        });
        let coordinates = local
            .map(|point| {
                InputEventCoordinates::from_root(x, y)
                    .with_client(f64::from(point.x), f64::from(point.y))
            })
            .unwrap_or_else(|| InputEventCoordinates::from_root(x, y));
        let active = &mut self.active_drag_session as *mut Option<ActiveDragSession>;
        // A finished/canceled session cannot be recreated by a late drop.
        let result = self.with_default_context_scope(|scope, runtime_ptr| {
            // SAFETY: the callback runs synchronously while ScriptVm is
            // exclusively borrowed, without any other access to this field.
            let active = unsafe { &mut *active };
            if active.is_none() {
                if event_name != "dragenter" || target.is_none() {
                    return Ok(input_dispatch_outcome(false));
                }
                let Some(data_store) =
                    crate::context_bootstrap::create_external_drag_data_store(scope, &data)
                else {
                    return Ok(input_dispatch_outcome(false));
                };
                *active = Some(ActiveDragSession {
                    data_store,
                    source_transfer: None,
                    drop_effect: "none".to_owned(),
                    drop_allowed: false,
                    source: None,
                    intercepted: false,
                    target: None,
                    only_drag_over_next: false,
                    coordinates,
                    modifiers,
                });
            } else if event_name == "dragenter"
                && crate::context_bootstrap::replace_drag_data_store_contents(
                    scope,
                    &active.as_ref().expect("active drag").data_store,
                    &data,
                )
                .is_none()
            {
                return Ok(input_dispatch_outcome(false));
            }
            let session = active.as_mut().expect("drag session initialized");
            if matches!(event_name, "dragover" | "drop") {
                // Chromium's over command replaces only the operation mask;
                // its items are ignored. Drop's pre-over also uses the cached
                // enter payload, with the new command's source operation mask.
                crate::context_bootstrap::update_drag_data_store_operations_mask(
                    scope,
                    &session.data_store,
                    data.drag_operations_mask,
                );
            }
            if matches!(event_name, "dragenter" | "dragover" | "drop") {
                update_drag_target(scope, runtime_ptr, session, target, coordinates, modifiers);
            }
            if event_name == "drop" {
                // Empty data is an explicit replacement too. Import it only
                // after the pre-over, before exposing the new drop view.
                let reason = if crate::context_bootstrap::replace_drag_data_store_contents(
                    scope,
                    &session.data_store,
                    &data,
                )
                .is_some()
                {
                    drop_drag_target(scope, runtime_ptr, session, coordinates, modifiers)
                } else {
                    DragFinishReason::Rejected
                };
                finish_drag_session(scope, runtime_ptr, active, reason, coordinates, modifiers);
            }
            Ok(input_dispatch_outcome(target.is_some()))
        });
        self.finish_input_event_dispatch_turn(result)
    }

    pub(crate) fn clear_active_drag_data_transfer(&mut self) -> Result<()> {
        let modifiers = self
            .active_drag_session
            .as_ref()
            .map(|session| session.modifiers)
            .unwrap_or(0);
        let result = self.finish_active_drag(DragFinishReason::Canceled, modifiers);
        self.finish_input_event_dispatch_turn(result)
    }

    pub(crate) fn set_file_input_files(
        &mut self,
        handle: DomHandle,
        files: Vec<SelectedFile>,
        append: bool,
    ) -> Result<bool> {
        let result = self.with_default_context_scope(|scope, runtime_ptr| {
            let runtime = unsafe { &mut *runtime_ptr };
            let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
                return Ok(false);
            };
            if !element.is_html_input() || element.input_type() != InputType::File {
                return Ok(false);
            }
            let multiple =
                element.has_attribute("multiple") || element.has_attribute("webkitdirectory");
            if (append || files.len() > 1) && !multiple {
                return Ok(false);
            }

            let mut selected_files = if append {
                element.selected_files().to_vec()
            } else {
                Vec::new()
            };
            selected_files.extend(files);
            let changed = runtime.set_input_files(handle, selected_files.clone());
            if let Some(input) = node_wrapper_from_handle(scope, handle) {
                let _ = cache_input_files_from_selected_files(scope, input, &selected_files);
            }
            if changed {
                unsafe { &mut *runtime_ptr }.set_user_validity(handle, true);
                if let Some(event) = construct_simple_event(scope, "input", true, false, true) {
                    let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
                }
                if let Some(event) = construct_simple_event(scope, "change", true, false, false) {
                    let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
                }
            } else if let Some(event) = construct_simple_event(scope, "cancel", true, false, false)
            {
                let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
            }
            Ok(true)
        });
        self.finish_input_command_checkpoint(result)
    }

    pub(crate) fn insert_text_into_active_control(&mut self, text: &str) -> Result<bool> {
        let handle = self
            .document_runtime
            .active_element_handle()
            .or_else(|| self.document_runtime.document_focus_fallback_handle());
        let Some(handle) = handle else {
            return Ok(false);
        };

        let result = self.with_default_context_scope(|scope, runtime_ptr| {
            Ok(perform_text_input(
                scope,
                runtime_ptr,
                handle,
                text,
                TextEditInputType::InsertText,
                TextInputSource::InputMethod,
            ))
        });
        self.finish_input_command_checkpoint(result)
    }

    #[cfg(test)]
    pub(crate) fn dispatch_key_event(
        &mut self,
        event_name: &str,
        key: &str,
        code: &str,
        text: &str,
        modifiers: u8,
        auto_repeat: bool,
        should_insert_text: bool,
    ) -> Result<RendererInputDispatchOutcome> {
        self.dispatch_key_event_with_location(
            event_name,
            key,
            code,
            text,
            modifiers,
            auto_repeat,
            should_insert_text,
            0,
        )
    }

    pub(crate) fn dispatch_key_event_with_location(
        &mut self,
        event_name: &str,
        key: &str,
        code: &str,
        text: &str,
        modifiers: u8,
        auto_repeat: bool,
        should_insert_text: bool,
        location: u32,
    ) -> Result<RendererInputDispatchOutcome> {
        let action = if should_insert_text {
            KeyDefaultAction::InsertText(text)
        } else {
            KeyDefaultAction::Raw
        };
        self.dispatch_key_event_with_default(
            event_name,
            key,
            code,
            modifiers,
            auto_repeat,
            location,
            action,
        )
    }

    #[cfg(feature = "molio")]
    pub(crate) fn dispatch_viewport_clipboard_keydown(
        &mut self,
        key: &str,
        code: &str,
        modifiers: u8,
        repeat: bool,
    ) -> Result<RendererInputDispatchOutcome> {
        self.dispatch_key_event_with_default(
            "keydown",
            key,
            code,
            modifiers,
            repeat,
            0,
            KeyDefaultAction::ViewportClipboard,
        )
    }

    fn dispatch_key_event_with_default(
        &mut self,
        event_name: &str,
        key: &str,
        code: &str,
        modifiers: u8,
        auto_repeat: bool,
        location: u32,
        action: KeyDefaultAction<'_>,
    ) -> Result<RendererInputDispatchOutcome> {
        if self.active_drag_session.is_some() {
            if event_name == "keydown" && key == "Escape" {
                self.finish_active_drag(DragFinishReason::Canceled, modifiers)?;
            }
            return self.finish_input_event_dispatch_turn(Ok(input_dispatch_outcome(true)));
        }
        if event_name == "keypress" && self.suppress_next_keypress_after_canceled_raw_keydown {
            self.suppress_next_keypress_after_canceled_raw_keydown = false;
            return Ok(input_dispatch_outcome(false));
        }
        if matches!(event_name, "keydown" | "keyup") {
            self.suppress_next_keypress_after_canceled_raw_keydown = false;
            self._context_host
                .borrow_mut()
                .update_hover_modifiers(modifiers);
        }

        let _current_input_event = CurrentInputEventScope::enter(
            Rc::clone(&self._context_host),
            CurrentInputEvent::keyboard(key, modifiers),
        );
        let handle = self._context_host.borrow().keyboard_focus_target();
        let Some(handle) = handle else {
            return Ok(input_dispatch_outcome(false));
        };

        let key_lower = key.to_ascii_lowercase();
        let alt = modifiers & 1 == 1;
        let ctrl = modifiers & 2 == 2;
        let meta = modifiers & 4 == 4;
        let shift = modifiers & 8 == 8;
        let canceled_raw_keydown = Cell::new(false);

        let result = self.with_native_callback_scope(|scope, runtime_ptr| {
            let Some(event) = construct_keyboard_event(
                scope,
                event_name,
                key,
                code,
                alt,
                ctrl,
                meta,
                shift,
                auto_repeat,
                location,
            ) else {
                return Ok(input_dispatch_outcome(false));
            };
            let close_request_context = if event_name == "keydown" {
                let host = unsafe { &mut *runtime_ptr };
                let modifier = moli_webapi::events::modifiers::is_modifier_key(key);
                if !modifier && !alt && !ctrl && !meta {
                    host.set_pointer_focus(false);
                }
                if key_lower == "escape" {
                    host.owner_dispatch_scope_for_node(handle)
                        .and_then(|target| {
                            let owner = host.current_window_execution_context_owner(target)?;
                            host.window_execution_context(scope, owner, target)
                                .map(|(_, context)| context)
                        })
                } else {
                    if !modifier {
                        host.notify_input_user_activation(handle);
                    }
                    None
                }
            } else {
                None
            };
            let dispatched = dispatch_public_event(scope, runtime_ptr, handle, event);
            // The keyup listener still sees :active. Consume the press even
            // when keyup is canceled, and clear it before firing a click.
            if is_space_key(&key_lower) && matches!(event_name, "keydown" | "keyup") {
                let runtime = unsafe { &mut *runtime_ptr };
                let target = key_target_info(runtime, handle);
                let can_activate = dispatched.allows_default()
                    && (target.is_checkbox || target.is_button_like || target.is_radio)
                    && runtime.dom_host().active_element_handle() == Some(handle)
                    && !is_disabled_form_control(runtime, handle);
                if event_name == "keyup" {
                    let pressed = runtime.dom_host().space_pressed_control();
                    runtime.set_space_pressed_control(None);
                    if can_activate && pressed == Some(handle) {
                        return Ok(activate_handle_via_keyboard(
                            scope,
                            runtime_ptr,
                            handle,
                            modifiers,
                        ));
                    }
                } else if can_activate {
                    runtime.set_space_pressed_control(Some(handle));
                }
            }
            if !dispatched.allows_default() {
                if event_name == "keydown" && matches!(action, KeyDefaultAction::Raw) {
                    canceled_raw_keydown.set(true);
                }
                return Ok(input_dispatch_outcome(false));
            }

            if event_name == "keydown"
                && !ctrl
                && !meta
                && select_keydown(
                    scope,
                    runtime_ptr,
                    handle,
                    &key_lower,
                    InputModifiers::from_bits(modifiers),
                )
            {
                return Ok(input_dispatch_outcome(true));
            }
            if let Some(context) = close_request_context {
                crate::context_bootstrap::process_close_watchers(scope, context);
            }

            let (should_insert_text, text) = match action {
                KeyDefaultAction::Raw => (false, ""),
                KeyDefaultAction::InsertText(text) => (true, text),
                // The viewport runs the clipboard action once, after the keydown
                // checkpoint, using the live selection and platform clipboard.
                #[cfg(feature = "molio")]
                KeyDefaultAction::ViewportClipboard => return Ok(input_dispatch_outcome(true)),
            };

            // Combined keydown/text input includes a cancelable keypress before
            // editing. Callback cleanup checkpoints between native listeners;
            // an explicit char command must not emit keypress twice.
            if event_name == "keydown"
                && let Some(handled) =
                    perform_clipboard_key_default_action(scope, runtime_ptr, &key_lower, modifiers)
            {
                return Ok(input_dispatch_outcome(handled));
            }
            if event_name == "keydown"
                && let Some(handled) =
                    perform_history_shortcut(scope, runtime_ptr, &key_lower, modifiers)
            {
                return Ok(input_dispatch_outcome(handled));
            }
            if event_name == "keydown"
                && let Some(handled) =
                    perform_inline_style_shortcut(scope, runtime_ptr, &key_lower, modifiers)
            {
                return Ok(input_dispatch_outcome(handled));
            }
            if event_name == "keydown" && (ctrl || meta) && !alt && !shift && key_lower == "a" {
                let (document, _) = unsafe { &*runtime_ptr }.focused_document_and_element();
                return Ok(input_dispatch_outcome(select_all_in_document(
                    scope,
                    runtime_ptr,
                    document,
                )));
            }
            let handle = if event_name == "keydown" && should_insert_text && !text.is_empty() {
                // Like Blink's KeyboardEventManager, resolve focus again after
                // keydown listeners before targeting the character event.
                let runtime = unsafe { &*runtime_ptr };
                let Some(handle) = runtime.keyboard_focus_target() else {
                    return Ok(input_dispatch_outcome(false));
                };
                let Some(keypress) = construct_keyboard_event(
                    scope,
                    "keypress",
                    key,
                    code,
                    alt,
                    ctrl,
                    meta,
                    shift,
                    auto_repeat,
                    location,
                ) else {
                    return Ok(input_dispatch_outcome(false));
                };
                if !dispatch_public_event(scope, runtime_ptr, handle, keypress).allows_default() {
                    return Ok(input_dispatch_outcome(false));
                }
                handle
            } else {
                handle
            };

            let runtime = unsafe { &mut *runtime_ptr };
            let target = key_target_info(runtime, handle);

            let is_enter_key = key_lower == "enter" || (should_insert_text && text == "\r");
            if is_enter_key {
                let is_character_phase =
                    should_insert_text && matches!(event_name, "keydown" | "keypress");
                if target.is_textarea && is_character_phase {
                    return Ok(input_dispatch_outcome(perform_text_input(
                        scope,
                        runtime_ptr,
                        handle,
                        "\n",
                        TextEditInputType::InsertLineBreak,
                        TextInputSource::Keyboard,
                    )));
                }
                if is_character_phase
                    && let Some(outcome) = perform_implicit_submission_from_control(
                        scope,
                        runtime_ptr,
                        handle,
                        modifiers,
                    )
                {
                    return Ok(outcome);
                }
                if is_character_phase
                    && let Some(editing_host) = editing_host_for_input(runtime, handle)
                {
                    let plaintext = is_plaintext_editing_host(runtime, editing_host);
                    return Ok(input_dispatch_outcome(perform_text_input(
                        scope,
                        runtime_ptr,
                        handle,
                        "\n",
                        if shift || plaintext {
                            TextEditInputType::InsertLineBreak
                        } else {
                            TextEditInputType::InsertParagraph
                        },
                        TextInputSource::Keyboard,
                    )));
                }
                if event_name == "keydown" && (target.is_button_like || target.is_anchor_like) {
                    return Ok(activate_handle_via_keyboard(
                        scope,
                        runtime_ptr,
                        handle,
                        modifiers,
                    ));
                }
            }

            if should_insert_text {
                // Space activates the focused button or main summary on keyup.
                // A nested editing host is a separate keyboard target.
                if text.is_empty()
                    || (text == " " && target.is_button_like && is_space_key(&key_lower))
                {
                    return Ok(input_dispatch_outcome(true));
                }
                if !alt && !ctrl && !meta {
                    if target.is_select
                        && !is_disabled_form_control(runtime, handle)
                        && let Some(option) = runtime.select_type_ahead_target(handle, text)
                    {
                        if runtime.dom_host().open_select_picker() == Some(handle)
                            && runtime.uses_base_select_picker(handle)
                        {
                            PageScriptHost::focus_type_ahead_match(scope, runtime_ptr, option);
                        } else {
                            pick_select_option_from_keyboard(scope, runtime_ptr, handle, option);
                        }
                        return Ok(input_dispatch_outcome(true));
                    }
                    if let Some(select) = runtime.focusable_option_select(handle)
                        && is_focusable(runtime, handle)
                        && let Some(option) = runtime.select_type_ahead_target(select, text)
                    {
                        PageScriptHost::focus_type_ahead_match(scope, runtime_ptr, option);
                        return Ok(input_dispatch_outcome(true));
                    }
                    if let Some(item) = runtime.menu_type_ahead_target(handle, text) {
                        PageScriptHost::focus_type_ahead_match(scope, runtime_ptr, item);
                        return Ok(input_dispatch_outcome(true));
                    }
                }
                if target.is_text_control || editing_host_for_input(runtime, handle).is_some() {
                    return Ok(input_dispatch_outcome(perform_text_input(
                        scope,
                        runtime_ptr,
                        handle,
                        text,
                        TextEditInputType::InsertText,
                        TextInputSource::Keyboard,
                    )));
                }
                return Ok(input_dispatch_outcome(true));
            }

            if event_name != "keydown" {
                return Ok(input_dispatch_outcome(true));
            }

            if target.is_radio
                && matches!(
                    key_lower.as_str(),
                    "arrowdown"
                        | "down"
                        | "arrowright"
                        | "right"
                        | "arrowup"
                        | "up"
                        | "arrowleft"
                        | "left"
                )
            {
                let radios = radio_group_members(runtime, handle);
                if radios.is_empty() {
                    return Ok(input_dispatch_outcome(true));
                }
                let current_index = radios.iter().position(|candidate| *candidate == handle);
                let delta = if matches!(
                    key_lower.as_str(),
                    "arrowdown" | "down" | "arrowright" | "right"
                ) {
                    1usize
                } else {
                    radios.len() - 1
                };
                let next_index = current_index
                    .map(|index| (index + delta) % radios.len())
                    .unwrap_or(0);
                let next_handle = radios[next_index];
                let already_checked = runtime
                    .dom_host()
                    .node(next_handle)
                    .and_then(Node::as_element)
                    .is_some_and(|element| element.checked());
                if !already_checked {
                    let _ = runtime.set_checked_state(scope, runtime_ptr, next_handle, true);
                    runtime.set_user_validity(next_handle, true);
                    if let Some(event) = construct_simple_event(scope, "input", true, false, true) {
                        let _ = dispatch_public_event(scope, runtime_ptr, next_handle, event);
                    }
                    if let Some(event) = construct_simple_event(scope, "change", true, false, false)
                    {
                        let _ = dispatch_public_event(scope, runtime_ptr, next_handle, event);
                    }
                }
                update_focus(scope, runtime_ptr, Some(next_handle));
                return Ok(input_dispatch_outcome(true));
            }

            let step_direction = match key_lower.as_str() {
                "arrowdown" | "down" => Some(InputStepDirection::Down),
                "arrowup" | "up" => Some(InputStepDirection::Up),
                _ => None,
            };
            if target.is_number
                && let Some(direction) = step_direction
            {
                return Ok(input_dispatch_outcome(perform_number_input_step(
                    scope,
                    runtime_ptr,
                    handle,
                    direction,
                )));
            }

            if target.is_text_control && matches!(key_lower.as_str(), "backspace" | "delete") {
                return Ok(input_dispatch_outcome(replace_text_control_selection(
                    scope,
                    runtime_ptr,
                    handle,
                    "",
                    if key_lower == "backspace" {
                        TextEditInputType::DeleteContentBackward
                    } else {
                        TextEditInputType::DeleteContentForward
                    },
                )));
            }

            if matches!(key_lower.as_str(), "backspace" | "delete")
                && let Some(editing_host) = editing_host_for_input(runtime, handle)
            {
                // A selection is removed as-is even with the word modifier.
                let word_modifier = if cfg!(target_os = "macos") { 1 } else { 2 };
                let by_word = modifiers == word_modifier
                    && runtime
                        .dom_host()
                        .owner_document_handle(editing_host)
                        .and_then(|document| runtime.document_selection_range(document))
                        .is_some_and(|selection| selection.start == selection.end);
                return Ok(input_dispatch_outcome(replace_contenteditable_selection(
                    scope,
                    runtime_ptr,
                    editing_host,
                    "",
                    TextEditInputType::deletion(key_lower == "delete", by_word),
                )));
            }

            if !alt
                && !ctrl
                && !meta
                && !target.is_text_control
                && matches!(
                    key_lower.as_str(),
                    "arrowleft" | "left" | "arrowright" | "right" | "home" | "end"
                )
                && update_editing_selection_for_keyboard(
                    scope,
                    runtime_ptr,
                    handle,
                    &key_lower,
                    shift,
                )
                .is_some()
            {
                return Ok(input_dispatch_outcome(true));
            }

            if target.is_text_control {
                text_control_selection::move_text_control_selection(
                    scope,
                    runtime_ptr,
                    handle,
                    &key_lower,
                    InputModifiers::from_bits(modifiers),
                );
            }

            Ok(input_dispatch_outcome(true))
        });
        if canceled_raw_keydown.get() {
            self.suppress_next_keypress_after_canceled_raw_keydown = true;
        }
        self.finish_input_event_dispatch_turn(result)
    }
}
