use super::super::node::{node_is_document, node_runtime_and_handle_from_object_or_detached};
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
use super::{
    PageScriptHost, document_receiver_runtime_and_handle, is_html_document, throw_dom_exception,
};
use crate::dom::native::Node;
use crate::native_bridge::OwnerDispatchScope;
use crate::native_bridge::element::{
    TextEditInputType, contenteditable_editing_host, is_text_control, text_control_value,
};
use crate::{
    context_bootstrap::{
        EditingAlignment, EditingInlineProperty, EditingInlineStyle, EditingListKind,
    },
    custom_elements,
    document_runtime::DomHandle,
    dom::native::{DomStringValue, ParagraphSeparator},
    util::{node_wrapper_from_handle, v8_string, v8_value_to_dom_string_u16, v8str},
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
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        return;
    };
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
        let requirements = unsafe { &*runtime_ptr }.trusted_types_for_script_requirements(scope);
        let Some(compliant) = crate::context_bootstrap::trusted_html_string_or_throw(
            scope,
            value.into(),
            requirements,
            sink,
            api_name,
        ) else {
            return;
        };
        html = compliant;
    }
    if append_newline {
        html.push('\n');
    }
    apply_document_stream_operation(
        scope,
        runtime_ptr,
        handle,
        DocumentStreamOperation::Write(html),
    );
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
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        return;
    };
    if args.length() >= 3 {
        redirect_document_open_to_window_open(scope, &args, &mut rv, runtime_ptr, handle);
        return;
    }
    apply_document_stream_operation(scope, runtime_ptr, handle, DocumentStreamOperation::Open);
    rv.set(args.this().into());
}

pub(in crate::native_bridge) fn node_document_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        return;
    };
    apply_document_stream_operation(scope, runtime_ptr, handle, DocumentStreamOperation::Close);
    rv.set_undefined();
}

enum DocumentStreamOperation {
    Open,
    Write(String),
    Close,
}

fn apply_document_stream_operation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    operation: DocumentStreamOperation,
) {
    use DocumentStreamOperation::{Close, Open, Write};

    let runtime = unsafe { &*runtime_ptr };
    if !is_html_document(runtime, document) {
        let message = match operation {
            Open => "Only HTML documents support open().",
            Write(_) => "Only HTML documents support write().",
            Close => "Only HTML documents support close().",
        };
        throw_dom_exception(scope, "InvalidStateError", 11, message);
        return;
    }
    if runtime.has_throw_on_dynamic_markup_insertion_counter(document) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The object is in an invalid state.",
        );
        return;
    }

    // A method can be borrowed from another realm. Resolve the receiver's
    // current owner after argument conversion, which can itself run script.
    match runtime.owner_dispatch_scope_for_node(document) {
        Some(OwnerDispatchScope::Child(frame)) => match operation {
            Open => {
                let _ = PageScriptHost::begin_child_document_stream_replacement(
                    scope,
                    runtime_ptr,
                    frame,
                    document,
                );
            }
            Write(html) => PageScriptHost::update_child_document_stream(
                scope,
                runtime_ptr,
                frame,
                document,
                Some(html),
            ),
            Close => PageScriptHost::update_child_document_stream(
                scope,
                runtime_ptr,
                frame,
                document,
                None,
            ),
        },
        Some(OwnerDispatchScope::Top) => match operation {
            Open => {
                if !runtime.has_active_parser_write_insertion_point() {
                    PageScriptHost::prepare_root_document_replacement(scope, runtime_ptr);
                }
            }
            Write(html) => {
                if !runtime.has_active_parser_write_insertion_point()
                    && !runtime.document_write_stream_is_open()
                {
                    if current_script_ignores_document_write_without_parser_insertion_point(runtime)
                    {
                        return;
                    }
                    PageScriptHost::prepare_root_document_replacement(scope, runtime_ptr);
                }
                let _ =
                    unsafe { &mut *runtime_ptr }.write_html(scope, runtime_ptr, document, &html);
            }
            Close => unsafe { &mut *runtime_ptr }.close_document(scope, runtime_ptr),
        },
        Some(OwnerDispatchScope::LightweightPopup(_)) | None => {
            custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
                let runtime = unsafe { &mut *runtime_ptr };
                match operation {
                    Open => {
                        runtime.open_detached_document_write_stream(scope, runtime_ptr, document)
                    }
                    Write(html) => {
                        runtime.write_detached_document(scope, runtime_ptr, document, &html)
                    }
                    Close => {
                        runtime.close_detached_document_write_stream(scope, runtime_ptr, document)
                    }
                }
            });
        }
    }
}

impl PageScriptHost {
    fn prepare_root_document_replacement(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) {
        let document_handle = unsafe { &*host_ptr }.document_handle();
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
        if unsafe { &*host_ptr }.current_main_document_task_owner() == owner {
            Self::open_root_document(scope, host_ptr);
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
        Self::prepare_root_document_replacement(scope, host_ptr);
        let _ = unsafe { &mut *host_ptr }.write_html(scope, host_ptr, document_handle, html);
        unsafe { &mut *host_ptr }.close_document(scope, host_ptr);
    }
}

fn redirect_document_open_to_window_open(
    scope: &mut v8::PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments<'_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    let document = args.this();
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
    if let Some(frame) =
        unsafe { &*runtime_ptr }.child_browsing_context_host_for_document_handle(handle)
    {
        let Some(url) = args.get(0).to_string(scope) else {
            return;
        };
        let Some(name) = args.get(1).to_string(scope) else {
            return;
        };
        let runtime = unsafe { &mut *runtime_ptr };
        if name.to_rust_string_lossy(scope) == "_self"
            && runtime.child_browsing_context_document_handle(frame) == Some(handle)
        {
            runtime.navigate_child_document_from_open(
                scope,
                frame,
                &url.to_rust_string_lossy(scope),
            );
        }
    }
    rv.set(default_view.into());
}

fn detached_html_document_body_handle(
    runtime: &PageScriptHost,
    document_handle: DomHandle,
) -> Option<DomHandle> {
    let dom = runtime.dom_host().dom();
    dom.node(document_handle)?
        .as_document()?
        .body_handle(dom, document_handle)
}

pub(in crate::native_bridge) fn set_detached_html_document_body_html(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: DomHandle,
    html: &str,
) -> bool {
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        let Some(body) = detached_html_document_body_handle(runtime, document_handle) else {
            return false;
        };
        runtime.set_inner_html(scope, runtime_ptr, body, html)
    })
}

