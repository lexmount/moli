use super::super::node::{
    node_is_document, node_or_existing_detached_arg_handle,
    node_runtime_and_handle_from_object_or_detached, remove_child_in_reaction_scope,
};
use super::{
    PageScriptHost, document_associated_window_for_object, document_receiver_runtime_and_handle,
    is_html_document, throw_dom_exception,
};
use crate::native_bridge::element::{
    TextEditInputType, contenteditable_editing_host, dispatch_text_control_event,
    form_control_is_effectively_disabled, is_text_control,
    queue_text_control_selection_change_event, replace_contenteditable_selection,
    replace_text_control_selection, replace_text_control_selection_for_insert_html,
    text_control_value,
};
use crate::{
    custom_elements,
    document_runtime::DomHandle,
    dom::native::Node,
    native_bridge::OwnerDispatchScope,
    util::{
        call_object_method, node_wrapper_from_handle, throw_type_error, utf16_next_scalar_boundary,
        utf16_previous_scalar_boundary, utf16_replace_units_range_lossy,
        utf16_scalar_boundary_at_or_after, utf16_units, v8_string, v8str,
    },
    webidl,
};
use moli_webapi_declare::WebApiObject;

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct DocumentStreamMethodsDeclaration {
    #[webapi(method, callback = node_document_open_callback)]
    open: (),
    #[webapi(method, callback = node_document_write_callback)]
    write: (),
    #[webapi(method, callback = node_document_writeln_callback)]
    writeln: (),
    #[webapi(method, callback = node_document_close_callback)]
    close: (),
}

pub(in crate::native_bridge) fn install_document_stream_methods<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) {
    let _ = DocumentStreamMethodsDeclaration::default().initialize(scope, document);
}

fn document_stream_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let receiver = document_receiver_runtime_and_handle(scope, document);
    if receiver.is_none() {
        throw_type_error(scope, "Illegal invocation");
    }
    receiver
}

fn validate_document_stream(
    scope: &mut v8::PinScope<'_, '_>,
    host: &PageScriptHost,
    document: DomHandle,
    xml_error: &'static str,
) -> bool {
    if !is_html_document(host, document) {
        throw_dom_exception(scope, "InvalidStateError", 11, xml_error);
        return false;
    }
    if host.has_throw_on_dynamic_markup_insertion_counter(document) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The object is in an invalid state.",
        );
        return false;
    }
    true
}

struct DocumentWriteInput {
    text: String,
    is_trusted: bool,
}

pub(in crate::native_bridge) fn node_document_write_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    node_document_write_or_writeln_callback(scope, args, rv, false);
}

pub(in crate::native_bridge) fn node_document_writeln_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    node_document_write_or_writeln_callback(scope, args, rv, true);
}

