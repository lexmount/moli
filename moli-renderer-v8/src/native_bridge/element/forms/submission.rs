use super::simple_controls::output_default_value;
use super::*;
use crate::context_bootstrap::EncodedSubmissionBody;
use crate::dom::native::{DocumentReadyState, DomStringValue};
use crate::frame_owner_model::MainDocumentLoadCompletionState;
use crate::native_bridge::context_host::ChildBrowsingContextNavigationRequest;
use crate::native_bridge::element::NodePublicEventDispatchOutcome;
#[cfg(feature = "devtools")]
use crate::native_bridge::element::activate_handle_via_keyboard;
#[cfg(feature = "devtools")]
use crate::native_bridge::element::{TextEditInputType, dispatch_beforeinput};
#[cfg(feature = "devtools")]
use crate::runtime::RendererInputDispatchOutcome;
use crate::runtime::RendererNavigationInitiator;
use crate::util::v8_string;
use moli_dom::forms::normalize_form_submission_newlines;
use moli_encoding::{
    encode_text_for_legacy_web, form_submission_encoding, form_urlencoded_serialize_pairs,
    is_charset_sentinel_name,
};
use moli_page_types::NavigationHistoryMutation;
use url::Url;

#[cfg(feature = "devtools")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ImplicitSubmission {
    TextField,
    DefaultButtonOnly,
}

#[cfg(feature = "devtools")]
fn implicit_submission_mode(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<ImplicitSubmission> {
    let input = runtime.dom_host().node(handle)?.as_element()?;
    if !input.is_html_input() {
        return None;
    }
    match input.input_type() {
        InputType::Text
        | InputType::Search
        | InputType::Tel
        | InputType::Url
        | InputType::Email
        | InputType::Password
        | InputType::Number => Some(ImplicitSubmission::TextField),
        InputType::Date
        | InputType::Month
        | InputType::Week
        | InputType::Time
        | InputType::DatetimeLocal
        | InputType::Checkbox
        | InputType::Radio
        | InputType::Range => Some(ImplicitSubmission::DefaultButtonOnly),
        _ => None,
    }
}

/// Runs the control's Enter default action. Cancellation must not fall
/// through to ordinary character insertion.
#[cfg(feature = "devtools")]
pub(crate) fn perform_implicit_submission_from_control(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    control: DomHandle,
    modifiers: u8,
) -> Option<RendererInputDispatchOutcome> {
    let mode = implicit_submission_mode(unsafe { &*runtime_ptr }, control)?;
    // Only a text field receives an editing event. Other eligible inputs
    // can activate the default button without inserting a line break.
    if mode == ImplicitSubmission::TextField {
        if !dispatch_beforeinput(
            scope,
            runtime_ptr,
            control,
            TextEditInputType::InsertLineBreak,
            None,
        ) {
            return Some(RendererInputDispatchOutcome::default());
        }
        // beforeinput can change the control type, form owner, or document.
        let runtime = unsafe { &*runtime_ptr };
        if !runtime.dom_host().is_connected(control)
            || implicit_submission_mode(runtime, control) != Some(mode)
        {
            return Some(RendererInputDispatchOutcome::default());
        }
    }
    Some(perform_implicit_form_submission(
        scope,
        runtime_ptr,
        control,
        mode,
        modifiers,
    ))
}

#[cfg(feature = "devtools")]
fn perform_implicit_form_submission(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    mode: ImplicitSubmission,
    modifiers: u8,
) -> RendererInputDispatchOutcome {
    let runtime = unsafe { &*runtime_ptr };
    let Some(form_handle) = form_associated_form_owner(runtime, handle) else {
        return RendererInputDispatchOutcome {
            handled: true,
            ..Default::default()
        };
    };
    // The form.elements collection excludes image inputs, but an image input
    // is still a submit button for the implicit-submission default-button
    // search. Use the complete form-data control traversal here.
    let controls = form_data_control_elements(runtime, form_handle);
    if let Some(default_button) = controls
        .iter()
        .copied()
        .find(|candidate| is_valid_submit_button(runtime, *candidate))
    {
        return activate_handle_via_keyboard(scope, runtime_ptr, default_button, modifiers);
    }
    // Without a submit button, only a single blocking field can submit.
    if mode == ImplicitSubmission::DefaultButtonOnly
        || controls.iter().any(|&candidate| {
            candidate != handle
                && implicit_submission_mode(runtime, candidate)
                    == Some(ImplicitSubmission::TextField)
        })
    {
        return RendererInputDispatchOutcome {
            handled: true,
            ..Default::default()
        };
    }

    let had_pending_top_level_navigation = runtime.has_pending_location_navigation();
    let _ = submit_form_with_submit_event(scope, runtime_ptr, form_handle, None, true);
    RendererInputDispatchOutcome {
        handled: true,
        wheel: None,
        triggered_top_level_navigation: !had_pending_top_level_navigation
            && unsafe { &*runtime_ptr }.has_pending_location_navigation(),
        pending_download: None,
        pending_file_chooser: None,
        ..Default::default()
    }
}

const FORM_SUBMISSION_MULTIPART_BOUNDARY_PREFIX: &str = "----MoliFormBoundary";

enum FormResetPlan {
    InputValue {
        handle: DomHandle,
        value: crate::dom::native::DomStringValue,
    },
    Checked {
        handle: DomHandle,
        checked: bool,
    },
    Select {
        handle: DomHandle,
        options: Vec<(DomHandle, bool)>,
    },
    Output {
        handle: DomHandle,
        value: DomStringValue,
    },
}

#[derive(Clone, Copy)]
pub(in crate::native_bridge) enum FormAssociatedResetCallbackTiming {
    Sync,
    Microtask,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "HTMLFormElement.requestSubmit")]
