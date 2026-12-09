use super::super::node::{
    node_is_document, node_runtime_and_handle_from_args_or_detached,
    node_runtime_and_handle_from_object_or_detached,
};
use super::alignment::{alignment_command_state, exec_command_align};
use super::delete::exec_command_delete;
use super::format_block::{
    exec_command_format_block, format_block_command_host, format_block_command_state,
};
use super::indentation::exec_command_indent;
use super::inline_style::{
    InlineStyleCommand, exec_command_inline_style, inline_style_command_state,
    inline_value_command_state,
};
use super::insert_break::{exec_command_insert_break, exec_command_insert_horizontal_rule};
use super::insert_html::{exec_command_insert_html, insert_html_command_target};
use super::insert_image::exec_command_insert_image;
use super::insert_list::{exec_command_insert_list, list_command_state};
use super::insert_text::{
    editing_insertion_target, exec_command_insert_text, rich_editing_host_for_selection,
};
use super::link::{create_link_command_target, exec_command_link};
use super::remove_format::exec_command_remove_format;
use super::{PageScriptHost, document_has_browsing_context, is_html_document, throw_dom_exception};
use crate::native_bridge::element::{
    TextEditInputType, contenteditable_editing_host, document_copy_command_supported,
    run_document_copy_command,
};
use crate::{
    context_bootstrap::{
        EditingAlignment, EditingInlineProperty, EditingInlineStyle, EditingListKind,
    },
    custom_elements,
    document_runtime::{DomHandle, EventTargetHandle},
    dom::native::{DocumentReadyState, DomStringValue, Node, ParagraphSeparator},
    util::{
        call_object_method, node_wrapper_from_handle, v8_string, v8_value_to_dom_string_u16, v8str,
    },
    webidl,
};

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
    mut rv: v8::ReturnValue<'_, v8::Value>,
    append_newline: bool,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    if !node_is_document(unsafe { &*runtime_ptr }, handle) {
        rv.set_undefined();
        return;
    }
    let api_prefix = if append_newline {
        "Document.writeln"
    } else {
        "Document.write"
    };
    let input = match document_write_input(scope, &args, api_prefix) {
        Ok(input) => input,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let sink = if append_newline {
        "Document writeln"
    } else {
        "Document write"
    };
    let api_name = if append_newline { "writeln" } else { "write" };
    let mut html = input.text;
    if !input.is_trusted {
        let Some(value) = v8_string(scope, &html) else {
            return;
        };
        let context = crate::native_bridge::node_relevant_context(scope, args.this())
            .unwrap_or_else(|| scope.get_current_context());
        let runtime = unsafe { &*runtime_ptr };
        // Lightweight popup wrappers share a V8 realm with their opener, but
        // their Window owns an independent policy container.
        let global = runtime
            .lightweight_popup_id_for_document_handle(handle)
            .and_then(|popup_id| runtime.lightweight_popup_window(scope, popup_id))
            .unwrap_or_else(|| context.global(scope));
        let requirements = unsafe { &*runtime_ptr }
            .trusted_types_for_script_requirements_for_global(scope, global);
        let Some(compliant) = crate::context_bootstrap::trusted_type_string_or_throw(
            scope,
            value.into(),
            crate::context_bootstrap::TrustedTypeKind::Html,
            requirements,
            sink,
            api_name,
            Some(global),
        ) else {
            return;
        };
        html = compliant;
    }
    if append_newline {
        html.push('\n');
    }
    if !is_html_document(unsafe { &*runtime_ptr }, handle) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "Only HTML documents support write().",
        );
        return;
    }
    if unsafe { &*runtime_ptr }.has_throw_on_dynamic_markup_insertion_counter(handle) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The object is in an invalid state.",
        );
        return;
    }
    if unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(Node::as_document)
        .is_some_and(|document| document.active_parser_was_aborted())
    {
        rv.set_undefined();
        return;
    }
    if unsafe { &*runtime_ptr }
        .lightweight_popup_id_for_document_handle(handle)
        .is_some()
    {
        unsafe { &mut *runtime_ptr }.write_lightweight_popup_document_stream(
            scope,
            runtime_ptr,
            handle,
            args.this(),
            &html,
        );
        rv.set_undefined();
        return;
    }
    if let Some(child_handle) =
        unsafe { &*runtime_ptr }.child_browsing_context_host_for_document_handle(handle)
    {
        unsafe { &mut *runtime_ptr }.write_child_document_stream(
            scope,
            runtime_ptr,
            child_handle,
            handle,
            args.this(),
            html,
        );
        rv.set_undefined();
        return;
    }
    if !document_has_browsing_context(unsafe { &*runtime_ptr }, handle) {
        let stream_was_open = unsafe { &*runtime_ptr }.has_windowless_document_parser(handle);
        if !stream_was_open
            && (unsafe { &*runtime_ptr }.has_document_unload_counter(handle)
                || unsafe { &*runtime_ptr }.has_ignore_destructive_writes_counter(handle))
        {
            rv.set_undefined();
            return;
        }
        if !stream_was_open {
            if !unsafe { &*runtime_ptr }.check_document_open_origin(scope, args.this()) {
                return;
            }
            unsafe { &mut *runtime_ptr }.prepare_windowless_document_replacement(
                scope,
                runtime_ptr,
                handle,
            );
        }
        let _ = unsafe { &mut *runtime_ptr }.write_windowless_document(
            scope,
            runtime_ptr,
            handle,
            &html,
        );
        rv.set_undefined();
        return;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    let implicit_replacement_session = !runtime.has_active_parser_write_insertion_point()
        && !runtime.document_write_stream_is_open();
    if implicit_replacement_session
        && (runtime.has_document_unload_counter(handle)
            || runtime.has_ignore_destructive_writes_counter(handle)
            || current_script_ignores_document_write_without_parser_insertion_point(runtime))
    {
        rv.set_undefined();
        return;
    }
    if implicit_replacement_session {
        if !runtime.check_document_open_origin(scope, args.this()) {
            return;
        }
        let entry_document = PageScriptHost::document_open_entry_document(scope);
        PageScriptHost::prepare_root_document_replacement(
            scope,
            runtime_ptr,
            handle,
            entry_document,
        );
    }
    let _ = unsafe { &mut *runtime_ptr }.write_html(scope, runtime_ptr, handle, &html);
    rv.set_undefined();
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
    if args.length() >= 3 {
        redirect_document_open_to_window_open(scope, &args, &mut rv);
        return;
    }
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    if node_is_document(unsafe { &*runtime_ptr }, handle) {
        if !is_html_document(unsafe { &*runtime_ptr }, handle) {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "Only HTML documents support open().",
            );
            return;
        }
        if unsafe { &*runtime_ptr }.has_throw_on_dynamic_markup_insertion_counter(handle) {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "The object is in an invalid state.",
            );
            return;
        }
        if !unsafe { &*runtime_ptr }.check_document_open_origin(scope, args.this()) {
            return;
        }
        if unsafe { &*runtime_ptr }.has_document_unload_counter(handle) {
            rv.set(args.this().into());
            return;
        }
        if unsafe { &*runtime_ptr }
            .dom_host()
            .node(handle)
            .and_then(Node::as_document)
            .is_some_and(|document| document.active_parser_was_aborted())
        {
            rv.set(args.this().into());
            return;
        }
        if unsafe { &*runtime_ptr }
            .lightweight_popup_id_for_document_handle(handle)
            .is_some()
        {
            unsafe { &mut *runtime_ptr }.open_lightweight_popup_document_stream(
                scope,
                runtime_ptr,
                handle,
            );
            rv.set(args.this().into());
            return;
        }
        if let Some(child_handle) =
            unsafe { &*runtime_ptr }.child_browsing_context_host_for_document_handle(handle)
        {
            let entry_document = PageScriptHost::document_open_entry_document(scope);
            let _ = PageScriptHost::begin_child_document_stream_replacement(
                scope,
                runtime_ptr,
                child_handle,
                handle,
                entry_document,
            );
            rv.set(args.this().into());
            return;
        }
        if !document_has_browsing_context(unsafe { &*runtime_ptr }, handle) {
            unsafe { &mut *runtime_ptr }.prepare_windowless_document_replacement(
                scope,
                runtime_ptr,
                handle,
            );
            rv.set(args.this().into());
            return;
        }
        let runtime = unsafe { &mut *runtime_ptr };
        if !runtime.has_active_parser_write_insertion_point() {
            let entry_document = PageScriptHost::document_open_entry_document(scope);
            PageScriptHost::prepare_root_document_replacement(
                scope,
                runtime_ptr,
                handle,
                entry_document,
            );
        }
    }
    rv.set(args.this().into());
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn check_document_open_origin<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        document: v8::Local<'s, v8::Object>,
    ) -> bool {
        if self.document_has_same_origin_as_entry(scope, document) {
            return true;
        }
        throw_dom_exception(
            scope,
            "SecurityError",
            18,
            "The document is not same-origin with the entry document.",
        );
        false
    }

    pub(in crate::native_bridge) fn document_open_entry_document<'s>(
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        // Borrowed methods execute in their callee realm. HTML instead uses
        // the Window that entered this script or microtask.
        let context = v8::Local::new(scope, scope.get_entered_or_microtask_context());
        let host_ptr = crate::util::context_host_ptr_from_context_slot(context)?;
        let window = context.global(scope);
        if let Some(document) = crate::util::get_private_value(
            scope,
            window,
            crate::context_bootstrap::WINDOW_DOCUMENT_SLOT,
        )
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        {
            return Some(document);
        }
        let document = context
            .get_slot::<crate::native_bridge::WindowEnvironmentSettings>()
            .map(|settings| settings.document_handle())
            .unwrap_or_else(|| unsafe { &*host_ptr }.document_handle());
        // A node handle is local to its host. Retain the actual Document across
        // removal callbacks, including when entry and receiver are separate Pages.
        // Materialize a lazy Document in its own realm without invoking an
        // author-replaced global document getter.
        let scope = &mut v8::ContextScope::new(scope, context);
        unsafe { &mut *host_ptr }
            .native_bridge_mut()
            .wrap_handle(scope, host_ptr, document)
    }

    pub(in crate::native_bridge) fn document_open_replacement_url<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        document: DomHandle,
        entry_document: v8::Local<'s, v8::Object>,
    ) -> Option<url::Url> {
        let (entry_host, entry_handle) =
            node_runtime_and_handle_from_object_or_detached(scope, entry_document).ok()?;
        let mut url = unsafe { &*entry_host }.document_url_for_handle(entry_handle);
        if !std::ptr::eq(entry_host, self) || document != entry_handle {
            url.set_fragment(None);
        }
        Some(url)
    }

    fn prepare_windowless_document_replacement(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document: DomHandle,
    ) {
        self.clear_event_callbacks_for_document_replacement(document, false);
        custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
            let runtime = unsafe { &mut *host_ptr };
            runtime.remove_all_children_for_document_replacement(scope, host_ptr, document);
            let _ = runtime.start_windowless_document_parser(document);
        });
    }

    fn prepare_root_document_replacement<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        entry_document: Option<v8::Local<'s, v8::Object>>,
    ) {
        let owner = unsafe { &*host_ptr }.current_main_document_task_owner();
        Self::dispatch_document_open_descendant_frame_unload_lifecycle(
            scope,
            host_ptr,
            document_handle,
        );
        if unsafe { &*host_ptr }.current_main_document_task_owner() != owner {
            return;
        }
        unsafe { &mut *host_ptr }
            .clear_event_callbacks_for_document_replacement(document_handle, true);
        custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
            let _ = unsafe { &mut *host_ptr }.remove_all_children_for_document_replacement(
                scope,
                host_ptr,
                document_handle,
            );
        });
        if unsafe { &*host_ptr }.current_main_document_task_owner() != owner {
            return;
        }
        let javascript_navigation =
            unsafe { &*host_ptr }.root_document_open_is_javascript_navigation();
        let replacement_url = entry_document
            .filter(|_| !javascript_navigation)
            .and_then(|entry| {
                unsafe { &*host_ptr }.document_open_replacement_url(scope, document_handle, entry)
            });
        let url_changed = replacement_url
            .as_ref()
            .is_some_and(|url| url != unsafe { &mut *host_ptr }.document_url());
        if let Some(url) = replacement_url.as_ref() {
            unsafe { &mut *host_ptr }.set_document_url(url.clone());
        }
        Self::open_root_document(scope, host_ptr, javascript_navigation);
        if let Some(url) = replacement_url
            && let Some(window) =
                super::document_associated_window_for_handle(scope, host_ptr, document_handle)
        {
            // Entry-change listeners can synchronously change the URL again.
            // Publish this change first so their later handoffs remain last.
            if url_changed {
                unsafe { &mut *host_ptr }.record_same_document_navigation(&url, "historyApi");
            }
            crate::context_bootstrap::update_history_for_document_open(scope, window, &url);
        }
    }

    /// Replaces the active root document through the native document stream.
    /// Bypasses page-visible document methods without retaining a host borrow
    /// across descendant retirement callbacks.
    pub(crate) fn set_root_document_content(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        html: &str,
    ) {
        let document_handle = unsafe { &*host_ptr }.document_handle();
        Self::prepare_root_document_replacement(scope, host_ptr, document_handle, None);
        let _ = unsafe { &mut *host_ptr }.write_html(scope, host_ptr, document_handle, html);
        unsafe { &mut *host_ptr }.close_document(scope, host_ptr);
    }
}

