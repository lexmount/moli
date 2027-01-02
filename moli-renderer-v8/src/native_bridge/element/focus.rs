use moli_webapi::dom_options::FocusOptions;

use crate::dom::forms::InputType;
use crate::dom::native::{Element, FocusSupport, FocusTarget, Node};

use super::super::{
    PageScriptHost, PendingWindowMessageEndpoint, SequentialFocusStartingPoint, document,
    node::node_runtime_and_handle_from_args,
};
use super::forms::{
    dispatch_text_control_event, form_control_is_effectively_disabled, is_text_control,
    text_control_value_dom_string,
};
use super::geometry::{read_element_metrics, scroll_node_into_view_if_needed};
use super::rendered_state::{ElementBoxState, ElementRenderedState};
use super::styles::{ComputedStyleRead, StyleObservation};
use super::{
    construct_element_focus_event, construct_interest_event, dispatch_popover_show_events,
    dispatch_public_event, resolved_reflected_element_attribute_handle,
};
use super::{has_reflected_attribute, label_control_handle, label_receives_programmatic_focus};
use crate::document_runtime::{DomHandle, EventTargetHandle};
#[cfg(feature = "devtools")]
use crate::runtime::RendererDomFocusOutcome;
use crate::util::{node_wrapper_from_handle, v8_string};
use style::{
    computed_values::{flex_direction::T as FlexDirection, reading_flow::T as ReadingFlowMode},
    values::{
        computed::Overflow,
        specified::box_::{Display, DisplayInside},
    },
};

use crate::v8_execution_watchdog::{V8ExecutionWatchdog, V8ExecutionWatchdogKind};

use crate::webidl;

mod group;
mod navigation;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLOrSVGOrMathMLElement.focus")]
struct FocusArgs {
    #[webidl(dictionary)]
    options: FocusOptions,
}

struct SequentialFocusEntry {
    tab_index: i32,
    order: usize,
    targets: Vec<FocusTarget>,
}

pub(crate) fn is_disabled_form_control(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    form_control_is_effectively_disabled(runtime, handle)
}

pub(crate) fn contenteditable_editing_host(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    runtime
        .dom_host()
        .dom()
        .contenteditable_editing_host(handle)
}

pub(crate) fn is_focusable(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let dom = runtime.dom_host().dom();
    if !dom.node(handle).is_some_and(Node::is_connected)
        || is_disabled_form_control(runtime, handle)
    {
        return false;
    }
    let support = dom.focus_support(handle);
    if support == FocusSupport::Blocked || !focus_target_is_available(runtime, handle) {
        return false;
    }
    if dom.is_html_element_named(handle, "select") && runtime.is_base_select_listbox(handle) {
        return false;
    }
    if let Some(select) = runtime.focusable_option_select(handle) {
        return !is_disabled_form_control(runtime, select);
    }
    support == FocusSupport::Supported || element_is_scrollable(runtime, handle)
}

// A customizable listbox contributes one Tab stop at the select's position.
// Use the active option when leaving, even if navigation moved off the selection.
fn listbox_tab_stop(
    runtime: &PageScriptHost,
    select: DomHandle,
    active: Option<DomHandle>,
) -> Option<DomHandle> {
    let host = runtime.dom_host();
    if is_disabled_form_control(runtime, select) {
        return None;
    }
    if let Some(option) = active
        && host.option_nearest_ancestor_select(option) == Some(select)
    {
        return Some(option);
    }
    initial_select_option(runtime, select)
}

// A picker containing other interactive controls behaves like a dialog.
// Rebuild the local Tab order so mutations made by key listeners take effect.
// An option-only picker uses its selected option and dismisses on Tab.
pub(crate) fn select_picker_tab_target(
    runtime: &PageScriptHost,
    select: DomHandle,
    active: Option<DomHandle>,
    reverse: bool,
) -> Option<DomHandle> {
    let host = runtime.dom_host();
    let order =
        sequential_focus_order_for_children(runtime, host.child_handles(select).collect(), active);
    if order
        .iter()
        .all(|target| host.is_html_element_named(target.anchor(), "option"))
    {
        return None;
    }
    let remaining = active.and_then(|handle| {
        navigation::remaining_targets(runtime, &order, FocusTarget::Element(handle), reverse)
    });
    remaining
        .and_then(|items| resolve_sequential_focus_order(runtime, items, reverse))
        .or_else(|| resolve_sequential_focus_order(runtime, &order, reverse))
        .map(|target| target.anchor())
}

pub(crate) fn initial_select_option(
    runtime: &PageScriptHost,
    select: DomHandle,
) -> Option<DomHandle> {
    let host = runtime.dom_host();
    let available = |&option: &DomHandle| is_focusable(runtime, option);
    host.select_selected_option_elements(select)
        .into_iter()
        .find(available)
        .or_else(|| {
            host.select_option_elements(select)
                .into_iter()
                .find(available)
        })
}

fn svg_element_is_non_renderable(element: &Element) -> bool {
    // Only directly renderable SVG elements can receive focus. Definitions,
    // effects, animation and unknown elements cannot opt in with display or
    // tabindex. Source <symbol> elements are not <use> shadow-tree instances.
    element.namespace() == document::SVG_NS
        && !matches!(
            element.local_name(),
            "a" | "circle"
                | "ellipse"
                | "foreignObject"
                | "g"
                | "image"
                | "line"
                | "path"
                | "polygon"
                | "polyline"
                | "rect"
                | "svg"
                | "switch"
                | "text"
                | "textPath"
                | "tspan"
                | "use"
        )
}

fn can_focus_target(runtime: &PageScriptHost, target: FocusTarget) -> bool {
    match target {
        FocusTarget::Element(handle) => is_focusable(runtime, handle),
        FocusTarget::DetailsSummary(details) => {
            let host = runtime.dom_host();
            host.is_connected(details)
                && host.dom().has_default_summary(details)
                && focus_target_is_available(runtime, details)
        }
    }
}

fn focus_target_is_available(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    focus_target_is_available_with_picker(runtime, handle, runtime.dom_host().open_select_picker())
}

// Arrow keys and type-ahead on a closed select consider the options that
// would be available in its open picker, without opening it or moving focus.
pub(crate) fn focus_target_is_available_with_picker(
    runtime: &PageScriptHost,
    handle: DomHandle,
    open_picker: Option<DomHandle>,
) -> bool {
    let dom = runtime.dom_host();
    if dom.is_inert_in_document(handle)
        || std::iter::successors(Some(handle), |&node| dom.flat_tree_parent(node))
            .any(|node| dom.element(node).is_some_and(svg_element_is_non_renderable))
    {
        return false;
    }
    let render_target = if dom.is_html_element_named(handle, "area") {
        // An image-map shape gets its rendered focus area from the image.
        let Some(image) = dom.image_map_image_for_area(handle) else {
            return false;
        };
        if dom.is_inert_in_document(image) {
            return false;
        }
        image
    } else {
        handle
    };
    let rendered = ElementRenderedState::read_with_open_picker(
        &mut StyleObservation::new(runtime),
        render_target,
        open_picker,
    );
    // Reading-flow items can participate in focus order with display: contents.
    let has_focus_area = match rendered.box_state() {
        ElementBoxState::Box => true,
        ElementBoxState::DisplayContents => render_target == handle,
        ElementBoxState::NoBox => false,
    };
    has_focus_area
        && rendered
            .target_style()
            .is_some_and(|style| style.visibility_visible)
}

fn element_is_scrollable(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let (horizontal, vertical) = element_scrollable_axes(runtime, handle);
    horizontal || vertical
}

fn element_scrollable_axes(runtime: &PageScriptHost, handle: DomHandle) -> (bool, bool) {
    let Some(style) = ComputedStyleRead::new(runtime, handle).computed_values() else {
        return (false, false);
    };
    // Programmatic scrolling of overflow:hidden does not make a box tabbable.
    let scrolls_x = matches!(style.clone_overflow_x(), Overflow::Auto | Overflow::Scroll);
    let scrolls_y = matches!(style.clone_overflow_y(), Overflow::Auto | Overflow::Scroll);
    if !scrolls_x && !scrolls_y {
        return (false, false);
    }
    match read_element_metrics(runtime, handle) {
        Ok(Some(metrics)) if metrics.is_scroll_container => (
            scrolls_x && metrics.maximum_scroll_offset.x > metrics.minimum_scroll_offset.x,
            scrolls_y && metrics.maximum_scroll_offset.y > metrics.minimum_scroll_offset.y,
        ),
        Ok(_) => (false, false),
        Err(error) => {
            tracing::warn!(
                ?handle,
                %error,
                "failed to evaluate scroll-container focusability from layout"
            );
            (false, false)
        }
    }
}

fn shadow_including_contains(
    runtime: &PageScriptHost,
    ancestor: DomHandle,
    node: DomHandle,
) -> bool {
    let mut current = Some(node);
    while let Some(handle) = current {
        if handle == ancestor {
            return true;
        }
        current = runtime.dom_host().parent_node(handle).or_else(|| {
            runtime
                .dom_host()
                .is_shadow_root(handle)
                .then(|| runtime.dom_host().shadow_root_host(handle))
                .flatten()
        });
    }
    false
}

fn focusable_area_for_element(runtime: &PageScriptHost, handle: DomHandle) -> Option<DomHandle> {
    if is_focusable(runtime, handle) {
        return Some(handle);
    }
    let shadow_root = runtime.dom_host().shadow_root_handle(handle)?;
    (runtime.dom_host().shadow_root_delegates_focus(shadow_root) == Some(true))
        .then(|| first_delegates_focus_target(runtime, shadow_root))
        .flatten()
}