struct FormRequestSubmitArgs<'s> {
    #[webidl(nullable, interface = crate::web_api_interfaces::HTMLElement)]
    submitter: Option<v8::Local<'s, v8::Object>>,
}

fn wrap_handle_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: Option<DomHandle>,
) -> Option<v8::Local<'s, v8::Value>> {
    crate::native_bridge::bridge::wrapped_handle_value(scope, runtime_ptr, handle?)
}

fn wrap_handle_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    crate::native_bridge::bridge::wrapped_handle_value(scope, runtime_ptr, handle)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

pub(crate) fn submit_form_with_submit_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    form_handle: DomHandle,
    submitter_handle: Option<DomHandle>,
    user_initiated: bool,
) -> bool {
    let form_can_dispatch_submit_event = {
        let runtime = unsafe { &*runtime_ptr };
        form_is_connected_or_in_detached_document(runtime, form_handle)
            && !runtime.is_constructing_form_data_for(form_handle)
    };
    if !form_can_dispatch_submit_event {
        return false;
    }
    if !unsafe { &mut *runtime_ptr }.begin_form_submission(form_handle) {
        return false;
    }
    let result = submit_form_with_submit_event_inner(
        scope,
        runtime_ptr,
        form_handle,
        submitter_handle,
        user_initiated,
    );
    unsafe { &mut *runtime_ptr }.end_form_submission(form_handle);
    result
}

fn form_is_connected_or_in_detached_document(
    runtime: &PageScriptHost,
    form_handle: DomHandle,
) -> bool {
    let dom_host = runtime.dom_host();
    if dom_host.is_connected(form_handle) {
        return true;
    }
    let Some(root) = dom_host.root_node_handle(form_handle) else {
        return false;
    };
    dom_host.is_connected(root) || dom_host.node(root).is_some_and(Node::is_document)
}

fn submit_form_with_submit_event_inner(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    form_handle: DomHandle,
    submitter_handle: Option<DomHandle>,
    user_initiated: bool,
) -> bool {
    let invocation = crate::context_bootstrap::web_mcp::begin_form_submit(
        unsafe { &mut *runtime_ptr },
        form_handle,
    );
    let blocked_by_unclosed_form_control = {
        let runtime = unsafe { &*runtime_ptr };
        form_control_elements(runtime, form_handle)
            .into_iter()
            .any(|handle| {
                runtime
                    .dom_host()
                    .node(handle)
                    .and_then(Node::as_element)
                    .is_some_and(Element::blocks_form_submission)
            })
    };
    let skips_constraint_validation = {
        let runtime = unsafe { &mut *runtime_ptr };
        for control in form_control_elements(runtime, form_handle) {
            runtime.set_user_validity(control, true);
        }
        form_submission_skips_constraint_validation(runtime, form_handle, submitter_handle)
    };
    if !skips_constraint_validation
        && !form_validate_for_submission(scope, runtime_ptr, form_handle)
    {
        if let Some(id) = invocation {
            crate::context_bootstrap::web_mcp::form_submission_failed(scope, runtime_ptr, id);
        }
        return false;
    }

    if blocked_by_unclosed_form_control {
        if let Some(event) = construct_simple_event_for_target(
            scope,
            runtime_ptr,
            form_handle,
            "error",
            false,
            false,
            false,
        ) {
            let _ = dispatch_public_event(scope, runtime_ptr, form_handle, event);
        }
        if let Some(id) = invocation {
            crate::context_bootstrap::web_mcp::form_submission_failed(scope, runtime_ptr, id);
        }
        return false;
    }

    let submitter_value = wrap_handle_value(scope, runtime_ptr, submitter_handle);
    if let Some(event) =
        construct_submit_event(scope, runtime_ptr, form_handle, submitter_value, true, true)
    {
        if let Some(id) = invocation {
            crate::context_bootstrap::web_mcp::prepare_submit_event(scope, id, event);
        }
        let allows_default =
            dispatch_public_event(scope, runtime_ptr, form_handle, event).allows_default();
        if let Some(id) = invocation {
            crate::context_bootstrap::web_mcp::finish_form_submit(
                scope,
                runtime_ptr,
                id,
                event,
                allows_default,
            );
        }
        if !allows_default {
            return false;
        }
        let accepted = submit_form_default_action(
            scope,
            runtime_ptr,
            form_handle,
            submitter_handle,
            user_initiated,
        );
        crate::context_bootstrap::web_mcp::finish_form_navigation(
            scope,
            runtime_ptr,
            form_handle,
            accepted,
        );
        return accepted;
    }
    if let Some(id) = invocation {
        crate::context_bootstrap::web_mcp::form_submission_failed(scope, runtime_ptr, id);
    }
    false
}