fn redirect_document_open_to_window_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    let document = args.this();
    if let Ok((runtime_ptr, document_handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, document)
        && let Some(child_handle) = unsafe { &*runtime_ptr }
            .child_browsing_context_host_for_document_handle(document_handle)
    {
        unsafe { &mut *runtime_ptr }.redirect_child_document_open_to_window_open(
            scope,
            child_handle,
            document,
            args,
            rv,
        );
        return;
    }
    let Some(default_view_value) = document.get(scope, v8str(scope, "defaultView").into()) else {
        return;
    };
    if default_view_value.is_null_or_undefined() {
        throw_dom_exception(
            scope,
            "InvalidAccessError",
            15,
            "Document has no associated window.",
        );
        return;
    }
    let Ok(default_view) = v8::Local::<v8::Object>::try_from(default_view_value) else {
        throw_dom_exception(
            scope,
            "InvalidAccessError",
            15,
            "Document has no associated window.",
        );
        return;
    };
    rv.set(default_view.into());
}

pub(in crate::native_bridge) fn node_document_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        rv.set_undefined();
        return;
    };
    if node_is_document(unsafe { &*runtime_ptr }, handle) {
        if !is_html_document(unsafe { &*runtime_ptr }, handle) {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "Only HTML documents support close().",
            );
            return;
        }
        if unsafe { &*runtime_ptr }.has_throw_on_dynamic_markup_insertion_counter(handle) {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "The object is in an invalid state.",
            );
            return;
        }
        if unsafe { &*runtime_ptr }
            .lightweight_popup_id_for_document_handle(handle)
            .is_some()
        {
            unsafe { &mut *runtime_ptr }.close_lightweight_popup_document_stream(scope, handle);
            rv.set_undefined();
            return;
        }
        if let Some(child_handle) =
            unsafe { &*runtime_ptr }.child_browsing_context_host_for_document_handle(handle)
        {
            unsafe { &mut *runtime_ptr }.close_child_document_stream(
                scope,
                runtime_ptr,
                child_handle,
                handle,
            );
            rv.set_undefined();
            return;
        }
        if !document_has_browsing_context(unsafe { &*runtime_ptr }, handle) {
            close_windowless_document(scope, runtime_ptr, handle, args.this());
            rv.set_undefined();
            return;
        }
        unsafe { &mut *runtime_ptr }.close_document(scope, runtime_ptr);
    }
    rv.set_undefined();
}

