use super::*;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLSelectElement)]
struct HtmlSelectElementIndexedPropertiesDeclaration {
    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

pub(crate) fn install_html_select_element_prototype_bindings(
    scope: &mut v8::PinScope<'_, '_, ()>,
    template: v8::Local<'_, v8::FunctionTemplate>,
) {
    let proto = template.prototype_template(scope);
    HtmlSelectElementIndexedPropertiesDeclaration::initialize_prototype_template(scope, proto);
}

pub(in crate::native_bridge) const BODY_LEGACY_PROTOTYPE_ACCESSORS: &[&str] = &[
    "onload",
    "onmessageerror",
    "text",
    "link",
    "vLink",
    "aLink",
    "background",
];

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, signature)]
pub(super) struct ElementPrototypeReflectionDeclaration {
    #[webapi(
        accessor_property = "elementTiming",
        enumerable,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::ElementTiming
    )]
    element_timing: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = element_id_getter_function,
        setter = element_id_setter_function
    )]
    id: (),
    #[webapi(
        accessor_property = "className",
        enumerable,
        getter = element_class_name_getter_function,
        setter = element_class_name_setter_function
    )]
    class_name: (),
    #[webapi(accessor_property = "tagName", enumerable, getter = element_tag_name_getter_function)]
    tag_name: (),
    #[webapi(accessor_property = "localName", enumerable, getter = element_local_name_getter_function)]
    local_name: (),
    #[webapi(
        accessor_property = "namespaceURI",
        enumerable,
        getter = element_namespace_uri_getter_function
    )]
    namespace_uri: (),
    #[webapi(accessor_property, enumerable, getter = element_prefix_getter_function)]
    prefix: (),
    #[webapi(
        accessor_property = "innerHTML",
        enumerable,
        getter = node_inner_html_getter_function,
        setter = node_inner_html_setter_function
    )]
    inner_html: (),
    #[webapi(
        accessor_property = "outerHTML",
        enumerable,
        getter = node_outer_html_getter_function,
        setter = node_outer_html_setter_function
    )]
    outer_html: (),
    #[webapi(
        accessor_property = "classList",
        enumerable,
        getter = element_class_list_getter_function,
        setter = element_class_list_setter_function
    )]
    class_list: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = element_part_getter_function,
        setter = element_part_setter_function
    )]
    part: (),
    #[webapi(accessor_property, enumerable, getter = element_attributes_getter_function)]
    attributes: (),
    #[webapi(
        accessor_property = "customElementRegistry",
        enumerable,
        getter = element_custom_element_registry_getter_function
    )]
    custom_element_registry: (),
    #[webapi(method, enumerable, resolved_callback = node_scroll_to_callback, returns_promise)]
    scroll: (),
    #[webapi(method = "scrollTo", enumerable, resolved_callback = node_scroll_to_callback, returns_promise)]
    scroll_to: (),
    #[webapi(method = "scrollBy", enumerable, resolved_callback = node_scroll_by_callback, returns_promise)]
    scroll_by: (),
    #[webapi(method = "scrollIntoView", enumerable, resolved_callback = node_scroll_into_view_callback, returns_promise)]
    scroll_into_view: (),
    #[webapi(method, length = 1, enumerable, callback = node_matches_callback)]
    matches: (),
    #[webapi(
        method = "webkitMatchesSelector",
        length = 1,
        enumerable,
        callback = node_matches_callback
    )]
    webkit_matches_selector: (),
    #[webapi(
        method = "setPointerCapture",
        length = 1,
        enumerable,
        callback = node_set_pointer_capture_callback
    )]
    set_pointer_capture: (),
    #[webapi(
        method = "releasePointerCapture",
        length = 1,
        enumerable,
        callback = node_release_pointer_capture_callback
    )]
    release_pointer_capture: (),
    #[webapi(
        method = "hasPointerCapture",
        length = 1,
        enumerable,
        callback = node_has_pointer_capture_callback
    )]
    has_pointer_capture: (),
    #[webapi(
        method = "requestPointerLock",
        length = 0,
        enumerable,
        callback = super::super::pointer_lock::element_request_pointer_lock_callback,
        returns_promise
    )]
    request_pointer_lock: (),
    #[webapi(
        method = "requestFullscreen",
        length = 0,
        enumerable,
        callback = super::super::fullscreen::request_fullscreen,
        returns_promise
    )]
    request_fullscreen: (),
    #[webapi(accessor_property = "shadowRoot", enumerable, getter = element_shadow_root_getter_function)]
    shadow_root: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_slot_getter_function,
        setter = node_slot_setter_function
    )]
    slot: (),
    #[webapi(accessor_property = "assignedSlot", enumerable, getter = slot_assigned_slot_getter_function)]
    assigned_slot: (),
    #[webapi(
        method = "attachShadow",
        length = 1,
        enumerable,
        callback = element_attach_shadow_callback
    )]
    attach_shadow: (),
    #[webapi(method = "getHTML", enumerable, callback = node_get_html_callback)]
    get_html: (),
    #[webapi(method = "setHTMLUnsafe", enumerable, length = 1, callback = node_set_html_unsafe_callback)]
    set_html_unsafe: (),
    #[webapi(method = "setHTML", length = 1, enumerable, callback = node_set_html_callback)]
    set_html: (),
    #[webapi(method = "streamHTML", length = 0, enumerable, callback = stream_html)]
    stream_html: (),
    #[webapi(method = "streamHTMLUnsafe", length = 0, enumerable, callback = stream_html_unsafe)]
    stream_html_unsafe: (),
    #[webapi(method = "streamAppendHTML", length = 0, enumerable, callback = stream_append_html)]
    stream_append_html: (),
    #[webapi(method = "streamAppendHTMLUnsafe", length = 0, enumerable, callback = stream_append_html_unsafe)]
    stream_append_html_unsafe: (),
    #[webapi(method = "streamPrependHTML", length = 0, enumerable, callback = stream_prepend_html)]
    stream_prepend_html: (),
    #[webapi(method = "streamPrependHTMLUnsafe", length = 0, enumerable, callback = stream_prepend_html_unsafe)]
    stream_prepend_html_unsafe: (),
    #[webapi(method = "streamBeforeHTML", length = 0, enumerable, callback = stream_before_html)]
    stream_before_html: (),
    #[webapi(method = "streamBeforeHTMLUnsafe", length = 0, enumerable, callback = stream_before_html_unsafe)]
    stream_before_html_unsafe: (),
    #[webapi(method = "streamAfterHTML", length = 0, enumerable, callback = stream_after_html)]
    stream_after_html: (),
    #[webapi(method = "streamAfterHTMLUnsafe", length = 0, enumerable, callback = stream_after_html_unsafe)]
    stream_after_html_unsafe: (),
    #[webapi(method = "streamReplaceWithHTML", length = 0, enumerable, callback = stream_replace_with_html)]
    stream_replace_with_html: (),
    #[webapi(method = "streamReplaceWithHTMLUnsafe", length = 0, enumerable, callback = stream_replace_with_html_unsafe)]
    stream_replace_with_html_unsafe: (),
    #[webapi(method = "appendHTML", length = 1, enumerable, callback = node_append_html_callback)]
    append_html: (),
    #[webapi(
        method = "appendHTMLUnsafe",
        length = 1,
        enumerable, callback = node_append_html_unsafe_callback
    )]
    append_html_unsafe: (),
    #[webapi(method = "prependHTML", length = 1, enumerable, callback = node_prepend_html_callback)]
    prepend_html: (),
    #[webapi(
        method = "prependHTMLUnsafe",
        length = 1,
        enumerable, callback = node_prepend_html_unsafe_callback
    )]
    prepend_html_unsafe: (),
    #[webapi(method = "beforeHTML", length = 1, enumerable, callback = node_before_html_callback)]
    before_html: (),
    #[webapi(
        method = "beforeHTMLUnsafe",
        length = 1,
        enumerable, callback = node_before_html_unsafe_callback
    )]
    before_html_unsafe: (),
    #[webapi(method = "afterHTML", length = 1, enumerable, callback = node_after_html_callback)]
    after_html: (),
    #[webapi(
        method = "afterHTMLUnsafe",
        length = 1,
        enumerable, callback = node_after_html_unsafe_callback
    )]
    after_html_unsafe: (),
    #[webapi(method = "replaceWithHTML", length = 1, enumerable, callback = node_replace_with_html_callback)]
    replace_with_html: (),
    #[webapi(
        method = "replaceWithHTMLUnsafe",
        length = 1,
        enumerable, callback = node_replace_with_html_unsafe_callback
    )]
    replace_with_html_unsafe: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, signature)]
