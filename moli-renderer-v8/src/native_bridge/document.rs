use crate::web_api_interfaces;
use crate::{
    custom_elements,
    dom::native::{DocumentTitleSetterTarget, Node},
    native_bridge::abort::dom_exception_value,
    webidl,
};

use super::super::{
    document_runtime::DomHandle,
    util::{
        call_global_bridge_method, context_host_ptr_from_global_bridge, get_private_object,
        get_private_value, set_private_value, throw_type_error, v8_string, v8str,
    },
};
use super::element::{canonical_dir_value, set_reflected_attribute};
use super::node::{
    node_is_document, node_relevant_context, node_runtime_and_handle_from_object,
    node_runtime_and_handle_from_object_or_detached,
};
use super::{
    DocumentDomainSetOutcome, PageScriptHost, callback_arg_namespace, callback_arg_string,
    collections,
    identity::{CollectionKind, LiveCollectionQueryKind},
    runtime_ptr_from_object, set_wrapped_handle_or_null_for_receiver, throw_dom_exception,
    validate_attribute_name, validate_element_name, validate_qualified_element_name_and_namespace,
    validate_qualified_name_and_namespace,
};
use moli_webapi_declare::WebApiFunctionTemplate;

mod alignment;
mod attributes;
mod construction;
mod cookies;
mod css_state;
pub(crate) use css_state::DOCUMENT_FONTS_SLOT;
mod custom_element_options;
mod delete;
mod detached_install;
mod detached_objects;
mod detached_surface;
pub(crate) mod editing_history;
mod format_block;
mod hit_test;
mod indentation;
mod inline_style;
mod insert_break;
mod insert_html;
mod insert_image;
mod insert_list;
mod insert_text;
mod lifecycle;
mod link;
mod live_collections;
mod queries;
mod readiness;
mod remove_format;
mod state;
mod structure;

pub(crate) use attributes::install_attr_prototype;
pub(crate) use attributes::install_named_node_map_template_bindings;
pub(crate) use delete::{DeletionSource, delete_in_editing_host};
#[cfg(feature = "devtools")]
pub(crate) use inline_style::perform_inline_style_shortcut;
#[cfg(feature = "devtools")]
pub(crate) use insert_break::insert_break_in_editing_host;
#[cfg(feature = "devtools")]
pub(crate) use insert_html::paste_into_editing_host;
pub(crate) use insert_text::node_has_rich_editing_host;
#[cfg(feature = "devtools")]
pub(crate) use insert_text::{editing_host_for_input, is_plaintext_editing_host};
#[cfg(feature = "ace-protocol")]
pub(crate) use lifecycle::select_all_contents;
#[cfg(feature = "devtools")]
pub(crate) use lifecycle::select_all_in_document;
#[cfg(feature = "devtools")]
pub(crate) use queries::evaluate_live_xpath_search_node_handles;

pub(crate) const DETACHED_STATE_SLOT: &str = "__moliDetachedState";
pub(crate) const DETACHED_LIVE_DELEGATE_SLOT: &str = "__moliLiveDelegate";
pub(crate) const DETACHED_NATIVE_HANDLE_SLOT: &str = "__moliDetachedNativeHandle";
pub(crate) const DETACHED_NATIVE_NODE_LIST_HANDLES_SLOT: &str =
    "__moliDetachedNativeNodeListHandles";
const DOCUMENT_ASSOCIATED_WINDOW_SLOT: &str = "__moliDocumentAssociatedWindow";
const DETACHED_DOCUMENT_ORIGIN_SOURCE_SLOT: &str = "__moliDetachedDocumentOriginSource";

pub(super) struct DetachedLiveDelegate;

impl moli_v8_util::CachedPrivateSlot for DetachedLiveDelegate {
    const NAME: &'static str = DETACHED_LIVE_DELEGATE_SLOT;

    // Only set_detached_live_delegate writes this slot, using Self::set
    // on a live page. Until the first write, no node in this isolate can
    // have a delegate. Later lookups still see replacements and clearing.
    #[inline]
    fn get_object<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let key = Self::cached_key(scope)?;
        v8::Local::<v8::Object>::try_from(object.get_private(scope, key)?).ok()
    }
}

pub(crate) fn node_document_design_mode_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !node_is_document(runtime, handle) {
        return;
    }
    let value = if runtime.document_design_mode_enabled(handle) {
        "on"
    } else {
        "off"
    };
    if let Some(value) = v8_string(scope, value) {
        rv.set(value.into());
    }
}

pub(crate) fn node_document_design_mode_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(value) = args.get(0).to_string(scope) else {
        return;
    };
    let value = value.to_rust_string_lossy(scope);
    let enabled = if value.eq_ignore_ascii_case("on") {
        true
    } else if value.eq_ignore_ascii_case("off") {
        false
    } else {
        return;
    };
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let runtime = unsafe { &mut *runtime_ptr };
    if node_is_document(runtime, handle) {
        runtime.set_document_design_mode_enabled(handle, enabled);
    }
}