fn close_windowless_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    document: v8::Local<'s, v8::Object>,
) {
    // Borrowing close() from another realm does not change the realm of the
    // Document's lifecycle events.
    let context = crate::native_bridge::node_relevant_context(scope, document)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(token) =
        unsafe { &mut *runtime_ptr }.finish_windowless_document_parser(scope, runtime_ptr, handle)
    else {
        return;
    };
    for (ready_state, event_type) in [
        (Some(DocumentReadyState::Interactive), "readystatechange"),
        (None, "DOMContentLoaded"),
        (Some(DocumentReadyState::Complete), "readystatechange"),
    ] {
        // A lifecycle listener can open a replacement stream on the same
        // Document. The old parser must not complete that replacement.
        if !unsafe { &*runtime_ptr }.windowless_document_parser_is_current(handle, &token) {
            return;
        }
        if let Some(state) = ready_state {
            unsafe { &mut *runtime_ptr }
                .dom_host_mut()
                .set_document_ready_state_for_handle(handle, state);
        }
        if let Ok(event) = crate::host::create_host_event(
            scope,
            event_type,
            document.into(),
            document.into(),
            event_type == "DOMContentLoaded",
            false,
        ) {
            let _ = unsafe { &mut *runtime_ptr }.dispatch_public_event_best_effort(
                scope,
                runtime_ptr,
                EventTargetHandle::Node(handle),
                event,
                "windowless document lifecycle event",
            );
        }
    }
    unsafe { &mut *runtime_ptr }.release_finished_windowless_document_parser(handle, &token);
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Document editing command")]
struct EditingCommandNameArgs {
    #[webidl(required)]
    command: String,
}

fn normalized_editing_command<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<String> {
    let parsed = webidl::parse_args::<EditingCommandNameArgs>(scope, args)?;
    Some(parsed.command.to_ascii_lowercase())
}

#[derive(Clone, Copy, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
enum EditingCommand {
    BackColor,
    Bold,
    Copy,
    CreateLink,
    DefaultParagraphSeparator,
    Delete,
    ForwardDelete,
    FontName,
    FontSize,
    ForeColor,
    FormatBlock,
    HiliteColor,
    Indent,
    InsertHorizontalRule,
    InsertHtml,
    InsertImage,
    InsertLineBreak,
    InsertOrderedList,
    InsertParagraph,
    InsertText,
    InsertUnorderedList,
    Italic,
    JustifyCenter,
    JustifyFull,
    JustifyLeft,
    JustifyRight,
    Outdent,
    Redo,
    RemoveFormat,
    SelectAll,
    StrikeThrough,
    StyleWithCss,
    Subscript,
    Superscript,
    Underline,
    Undo,
    Unlink,
    UseCss,
}

impl EditingCommand {
    fn inline_property(self) -> Option<EditingInlineProperty> {
        match self {
            Self::FontName => Some(EditingInlineProperty::FontFamily),
            Self::FontSize => Some(EditingInlineProperty::FontSize),
            Self::ForeColor => Some(EditingInlineProperty::Color),
            Self::BackColor | Self::HiliteColor => Some(EditingInlineProperty::BackgroundColor),
            _ => None,
        }
    }

    fn inline_style(self) -> Option<EditingInlineStyle> {
        match self {
            Self::Bold => Some(EditingInlineStyle::Bold),
            Self::Italic => Some(EditingInlineStyle::Italic),
            Self::StrikeThrough => Some(EditingInlineStyle::StrikeThrough),
            Self::Subscript => Some(EditingInlineStyle::Subscript),
            Self::Superscript => Some(EditingInlineStyle::Superscript),
            Self::Underline => Some(EditingInlineStyle::Underline),
            _ => None,
        }
    }

    fn alignment(self) -> Option<EditingAlignment> {
        match self {
            Self::JustifyCenter => Some(EditingAlignment::Center),
            Self::JustifyFull => Some(EditingAlignment::Justify),
            Self::JustifyLeft => Some(EditingAlignment::Left),
            Self::JustifyRight => Some(EditingAlignment::Right),
            _ => None,
        }
    }

    fn list_kind(self) -> Option<EditingListKind> {
        match self {
            Self::InsertOrderedList => Some(EditingListKind::Ordered),
            Self::InsertUnorderedList => Some(EditingListKind::Unordered),
            _ => None,
        }
    }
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
    let Some(command) = normalized_editing_command(scope, &args) else {
        return;
    };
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
    if !unsafe { &mut *runtime_ptr }.begin_document_editing_command(document_handle) {
        rv.set(v8::Boolean::new(scope, false).into());
        return;
    }
    execute_document_editing_command(scope, runtime_ptr, document_handle, &args, command, &mut rv);
    unsafe { &mut *runtime_ptr }.end_document_editing_command(document_handle);
}

fn execute_document_editing_command<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: DomHandle,
    args: &v8::FunctionCallbackArguments<'s>,
    command: EditingCommand,
    rv: &mut v8::ReturnValue<'s, v8::Value>,
) {
    use super::editing_history::{Direction, apply, record};

    match command {
        EditingCommand::SelectAll => {
            let selected =
                exec_command_select_all(scope, runtime_ptr, args.this(), document_handle);
            rv.set(v8::Boolean::new(scope, selected).into());
        }
        EditingCommand::Copy => {
            let copied = run_document_copy_command(scope, runtime_ptr, document_handle, false);
            rv.set(v8::Boolean::new(scope, copied).into());
        }
        EditingCommand::Undo | EditingCommand::Redo => {
            let direction = if matches!(command, EditingCommand::Undo) {
                Direction::Undo
            } else {
                Direction::Redo
            };
            let applied = apply(scope, runtime_ptr, document_handle, direction);
            rv.set_bool(applied);
        }
        EditingCommand::CreateLink => {
            let Some(value) = editing_command_value(scope, args) else {
                return;
            };
            let applied = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_link(scope, runtime_ptr, document_handle, Some(&value))
            });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::Unlink => {
            let applied = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_link(scope, runtime_ptr, document_handle, None)
            });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::InsertText => {
            let Some(value) = editing_command_value(scope, args) else {
                return;
            };
            let inserted = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_insert_text(scope, runtime_ptr, document_handle, &value)
            });
            rv.set(v8::Boolean::new(scope, inserted).into());
        }
        EditingCommand::InsertHtml => {
            let Some(value) = editing_command_insert_html_value(scope, runtime_ptr, args) else {
                return;
            };
            let inserted = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_insert_html(scope, runtime_ptr, document_handle, &value)
            });
            rv.set(v8::Boolean::new(scope, inserted).into());
        }
        EditingCommand::InsertImage => {
            let value = args.get(2);
            let inserted = if value.is_undefined() {
                false
            } else {
                let Some(value) = v8_value_to_dom_string_u16(scope, value, false) else {
                    return;
                };
                let value = DomStringValue::from_utf16(value.as_slice());
                record(scope, runtime_ptr, document_handle, |scope| {
                    exec_command_insert_image(scope, runtime_ptr, document_handle, &value)
                })
            };
            rv.set(v8::Boolean::new(scope, inserted).into());
        }
        EditingCommand::InsertHorizontalRule => {
            let inserted = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_insert_horizontal_rule(scope, runtime_ptr, document_handle)
            });
            rv.set(v8::Boolean::new(scope, inserted).into());
        }
        EditingCommand::FormatBlock => {
            let Some(value) = editing_command_value(scope, args) else {
                return;
            };
            let applied = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_format_block(scope, runtime_ptr, document_handle, &value)
            });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::RemoveFormat => {
            let applied = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_remove_format(scope, runtime_ptr, document_handle)
            });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::Bold
        | EditingCommand::Italic
        | EditingCommand::StrikeThrough
        | EditingCommand::Subscript
        | EditingCommand::Superscript
        | EditingCommand::Underline => {
            let style = command.inline_style().expect("inline style command");
            let applied = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_inline_style(
                    scope,
                    runtime_ptr,
                    document_handle,
                    InlineStyleCommand::Toggle(style),
                )
            });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::FontName
        | EditingCommand::FontSize
        | EditingCommand::ForeColor
        | EditingCommand::BackColor
        | EditingCommand::HiliteColor => {
            let property = command.inline_property().expect("inline value command");
            let Some(value) = editing_command_value(scope, args) else {
                return;
            };
            let applied = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_inline_style(
                    scope,
                    runtime_ptr,
                    document_handle,
                    InlineStyleCommand::SetValue(property, &value),
                )
            });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::Indent | EditingCommand::Outdent => {
            let applied = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_indent(
                    scope,
                    runtime_ptr,
                    document_handle,
                    matches!(command, EditingCommand::Outdent),
                )
            });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::JustifyCenter
        | EditingCommand::JustifyFull
        | EditingCommand::JustifyLeft
        | EditingCommand::JustifyRight => {
            let alignment = command.alignment().expect("alignment command");
            let applied = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_align(scope, runtime_ptr, document_handle, alignment)
            });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::InsertOrderedList | EditingCommand::InsertUnorderedList => {
            let kind = if matches!(command, EditingCommand::InsertOrderedList) {
                EditingListKind::Ordered
            } else {
                EditingListKind::Unordered
            };
            let inserted = record(scope, runtime_ptr, document_handle, |scope| {
                exec_command_insert_list(scope, runtime_ptr, document_handle, kind)
            });
            rv.set(v8::Boolean::new(scope, inserted).into());
        }
        EditingCommand::InsertLineBreak | EditingCommand::InsertParagraph => {
            let input_type = if matches!(command, EditingCommand::InsertParagraph) {
                TextEditInputType::InsertParagraph
            } else {
                TextEditInputType::InsertLineBreak
            };
            let inserted =
                exec_command_insert_break(scope, runtime_ptr, document_handle, input_type);
            rv.set(v8::Boolean::new(scope, inserted).into());
        }
        EditingCommand::DefaultParagraphSeparator => {
            let Some(value) = editing_command_value(scope, args) else {
                return;
            };
            let separator = if value.eq_ignore_ascii_case("p") {
                ParagraphSeparator::P
            } else if value.eq_ignore_ascii_case("div") {
                ParagraphSeparator::Div
            } else {
                rv.set(v8::Boolean::new(scope, false).into());
                return;
            };
            let runtime = unsafe { &mut *runtime_ptr };
            let applied = runtime.document_is_fully_active(document_handle)
                && runtime
                    .dom_host_mut()
                    .node_mut(document_handle)
                    .and_then(|node| node.data_mut().as_document_mut())
                    .is_some_and(|document| {
                        document.set_paragraph_separator(separator);
                        true
                    });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::StyleWithCss | EditingCommand::UseCss => {
            let Some(value) = editing_command_value(scope, args) else {
                return;
            };
            let value_is_false = value.eq_ignore_ascii_case("false");
            let enabled = if matches!(command, EditingCommand::UseCss) {
                value_is_false
            } else {
                !value_is_false
            };
            let runtime = unsafe { &mut *runtime_ptr };
            let applied = runtime.document_is_fully_active(document_handle)
                && runtime
                    .dom_host_mut()
                    .node_mut(document_handle)
                    .and_then(|node| node.data_mut().as_document_mut())
                    .is_some_and(|document| {
                        document.set_css_styling_enabled(enabled);
                        true
                    });
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::Delete | EditingCommand::ForwardDelete => {
            let removed = exec_command_delete(
                scope,
                runtime_ptr,
                document_handle,
                matches!(command, EditingCommand::ForwardDelete),
            );
            rv.set(v8::Boolean::new(scope, removed).into());
        }
    }
}