fn node_document_write_or_writeln_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
    append_newline: bool,
) {
    let document = args.this();
    if document_stream_receiver(scope, document).is_none() {
        return;
    }
    let (api_name, api_prefix, sink) = if append_newline {
        ("writeln", "Document.writeln", "Document writeln")
    } else {
        ("write", "Document.write", "Document write")
    };
    let input = match document_write_input(scope, &args, api_prefix) {
        Ok(input) => input,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let mut html = input.text;
    if !input.is_trusted {
        let Some((host_ptr, handle)) = document_stream_receiver(scope, document) else {
            return;
        };
        let Some(compliant) =
            trusted_document_write_html(scope, host_ptr, document, handle, &html, sink, api_name)
        else {
            return;
        };
        html = compliant;
    }
    if append_newline {
        html.push('\n');
    }

    // Conversion and the default Trusted Types policy can run author code.
    // Resolve the current receiver and its browsing context afterwards.
    let Some((host_ptr, handle)) = document_stream_receiver(scope, document) else {
        return;
    };
    let host = unsafe { &*host_ptr };
    if !validate_document_stream(scope, host, handle, "Only HTML documents support write().") {
        return;
    }
    match host.owner_dispatch_scope_for_node(handle) {
        Some(OwnerDispatchScope::Top) => {
            let needs_open = !host.has_active_parser_write_insertion_point()
                && !host.document_write_stream_is_open();
            if needs_open
                && (current_script_ignores_document_write_without_parser_insertion_point(host)
                    || !host.check_document_stream_open_origin(scope, OwnerDispatchScope::Top)
                    || !PageScriptHost::prepare_root_document_replacement(scope, host_ptr, handle))
            {
                return;
            }
            let _ = unsafe { &mut *host_ptr }.write_html(scope, host_ptr, handle, &html);
        }
        Some(OwnerDispatchScope::Child(child)) => {
            PageScriptHost::write_child_document_stream(scope, host_ptr, child, handle, html);
        }
        Some(OwnerDispatchScope::LightweightPopup(popup)) => {
            PageScriptHost::write_lightweight_popup_document_stream(
                scope, host_ptr, popup, handle, &html,
            );
        }
        None => {
            custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
                if !unsafe { &*host_ptr }.detached_document_write_stream_is_open(handle) {
                    PageScriptHost::open_inert_document_stream(scope, host_ptr, handle);
                }
                unsafe { &mut *host_ptr }.write_detached_document(scope, host_ptr, handle, &html);
            });
        }
    }
}

fn trusted_document_write_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    document: v8::Local<'s, v8::Object>,
    handle: DomHandle,
    html: &str,
    sink: &'static str,
    api_name: &'static str,
) -> Option<String> {
    let owner = unsafe { &*host_ptr }.owner_dispatch_scope_for_node(handle);
    let context = document.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let host = unsafe { &*host_ptr };
    let requirements = owner
        .and_then(|owner| host.trusted_types_for_script_requirements_for_owner(owner))
        .unwrap_or_else(|| host.trusted_types_for_script_requirements(scope));
    let value = v8_string(scope, html)?;
    crate::context_bootstrap::trusted_html_string_or_throw(
        scope,
        value.into(),
        requirements,
        sink,
        api_name,
    )
}

fn document_write_input<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    api_prefix: &'static str,
) -> Result<DocumentWriteInput, webidl::WebIdlError> {
    let mut text = String::new();
    let mut is_trusted = true;
    for index in 0..args.length() {
        let value = args.get(index);
        if let Some(value) = crate::context_bootstrap::trusted_html_value_string(scope, value) {
            text.push_str(&value);
            continue;
        }
        is_trusted = false;
        let value = webidl::convert::<webidl::DomString>(
            scope,
            value,
            webidl::Context::argument(api_prefix, (index + 1) as usize),
        )?;
        text.push_str(&value.0);
    }
    Ok(DocumentWriteInput { text, is_trusted })
}

fn current_script_ignores_document_write_without_parser_insertion_point(
    runtime: &PageScriptHost,
) -> bool {
    let Some(current_script) = runtime.current_script_handle() else {
        return false;
    };
    let Some(node) = runtime.dom_host().node(current_script) else {
        return false;
    };
    let Some(element) = node.as_element() else {
        return false;
    };
    if !node.is_script_element() {
        return false;
    }

    let script_type = runtime
        .dom_host()
        .get_attribute(current_script, "type")
        .unwrap_or_default();
    if script_type.trim().eq_ignore_ascii_case("module") {
        return true;
    }

    let has_src = element
        .script_source_attribute()
        .is_some_and(|src| !src.is_empty());
    has_src
        && (element.script_async() || (element.is_html_script() && element.has_attribute("defer")))
}