fn first_autofocus_delegate(runtime: &PageScriptHost, root: DomHandle) -> Option<DomHandle> {
    let mut stack = runtime.dom_host().child_handles(root).collect::<Vec<_>>();
    stack.reverse();
    while let Some(handle) = stack.pop() {
        let autofocus = runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| element.has_attribute("autofocus"));
        if autofocus && let Some(target) = focusable_area_for_element(runtime, handle) {
            return Some(target);
        }

        let mut children = runtime.dom_host().child_handles(handle).collect::<Vec<_>>();
        children.reverse();
        stack.extend(children);
    }
    None
}

fn first_focus_delegate(
    runtime: &PageScriptHost,
    root: DomHandle,
    require_sequential_focus: bool,
) -> Option<DomHandle> {
    if let Some(target) = first_autofocus_delegate(runtime, root) {
        return Some(target);
    }

    let mut stack = runtime.dom_host().child_handles(root).collect::<Vec<_>>();
    stack.reverse();
    while let Some(handle) = stack.pop() {
        let is_direct_delegate = if require_sequential_focus {
            sequential_tab_index(runtime, handle, None).is_some()
        } else {
            is_focusable(runtime, handle)
        };
        if is_direct_delegate {
            return Some(handle);
        }

        if let Some(shadow_root) = runtime.dom_host().shadow_root_handle(handle)
            && runtime.dom_host().shadow_root_delegates_focus(shadow_root) == Some(true)
            && let Some(target) = first_delegates_focus_target(runtime, shadow_root)
        {
            return Some(target);
        }

        let mut children = runtime.dom_host().child_handles(handle).collect::<Vec<_>>();
        children.reverse();
        stack.extend(children);
    }
    None
}

fn first_delegates_focus_target(runtime: &PageScriptHost, root: DomHandle) -> Option<DomHandle> {
    first_focus_delegate(runtime, root, false)
}

fn first_dialog_focus_target(runtime: &PageScriptHost, dialog: DomHandle) -> Option<DomHandle> {
    first_focus_delegate(runtime, dialog, true)
}

fn delegated_focus_target(runtime: &PageScriptHost, handle: DomHandle) -> Option<DomHandle> {
    let root = runtime.dom_host().shadow_root_handle(handle)?;
    if runtime.dom_host().shadow_root_delegates_focus(root) != Some(true) {
        return None;
    }
    if let Some(active) = runtime.active_element_handle()
        && shadow_including_contains(runtime, root, active)
    {
        return Some(active);
    }
    first_delegates_focus_target(runtime, root)
}

/// Whether the Document has post-parse autofocus work worth
/// admitting to the rendering-update task source.
///
/// Current focus and candidate focusability are resolved during rendering:
/// script can blur, remove or enable an element before the selected task runs.
/// A Document that still has author focus must consume its candidates and
/// complete its one-time autofocus decision at that rendering opportunity.
pub(crate) fn post_parse_autofocus_is_pending(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> bool {
    !runtime.autofocus_processed(document) && runtime.next_autofocus_candidate(document).is_some()
}

pub(crate) fn process_post_parse_autofocus(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) -> bool {
    let runtime = unsafe { &mut *runtime_ptr };
    if runtime.autofocus_processed(document) || runtime.next_autofocus_candidate(document).is_none()
    {
        return false;
    }
    if runtime.document_focused_area(document).is_some()
        || runtime
            .dom_host()
            .document_target_element(document)
            .is_some()
    {
        runtime.mark_autofocus_processed(document);
        return false;
    }
    while let Some(candidate) = runtime.next_autofocus_candidate(document) {
        let candidate_document = runtime.dom_host().owner_document_handle(candidate);
        if !runtime.dom_host().is_connected(candidate)
            || candidate_document.and_then(|doc| runtime.top_level_document_for_document(doc))
                != Some(document)
        {
            runtime.pop_autofocus_candidate(document);
            continue;
        }
        let candidate_document = candidate_document.expect("active candidate Document");
        // The first remaining candidate keeps its place while its own Document
        // waits for styles. An unrelated frame must not delay or overtake it.
        if runtime.autofocus_document_has_blocking_stylesheets(candidate_document) {
            return false;
        }
        runtime.pop_autofocus_candidate(document);
        if runtime.autofocus_ancestor_has_target(candidate_document) {
            continue;
        }
        let target = focusable_area_for_element(runtime, candidate)
            .map(|target| delegated_focus_target(runtime, target).unwrap_or(target));
        let Some(target) = target else {
            continue;
        };
        // Focus listeners can replace the Document. Complete this Document's
        // one-time autofocus state before running any author code.
        runtime.mark_autofocus_processed(document);
        update_focus(scope, runtime_ptr, Some(target));
        return true;
    }
    false
}

pub(crate) fn reset_document_navigation_focus(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    user_initiated: bool,
) {
    let runtime = unsafe { &*runtime_ptr };
    let Some(endpoint) = runtime.window_endpoint_for_document(document) else {
        return;
    };
    let allowed = user_initiated
        || runtime.scope_has_transient_user_activation(endpoint.dispatch_scope())
        || runtime
            .document_permissions_policy_for_document_handle(document)
            .is_some_and(|policy| policy.focus_without_user_activation_enabled());
    if !allowed {
        return;
    }
    // Navigation autofocus is a fresh search of this Document. The one-time
    // post-parse autofocus processed flag does not apply to an intercepted navigation.
    let focus_target = first_autofocus_delegate(runtime, document).or_else(|| {
        runtime
            .dom_host()
            .document_body_handle_for_document(document)
            .or_else(|| {
                runtime
                    .dom_host()
                    .document_element_handle_for_document(document)
            })
    });
    focus_navigation_target(scope, runtime_ptr, document, endpoint, focus_target);
}

pub(super) fn focus_navigation_target(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    endpoint: PendingWindowMessageEndpoint,
    focus_target: Option<DomHandle>,
) {
    let runtime = unsafe { &*runtime_ptr };
    let target = focus_target.and_then(|element| element_focus_target(runtime, element));
    if let Some(target) = target {
        if !update_focus(scope, runtime_ptr, Some(target)) {
            return;
        }
    } else if runtime.is_focused_window(endpoint)
        && !focus_document_viewport(scope, runtime_ptr, document, endpoint)
    {
        return;
    }
    // A non-focusable fragment sets a local Tab origin after blur handlers
    // run, without transferring focus from another window to this viewport.
    unsafe { &mut *runtime_ptr }.set_sequential_focus_starting_point(document, focus_target);
}

fn focus_document_viewport(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    endpoint: PendingWindowMessageEndpoint,
) -> bool {
    let runtime = unsafe { &mut *runtime_ptr };
    let previous = runtime.active_element_handle();
    runtime.note_document_focused_area(document, None);
    transition_focus(
        scope,
        runtime_ptr,
        previous,
        FocusDestination::viewport(endpoint),
        SelectionBehaviorOnFocus::Preserve,
    );
    let runtime = unsafe { &mut *runtime_ptr };
    if !runtime.is_focused_window(endpoint) || runtime.active_element_handle().is_some() {
        return false;
    }
    runtime.select_focused_document_viewport(document);
    true
}

pub(super) fn run_popover_focusing_steps(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    popover: DomHandle,
) {
    let runtime = unsafe { &*runtime_ptr };
    if runtime.dom_host().is_html_element_named(popover, "dialog") {
        run_dialog_focusing_steps(scope, runtime_ptr, popover);
        return;
    }

    // Only dialogs fall back to the first focusable control or to themselves.
    let target = if has_reflected_attribute(runtime, popover, "autofocus") {
        popover
    } else if let Some(delegate) = first_autofocus_delegate(runtime, popover) {
        delegate
    } else {
        return;
    };
    apply_initial_focus(scope, runtime_ptr, target);
}

pub(super) fn run_dialog_focusing_steps(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    dialog: DomHandle,
) {
    let target = {
        let runtime = unsafe { &*runtime_ptr };
        if has_reflected_attribute(runtime, dialog, "autofocus") {
            dialog
        } else {
            first_dialog_focus_target(runtime, dialog).unwrap_or(dialog)
        }
    };
    apply_initial_focus(scope, runtime_ptr, target);
}

fn apply_initial_focus(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
) {
    focus_element(scope, runtime_ptr, target);

    let top_document = {
        let runtime = unsafe { &*runtime_ptr };
        let owner_document = runtime.dom_host().owner_document_handle(target);
        let same_origin_with_top = owner_document == Some(runtime.document_handle())
            || owner_document.is_some_and(|document| {
                runtime
                    .lightweight_popup_id_for_document_handle(document)
                    .is_some()
            })
            || owner_document
                .and_then(|document| {
                    runtime.child_browsing_context_host_for_document_handle(document)
                })
                .is_some_and(|child| {
                    runtime.child_window_has_same_origin_with_its_top_level_origin(child)
                });
        owner_document
            .filter(|_| same_origin_with_top)
            .and_then(|document| runtime.top_level_document_for_document(document))
    };
    if let Some(document) = top_document {
        unsafe { &mut *runtime_ptr }.mark_autofocus_processed(document);
    }
}

pub(super) fn apply_modal_dialog_focus_fixup(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    dialog: DomHandle,
) {
    let should_clear_focus = {
        let runtime = unsafe { &*runtime_ptr };
        runtime
            .active_element_handle()
            .is_some_and(|active| !shadow_including_contains(runtime, dialog, active))
    };
    if should_clear_focus {
        update_focus(scope, runtime_ptr, None);
    }
}

pub(super) fn remember_dialog_previously_focused_element(
    runtime_ptr: *mut PageScriptHost,
    dialog: DomHandle,
) {
    let focused = unsafe { &*runtime_ptr }.active_element_handle();
    let _ = unsafe { &mut *runtime_ptr }
        .dom_host_mut()
        .set_dialog_previously_focused_element(dialog, focused);
}

pub(super) fn restore_dialog_focus_after_close(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    dialog: DomHandle,
    was_modal: bool,
) {
    let (previously_focused, should_restore) = {
        let runtime = unsafe { &*runtime_ptr };
        let previously_focused = runtime
            .dom_host()
            .node(dialog)
            .and_then(Node::as_element)
            .and_then(|element| element.dialog_previously_focused_element());
        let focus_is_inside_dialog = runtime
            .active_element_handle()
            .is_some_and(|active| flat_tree_contains(runtime, dialog, active));
        (previously_focused, was_modal || focus_is_inside_dialog)
    };
    let _ = unsafe { &mut *runtime_ptr }
        .dom_host_mut()
        .set_dialog_previously_focused_element(dialog, None);
    let Some(previously_focused) = previously_focused.filter(|_| should_restore) else {
        // Rendering will recheck focusability if closing hid the focused element.
        return;
    };
    if let Err(error) = focus_element_with_options(
        scope,
        runtime_ptr,
        previously_focused,
        FocusOptions {
            prevent_scroll: true,
            ..Default::default()
        },
    ) {
        tracing::warn!(?previously_focused, %error, "failed to restore focus after closing dialog");
    }
}

fn flat_tree_contains(runtime: &PageScriptHost, ancestor: DomHandle, node: DomHandle) -> bool {
    let mut current = Some(node);
    while let Some(candidate) = current {
        if candidate == ancestor {
            return true;
        }
        current = runtime.dom_host().flat_tree_parent(candidate);
    }
    false
}

pub(crate) fn clear_focused_element_if_unavailable(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let Some(active) = runtime.active_element_handle() else {
        return false;
    };
    if runtime.dom_host().owner_document_handle(active) != Some(document)
        || focused_target_remains_focusable(runtime, active)
    {
        return false;
    }
    // The automatic blur does not count as an author focus change during
    // navigation. A blur handler can still establish a new focus target.
    unsafe { &mut *runtime_ptr }.clear_document_focused_area_for_fixup(document, active);
    update_focus(scope, runtime_ptr, None);
    true
}

/// Focus set explicitly is kept until its target is detached, disabled or no
/// longer rendered. A removed `tabindex` alone does not drop it.
fn focused_target_remains_focusable(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    if let Some(target @ FocusTarget::DetailsSummary(details)) =
        runtime.dom_host().active_focus_target()
        && details == handle
    {
        return can_focus_target(runtime, target);
    }
    let dom = runtime.dom_host().dom();
    dom.node(handle).is_some_and(Node::is_connected)
        && dom.focus_support(handle) != FocusSupport::Blocked
        && focus_target_is_available(runtime, handle)
}

pub(crate) fn schedule_focus_blur_if_needed(runtime: &mut PageScriptHost, active: DomHandle) {
    if !focused_target_remains_focusable(runtime, active) {
        runtime.queue_focused_element_check(active);
    }
}

pub(crate) fn apply_document_focus_fixup(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let Some(target) = runtime.dom_host().active_focus_target() else {
        return false;
    };
    let active = target.anchor();
    if runtime.dom_host().owner_document_handle(active) != Some(document)
        || can_focus_target(runtime, target)
    {
        return false;
    }
    // The ordinary focus transition owns events, text-control change commits,
    // viewport fallback, and retention of the sequential navigation origin.
    // This runs outside an author animation callback or timer. Its change/blur
    // handlers and cleanup microtasks still need their own execution budget.
    if V8ExecutionWatchdog::with_budget(scope, V8ExecutionWatchdogKind::FocusFixup, |scope| {
        // Clear the automatic change before dispatching events so a blur handler's
        // author focus change can still suppress navigation focus reset.
        unsafe { &mut *runtime_ptr }.clear_document_focused_area_for_fixup(document, active);
        update_focus(scope, runtime_ptr, None);
        crate::script_cleanup::perform_callback_cleanup_checkpoint(scope);
    })
    .is_err()
    {
        tracing::warn!("focus fixup exceeded its execution deadline");
    }
    true
}

fn wrap_handle_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: Option<DomHandle>,
) -> Option<v8::Local<'s, v8::Value>> {
    let handle = handle?;
    let runtime = unsafe { &mut *runtime_ptr };
    let wrapped = runtime
        .native_bridge_mut()
        .wrap_handle(scope, runtime_ptr, handle)?;
    Some(wrapped.into())
}