pub(in crate::native_bridge) fn node_document_query_command_supported_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(command) = normalized_editing_command(scope, &args) else {
        return;
    };
    let Some((runtime_ptr, document_handle)) = editing_command_document(
        scope,
        &args,
        &mut rv,
        "queryCommandSupported is only supported on HTML documents.",
    ) else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let supported = match command.parse::<EditingCommand>() {
        Ok(EditingCommand::Copy) => document_copy_command_supported(runtime, document_handle),
        Ok(
            EditingCommand::StyleWithCss
            | EditingCommand::UseCss
            | EditingCommand::DefaultParagraphSeparator,
        ) => runtime.document_is_fully_active(document_handle),
        Ok(_) => true,
        Err(_) => false,
    };
    rv.set(v8::Boolean::new(scope, supported).into());
}

pub(in crate::native_bridge) fn node_document_query_command_enabled_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(command) = normalized_editing_command(scope, &args) else {
        return;
    };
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
        Ok(EditingCommand::Undo) => super::editing_history::can_apply(
            scope,
            runtime_ptr,
            document_handle,
            super::editing_history::Direction::Undo,
        ),
        Ok(EditingCommand::Redo) => super::editing_history::can_apply(
            scope,
            runtime_ptr,
            document_handle,
            super::editing_history::Direction::Redo,
        ),
        Ok(
            EditingCommand::InsertLineBreak
            | EditingCommand::InsertParagraph
            | EditingCommand::InsertText,
        ) => editing_insertion_target(runtime, document_handle).is_some(),
        Ok(EditingCommand::Delete | EditingCommand::ForwardDelete) => {
            editing_insertion_target(runtime, document_handle).is_some()
                || (runtime.document_is_fully_active(document_handle)
                    && runtime.document_design_mode_enabled(document_handle))
        }
        Ok(EditingCommand::InsertHtml) => {
            insert_html_command_target(runtime, document_handle).is_some()
        }
        Ok(EditingCommand::CreateLink) => {
            create_link_command_target(runtime, document_handle).is_some()
        }
        Ok(EditingCommand::FormatBlock) => {
            format_block_command_host(runtime, document_handle).is_some()
        }
        Ok(
            EditingCommand::BackColor
            | EditingCommand::Bold
            | EditingCommand::FontName
            | EditingCommand::FontSize
            | EditingCommand::ForeColor
            | EditingCommand::HiliteColor
            | EditingCommand::Italic
            | EditingCommand::Indent
            | EditingCommand::InsertHorizontalRule
            | EditingCommand::InsertImage
            | EditingCommand::InsertOrderedList
            | EditingCommand::InsertUnorderedList
            | EditingCommand::JustifyCenter
            | EditingCommand::JustifyFull
            | EditingCommand::JustifyLeft
            | EditingCommand::JustifyRight
            | EditingCommand::Outdent
            | EditingCommand::RemoveFormat
            | EditingCommand::StrikeThrough
            | EditingCommand::Subscript
            | EditingCommand::Superscript
            | EditingCommand::Underline
            | EditingCommand::Unlink,
        ) => rich_editing_host_for_selection(runtime, document_handle).is_some(),
        Ok(EditingCommand::SelectAll) => {
            exec_command_select_all_target(runtime, document_handle).is_some()
        }
        Ok(EditingCommand::Copy) => {
            run_document_copy_command(scope, runtime_ptr, document_handle, true)
        }
        Ok(
            EditingCommand::StyleWithCss
            | EditingCommand::UseCss
            | EditingCommand::DefaultParagraphSeparator,
        ) => runtime.document_is_fully_active(document_handle),
        Err(_) => false,
    };
    rv.set(v8::Boolean::new(scope, enabled).into());
}