pub(in crate::native_bridge) fn append_detached_html_document_body_html(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: DomHandle,
    html: &str,
) -> bool {
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        let Some(body) = detached_html_document_body_handle(runtime, document_handle) else {
            return false;
        };
        let scripting_enabled_for_node = |node| runtime.node_document_scripting_enabled(node);
        let mut next = runtime
            .dom_host()
            .get_html(body, &scripting_enabled_for_node, false, &[])
            .unwrap_or_default();
        next.push_str(html);
        runtime.set_inner_html(scope, runtime_ptr, body, &next)
    })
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
    RemoveFormat,
    SelectAll,
    StrikeThrough,
    StyleWithCss,
    Underline,
    Unlink,
    UseCss,
}

impl EditingCommand {
    fn inline_property(self) -> Option<EditingInlineProperty> {
        match self {
            Self::FontName => Some(EditingInlineProperty::FontFamily),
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
    match command {
        EditingCommand::SelectAll => {
            let selected =
                exec_command_select_all(scope, runtime_ptr, args.this(), document_handle);
            rv.set(v8::Boolean::new(scope, selected).into());
        }
        EditingCommand::Copy => {
            let active =
                unsafe { &*runtime_ptr }.document_has_transient_user_activation(document_handle);
            rv.set(v8::Boolean::new(scope, active).into());
        }
        EditingCommand::CreateLink => {
            let Some(value) = editing_command_value(scope, &args) else {
                return;
            };
            let applied = exec_command_link(scope, runtime_ptr, document_handle, Some(&value));
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::Unlink => {
            let applied = exec_command_link(scope, runtime_ptr, document_handle, None);
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::InsertText => {
            let Some(value) = editing_command_value(scope, &args) else {
                return;
            };
            let inserted = exec_command_insert_text(scope, runtime_ptr, document_handle, &value);
            rv.set(v8::Boolean::new(scope, inserted).into());
        }
        EditingCommand::InsertHtml => {
            let Some(value) = editing_command_value(scope, &args) else {
                return;
            };
            let inserted = exec_command_insert_html(scope, runtime_ptr, document_handle, &value);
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
                exec_command_insert_image(scope, runtime_ptr, document_handle, &value)
            };
            rv.set(v8::Boolean::new(scope, inserted).into());
        }
        EditingCommand::InsertHorizontalRule => {
            let inserted = exec_command_insert_horizontal_rule(scope, runtime_ptr, document_handle);
            rv.set(v8::Boolean::new(scope, inserted).into());
        }
        EditingCommand::FormatBlock => {
            let Some(value) = editing_command_value(scope, &args) else {
                return;
            };
            let applied = exec_command_format_block(scope, runtime_ptr, document_handle, &value);
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::RemoveFormat => {
            let applied = exec_command_remove_format(scope, runtime_ptr, document_handle);
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::Bold
        | EditingCommand::Italic
        | EditingCommand::StrikeThrough
        | EditingCommand::Underline => {
            let style = command.inline_style().expect("inline style command");
            let applied = exec_command_inline_style(
                scope,
                runtime_ptr,
                document_handle,
                InlineStyleCommand::Toggle(style),
            );
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::FontName
        | EditingCommand::ForeColor
        | EditingCommand::BackColor
        | EditingCommand::HiliteColor => {
            let property = command.inline_property().expect("inline value command");
            let Some(value) = editing_command_value(scope, &args) else {
                return;
            };
            let applied = exec_command_inline_style(
                scope,
                runtime_ptr,
                document_handle,
                InlineStyleCommand::SetValue(property, &value),
            );
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::Indent | EditingCommand::Outdent => {
            let applied = exec_command_indent(
                scope,
                runtime_ptr,
                document_handle,
                matches!(command, EditingCommand::Outdent),
            );
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::JustifyCenter
        | EditingCommand::JustifyFull
        | EditingCommand::JustifyLeft
        | EditingCommand::JustifyRight => {
            let alignment = command.alignment().expect("alignment command");
            let applied = exec_command_align(scope, runtime_ptr, document_handle, alignment);
            rv.set(v8::Boolean::new(scope, applied).into());
        }
        EditingCommand::InsertOrderedList | EditingCommand::InsertUnorderedList => {
            let kind = if matches!(command, EditingCommand::InsertOrderedList) {
                EditingListKind::Ordered
            } else {
                EditingListKind::Unordered
            };
            let inserted = exec_command_insert_list(scope, runtime_ptr, document_handle, kind);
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
            let Some(value) = editing_command_value(scope, &args) else {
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
            let Some(value) = editing_command_value(scope, &args) else {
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
            | EditingCommand::Underline
            | EditingCommand::Unlink,
        ) => rich_editing_host_for_selection(runtime, document_handle).is_some(),
        Ok(EditingCommand::SelectAll) => {
            exec_command_select_all_target(runtime, document_handle).is_some()
        }
        Ok(EditingCommand::Copy) => runtime.document_has_transient_user_activation(document_handle),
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
    if let Some(active) = super::active_command_element(runtime, document_handle)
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