#[cfg(feature = "devtools")]
pub(in crate::native_bridge) use attributes::attr_wrapper_in_world;
pub(in crate::native_bridge) use attributes::{AttrReference, is_attr_node_value};
pub(super) use attributes::{
    clear_live_attr_cache_entry, clear_live_attr_cache_entry_ns, live_get_attribute_node_ns_object,
};
pub(crate) use attributes::{
    detach_cached_attr_for_removal, live_get_attribute_node_object, live_named_node_map_wrapper,
    new_attr_object,
};
use attributes::{
    detached_create_attribute_method_callback, detached_create_attribute_ns_method_callback,
};
pub(in crate::native_bridge) use attributes::{
    detached_get_attribute_node_method_callback, detached_get_attribute_node_ns_method_callback,
};
use attributes::{
    live_attr_cache_object, namespace_attr_cache_key, new_document_attr_object,
    set_attr_cache_entry,
};
pub(crate) use construction::validate_processing_instruction;
pub(super) use construction::{
    bridge_create_comment_callback, bridge_create_element_callback,
    bridge_create_element_ns_callback, bridge_create_processing_instruction_callback,
    bridge_create_text_node_callback, node_adopt_node_callback, node_create_attribute_callback,
    node_create_attribute_ns_callback, node_create_cdata_section_callback,
    node_create_comment_callback, node_create_document_fragment_callback,
    node_create_element_callback, node_create_element_ns_callback,
    node_create_processing_instruction_callback, node_create_text_node_callback,
    node_import_node_callback,
};
pub(crate) use cookies::{document_cookie_for_receiver, set_document_cookie_for_receiver};
use css_state::document_fonts_getter_function;
#[cfg(test)]
pub(crate) use css_state::take_owner_font_face_projection_count_for_test;
pub(in crate::native_bridge) use css_state::{
    AdoptedStyleSheetsArrayOwner, adopted_style_sheets_proxy,
    apply_adopted_style_sheets_array_owner, get_or_create_adopted_style_sheets_array,
    normalize_adopted_style_sheets_assignment, replace_adopted_style_sheets_array_contents,
};
pub(crate) use css_state::{
    apply_stylesheet_owner_css_projections, apply_stylesheet_source_css_projection,
    clear_adopted_stylesheet_font_face_wrappers, document_font_face_set,
    sync_document_fonts_for_handle,
};
pub(crate) use css_state::{
    node_document_adopted_style_sheets_getter_function,
    node_document_adopted_style_sheets_setter_function, node_document_style_sheets_getter_function,
};
pub(in crate::native_bridge) use custom_element_options::validate_registry_association_for_document;
pub(in crate::native_bridge::document) use custom_element_options::{
    CreateElementOptions, DocumentCreateElementArgs, DocumentCreateElementNsArgs,
    flatten_create_element_options, initialize_non_html_element, parse_import_node_options,
};
pub(in crate::native_bridge) use detached_install::{
    clear_detached_iframe_cached_context, clear_detached_iframe_cached_context_for_handle,
    detached_form_owner_object, detached_label_control_object, detached_shadow_root_for_host,
    set_detached_text_replacement_value,
};
pub(in crate::native_bridge::document) use detached_objects::*;
pub(crate) use detached_objects::{
    DetachedDocumentBuildContext, build_detached_cdata_section_object,
    build_detached_document_object_from_dom_host_with_content_type, build_inert_document,
    detached_node_is_connected, detached_record_native_tree_mutations,
    read_detached_native_attribute, read_detached_native_attribute_names,
    read_detached_native_attribute_snapshot, read_detached_native_has_attribute,
    remove_detached_native_attribute_ns_appending_to_current_reaction_queue,
    write_detached_native_attribute_appending_to_current_reaction_queue,
    write_detached_native_attribute_ns_appending_to_current_reaction_queue,
};
pub(in crate::native_bridge) use detached_objects::{
    canonical_detached_node_object, define_detached_native_handle, detached_doctype_name,
    detached_doctype_public_id, detached_doctype_system_id, detached_parent_node_object,
    detached_processing_instruction_target, detached_record_tree_mutation,
    detached_set_owner_document, pair_detached_document_clone,
};
pub(in crate::native_bridge) use detached_objects::{
    detached_attach_shadow_method_callback, detached_blur_method_callback,
    detached_click_method_callback, detached_focus_method_callback,
};
pub(in crate::native_bridge) use detached_objects::{
    detached_get_attribute_method_callback, detached_get_attribute_names_method_callback,
    detached_get_attribute_ns_method_callback, detached_get_elements_by_class_name_method_callback,
    detached_get_elements_by_name_method_callback,
    detached_get_elements_by_tag_name_method_callback,
    detached_get_elements_by_tag_name_ns_method_callback, detached_has_attribute_method_callback,
    detached_has_attribute_ns_method_callback, detached_matches_method_callback,
    detached_remove_attribute_method_callback, detached_remove_attribute_ns_method_callback,
    detached_set_attribute_method_callback, detached_set_attribute_ns_method_callback,
};
pub(crate) use detached_objects::{
    detached_native_handle_for_runtime, detached_native_object_for_handle,
    paired_detached_native_object_for_handle,
};
pub(in crate::native_bridge) use detached_objects::{
    detached_query_selector_all_method_callback, detached_query_selector_method_callback,
};
pub(in crate::native_bridge) use detached_objects::{
    detached_shadow_root_active_element_value, detached_shadow_root_selection_value,
};
pub(in crate::native_bridge::document) use detached_surface::create_detached_element_for_document;
pub(super) use detached_surface::{
    bridge_adopt_node_into_document_callback, bridge_clone_node_into_document_callback,
    bridge_create_cdata_section_not_supported_callback,
    bridge_create_detached_document_type_callback, bridge_create_detached_html_document_callback,
    bridge_create_detached_xml_document_callback, bridge_detached_after_callback,
    bridge_detached_append_callback, bridge_detached_before_callback,
    bridge_detached_character_data_getter_callback, bridge_detached_character_data_setter_callback,
    bridge_detached_child_element_count_callback, bridge_detached_child_nodes_callback,
    bridge_detached_children_callback, bridge_detached_create_cdata_section_callback,
    bridge_detached_create_comment_callback, bridge_detached_create_document_fragment_callback,
    bridge_detached_create_processing_instruction_callback, bridge_detached_create_text_callback,
    bridge_detached_doctype_name_callback, bridge_detached_doctype_public_id_callback,
    bridge_detached_doctype_system_id_callback, bridge_detached_document_base_uri_callback,
    bridge_detached_document_body_callback, bridge_detached_document_body_setter_callback,
    bridge_detached_document_character_set_callback, bridge_detached_document_compat_mode_callback,
    bridge_detached_document_content_type_callback, bridge_detached_document_doctype_callback,
    bridge_detached_document_domain_callback, bridge_detached_document_element_callback,
    bridge_detached_document_head_callback, bridge_detached_document_ready_state_callback,
    bridge_detached_document_referrer_callback, bridge_detached_document_title_getter_callback,
    bridge_detached_document_title_setter_callback, bridge_detached_document_uri_callback,
    bridge_detached_document_url_callback, bridge_detached_element_local_name_callback,
    bridge_detached_element_namespace_uri_callback, bridge_detached_element_prefix_callback,
    bridge_detached_element_tag_name_callback, bridge_detached_first_child_callback,
    bridge_detached_first_element_child_callback, bridge_detached_get_attribute_callback,
    bridge_detached_get_attribute_names_callback, bridge_detached_get_attribute_ns_callback,
    bridge_detached_has_attribute_callback, bridge_detached_has_attribute_ns_callback,
    bridge_detached_has_child_nodes_callback, bridge_detached_is_connected_callback,
    bridge_detached_last_child_callback, bridge_detached_last_element_child_callback,
    bridge_detached_move_before_callback, bridge_detached_next_element_sibling_callback,
    bridge_detached_next_sibling_callback, bridge_detached_node_name_callback,
    bridge_detached_node_type_callback, bridge_detached_node_value_getter_callback,
    bridge_detached_node_value_setter_callback, bridge_detached_owner_document_callback,
    bridge_detached_parent_element_callback, bridge_detached_parent_node_callback,
    bridge_detached_prepend_callback, bridge_detached_previous_element_sibling_callback,
    bridge_detached_previous_sibling_callback,
    bridge_detached_processing_instruction_target_callback,
    bridge_detached_remove_attribute_callback, bridge_detached_remove_attribute_ns_callback,
    bridge_detached_remove_child_callback, bridge_detached_replace_children_callback,
    bridge_detached_replace_with_callback, bridge_detached_set_attribute_callback,
    bridge_detached_set_attribute_ns_callback, bridge_detached_text_content_callback,
    bridge_set_detached_document_domain_callback, detached_character_data_append_data_callback,
    detached_character_data_delete_data_callback, detached_character_data_insert_data_callback,
    detached_character_data_length, detached_character_data_replace_data_callback,
    detached_character_data_substring_data_callback, detached_character_data_value,
    detached_text_split_text_callback, detached_text_whole_text_value,
    set_detached_character_data_value,
};
pub(in crate::native_bridge) use detached_surface::{
    detached_element_local_name, detached_element_namespace_uri, detached_element_prefix,
};
pub(in crate::native_bridge::document) use detached_surface::{
    set_detached_document_character_set, set_detached_document_content_type,
};
pub(crate) use hit_test::install_caret_position_template_bindings;
pub(super) use hit_test::{
    node_document_caret_position_from_point_callback, node_document_element_from_point_callback,
    node_document_elements_from_point_callback, node_shadow_root_element_from_point_callback,
    node_shadow_root_elements_from_point_callback,
};
pub(super) use lifecycle::{
    node_document_close_callback, node_document_exec_command_callback, node_document_open_callback,
    node_document_query_command_enabled_callback, node_document_query_command_indeterm_callback,
    node_document_query_command_state_callback, node_document_query_command_supported_callback,
    node_document_query_command_value_callback, node_document_write_callback,
    node_document_writeln_callback,
};
pub(crate) use live_collections::document_all_value_for_receiver;
pub(crate) use queries::install_xpath_template_bindings;
pub(super) use queries::{
    bridge_detached_document_evaluate_callback, bridge_detached_get_element_by_id_callback,
    bridge_detached_get_elements_by_class_name_callback,
    bridge_detached_get_elements_by_name_callback,
    bridge_detached_get_elements_by_tag_name_callback,
    bridge_detached_get_elements_by_tag_name_ns_callback, bridge_detached_matches_callback,
    bridge_detached_query_selector_all_callback, bridge_detached_query_selector_callback,
    bridge_document_getter, bridge_get_element_by_id_callback, node_create_node_iterator_callback,
    node_create_tree_walker_callback, node_document_create_expression_callback,
    node_document_create_ns_resolver_callback, node_document_evaluate_callback,
    node_get_element_by_id_callback,
};
pub(super) use state::{
    node_document_active_element_getter_function, throw_document_domain_security_error,
};
pub(in crate::native_bridge::document) use structure::set_document_body_for_native_handle_appending_to_current_reaction_queue;