pub(super) struct ElementPrototypeQueryAndAttributeMethodsDeclaration {
    #[webapi(
        accessor_property = "onsearch",
        enumerable,
        getter = node_event_handler_getter_function,
        setter = node_event_handler_setter_function,
        data = v8str(scope, "onsearch")
    )]
    onsearch: (),
    #[webapi(
        method,
        length = 0,
        enumerable,
        callback = node_get_bounding_client_rect_callback
    )]
    get_bounding_client_rect: (),
    #[webapi(
        method,
        length = 0,
        enumerable,
        callback = node_get_client_rects_callback
    )]
    get_client_rects: (),
    #[webapi(method, length = 1, enumerable, callback = node_has_attribute_callback)]
    has_attribute: (),
    #[webapi(
        method = "hasAttributeNS",
        length = 2,
        enumerable,
        callback = node_has_attribute_ns_callback
    )]
    has_attribute_ns: (),
    #[webapi(method, length = 1, enumerable, callback = node_get_attribute_callback)]
    get_attribute: (),
    #[webapi(
        method = "getAttributeNS",
        length = 2,
        enumerable,
        callback = node_get_attribute_ns_callback
    )]
    get_attribute_ns: (),
    #[webapi(method, length = 2, enumerable, callback = node_set_attribute_callback)]
    set_attribute: (),
    #[webapi(
        method = "setAttributeNS",
        length = 3,
        enumerable,
        callback = node_set_attribute_ns_callback
    )]
    set_attribute_ns: (),
    #[webapi(method, length = 1, enumerable, callback = node_remove_attribute_callback)]
    remove_attribute: (),
    #[webapi(
        method = "removeAttributeNS",
        length = 2,
        enumerable,
        callback = node_remove_attribute_ns_callback
    )]
    remove_attribute_ns: (),
    #[webapi(method, length = 1, enumerable, callback = node_closest_callback)]
    closest: (),
    #[webapi(
        method,
        length = 1,
        enumerable,
        callback = node_get_elements_by_tag_name_callback
    )]
    get_elements_by_tag_name: (),
    #[webapi(
        method = "getElementsByTagNameNS",
        length = 2,
        enumerable,
        callback = node_get_elements_by_tag_name_ns_callback
    )]
    get_elements_by_tag_name_ns: (),
    #[webapi(
        method,
        length = 1,
        enumerable,
        callback = node_get_elements_by_class_name_callback
    )]
    get_elements_by_class_name: (),
    #[webapi(method, length = 1, callback = node_get_elements_by_name_callback)]
    get_elements_by_name: (),
    #[webapi(
        method,
        length = 0,
        enumerable,
        callback = node_get_attribute_names_callback
    )]
    get_attribute_names: (),
    #[webapi(method, length = 0, enumerable, callback = node_has_attributes_callback)]
    has_attributes: (),
    #[webapi(method, length = 1, enumerable, callback = node_toggle_attribute_callback)]
    toggle_attribute: (),
    #[webapi(
        method = "checkVisibility",
        length = 0,
        enumerable,
        callback = node_check_visibility_callback
    )]
    check_visibility: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, enumerable, signature)]