pub(in crate::native_bridge) fn node_document_open_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let document = args.this();
    if document_stream_receiver(scope, document).is_none() {
        return;
    }
    let window_open = args.length() >= 3;
    let mut arguments = Vec::new();
    for index in 0..args.length().min(3) {
        match webidl::convert::<webidl::DomString>(
            scope,
            args.get(index),
            webidl::Context::argument("Document.open", (index + 1) as usize),
        ) {
            Ok(value) => arguments.push(value.0),
            Err(error) => {
                webidl::throw_error(scope, &error);
                return;
            }
        }
    }
    let Some((host_ptr, handle)) = document_stream_receiver(scope, document) else {
        return;
    };
    let host = unsafe { &*host_ptr };
    let owner = host.owner_dispatch_scope_for_node(handle);
    if window_open {
        let Some(window) = owner
            .and_then(|_| document_associated_window_for_object(scope, host_ptr, handle, document))
        else {
            throw_dom_exception(
                scope,
                "InvalidAccessError",
                15,
                "Document has no associated window.",
            );
            return;
        };
        if let Some(OwnerDispatchScope::Child(child)) = owner
            && arguments[1] == "_self"
        {
            unsafe { &mut *host_ptr }.navigate_child_from_document_open(
                scope,
                child,
                arguments[0].trim(),
            );
        }
        rv.set(window.into());
        return;
    }
    if !validate_document_stream(scope, host, handle, "Only HTML documents support open().")
        || owner.is_some_and(|owner| !host.check_document_stream_open_origin(scope, owner))
    {
        return;
    }
    match owner {
        Some(OwnerDispatchScope::Top) => {
            if !host.has_active_parser_write_insertion_point() {
                PageScriptHost::prepare_root_document_replacement(scope, host_ptr, handle);
            }
        }
        Some(OwnerDispatchScope::Child(child)) => {
            let _ = PageScriptHost::begin_child_document_stream_replacement(
                scope, host_ptr, child, handle,
            );
        }
        Some(OwnerDispatchScope::LightweightPopup(popup)) => {
            PageScriptHost::open_lightweight_popup_document_stream(scope, host_ptr, popup, handle);
        }
        None => {
            custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
                PageScriptHost::open_inert_document_stream(scope, host_ptr, handle);
            });
        }
    }
    rv.set(document.into());
}

impl PageScriptHost {
    fn open_inert_document_stream(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document: DomHandle,
    ) {
        let host = unsafe { &mut *host_ptr };
        host.clear_event_callbacks_for_document_replacement(scope, document, None);
        host.open_detached_document_write_stream(scope, host_ptr, document);
    }

    fn prepare_root_document_replacement(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document: DomHandle,
    ) -> bool {
        let owner = unsafe { &*host_ptr }.current_main_document_task_owner();
        Self::dispatch_document_open_descendant_frame_unload_lifecycle(scope, host_ptr, document);
        if unsafe { &*host_ptr }.current_main_document_task_owner() != owner {
            return false;
        }
        unsafe { &mut *host_ptr }.clear_event_callbacks_for_document_replacement(
            scope,
            document,
            Some(OwnerDispatchScope::Top),
        );
        custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
            let _ = unsafe { &mut *host_ptr }
                .remove_all_children_for_document_replacement(scope, host_ptr, document);
        });
        unsafe { &*host_ptr }.current_main_document_task_owner() == owner
            && Self::open_root_document(scope, host_ptr)
    }

    /// Replaces the active root document through the native document stream.
    /// Bypasses page-visible document methods without retaining a host borrow
    /// across descendant retirement callbacks.
    pub(crate) fn set_root_document_content(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        html: &str,
    ) {
        let document = unsafe { &*host_ptr }.document_handle();
        if Self::prepare_root_document_replacement(scope, host_ptr, document) {
            let owner = unsafe { &*host_ptr }.current_main_document_task_owner();
            let _ = unsafe { &mut *host_ptr }.write_html(scope, host_ptr, document, html);
            if unsafe { &*host_ptr }.current_main_document_task_owner() == owner {
                unsafe { &mut *host_ptr }.close_document(scope, host_ptr);
            }
        }
    }
}

