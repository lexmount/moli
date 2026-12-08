use anyhow::Result;
use moli_file_api::data_transfer::{
    drag_operations_mask_from_effect_allowed, drop_effect_allowed_by_effect_allowed,
    preferred_drop_effect_from_mask,
};
use moli_layout::{LayoutPoint, LayoutTransform2D};
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

#[cfg(feature = "ace-protocol")]
mod ace_page_tasks;
#[cfg(feature = "molio")]
mod cursor;
mod drag_source;
mod mouse_boundary;
mod touch_tap;
mod wheel;
use drag_source::dispatch_drag_source_event;
use mouse_boundary::dispatch_mouse_boundary_events;
use touch_tap::dispatch_touch_tap_activation;

use super::input_dispatch_outcome;
use super::input_helpers::{
    HoverBoundary, HoverTarget, InputTargetPath, MouseFrameCapture, MouseFrameCaptureOwner,
    mouse_button_mask, single_changed_mouse_button,
};
use super::inspector::{
    current_selection_state, is_space_key, key_target_info, option_is_disabled, radio_group_members,
};
use super::{
    ActiveDragSession, ActiveScrollbarDrag, ActiveTouchPoint, PendingDragGesture, PendingTouchTap,
    ScriptVm,
};
use crate::context_bootstrap::DragDataStoreMode;
use crate::document_runtime::DomHandle;
use crate::dom::{
    forms::InputType,
    native::{ContentEditableState, Node, SelectedFile},
};
use crate::native_bridge::element::{
    InputEventCoordinates, InputHit, InputHitTestMode, InputHitTestPolicy, InputSurfaceHit,
    NodePublicEventDispatchOutcome, TextEditInputType, TextInputSource, TouchEventPoint,
    WheelScrollTarget, activate_handle_after_pointer_release, activate_handle_after_touch_release,
    activate_handle_via_keyboard, cache_input_files_from_selected_files,
    captured_frame_input_surface_hit_test, construct_activation_pointer_event,
    construct_drag_event_with_related_target, construct_keyboard_event,
    construct_mouse_event_with_detail_for_target,
    construct_mouse_event_with_related_target_for_target,
    construct_pointer_event_with_related_target_for_target, construct_simple_event,
    construct_touch_event_with_points, construct_wheel_event_for_target,
    contenteditable_editing_host, dispatch_public_event, drag_start_frame_input_surface_hit_test,
    draggable_source_at_point, input_surface_hit_test, is_disabled_form_control,
    light_dismiss_dialogs_for_pointer_event, light_dismiss_popovers_for_pointer_event,
    observable_input_hit_test, perform_auxiliary_link_default_action,
    perform_clipboard_key_default_action, perform_drop_default_action,
    perform_implicit_submission_from_control, perform_latched_wheel_scroll_default_action,
    perform_mouse_focus_default_action, perform_scrollbar_scroll_default_action,
    perform_text_input, perform_wheel_scroll_default_action, replace_contenteditable_selection,
    replace_text_control_selection, select_contenteditable_contents,
    text_control_set_selection_range_internal,
    text_control_set_selection_range_with_direction_internal, text_control_value, update_focus,
};
use crate::native_bridge::{
    CurrentInputEvent, CurrentInputEventScope, MouseReleaseFollowUp, PageScriptHost,
    PointerCaptureDispatchEvent, PublishedFrameGeometry,
};
use crate::runtime::{
    RendererDragData, RendererInputDispatchOutcome, RendererInterceptedDrag,
    RendererPointerEventProperties, RendererTouchPoint, RendererWheelDispatchOutcome,
};
use crate::util::{
    node_wrapper_from_handle, utf16_len, utf16_next_scalar_boundary,
    utf16_previous_scalar_boundary, utf16_scalar_boundary_at_or_after, utf16_units,
};
#[cfg(feature = "molio")]
use crate::{
    host::EventTargetHandle,
    native_bridge::{OwnerDispatchScope, WindowDocumentTaskTarget},
};

fn related_target_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: Option<DomHandle>,
) -> Option<v8::Local<'s, v8::Value>> {
    node_wrapper_from_handle(scope, handle?).map(Into::into)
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
        }
    }

    fn for_target(
        self,
        runtime: &PageScriptHost,
        target: DomHandle,
        fallback_sample: Option<&PublishedFrameGeometry>,
    ) -> InputEventCoordinates {
        let transform = runtime
            .dom_host()
            .owner_document_handle(target)
            .and_then(|document| runtime.input_frame_transform(document, fallback_sample));
        self.coordinates(transform)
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
    let candidate = draggable_source_at_point(runtime, gesture.document, point)
        .ok()?
        .map(|handle| {
            let source_attribute =
                host.node(handle)
                    .and_then(Node::as_element)
                    .and_then(|element| {
                        if element.is_html_element("img") {
                            Some("src")
                        } else if element.is_html_element("a")
                            && element.has_attribute_ns("", "href")
                        {
                            Some("href")
                        } else {
                            None
                        }
                    });
            (handle, source_attribute)
        });
    if candidate.is_none_or(|(_, attribute)| attribute != Some("src"))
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
    let (source, _) = candidate?;
    Some((
        source,
        super::native_drag_data::element_drag_data(runtime, source),
    ))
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

pub(crate) enum MouseDispatchCompletion {
    FinishTurn,
    DeferToBatch,
    #[cfg(feature = "molio")]
    FinishViewportTurn,
}

pub(crate) struct WheelDispatchOptions {
    pub(crate) button: i32,
    /// An omitted value retains the currently pressed buttons.
    pub(crate) buttons: Option<i32>,
    pub(crate) click_count: i32,
    pub(crate) pointer: RendererPointerEventProperties,
    pub(crate) intercept_drags: bool,
    pub(crate) completion: MouseDispatchCompletion,
}

impl Default for WheelDispatchOptions {
    fn default() -> Self {
        Self {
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
    runtime.dom_host().is_connected(tap.target)
        && runtime.dom_host().owner_document_handle(tap.target) == Some(tap.document)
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
    pointer_id: i32,
) -> NodePublicEventDispatchOutcome {
    // The native event recipient determines the pointer's active document. Authored
    // dispatchEvent() and compatibility mouse events must not change this identity.
    unsafe { &mut *runtime_ptr }.record_pointer_input_target(pointer_id, target);
    light_dismiss_popovers_for_pointer_event(scope, runtime_ptr, event_name, target);
    light_dismiss_dialogs_for_pointer_event(scope, runtime_ptr, event_name, target, event);
    dispatch_public_event(scope, runtime_ptr, target, event)
}

pub(super) fn dispatch_pointer_hover_boundary_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    boundary: &HoverBoundary,
    root_point: moli_layout::LayoutPoint,
    button: i32,
    buttons: i32,
    pointer: &RendererPointerEventProperties,
    modifiers: u8,
) {
    let point = boundary.root_to_frame.map_point(root_point);
    let x = f64::from(point.x);
    let y = f64::from(point.y);
    let (pointer_name, _) = boundary.kind.event_names();
    let related = related_target_value(scope, boundary.related);
    if let Some(event) = construct_pointer_event_with_related_target_for_target(
        scope,
        runtime_ptr,
        boundary.handle,
        pointer_name,
        InputEventCoordinates::from_root(f64::from(root_point.x), f64::from(root_point.y))
            .with_client(x, y),
        button,
        buttons,
        pointer,
        related,
        modifiers,
    ) {
        let _ = dispatch_native_pointer_event(
            scope,
            runtime_ptr,
            boundary.handle,
            pointer_name,
            event,
            pointer.pointer_id,
        );
    }
}

fn dispatch_mouse_hover_boundary_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    boundary: &HoverBoundary,
    root_point: moli_layout::LayoutPoint,
    button: i32,
    buttons: i32,
    modifiers: u8,
) {
    let point = boundary.root_to_frame.map_point(root_point);
    let x = f64::from(point.x);
    let y = f64::from(point.y);
    let (_, mouse_name) = boundary.kind.event_names();
    let related = related_target_value(scope, boundary.related);
    if let Some(event) = construct_mouse_event_with_related_target_for_target(
        scope,
        runtime_ptr,
        boundary.handle,
        mouse_name,
        InputEventCoordinates::from_root(f64::from(root_point.x), f64::from(root_point.y))
            .with_client(x, y),
        button,
        buttons,
        related,
        modifiers,
    ) {
        let _ = dispatch_public_event(scope, runtime_ptr, boundary.handle, event);
    }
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
                pointer_id,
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
                    pointer_id,
                );
            }
        }
    }
}