pub(crate) const XHTML_NS: &str = "http://www.w3.org/1999/xhtml";
pub(crate) const SVG_NS: &str = "http://www.w3.org/2000/svg";
pub(crate) const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
pub(crate) const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";

#[derive(Clone, Copy)]
#[repr(u32)]
enum DocumentForwardedReflection {
    Dir,
    FgColor,
    LinkColor,
    VlinkColor,
    AlinkColor,
    BgColor,
    Count,
}

#[derive(Clone, Copy)]
enum DocumentForwardedTarget {
    DocumentElement,
    Body,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DocumentForwardedValueKind {
    Dir,
    LegacyNullToEmptyDomString,
}

struct DocumentForwardedReflectionDescriptor {
    target: DocumentForwardedTarget,
    attribute: &'static str,
    member: &'static str,
    value_kind: DocumentForwardedValueKind,
}

const DOCUMENT_FORWARDED_REFLECTION_DESCRIPTORS: &[(
    DocumentForwardedReflection,
    DocumentForwardedReflectionDescriptor,
)] = &[
    (
        DocumentForwardedReflection::Dir,
        DocumentForwardedReflectionDescriptor {
            target: DocumentForwardedTarget::DocumentElement,
            attribute: "dir",
            member: "dir",
            value_kind: DocumentForwardedValueKind::Dir,
        },
    ),
    (
        DocumentForwardedReflection::FgColor,
        DocumentForwardedReflectionDescriptor {
            target: DocumentForwardedTarget::Body,
            attribute: "text",
            member: "fgColor",
            value_kind: DocumentForwardedValueKind::LegacyNullToEmptyDomString,
        },
    ),
    (
        DocumentForwardedReflection::LinkColor,
        DocumentForwardedReflectionDescriptor {
            target: DocumentForwardedTarget::Body,
            attribute: "link",
            member: "linkColor",
            value_kind: DocumentForwardedValueKind::LegacyNullToEmptyDomString,
        },
    ),
    (
        DocumentForwardedReflection::VlinkColor,
        DocumentForwardedReflectionDescriptor {
            target: DocumentForwardedTarget::Body,
            attribute: "vlink",
            member: "vlinkColor",
            value_kind: DocumentForwardedValueKind::LegacyNullToEmptyDomString,
        },
    ),
    (
        DocumentForwardedReflection::AlinkColor,
        DocumentForwardedReflectionDescriptor {
            target: DocumentForwardedTarget::Body,
            attribute: "alink",
            member: "alinkColor",
            value_kind: DocumentForwardedValueKind::LegacyNullToEmptyDomString,
        },
    ),
    (
        DocumentForwardedReflection::BgColor,
        DocumentForwardedReflectionDescriptor {
            target: DocumentForwardedTarget::Body,
            attribute: "bgcolor",
            member: "bgColor",
            value_kind: DocumentForwardedValueKind::LegacyNullToEmptyDomString,
        },
    ),
];

const _: () = {
    assert!(
        DOCUMENT_FORWARDED_REFLECTION_DESCRIPTORS.len()
            == DocumentForwardedReflection::Count as usize
    );
    let mut index = 0;
    while index < DOCUMENT_FORWARDED_REFLECTION_DESCRIPTORS.len() {
        assert!(DOCUMENT_FORWARDED_REFLECTION_DESCRIPTORS[index].0 as usize == index);
        index += 1;
    }
};

impl DocumentForwardedReflection {
    fn descriptor_from_callback_data(
        scope: &mut v8::PinScope<'_, '_>,
        data: v8::Local<'_, v8::Value>,
    ) -> Option<&'static DocumentForwardedReflectionDescriptor> {
        DOCUMENT_FORWARDED_REFLECTION_DESCRIPTORS
            .get(data.uint32_value(scope)? as usize)
            .map(|(_, descriptor)| descriptor)
    }
}