pub(in crate::native_bridge) fn node_document_query_command_indeterm_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(command) = normalized_editing_command(scope, &args) else {
        return;
    };
    let Some((runtime_ptr, document_handle)) = editing_command_document(
        scope,
        &args,
        &mut rv,
        "queryCommandIndeterm is only supported on HTML documents.",
    ) else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let indeterminate = match command.parse::<EditingCommand>() {
        Ok(EditingCommand::FormatBlock) => format_block_command_state(runtime, document_handle)
            .is_some_and(|state| state.indeterminate),
        Ok(command) if let Some(property) = command.inline_property() => {
            inline_value_command_state(runtime, document_handle, property)
                .is_some_and(|state| state.indeterminate)
        }
        Ok(command) if let Some(style) = command.inline_style() => {
            inline_style_command_state(runtime, document_handle, style)
                .is_some_and(|state| state.indeterminate)
        }
        Ok(command) if let Some(alignment) = command.alignment() => {
            alignment_command_state(runtime, document_handle)
                .is_some_and(|state| state.is_indeterminate(alignment))
        }
        Ok(command) => command.list_kind().is_some_and(|kind| {
            list_command_state(runtime, document_handle)
                .is_some_and(|state| state.is_indeterminate(kind))
        }),
        Err(_) => false,
    };
    rv.set(v8::Boolean::new(scope, indeterminate).into());
}