fn dispatch_pending_text_control_change_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    if runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(Element::user_validity_pending)
    {
        runtime.set_user_validity(handle, true);
    }
    let committed_value = runtime.take_text_control_change_commit(handle);
    let Some(committed_value) = committed_value else {
        return;
    };
    let current_value = text_control_value_dom_string(unsafe { &*runtime_ptr }, handle);
    if current_value != committed_value {
        dispatch_text_control_event(scope, runtime_ptr, handle, "change");
    }
}

#[derive(Clone, Copy)]
struct FocusDestination {
    target: Option<FocusTarget>,
    focus_visible: Option<bool>,
    window: PendingWindowMessageEndpoint,
    frame_owner: Option<DomHandle>,
}

impl FocusDestination {
    fn viewport(window: PendingWindowMessageEndpoint) -> Self {
        Self {
            target: None,
            focus_visible: None,
            window,
            frame_owner: None,
        }
    }

    fn for_target(
        runtime: &PageScriptHost,
        target: Option<FocusTarget>,
        focus_visible: Option<bool>,
    ) -> Self {
        Self {
            target,
            focus_visible,
            window: target
                .and_then(|target| runtime.window_endpoint_for_focus_target(target.anchor()))
                .unwrap_or_else(|| runtime.focused_window_endpoint()),
            frame_owner: None,
        }
    }

    fn parent_viewport(runtime: &PageScriptHost, frame: DomHandle) -> Option<Self> {
        let document = runtime.dom_host().owner_document_handle(frame)?;
        Some(Self {
            target: None,
            focus_visible: None,
            window: runtime.window_endpoint_for_document(document)?,
            frame_owner: Some(frame),
        })
    }
}

pub(crate) fn update_focus(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    next: Option<DomHandle>,
) -> bool {
    update_element_focus(
        scope,
        runtime_ptr,
        next,
        SelectionBehaviorOnFocus::Restore,
        None,
    )
}

/// Focus the Window's active Document, preserving its local focused control.
/// A viewport focus target still identifies its own Document.
pub(crate) fn focus_window_document(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    let local_area = runtime.document_focus_target(document).filter(|target| {
        !runtime
            .dom_host()
            .is_html_element_named(target.anchor(), "iframe")
            && !runtime
                .dom_host()
                .is_html_element_named(target.anchor(), "frame")
            && can_focus_target(runtime, *target)
    });
    let Some(window) = runtime.window_endpoint_for_document(document) else {
        return;
    };
    let previous = runtime.active_element_handle();
    if local_area.is_none() {
        runtime.note_document_focused_area(document, None);
    }
    transition_focus(
        scope,
        runtime_ptr,
        previous,
        FocusDestination {
            target: local_area,
            focus_visible: None,
            window,
            frame_owner: None,
        },
        SelectionBehaviorOnFocus::Preserve,
    );
    let runtime = unsafe { &mut *runtime_ptr };
    if runtime.is_focused_window(window) && runtime.active_element_handle().is_none() {
        runtime.select_focused_document_viewport(document);
    }
    runtime.note_window_focus_changes();
}

pub(crate) fn dispatch_system_focus_change(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    element: Option<DomHandle>,
    window: EventTargetHandle,
    focused: bool,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let element = element
        .filter(|&target| runtime.focused_document_and_element() == (document, Some(target)));
    let (event_type, bubbling_type) = if focused {
        ("focus", "focusin")
    } else {
        ("blur", "focusout")
    };
    let dispatch_window = |scope: &mut v8::PinScope<'_, '_>| {
        let runtime = unsafe { &mut *runtime_ptr };
        if !runtime.document_is_fully_active(document) {
            return false;
        }
        let Some(event) = super::construct_window_focus_event(scope, event_type) else {
            return false;
        };
        runtime
            .dispatch_public_event_best_effort(
                scope,
                runtime_ptr,
                window,
                event,
                "system focus event",
            )
            .is_ok()
    };

    // The selected area's DOM focus and selection survive system focus loss.
    // Notify its Window before the element on gain and after it on loss.
    let mut dispatched = false;
    if V8ExecutionWatchdog::with_budget(scope, V8ExecutionWatchdogKind::LifecycleEvent, |scope| {
        dispatched = focused && dispatch_window(scope);
        if let Some(element) = element {
            if !focused {
                dispatch_pending_text_control_change_if_needed(scope, runtime_ptr, element);
            }
            for (event_type, bubbles) in [(event_type, false), (bubbling_type, true)] {
                let runtime = unsafe { &*runtime_ptr };
                if runtime.focused_document_and_element() != (document, Some(element))
                    || runtime.document_focused_area(document) != Some(element)
                    || !runtime.document_is_fully_active(document)
                {
                    break;
                }
                if let Some(event) = construct_element_focus_event(
                    scope,
                    runtime_ptr,
                    element,
                    event_type,
                    None,
                    bubbles,
                ) {
                    let _ = dispatch_public_event(scope, runtime_ptr, element, event);
                    dispatched = true;
                }
            }
        }
        if !focused {
            dispatched |= dispatch_window(scope);
        }
    })
    .is_err()
    {
        tracing::warn!("system focus event exceeded its execution deadline");
    }
    dispatched
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectionBehaviorOnFocus {
    Restore,
    Preserve,
}

pub(crate) fn focus_element_preserving_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
) {
    if is_focusable(unsafe { &*runtime_ptr }, target) {
        update_element_focus(
            scope,
            runtime_ptr,
            Some(target),
            SelectionBehaviorOnFocus::Preserve,
            None,
        );
    }
}

fn update_element_focus(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    next: Option<DomHandle>,
    selection: SelectionBehaviorOnFocus,
    focus_visible: Option<bool>,
) -> bool {
    let runtime = unsafe { &mut *runtime_ptr };
    let previous = runtime.active_element_handle();
    if next.is_none()
        && let Some(previous) = previous
    {
        runtime.clear_focused_window(
            PendingWindowMessageEndpoint::ChildWindow(previous),
            runtime.dom_host().owner_document_handle(previous),
        );
    }
    let destination =
        FocusDestination::for_target(runtime, next.map(FocusTarget::Element), focus_visible);
    transition_focus(scope, runtime_ptr, previous, destination, selection)
}