fn form_submission_skips_constraint_validation(
    runtime: &PageScriptHost,
    form_handle: DomHandle,
    submitter_handle: Option<DomHandle>,
) -> bool {
    submission_attribute(
        runtime,
        form_handle,
        submitter_handle,
        "formnovalidate",
        "novalidate",
    )
    .is_some()
}

pub(in crate::native_bridge) fn form_request_submit_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, form_handle)) =
        node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(form_element) = runtime
        .dom_host()
        .node(form_handle)
        .and_then(Node::as_element)
    else {
        rv.set_undefined();
        return;
    };
    if !form_element.is_html_form() {
        rv.set_undefined();
        return;
    }

    let Some(parsed) = webidl::parse_args::<FormRequestSubmitArgs<'s>>(scope, &args) else {
        return;
    };

    let mut submitter_handle = None;
    if let Some(value) = parsed.submitter {
        let document_handle = runtime
            .dom_host()
            .owner_document_handle(form_handle)
            .or_else(|| Some(runtime.dom_host().document_handle()));
        let Some(submitter) = node_or_foreign_arg_handle_allow_detached(
            scope,
            runtime_ptr,
            document_handle,
            value.into(),
        ) else {
            throw_type_error(scope, "requestSubmit submitter must be a submit button");
            return;
        };
        if !is_valid_submit_button(runtime, submitter) {
            throw_type_error(scope, "requestSubmit submitter must be a submit button");
            return;
        }
        if form_associated_form_owner(runtime, submitter) != Some(form_handle) {
            throw_dom_exception(
                scope,
                "NotFoundError",
                8,
                "The specified element is not owned by this form element.",
            );
            return;
        }
        submitter_handle = Some(submitter);
    }

    let _ = submit_form_with_submit_event(scope, runtime_ptr, form_handle, submitter_handle, false);
    rv.set_undefined();
}

pub(in crate::native_bridge) fn form_reset_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, form_handle)) =
        node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if runtime
        .dom_host()
        .node(form_handle)
        .and_then(Node::as_element)
        .is_none_or(|element| !element.is_html_form())
    {
        rv.set_undefined();
        return;
    }

    if dispatch_form_reset_event(scope, runtime_ptr, form_handle).allows_default() {
        crate::context_bootstrap::web_mcp::cancel_form_execution(scope, runtime_ptr, form_handle);
        let _ = reset_form_default_action(
            scope,
            runtime_ptr,
            form_handle,
            FormAssociatedResetCallbackTiming::Sync,
        );
    }
    rv.set_undefined();
}

pub(in crate::native_bridge::element) fn dispatch_form_reset_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    form_handle: DomHandle,
) -> NodePublicEventDispatchOutcome {
    let Some(event) = construct_simple_event_for_target(
        scope,
        runtime_ptr,
        form_handle,
        "reset",
        true,
        true,
        false,
    ) else {
        return NodePublicEventDispatchOutcome::canceled_before_dispatch();
    };
    dispatch_public_event(scope, runtime_ptr, form_handle, event)
}

pub(in crate::native_bridge) fn form_submit_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, form_handle)) =
        node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if runtime
        .dom_host()
        .node(form_handle)
        .and_then(Node::as_element)
        .is_none_or(|element| !element.is_html_form())
    {
        rv.set_undefined();
        return;
    }

    let accepted = submit_form_default_action(scope, runtime_ptr, form_handle, None, false);
    crate::context_bootstrap::web_mcp::finish_form_navigation(
        scope,
        runtime_ptr,
        form_handle,
        accepted,
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn reset_form_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    form_handle: DomHandle,
    callback_timing: FormAssociatedResetCallbackTiming,
) -> bool {
    let (controls, plans) = {
        let runtime = unsafe { &*runtime_ptr };
        let controls = form_control_elements(runtime, form_handle);
        let plans = controls
            .iter()
            .copied()
            .filter_map(|handle| build_form_reset_plan(runtime, handle))
            .collect::<Vec<_>>();
        (controls, plans)
    };
    let mut changed_text_controls = Vec::new();
    let did_change =
        custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            let runtime = unsafe { &mut *runtime_ptr };
            let mut did_change = false;
            for handle in controls {
                did_change |= runtime.set_user_validity(handle, false);
                did_change |= runtime.set_indeterminate_override(runtime_ptr, handle, None);
            }
            for plan in plans {
                match plan {
                    FormResetPlan::InputValue { handle, value } => {
                        let previous_value = text_control_value_dom_string(runtime, handle);
                        did_change |= runtime.set_input_value_with_dirty(handle, &value, false);
                        let next_value = text_control_value_dom_string(runtime, handle);
                        if next_value != previous_value {
                            let end = next_value.utf16_units().len() as u32;
                            let selection_changed =
                                runtime.set_text_control_selection(handle, end, end, "none");
                            did_change |= selection_changed;
                            if runtime.text_control_has_selection_editor(handle) {
                                changed_text_controls.push((handle, selection_changed));
                            }
                        }
                    }
                    FormResetPlan::Checked { handle, checked } => {
                        did_change |= runtime.set_checked_state_with_dirty(
                            runtime_ptr,
                            handle,
                            checked,
                            false,
                        );
                    }
                    FormResetPlan::Select { handle, options } => {
                        for (option, selected) in options {
                            did_change |= runtime.set_selected_state_with_dirty(
                                scope,
                                runtime_ptr,
                                option,
                                selected,
                                false,
                            );
                        }
                        did_change |= runtime
                            .dom_host_mut()
                            .set_select_explicit_none_state(handle, false);
                        did_change |= runtime.sync_selectedcontents_for_select_in_reaction_scope(
                            scope,
                            runtime_ptr,
                            handle,
                        );
                    }
                    FormResetPlan::Output { handle, value } => {
                        did_change |= runtime.set_text_content_appending_to_current_reaction_queue(
                            scope,
                            runtime_ptr,
                            handle,
                            value,
                        );
                        did_change |= runtime
                            .dom_host_mut()
                            .set_output_default_value_state(handle, None);
                    }
                }
            }
            did_change
        });
    for (handle, selection_changed) in changed_text_controls {
        restore_focused_text_control_selection(scope, runtime_ptr, handle);
        if selection_changed || unsafe { &*runtime_ptr }.active_element_handle() == Some(handle) {
            queue_text_control_selection_change_event(scope, runtime_ptr, handle);
        }
    }
    match callback_timing {
        FormAssociatedResetCallbackTiming::Sync => {
            crate::custom_elements::dispatch_form_reset_callbacks_for_form(
                scope,
                runtime_ptr,
                form_handle,
            );
        }
        FormAssociatedResetCallbackTiming::Microtask => {
            crate::custom_elements::enqueue_form_reset_callbacks_for_form(
                scope,
                runtime_ptr,
                form_handle,
            );
        }
    }
    did_change
}

