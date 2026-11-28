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
    let (changed, input_type, data) = match command {
        InlineStyleCommand::Toggle(style) => {
            let input_type = match style {
                EditingInlineStyle::Bold => TextEditInputType::FormatBold,
                EditingInlineStyle::Italic => TextEditInputType::FormatItalic,
                EditingInlineStyle::Underline => TextEditInputType::FormatUnderline,
                EditingInlineStyle::StrikeThrough => TextEditInputType::FormatStrikeThrough,
                EditingInlineStyle::Subscript => TextEditInputType::FormatSubscript,
                EditingInlineStyle::Superscript => TextEditInputType::FormatSuperscript,
            };
            (
                toggle_editable_selection_inline_style(scope, runtime_ptr, document, host, style),
                input_type,
                None,
            )
        }
        InlineStyleCommand::SetValue(property, value) => {
            let input_type = match property {
                EditingInlineProperty::FontFamily => TextEditInputType::FormatFontName,
                EditingInlineProperty::FontSize => TextEditInputType::None,
                EditingInlineProperty::Color => TextEditInputType::FormatFontColor,
                EditingInlineProperty::BackgroundColor => TextEditInputType::FormatBackColor,
            };
            let Some((changed, data)) = set_editable_selection_inline_value(
                scope,
                runtime_ptr,
                document,
                host,
                property,
                value,
            ) else {
                return false;
            };
            let data = input_type.data(&data).is_some().then_some(data);
            (Some(changed), input_type, data)
        }
    };
    let Some(changed) = changed else {
        return false;
    };
    if changed
        && let Some(event) = construct_input_event(scope, "input", input_type, data.as_deref())
    {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