pub(in crate::native_bridge) fn node_document_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let document = args.this();
    let Some((host_ptr, handle)) = document_stream_receiver(scope, document) else {
        return;
    };
    let host = unsafe { &*host_ptr };
    if !validate_document_stream(scope, host, handle, "Only HTML documents support close().") {
        return;
    }
    match host.owner_dispatch_scope_for_node(handle) {
        Some(OwnerDispatchScope::Top) => unsafe { &mut *host_ptr }.close_document(scope, host_ptr),
        Some(OwnerDispatchScope::Child(child)) => {
            PageScriptHost::close_child_document_stream(scope, host_ptr, child, handle);
        }
        Some(OwnerDispatchScope::LightweightPopup(popup)) => {
            unsafe { &mut *host_ptr }.close_lightweight_popup_document_stream(popup);
        }
        None => {
            custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
                unsafe { &mut *host_ptr }
                    .close_detached_document_write_stream(scope, host_ptr, handle);
            });
        }
    }
}

pub(in crate::native_bridge) fn detached_html_document_body_handle(
    runtime: &PageScriptHost,
    document_handle: DomHandle,
) -> Option<DomHandle> {
    let dom = runtime.dom_host().dom();
    dom.node(document_handle)?
        .as_document()?
        .body_handle(dom, document_handle)
}

pub(in crate::native_bridge) fn insert_detached_html_document_stream_html(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: DomHandle,
    parent: DomHandle,
    before: Option<DomHandle>,
    html: &str,
) -> bool {
    if html.is_empty() {
        return true;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    let before = before.filter(|&handle| {
        runtime.dom_host().node(handle).and_then(Node::parent_node) == Some(parent)
    });
    runtime.insert_adjacent_html(
        scope,
        runtime_ptr,
        parent,
        document_handle,
        parent,
        html,
        |runtime, scope, runtime_ptr, fragment| {
            runtime.insert_html_fragment_child_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                parent,
                fragment,
                before,
            )
        },
    )
}

fn normalized_editing_command<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> String {
    args.get(0)
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope).to_ascii_lowercase())
        .unwrap_or_default()
}

#[derive(Clone, Copy, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
enum EditingCommand {
    Copy,
    Delete,
    ForwardDelete,
    InsertHtml,
    InsertText,
    SelectAll,
}

fn editing_command_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'s, v8::Value>,
    non_html_message: &'static str,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let Ok((runtime_ptr, document_handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        rv.set(v8::Boolean::new(scope, false).into());
        return None;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !node_is_document(runtime, document_handle) {
        rv.set(v8::Boolean::new(scope, false).into());
        return None;
    }
    let supports_editing_commands = is_html_document(runtime, document_handle)
        || runtime
            .dom_host()
            .document_content_type_for_handle(document_handle)
            .is_some_and(|content_type| content_type.eq_ignore_ascii_case("application/xhtml+xml"));
    if !supports_editing_commands {
        throw_dom_exception(scope, "InvalidStateError", 11, non_html_message);
        return None;
    }
    Some((runtime_ptr, document_handle))
}

pub(in crate::native_bridge) fn node_document_exec_command_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let command = normalized_editing_command(scope, &args);
    let Some((runtime_ptr, document_handle)) = editing_command_document(
        scope,
        &args,
        &mut rv,
        "execCommand is only supported on HTML documents.",
    ) else {
        return;
    };
    let Ok(command) = command.parse::<EditingCommand>() else {
        rv.set(v8::Boolean::new(scope, false).into());
        return;
    };
    match command {
        EditingCommand::SelectAll => {
            let selected =
                exec_command_select_all(scope, runtime_ptr, args.this(), document_handle);
            rv.set(v8::Boolean::new(scope, selected).into());
            return;
        }
        EditingCommand::Copy => {
            let active = current_protocol_user_gesture_activation(scope);
            rv.set(v8::Boolean::new(scope, active).into());
            return;
        }
        EditingCommand::InsertText => {
            let Some(value) = editing_command_value(scope, &args) else {
                return;
            };
            let inserted = exec_command_insert_text(scope, runtime_ptr, &value);
            rv.set(v8::Boolean::new(scope, inserted).into());
            return;
        }
        EditingCommand::InsertHtml => {
            let Some(value) = editing_command_value(scope, &args) else {
                return;
            };
            let inserted = exec_command_insert_html(scope, runtime_ptr, &value);
            rv.set(v8::Boolean::new(scope, inserted).into());
            return;
        }
        EditingCommand::Delete | EditingCommand::ForwardDelete => {}
    }
    let command_name: &'static str = command.into();
    let removed = exec_command_delete_selection(scope, runtime_ptr, args.this(), command_name);
    rv.set(v8::Boolean::new(scope, removed).into());
}