pub(in crate::native_bridge) fn submit_form_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    form_handle: DomHandle,
    submitter: Option<DomHandle>,
    user_initiated: bool,
) -> bool {
    let form_can_submit = {
        let runtime = unsafe { &*runtime_ptr };
        form_is_connected_or_in_detached_document(runtime, form_handle)
            && !runtime.is_constructing_form_data_for(form_handle)
    };
    if !form_can_submit {
        return false;
    }

    let method = {
        let runtime = unsafe { &*runtime_ptr };
        resolve_form_submission_method(runtime, form_handle, submitter)
    };
    if method == "dialog" {
        return submit_dialog_form(scope, runtime_ptr, form_handle, submitter);
    }

    let (action, source_document) = {
        let runtime = unsafe { &*runtime_ptr };
        let source_document = runtime.dom_host().owner_document_handle(form_handle);
        (
            resolve_form_submission_action(runtime, form_handle, submitter),
            source_document,
        )
    };
    // A parsed/detached Document has no browsing context to navigate. Resolve
    // that from the native document, independently of the form's wrapper kind.
    let (submitting_document, initiator_url, initiator_origin, allows_local_files) = {
        let runtime = unsafe { &*runtime_ptr };
        let Some(document) =
            source_document.filter(|&document| runtime.document_has_browsing_context(document))
        else {
            return false;
        };
        let Some(initiator_url) = runtime
            .owner_dispatch_scope_for_node(document)
            .and_then(|owner| runtime.document_referrer_source_url_for_dispatch_scope(owner))
        else {
            return false;
        };
        (
            document,
            initiator_url,
            moli_url::WebOrigin::from_serialized(
                &runtime
                    .document_security_origin(document)
                    .ascii_serialization(),
            ),
            runtime
                .owner_dispatch_scope_for_node(document)
                .and_then(|scope| runtime.document_resource_loader_for_dispatch_scope(scope))
                .is_some_and(|loader| loader.request_client().has_document_file_access()),
        )
    };
    // Capture the form Document's authority before formdata can replace its
    // frame. Both methods must stop before navigation events or seed updates.
    let blocked_ancestor_targets = super::super::activation::form_blocked_ancestor_targets(
        unsafe { &*runtime_ptr },
        form_handle,
        &action,
    );
    let Some(request) =
        build_form_submission_request(scope, runtime_ptr, form_handle, submitter, action)
    else {
        return false;
    };
    if !form_is_connected_or_in_detached_document(unsafe { &*runtime_ptr }, form_handle) {
        return false;
    }
    // Entry construction fires formdata. Read the selected attributes and the
    // owning Document's first base target only after its listeners finish.
    let target_name = {
        let runtime = unsafe { &*runtime_ptr };
        let override_target =
            submitter.and_then(|handle| reflected_attribute(runtime, handle, "formtarget"));
        super::super::activation::form_navigation_target_name(runtime, form_handle, override_target)
    };
    // formdata may update the policy after the submitting document was captured.
    let runtime = unsafe { &*runtime_ptr };
    let Some(mut policy) = runtime
        .owner_dispatch_scope_for_node(submitting_document)
        .and_then(|owner| runtime.document_policy_container_for_inheritance(owner))
    else {
        return false;
    };
    let suppress_referrer = super::super::activation::form_navigation_suppresses_referrer(
        runtime,
        form_handle,
        target_name.as_deref(),
    );
    if suppress_referrer {
        policy.referrer_policy = Some("no-referrer".to_owned());
    }
    let initiator = RendererNavigationInitiator::new(
        initiator_url,
        initiator_origin,
        if suppress_referrer {
            Some("no-referrer".to_owned())
        } else {
            crate::context_bootstrap::document_referrer_policy_for_native_document(
                runtime,
                submitting_document,
            )
        },
        policy,
        allows_local_files,
    );

    let Some(target) = super::super::activation::choose_form_navigation_target(
        scope,
        runtime_ptr,
        form_handle,
        target_name.as_deref(),
        request.url(),
    ) else {
        return false;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let Some(source) =
        source_document.and_then(|document| runtime.owner_dispatch_scope_for_node(document))
    else {
        return false;
    };
    let destination = match &target {
        super::super::activation::FormNavigationTarget::Local(destination) => *destination,
        super::super::activation::FormNavigationTarget::Related(_) => source,
    };
    if blocked_ancestor_targets.contains(&destination) {
        return true;
    }
    if runtime.blocks_ancestor_navigation(source, destination, request.url()) {
        return false;
    }
    let mutation = runtime.form_navigation_history_mutation_for_scope(
        source_document,
        destination,
        request.url(),
        user_initiated,
    );
    let Some(source_element) =
        wrap_handle_object(scope, runtime_ptr, submitter.unwrap_or(form_handle))
    else {
        return false;
    };
    let navigation = PlannedFormNavigation {
        initiator,
        form: form_handle,
        submitter,
        source_document,
        source_element: v8::Global::new(scope, source_element),
        destination,
        request,
        mutation,
        user_initiated,
        source_document_identity: runtime.root_document_lifecycle_identity(),
        related_source: None,
    };
    match target {
        super::super::activation::FormNavigationTarget::Local(_) => {
            unsafe { &mut *runtime_ptr }.queue_form_navigation_task(navigation)
        }
        super::super::activation::FormNavigationTarget::Related(target) => {
            unsafe { &mut *runtime_ptr }.queue_related_form_navigation_task(target, navigation)
        }
    }
}

fn top_level_form_history_mutation(
    runtime: &PageScriptHost,
    form_document: DomHandle,
    destination: &str,
) -> NavigationHistoryMutation {
    // The Complete ready state precedes delivery of the window load event.
    let form_is_loading = form_document == runtime.document_handle()
        && runtime.current_main_document_task_owner().map_or_else(
            || runtime.document_ready_state() != DocumentReadyState::Complete,
            |owner| {
                runtime.current_main_document_load_completion_state(owner)
                    != Some(MainDocumentLoadCompletionState::Completed)
            },
        );
    if form_is_loading
        || runtime.main_document_is_initial_empty()
        || destination.starts_with("javascript:")
    {
        NavigationHistoryMutation::Replace
    } else {
        NavigationHistoryMutation::Push
    }
}

fn submit_dialog_form(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    form_handle: DomHandle,
    submitter: Option<DomHandle>,
) -> bool {
    let (dialog, result) = {
        let runtime = unsafe { &*runtime_ptr };
        let Some(dialog) = nearest_ancestor_dialog(runtime, form_handle) else {
            return false;
        };
        let result = dialog_submission_result(runtime, submitter);
        (dialog, result)
    };
    close_dialog_element(scope, runtime_ptr, dialog, result.as_deref(), None)
}

fn nearest_ancestor_dialog(runtime: &PageScriptHost, handle: DomHandle) -> Option<DomHandle> {
    let mut current = runtime.dom_host().parent_node(handle);
    while let Some(parent) = current {
        if runtime.dom_host().is_html_element_named(parent, "dialog") {
            return Some(parent);
        }
        current = runtime.dom_host().parent_node(parent);
    }
    None
}

fn dialog_submission_result(
    runtime: &PageScriptHost,
    submitter: Option<DomHandle>,
) -> Option<String> {
    let Some(submitter) = submitter else {
        return Some(String::new());
    };
    let element = runtime.dom_host().node(submitter)?.as_element()?;
    if element.is_html_input() && element.input_type() == InputType::Image {
        let (x, y) = runtime
            .active_image_submitter_coordinate(submitter)
            .unwrap_or((0, 0));
        return Some(format!("{x},{y}"));
    }
    element.attribute("value").map(str::to_owned)
}

#[derive(Debug)]
pub(in crate::native_bridge) enum FormSubmissionMethod {
    Get {
        resolved_url: Url,
    },
    Post {
        resolved_url: Url,
        body: moli_fetch::RequestBody,
        content_type: String,
        form_data_entries: Vec<(String, v8::Global<v8::Value>)>,
    },
}

impl FormSubmissionMethod {
    fn url(&self) -> &Url {
        match self {
            Self::Get { resolved_url } | Self::Post { resolved_url, .. } => resolved_url,
        }
    }
}

/// Values fixed by submission, before author code can mutate the form again.
#[derive(Debug)]
pub(in crate::native_bridge) struct PlannedFormNavigation {
    initiator: RendererNavigationInitiator,
    pub(in crate::native_bridge) form: DomHandle,
    pub(in crate::native_bridge) submitter: Option<DomHandle>,
    pub(in crate::native_bridge) destination: crate::native_bridge::OwnerDispatchScope,
    pub(in crate::native_bridge) source_document: Option<DomHandle>,
    source_element: v8::Global<v8::Object>,
    request: FormSubmissionMethod,
    mutation: moli_page_types::NavigationHistoryMutation,
    user_initiated: bool,
    pub(in crate::native_bridge) source_document_identity:
        Option<crate::RendererDocumentLifecycleIdentity>,
    pub(in crate::native_bridge) related_source:
        Option<crate::script_vm::WeakRendererPageScriptEnvironment>,
}

impl PlannedFormNavigation {
    pub(in crate::native_bridge) fn prepare_for_related_target(
        &mut self,
        runtime: &mut PageScriptHost,
    ) {
        self.source_document = None;
        self.destination = crate::native_bridge::OwnerDispatchScope::Top;
        self.mutation = runtime.form_navigation_history_mutation_for_scope(
            None,
            self.destination,
            self.request.url(),
            self.user_initiated,
        );
    }
    pub(in crate::native_bridge) fn is_javascript_url(&self) -> bool {
        self.request.url().scheme() == "javascript"
    }
}

pub(in crate::native_bridge) fn apply_planned_form_navigation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    navigation: PlannedFormNavigation,
    handoff: Option<crate::page_task_queue::RendererTopLevelNavigationHandoff>,
    source_can_access_target: bool,
) -> bool {
    use crate::native_bridge::OwnerDispatchScope;
    let runtime = unsafe { &mut *runtime_ptr };
    let window = match navigation.destination {
        OwnerDispatchScope::Top => runtime
            .page_default_context(scope)
            .map(|context| context.global(scope)),
        OwnerDispatchScope::Child(handle) => {
            runtime.existing_child_browsing_context_window_wrapper(scope, handle)
        }
        OwnerDispatchScope::LightweightPopup(id) => runtime.lightweight_popup_window(scope, id),
    };
    let current_url = match navigation.destination {
        OwnerDispatchScope::Top => Some(runtime.document_url().clone()),
        OwnerDispatchScope::Child(handle) => runtime.child_browsing_context_current_url(handle),
        OwnerDispatchScope::LightweightPopup(id) => runtime.lightweight_popup_document_url(id),
    };
    let destination_url = navigation.request.url();
    // Fragment navigation fires in the target even for a cross-origin source.
    // A POST resource always replaces the Document, including at the same URL.
    let same_document_fragment = matches!(&navigation.request, FormSubmissionMethod::Get { .. })
        && destination_url.fragment().is_some()
        && current_url.is_some_and(|current| {
            current[..url::Position::AfterQuery] == destination_url[..url::Position::AfterQuery]
        });
    let source_element =
        source_can_access_target.then(|| v8::Local::new(scope, &navigation.source_element));
    if same_document_fragment
        && let Some(location) = window
            .and_then(|window| crate::context_bootstrap::window_location_for_holder(scope, window))
    {
        crate::context_bootstrap::navigate_location_object_for_element_fragment(
            scope,
            location,
            destination_url.as_str(),
            if navigation.mutation == moli_page_types::NavigationHistoryMutation::Replace {
                crate::context_bootstrap::LocationNavigationKind::Replace
            } else {
                crate::context_bootstrap::LocationNavigationKind::Assign
            },
            source_element,
            navigation.user_initiated,
            source_can_access_target,
        );
        return true;
    }
    let form_data = match &navigation.request {
        FormSubmissionMethod::Get { .. } => None,
        FormSubmissionMethod::Post {
            form_data_entries, ..
        } => {
            let Some(window) = window else {
                return false;
            };
            let Some(form_data) =
                form_data_object_from_entries_for_window(scope, window, form_data_entries)
            else {
                return false;
            };
            Some(form_data)
        }
    };
    if source_can_access_target && let Some(window) = window {
        let proceed = match navigation.destination {
            OwnerDispatchScope::Top =>
                crate::context_bootstrap::begin_top_level_element_navigation(
                    scope, window, navigation.request.url(), navigation.mutation,
                    source_element, true, navigation.user_initiated, form_data,
                ),
            OwnerDispatchScope::Child(_) | OwnerDispatchScope::LightweightPopup(_) =>
                crate::context_bootstrap::dispatch_cross_document_navigation_navigate_event_for_window_with_type_and_form_data(
                    scope, window, navigation.request.url().as_str(), navigation.mutation.navigation_type(),
                    source_element, navigation.user_initiated, None, form_data,
                ),
        };
        if !proceed {
            return true;
        }
    }
    let request = match navigation.request {
        FormSubmissionMethod::Get { resolved_url } => ChildBrowsingContextNavigationRequest {
            initiator: navigation.initiator,
            url: resolved_url,
            method: "GET".to_owned(),
            body: None,
            request_headers: Vec::new(),
        },
        FormSubmissionMethod::Post {
            resolved_url,
            body,
            content_type,
            ..
        } => ChildBrowsingContextNavigationRequest {
            initiator: navigation.initiator,
            url: resolved_url,
            method: "POST".to_owned(),
            body: Some(body),
            request_headers: vec![("Content-Type".to_owned(), content_type)],
        },
    };
    let runtime = unsafe { &mut *runtime_ptr };
    let target_child = match navigation.destination {
        OwnerDispatchScope::Child(handle) => Some(handle),
        _ => None,
    };
    match navigation.destination {
        OwnerDispatchScope::LightweightPopup(id) => runtime
            .navigate_lightweight_popup_window_with_request(
                scope,
                id,
                request,
                if navigation.mutation == moli_page_types::NavigationHistoryMutation::Replace {
                    crate::context_bootstrap::LocationNavigationKind::Replace
                } else {
                    crate::context_bootstrap::LocationNavigationKind::Assign
                },
            ),
        OwnerDispatchScope::Top | OwnerDispatchScope::Child(_) => {
            // History handling is fixed at submission; the actual history is
            // read when navigation begins, after the task's preceding work.
            let context = if target_child.is_none() {
                runtime.page_default_context(scope)
            } else {
                None
            };
            let context = context.unwrap_or_else(|| scope.get_current_context());
            let scope = &mut v8::ContextScope::new(scope, context);
            let history = crate::context_bootstrap::FormNavigationHistory::capture(
                scope,
                runtime,
                navigation.source_document,
                target_child,
                &request.url,
                Some(navigation.mutation),
            );
            if let Some(handle) = target_child {
                let initiator = navigation
                    .source_document
                    .and_then(|document| runtime.owner_dispatch_scope_for_node(document));
                let navigated = runtime.queue_deferred_child_form_navigation_request(
                    scope,
                    handle,
                    request,
                    history.entry_seed,
                    history.mutation,
                    initiator,
                );
                if navigated {
                    if let Some(document) = navigation.source_document {
                        runtime.set_pending_child_navigation_download_source(handle, document);
                    }
                    runtime.mark_pending_form_submission_child_navigation(navigation.form, handle);
                    crate::context_bootstrap::web_mcp::bind_child_navigation(
                        runtime,
                        navigation.form,
                        handle,
                    );
                }
                navigated
            } else {
                if request.url.scheme() != "javascript"
                    && !runtime.dispatch_main_document_tree_beforeunload(scope)
                {
                    return false;
                }
                runtime.record_pending_location_navigation_request(
                    handoff,
                    request.url,
                    request.method,
                    request.body,
                    request.request_headers,
                    history.entry_seed,
                    moli_fetch::BrowserNavigationRequestKind::Navigate,
                    Some(crate::native_bridge::LocationNavigationSource::Document {
                        initiator: request.initiator,
                        initial_document_environment: None,
                    }),
                    None,
                );
                if navigation.related_source.is_none() {
                    crate::context_bootstrap::web_mcp::bind_root_navigation(
                        runtime,
                        navigation.form,
                    );
                }
                true
            }
        }
    }
}