fn transition_focus(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    previous: Option<DomHandle>,
    destination: FocusDestination,
    selection: SelectionBehaviorOnFocus,
) -> bool {
    let runtime = unsafe { &mut *runtime_ptr };
    let source_window = runtime.focused_window_endpoint();
    let element = destination.target.map(FocusTarget::anchor);
    if previous == element && source_window == destination.window {
        // Moving between a host and its internal control changes selector
        // state, but both focus events would retarget to the same element.
        if let Some(target) = destination.target
            && runtime.dom_host().active_focus_target() != Some(target)
        {
            runtime.set_focus_target(target, destination.focus_visible);
            runtime.mark_focus_changed(None, element);
            return true;
        }
        // Refocusing the same area skips focus indication and scrolling.
        return false;
    }
    let destination_handle = element.or(destination.frame_owner);
    let destination_document =
        destination_handle.and_then(|handle| runtime.dom_host().owner_document_handle(handle));
    let source_frame = if destination.frame_owner.is_some() {
        runtime.focused_frame_owner()
    } else {
        None
    };
    // Blurring a frame element can return Window focus to the document that
    // still owns that focused element. Its element blur then runs in that Window.
    let window_before_blur =
        destination.frame_owner.is_some() && previous == destination.frame_owner;
    let previous_document =
        previous.and_then(|handle| runtime.dom_host().owner_document_handle(handle));
    if (destination_handle.is_none() && source_window == destination.window)
        || previous_document == destination_document
    {
        runtime.mark_focus_changed(previous, None);
    } else if let Some(document) = previous_document {
        runtime.clear_local_focus_on_document_exit(document);
    }
    if window_before_blur {
        PageScriptHost::focus_window(scope, runtime_ptr, destination.window);
        let runtime = unsafe { &*runtime_ptr };
        if !runtime.is_focused_window(destination.window)
            || runtime.active_element_handle() != previous
        {
            return false;
        }
    }
    let mut retained_interest =
        previous_document.and_then(|doc| unsafe { &mut *runtime_ptr }.take_focus_interest(doc));
    let next = if let Some(previous) = previous {
        clear_element_focus_and_dispatch_blur(scope, runtime_ptr, previous, element)
    } else {
        element
    };
    // Moving between descendants of the same invoker keeps its interest.
    // A blur listener may have moved the destination or changed the target.
    if let Some((source, target)) = retained_interest
        && next.and_then(|node| focus_interest_invoker(runtime_ptr, node)) != retained_interest
    {
        lose_interest_if_needed(scope, runtime_ptr, source, target);
        retained_interest = None;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    if runtime.active_element_handle().is_some() {
        return false;
    }
    if let Some(frame) = destination.frame_owner {
        if !window_before_blur
            && (runtime.focused_frame_owner() != source_frame
                || runtime.dom_host().owner_document_handle(frame) != destination_document
                || !destination_document.is_some_and(|doc| runtime.document_is_fully_active(doc)))
        {
            return false;
        }
        runtime.clear_element_focus(None);
        if !window_before_blur {
            PageScriptHost::focus_window(scope, runtime_ptr, destination.window);
        }
        let runtime = unsafe { &mut *runtime_ptr };
        let focused = runtime.is_focused_window(destination.window);
        if focused && let Some(document) = destination_document {
            runtime.select_focused_document_viewport(document);
        }
        return focused;
    }
    let Some(target) = next.and(destination.target).filter(|&target| {
        runtime.dom_host().owner_document_handle(target.anchor()) == destination_document
            && runtime.dom_host().is_connected(target.anchor())
    }) else {
        runtime.clear_element_focus(None);
        if destination.target.is_none() && source_window != destination.window {
            PageScriptHost::focus_window(scope, runtime_ptr, destination.window);
            return unsafe { &*runtime_ptr }.is_focused_window(destination.window);
        }
        return false;
    };
    let next = target.anchor();
    // During blur neither element matches :focus. A rule such as
    // .menu:has(:focus) can temporarily hide an already selected Tab stop.
    // Only retry within the same document, without changing Window focus.
    let recheck_with_focus = previous.is_some() && !can_focus_target(runtime, target);
    if recheck_with_focus
        && (previous_document != destination_document
            || !runtime.is_focused_window(destination.window))
    {
        runtime.clear_element_focus(None);
        return false;
    }
    let window_callbacks = PageScriptHost::focus_window(scope, runtime_ptr, destination.window);
    let runtime = unsafe { &mut *runtime_ptr };
    if runtime.active_element_handle().is_some() {
        return false;
    }
    if window_callbacks
        && (!runtime.is_focused_window(destination.window)
            || runtime.dom_host().owner_document_handle(next) != destination_document
            || !can_focus_target(runtime, target))
    {
        runtime.clear_element_focus(None);
        return false;
    }
    runtime.set_focus_target(target, destination.focus_visible);
    // Recheck with the destination's selector state before publishing events
    // or changing selection. A blur listener may really have hidden the target.
    if recheck_with_focus && !can_focus_target(runtime, target) {
        runtime.clear_element_focus(None);
        if let Some((source, target)) = retained_interest {
            lose_interest_if_needed(scope, runtime_ptr, source, target);
        }
        return false;
    }
    runtime.set_focused_viewport_document(None);
    runtime.mark_focus_changed(None, Some(next));
    if let (Some(document), Some((source, target))) = (destination_document, retained_interest) {
        runtime.record_focus_interest(document, source, target);
    }
    if selection == SelectionBehaviorOnFocus::Restore {
        let _ = crate::context_bootstrap::focus_element_selection(scope, runtime_ptr, next);
        let runtime = unsafe { &mut *runtime_ptr };
        if is_text_control(runtime, next) {
            runtime.note_text_control_selection(next);
        }
    }
    dispatch_element_focus_events(scope, runtime_ptr, previous, next)
}

fn clear_element_focus_and_dispatch_blur(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    previous: DomHandle,
    mut next: Option<DomHandle>,
) -> Option<DomHandle> {
    let runtime = unsafe { &mut *runtime_ptr };
    let document = runtime.dom_host().owner_document_handle(previous);
    runtime.clear_element_focus(next);
    runtime.set_focused_viewport_document(document);
    dispatch_pending_text_control_change_if_needed(scope, runtime_ptr, previous);
    // Blink's relatedTarget never crosses a Document: a frame switch clears the
    // old element and focuses the new one without one.
    let blur_related = next.filter(|&handle| {
        runtime.dom_host().owner_document_handle(handle)
            == runtime.dom_host().owner_document_handle(previous)
    });
    let blur_related_value = wrap_handle_value(scope, runtime_ptr, blur_related);
    if let Some(event) = construct_element_focus_event(
        scope,
        runtime_ptr,
        previous,
        "blur",
        blur_related_value,
        false,
    ) {
        let _ = dispatch_public_event(scope, runtime_ptr, previous, event);
    }
    if unsafe { &*runtime_ptr }.active_element_handle().is_some() {
        next = None;
    }
    let related_target =
        wrap_handle_value(scope, runtime_ptr, blur_related.filter(|_| next.is_some()));
    if let Some(event) = construct_element_focus_event(
        scope,
        runtime_ptr,
        previous,
        "focusout",
        related_target,
        true,
    ) {
        let _ = dispatch_public_event(scope, runtime_ptr, previous, event);
    }
    if unsafe { &*runtime_ptr }.active_element_handle().is_some() {
        next = None;
    }
    next
}

fn dispatch_element_focus_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    previous: Option<DomHandle>,
    next_handle: DomHandle,
) -> bool {
    let still_focused = || unsafe { &*runtime_ptr }.active_element_handle() == Some(next_handle);
    if !still_focused() {
        return false;
    }
    let dom = unsafe { &*runtime_ptr }.dom_host();
    let document = dom.owner_document_handle(next_handle);
    let related = previous.filter(|&handle| dom.owner_document_handle(handle) == document);
    let previous_value = wrap_handle_value(scope, runtime_ptr, related);
    if let Some(event) = construct_element_focus_event(
        scope,
        runtime_ptr,
        next_handle,
        "focus",
        previous_value,
        false,
    ) {
        let _ = dispatch_public_event(scope, runtime_ptr, next_handle, event);
    }
    if !still_focused() {
        return false;
    }
    if let Some(event) = construct_element_focus_event(
        scope,
        runtime_ptr,
        next_handle,
        "focusin",
        previous_value,
        true,
    ) {
        let _ = dispatch_public_event(scope, runtime_ptr, next_handle, event);
    }
    if !still_focused() {
        return false;
    }
    if let Some(document) = document {
        gain_focus_interest_if_needed(scope, runtime_ptr, next_handle, document);
    }
    if !still_focused() {
        return false;
    }
    schedule_focus_blur_if_needed(unsafe { &mut *runtime_ptr }, next_handle);
    unsafe { &mut *runtime_ptr }.queue_focused_document_fixup(scope);
    true
}

fn dispatch_interest_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    source_handle: DomHandle,
    target: DomHandle,
    event_type: &str,
) -> bool {
    // Capture the invoker visible to the target before a listener can detach it.
    let event_source = unsafe { &*runtime_ptr }
        .dom_host()
        .retarget(source_handle, Some(target));
    let Some(source) = node_wrapper_from_handle(scope, event_source) else {
        return false;
    };
    let Some(event) = construct_interest_event(scope, event_type, source.into()) else {
        return false;
    };
    dispatch_public_event(scope, runtime_ptr, target, event).allows_default()
}

fn request_interest(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    source: DomHandle,
    target: DomHandle,
) -> bool {
    dispatch_interest_event(scope, runtime_ptr, source, target, "interest")
        && interest_for_element_target(runtime_ptr, source) == Some(target)
}