pub(super) struct ExtendedElementPrototypeMethodsDeclaration {
    #[webapi(
        accessor_property = "onbeforecopy",
        enumerable,
        getter = node_event_handler_getter_function,
        setter = node_event_handler_setter_function,
        data = v8str(scope, "onbeforecopy")
    )]
    onbeforecopy: (),
    #[webapi(
        accessor_property = "onbeforecut",
        enumerable,
        getter = node_event_handler_getter_function,
        setter = node_event_handler_setter_function,
        data = v8str(scope, "onbeforecut")
    )]
    onbeforecut: (),
    #[webapi(
        accessor_property = "onbeforepaste",
        enumerable,
        getter = node_event_handler_getter_function,
        setter = node_event_handler_setter_function,
        data = v8str(scope, "onbeforepaste")
    )]
    onbeforepaste: (),
    #[webapi(method, length = 1, callback = node_get_attribute_node_callback)]
    get_attribute_node: (),
    #[webapi(
        method = "getAttributeNodeNS",
        length = 2,
        callback = node_get_attribute_node_ns_callback
    )]
    get_attribute_node_ns: (),
    #[webapi(method, length = 1, callback = node_set_attribute_node_callback)]
    set_attribute_node: (),
    #[webapi(
        method = "setAttributeNodeNS",
        length = 1,
        callback = node_set_attribute_node_callback
    )]
    set_attribute_node_ns: (),
    #[webapi(method, length = 1, callback = node_remove_attribute_node_callback)]
    remove_attribute_node: (),
    #[webapi(method, length = 2, callback = node_insert_adjacent_element_callback)]
    insert_adjacent_element: (),
    #[webapi(method, length = 2, callback = node_insert_adjacent_text_callback)]
    insert_adjacent_text: (),
    #[webapi(
        method = "insertAdjacentHTML",
        length = 2,
        callback = node_insert_adjacent_html_callback
    )]
    insert_adjacent_html: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, signature)]
pub(super) struct ElementGeometryPrototypeDeclaration {
    #[webapi(
        accessor_property = "currentCSSZoom",
        enumerable,
        getter = node_current_css_zoom_getter_function
    )]
    current_css_zoom: (),
    #[webapi(
        accessor_property = "clientWidth",
        enumerable,
        getter = node_client_width_getter_function
    )]
    client_width: (),
    #[webapi(
        accessor_property = "clientHeight",
        enumerable,
        getter = node_client_height_getter_function
    )]
    client_height: (),
    #[webapi(
        accessor_property = "clientTop",
        enumerable,
        getter = node_client_top_getter_function
    )]
    client_top: (),
    #[webapi(
        accessor_property = "clientLeft",
        enumerable,
        getter = node_client_left_getter_function
    )]
    client_left: (),
    #[webapi(
        accessor_property = "scrollWidth",
        enumerable,
        getter = node_scroll_width_getter_function
    )]
    scroll_width: (),
    #[webapi(
        accessor_property = "scrollHeight",
        enumerable,
        getter = node_scroll_height_getter_function
    )]
    scroll_height: (),
    #[webapi(
        accessor_property = "scrollTop",
        enumerable,
        getter = node_scroll_top_getter_function,
        setter = node_scroll_top_setter_function
    )]
    scroll_top: (),
    #[webapi(
        accessor_property = "scrollLeft",
        enumerable,
        getter = node_scroll_left_getter_function,
        setter = node_scroll_left_setter_function
    )]
    scroll_left: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLElement, signature)]
pub(super) struct HtmlElementGeometryPrototypeDeclaration {
    #[webapi(
        accessor_property = "offsetWidth",
        enumerable,
        getter = node_offset_width_getter_function
    )]
    offset_width: (),
    #[webapi(
        accessor_property = "offsetHeight",
        enumerable,
        getter = node_offset_height_getter_function
    )]
    offset_height: (),
    #[webapi(
        accessor_property = "offsetParent",
        enumerable,
        getter = node_offset_parent_getter_function
    )]
    offset_parent: (),
    #[webapi(
        accessor_property = "offsetTop",
        enumerable,
        getter = node_offset_top_getter_function
    )]
    offset_top: (),
    #[webapi(
        accessor_property = "offsetLeft",
        enumerable,
        getter = node_offset_left_getter_function
    )]
    offset_left: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, enumerable, signature)]