fn build_form_submission_request(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    form_handle: DomHandle,
    submitter: Option<DomHandle>,
    action: String,
) -> Option<FormSubmissionMethod> {
    let (method, enctype, submission_encoding) = {
        let runtime = unsafe { &*runtime_ptr };
        let method = resolve_form_submission_method(runtime, form_handle, submitter);
        let enctype = (method == "post")
            .then(|| resolve_form_submission_enctype(runtime, form_handle, submitter));
        let submission_encoding = selected_form_submission_encoding(runtime, form_handle);
        (method, enctype, submission_encoding)
    };
    if method == "dialog" {
        return None;
    }

    let entries = serialize_form_submission_entries(
        scope,
        runtime_ptr,
        form_handle,
        submitter,
        submission_encoding,
    );
    let mut resolved_url = Url::parse(&action).ok()?;
    // "Get action URL" discards the entry list after constructing it. These
    // submissions neither rewrite the query nor attach a POST resource.
    if matches!(resolved_url.scheme(), "ftp" | "javascript")
        || (resolved_url.scheme() == "data" && method == "post")
    {
        return Some(FormSubmissionMethod::Get { resolved_url });
    }
    if method == "post" {
        let encoded = serialize_submission_body(scope, &entries, enctype?, submission_encoding)?;
        return Some(FormSubmissionMethod::Post {
            resolved_url,
            body: moli_fetch::RequestBody::buffered(encoded.body.into(), encoded.has_blob_upload),
            content_type: encoded.content_type,
            form_data_entries: entries,
        });
    }

    resolved_url.set_query(None);
    let entries =
        normalize_form_submission_pairs(form_data_entries_to_string_pairs(scope, &entries));
    let query = form_urlencoded_serialize_pairs(
        entries
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str())),
        submission_encoding,
    );
    resolved_url.set_query(Some(&query));
    Some(FormSubmissionMethod::Get { resolved_url })
}