fn lose_interest_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    source: DomHandle,
    target: DomHandle,
) {
    if interest_for_element_target(runtime_ptr, source) == Some(target) {
        dispatch_interest_event(scope, runtime_ptr, source, target, "loseinterest");
    }
}

fn focus_interest_invoker(
    runtime_ptr: *mut PageScriptHost,
    focused: DomHandle,
) -> Option<(DomHandle, DomHandle)> {
    let dom = unsafe { &*runtime_ptr }.dom_host();
    std::iter::successors(Some(focused), |&node| dom.flat_tree_parent(node)).find_map(|source| {
        interest_for_element_target(runtime_ptr, source).map(|target| (source, target))
    })
}

fn gain_focus_interest_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    focused: DomHandle,
    document: DomHandle,
) {
    let runtime = unsafe { &*runtime_ptr };
    if runtime.has_focus_interest(document)
        || !runtime.dom_host().element_matches_focus_visible(focused)
    {
        return;
    }
    let Some((source, target)) = focus_interest_invoker(runtime_ptr, focused) else {
        return;
    };
    // An interest listener can move focus away and back, or move the
    // focused node out of the invoker without changing focus.
    let epoch = runtime.focus_change_epoch(document);
    if !request_interest(scope, runtime_ptr, source, target) {
        return;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    if runtime.active_element_handle() != Some(focused)
        || runtime.focus_changed_since(document, epoch)
        || !flat_tree_contains(runtime, source, focused)
    {
        return;
    }
    runtime.record_focus_interest(document, source, target);
    dispatch_popover_show_events(scope, runtime_ptr, target, source);
}

#[cfg(feature = "devtools")]
pub(crate) fn update_hover_interest(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    event_type: &str,
    element: DomHandle,
    related: Option<DomHandle>,
) {
    match event_type {
        "mouseenter" => {
            let Some(target) = interest_for_element_target(runtime_ptr, element) else {
                return;
            };
            if unsafe { &*runtime_ptr }.has_hover_interest(element, target)
                || !request_interest(scope, runtime_ptr, element, target)
            {
                return;
            }
            unsafe { &mut *runtime_ptr }.record_hover_interest(element, target);
            dispatch_popover_show_events(scope, runtime_ptr, target, element);
        }
        "mouseleave" => {
            let departed =
                unsafe { &mut *runtime_ptr }.take_departed_hover_interests(element, related);
            for (source, target) in departed {
                lose_interest_if_needed(scope, runtime_ptr, source, target);
            }
        }
        _ => {}
    }
}

pub(crate) fn perform_access_key_default_action_for_dispatched_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    event: v8::Local<'_, v8::Object>,
    document: DomHandle,
) {
    if !event_boolean_property(scope, event, "altKey")
        || event_boolean_property(scope, event, "ctrlKey") != cfg!(target_os = "macos")
        || event_boolean_property(scope, event, "metaKey")
    {
        return;
    }
    let Some(key) = event_string_property(scope, event, "key") else {
        return;
    };
    if key.chars().count() != 1 {
        return;
    }
    let runtime = unsafe { &*runtime_ptr };
    let Some(target) = access_key_target(runtime, document, &key) else {
        return;
    };
    // A label's shortcut activates its control. A label without a control
    // still receives its own non-pointer click.
    let target = label_control_handle(runtime, target).unwrap_or(target);
    let Some(element) = runtime.dom_host().node(target).and_then(Node::as_element) else {
        return;
    };
    if is_disabled_form_control(runtime, target)
        || runtime.dom_host().is_inert_in_document(target)
        || (element.is_html_input() && element.input_type() == InputType::Hidden)
    {
        return;
    }
    let focus_only = element.is_html_textarea()
        || (element.is_html_input() && element.input_type().supports_readonly());

    // Modified keydowns normally preserve pointer modality. A matched
    // shortcut is a keyboard focus action, even on an already focused node.
    unsafe { &mut *runtime_ptr }.set_pointer_focus(false);
    focus_element(scope, runtime_ptr, target);
    if !focus_only {
        let _ = super::activation::activate_handle_via_keyboard(scope, runtime_ptr, target, 0);
    }
}

pub(crate) fn perform_keyboard_focus_default_action_for_dispatched_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    event: v8::Local<'_, v8::Object>,
    dispatch_target: EventTargetHandle,
) {
    let Some(key) = event_string_property(scope, event, "key") else {
        return;
    };
    let mut follow_menu = false;
    let target = if key == "Tab" {
        let runtime = unsafe { &*runtime_ptr };
        // Tab first accepts the highlight in the native picker. Moving focus
        // here would dismiss it before the select's keydown default action.
        if runtime.dom_host().open_select_picker().is_some() {
            return;
        }
        let reverse = event_boolean_property(scope, event, "shiftKey");
        sequential_focus_target(scope, runtime_ptr, reverse)
    } else {
        let (Some(key), EventTargetHandle::Node(handle)) =
            (group::Key::from_key(&key), dispatch_target)
        else {
            return;
        };
        if ["altKey", "ctrlKey", "metaKey", "shiftKey"]
            .iter()
            .any(|modifier| event_boolean_property(scope, event, modifier))
        {
            return;
        }
        match group::target(unsafe { &*runtime_ptr }, handle, key) {
            Some(group::Step::Focus(target)) => Some(target),
            Some(group::Step::Enter { list, reverse }) => {
                dispatch_popover_show_events(scope, runtime_ptr, list, handle);
                enter_open_menu(scope, runtime_ptr, handle, list, reverse);
                return;
            }
            Some(group::Step::Leave { list, item, owner }) => {
                super::popover::hide_menu_for_navigation(scope, runtime_ptr, list);
                let runtime = unsafe { &*runtime_ptr };
                let dom = runtime.dom_host();
                // A beforetoggle listener may have moved focus or the next item.
                if dom
                    .active_element_handle()
                    .is_some_and(|node| node != handle)
                    || dom.dom().menu_item_owner(item) != Some(owner)
                    || !is_focusable(runtime, item)
                {
                    return;
                }
                follow_menu = dom.is_html_element_named(owner, "menubar");
                Some(FocusTarget::Element(item))
            }
            None => None,
        }
    };
    if let Some(target) = target {
        move_keyboard_focus(scope, runtime_ptr, target);
        if follow_menu {
            let dom = unsafe { &*runtime_ptr }.dom_host();
            if dom.active_focus_target() == Some(target)
                && let Some(list) = dom.dom().submenu_for_invoker(target.anchor())
            {
                dispatch_popover_show_events(scope, runtime_ptr, list, target.anchor());
            }
        }
    }
}

pub(super) fn enter_open_menu(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    invoker: DomHandle,
    list: DomHandle,
    reverse: bool,
) {
    let runtime = unsafe { &*runtime_ptr };
    // Respect canceled shows, autofocus and focus changes made by author code.
    if runtime.dom_host().active_element_handle() != Some(invoker)
        || super::popover::menu_invoker(runtime, list) != Some(invoker)
    {
        return;
    }
    if let Some(item) = group::menu_entry(runtime, list, reverse) {
        unsafe { &mut *runtime_ptr }.set_popover_focus_restore_target(list, Some(invoker));
        move_keyboard_focus(scope, runtime_ptr, item);
    }
}

fn move_keyboard_focus(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: FocusTarget,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    // Switching to keyboard navigation retires the pressed appearance
    // without changing the target of an eventual pointer release.
    #[cfg(feature = "devtools")]
    runtime.set_pointer_active_element_for_input(None);
    transition_focus(
        scope,
        runtime_ptr,
        runtime.active_element_handle(),
        FocusDestination::for_target(runtime, Some(target), None),
        SelectionBehaviorOnFocus::Restore,
    );
}

fn sequential_focus_target(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    reverse: bool,
) -> Option<FocusTarget> {
    let runtime = unsafe { &*runtime_ptr };
    let (mut document, mut active) = runtime.focused_document_and_element();
    if let Some(item) = active
        && let Some(list) = group::menu_to_leave_on_tab(runtime, item)
    {
        let trigger = super::popover::menu_invoker(runtime, list);
        super::popover::hide_menu_for_navigation(scope, runtime_ptr, list);
        let runtime = unsafe { &*runtime_ptr };
        let (current_document, focused) = runtime.focused_document_and_element();
        if current_document != document || focused.is_some_and(|node| node != item) {
            return None;
        }
        // Resume at the invoker's position, without focusing it along the way.
        if let Some(trigger) = trigger
            && runtime.dom_host().dom().submenu_for_invoker(trigger) == Some(list)
        {
            active = Some(trigger);
        }
    }
    let runtime = unsafe { &*runtime_ptr };
    let mut starting_point = runtime.sequential_focus_starting_point(document);
    loop {
        let order = sequential_focus_order(runtime, document, active);
        if let Some(target) = sequential_focus_target_in_document(
            runtime,
            document,
            &order,
            active,
            starting_point,
            reverse,
        ) {
            return Some(target);
        }
        let Some(container) = runtime.child_browsing_context_host_for_document_handle(document)
        else {
            // Headless Pages cycle through controls at the traversable boundary.
            return resolve_sequential_focus_order(runtime, &order, reverse);
        };
        // Resume the parent's search from the container's position in its own
        // scope. Each Document orders its own tabindex values independently.
        document = runtime.dom_host().owner_document_handle(container)?;
        active = Some(container);
        starting_point = None;
    }
}