/// One hovering input carries root coordinates and pointer attributes through
/// capture changes; each recipient maps them into its own document.
#[derive(Clone, Copy)]
struct HoveringPointerInput<'a> {
    root_point: moli_layout::LayoutPoint,
    button: i32,
    buttons: i32,
    pointer: &'a RendererPointerEventProperties,
    modifiers: u8,
}

impl HoveringPointerInput<'_> {
    fn update_pointer_hover(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut crate::native_bridge::PageScriptHost,
        previous: &mut Option<HoverTarget>,
        current: Option<HoverTarget>,
        style_handle: Option<DomHandle>,
    ) {
        let boundaries = HoverTarget::boundaries(previous.as_ref(), current.as_ref());
        unsafe { &mut *runtime_ptr }.set_hovered_element_for_input(style_handle);
        *previous = current;
        for boundary in boundaries {
            dispatch_pointer_hover_boundary_event(
                scope,
                runtime_ptr,
                &boundary,
                self.root_point,
                self.button,
                self.buttons,
                self.pointer,
                self.modifiers,
            );
        }
    }

    fn update_mouse_hover(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut crate::native_bridge::PageScriptHost,
        previous: &mut Option<HoverTarget>,
        current: Option<HoverTarget>,
    ) {
        let boundaries = HoverTarget::boundaries(previous.as_ref(), current.as_ref());
        *previous = current;
        for boundary in boundaries {
            dispatch_mouse_hover_boundary_event(
                scope,
                runtime_ptr,
                &boundary,
                self.root_point,
                self.button,
                self.buttons,
                self.modifiers,
            );
        }
    }

    /// Enter the capturing element before `gotpointercapture`; deliver
    /// `lostpointercapture` before returning to hit testing on release.
    fn dispatch_capture_events<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        runtime_ptr: *mut crate::native_bridge::PageScriptHost,
        hover: &mut Option<HoverTarget>,
        events: &[PointerCaptureDispatchEvent],
        surface_hit: InputSurfaceHit,
        trigger: &mut Option<v8::Local<'s, v8::Object>>,
    ) {
        let hit = surface_hit.input;
        for event in events {
            let target =
                HoverTarget::for_input(unsafe { &*runtime_ptr }, event.target, hit, hover.as_ref());
            let point = target.root_to_frame.map_point(self.root_point);
            if event.pending.is_some_and(|capture| {
                unsafe { &*runtime_ptr }.pointer_capture_target_is_current(capture)
            }) {
                self.update_pointer_hover(
                    scope,
                    runtime_ptr,
                    hover,
                    Some(target),
                    Some(event.target),
                );
            }
            dispatch_pointer_capture_events(
                scope,
                runtime_ptr,
                self.pointer.pointer_id,
                std::slice::from_ref(event),
                InputEventCoordinates::from_root(
                    f64::from(self.root_point.x),
                    f64::from(self.root_point.y),
                )
                .with_client(f64::from(point.x), f64::from(point.y)),
                self.button,
                self.buttons,
                self.pointer,
                self.modifiers,
                trigger,
            );
        }
        let capture =
            unsafe { &*runtime_ptr }.active_pointer_capture_target(self.pointer.pointer_id);
        let current = capture.or(hit.map(|hit| hit.handle)).map(|handle| {
            HoverTarget::for_input(unsafe { &*runtime_ptr }, handle, hit, hover.as_ref())
        });
        self.update_pointer_hover(
            scope,
            runtime_ptr,
            hover,
            current,
            capture.or_else(|| surface_hit.hover_source()),
        );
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

fn dispatch_drag_pointer_suppression_boundaries(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    target: DomHandle,
    coordinates: InputEventCoordinates,
    pointer: &RendererPointerEventProperties,
    modifiers: u8,
) {
    if !unsafe { &*runtime_ptr }.dom_host().is_connected(target) {
        return;
    }
    if let Some(event) = construct_pointer_event_with_related_target_for_target(
        scope,
        runtime_ptr,
        target,
        "pointerout",
        coordinates,
        -1,
        0,
        pointer,
        None,
        modifiers,
    ) {
        let _ = dispatch_public_event(scope, runtime_ptr, target, event);
    }
    // Like Blink's boundary dispatcher, freeze the flat ancestor chain after
    // pointerout, then send the non-bubbling leaves from child to parent.
    let ancestors = {
        let dom = unsafe { &*runtime_ptr }.dom_host();
        if dom.is_connected(target) {
            std::iter::successors(Some(target), |node| dom.flat_tree_parent(*node))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    };
    for ancestor in ancestors {
        if let Some(event) = construct_pointer_event_with_related_target_for_target(
            scope,
            runtime_ptr,
            ancestor,
            "pointerleave",
            coordinates,
            -1,
            0,
            pointer,
            None,
            modifiers,
        ) {
            let _ = dispatch_public_event(scope, runtime_ptr, ancestor, event);
        }
    }
}

fn dispatch_touch_pointer_boundary_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    previous: Option<DomHandle>,
    current: Option<DomHandle>,
    x: f64,
    y: f64,
    button: i32,
    buttons: i32,
    pointer: &RendererPointerEventProperties,
) {
    if previous == current {
        return;
    }
    if let Some(previous_handle) = previous {
        let related_target = related_target_value(scope, current);
        if let Some(event) = construct_pointer_event_with_related_target_for_target(
            scope,
            runtime_ptr,
            previous_handle,
            "pointerout",
            InputPosition::headless(x, y).for_target(
                unsafe { &*runtime_ptr },
                previous_handle,
                None,
            ),
            button,
            buttons,
            pointer,
            related_target,
            0,
        ) {
            let _ = dispatch_native_pointer_event(
                scope,
                runtime_ptr,
                previous_handle,
                "pointerout",
                event,
                pointer.pointer_id,
            );
        }
        let related_target = related_target_value(scope, current);
        if let Some(event) = construct_pointer_event_with_related_target_for_target(
            scope,
            runtime_ptr,
            previous_handle,
            "pointerleave",
            InputPosition::headless(x, y).for_target(
                unsafe { &*runtime_ptr },
                previous_handle,
                None,
            ),
            button,
            buttons,
            pointer,
            related_target,
            0,
        ) {
            let _ = dispatch_native_pointer_event(
                scope,
                runtime_ptr,
                previous_handle,
                "pointerleave",
                event,
                pointer.pointer_id,
            );
        }
    }
    if let Some(current_handle) = current {
        let related_target = related_target_value(scope, previous);
        if let Some(event) = construct_pointer_event_with_related_target_for_target(
            scope,
            runtime_ptr,
            current_handle,
            "pointerover",
            InputPosition::headless(x, y).for_target(
                unsafe { &*runtime_ptr },
                current_handle,
                None,
            ),
            button,
            buttons,
            pointer,
            related_target,
            0,
        ) {
            let _ = dispatch_native_pointer_event(
                scope,
                runtime_ptr,
                current_handle,
                "pointerover",
                event,
                pointer.pointer_id,
            );
        }
        let related_target = related_target_value(scope, previous);
        if let Some(event) = construct_pointer_event_with_related_target_for_target(
            scope,
            runtime_ptr,
            current_handle,
            "pointerenter",
            InputPosition::headless(x, y).for_target(
                unsafe { &*runtime_ptr },
                current_handle,
                None,
            ),
            button,
            buttons,
            pointer,
            related_target,
            0,
        ) {
            let _ = dispatch_native_pointer_event(
                scope,
                runtime_ptr,
                current_handle,
                "pointerenter",
                event,
                pointer.pointer_id,
            );
        }
    }
}

fn prepare_touch_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    identifier: i32,
    position: InputPosition,
    handle: DomHandle,
    event_target: DomHandle,
    sampled: Option<&PublishedFrameGeometry>,
) -> Option<TouchEventPoint<'s>> {
    let runtime = unsafe { &mut *runtime_ptr };
    let coordinates = position.for_target(runtime, handle, sampled);
    let dom = runtime.dom_host();
    let (scroll_x, scroll_y) = dom
        .owner_document_handle(handle)
        .and_then(|document| dom.dom().document_element_handle_for_document(document))
        .and_then(|root| dom.node(root)?.as_element())
        .map_or((0.0, 0.0), |element| {
            (element.scroll_left(), element.scroll_top())
        });
    let target = runtime
        .native_bridge_mut()
        .wrap_handle(scope, runtime_ptr, handle)?;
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
            Ok(crate::context_bootstrap::viewport_edit::selected_viewport_text(scope, host))
        })
    }

    pub(crate) fn viewport_editor_snapshot(
        &mut self,
        editing: &crate::context_bootstrap::viewport_edit::ViewportEditing,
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
        editing: &mut crate::context_bootstrap::viewport_edit::ViewportEditing,
        edit: crate::runtime::RendererViewportEdit,
    ) -> Result<bool> {
        let result =
            self.with_default_context_scope(|scope, host| Ok(editing.apply(scope, host, edit)));
        self.finish_input_command_checkpoint(result)
    }
}