fn exec_command_insert_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    replacement: &str,
) -> bool {
    let Some(active) = unsafe { &*runtime_ptr }.active_element_handle() else {
        return false;
    };
    if is_text_control(unsafe { &*runtime_ptr }, active) {
        return replace_text_control_selection(
            scope,
            runtime_ptr,
            active,
            replacement,
            TextEditInputType::InsertText,
        );
    }
    let Some(editing_host) = contenteditable_editing_host(unsafe { &*runtime_ptr }, active) else {
        return false;
    };
    replace_contenteditable_selection(
        scope,
        runtime_ptr,
        editing_host,
        replacement,
        TextEditInputType::InsertText,
    )
}

pub(in crate::native_bridge) fn node_document_query_command_supported_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let command = normalized_editing_command(scope, &args);
    let Some((_runtime_ptr, _document_handle)) = editing_command_document(
        scope,
        &args,
        &mut rv,
        "queryCommandSupported is only supported on HTML documents.",
    ) else {
        return;
    };
    rv.set(v8::Boolean::new(scope, command.parse::<EditingCommand>().is_ok()).into());
}

pub(in crate::native_bridge) fn node_document_query_command_enabled_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let command = normalized_editing_command(scope, &args);
    let Some((runtime_ptr, document_handle)) = editing_command_document(
        scope,
        &args,
        &mut rv,
        "queryCommandEnabled is only supported on HTML documents.",
    ) else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let enabled = match command.parse::<EditingCommand>() {
        Ok(EditingCommand::Delete | EditingCommand::ForwardDelete | EditingCommand::InsertText) => {
            runtime.document_design_mode_enabled(document_handle)
                || runtime.active_element_handle().is_some_and(|active| {
                    is_text_control(runtime, active)
                        || contenteditable_editing_host(runtime, active).is_some()
                })
        }
        Ok(EditingCommand::InsertHtml) => exec_command_insert_html_target(runtime).is_some(),
        Ok(EditingCommand::SelectAll) => {
            exec_command_select_all_target(runtime, document_handle).is_some()
        }
        Ok(EditingCommand::Copy) => current_protocol_user_gesture_activation(scope),
        Err(_) => false,
    };
    rv.set(v8::Boolean::new(scope, enabled).into());
}

fn query_command_constant_boolean<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'s, v8::Value>,
    non_html_message: &'static str,
) {
    let _command = normalized_editing_command(scope, args);
    if editing_command_document(scope, args, rv, non_html_message).is_some() {
        rv.set(v8::Boolean::new(scope, false).into());
    }
}

pub(in crate::native_bridge) fn node_document_query_command_indeterm_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    query_command_constant_boolean(
        scope,
        &args,
        &mut rv,
        "queryCommandIndeterm is only supported on HTML documents.",
    );
}

pub(in crate::native_bridge) fn node_document_query_command_state_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    query_command_constant_boolean(
        scope,
        &args,
        &mut rv,
        "queryCommandState is only supported on HTML documents.",
    );
}

pub(in crate::native_bridge) fn node_document_query_command_value_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let _command = normalized_editing_command(scope, &args);
    if editing_command_document(
        scope,
        &args,
        &mut rv,
        "queryCommandValue is only supported on HTML documents.",
    )
    .is_some()
    {
        rv.set(v8str(scope, "").into());
    }
}