fn sequential_focus_target_in_document(
    runtime: &PageScriptHost,
    document: DomHandle,
    order: &[FocusTarget],
    focused: Option<DomHandle>,
    starting_point: Option<SequentialFocusStartingPoint>,
    reverse: bool,
) -> Option<FocusTarget> {
    let Some(point) = focused
        .map(|handle| {
            let target = runtime
                .document_focus_target(document)
                .filter(|target| target.anchor() == handle)
                .unwrap_or(FocusTarget::Element(handle));
            SequentialFocusStartingPoint::Target(target)
        })
        .or(starting_point)
    else {
        return resolve_sequential_focus_order(runtime, order, reverse);
    };
    // A click may place the starting point inside the focused area. First
    // search its contents, without tabbing back to the area itself.
    let inside = focused.zip(starting_point).filter(|&(area, inner)| {
        inner.element() != Some(area) && shadow_including_contains(runtime, area, inner.container())
    });
    if let Some((area, inner)) = inside
        && let Some(target) = navigation::sequential_target_in_dom_order(
            runtime,
            area,
            inner,
            order,
            reverse,
            |target| {
                if target == FocusTarget::Element(area) {
                    return None;
                }
                resolve_sequential_focus_candidate(runtime, target, reverse)
            },
        )
    {
        return Some(target);
    }

    // At the edge, resume from the area's tabindex, skipping its contents.
    // Keep the full order for wrapping at the page boundary.
    let resolve = |target: FocusTarget| {
        if inside.is_some_and(|(area, _)| shadow_including_contains(runtime, area, target.anchor()))
        {
            return None;
        }
        resolve_sequential_focus_candidate(runtime, target, reverse)
    };
    if let SequentialFocusStartingPoint::Target(active) = point {
        if let Some(remaining) = navigation::remaining_targets(runtime, order, active, reverse) {
            return navigation::find_in_direction(remaining, reverse, resolve);
        }
        if let Some(target) = negative_shadow_scope_tab_target(runtime, active, reverse) {
            return Some(target);
        }
    }
    navigation::sequential_target_in_dom_order(runtime, document, point, order, reverse, resolve)
}

fn resolve_sequential_focus_order(
    runtime: &PageScriptHost,
    order: &[FocusTarget],
    reverse: bool,
) -> Option<FocusTarget> {
    navigation::find_in_direction(order, reverse, |target| {
        resolve_sequential_focus_candidate(runtime, target, reverse)
    })
}

fn resolve_sequential_focus_candidate(
    runtime: &PageScriptHost,
    candidate: FocusTarget,
    reverse: bool,
) -> Option<FocusTarget> {
    let Some(document) = runtime.child_browsing_context_document_handle(candidate.anchor()) else {
        return Some(candidate);
    };
    if !runtime.document_is_fully_active(document) {
        return None;
    }
    let order = sequential_focus_order(runtime, document, None);
    resolve_sequential_focus_order(runtime, &order, reverse).or_else(|| {
        // An object is itself a Tab stop when its embedded document has
        // no sequentially focusable area. Prefer the document's controls.
        runtime
            .dom_host()
            .is_html_element_named(candidate.anchor(), "object")
            .then_some(candidate)
    })
}

fn sequential_focus_order(
    runtime: &PageScriptHost,
    document: DomHandle,
    active: Option<DomHandle>,
) -> Vec<FocusTarget> {
    sequential_focus_order_for_children(
        runtime,
        runtime.dom_host().child_handles(document).collect(),
        active,
    )
}

fn sequential_focus_order_for_children(
    runtime: &PageScriptHost,
    children: Vec<DomHandle>,
    active: Option<DomHandle>,
) -> Vec<FocusTarget> {
    let Some(&first) = children.first() else {
        return Vec::new();
    };
    let mut traversal = navigation::FocusTraversal::new(runtime, first, active);
    let order = focus_scope_order(runtime, children, &mut traversal);
    let groups = std::mem::take(&mut traversal.groups);
    let has_menus = traversal.has_menus;
    let mut candidates = traversal.flatten(order);
    navigation::retain_radio_tab_stops(runtime, &mut candidates);
    if has_menus {
        group::retain_menu_tab_stops(runtime, active, &mut candidates);
    }
    group::retain_tab_stops(runtime, &groups, active, &mut candidates);
    candidates
}

fn focus_scope_order(
    runtime: &PageScriptHost,
    children: Vec<DomHandle>,
    traversal: &mut navigation::FocusTraversal,
) -> Vec<FocusTarget> {
    let mut entries = Vec::new();
    let mut order = 0;
    for child in children {
        collect_sequential_focus_entries(runtime, child, traversal, &mut entries, &mut order);
    }
    sorted_focus_targets(entries)
}

fn sorted_focus_targets(mut entries: Vec<SequentialFocusEntry>) -> Vec<FocusTarget> {
    entries.sort_by_key(|entry| {
        if entry.tab_index > 0 {
            (0, entry.tab_index, entry.order)
        } else {
            (1, 0, entry.order)
        }
    });
    entries
        .into_iter()
        .flat_map(|entry| entry.targets)
        .collect()
}

fn collect_sequential_focus_entries(
    runtime: &PageScriptHost,
    handle: DomHandle,
    traversal: &mut navigation::FocusTraversal,
    entries: &mut Vec<SequentialFocusEntry>,
    order: &mut usize,
) {
    // Collect the subtree once, in its actual tree. A triggered popover
    // contributes to the trigger's scope instead of the surrounding one.
    if let Some(trigger) = traversal.trigger_for(handle) {
        let mut contents = Vec::new();
        collect_focus_subtree(runtime, handle, traversal, &mut contents, order);
        traversal.append_popover(trigger, contents);
    } else {
        collect_focus_subtree(runtime, handle, traversal, entries, order);
    }
}

fn collect_focus_subtree(
    runtime: &PageScriptHost,
    handle: DomHandle,
    traversal: &mut navigation::FocusTraversal,
    entries: &mut Vec<SequentialFocusEntry>,
    order: &mut usize,
) {
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        append_child_entries(runtime, handle, traversal, entries, order);
        return;
    };
    if element.has_attribute("focusgroup") {
        traversal.groups.push(handle);
    }
    if element.is_html_element("menubar") || element.is_html_element("menulist") {
        traversal.has_menus = true;
    }

    if element.is_html_select() && runtime.is_base_select_listbox(handle) {
        if let Some(index) = focus_scope_tab_index(runtime, handle)
            && let Some(option) = listbox_tab_stop(runtime, handle, traversal.active)
        {
            push_focus_entry_with_tab_index(
                index,
                vec![FocusTarget::Element(option)],
                entries,
                order,
            );
        }
        return;
    }

    if element.is_html_element("details") {
        let Some(index) = focus_scope_tab_index(runtime, handle) else {
            return;
        };
        let mut targets = Vec::new();
        let focusable = sequential_tab_index(runtime, handle, traversal.active).is_some();
        if traversal.include(handle, focusable) {
            targets.push(FocusTarget::Element(handle));
        }
        // The UA shadow tree puts the first summary in its own slot,
        // followed by a separate slot for the rest of the content.
        let dom = runtime.dom_host();
        let summary = dom.dom().main_summary_child(handle);
        if let Some(summary) = summary {
            targets.extend(focus_scope_order(runtime, vec![summary], traversal));
        } else if focus_target_is_available(runtime, handle) {
            targets.push(FocusTarget::DetailsSummary(handle));
        }
        let contents = dom
            .child_handles(handle)
            .filter(|child| Some(*child) != summary)
            .collect();
        targets.extend(focus_scope_order(runtime, contents, traversal));
        push_focus_entry_with_tab_index(index, targets, entries, order);
        return;
    }

    if element.is_html_element("slot") {
        let Some(tab_index) = focus_scope_tab_index(runtime, handle) else {
            return;
        };
        let mut targets = Vec::new();
        if traversal.include(handle, slot_generates_focusable_box(runtime, handle)) {
            targets.push(FocusTarget::Element(handle));
        }
        let mut slot_children = runtime
            .dom_host()
            .assigned_nodes_for_slot_with_options(handle, false);
        if slot_children.is_empty() {
            slot_children = runtime.dom_host().child_handles(handle).collect();
        }
        let child_targets = if let Some(mode) = reading_flow_mode(runtime, handle) {
            sequential_focus_order_for_reading_flow_items(
                runtime,
                handle,
                mode,
                slot_children,
                traversal,
            )
        } else {
            focus_scope_order(runtime, slot_children, traversal)
        };
        targets.extend(child_targets);
        push_focus_entry_with_tab_index(tab_index, targets, entries, order);
        return;
    }

    if let Some(shadow_root) = runtime.dom_host().shadow_root_handle(handle) {
        // A negative shadow host still exposes the enclosing group's
        // own items to entry selection, including distributed children.
        let restricted = if explicit_negative_tab_index(runtime, handle) {
            let Some(owner) = group::linear_owner(runtime, FocusTarget::Element(handle)) else {
                return;
            };
            Some(owner)
        } else {
            None
        };
        let mut targets = Vec::new();
        let tab_index = sequential_tab_index(runtime, handle, traversal.active);
        let delegates_focus =
            runtime.dom_host().shadow_root_delegates_focus(shadow_root) == Some(true);
        if traversal.include(handle, tab_index.is_some() && !delegates_focus) {
            targets.push(FocusTarget::Element(handle));
        }
        let shadow_children = runtime
            .dom_host()
            .child_handles(shadow_root)
            .collect::<Vec<_>>();
        if let Some(mode) = reading_flow_mode(runtime, handle) {
            targets.extend(sequential_focus_order_for_reading_flow_items(
                runtime,
                handle,
                mode,
                shadow_children,
                traversal,
            ));
        } else {
            targets.extend(focus_scope_order(runtime, shadow_children, traversal));
        }
        if let Some(owner) = restricted {
            targets.retain(|&target| group::linear_owner(runtime, target) == Some(owner));
        }
        push_focus_entry_with_tab_index(tab_index.unwrap_or(0), targets, entries, order);
        return;
    }

    let tab_index = sequential_tab_index(runtime, handle, traversal.active);
    if traversal.include(handle, tab_index.is_some())
        && let Some(index) = tab_index.or_else(|| focus_scope_tab_index(runtime, handle))
    {
        push_focus_entry_with_tab_index(index, vec![FocusTarget::Element(handle)], entries, order);
    }
    // Only the select belongs to the page's Tab order. The open picker
    // traverses its children in a separate scope.
    if element.is_html_select() && runtime.uses_base_select_picker(handle) {
        return;
    }
    if let Some(mode) = reading_flow_mode(runtime, handle) {
        push_focus_entry_with_tab_index(
            0,
            sequential_focus_order_for_reading_flow_items(
                runtime,
                handle,
                mode,
                runtime.dom_host().child_handles(handle).collect(),
                traversal,
            ),
            entries,
            order,
        );
        return;
    }
    append_child_entries(runtime, handle, traversal, entries, order);
}