impl<'s> moli_webapi_declare::WebApiValue<'s> for DocumentForwardedReflection {
    fn to_v8_value(&self, scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Value>> {
        Some(v8::Integer::new_from_unsigned(scope, *self as u32).into())
    }
}

impl<'s> moli_webapi_declare::WebApiTemplateValue<'s> for DocumentForwardedReflection {
    fn to_v8_template_value(
        &self,
        scope: &mut v8::PinScope<'s, '_, ()>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        Some(v8::Integer::new_from_unsigned(scope, *self as u32).into())
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentForwardedReflectionPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = document_forwarded_reflection_getter_function,
        setter = document_forwarded_reflection_setter_function,
        data = DocumentForwardedReflection::Dir
    )]
    dir: (),
    #[webapi(
        accessor_property = "fgColor",
        getter = document_forwarded_reflection_getter_function,
        setter = document_forwarded_reflection_setter_function,
        data = DocumentForwardedReflection::FgColor
    )]
    fg_color: (),
    #[webapi(
        accessor_property = "linkColor",
        getter = document_forwarded_reflection_getter_function,
        setter = document_forwarded_reflection_setter_function,
        data = DocumentForwardedReflection::LinkColor
    )]
    link_color: (),
    #[webapi(
        accessor_property = "vlinkColor",
        getter = document_forwarded_reflection_getter_function,
        setter = document_forwarded_reflection_setter_function,
        data = DocumentForwardedReflection::VlinkColor
    )]
    vlink_color: (),
    #[webapi(
        accessor_property = "alinkColor",
        getter = document_forwarded_reflection_getter_function,
        setter = document_forwarded_reflection_setter_function,
        data = DocumentForwardedReflection::AlinkColor
    )]
    alink_color: (),
    #[webapi(
        accessor_property = "bgColor",
        getter = document_forwarded_reflection_getter_function,
        setter = document_forwarded_reflection_setter_function,
        data = DocumentForwardedReflection::BgColor
    )]
    bg_color: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentMetadataPrototypeDeclaration {
    #[webapi(accessor_property = "URL", getter = document_url_getter_function)]
    url: (),
    #[webapi(accessor_property = "documentURI", getter = document_url_getter_function)]
    document_uri: (),
    #[webapi(accessor_property = "readyState", getter = document_ready_state_getter_function)]
    ready_state: (),
    #[webapi(accessor_property, getter = readiness::parsed)]
    parsed: (),
    #[webapi(accessor_property = "contentLoaded", getter = readiness::content_loaded)]
    content_loaded: (),
    #[webapi(accessor_property, getter = readiness::loaded)]
    loaded: (),
    #[webapi(accessor_property = "contentType", getter = document_content_type_getter_function)]
    content_type: (),
    #[webapi(accessor_property = "characterSet", getter = document_character_set_getter_function)]
    character_set: (),
    #[webapi(accessor_property, getter = document_character_set_getter_function)]
    charset: (),
    #[webapi(accessor_property = "inputEncoding", getter = document_character_set_getter_function)]
    input_encoding: (),
    #[webapi(accessor_property = "compatMode", getter = document_compat_mode_getter_function)]
    compat_mode: (),
    #[webapi(
        accessor_property = "lastModified",
        getter = document_last_modified_getter_function
    )]
    last_modified: (),
    #[webapi(accessor_property, getter = document_referrer_getter_function)]
    referrer: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentStructurePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = document_title_getter_function,
        setter = document_title_setter_function
    )]
    title: (),
    #[webapi(
        accessor_property = "documentElement",
        getter = document_document_element_getter_function
    )]
    document_element: (),
    #[webapi(
        accessor_property = "rootElement",
        getter = document_root_element_getter_function
    )]
    root_element: (),
    #[webapi(accessor_property, getter = document_doctype_getter_function)]
    doctype: (),
    #[webapi(accessor_property, getter = document_head_getter_function)]
    head: (),
    #[webapi(
        accessor_property,
        getter = document_body_getter_function,
        setter = document_body_setter_function
    )]
    body: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentViewPrototypeDeclaration {
    #[webapi(
        accessor_property = "defaultView",
        getter = document_default_view_getter_function
    )]
    default_view: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentFocusPrototypeDeclaration {
    #[webapi(
        accessor_property = "activeElement",
        getter = node_document_active_element_getter_function
    )]
    active_element: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentStatePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = detached_document_implementation_getter
    )]
    implementation: (),
    #[webapi(accessor_property, getter = document_fonts_getter_function)]
    fonts: (),
    #[webapi(
        accessor_property = "currentScript",
        getter = document_current_script_getter_function
    )]
    current_script: (),
    #[webapi(accessor_property, getter = document_hidden_getter_function)]
    hidden: (),
    #[webapi(
        accessor_property = "visibilityState",
        getter = document_visibility_state_getter_function
    )]
    visibility_state: (),
    #[webapi(accessor_property = "webkitHidden", getter = document_hidden_getter_function)]
    webkit_hidden: (),
    #[webapi(accessor_property = "webkitVisibilityState", getter = document_visibility_state_getter_function)]
    webkit_visibility_state: (),
    #[webapi(accessor_property, getter = document_prerendering_getter_function)]
    prerendering: (),
    #[webapi(
        accessor_property = "wasDiscarded",
        getter = document_was_discarded_getter_function
    )]
    was_discarded: (),
    #[webapi(
        accessor_property,
        getter = document_domain_getter_function,
        setter = document_domain_setter_function
    )]
    domain: (),
    #[webapi(
        accessor_property = "scrollingElement",
        getter = document_scrolling_element_getter_function
    )]
    scrolling_element: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentCollectionAccessorsPrototypeDeclaration {
    #[webapi(accessor_property, getter = document_forms_getter_function)]
    forms: (),
    #[webapi(accessor_property, getter = document_images_getter_function)]
    images: (),
    #[webapi(accessor_property, getter = document_scripts_getter_function)]
    scripts: (),
    #[webapi(accessor_property, getter = document_links_getter_function)]
    links: (),
    #[webapi(accessor_property, getter = document_anchors_getter_function)]
    anchors: (),
    #[webapi(accessor_property, getter = document_embeds_getter_function)]
    embeds: (),
    #[webapi(accessor_property, getter = document_plugins_getter_function)]
    plugins: (),
    #[webapi(accessor_property, getter = document_applets_getter_function)]
    applets: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentCollectionQueryPrototypeDeclaration {
    #[webapi(
        method,
        length = 1,
        callback = super::element::node_get_elements_by_tag_name_callback
    )]
    get_elements_by_tag_name: (),
    #[webapi(
        method = "getElementsByTagNameNS",
        length = 2,
        callback = super::element::node_get_elements_by_tag_name_ns_callback
    )]
    get_elements_by_tag_name_ns: (),
    #[webapi(
        method,
        length = 1,
        callback = super::element::node_get_elements_by_class_name_callback
    )]
    get_elements_by_class_name: (),
    #[webapi(
        method,
        length = 1,
        callback = super::element::node_get_elements_by_name_callback
    )]
    get_elements_by_name: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentObsoleteMethodsPrototypeDeclaration {
    #[webapi(method, length = 0, callback = document_obsolete_noop_callback)]
    clear: (),
    #[webapi(method, length = 0, callback = document_obsolete_noop_callback)]
    capture_events: (),
    #[webapi(method, length = 0, callback = document_obsolete_noop_callback)]
    release_events: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DocumentFragment, enumerable, signature)]
struct DocumentFragmentGetElementByIdPrototypeDeclaration {
    #[webapi(method, length = 1, callback = document_fragment_get_element_by_id_callback)]
    get_element_by_id: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DocumentFragment, signature)]
struct DocumentFragmentCollectionQueryPrototypeDeclaration {
    #[webapi(
        method,
        length = 1,
        callback = super::element::node_get_elements_by_tag_name_callback
    )]
    get_elements_by_tag_name: (),
    #[webapi(
        method = "getElementsByTagNameNS",
        length = 2,
        callback = super::element::node_get_elements_by_tag_name_ns_callback
    )]
    get_elements_by_tag_name_ns: (),
    #[webapi(
        method,
        length = 1,
        callback = super::element::node_get_elements_by_class_name_callback
    )]
    get_elements_by_class_name: (),
    #[webapi(
        method,
        length = 1,
        callback = super::element::node_get_elements_by_name_callback
    )]
    get_elements_by_name: (),
}

fn document_fragment_get_element_by_id_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    if crate::native_bridge::node_runtime_and_handle_from_object(scope, args.this()).is_ok() {
        node_get_element_by_id_callback(scope, args, rv);
    } else {
        detached_get_element_by_id_method_callback(scope, args, rv);
    }
}

fn document_receiver_runtime_and_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver)
    else {
        return None;
    };
    if !node_is_document(unsafe { &*runtime_ptr }, handle) {
        return None;
    }
    Some((runtime_ptr, handle))
}

pub(in crate::native_bridge) fn document_origin_source_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let mut source = document;
    for _ in 0..16 {
        let Some(next) = get_private_object(scope, source, DETACHED_DOCUMENT_ORIGIN_SOURCE_SLOT)
        else {
            break;
        };
        source = next;
    }
    source
}