fn exec_command_select_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: v8::Local<'s, v8::Object>,
    document_handle: DomHandle,
) -> bool {
    let Some(selection) = call_object_method(scope, document, "getSelection", &[])
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(target_handle) =
        exec_command_select_all_target(unsafe { &*runtime_ptr }, document_handle)
    else {
        return false;
    };
    let Some(target) = node_wrapper_from_handle(scope, target_handle) else {
        return false;
    };
    let _ = call_object_method(scope, selection, "selectAllChildren", &[target.into()]);
    true
}

fn exec_command_select_all_target(
    runtime: &PageScriptHost,
    document_handle: DomHandle,
) -> Option<DomHandle> {
    let active_modal_dialog = runtime
        .dom_host()
        .active_modal_dialog_for_document(document_handle);
    if let Some(active) = runtime.active_element_handle()
        && let Some(editing_host) = contenteditable_editing_host(runtime, active)
        && active_modal_dialog
            .is_none_or(|dialog| dom_descendant_or_self(runtime, dialog, editing_host))
    {
        return Some(editing_host);
    }
    if let Some(dialog) = active_modal_dialog {
        return Some(dialog);
    }

    let dom = runtime.dom_host().dom();
    let document = dom.node(document_handle)?.as_document()?;
    document
        .body_handle(dom, document_handle)
        .or_else(|| document.document_element_handle(dom, document_handle))
        .or(Some(document_handle))
}

fn current_protocol_user_gesture_activation(scope: &mut v8::PinScope<'_, '_>) -> bool {
    crate::util::context_host_ptr_from_global_bridge(scope)
        .is_some_and(|host_ptr| unsafe { (&*host_ptr).protocol_user_gesture_activation() })
}

fn editing_command_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<String> {
    if args.length() < 3 {
        return Some(String::new());
    }
    args.get(2)
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
}

fn exec_command_insert_html(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    value: &str,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let Some(target) = exec_command_insert_html_target(runtime) else {
        return false;
    };
    let insertion_text = super::insert_html::text_control_text_from_html(runtime, target, value);
    replace_text_control_selection_for_insert_html(scope, runtime_ptr, target, &insertion_text)
}

fn exec_command_insert_html_target(runtime: &PageScriptHost) -> Option<DomHandle> {
    let handle = runtime.active_element_handle()?;
    let element = runtime.dom_host().node(handle)?.as_element()?;
    let accepts_plain_text = element.is_html_textarea()
        || (element.is_html_input() && element.input_type().supports_text_length_validation());
    if !accepts_plain_text
        || element.has_attribute("readonly")
        || form_control_is_effectively_disabled(runtime, handle)
    {
        return None;
    }
    Some(handle)
}

fn exec_command_delete_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: v8::Local<'s, v8::Object>,
    command: &str,
) -> bool {
    if let Some(active) = unsafe { &*runtime_ptr }.active_element_handle()
        && let Some(handled) = exec_command_delete_text_control(scope, runtime_ptr, active, command)
    {
        return handled;
    }
    let Some(selection) = call_object_method(scope, document, "getSelection", &[])
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    if !selection
        .get(scope, v8str(scope, "isCollapsed").into())
        .is_some_and(|value| value.boolean_value(scope))
    {
        if !exec_command_delete_non_collapsed_selection(scope, runtime_ptr, document, selection) {
            let _ = call_object_method(scope, selection, "deleteFromDocument", &[]);
        }
        return true;
    }
    let Some(anchor_node_value) = selection.get(scope, v8str(scope, "anchorNode").into()) else {
        return false;
    };
    if anchor_node_value.is_null_or_undefined() {
        return false;
    }
    let anchor_offset = selection
        .get(scope, v8str(scope, "anchorOffset").into())
        .and_then(|value| value.uint32_value(scope))
        .unwrap_or(0) as usize;
    let Some(parent) = node_or_existing_detached_arg_handle(scope, runtime_ptr, anchor_node_value)
    else {
        return false;
    };
    let children = unsafe { &*runtime_ptr }
        .dom_host()
        .child_handles(parent)
        .collect::<Vec<_>>();
    let child = children.get(anchor_offset).copied().or_else(|| {
        anchor_offset
            .checked_sub(1)
            .and_then(|index| children.get(index).copied())
    });
    let Some(child) = child else {
        return false;
    };
    remove_child_in_reaction_scope(scope, runtime_ptr, parent, child)
}