pub(in crate::native_bridge) fn node_document_query_command_state_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(command) = normalized_editing_command(scope, &args) else {
        return;
    };
    let Some((runtime_ptr, document_handle)) = editing_command_document(
        scope,
        &args,
        &mut rv,
        "queryCommandState is only supported on HTML documents.",
    ) else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let state = match command.parse::<EditingCommand>() {
        Ok(EditingCommand::StyleWithCss) => {
            runtime.document_is_fully_active(document_handle)
                && runtime
                    .dom_host()
                    .node(document_handle)
                    .and_then(Node::as_document)
                    .is_some_and(|document| document.css_styling_enabled())
        }
        Ok(command) if let Some(style) = command.inline_style() => {
            inline_style_command_state(runtime, document_handle, style)
                .is_some_and(|state| state.active)
        }
        Ok(command) if let Some(alignment) = command.alignment() => {
            alignment_command_state(runtime, document_handle)
                .is_some_and(|state| state.is_active(alignment))
        }
        Ok(command) => command.list_kind().is_some_and(|kind| {
            list_command_state(runtime, document_handle).is_some_and(|state| state.is_active(kind))
        }),
        Err(_) => false,
    };
    rv.set(v8::Boolean::new(scope, state).into());
}

pub(in crate::native_bridge) fn node_document_query_command_value_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(command) = normalized_editing_command(scope, &args) else {
        return;
    };
    let Some((runtime_ptr, document)) = editing_command_document(
        scope,
        &args,
        &mut rv,
        "queryCommandValue is only supported on HTML documents.",
    ) else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let value = match command.parse::<EditingCommand>() {
        Ok(command) if let Some(property) = command.inline_property() => {
            let value = inline_value_command_state(runtime, document, property)
                .map_or_else(String::new, |state| state.value);
            if let Some(value) = v8_string(scope, &value) {
                rv.set(value.into());
            }
            return;
        }
        Ok(EditingCommand::DefaultParagraphSeparator)
            if runtime.document_is_fully_active(document) =>
        {
            runtime
                .dom_host()
                .node(document)
                .and_then(Node::as_document)
                .map_or("", |document| document.paragraph_separator().tag_name())
        }
        Ok(EditingCommand::FormatBlock) => {
            format_block_command_state(runtime, document).map_or("", |state| state.value)
        }
        Ok(command) if command.alignment().is_some() => {
            alignment_command_state(runtime, document).map_or("", |state| state.value().css_value())
        }
        _ => "",
    };
    rv.set(v8str(scope, value).into());
}

