use super::insert_text::rich_editing_host_for_selection;
use crate::context_bootstrap::{
    EditingFontFamilyState, EditingInlineStyle, EditingInlineStyleState,
    editable_selection_font_family_state, editable_selection_inline_style_state,
    set_editable_selection_font_family, toggle_editable_selection_inline_style,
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

pub(super) fn font_family_command_state(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<EditingFontFamilyState> {
    if !runtime.document_is_fully_active(document)
        || super::active_command_element(runtime, document)
            .is_some_and(|node| crate::native_bridge::element::is_text_control(runtime, node))
    {
        return None;
    }
    editable_selection_font_family_state(
        runtime,
        document,
        rich_editing_host_for_selection(runtime, document),
    )
}

pub(super) enum InlineStyleCommand<'a> {
    Toggle(EditingInlineStyle),
    SetFamily(&'a str),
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
            };
            (
                toggle_editable_selection_inline_style(scope, runtime_ptr, document, host, style),
                input_type,
                None,
            )
        }
        InlineStyleCommand::SetFamily(value) => (
            set_editable_selection_font_family(scope, runtime_ptr, document, host, value),
            TextEditInputType::FormatFontName,
            Some(value),
        ),
    };
    let Some(changed) = changed else {
        return false;
    };
    if changed && let Some(event) = construct_input_event(scope, "input", input_type, data) {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