fn exec_command_delete_text_control(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    command: &str,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    if !is_text_control(runtime, handle) {
        return None;
    }
    let value = text_control_value(runtime, handle);
    let value_units = utf16_units(&value);
    let value_len = value_units.len() as u32;
    let (start, end) = runtime
        .dom_host()
        .node(handle)
        .and_then(|node| node.as_element())
        .map(|element| {
            let start = element.selection_start().min(value_len);
            let end = element.selection_end().min(value_len);
            if start <= end {
                (start, end)
            } else {
                (end, start)
            }
        })
        .unwrap_or((value_len, value_len));
    // Selection APIs expose code units, but native editing first resolves both
    // endpoints to caret positions that cannot split a surrogate pair.
    let start = utf16_scalar_boundary_at_or_after(&value_units, start as usize) as u32;
    let end = utf16_scalar_boundary_at_or_after(&value_units, end as usize) as u32;
    let (from, to) = if start != end {
        (start, end)
    } else if command == "forwarddelete" {
        (
            start,
            utf16_next_scalar_boundary(&value_units, start as usize) as u32,
        )
    } else {
        (
            utf16_previous_scalar_boundary(&value_units, start as usize) as u32,
            start,
        )
    };
    if from == to {
        return Some(true);
    }
    let caret = from;

    let next_value = utf16_replace_units_range_lossy(
        &value_units,
        from as usize,
        to.saturating_sub(from) as usize,
        &[],
    );
    let runtime = unsafe { &mut *runtime_ptr };
    let changed = runtime.set_input_value_from_user_edit(handle, &next_value);
    if changed {
        runtime.mark_text_control_change_pending(handle, &value);
    }
    let selection_changed =
        runtime.set_selection_range_with_direction(handle, caret, caret, "none");
    if changed || selection_changed {
        dispatch_text_control_event(scope, runtime_ptr, handle, "input");
    }
    if selection_changed {
        queue_text_control_selection_change_event(scope, runtime_ptr, handle);
    }
    Some(changed || selection_changed)
}