fn append_child_entries(
    runtime: &PageScriptHost,
    handle: DomHandle,
    traversal: &mut navigation::FocusTraversal,
    entries: &mut Vec<SequentialFocusEntry>,
    order: &mut usize,
) {
    for child in runtime.dom_host().child_handles(handle) {
        collect_sequential_focus_entries(runtime, child, traversal, entries, order);
    }
}

fn push_focus_entry_with_tab_index(
    tab_index: i32,
    targets: Vec<FocusTarget>,
    entries: &mut Vec<SequentialFocusEntry>,
    order: &mut usize,
) {
    if targets.is_empty() {
        return;
    }
    entries.push(SequentialFocusEntry {
        tab_index,
        order: *order,
        targets,
    });
    *order += 1;
}

fn sequential_focus_order_for_reading_flow_items(
    runtime: &PageScriptHost,
    container: DomHandle,
    mode: ReadingFlowMode,
    children: Vec<DomHandle>,
    traversal: &mut navigation::FocusTraversal,
) -> Vec<FocusTarget> {
    reading_flow_item_groups(runtime, container, mode, children, traversal)
        .into_iter()
        .flat_map(|(_, targets)| targets)
        .collect()
}

fn reading_flow_item_groups(
    runtime: &PageScriptHost,
    container: DomHandle,
    mode: ReadingFlowMode,
    children: Vec<DomHandle>,
    traversal: &mut navigation::FocusTraversal,
) -> Vec<((i32, i32, i32, usize), Vec<FocusTarget>)> {
    let reverse_tree_order = reading_flow_reverses_tree_order(runtime, container, mode);
    let mut groups = children
        .into_iter()
        .enumerate()
        .flat_map(|(tree_order, child)| {
            reading_flow_item_group(
                runtime,
                child,
                mode,
                tree_order,
                reverse_tree_order,
                traversal,
            )
        })
        .collect::<Vec<_>>();
    groups.sort_by_key(|(key, _)| *key);
    groups
}

fn reading_flow_item_group(
    runtime: &PageScriptHost,
    child: DomHandle,
    mode: ReadingFlowMode,
    tree_order: usize,
    reverse_tree_order: bool,
    traversal: &mut navigation::FocusTraversal,
) -> Vec<((i32, i32, i32, usize), Vec<FocusTarget>)> {
    let read = ComputedStyleRead::new(runtime, child);
    if traversal.trigger_for(child).is_some() || !read.display().is_contents() {
        let (position, reading, layout) = reading_flow_child_order_key(&read, mode);
        let order = if reverse_tree_order {
            usize::MAX - tree_order
        } else {
            tree_order
        };
        return vec![(
            (position, reading, layout, order),
            focus_scope_order(runtime, vec![child], traversal),
        )];
    }

    let mut child_groups = runtime
        .dom_host()
        .child_handles(child)
        .enumerate()
        .flat_map(|(index, grandchild)| {
            reading_flow_item_group(
                runtime,
                grandchild,
                mode,
                index,
                reverse_tree_order,
                traversal,
            )
        })
        .filter(|(_, targets)| !targets.is_empty())
        .collect::<Vec<_>>();
    child_groups.sort_by_key(|(key, _)| *key);
    let Some((key, _)) = child_groups.first().cloned() else {
        return Vec::new();
    };
    let mut targets = Vec::new();
    if traversal.include(
        child,
        sequential_tab_index(runtime, child, traversal.active).is_some(),
    ) && !explicit_negative_tab_index(runtime, child)
    {
        targets.push(FocusTarget::Element(child));
    }
    targets.extend(child_groups.into_iter().flat_map(|(_, targets)| targets));
    vec![(key, targets)]
}

fn reading_flow_reverses_tree_order(
    runtime: &PageScriptHost,
    container: DomHandle,
    mode: ReadingFlowMode,
) -> bool {
    mode == ReadingFlowMode::FlexVisual
        && ComputedStyleRead::new(runtime, container)
            .computed_values()
            .is_some_and(|style| style.clone_flex_direction() == FlexDirection::RowReverse)
}

fn reading_flow_child_order_key(
    read: &ComputedStyleRead<'_>,
    mode: ReadingFlowMode,
) -> (i32, i32, i32) {
    read.computed_values()
        .as_deref()
        .map_or((0, 0, 0), |style| {
            (
                i32::from(style.clone_position().is_absolutely_positioned()),
                style.clone_reading_order(),
                if mode == ReadingFlowMode::SourceOrder {
                    0
                } else {
                    style.clone_order()
                },
            )
        })
}

fn reading_flow_mode(runtime: &PageScriptHost, handle: DomHandle) -> Option<ReadingFlowMode> {
    let style = ComputedStyleRead::new(runtime, handle).computed_values()?;
    let display = style.clone_display();
    let mode = style.clone_reading_flow();
    let applies = match mode {
        ReadingFlowMode::Normal => false,
        ReadingFlowMode::SourceOrder => display != Display::Inline,
        ReadingFlowMode::GridOrder | ReadingFlowMode::GridRows | ReadingFlowMode::GridColumns => {
            display.inside() == DisplayInside::Grid
        }
        ReadingFlowMode::FlexFlow | ReadingFlowMode::FlexVisual => {
            display.inside() == DisplayInside::Flex
        }
    };
    applies.then_some(mode)
}

fn focus_scope_tab_index(runtime: &PageScriptHost, handle: DomHandle) -> Option<i32> {
    let value = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .and_then(Element::explicit_tab_index)
        .unwrap_or(0);
    (value >= 0).then_some(value)
}

fn slot_generates_focusable_box(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let display = ComputedStyleRead::new(runtime, handle).display();
    !display.is_none() && !display.is_contents()
}

fn sequential_tab_index(
    runtime: &PageScriptHost,
    handle: DomHandle,
    active: Option<DomHandle>,
) -> Option<i32> {
    if !is_sequentially_focusable(runtime, handle, active) {
        return None;
    }
    sequential_tab_index_without_scroll_descendant_check(runtime, handle)
}

fn sequential_tab_index_without_scroll_descendant_check(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<i32> {
    let value = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .and_then(Element::explicit_tab_index)
        .unwrap_or_else(|| default_sequential_tab_index(runtime, handle));
    (value >= 0).then_some(value)
}

fn is_sequentially_focusable(
    runtime: &PageScriptHost,
    handle: DomHandle,
    active: Option<DomHandle>,
) -> bool {
    if !is_focusable(runtime, handle) {
        return false;
    }
    if active == Some(handle) {
        return true;
    }
    !element_is_scrollable(runtime, handle) || !has_sequential_focusable_descendant(runtime, handle)
}

fn has_sequential_focusable_descendant(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let mut stack = runtime.dom_host().child_handles(handle).collect::<Vec<_>>();
    if let Some(shadow_root) = runtime.dom_host().shadow_root_handle(handle) {
        stack.extend(runtime.dom_host().child_handles(shadow_root));
    }
    while let Some(candidate) = stack.pop() {
        if is_interactive_sequential_focusable_descendant(runtime, candidate) {
            return true;
        }
        stack.extend(runtime.dom_host().child_handles(candidate));
        if let Some(shadow_root) = runtime.dom_host().shadow_root_handle(candidate) {
            stack.extend(runtime.dom_host().child_handles(shadow_root));
        }
    }
    false
}

fn is_interactive_sequential_focusable_descendant(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    if !is_focusable(runtime, handle) {
        return false;
    }
    let dom = runtime.dom_host().dom();
    let is_interactive_element = dom.has_default_focus_behavior(handle);
    let has_non_negative_tab_index = dom
        .node(handle)
        .and_then(Node::as_element)
        .and_then(Element::explicit_tab_index)
        .is_some_and(|value| value >= 0);
    (is_interactive_element || has_non_negative_tab_index)
        && sequential_tab_index_without_scroll_descendant_check(runtime, handle).is_some()
}

fn explicit_negative_tab_index(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .and_then(Element::explicit_tab_index)
        .is_some_and(|value| value < 0)
}

fn default_sequential_tab_index(runtime: &PageScriptHost, handle: DomHandle) -> i32 {
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return -1;
    };
    let dom = runtime.dom_host().dom();
    // A dialog can receive focus on show without being a Tab stop. Its
    // editing host participates in sequential focus like any other editor.
    let default_tab_stop = if element.is_html_element("dialog") {
        dom.contenteditable_editing_host(handle) == Some(handle)
    } else {
        dom.has_default_focus_behavior(handle)
    };
    // Only focusable options in an open picker participate in this order.
    let picker_option = element.is_html_option()
        && runtime.dom_host().open_select_picker().is_some()
        && runtime.focusable_option_select(handle).is_some();
    if default_tab_stop || picker_option || element_is_scrollable(runtime, handle) {
        0
    } else {
        -1
    }
}

fn negative_shadow_scope_tab_target(
    runtime: &PageScriptHost,
    active: FocusTarget,
    reverse: bool,
) -> Option<FocusTarget> {
    let root = runtime.dom_host().containing_shadow_root(active.anchor())?;
    let host = runtime.dom_host().shadow_root_host(root)?;
    if !explicit_negative_tab_index(runtime, host) {
        return None;
    }
    let local_order = sequential_focus_order_for_children(
        runtime,
        runtime.dom_host().child_handles(root).collect(),
        Some(active.anchor()),
    );
    let remaining = navigation::remaining_targets(runtime, &local_order, active, reverse)?;
    resolve_sequential_focus_order(runtime, remaining, reverse)
        .or_else(|| focusable_adjacent_to_negative_shadow_host(runtime, host, reverse))
}