fn serialize_form_submission_entries(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    form_handle: DomHandle,
    submitter: Option<DomHandle>,
    submission_encoding: &'static encoding_rs::Encoding,
) -> Vec<(String, v8::Global<v8::Value>)> {
    let mut entries =
        construct_form_data_entries_for_form(scope, runtime_ptr, form_handle, submitter)
            .unwrap_or_default();
    rewrite_charset_entries_for_submission(scope, submission_encoding.name(), &mut entries);
    entries
}

fn rewrite_charset_entries_for_submission(
    scope: &mut v8::PinScope<'_, '_>,
    encoding_name: &str,
    entries: &mut [(String, v8::Global<v8::Value>)],
) {
    if !entries
        .iter()
        .any(|(name, _)| is_charset_sentinel_name(name))
    {
        return;
    }
    let Some(value) = v8_string(scope, encoding_name) else {
        return;
    };
    let value: v8::Local<'_, v8::Value> = value.into();
    for (name, entry_value) in entries {
        if is_charset_sentinel_name(name) {
            *entry_value = v8::Global::new(scope, value);
        }
    }
}

fn selected_form_submission_encoding(
    runtime: &PageScriptHost,
    form_handle: DomHandle,
) -> &'static encoding_rs::Encoding {
    form_submission_encoding(
        form_attribute_value(runtime, form_handle, "accept-charset"),
        runtime.document_character_set(),
    )
}