pub(super) struct ElementAriaStringReflectionDeclaration {
    #[webapi(
        accessor_property,
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "role")
    )]
    role: (),
    #[webapi(
        accessor_property = "ariaAtomic",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-atomic")
    )]
    aria_atomic: (),
    #[webapi(
        accessor_property = "ariaAutoComplete",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-autocomplete")
    )]
    aria_auto_complete: (),
    #[webapi(
        accessor_property = "ariaBrailleLabel",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-braillelabel")
    )]
    aria_braille_label: (),
    #[webapi(
        accessor_property = "ariaBrailleRoleDescription",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-brailleroledescription")
    )]
    aria_braille_role_description: (),
    #[webapi(
        accessor_property = "ariaBusy",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-busy")
    )]
    aria_busy: (),
    #[webapi(
        accessor_property = "ariaChecked",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-checked")
    )]
    aria_checked: (),
    #[webapi(
        accessor_property = "ariaColCount",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-colcount")
    )]
    aria_col_count: (),
    #[webapi(
        accessor_property = "ariaColIndex",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-colindex")
    )]
    aria_col_index: (),
    #[webapi(
        accessor_property = "ariaColIndexText",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-colindextext")
    )]
    aria_col_index_text: (),
    #[webapi(
        accessor_property = "ariaColSpan",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-colspan")
    )]
    aria_col_span: (),
    #[webapi(
        accessor_property = "ariaCurrent",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-current")
    )]
    aria_current: (),
    #[webapi(
        accessor_property = "ariaDescription",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-description")
    )]
    aria_description: (),
    #[webapi(
        accessor_property = "ariaDisabled",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-disabled")
    )]
    aria_disabled: (),
    #[webapi(
        accessor_property = "ariaExpanded",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-expanded")
    )]
    aria_expanded: (),
    #[webapi(
        accessor_property = "ariaHasPopup",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-haspopup")
    )]
    aria_has_popup: (),
    #[webapi(
        accessor_property = "ariaHidden",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-hidden")
    )]
    aria_hidden: (),
    #[webapi(
        accessor_property = "ariaInvalid",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-invalid")
    )]
    aria_invalid: (),
    #[webapi(
        accessor_property = "ariaKeyShortcuts",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-keyshortcuts")
    )]
    aria_key_shortcuts: (),
    #[webapi(
        accessor_property = "ariaLabel",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-label")
    )]
    aria_label: (),
    #[webapi(
        accessor_property = "ariaLevel",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-level")
    )]
    aria_level: (),
    #[webapi(
        accessor_property = "ariaLive",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-live")
    )]
    aria_live: (),
    #[webapi(
        accessor_property = "ariaModal",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-modal")
    )]
    aria_modal: (),
    #[webapi(
        accessor_property = "ariaMultiLine",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-multiline")
    )]
    aria_multi_line: (),
    #[webapi(
        accessor_property = "ariaMultiSelectable",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-multiselectable")
    )]
    aria_multi_selectable: (),
    #[webapi(
        accessor_property = "ariaOrientation",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-orientation")
    )]
    aria_orientation: (),
    #[webapi(
        accessor_property = "ariaPlaceholder",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-placeholder")
    )]
    aria_placeholder: (),
    #[webapi(
        accessor_property = "ariaPosInSet",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-posinset")
    )]
    aria_pos_in_set: (),
    #[webapi(
        accessor_property = "ariaPressed",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-pressed")
    )]
    aria_pressed: (),
    #[webapi(
        accessor_property = "ariaReadOnly",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-readonly")
    )]
    aria_read_only: (),
    #[webapi(
        accessor_property = "ariaRelevant",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-relevant")
    )]
    aria_relevant: (),
    #[webapi(
        accessor_property = "ariaRequired",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-required")
    )]
    aria_required: (),
    #[webapi(
        accessor_property = "ariaRoleDescription",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-roledescription")
    )]
    aria_role_description: (),
    #[webapi(
        accessor_property = "ariaRowCount",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-rowcount")
    )]
    aria_row_count: (),
    #[webapi(
        accessor_property = "ariaRowIndex",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-rowindex")
    )]
    aria_row_index: (),
    #[webapi(
        accessor_property = "ariaRowIndexText",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-rowindextext")
    )]
    aria_row_index_text: (),
    #[webapi(
        accessor_property = "ariaRowSpan",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-rowspan")
    )]
    aria_row_span: (),
    #[webapi(
        accessor_property = "ariaSelected",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-selected")
    )]
    aria_selected: (),
    #[webapi(
        accessor_property = "ariaSetSize",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-setsize")
    )]
    aria_set_size: (),
    #[webapi(
        accessor_property = "ariaSort",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-sort")
    )]
    aria_sort: (),
    #[webapi(
        accessor_property = "ariaValueMax",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-valuemax")
    )]
    aria_value_max: (),
    #[webapi(
        accessor_property = "ariaValueMin",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-valuemin")
    )]
    aria_value_min: (),
    #[webapi(
        accessor_property = "ariaValueNow",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-valuenow")
    )]
    aria_value_now: (),
    #[webapi(
        accessor_property = "ariaValueText",
        getter = aria_attribute_getter_callback,
        setter = aria_string_attribute_setter_callback,
        data = v8str(scope, "aria-valuetext")
    )]
    aria_value_text: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, enumerable, signature)]
