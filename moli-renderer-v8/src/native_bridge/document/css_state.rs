mod accessors;
mod font_faces;
mod projection;
mod shared;
pub(crate) use shared::FONTS_SLOT as DOCUMENT_FONTS_SLOT;
mod style_sheets;
#[cfg(test)]
pub(crate) use font_faces::take_owner_font_face_projection_count_for_test;

pub(super) use accessors::detached_document_fonts_getter;
pub(in crate::native_bridge) use accessors::{
    AdoptedStyleSheetsArrayOwner, adopted_style_sheets_proxy,
    apply_adopted_style_sheets_array_owner, document_fonts_getter_function,
    get_or_create_adopted_style_sheets_array, normalize_adopted_style_sheets_assignment,
    replace_adopted_style_sheets_array_contents,
};
pub(crate) use accessors::{
    install_adopted_style_sheets_array_primordials,
    node_document_adopted_style_sheets_getter_function,
    node_document_adopted_style_sheets_setter_function, node_document_style_sheets_getter_function,
};
pub(crate) use projection::{
    apply_stylesheet_owner_css_projections, apply_stylesheet_source_css_projection,
};

pub(crate) fn sync_document_fonts_for_handle(
    scope: &mut v8::PinScope<'_, '_>,
    host: &crate::native_bridge::PageScriptHost,
    document: crate::document_runtime::DomHandle,
) {
    crate::util::with_cached_node_wrapper_realm(scope, host, document, |scope, holder| {
        let _ = font_faces::sync_document_fonts(scope, holder, host, document);
    });
}

pub(crate) fn clear_adopted_stylesheet_font_face_wrappers(
    scope: &mut v8::PinScope<'_, '_>,
    sheet: v8::Local<'_, v8::Object>,
) {
    font_faces::clear_adopted_stylesheet_font_face_wrappers(scope, sheet);
}