fn resolve_form_submission_action(
    runtime: &PageScriptHost,
    form_handle: DomHandle,
    submitter: Option<DomHandle>,
) -> String {
    let document_url = || form_owner_document_url(runtime, form_handle);
    if let Some(submitter) = submitter
        && let Some(value) = form_attribute_value(runtime, submitter, "formaction")
    {
        return resolve_form_action_value(runtime, submitter, value, document_url);
    }
    reflected_form_action(runtime, form_handle, "action", document_url)
}

fn form_owner_document_url(runtime: &PageScriptHost, form_handle: DomHandle) -> String {
    runtime
        .dom_host()
        .node(form_handle)
        .and_then(Node::owner_document)
        .and_then(|document_handle| {
            runtime
                .dom_host()
                .node(document_handle)
                .and_then(Node::as_document)
                .map(|document| document.url().to_string())
        })
        .unwrap_or_else(|| runtime.document_url().to_string())
}

// Only absence falls back to the form. An explicitly empty override wins.
fn submission_attribute<'a>(
    runtime: &'a PageScriptHost,
    form: DomHandle,
    submitter: Option<DomHandle>,
    override_name: &str,
    name: &str,
) -> Option<&'a str> {
    let dom = runtime.dom_host().dom();
    submitter
        .and_then(|handle| dom.element(handle)?.attribute(override_name))
        .or_else(|| dom.element(form)?.attribute(name))
}