pub(super) struct ElementAriaElementReflectionDeclaration {
    #[webapi(
        accessor_property = "ariaActiveDescendantElement",
        getter = aria_element_reference_attribute_getter_callback,
        setter = aria_element_reference_attribute_setter_callback,
        data = v8str(scope, "aria-activedescendant")
    )]
    aria_active_descendant_element: (),
    #[webapi(
        accessor_property = "ariaControlsElements",
        getter = aria_element_reference_attribute_getter_callback,
        setter = aria_element_reference_attribute_setter_callback,
        data = v8str(scope, "aria-controls")
    )]
    aria_controls_elements: (),
    #[webapi(
        accessor_property = "ariaDescribedByElements",
        getter = aria_element_reference_attribute_getter_callback,
        setter = aria_element_reference_attribute_setter_callback,
        data = v8str(scope, "aria-describedby")
    )]
    aria_described_by_elements: (),
    #[webapi(
        accessor_property = "ariaDetailsElements",
        getter = aria_element_reference_attribute_getter_callback,
        setter = aria_element_reference_attribute_setter_callback,
        data = v8str(scope, "aria-details")
    )]
    aria_details_elements: (),
    #[webapi(
        accessor_property = "ariaErrorMessageElements",
        getter = aria_element_reference_attribute_getter_callback,
        setter = aria_element_reference_attribute_setter_callback,
        data = v8str(scope, "aria-errormessage")
    )]
    aria_error_message_elements: (),
    #[webapi(
        accessor_property = "ariaFlowToElements",
        getter = aria_element_reference_attribute_getter_callback,
        setter = aria_element_reference_attribute_setter_callback,
        data = v8str(scope, "aria-flowto")
    )]
    aria_flow_to_elements: (),
    #[webapi(
        accessor_property = "ariaLabelledByElements",
        getter = aria_element_reference_attribute_getter_callback,
        setter = aria_element_reference_attribute_setter_callback,
        data = v8str(scope, "aria-labelledby")
    )]
    aria_labelled_by_elements: (),
    #[webapi(
        accessor_property = "ariaOwnsElements",
        getter = aria_element_reference_attribute_getter_callback,
        setter = aria_element_reference_attribute_setter_callback,
        data = v8str(scope, "aria-owns")
    )]
    aria_owns_elements: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, signature)]
pub(super) struct DocumentCustomElementRegistryPrototypeDeclaration {
    #[webapi(
        accessor_property = "customElementRegistry",
        enumerable,
        getter = element_custom_element_registry_getter_function
    )]
    custom_element_registry: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Element, signature)]
pub(super) struct ElementStylePrototypeDeclaration {
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_style_getter_function,
        setter = node_style_setter_function
    )]
    style: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLElement, signature)]
pub(super) struct HtmlElementStandardPrototypeDeclaration {
    #[webapi(
        accessor_property = "htmlCustomElementRegistry",
        enumerable,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::HtmlCustomElementRegistry
    )]
    html_custom_element_registry: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_title_getter_function,
        setter = node_title_setter_function
    )]
    title: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_lang_getter_function,
        setter = node_lang_setter_function
    )]
    lang: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_autocapitalize_getter_function,
        setter = node_autocapitalize_setter_function
    )]
    autocapitalize: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_autocorrect_getter_function,
        setter = node_autocorrect_setter_function
    )]
    autocorrect: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_translate_getter_function,
        setter = node_translate_setter_function
    )]
    translate: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_dir_getter_function,
        setter = node_dir_setter_function
    )]
    dir: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_hidden_getter_function,
        setter = node_hidden_setter_function
    )]
    hidden: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_inert_getter_function,
        setter = node_inert_setter_function
    )]
    inert: (),
    #[webapi(
        accessor_property = "focusGroupRow",
        enumerable,
        getter = global_attributes::focus_group_row_getter,
        setter = global_attributes::focus_group_row_setter
    )]
    focus_group_row: (),
    #[webapi(
        accessor_property = "accessKey",
        enumerable,
        getter = node_access_key_getter_function,
        setter = node_access_key_setter_function
    )]
    access_key: (),
    #[webapi(
        accessor_property = "accessKeyLabel",
        enumerable,
        getter = node_access_key_label_getter_function
    )]
    access_key_label: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_draggable_getter_function,
        setter = node_draggable_setter_function
    )]
    draggable: (),
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_spellcheck_getter_function,
        setter = node_spellcheck_setter_function
    )]
    spellcheck: (),
    #[webapi(
        accessor_property = "writingSuggestions",
        enumerable,
        getter = node_writing_suggestions_getter_function,
        setter = node_writing_suggestions_setter_function
    )]
    writing_suggestions: (),
    #[webapi(
        accessor_property = "contentEditable",
        enumerable,
        getter = node_content_editable_getter_function,
        setter = node_content_editable_setter_function
    )]
    content_editable: (),
    #[webapi(
        accessor_property = "enterKeyHint",
        enumerable,
        getter = node_enter_key_hint_getter_function,
        setter = node_enter_key_hint_setter_function
    )]
    enter_key_hint: (),
    #[webapi(
        accessor_property = "virtualKeyboardPolicy",
        enumerable,
        getter = global_attributes::virtual_keyboard_policy_getter,
        setter = global_attributes::virtual_keyboard_policy_setter
    )]
    virtual_keyboard_policy: (),
    #[webapi(
        accessor_property = "isContentEditable",
        enumerable,
        getter = node_is_content_editable_getter_function
    )]
    is_content_editable: (),
    #[webapi(
        accessor_property = "inputMode",
        enumerable,
        getter = node_input_mode_getter_function,
        setter = node_input_mode_setter_function
    )]
    input_mode: (),
    #[webapi(
        accessor_property = "innerText",
        enumerable,
        getter = node_inner_text_getter_function,
        setter = node_inner_text_setter_function
    )]
    inner_text: (),
    #[webapi(
        accessor_property = "outerText",
        enumerable,
        getter = node_outer_text_getter_function,
        setter = node_outer_text_setter_function
    )]
    outer_text: (),
    #[webapi(method = "attachInternals", enumerable, callback = element_attach_internals_callback)]
    attach_internals: (),
    #[webapi(
        accessor_property = "headingOffset",
        enumerable,
        getter = element_heading_offset_getter_function,
        setter = element_heading_offset_setter_function
    )]
    heading_offset: (),
    #[webapi(
        accessor_property = "headingReset",
        enumerable,
        getter = element_heading_reset_getter_function,
        setter = element_heading_reset_setter_function
    )]
    heading_reset: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLElement, signature)]