impl ScriptVm {
    /// Native keyboard delivery has no outer JavaScript invocation. Checkpoint
    /// when each outermost callback returns, including between listeners and
    /// before defaults. Nested dispatchEvent() stays inside its calling script.
    fn with_native_keyboard_event_scope<T>(
        &mut self,
        operation: impl FnOnce(&mut v8::PinScope<'_, '_>, *mut PageScriptHost) -> Result<T>,
    ) -> Result<T> {
        self.with_default_context_scope(|scope, host_ptr| {
            moli_v8_util::with_microtasks_policy(scope, v8::MicrotasksPolicy::Scoped, |scope| {
                operation(scope, host_ptr)
            })
        })
    }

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
        pointer: RendererPointerEventProperties,
        modifiers: u8,
        intercept_drags: bool,
        completion: MouseDispatchCompletion,
    ) -> Result<RendererInputDispatchOutcome> {
        if event_name == "wheel" {
            return self.dispatch_direct_wheel(
                (x, y),
                (delta_x, delta_y),
                modifiers,
                WheelDispatchOptions {
                    button,
                    buttons,
                    click_count,
                    pointer,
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
        pointer: RendererPointerEventProperties,
        modifiers: u8,
        intercept_drags: bool,
        completion: MouseDispatchCompletion,
        wheel: Option<(InputSurfaceHit, crate::wheel_input::PreparedWheel)>,
    ) -> Result<RendererInputDispatchOutcome> {
        let (surface_hit, prepared_wheel) = if let Some((hit, prepared)) = wheel {
            (hit, Some(prepared))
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
                    pointer.pointer_id,
                    capture_main_frame,
                )?,
                None,
            )
        };
        let wheel_cancelable = prepared_wheel.as_ref().is_none_or(|wheel| wheel.cancelable);
        let wheel_scroll_target = prepared_wheel
            .as_ref()
            .and_then(|wheel| wheel.scroll_target.as_ref());
        let prepared =
            self.prepare_mouse_input_dispatch(event_name, button, buttons, pointer.pointer_id);
        let released_all = event_name == "mouseup" && prepared.buttons == 0;
        let idle_move = event_name == "mousemove" && prepared.buttons == 0;
        if released_all || idle_move {
            let mut host = self._context_host.borrow_mut();
            if host.pointer_is_known(pointer.pointer_id) {
                host.update_pointer_input(pointer.pointer_id, 0);
            }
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
        let pointer = RendererPointerEventProperties::default();
        let pointer_id = pointer.pointer_id;
        self.mouse_frame_captures.remove(&pointer_id);
        let mut pointer_hover = self.hovered_pointers.remove(&pointer_id);
        self.pending_drag_gesture = None;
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
                        .mouse_event_target()
                        .or_else(|| runtime().mouse_press_target(released_button))
                        .filter(|target| runtime().dom_host().is_connected(*target))
                };
                let hover_input = HoveringPointerInput {
                    root_point: position.layout_point(),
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
                    runtime.update_pointer_input(pointer_id, 0);
                    runtime.process_pending_pointer_capture(pointer_id)
                };
                let mut trigger = None;
                hover_input.dispatch_capture_events(
                    scope,
                    runtime_ptr,
                    &mut pointer_hover,
                    &events,
                    surface,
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
                hover_input.update_pointer_hover(
                    scope,
                    runtime_ptr,
                    &mut pointer_hover,
                    None,
                    None,
                );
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
        if event_name == "mousedown" || event_name == "mouseup" || buttons & 1 == 0 {
            self.pending_drag_gesture = None;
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

    fn captured_mouse_frame_document(&self, capture: MouseFrameCapture) -> Option<DomHandle> {
        let host = self._context_host.borrow();
        let (frame, owner) = match capture.owner {
            MouseFrameCaptureOwner::Main(owner) => {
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
            if let Some(document) = self.captured_mouse_frame_document(capture) {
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
        if first_press && buttons.unwrap_or(mouse_button_mask(button)) != 0 {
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
        pointer: RendererPointerEventProperties,
        modifiers: u8,
        intercept_drags: bool,
        wheel_cancelable: bool,
        wheel_scroll_target: Option<&WheelScrollTarget>,
    ) -> Result<RendererInputDispatchOutcome> {
        let PreparedMouseInputDispatch {
            button,
            buttons,
            pointer_event_name,
        } = prepared;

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
        let pointer_id = pointer.pointer_id;
        let mut pending_pointer_capture_events = Vec::new();
        if pointer_event_name.is_some() {
            let mut context_host = self._context_host.borrow_mut();
            if event_name == "mousemove" && buttons == 0 {
                context_host.release_pending_pointer_capture_target(pointer_id);
            }
            context_host.update_pointer_input(pointer_id, buttons);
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
        // These owned snapshots cross synchronous JS callbacks without borrowing
        // ScriptVm fields or holding a context-host RefCell guard.
        let mut pointer_hover = self.hovered_pointers.remove(&pointer_id);
        let drag_cancel_target = pointer_hover.as_ref().map(|target| target.handle);
        let mut mouse_hover = self.hovered_mouse.take();
        let mut released_mouse_hover = None;
        let release_hit_path = (pointer_event_name == Some("pointerup"))
            .then(|| {
                hit.and_then(|hit| {
                    InputTargetPath::capture_composed(&self._context_host.borrow(), hit.handle)
                })
            })
            .flatten();
        if event_name == "mousemove" && buttons != 1 {
            self.pending_drag_gesture = None;
        }
        let drag_start =
            if event_name == "mousemove" && buttons == 1 && self.active_drag_session.is_none() {
                let gesture = self.pending_drag_gesture.filter(|gesture| {
                    let point = gesture.root_to_frame.map_point(root_point);
                    #[cfg(target_os = "macos")]
                    let threshold = 3.0;
                    #[cfg(not(target_os = "macos"))]
                    let threshold = 4.0;
                    (f64::from(point.x).floor() - gesture.x.floor()).abs() >= threshold
                        || (f64::from(point.y).floor() - gesture.y.floor()).abs() >= threshold
                });
                if let Some(gesture) = gesture {
                    // The gesture is consumed even if dragstart is canceled. A
                    // held button cannot start another drag until a fresh press.
                    self.pending_drag_gesture = None;
                    Some(gesture)
                } else {
                    None
                }
            } else {
                None
            };

        if event_name == "mousedown" && button >= 0 {
            let mut host = self._context_host.borrow_mut();
            host.clear_mouse_button_press(button);
            if let Some(handle) = capture_handle.or(hit_handle) {
                host.begin_mouse_press(handle, button);
                if button == 0
                    && buttons == 1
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
                    self.pending_drag_gesture = Some(PendingDragGesture {
                        document,
                        x: f64::from(point.x),
                        y: f64::from(point.y),
                        root_to_frame,
                    });
                }
            }
        }

        let active_drag_session: *mut Option<ActiveDragSession> = &mut self.active_drag_session;
        let intercepted_drag = Cell::new(None);
        let mouse_down_allows_drag = Cell::new(true);
        let native_drag_started = Cell::new(false);

        let mut suppress_compat_mouse_events = self.suppress_compat_mouse_events;
        if event_name == "mousemove" && buttons == 0 {
            suppress_compat_mouse_events = false;
        }

        let hover_input = HoveringPointerInput {
            root_point,
            button,
            buttons,
            pointer: &pointer,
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
            if tracks_mouse_hover_for_event(event_name) {
                hover_input.dispatch_capture_events(
                    scope,
                    runtime_ptr,
                    &mut pointer_hover,
                    &pending_pointer_capture_events,
                    surface_hit,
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
            let mut pointer_dispatch_target = HoverTarget::for_input(
                unsafe { &*runtime_ptr },
                handle,
                hit,
                pointer_hover.as_ref(),
            );
            if pointer_event_name.is_some() {
                unsafe { &mut *runtime_ptr }
                    .set_mouse_event_target(Some(pointer_dispatch_target.handle));
            }
            let raw_point = pointer_dispatch_target.root_to_frame.map_point(root_point);
            if event_name == "mousemove"
                && let Some(event) = construct_pointer_event_with_related_target_for_target(
                    scope,
                    runtime_ptr,
                    pointer_dispatch_target.handle,
                    "pointerrawupdate",
                    InputEventCoordinates::from_root(x, y)
                        .with_client(f64::from(raw_point.x), f64::from(raw_point.y)),
                    button,
                    buttons,
                    &pointer,
                    None,
                    modifiers,
                )
            {
                inherit_pointer_input_timestamp(scope, event, &mut pointer_trigger);
                let _ = dispatch_native_pointer_event(
                    scope,
                    runtime_ptr,
                    pointer_dispatch_target.handle,
                    "pointerrawupdate",
                    event,
                    pointer_id,
                );
                let post_raw_update_capture_events = {
                    let runtime = unsafe { &mut *runtime_ptr };
                    runtime.process_pending_pointer_capture(pointer_id)
                };
                hover_input.dispatch_capture_events(
                    scope,
                    runtime_ptr,
                    &mut pointer_hover,
                    &post_raw_update_capture_events,
                    surface_hit,
                    &mut pointer_trigger,
                );
                if let Some(target) = pointer_hover.as_ref() {
                    if target.handle != pointer_dispatch_target.handle {
                        unsafe { &mut *runtime_ptr }.set_mouse_event_target(Some(target.handle));
                    }
                    pointer_dispatch_target = target.clone();
                }
            }
            let pointer_dispatch_handle = pointer_dispatch_target.handle;
            let client_point = pointer_dispatch_target.root_to_frame.map_point(root_point);
            let client_x = f64::from(client_point.x);
            let client_y = f64::from(client_point.y);
            let coordinates =
                InputEventCoordinates::from_root(x, y).with_client(client_x, client_y);
            if tracks_mouse_hover_for_event(event_name) {
                hover_input.update_mouse_hover(
                    scope,
                    runtime_ptr,
                    &mut mouse_hover,
                    Some(pointer_dispatch_target.clone()),
                );
            }
            let pointer_was_captured = unsafe { &*runtime_ptr }
                .active_pointer_capture_target(pointer_id)
                .is_some();
            let captured_release = pointer_event_name == Some("pointerup") && pointer_was_captured;
            if let Some(pointer_event_name) = pointer_event_name
                && let Some(event) = construct_pointer_event_with_related_target_for_target(
                    scope,
                    runtime_ptr,
                    pointer_dispatch_handle,
                    pointer_event_name,
                    coordinates,
                    button,
                    buttons,
                    &pointer,
                    None,
                    modifiers,
                )
            {
                inherit_pointer_input_timestamp(scope, event, &mut pointer_trigger);
                if (pointer_event_name == "pointerdown" && pointer.pointer_type == "mouse")
                    || (pointer_event_name == "pointerup" && pointer.pointer_type != "mouse")
                {
                    unsafe { &mut *runtime_ptr }
                        .notify_close_watcher_input_activation(pointer_dispatch_handle);
                }
                let dispatched = dispatch_native_pointer_event(
                    scope,
                    runtime_ptr,
                    pointer_dispatch_handle,
                    pointer_event_name,
                    event,
                    pointer_id,
                );
                if pointer_event_name == "pointerdown" && !dispatched.allows_default() {
                    suppress_compat_mouse_events = true;
                    mouse_down_allows_drag.set(false);
                }
            }
            let suppress_current_mouse_event =
                suppress_compat_mouse_events && can_suppress_compat_mouse_event(event_name);
            let mouse_dispatch_handle = if pointer_event_name.is_some() {
                unsafe { &*runtime_ptr }.mouse_event_target()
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
                        mouse_coordinates,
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
                    if event_name == "mousedown" && pointer_event_name != Some("pointerdown") {
                        unsafe { &mut *runtime_ptr }
                            .notify_close_watcher_input_activation(mouse_dispatch_handle);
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
                    if event_name == "mousedown" && !dispatched.allows_default() {
                        mouse_down_allows_drag.set(false);
                    }
                    if event_name == "mousedown" && dispatched.allows_default() {
                        // Chromium transfers mouse focus only after the
                        // pointer/mouse down events have run and only when
                        // their default action was not canceled. Focus the
                        // actual hit target rather than a pointer-capture
                        // target retained from an earlier event.
                        perform_mouse_focus_default_action(
                            scope,
                            runtime_ptr,
                            hit_handle.unwrap_or(handle),
                        );
                    }
                }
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
                    &pointer,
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
                        &mut pointer_hover,
                        &[],
                        released_hit,
                        &mut pointer_trigger,
                    );
                    released_mouse_hover = Some(pointer_hover.clone());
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
                    unsafe { &mut *runtime_ptr }.clear_mouse_presses();
                    let cancel_target = unsafe { &*runtime_ptr }
                        .active_pointer_capture_target(pointer_id)
                        .or(drag_cancel_target)
                        .unwrap_or(drag_start_handle);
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
                    dispatch_drag_pointer_suppression_boundaries(
                        scope,
                        runtime_ptr,
                        cancel_target,
                        coordinates,
                        &cancel_pointer,
                        modifiers,
                    );
                    // Preserve ScriptVm's legacy mouse hover cache while
                    // marking this suppressed pointer stream as outside.
                    unsafe { &mut *runtime_ptr }.clear_mouse_input_state();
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
                        &pointer,
                    );
                    if click_count >= 2
                        && let Some(event) = construct_mouse_event_with_detail_for_target(
                            scope,
                            runtime_ptr,
                            click_target,
                            "dblclick",
                            coordinates,
                            click_count,
                            button,
                            buttons,
                            modifiers,
                        )
                    {
                        let _ = dispatch_public_event(scope, runtime_ptr, click_target, event);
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
                    if button == 2
                        && let Some(event) = construct_activation_pointer_event(
                            scope,
                            runtime_ptr,
                            handle,
                            "contextmenu",
                            coordinates,
                            0,
                            button,
                            buttons,
                            modifiers,
                            Some(&pointer),
                        )
                    {
                        let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
                    }
                    if let Some(click_target) = unsafe { &mut *runtime_ptr }
                        .take_mouse_click_target(
                            mouse_dispatch_handle.unwrap_or(pointer_dispatch_handle),
                            button,
                            captured_click_target,
                        )
                        && let Some(event) = construct_activation_pointer_event(
                            scope,
                            runtime_ptr,
                            click_target,
                            "auxclick",
                            coordinates,
                            click_count.max(1),
                            button,
                            buttons,
                            modifiers,
                            Some(&pointer),
                        )
                    {
                        let dispatched =
                            dispatch_public_event(scope, runtime_ptr, click_target, event);
                        if dispatched.allows_default() {
                            pending_download = perform_auxiliary_link_default_action(
                                scope,
                                runtime_ptr,
                                click_target,
                                button,
                                modifiers,
                                &pending_child_navigations_before_event,
                            );
                        }
                    }
                    return Ok(RendererInputDispatchOutcome {
                        handled: true,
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
        let release_result = if let Some(current) = released_mouse_hover {
            self.with_default_context_scope(|scope, runtime_ptr| {
                hover_input.update_mouse_hover(scope, runtime_ptr, &mut mouse_hover, current);
                Ok(())
            })
        } else {
            Ok(())
        };
        if let Some(target) = pointer_hover {
            self.hovered_pointers.insert(pointer_id, target);
        }
        self.hovered_mouse = mouse_hover;
        release_result?;
        if native_drag_started.get() {
            self.hovered_pointers.remove(&pointer_id);
            self.mouse_frame_captures.remove(&pointer_id);
        }
        self.suppress_compat_mouse_events = suppress_compat_mouse_events;
        if !mouse_down_allows_drag.get() {
            self.pending_drag_gesture = None;
            if matches!(
                self.mouse_frame_captures
                    .get(&pointer_id)
                    .map(|capture| capture.owner),
                Some(MouseFrameCaptureOwner::Main(_))
            ) {
                // A canceled pointerdown produces no compatibility mousedown
                // that could establish mouse capture in the main frame.
                self.mouse_frame_captures.remove(&pointer_id);
            }
        }
        result.map(|mut outcome| {
            outcome.intercepted_drag = intercepted_drag.take();
            outcome
        })
    }

    fn finish_active_drag(&mut self, reason: DragFinishReason, modifiers: u8) -> Result<()> {
        self.pending_drag_gesture = None;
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
            if let Some(element) = self
                ._context_host
                .borrow()
                .dom_host()
                .node(hit.source)
                .and_then(Node::as_element)
            {
                hit.scrollbar.current_offset = match hit.scrollbar.axis {
                    moli_layout::LayoutScrollbarAxis::Horizontal => element.scroll_left() as f32,
                    moli_layout::LayoutScrollbarAxis::Vertical => element.scroll_top() as f32,
                };
            }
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
            let hit_handle = observable_input_hit_test(
                &self._context_host.borrow(),
                self.document_runtime.document_handle(),
                moli_layout::LayoutPoint::new(point.x as f32, point.y as f32),
            )?
            .map(|hit| hit.handle);
            let previous = self.active_touch_points.get(&point.id).copied();
            let target = match event_name {
                "touchstart" if previous.is_none() => hit_handle,
                "touchmove" if previous.is_some_and(|p| p.x != point.x || p.y != point.y) => {
                    previous.map(|p| p.target)
                }
                "touchend" | "touchcancel" => previous.map(|p| p.target),
                _ => None,
            };
            if let Some(target) = target {
                let previous_contact = self.active_touch_points.get(&point.id).copied();
                changed_points.push((*point, target, previous_contact, hit_handle));
            }
        }
        if changed_points.is_empty() {
            return Ok(input_dispatch_outcome(false));
        }

        let mut tap = self.pending_touch_tap.take();
        if event_name == "touchstart"
            && was_empty
            && let [(point, target, ..)] = changed_points.as_slice()
            && let Some(document) = self
                ._context_host
                .borrow()
                .dom_host()
                .owner_document_handle(*target)
        {
            tap = Some(PendingTouchTap {
                id: point.id,
                target: *target,
                document,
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
                for (point, target, previous_contact, _) in &changed_points {
                    let is_primary = previous_contact
                        .map_or(self.active_touch_points.is_empty(), |contact| {
                            contact.is_primary
                        });
                    self.active_touch_points.insert(
                        point.id,
                        ActiveTouchPoint {
                            x: point.x,
                            y: point.y,
                            target: *target,
                            pointer_target: previous_contact
                                .and_then(|contact| contact.pointer_target),
                            is_primary,
                        },
                    );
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
        let mut mouse_hover = self.hovered_mouse.take();
        let mut pointer_targets = Vec::new();
        let document = self.document_runtime.document_handle();
        let sampled = self._context_host.borrow().published_frame_geometry();
        let result = self.with_default_context_scope(|scope, runtime_ptr| {
            for (point, target, previous_contact, _) in &changed_points {
                let pointer_id = touch_pointer_id(point.id);
                let is_primary = previous_contact
                    .map_or(was_empty && point.id == changed_points[0].0.id, |p| {
                        p.is_primary
                    });
                let pointer = touch_pointer_properties(event_name, pointer_id, is_primary);
                let runtime = move || unsafe { &*runtime_ptr };
                if runtime().layout_policy().is_realtime() {
                    runtime().ensure_observable_layout()?;
                }
                let mut pointer_trigger = None;
                let pending_capture_events = {
                    let runtime = unsafe { &mut *runtime_ptr };
                    runtime.update_pointer_input(pointer_id, buttons);
                    if event_name == "touchstart" {
                        // Implicit touch capture is installed before pointerdown.
                        runtime.record_pointer_input_target(pointer_id, *target);
                        runtime.set_pending_pointer_capture_target(pointer_id, *target);
                        Vec::new()
                    } else {
                        runtime.process_pending_pointer_capture(pointer_id)
                    }
                };
                dispatch_pointer_capture_events(
                    scope,
                    runtime_ptr,
                    pointer_id,
                    &pending_capture_events,
                    InputEventCoordinates::from_root(point.x, point.y),
                    button,
                    buttons,
                    &pointer,
                    0,
                    &mut pointer_trigger,
                );
                // Capture callbacks can disconnect the target or release capture.
                // Resolve the pointer destination afterwards; Touch.target stays fixed.
                let runtime = unsafe { &*runtime_ptr };
                let pointer_handle =
                    if let Some(captured) = runtime.active_pointer_capture_target(pointer_id) {
                        captured
                    } else if event_name == "touchstart" {
                        *target
                    } else {
                        observable_input_hit_test(
                            runtime,
                            document,
                            moli_layout::LayoutPoint::new(point.x as f32, point.y as f32),
                        )?
                        .map_or(*target, |hit| hit.handle)
                    };
                pointer_targets.push((point.id, pointer_handle));
                let previous_pointer = previous_contact.and_then(|p| p.pointer_target);
                if previous_pointer != Some(pointer_handle) {
                    dispatch_touch_pointer_boundary_events(
                        scope,
                        runtime_ptr,
                        previous_pointer,
                        Some(pointer_handle),
                        point.x,
                        point.y,
                        button,
                        buttons,
                        &pointer,
                    );
                }
                if let Some(pointer_event_name) = pointer_event_name
                    && let Some(event) = construct_pointer_event_with_related_target_for_target(
                        scope,
                        runtime_ptr,
                        pointer_handle,
                        pointer_event_name,
                        InputPosition::headless(point.x, point.y).for_target(
                            unsafe { &*runtime_ptr },
                            pointer_handle,
                            sampled.as_deref(),
                        ),
                        button,
                        buttons,
                        &pointer,
                        None,
                        0,
                    )
                {
                    inherit_pointer_input_timestamp(scope, event, &mut pointer_trigger);
                    if pointer_event_name == "pointerup" {
                        unsafe { &mut *runtime_ptr }
                            .notify_close_watcher_input_activation(pointer_handle);
                    }
                    let dispatched = dispatch_native_pointer_event(
                        scope,
                        runtime_ptr,
                        pointer_handle,
                        pointer_event_name,
                        event,
                        pointer_id,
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
                    dispatch_touch_pointer_boundary_events(
                        scope,
                        runtime_ptr,
                        Some(pointer_handle),
                        None,
                        point.x,
                        point.y,
                        button,
                        buttons,
                        &pointer,
                    );
                    unsafe { &mut *runtime_ptr }.finish_touch_pointer_input(pointer_id);
                }
            }
            if unsafe { &*runtime_ptr }.layout_policy().is_realtime() {
                unsafe { &*runtime_ptr }.ensure_observable_layout()?;
            }
            let mut event_targets = Vec::new();
            for (_, target, ..) in &changed_points {
                if !event_targets.contains(target) {
                    event_targets.push(*target);
                }
            }
            for event_target in event_targets {
                let mut active_event_points = Vec::with_capacity(active_snapshot.len());
                for (id, point) in &active_snapshot {
                    let Some(point) = prepare_touch_point(
                        scope,
                        runtime_ptr,
                        *id,
                        InputPosition::headless(point.x, point.y),
                        point.target,
                        event_target,
                        sampled.as_deref(),
                    ) else {
                        return Ok(input_dispatch_outcome(false));
                    };
                    active_event_points.push(point);
                }
                let mut changed_event_points = Vec::with_capacity(changed_points.len());
                for (point, target, ..) in &changed_points {
                    let Some(point) = prepare_touch_point(
                        scope,
                        runtime_ptr,
                        point.id,
                        InputPosition::headless(point.x, point.y),
                        *target,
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
            if event_name == "touchend"
                && let Some(candidate) = tap.take()
                && let Some((point, ..)) =
                    changed_points.iter().find(|(p, ..)| p.id == candidate.id)
            {
                let (outcome, _) = dispatch_touch_tap_activation(
                    scope,
                    runtime_ptr,
                    candidate,
                    point.x,
                    point.y,
                    &mut mouse_hover,
                )?;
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
        for (id, target) in pointer_targets {
            if let Some(contact) = self.active_touch_points.get_mut(&id) {
                contact.pointer_target = Some(target);
            }
        }
        self.pending_touch_tap = tap.filter(|candidate| {
            self.active_touch_points.contains_key(&candidate.id)
                && touch_tap_is_live(&self._context_host.borrow(), *candidate)
        });
        self.hovered_mouse = mouse_hover.filter(|target| {
            self._context_host
                .borrow()
                .dom_host()
                .is_connected(target.handle)
        });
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

        let result = self.with_native_keyboard_event_scope(|scope, runtime_ptr| {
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
                if key_lower == "escape" {
                    host.owner_dispatch_scope_for_node(handle)
                        .and_then(|target| {
                            let owner = host.current_window_execution_context_owner(target)?;
                            host.window_execution_context(scope, owner, target)
                                .map(|(_, context)| context)
                        })
                } else {
                    host.notify_close_watcher_input_activation(handle);
                    None
                }
            } else {
                None
            };
            let dispatched = dispatch_public_event(scope, runtime_ptr, handle, event);
            if !dispatched.allows_default() {
                if event_name == "keydown" && !should_insert_text {
                    canceled_raw_keydown.set(true);
                }
                return Ok(input_dispatch_outcome(false));
            }

            if let Some(context) = close_request_context {
                crate::context_bootstrap::process_close_watchers(scope, context);
            }

            // Combined keydown/text input includes a cancelable keypress before
            // editing. Callback cleanup checkpoints between native listeners;
            // an explicit char command must not emit keypress twice.
            if event_name == "keydown"
                && let Some(handled) =
                    perform_clipboard_key_default_action(scope, runtime_ptr, &key_lower, modifiers)
            {
                return Ok(input_dispatch_outcome(handled));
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
                    && let Some(editing_host) = contenteditable_editing_host(runtime, handle)
                {
                    let plaintext = runtime
                        .dom_host()
                        .node(editing_host)
                        .and_then(Node::as_element)
                        .is_some_and(|element| {
                            element.content_editable_state() == ContentEditableState::PlaintextOnly
                        });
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
                if text.is_empty() {
                    return Ok(input_dispatch_outcome(true));
                }
                if target.is_text_control || contenteditable_editing_host(runtime, handle).is_some()
                {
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

            if event_name == "keyup" && is_space_key(&key_lower) {
                if target.is_checkbox || target.is_button_like || target.is_radio {
                    return Ok(activate_handle_via_keyboard(
                        scope,
                        runtime_ptr,
                        handle,
                        modifiers,
                    ));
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

            if target.is_select
                && matches!(key_lower.as_str(), "arrowdown" | "down" | "arrowup" | "up")
            {
                let options = runtime.dom_host().select_option_elements(handle);
                if options.is_empty() {
                    return Ok(input_dispatch_outcome(true));
                }
                let current_index = options
                    .iter()
                    .position(|candidate| {
                        runtime
                            .dom_host()
                            .node(*candidate)
                            .and_then(Node::as_element)
                            .is_some_and(|element| element.selected())
                    })
                    .unwrap_or(0);
                let step: i32 = if matches!(key_lower.as_str(), "arrowdown" | "down") {
                    1
                } else {
                    -1
                };
                let mut next_index = current_index as i32;
                loop {
                    let candidate = next_index + step;
                    if candidate < 0 || candidate >= options.len() as i32 {
                        next_index = current_index as i32;
                        break;
                    }
                    next_index = candidate;
                    if !option_is_disabled(runtime, options[next_index as usize]) {
                        break;
                    }
                }
                if next_index as usize == current_index {
                    return Ok(input_dispatch_outcome(true));
                }
                for (index, option) in options.iter().copied().enumerate() {
                    let _ = runtime.set_selected_state(
                        scope,
                        runtime_ptr,
                        option,
                        index == next_index as usize,
                    );
                }
                let _ = runtime.set_select_explicit_none(scope, runtime_ptr, handle, false);
                runtime.set_user_validity(handle, true);
                if let Some(event) = construct_simple_event(scope, "input", true, false, true) {
                    let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
                }
                if let Some(event) = construct_simple_event(scope, "change", true, false, false) {
                    let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
                }
                return Ok(input_dispatch_outcome(true));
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

            if target.is_text_control && (ctrl || meta) && key_lower == "a" {
                let value_len = utf16_len(&text_control_value(runtime, handle)) as u32;
                let _ = text_control_set_selection_range_internal(
                    scope,
                    runtime_ptr,
                    handle,
                    0,
                    value_len,
                );
                return Ok(input_dispatch_outcome(true));
            }

            if (ctrl || meta)
                && key_lower == "a"
                && let Some(editing_host) = contenteditable_editing_host(runtime, handle)
            {
                return Ok(input_dispatch_outcome(select_contenteditable_contents(
                    scope,
                    runtime_ptr,
                    editing_host,
                )));
            }

            if matches!(key_lower.as_str(), "backspace" | "delete")
                && let Some(editing_host) = contenteditable_editing_host(runtime, handle)
            {
                return Ok(input_dispatch_outcome(replace_contenteditable_selection(
                    scope,
                    runtime_ptr,
                    editing_host,
                    "",
                    if key_lower == "backspace" {
                        TextEditInputType::DeleteContentBackward
                    } else {
                        TextEditInputType::DeleteContentForward
                    },
                )));
            }

            if target.is_text_control
                && matches!(
                    key_lower.as_str(),
                    "arrowleft" | "left" | "arrowright" | "right" | "home" | "end"
                )
            {
                let value_units = utf16_units(&text_control_value(runtime, handle));
                let value_len = value_units.len() as u32;
                let (start, end, direction) = current_selection_state(runtime, handle);
                let start = utf16_scalar_boundary_at_or_after(&value_units, start as usize) as u32;
                let end = utf16_scalar_boundary_at_or_after(&value_units, end as usize) as u32;
                if shift {
                    let (anchor, focus) = match direction.as_str() {
                        "backward" => (end, start),
                        "forward" => (start, end),
                        _ => (end, end),
                    };
                    let next_focus = match key_lower.as_str() {
                        "arrowleft" | "left" => {
                            utf16_previous_scalar_boundary(&value_units, focus as usize) as u32
                        }
                        "arrowright" | "right" => {
                            utf16_next_scalar_boundary(&value_units, focus as usize) as u32
                        }
                        "home" => 0,
                        "end" => value_len,
                        _ => focus,
                    };
                    if next_focus == focus
                        && matches!(
                            key_lower.as_str(),
                            "arrowleft" | "left" | "arrowright" | "right"
                        )
                    {
                        return Ok(input_dispatch_outcome(true));
                    }
                    let (next_start, next_end, next_direction) = if next_focus < anchor {
                        (next_focus, anchor, "backward")
                    } else if next_focus > anchor {
                        (anchor, next_focus, "forward")
                    } else {
                        (anchor, anchor, "none")
                    };
                    let _ = text_control_set_selection_range_with_direction_internal(
                        scope,
                        runtime_ptr,
                        handle,
                        next_start,
                        next_end,
                        next_direction,
                    );
                    return Ok(input_dispatch_outcome(true));
                }
                let caret = match key_lower.as_str() {
                    "arrowleft" | "left" => {
                        if start != end {
                            start
                        } else {
                            utf16_previous_scalar_boundary(&value_units, start as usize) as u32
                        }
                    }
                    "arrowright" | "right" => {
                        if start != end {
                            end
                        } else {
                            utf16_next_scalar_boundary(&value_units, end as usize) as u32
                        }
                    }
                    "home" => 0,
                    "end" => value_len,
                    _ => end,
                };
                if start == end
                    && caret == start
                    && matches!(
                        key_lower.as_str(),
                        "arrowleft" | "left" | "arrowright" | "right"
                    )
                {
                    return Ok(input_dispatch_outcome(true));
                }
                let _ = text_control_set_selection_range_internal(
                    scope,
                    runtime_ptr,
                    handle,
                    caret,
                    caret,
                );
                return Ok(input_dispatch_outcome(true));
            }

            Ok(input_dispatch_outcome(true))
        });
        if canceled_raw_keydown.get() {
            self.suppress_next_keypress_after_canceled_raw_keydown = true;
        }
        self.finish_input_event_dispatch_turn(result)
    }
}