pub(crate) fn exec_command_select_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: v8::Local<'s, v8::Object>,
    document_handle: DomHandle,
) -> bool {
    use crate::native_bridge::element::{
        construct_simple_event_for_target, dispatch_public_event,
        text_control_set_selection_range_internal,
    };
    let Some(target_handle) =
        exec_command_select_all_target(unsafe { &*runtime_ptr }, document_handle)
    else {
        return false;
    };
    let Some(context) = crate::native_bridge::node_owner_document_relevant_context(
        scope,
        runtime_ptr,
        target_handle,
    ) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let window = context.global(scope);
    let runtime = unsafe { &*runtime_ptr };
    let is_control = is_text_control(runtime, target_handle);
    let starts_selection = if is_control {
        runtime
            .dom_host()
            .node(target_handle)
            .and_then(|node| node.as_element())
            .is_some_and(|element| {
                element.selection_start() == element.selection_end()
                    && !text_control_value(runtime, target_handle).is_empty()
            })
    } else {
        runtime
            .dom_host()
            .child_handles(target_handle)
            .next()
            .is_some()
            && crate::context_bootstrap::window_selection_is_collapsed(scope, window)
    };
    if starts_selection {
        let Some(event) = construct_simple_event_for_target(
            scope,
            runtime_ptr,
            target_handle,
            "selectstart",
            true,
            true,
            false,
        ) else {
            return false;
        };
        // Canceling the default action still counts as handling the command.
        if !dispatch_public_event(scope, runtime_ptr, target_handle, event).allows_default() {
            return true;
        }
        // Listeners can change focus, detach an editor, or replace its contents.
        let runtime = unsafe { &*runtime_ptr };
        if exec_command_select_all_target(runtime, document_handle) != Some(target_handle)
            || is_text_control(runtime, target_handle) != is_control
        {
            return true;
        }
    }
    if is_control {
        // Clamp the endpoint against the current UTF-16 length after listeners run.
        text_control_set_selection_range_internal(scope, runtime_ptr, target_handle, 0, u32::MAX);
        return true;
    }
    select_node_contents_in_current_window(scope, runtime_ptr, document, target_handle)
}