pub(crate) fn inherit_detached_document_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    source_document: v8::Local<'s, v8::Object>,
) {
    let source_document = document_origin_source_object(scope, source_document);
    set_private_value(
        scope,
        document,
        DETACHED_DOCUMENT_ORIGIN_SOURCE_SLOT,
        source_document.into(),
    );
}

pub(crate) fn document_domain_value_for_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let origin_source = document_origin_source_object(scope, document);
    let (runtime_ptr, handle) = document_receiver_runtime_and_handle(scope, origin_source)?;
    Some(unsafe { &*runtime_ptr }.document_domain_value_for_document_handle(handle))
}

fn document_forwarded_target_handle(
    runtime: &PageScriptHost,
    document_handle: DomHandle,
    target: DocumentForwardedTarget,
    for_setter: bool,
) -> Option<DomHandle> {
    let dom = runtime.dom_host().dom();
    let document = dom.node(document_handle).and_then(Node::as_document)?;
    let handle = match target {
        DocumentForwardedTarget::DocumentElement => {
            document.document_element_handle(dom, document_handle)?
        }
        DocumentForwardedTarget::Body => match document.body_handle(dom, document_handle) {
            Some(body) => body,
            None if !for_setter => {
                let document_element = document.document_element_handle(dom, document_handle)?;
                dom.find_child(document_element, |handle| {
                    dom.node(handle)
                        .is_some_and(|node| node.is_html_element_named("frameset"))
                })?
            }
            None => return None,
        },
    };
    let node = runtime.dom_host().node(handle)?;
    let matches = match target {
        DocumentForwardedTarget::DocumentElement => node.is_html_element_named("html"),
        DocumentForwardedTarget::Body => {
            node.is_html_element_named("body")
                || (!for_setter && node.is_html_element_named("frameset"))
        }
    };
    matches.then_some(handle)
}

fn document_forwarded_reflection_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(descriptor) =
        DocumentForwardedReflection::descriptor_from_callback_data(scope, args.data())
    else {
        return;
    };
    let Some((runtime_ptr, document_handle)) =
        document_receiver_runtime_and_handle(scope, args.this())
    else {
        throw_type_error(
            scope,
            "Failed to get a reflected property on 'Document': Illegal invocation.",
        );
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(target_handle) =
        document_forwarded_target_handle(runtime, document_handle, descriptor.target, false)
    else {
        rv.set_empty_string();
        return;
    };
    let raw = runtime
        .dom_host()
        .node(target_handle)
        .and_then(Node::as_element)
        .and_then(|element| element.attribute(descriptor.attribute))
        .unwrap_or_default();
    let value = match descriptor.value_kind {
        DocumentForwardedValueKind::Dir => canonical_dir_value(raw),
        DocumentForwardedValueKind::LegacyNullToEmptyDomString => raw,
    };
    set_document_string_return_value(scope, &mut rv, value);
}

fn document_forwarded_reflection_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(descriptor) =
        DocumentForwardedReflection::descriptor_from_callback_data(scope, args.data())
    else {
        return;
    };
    let Some((runtime_ptr, document_handle)) =
        document_receiver_runtime_and_handle(scope, args.this())
    else {
        throw_type_error(
            scope,
            "Failed to set a reflected property on 'Document': Illegal invocation.",
        );
        return;
    };
    let options = webidl::StringOptions {
        treat_null_as_empty_string: descriptor.value_kind
            == DocumentForwardedValueKind::LegacyNullToEmptyDomString,
    };
    let value = match webidl::convert_with_options::<webidl::DomString>(
        scope,
        args.get(0),
        webidl::Context::member("Document", descriptor.member),
        &options,
    ) {
        Ok(value) => value.0,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let runtime = unsafe { &*runtime_ptr };
    if let Some(target_handle) =
        document_forwarded_target_handle(runtime, document_handle, descriptor.target, true)
    {
        set_reflected_attribute(
            scope,
            runtime_ptr,
            target_handle,
            descriptor.attribute,
            &value,
        );
    }
    rv.set_undefined();
}

fn document_obsolete_noop_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if document_receiver_runtime_and_handle(scope, args.this()).is_none() {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    rv.set_undefined();
}

fn set_document_string_return_value(
    scope: &mut v8::PinScope<'_, '_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    value: &str,
) {
    if let Some(value) = v8_string(scope, value) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

fn set_document_node_return_value_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rv: &mut v8::ReturnValue<'s, v8::Value>,
    runtime_ptr: *mut PageScriptHost,
    receiver: v8::Local<'s, v8::Object>,
    handle: Option<DomHandle>,
) {
    let Some(handle) = handle else {
        rv.set_null();
        return;
    };
    if detached_native_handle_for_runtime(scope, runtime_ptr, receiver).is_some() {
        match detached_native_object_for_handle(scope, runtime_ptr, handle) {
            Some(node) => rv.set(node.into()),
            None => rv.set_null(),
        }
    } else {
        set_wrapped_handle_or_null_for_receiver(scope, rv, runtime_ptr, receiver, Some(handle));
    }
}

fn document_title_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        rv.set_empty_string();
        return;
    };
    return_document_title(scope, &mut rv, unsafe { &*runtime_ptr }, handle);
}

fn return_document_title(
    scope: &mut v8::PinScope<'_, '_>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    runtime: &PageScriptHost,
    document: DomHandle,
) {
    use moli_dom::native::NodeType;
    let host = runtime.dom_host();
    let text = host.document_title_text(document);
    // A lossy replacement can represent an unpaired surrogate whose exact
    // UTF-16 units live on the script host.
    if !text.contains(char::REPLACEMENT_CHARACTER) {
        set_document_string_return_value(scope, rv, text);
        return;
    }
    let Some(title) = host.dom().document_title_element_for_document(document) else {
        rv.set_empty_string();
        return;
    };
    let mut units = Vec::new();
    let mut pending_space = false;
    for child in host.child_handles(title) {
        if !matches!(
            host.node(child).map(|node| node.node_type()),
            Some(NodeType::Text | NodeType::CDataSection)
        ) {
            continue;
        }
        // Collapse HTML whitespace across adjacent text nodes, leaving other units intact.
        for unit in runtime
            .character_data_utf16_units(child)
            .unwrap_or_default()
        {
            if matches!(unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20) {
                pending_space = !units.is_empty();
            } else {
                if pending_space {
                    units.push(u16::from(b' '));
                    pending_space = false;
                }
                units.push(unit);
            }
        }
    }
    if let Some(value) = crate::util::v8_string_from_utf16_units(scope, &units) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

pub(in crate::native_bridge) fn set_document_title_for_handle_appending_to_current_reaction_queue(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    title_text: &moli_dom::native::DomStringValue,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    if !node_is_document(runtime, handle) {
        return;
    }
    let Some(target) = runtime
        .dom_host()
        .dom()
        .document_title_setter_target_for_document(handle)
    else {
        return;
    };
    let title_handle = match target {
        DocumentTitleSetterTarget::ExistingTitle(title) => title,
        DocumentTitleSetterTarget::AppendToHtmlHead(head) => {
            let title = runtime.create_element("title");
            if runtime.dom_host().owner_document_handle(title) != Some(handle)
                && runtime
                    .initialize_new_native_node_owner_document(handle, title)
                    .is_none()
            {
                return;
            }
            if !runtime.append_child_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                head,
                title,
            ) {
                return;
            }
            title
        }
        DocumentTitleSetterTarget::PrependToSvgRoot(root) => {
            let Some(title) = runtime.create_element_ns(Some(SVG_NS), "title") else {
                return;
            };
            if runtime.dom_host().owner_document_handle(title) != Some(handle)
                && runtime
                    .initialize_new_native_node_owner_document(handle, title)
                    .is_none()
            {
                return;
            }
            let first_child = runtime.dom_host().first_child(root);
            if !runtime.insert_before_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                root,
                title,
                first_child,
            ) {
                return;
            }
            title
        }
    };

    let _ = runtime.set_text_content_appending_to_current_reaction_queue(
        scope,
        runtime_ptr,
        title_handle,
        title_text,
    );
}