fn focusable_adjacent_to_negative_shadow_host(
    runtime: &PageScriptHost,
    host: DomHandle,
    reverse: bool,
) -> Option<FocusTarget> {
    let dom = runtime.dom_host().dom();
    let adjacent = |handle| {
        if reverse {
            dom.previous_sibling(handle)
        } else {
            dom.next_sibling(handle)
        }
    };
    std::iter::successors(adjacent(host), |&sibling| adjacent(sibling)).find_map(|sibling| {
        let order = sequential_focus_order_for_children(runtime, vec![sibling], None);
        resolve_sequential_focus_order(runtime, &order, reverse)
    })
}

fn access_key_target(
    runtime: &PageScriptHost,
    document: DomHandle,
    key: &str,
) -> Option<DomHandle> {
    let host = runtime.dom_host();
    host.shadow_including_subtree(document).find(|&handle| {
        host.node(handle)
            .filter(|node| node.is_connected())
            .and_then(Node::as_element)
            .and_then(|element| element.attribute("accesskey"))
            .is_some_and(|value| access_key_attribute_matches(value, key))
    })
}

fn access_key_attribute_matches(value: &str, needle: &str) -> bool {
    value
        .split_ascii_whitespace()
        .any(|token| token.eq_ignore_ascii_case(needle))
}

fn event_boolean_property(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    name: &str,
) -> bool {
    let Some(key) = v8_string(scope, name) else {
        return false;
    };
    crate::context_bootstrap::event_backing(scope, event)
        .get(scope, key.into())
        .is_some_and(|value| value.boolean_value(scope))
}

fn event_string_property(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    name: &str,
) -> Option<String> {
    let key = v8_string(scope, name)?;
    crate::context_bootstrap::event_backing(scope, event)
        .get(scope, key.into())
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
        .map(|value| value.to_rust_string_lossy(scope))
}

fn interest_for_element_target(
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    let runtime = unsafe { &*runtime_ptr };
    let source = runtime.dom_host().element(handle)?;
    // Check the live hyperlink or menu owner again after interest listeners run.
    if !source.is_html_button()
        && source.hyperlink_href().is_none()
        && runtime.dom_host().dom().menu_item_owner(handle).is_none()
    {
        return None;
    }
    let target = resolved_reflected_element_attribute_handle(runtime, handle, "interestfor")?;
    (runtime.dom_host().is_connected(handle) && !is_disabled_form_control(runtime, handle))
        .then_some(target)
}

pub(crate) fn focus_element(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    if let Err(error) =
        focus_element_with_options(scope, runtime_ptr, handle, FocusOptions::default())
    {
        tracing::warn!(?handle, %error, "failed to scroll focused element into view");
    }
}

#[cfg(feature = "devtools")]
/// Performs the focus default action associated with an uncanceled mouse down.
///
/// Blink dispatches `pointerdown`/`mousedown` before it changes focus. It then
/// walks from the hit element through the flat tree to find a mouse-focusable
/// element; if none exists, the previous element is blurred. Keeping this
/// responsibility next to the focus model avoids teaching the CDP input layer
/// about labels, delegated shadow focus, or focus event ordering.
pub(crate) fn perform_mouse_focus_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    hit: DomHandle,
) {
    let mut candidate = Some(hit);
    while let Some(handle) = candidate {
        let runtime = unsafe { &*runtime_ptr };
        let delegates_focus = delegated_focus_target(runtime, handle).is_some();
        if delegates_focus || is_focusable(runtime, handle) {
            if runtime.active_element_handle() != Some(handle) {
                unsafe { &mut *runtime_ptr }.set_pointer_focus(true);
            }
            // Mouse focus keeps the hit point under the pointer, even when a
            // focusable ancestor is taller than the viewport. A shadow host
            // can delegate focus to a different, offscreen control.
            if let Err(error) = focus_element_with_options(
                scope,
                runtime_ptr,
                handle,
                FocusOptions {
                    prevent_scroll: !delegates_focus,
                    ..Default::default()
                },
            ) {
                tracing::warn!(?handle, %error, "failed to scroll delegated focus into view");
            }
            break;
        }
        candidate = runtime.dom_host().flat_tree_parent(handle);
    }
    if candidate.is_none() {
        update_focus(scope, runtime_ptr, None);
    }
    // Focus and blur handlers may have redirected focus or detached the hit.
    let runtime = unsafe { &mut *runtime_ptr };
    let (document, focused) = runtime.focused_document_and_element();
    if focused == candidate
        && runtime.dom_host().is_connected(hit)
        && runtime.dom_host().owner_document_handle(hit) == Some(document)
    {
        runtime.set_sequential_focus_starting_point(document, Some(hit));
    }
}

pub(super) fn element_focus_target(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    if let Some(shadow_root) = runtime.dom_host().shadow_root_handle(handle)
        && runtime.dom_host().shadow_root_delegates_focus(shadow_root) == Some(true)
    {
        delegated_focus_target(runtime, handle)
    } else {
        is_focusable(runtime, handle).then_some(handle)
    }
}

fn focus_element_with_options(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    options: FocusOptions,
) -> Result<(), moli_layout::LayoutError> {
    let runtime = unsafe { &*runtime_ptr };
    let target = if runtime.dom_host().is_html_element_named(handle, "label")
        && !label_receives_programmatic_focus(runtime, handle)
    {
        label_control_handle(runtime, handle)
            .filter(|control| !is_disabled_form_control(runtime, *control))
            .and_then(|control| element_focus_target(runtime, control))
    } else {
        element_focus_target(runtime, handle)
    };
    if let Some(target) = target
        && update_element_focus(
            scope,
            runtime_ptr,
            Some(target),
            SelectionBehaviorOnFocus::Restore,
            options.focus_visible,
        )
        && !options.prevent_scroll
    {
        scroll_node_into_view_if_needed(scope, runtime_ptr, target, None)?;
    }
    Ok(())
}

#[cfg(feature = "devtools")]
pub(crate) fn focus_viewport_for_inspector(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> RendererDomFocusOutcome {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let Some(document) = dom.owner_document_handle(handle) else {
        return RendererDomFocusOutcome::NodeNotFound;
    };
    if dom.document_body_handle_for_document(document) != Some(handle)
        && dom.document_element_handle_for_document(document) != Some(handle)
    {
        return RendererDomFocusOutcome::NodeNotFound;
    }
    let Some(endpoint) = runtime.window_endpoint_for_document(document) else {
        return RendererDomFocusOutcome::NodeNotFound;
    };
    if dom.is_inert_in_document(handle) {
        return RendererDomFocusOutcome::ElementNotFocusable;
    }
    focus_document_viewport(scope, runtime_ptr, document, endpoint);
    RendererDomFocusOutcome::Focused
}

#[cfg(feature = "devtools")]
pub(crate) fn focus_live_element_for_inspector(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> RendererDomFocusOutcome {
    let runtime = unsafe { &*runtime_ptr };
    let Some(node) = runtime.dom_host().node(handle) else {
        return RendererDomFocusOutcome::NodeNotFound;
    };
    if !node.is_element() {
        return RendererDomFocusOutcome::NodeNotElement;
    }
    let delegates_focus = runtime
        .dom_host()
        .shadow_root_handle(handle)
        .is_some_and(|root| {
            runtime.dom_host().shadow_root_delegates_focus(root) == Some(true)
                && delegated_focus_target(runtime, handle).is_some()
        });
    if !is_focusable(runtime, handle) && !delegates_focus {
        return RendererDomFocusOutcome::ElementNotFocusable;
    }

    focus_element(scope, runtime_ptr, handle);
    RendererDomFocusOutcome::Focused
}

fn throw_focus_layout_error(scope: &mut v8::PinScope<'_, '_>, error: moli_layout::LayoutError) {
    let message = format!("Layout failed while focusing element: {error}");
    if let Some(message) = v8_string(scope, &message) {
        let exception = v8::Exception::error(scope, message);
        scope.throw_exception(exception);
    }
}

pub(in crate::native_bridge) fn node_focus_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(FocusArgs { options }) = webidl::parse_args::<FocusArgs>(scope, &args) else {
        return;
    };
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args(scope, &args) else {
        document::detached_focus_method_callback(scope, args, options.focus_visible);
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(document) = runtime.dom_host().owner_document_handle(handle) else {
        return;
    };
    if runtime.allows_script_focus(scope, document)
        && let Err(error) = focus_element_with_options(scope, runtime_ptr, handle, options)
    {
        throw_focus_layout_error(scope, error);
    }
    rv.set_undefined();
}

pub(in crate::native_bridge) fn node_blur_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args(scope, &args) else {
        document::detached_blur_method_callback(scope, args, rv);
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    if (dom.is_html_element_named(handle, "iframe") || dom.is_html_element_named(handle, "frame"))
        && runtime.focus_is_in_frame(handle)
    {
        if let Some(destination) = FocusDestination::parent_viewport(runtime, handle) {
            transition_focus(
                scope,
                runtime_ptr,
                runtime.active_element_handle(),
                destination,
                SelectionBehaviorOnFocus::Preserve,
            );
        }
        rv.set_undefined();
        return;
    }
    let active = runtime.active_element_handle();
    let delegated_active = active
        .zip(runtime.dom_host().shadow_root_handle(handle))
        .is_some_and(|(active, root)| {
            runtime.dom_host().shadow_root_delegates_focus(root) == Some(true)
                && shadow_including_contains(runtime, root, active)
        });
    if active == Some(handle) || delegated_active {
        update_focus(scope, runtime_ptr, None);
    }
    rv.set_undefined();
}
