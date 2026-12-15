use super::insert_text::rich_editing_host_for_selection;
use crate::context_bootstrap::{
    EditingInlineProperty, EditingInlineStyle, EditingInlineStyleState, EditingInlineValueState,
    editable_selection_inline_style_state, editable_selection_inline_value_state,
    set_editable_selection_inline_value, toggle_editable_selection_inline_style,
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    PageScriptHost,
    element::{TextEditInputType, construct_input_event, dispatch_public_event},
    node_owner_document_relevant_context,
};

pub(super) fn inline_style_command_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    style: EditingInlineStyle,
) -> Option<EditingInlineStyleState> {
    let host = rich_editing_host_for_selection(runtime, document)?;
    editable_selection_inline_style_state(runtime, document, host, style)
}

pub(super) fn inline_value_command_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    property: EditingInlineProperty,
) -> Option<EditingInlineValueState> {
    if !runtime.document_is_fully_active(document)
        || runtime.document_selected_text_control(document).is_some()
    {
        return None;
    }
    editable_selection_inline_value_state(
        runtime,
        document,
        rich_editing_host_for_selection(runtime, document),
        property,
    )
}

pub(super) enum InlineStyleCommand<'a> {
    Toggle(EditingInlineStyle),
    SetValue(EditingInlineProperty, &'a str),
}

fn inline_style_input_type(style: EditingInlineStyle) -> TextEditInputType {
    match style {
        EditingInlineStyle::Bold => TextEditInputType::FormatBold,
        EditingInlineStyle::Italic => TextEditInputType::FormatItalic,
        EditingInlineStyle::Underline => TextEditInputType::FormatUnderline,
        EditingInlineStyle::StrikeThrough => TextEditInputType::FormatStrikeThrough,
        EditingInlineStyle::Subscript => TextEditInputType::FormatSubscript,
        EditingInlineStyle::Superscript => TextEditInputType::FormatSuperscript,
    }
}

#[cfg(feature = "devtools")]
pub(crate) fn perform_inline_style_shortcut(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    key: &str,
    modifiers: u8,
) -> Option<bool> {
    let accelerator = if cfg!(target_os = "macos") { 4 } else { 2 };
    if modifiers != accelerator {
        return None;
    }
    let style = match key {
        "b" => EditingInlineStyle::Bold,
        "i" => EditingInlineStyle::Italic,
        "u" => EditingInlineStyle::Underline,
        _ => return None,
    };
    let focused_editor = |runtime: &PageScriptHost| {
        let target = runtime.keyboard_focus_target()?;
        let document = runtime.dom_host().owner_document_handle(target)?;
        let host = super::editing_host_for_input(runtime, target)?;
        (rich_editing_host_for_selection(runtime, document) == Some(host))
            .then_some((document, host))
    };
    let (document, host) = focused_editor(unsafe { &*runtime_ptr })?;
    let context = node_owner_document_relevant_context(scope, runtime_ptr, host)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    if !crate::native_bridge::element::dispatch_beforeinput(
        scope,
        runtime_ptr,
        host,
        inline_style_input_type(style),
        None,
    ) || focused_editor(unsafe { &*runtime_ptr }) != Some((document, host))
    {
        return Some(false);
    }
    Some(super::editing_history::record_in_host(
        scope,
        runtime_ptr,
        document,
        host,
        |scope| {
            exec_command_inline_style(
                scope,
                runtime_ptr,
                document,
                InlineStyleCommand::Toggle(style),
            )
        },
    ))
}

pub(super) fn exec_command_inline_style(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    command: InlineStyleCommand<'_>,
) -> bool {
    let Some(host) = rich_editing_host_for_selection(unsafe { &*runtime_ptr }, document) else {
        return false;
    };
    let Some(context) = node_owner_document_relevant_context(scope, runtime_ptr, host) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let (accepted, input_type, data) = match command {
        InlineStyleCommand::Toggle(style) => {
            match toggle_editable_selection_inline_style(scope, runtime_ptr, document, host, style)
            {
                None => return false,
                Some(false) => return true,
                Some(true) => (true, inline_style_input_type(style), None),
            }
        }
        InlineStyleCommand::SetValue(property, value) => {
            let input_type = match property {
                EditingInlineProperty::FontFamily => TextEditInputType::FormatFontName,
                EditingInlineProperty::FontSize => TextEditInputType::None,
                EditingInlineProperty::Color => TextEditInputType::FormatFontColor,
                EditingInlineProperty::BackgroundColor => TextEditInputType::FormatBackColor,
            };
            let Some(result) = set_editable_selection_inline_value(
                scope,
                runtime_ptr,
                document,
                host,
                property,
                value,
            ) else {
                return false;
            };
            let Some(data) = result.input else {
                return result.accepted;
            };
            (result.accepted, input_type, Some(data))
        }
    };
    let data = data.as_deref().and_then(|value| input_type.data(value));
    if let Some(event) = construct_input_event(scope, "input", input_type, data) {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    accepted
}