fn resolve_form_submission_method(
    runtime: &PageScriptHost,
    form_handle: DomHandle,
    submitter: Option<DomHandle>,
) -> &'static str {
    submission_attribute(runtime, form_handle, submitter, "formmethod", "method")
        .map(normalized_form_method)
        .unwrap_or("get")
}

fn resolve_form_submission_enctype(
    runtime: &PageScriptHost,
    form_handle: DomHandle,
    submitter: Option<DomHandle>,
) -> &'static str {
    submission_attribute(runtime, form_handle, submitter, "formenctype", "enctype")
        .map(normalized_form_enctype)
        .unwrap_or("application/x-www-form-urlencoded")
}

fn serialize_submission_body(
    scope: &mut v8::PinScope<'_, '_>,
    entries: &[(String, v8::Global<v8::Value>)],
    enctype: &str,
    submission_encoding: &'static encoding_rs::Encoding,
) -> Option<EncodedSubmissionBody> {
    Some(match enctype {
        "multipart/form-data" => form_data_entries_multipart_body(
            scope,
            entries,
            FORM_SUBMISSION_MULTIPART_BOUNDARY_PREFIX,
            submission_encoding,
        )
        .ok()?,
        "text/plain" => {
            let body =
                normalize_form_submission_pairs(form_data_entries_to_string_pairs(scope, entries))
                    .iter()
                    .map(|(name, value)| format!("{name}={value}\r\n"))
                    .collect::<Vec<_>>()
                    .join("");
            EncodedSubmissionBody {
                has_blob_upload: false,
                body: encode_text_for_legacy_web(&body, submission_encoding).into_owned(),
                content_type: "text/plain".to_owned(),
            }
        }
        _ => EncodedSubmissionBody {
            has_blob_upload: false,
            body: form_urlencoded_serialize_pairs(
                normalize_form_submission_pairs(form_data_entries_to_string_pairs(scope, entries))
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str())),
                submission_encoding,
            )
            .into_bytes(),
            content_type: "application/x-www-form-urlencoded".to_owned(),
        },
    })
}

fn normalize_form_submission_pairs(entries: Vec<(String, String)>) -> Vec<(String, String)> {
    entries
        .into_iter()
        .map(|(name, value)| {
            (
                normalize_form_submission_newlines(&name),
                normalize_form_submission_newlines(&value),
            )
        })
        .collect()
}

fn build_form_reset_plan(runtime: &PageScriptHost, handle: DomHandle) -> Option<FormResetPlan> {
    let element = runtime.dom_host().node(handle).and_then(Node::as_element)?;
    match element.local_name() {
        "input" => {
            let input_type = element.input_type();
            if input_type.is_checkable() {
                Some(FormResetPlan::Checked {
                    handle,
                    checked: element.attribute("checked").is_some(),
                })
            } else {
                Some(FormResetPlan::InputValue {
                    handle,
                    value: element.attribute_dom_string("value").unwrap_or_default(),
                })
            }
        }
        "textarea" => Some(FormResetPlan::InputValue {
            handle,
            value: node_direct_text_content_dom_string(runtime, handle).unwrap_or_default(),
        }),
        "select" => Some(FormResetPlan::Select {
            handle,
            options: runtime
                .dom_host()
                .select_option_elements(handle)
                .into_iter()
                .map(|option| {
                    let selected = runtime
                        .dom_host()
                        .node(option)
                        .and_then(Node::as_element)
                        .is_some_and(|element| element.attribute("selected").is_some());
                    (option, selected)
                })
                .collect(),
        }),
        "output" => Some(FormResetPlan::Output {
            handle,
            value: output_default_value(runtime, handle),
        }),
        _ => None,
    }
}