/// Set the range in the target's realm. Only user-facing commands dispatch
/// `selectstart` and revalidate the target before reaching this step.
pub(crate) fn select_node_contents_in_current_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: v8::Local<'s, v8::Object>,
    target_handle: DomHandle,
) -> bool {
    let Some(target) = node_wrapper_from_handle(scope, target_handle) else {
        return false;
    };
    let window = scope.get_current_context().global(scope);
    let Some(selection) = crate::context_bootstrap::selection_value_for_window(scope, window)
    else {
        return false;
    };
    let count = unsafe { &*runtime_ptr }
        .dom_host()
        .child_handles(target_handle)
        .count() as u32;
    crate::context_bootstrap::select_all_children(scope, selection, document, target, count)
}

fn exec_command_select_all_target(
    runtime: &PageScriptHost,
    document_handle: DomHandle,
) -> Option<DomHandle> {
    if !runtime.document_is_fully_active(document_handle) {
        return None;
    }
    let active_modal_dialog = runtime
        .dom_host()
        .active_modal_dialog_for_document(document_handle);
    if let Some(active) = runtime.active_element_handle()
        && runtime.dom_host().owner_document_handle(active) == Some(document_handle)
        && let Some(editing_host) = if is_text_control(runtime, active) {
            Some(active)
        } else {
            contenteditable_editing_host(runtime, active)
        }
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

fn editing_command_insert_html_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<String> {
    if args.length() < 3 || args.get(2).is_undefined() {
        return Some(String::new());
    }
    let requirements = unsafe { &*runtime_ptr }.trusted_types_for_script_requirements(scope);
    crate::context_bootstrap::trusted_html_string_or_throw(
        scope,
        args.get(2),
        requirements,
        "Document execCommand",
        "execCommand",
    )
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