pub(super) struct HtmlElementActionPrototypeDeclaration {
    #[webapi(method, length = 0, enumerable, callback = node_focus_callback)]
    focus: (),
    #[webapi(method, length = 0, enumerable, callback = node_blur_callback)]
    blur: (),
    #[webapi(method, length = 0, enumerable, callback = node_click_callback)]
    click: (),
    #[webapi(method, length = 0, enumerable, callback = node_show_popover_callback)]
    show_popover: (),
    #[webapi(method, length = 0, enumerable, callback = node_hide_popover_callback)]
    hide_popover: (),
    #[webapi(method, length = 0, enumerable, callback = node_toggle_popover_callback)]
    toggle_popover: (),
    #[webapi(
        method,
        length = 0,
        callback = node_scroll_into_view_if_needed_callback
    )]
    scroll_into_view_if_needed: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::SVGElement, signature)]
pub(super) struct SvgElementFocusPrototypeDeclaration {
    #[webapi(method, length = 0, enumerable, callback = node_focus_callback)]
    focus: (),
    #[webapi(method, length = 0, enumerable, callback = node_blur_callback)]
    blur: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::MathMLElement, signature)]
pub(super) struct MathMlElementFocusPrototypeDeclaration {
    #[webapi(method, length = 0, enumerable, callback = node_focus_callback)]
    focus: (),
    #[webapi(method, length = 0, enumerable, callback = node_blur_callback)]
    blur: (),
}

macro_rules! declare_foreign_attributes {
    ($($declaration:ident => $owner:ident),+ $(,)?) => {
        $(
            #[derive(WebApiFunctionTemplate)]
            #[webapi(interface = web_api_interfaces::$owner, signature)]
            pub(super) struct $declaration {
                #[webapi(
                    accessor_property,
                    enumerable,
                    getter = node_style_getter_function,
                    setter = node_style_setter_function
                )]
                style: (),
                #[webapi(accessor_property, enumerable, getter = node_dataset_getter_function)]
                dataset: (),
                #[webapi(
                    accessor_property,
                    enumerable,
                    getter = node_nonce_getter_function,
                    setter = node_nonce_setter_function
                )]
                nonce: (),
                #[webapi(
                    accessor_property = "focusGroup",
                    enumerable,
                    getter = node_focus_group_getter_function,
                    setter = node_focus_group_setter_function
                )]
                focus_group: (),
                #[webapi(
                    accessor_property = "focusGroupStart",
                    enumerable,
                    getter = node_focus_group_start_getter_function,
                    setter = node_focus_group_start_setter_function
                )]
                focus_group_start: (),
                #[webapi(
                    accessor_property,
                    enumerable,
                    getter = node_autofocus_getter_function,
                    setter = node_autofocus_setter_function
                )]
                autofocus: (),
                #[webapi(
                    accessor_property = "tabIndex",
                    enumerable,
                    getter = node_tab_index_getter_function,
                    setter = node_tab_index_setter_function
                )]
                tab_index: (),
            }
        )+
    };
}

declare_foreign_attributes! {
    HtmlSharedAttributes => HTMLElement,
    SvgSharedAttributes => SVGElement,
    MathMlSharedAttributes => MathMLElement,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLElement, signature)]
pub(super) struct HtmlElementPopoverPrototypeDeclaration {
    #[webapi(
        accessor_property,
        enumerable,
        getter = node_popover_getter_function,
        setter = node_popover_setter_function
    )]
    popover: (),
}