fn document_title_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let Some(value) = args.get(0).to_string(scope) else {
        rv.set_undefined();
        return;
    };
    let title_text = moli_dom::native::DomStringValue::from_utf16(
        crate::util::v8_string_to_u16_string(scope, value).as_slice(),
    );

    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        set_document_title_for_handle_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            handle,
            &title_text,
        );
    });
    rv.set_undefined();
}

fn document_document_element_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host().dom();
    let element = dom
        .node(handle)
        .and_then(Node::as_document)
        .and_then(|document| document.document_element_handle(dom, handle));
    set_document_node_return_value_for_receiver(scope, &mut rv, runtime_ptr, receiver, element);
}

fn document_root_element_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host().dom();
    let root = dom
        .node(handle)
        .and_then(Node::as_document)
        .and_then(|document| document.document_element_handle(dom, handle))
        .filter(|root| {
            dom.node(*root).is_some_and(|node| {
                node.namespace() == Some(SVG_NS) && node.local_name() == Some("svg")
            })
        });
    set_document_node_return_value_for_receiver(scope, &mut rv, runtime_ptr, receiver, root);
}

fn document_doctype_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let doctype = runtime.dom_host().child_nodes(handle).and_then(|children| {
        children.into_iter().find(|child| {
            runtime
                .dom_host()
                .node(*child)
                .and_then(Node::as_document_type)
                .is_some()
        })
    });
    set_document_node_return_value_for_receiver(scope, &mut rv, runtime_ptr, receiver, doctype);
}

fn document_head_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host().dom();
    let head = dom
        .node(handle)
        .and_then(Node::as_document)
        .and_then(|document| document.head_handle(dom, handle));
    set_document_node_return_value_for_receiver(scope, &mut rv, runtime_ptr, receiver, head);
}

fn document_body_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host().dom();
    let body = dom
        .node(handle)
        .and_then(Node::as_document)
        .and_then(|document| document.body_or_frameset_handle(dom, handle));
    set_document_node_return_value_for_receiver(scope, &mut rv, runtime_ptr, receiver, body);
}

fn document_body_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        throw_type_error(
            scope,
            "Failed to set 'body' on 'Document': Illegal invocation.",
        );
        return;
    };
    custom_elements::with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let _ = set_document_body_for_native_handle_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            handle,
            args.get(0),
        );
    });
    rv.set_undefined();
}

fn document_url_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        rv.set_undefined();
        return;
    };
    let url = unsafe { &*runtime_ptr }
        .document_url_for_handle(handle)
        .to_string();
    set_document_string_return_value(scope, &mut rv, &url);
}

fn document_ready_state_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        rv.set_undefined();
        return;
    };
    let ready_state = unsafe { &*runtime_ptr }.document_ready_state_for_handle(handle);
    set_document_string_return_value(scope, &mut rv, &ready_state);
}

fn document_content_type_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let Some(content_type) = runtime.dom_host().document_content_type_for_handle(handle) else {
        rv.set_undefined();
        return;
    };
    set_document_string_return_value(scope, &mut rv, content_type);
}

fn document_character_set_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let character_set = runtime
        .document_character_set_for_handle(handle)
        .unwrap_or("UTF-8")
        .to_owned();
    set_document_string_return_value(scope, &mut rv, &character_set);
}

fn document_compat_mode_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        rv.set_undefined();
        return;
    };
    let compat_mode = unsafe { &*runtime_ptr }
        .dom_host()
        .document_quirks_mode_for_handle(handle)
        .map(|mode| match mode {
            selectors::matching::QuirksMode::Quirks => "BackCompat",
            selectors::matching::QuirksMode::LimitedQuirks
            | selectors::matching::QuirksMode::NoQuirks => "CSS1Compat",
        })
        .unwrap_or("CSS1Compat");
    set_document_string_return_value(scope, &mut rv, compat_mode);
}

fn document_last_modified_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        rv.set_undefined();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let format = |timestamp| {
        let offset = v8::icu::default_time_zone_offset_seconds(timestamp)?;
        moli_time::format_document_last_modified_value(timestamp, offset)
    };
    let value = runtime
        .dom_host()
        .document_source_last_modified_for_handle(handle)
        .and_then(format)
        .or_else(|| format(moli_time::unix_epoch_millis()))
        .unwrap_or_else(|| "01/01/1970 00:00:00".to_owned());
    set_document_string_return_value(scope, &mut rv, &value);
}

fn document_referrer_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let referrer = runtime.document_referrer_for_document_handle(handle);
    set_document_string_return_value(scope, &mut rv, referrer);
}

fn document_domain_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(value) = document_domain_value_for_object(scope, args.this()) else {
        rv.set_undefined();
        return;
    };
    set_document_string_return_value(scope, &mut rv, &value);
}

fn document_domain_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        rv.set_undefined();
        return;
    };
    let Some(value) = args.get(0).to_string(scope) else {
        rv.set_undefined();
        return;
    };
    let value = value.to_rust_string_lossy(scope);
    let runtime = unsafe { &mut *runtime_ptr };
    match runtime.set_document_domain_for_document_handle(handle, &value) {
        DocumentDomainSetOutcome::Applied => {
            let updated_context_count =
                runtime.refresh_security_tokens_after_document_domain_mutation(scope, handle);
            tracing::debug!(
                ?handle,
                updated_context_count,
                "refreshed Window security tokens after document.domain mutation"
            );
        }
        DocumentDomainSetOutcome::Ignored => {}
        DocumentDomainSetOutcome::Rejected => throw_document_domain_security_error(scope),
    }
    rv.set_undefined();
}

fn document_current_script_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        rv.set_null();
        return;
    };
    // Tree lookups on adopted nodes can attach detached-wrapper metadata to
    // a live Document. The native Document handle identifies the script owner.
    let current_script = current_script_handle_for_document(unsafe { &*runtime_ptr }, handle);
    set_wrapped_handle_or_null_for_receiver(scope, &mut rv, runtime_ptr, receiver, current_script);
}

fn current_script_handle_for_document(
    runtime: &PageScriptHost,
    document_handle: DomHandle,
) -> Option<DomHandle> {
    if runtime
        .child_browsing_context_host_for_document_handle(document_handle)
        .is_some()
    {
        // This stack belongs to the execution Document. A script can change
        // its node document or tree while its currentScript value stays set.
        return runtime.child_current_script_handle_for_document(document_handle);
    }
    if document_handle != runtime.dom_host().document_handle() {
        return None;
    }
    // The executing Document owns currentScript, even if the script is adopted
    // into another Document before its execution finishes.
    let dom = runtime.dom_host();
    runtime
        .current_inline_script_handle()
        .or_else(|| runtime.current_script_handle())
        .filter(|script| {
            !dom.is_connected(*script) || dom.containing_shadow_root(*script).is_none()
        })
}

