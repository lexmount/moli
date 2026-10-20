mod helpers;
mod iframe;

pub(crate) use self::helpers::parse_url_with_document_query_encoding;
pub(super) use self::helpers::{
    parsed_hyperlink_url, parsed_url_attribute_value, parsed_url_like_attribute,
    resolve_url_like_attribute, set_resolved_url_attribute,
    should_block_dangling_markup_subresource,
};
pub(super) use self::iframe::{
    iframe_has_inactive_child_context, iframe_is_in_own_child_document,
    iframe_is_inside_its_own_child_context_document,
};
pub(in crate::native_bridge) use self::iframe::{
    iframe_uses_detached_content_cache, live_frame_owner_content_window_for_handle,
    update_iframe_snapshot_navigation, update_iframe_snapshot_navigation_utf16,
};