pub(super) fn install_shared_html_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    interface: &str,
) {
    macro_rules! bind_attribute {
        ($prop:ident, $getter:ident, $setter:ident, $(($owner:ident, $data:ident)),+ $(,)?) => {
            match interface {
                $(stringify!($owner) => {
                    #[derive(WebApiFunctionTemplate)]
                    #[webapi(interface = web_api_interfaces::$owner, enumerable, signature)]
                    struct Reflection {
                        #[webapi(
                            accessor_property,
                            getter = $getter,
                            setter = $setter,
                            setter_data = ElementReflectionInterface::$data
                        )]
                        $prop: (),
                    }
                    Reflection::initialize_prototype_template(scope, prototype);
                })+
                _ => {}
            }
        };
    }
    bind_attribute!(
        align,
        html_align_getter_function,
        html_align_setter_function,
        (HTMLDivElement, HtmlDivElement),
        (HTMLHeadingElement, HtmlHeadingElement),
        (HTMLParagraphElement, HtmlParagraphElement),
        (HTMLHRElement, HtmlHrElement),
        (HTMLImageElement, HtmlImageElement),
        (HTMLObjectElement, HtmlObjectElement),
        (HTMLIFrameElement, HtmlIFrameElement),
        (HTMLEmbedElement, HtmlEmbedElement),
        (HTMLLegendElement, HtmlLegendElement),
        (HTMLTableCaptionElement, HtmlTableCaptionElement),
        (HTMLTableElement, HtmlTableElement),
        (HTMLTableSectionElement, HtmlTableSectionElement),
        (HTMLTableRowElement, HtmlTableRowElement),
        (HTMLTableColElement, HtmlTableColElement),
        (HTMLTableCellElement, HtmlTableCellElement),
        (HTMLInputElement, HtmlInputElement),
    );
    bind_attribute!(
        name,
        html_name_getter_function,
        html_name_setter_function,
        (HTMLAnchorElement, HtmlAnchorElement),
        (HTMLButtonElement, HtmlButtonElement),
        (HTMLDetailsElement, HtmlDetailsElement),
        (HTMLEmbedElement, HtmlEmbedElement),
        (HTMLFieldSetElement, HtmlFieldSetElement),
        (HTMLRangeGroupElement, HtmlRangeGroupElement),
        (HTMLFrameElement, HtmlFrameElement),
        (HTMLIFrameElement, HtmlIFrameElement),
        (HTMLImageElement, HtmlImageElement),
        (HTMLInputElement, HtmlInputElement),
        (HTMLMapElement, HtmlMapElement),
        (HTMLMetaElement, HtmlMetaElement),
        (HTMLObjectElement, HtmlObjectElement),
        (HTMLOutputElement, HtmlOutputElement),
        (HTMLParamElement, HtmlParamElement),
        (HTMLSelectElement, HtmlSelectElement),
        (HTMLTextAreaElement, HtmlTextAreaElement),
    );
    macro_rules! compact {
        ($($owner:ident),+ $(,)?) => {
            match interface {
                $(stringify!($owner) => {
                    #[derive(WebApiFunctionTemplate)]
                    #[webapi(interface = web_api_interfaces::$owner, enumerable, signature)]
                    struct Compact {
                        #[webapi(accessor_property, getter = html_compact_getter_function, setter = html_compact_setter_function)]
                        compact: (),
                    }
                    Compact::initialize_prototype_template(scope, prototype);
                })+
                _ => {}
            }
        };
    }
    compact!(
        HTMLDirectoryElement,
        HTMLDListElement,
        HTMLMenuElement,
        HTMLOListElement,
        HTMLUListElement
    );
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLLIElement, enumerable, signature)]
pub(super) struct HtmlLiElementValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = li_value_getter_function,
        setter = li_value_setter_function
    )]
    value: (),
    #[webapi(
        accessor_property,
        getter = html_type_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::LiType
    )]
    r#type: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLOListElement, enumerable, signature)]
pub(super) struct HtmlOListElementPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = ol_start_getter_function,
        setter = ol_start_setter_function
    )]
    start: (),
    #[webapi(
        accessor_property,
        getter = ol_reversed_getter_function,
        setter = ol_reversed_setter_function
    )]
    reversed: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::OlType
    )]
    r#type: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLUListElement, enumerable, signature)]
pub(super) struct HtmlUListElementPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = html_type_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::UlType
    )]
    r#type: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLBodyElement, enumerable, signature)]
pub(super) struct HtmlBodyElementLegacyPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = null_to_empty_dom_string_reflection_getter_function,
        setter = null_to_empty_dom_string_reflection_setter_function,
        data = NullToEmptyDomStringReflection::BodyText
    )]
    text: (),
    #[webapi(
        accessor_property,
        getter = null_to_empty_dom_string_reflection_getter_function,
        setter = null_to_empty_dom_string_reflection_setter_function,
        data = NullToEmptyDomStringReflection::BodyLink
    )]
    link: (),
    #[webapi(
        accessor_property = "vLink",
        getter = null_to_empty_dom_string_reflection_getter_function,
        setter = null_to_empty_dom_string_reflection_setter_function,
        data = NullToEmptyDomStringReflection::BodyVLink
    )]
    v_link: (),
    #[webapi(
        accessor_property = "aLink",
        getter = null_to_empty_dom_string_reflection_getter_function,
        setter = null_to_empty_dom_string_reflection_setter_function,
        data = NullToEmptyDomStringReflection::BodyALink
    )]
    a_link: (),
    #[webapi(
        accessor_property,
        getter = body_background_getter_function,
        setter = body_background_setter_function
    )]
    background: (),
    #[webapi(
        accessor_property = "bgColor",
        getter = html_bg_color_getter_function,
        setter = null_to_empty_dom_string_reflection_setter_function,
        setter_data = NullToEmptyDomStringReflection::BodyBgColor
    )]
    bg_color: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLFrameSetElement, enumerable, signature)]
pub(super) struct HtmlFrameSetElementLegacyPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::FrameSetCols
    )]
    cols: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::FrameSetRows
    )]
    rows: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLHRElement, enumerable, signature)]
pub(super) struct HtmlHrElementLegacyPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = html_size_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::HrSize
    )]
    size: (),
    #[webapi(
        accessor_property,
        getter = html_width_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::HrWidth
    )]
    width: (),
    #[webapi(
        accessor_property = "noShade",
        getter = html_no_shade_getter_function,
        setter = html_no_shade_setter_function
    )]
    no_shade: (),
    #[webapi(
        accessor_property,
        getter = html_color_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::HrColor
    )]
    color: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLFontElement, enumerable, signature)]
pub(super) struct HtmlFontElementLegacyPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::FontFace
    )]
    face: (),
    #[webapi(
        accessor_property,
        getter = html_size_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::FontSize
    )]
    size: (),
    #[webapi(
        accessor_property,
        getter = html_color_getter_function,
        setter = null_to_empty_dom_string_reflection_setter_function,
        setter_data = NullToEmptyDomStringReflection::FontColor
    )]
    color: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLMapElement, enumerable, signature)]
pub(super) struct HtmlMapElementPrototypeDeclaration {
    #[webapi(accessor_property, getter = super::query::map_areas_getter_function)]
    areas: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLMarqueeElement, enumerable, signature)]
pub(super) struct HtmlMarqueeElementLegacyPrototypeDeclaration {
    #[webapi(
        accessor_property = "direction",
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::MarqueeDirection
    )]
    direction: (),
    #[webapi(
        accessor_property = "behavior",
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::MarqueeBehavior
    )]
    behavior: (),
    #[webapi(
        accessor_property = "trueSpeed",
        getter = html_true_speed_getter_function,
        setter = html_true_speed_setter_function
    )]
    true_speed: (),
    #[webapi(
        accessor_property = "loop",
        getter = marquee_loop_getter_function,
        setter = marquee_loop_setter_function
    )]
    loop_: (),
    #[webapi(
        accessor_property = "scrollAmount",
        getter = marquee_scroll_amount_getter_function,
        setter = marquee_scroll_amount_setter_function
    )]
    scroll_amount: (),
    #[webapi(
        accessor_property = "scrollDelay",
        getter = marquee_scroll_delay_getter_function,
        setter = marquee_scroll_delay_setter_function
    )]
    scroll_delay: (),
    #[webapi(
        accessor_property,
        getter = html_height_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::MarqueeHeight
    )]
    height: (),
    #[webapi(
        accessor_property,
        getter = html_width_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::MarqueeWidth
    )]
    width: (),
    #[webapi(
        accessor_property = "bgColor",
        getter = html_bg_color_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::MarqueeBgColor
    )]
    bg_color: (),
    #[webapi(
        accessor_property,
        getter = html_hspace_getter_function,
        setter = unsigned_long_reflection_setter_function,
        setter_data = UnsignedLongReflection::MarqueeHspace
    )]
    hspace: (),
    #[webapi(
        accessor_property,
        getter = html_vspace_getter_function,
        setter = unsigned_long_reflection_setter_function,
        setter_data = UnsignedLongReflection::MarqueeVspace
    )]
    vspace: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLTableElement, enumerable, signature)]
pub(super) struct HtmlTableElementPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = html_width_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::TableWidth
    )]
    width: (),
    #[webapi(
        accessor_property = "bgColor",
        getter = html_bg_color_getter_function,
        setter = null_to_empty_dom_string_reflection_setter_function,
        setter_data = NullToEmptyDomStringReflection::TableBgColor
    )]
    bg_color: (),
    #[webapi(
        accessor_property,
        getter = html_border_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::TableBorder
    )]
    border: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::TableFrame
    )]
    frame: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::TableRules
    )]
    rules: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::TableSummary
    )]
    summary: (),
    #[webapi(
        accessor_property = "cellPadding",
        getter = null_to_empty_dom_string_reflection_getter_function,
        setter = null_to_empty_dom_string_reflection_setter_function,
        data = NullToEmptyDomStringReflection::TableCellPadding
    )]
    cell_padding: (),
    #[webapi(
        accessor_property = "cellSpacing",
        getter = null_to_empty_dom_string_reflection_getter_function,
        setter = null_to_empty_dom_string_reflection_setter_function,
        data = NullToEmptyDomStringReflection::TableCellSpacing
    )]
    cell_spacing: (),
    #[webapi(
        accessor_property,
        getter = table_caption_getter_function,
        setter = table_caption_setter_function
    )]
    caption: (),
    #[webapi(
        accessor_property = "tHead",
        getter = table_t_head_getter_function,
        setter = table_t_head_setter_function
    )]
    t_head: (),
    #[webapi(
        accessor_property = "tFoot",
        getter = table_t_foot_getter_function,
        setter = table_t_foot_setter_function
    )]
    t_foot: (),
    #[webapi(accessor_property, getter = table_rows_getter_function)]
    rows: (),
    #[webapi(accessor_property = "tBodies", getter = table_t_bodies_getter_function)]
    t_bodies: (),
    #[webapi(method = "createCaption", callback = table_create_caption_callback)]
    create_caption: (),
    #[webapi(method = "deleteCaption", callback = table_delete_caption_callback)]
    delete_caption: (),
    #[webapi(method = "createTHead", callback = table_create_t_head_callback)]
    create_t_head: (),
    #[webapi(method = "deleteTHead", callback = table_delete_t_head_callback)]
    delete_t_head: (),
    #[webapi(method = "createTFoot", callback = table_create_t_foot_callback)]
    create_t_foot: (),
    #[webapi(method = "deleteTFoot", callback = table_delete_t_foot_callback)]
    delete_t_foot: (),
    #[webapi(method = "createTBody", callback = table_create_t_body_callback)]
    create_t_body: (),
    #[webapi(method = "insertRow", callback = table_insert_row_callback)]
    insert_row: (),
    #[webapi(method = "deleteRow", length = 1, callback = table_delete_row_callback)]
    delete_row: (),
}