fn document_has_browsing_context(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime.document_has_browsing_context(handle)
}

pub(crate) fn document_is_fully_active(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime.document_is_fully_active(handle)
}

pub(crate) fn document_is_hidden(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    !runtime.document_activity().visible
        || runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_document)
            .is_none_or(|document| document.visibility_hidden())
        || !document_has_browsing_context(runtime, handle)
}

fn document_hidden_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        rv.set_undefined();
        return;
    };
    rv.set_bool(document_is_hidden(unsafe { &*runtime_ptr }, handle));
}

fn document_visibility_state_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, args.this())
    else {
        rv.set_undefined();
        return;
    };
    let state = if document_is_hidden(unsafe { &*runtime_ptr }, handle) {
        "hidden"
    } else {
        "visible"
    };
    set_document_string_return_value(scope, &mut rv, state);
}

fn document_prerendering_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if document_receiver_runtime_and_handle(scope, args.this()).is_none() {
        rv.set_undefined();
        return;
    }
    rv.set_bool(false);
}

fn document_was_discarded_getter_function<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set_bool(false);
}

fn document_scrolling_element_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        rv.set_null();
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host().dom();
    let element = dom
        .node(handle)
        .and_then(Node::as_document)
        .and_then(|document| document.document_element_handle(dom, handle));
    set_document_node_return_value_for_receiver(scope, &mut rv, runtime_ptr, receiver, element);
}

fn document_forms_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    document_html_collection_getter(scope, args, rv, LiveCollectionQueryKind::Forms);
}

fn document_images_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    document_html_collection_getter(scope, args, rv, LiveCollectionQueryKind::Images);
}

fn document_scripts_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    document_html_collection_getter(scope, args, rv, LiveCollectionQueryKind::Scripts);
}

fn document_links_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    document_html_collection_getter(scope, args, rv, LiveCollectionQueryKind::Links);
}

fn document_anchors_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    document_html_collection_getter(scope, args, rv, LiveCollectionQueryKind::Anchors);
}

fn document_embeds_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    document_html_collection_getter(scope, args, rv, LiveCollectionQueryKind::Embeds);
}

fn document_plugins_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    document_html_collection_getter(scope, args, rv, LiveCollectionQueryKind::Embeds);
}

fn document_applets_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    document_html_collection_getter(scope, args, rv, LiveCollectionQueryKind::Applets);
}

fn document_html_collection_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    kind: LiveCollectionQueryKind,
) {
    let receiver = args.this();
    let Some((runtime_ptr, handle)) = document_receiver_runtime_and_handle(scope, receiver) else {
        throw_type_error(
            scope,
            "Document collection getter called on incompatible receiver.",
        );
        return;
    };
    let Some(receiver) = canonical_detached_node_object(scope, receiver) else {
        return;
    };
    // A WindowProxy can already target a newer realm after navigation. The
    // collection still belongs to the retained Document's own realm.
    let context =
        node_relevant_context(scope, receiver).expect("Document must have a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    let collection = collections::build_live_collection_for_node(
        scope,
        runtime_ptr,
        handle,
        CollectionKind::HtmlCollection,
        kind,
        None,
        false,
    );
    rv.set(collection.into());
}

pub(crate) fn associated_window_for_document_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let (runtime_ptr, handle) =
        node_runtime_and_handle_from_object_or_detached(scope, document).ok()?;
    if !document_has_browsing_context(unsafe { &*runtime_ptr }, handle) {
        return None;
    }
    document_associated_window_for_object(scope, runtime_ptr, handle, document)
}

fn document_default_view_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    match associated_window_for_document_receiver(scope, args.this()) {
        Some(window) => rv.set(window.into()),
        None => rv.set_null(),
    }
}

pub(crate) fn document_associated_window_for_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let runtime = unsafe { &*runtime_ptr };
    if !node_is_document(runtime, handle) {
        return None;
    }
    let backing = super::node::node_backing_object(document)?;
    if let Some(window) = get_private_value(scope, backing, DOCUMENT_ASSOCIATED_WINDOW_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        return Some(window);
    }
    if runtime.dom_host().document_handle() != handle {
        return None;
    }
    canonical_detached_node_object(scope, document)?
        .get_creation_context(scope)
        .map(|context| context.global(scope))
}

pub(crate) fn document_associated_window_for_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    let document = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .wrap_handle(scope, runtime_ptr, handle)?;
    if !document_has_browsing_context(unsafe { &*runtime_ptr }, handle) {
        return None;
    }
    document_associated_window_for_object(scope, runtime_ptr, handle, document)
}

pub(in crate::native_bridge) fn set_document_associated_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    window: v8::Local<'s, v8::Object>,
) {
    let Some(document) = super::node::node_backing_object(document) else {
        return;
    };
    set_private_value(
        scope,
        document,
        DOCUMENT_ASSOCIATED_WINDOW_SLOT,
        window.into(),
    );
}

pub(crate) fn install_document_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    let prototype = template.prototype_template(scope);
    if interface_name == "Document" {
        DocumentMetadataPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        DocumentStructurePrototypeDeclaration::initialize_prototype_template(scope, prototype);
        DocumentForwardedReflectionPrototypeDeclaration::initialize_prototype_template(
            scope, prototype,
        );
        DocumentFocusPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        DocumentViewPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        DocumentStatePrototypeDeclaration::initialize_prototype_template(scope, prototype);
        DocumentCollectionAccessorsPrototypeDeclaration::initialize_prototype_template(
            scope, prototype,
        );
        DocumentCollectionQueryPrototypeDeclaration::initialize_prototype_template(
            scope, prototype,
        );
        DocumentObsoleteMethodsPrototypeDeclaration::initialize_prototype_template(
            scope, prototype,
        );
    }
    if interface_name == "DocumentFragment" {
        DocumentFragmentGetElementByIdPrototypeDeclaration::initialize_prototype_template(
            scope, prototype,
        );
    }
    if matches!(interface_name, "DocumentFragment" | "ShadowRoot") {
        DocumentFragmentCollectionQueryPrototypeDeclaration::initialize_prototype_template(
            scope, prototype,
        );
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentGetElementByIdTemplateDeclaration {
    #[webapi(method = "getElementById", length = 1, callback = node_get_element_by_id_callback)]
    get_element_by_id: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable, signature)]