fn exec_command_delete_non_collapsed_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: v8::Local<'s, v8::Object>,
    selection: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(anchor_node) = selection.get(scope, v8str(scope, "anchorNode").into()) else {
        return false;
    };
    if anchor_node.is_null_or_undefined() {
        return false;
    }
    let Some(focus_node) = selection.get(scope, v8str(scope, "focusNode").into()) else {
        return false;
    };
    if focus_node.is_null_or_undefined() {
        return false;
    }
    let Some(anchor_handle) = node_or_existing_detached_arg_handle(scope, runtime_ptr, anchor_node)
    else {
        return false;
    };
    let Some(focus_handle) = node_or_existing_detached_arg_handle(scope, runtime_ptr, focus_node)
    else {
        return false;
    };

    let runtime = unsafe { &*runtime_ptr };
    if inert_ancestor_or_self(runtime, anchor_handle).is_some() {
        return true;
    }
    let Some(protected_inert_root) = inert_ancestor_or_self(runtime, focus_handle) else {
        return false;
    };

    let Some(range) = call_object_method(
        scope,
        selection,
        "getRangeAt",
        &[v8::Integer::new(scope, 0).into()],
    )
    .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok()) else {
        return false;
    };
    let Some(start_node) = range.get(scope, v8str(scope, "startContainer").into()) else {
        return false;
    };
    let Some(end_node) = range.get(scope, v8str(scope, "endContainer").into()) else {
        return false;
    };
    let Some(start_handle) = node_or_existing_detached_arg_handle(scope, runtime_ptr, start_node)
    else {
        return false;
    };
    let Some(end_handle) = node_or_existing_detached_arg_handle(scope, runtime_ptr, end_node)
    else {
        return false;
    };
    let start_offset = range
        .get(scope, v8str(scope, "startOffset").into())
        .and_then(|value| value.uint32_value(scope))
        .unwrap_or(0);
    let end_offset = range
        .get(scope, v8str(scope, "endOffset").into())
        .and_then(|value| value.uint32_value(scope))
        .unwrap_or(0);

    if dom_descendant_or_self(runtime, protected_inert_root, start_handle) {
        let Some((container_handle, offset)) =
            boundary_after_protected_inert_root(runtime, protected_inert_root)
        else {
            return true;
        };
        let Some(container) = node_wrapper_from_handle(scope, container_handle) else {
            return true;
        };
        return exec_command_delete_range_part(
            scope, document, container, offset, end_node, end_offset,
        );
    }

    if dom_descendant_or_self(runtime, protected_inert_root, end_handle) {
        let Some((container_handle, offset)) =
            boundary_before_protected_inert_root(runtime, protected_inert_root)
        else {
            return true;
        };
        let Some(container) = node_wrapper_from_handle(scope, container_handle) else {
            return true;
        };
        return exec_command_delete_range_part(
            scope,
            document,
            start_node,
            start_offset,
            container,
            offset,
        );
    }

    false
}

fn exec_command_delete_range_part<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    start_node: impl Into<v8::Local<'s, v8::Value>>,
    start_offset: u32,
    end_node: impl Into<v8::Local<'s, v8::Value>>,
    end_offset: u32,
) -> bool {
    let Some(range) = call_object_method(scope, document, "createRange", &[])
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return true;
    };
    let _ = call_object_method(
        scope,
        range,
        "setStart",
        &[
            start_node.into(),
            v8::Integer::new_from_unsigned(scope, start_offset).into(),
        ],
    );
    let _ = call_object_method(
        scope,
        range,
        "setEnd",
        &[
            end_node.into(),
            v8::Integer::new_from_unsigned(scope, end_offset).into(),
        ],
    );
    let _ = call_object_method(scope, range, "deleteContents", &[]);
    true
}

fn inert_ancestor_or_self(runtime: &PageScriptHost, handle: DomHandle) -> Option<DomHandle> {
    let mut current = Some(handle);
    while let Some(handle) = current {
        if runtime
            .dom_host()
            .node(handle)
            .and_then(|node| node.as_element())
            .is_some_and(|element| element.attribute("inert").is_some())
        {
            return Some(handle);
        }
        current = runtime.dom_host().parent_node(handle);
    }
    None
}

fn dom_descendant_or_self(
    runtime: &PageScriptHost,
    ancestor: DomHandle,
    handle: DomHandle,
) -> bool {
    let mut current = Some(handle);
    while let Some(handle) = current {
        if handle == ancestor {
            return true;
        }
        current = runtime.dom_host().parent_node(handle);
    }
    false
}

fn boundary_before_protected_inert_root(
    runtime: &PageScriptHost,
    protected_inert_root: DomHandle,
) -> Option<(DomHandle, u32)> {
    let parent = runtime.dom_host().parent_node(protected_inert_root)?;
    let index = runtime
        .dom_host()
        .child_index(parent, protected_inert_root)?;
    let offset = u32::try_from(index).ok()?;
    Some((parent, offset))
}

fn boundary_after_protected_inert_root(
    runtime: &PageScriptHost,
    protected_inert_root: DomHandle,
) -> Option<(DomHandle, u32)> {
    let parent = runtime.dom_host().parent_node(protected_inert_root)?;
    let index = runtime
        .dom_host()
        .child_index(parent, protected_inert_root)?;
    let offset = u32::try_from(index + 1).ok()?;
    Some((parent, offset))
}
