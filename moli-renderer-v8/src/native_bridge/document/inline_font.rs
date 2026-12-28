use super::insert_text::rich_editing_host_for_selection;
use crate::context_bootstrap::{
    EditingFont, EditingFontState, editable_selection_font_state, toggle_editable_selection_font,
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    PageScriptHost,
    element::{TextEditInputType, construct_input_event, dispatch_public_event},
    node_owner_document_relevant_context,
};

pub(super) fn inline_font_command_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    font: EditingFont,
) -> Option<EditingFontState> {
    let host = rich_editing_host_for_selection(runtime, document)?;
    editable_selection_font_state(runtime, document, host, font)
}

pub(super) fn exec_command_inline_font(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    font: EditingFont,
) -> bool {
    let Some(host) = rich_editing_host_for_selection(unsafe { &*runtime_ptr }, document) else {
        return false;
    };
    let Some(context) = node_owner_document_relevant_context(scope, runtime_ptr, host) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(changed) = toggle_editable_selection_font(scope, runtime_ptr, document, host, font)
    else {
        return false;
    };
    let input_type = match font {
        EditingFont::Bold => TextEditInputType::FormatBold,
        EditingFont::Italic => TextEditInputType::FormatItalic,
    };
    if changed && let Some(event) = construct_input_event(scope, "input", input_type, None) {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