struct DocumentPrototypeMethodsDeclaration {
    #[webapi(method = "createElement", length = 1, callback = node_create_element_callback)]
    create_element: (),
    #[webapi(method = "createAttribute", length = 1, callback = node_create_attribute_callback)]
    create_attribute: (),
    #[webapi(
        method = "createAttributeNS",
        length = 2,
        callback = node_create_attribute_ns_callback
    )]
    create_attribute_ns: (),
    #[webapi(
        method = "createElementNS",
        length = 2,
        callback = node_create_element_ns_callback
    )]
    create_element_ns: (),
    #[webapi(method = "createTextNode", length = 1, callback = node_create_text_node_callback)]
    create_text_node: (),
    #[webapi(method = "createComment", length = 1, callback = node_create_comment_callback)]
    create_comment: (),
    #[webapi(
        method = "createDocumentFragment",
        length = 0,
        callback = node_create_document_fragment_callback
    )]
    create_document_fragment: (),
    #[webapi(
        method = "createProcessingInstruction",
        length = 2,
        callback = node_create_processing_instruction_callback
    )]
    create_processing_instruction: (),
    #[webapi(
        method = "createCDATASection",
        length = 1,
        callback = node_create_cdata_section_callback
    )]
    create_cdata_section: (),
    #[webapi(method = "importNode", length = 1, callback = node_import_node_callback)]
    import_node: (),
    #[webapi(method = "adoptNode", length = 1, callback = node_adopt_node_callback)]
    adopt_node: (),
    #[webapi(method, length = 0, callback = node_document_write_callback)]
    write: (),
    #[webapi(method, length = 0, callback = node_document_writeln_callback)]
    writeln: (),
    #[webapi(method, length = 0, callback = node_document_open_callback)]
    open: (),
    #[webapi(method, length = 0, callback = node_document_close_callback)]
    close: (),
    #[webapi(method = "execCommand", length = 1, callback = node_document_exec_command_callback)]
    exec_command: (),
    #[webapi(
        method = "queryCommandEnabled",
        length = 1,
        callback = node_document_query_command_enabled_callback
    )]
    query_command_enabled: (),
    #[webapi(
        method = "queryCommandIndeterm",
        length = 1,
        callback = node_document_query_command_indeterm_callback
    )]
    query_command_indeterm: (),
    #[webapi(
        method = "queryCommandState",
        length = 1,
        callback = node_document_query_command_state_callback
    )]
    query_command_state: (),
    #[webapi(
        method = "queryCommandSupported",
        length = 1,
        callback = node_document_query_command_supported_callback
    )]
    query_command_supported: (),
    #[webapi(
        method = "queryCommandValue",
        length = 1,
        callback = node_document_query_command_value_callback
    )]
    query_command_value: (),
    #[webapi(
        method = "elementFromPoint",
        length = 2,
        callback = node_document_element_from_point_callback
    )]
    element_from_point: (),
    #[webapi(
        method = "elementsFromPoint",
        length = 2,
        callback = node_document_elements_from_point_callback
    )]
    elements_from_point: (),
    #[webapi(
        method = "caretPositionFromPoint",
        length = 2,
        callback = node_document_caret_position_from_point_callback
    )]
    caret_position_from_point: (),
    #[webapi(
        method = "createNodeIterator",
        length = 1,
        callback = node_create_node_iterator_callback
    )]
    create_node_iterator: (),
    #[webapi(
        method = "createTreeWalker",
        length = 1,
        callback = node_create_tree_walker_callback
    )]
    create_tree_walker: (),
    #[webapi(
        method = "createNSResolver",
        length = 1,
        callback = node_document_create_ns_resolver_callback
    )]
    create_ns_resolver: (),
    #[webapi(method, length = 1, callback = node_document_create_expression_callback)]
    create_expression: (),
    #[webapi(method, length = 2, callback = node_document_evaluate_callback)]
    evaluate: (),
    #[webapi(
        method = "hasStorageAccess",
        length = 0,
        returns_promise,
        callback = node_document_has_storage_access_callback
    )]
    has_storage_access: (),
    #[webapi(
        method = "requestStorageAccess",
        length = 0,
        returns_promise,
        callback = node_document_request_storage_access_callback
    )]
    request_storage_access: (),
}

pub(crate) fn install_document_prototype_methods<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    DocumentGetElementByIdTemplateDeclaration::initialize_prototype_template(scope, prototype);
    DocumentPrototypeMethodsDeclaration::initialize_prototype_template(scope, prototype);
}

pub(in crate::native_bridge) fn node_document_has_storage_access_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(request) = document_storage_access_resolver(scope, &args, &mut rv, "hasStorageAccess")
    else {
        return;
    };
    let _ = moli_v8_util::js::pending::resolve(
        scope,
        request.resolver,
        v8::Boolean::new(scope, request.secure).into(),
    );
}

pub(in crate::native_bridge) fn node_document_request_storage_access_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(request) =
        document_storage_access_resolver(scope, &args, &mut rv, "requestStorageAccess")
    else {
        return;
    };
    let resolver = request.resolver;
    if !request.secure {
        reject_document_storage_access_dom_exception(
            scope,
            resolver,
            "document.requestStorageAccess() is not allowed in an insecure context.",
            "NotAllowedError",
        );
        return;
    }
    if args.length() > 0 {
        crate::context_bootstrap::request_storage_access_with_types(
            scope,
            &args,
            resolver,
            request.identity,
        );
        return;
    }
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
}

struct DocumentStorageAccess<'s> {
    resolver: v8::Local<'s, v8::PromiseResolver>,
    identity: super::WindowExecutionContextIdentity,
    secure: bool,
}

fn document_storage_access_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
    method: &'static str,
) -> Option<DocumentStorageAccess<'s>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    rv.set(resolver.get_promise(scope).into());
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        reject_document_storage_access_receiver(scope, resolver, method);
        return None;
    };
    // SAFETY: node_runtime_and_handle_from_object only returns a non-null
    // PageScriptHost pointer stored on a native bridge wrapper for this isolate.
    let runtime = unsafe { &*runtime_ptr };
    if !node_is_document(runtime, handle) {
        reject_document_storage_access_receiver(scope, resolver, method);
        return None;
    }
    // A borrowed Document method still acts on the receiver's Window.
    let Some(identity) = runtime
        .owner_dispatch_scope_for_node(handle)
        .filter(|_| runtime.document_is_fully_active(handle))
        .and_then(|owner| runtime.current_registered_window_execution_context_identity(owner))
    else {
        reject_document_storage_access_dom_exception(
            scope,
            resolver,
            "Storage access is not available for a non-fully-active document.",
            "InvalidStateError",
        );
        return None;
    };
    let secure = runtime
        .secure_context_available_for_window_execution_context_identity(identity)
        .unwrap_or(false);
    Some(DocumentStorageAccess {
        resolver,
        identity,
        secure,
    })
}

fn reject_document_storage_access_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
) {
    let message = format!("Failed to execute '{method}' on 'Document': Illegal invocation.");
    let error = v8_string(scope, &message)
        .map(|message| v8::Exception::type_error(scope, message))
        .unwrap_or_else(|| v8::undefined(scope).into());
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}

fn reject_document_storage_access_dom_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    message: &str,
    name: &str,
) {
    let error = dom_exception_value(scope, message, name);
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}
pub(super) fn normalize_namespace(namespace: Option<String>) -> Option<String> {
    match namespace.as_deref() {
        None | Some("") => None,
        Some(_) => namespace,
    }
}

fn detached_method_forward<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    helper_name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let receiver = canonical_detached_node_object(scope, args.this())?;
    let mut forwarded = Vec::with_capacity(args.length() as usize + 1);
    forwarded.push(receiver.into());
    for index in 0..args.length() {
        forwarded.push(args.get(index));
    }
    call_global_bridge_method(scope, helper_name, &forwarded).ok()
}

pub(super) fn is_html_document(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_document)
        .is_some_and(|document| document.is_html_document())
}

pub(in crate::native_bridge) use attributes::{remove_attribute_node, set_attribute_node};

/// The Document constructor creates an empty, inert document in its own realm.
pub(crate) fn new_plain_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    build_detached_document_object(scope, "plain", None, None, None)
}
