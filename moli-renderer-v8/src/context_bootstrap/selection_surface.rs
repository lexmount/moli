use super::range_algorithms::range_selection_string_contents;
use super::selection::{
    new_selection_runtime_object, selection_anchor_node, selection_bind_owner_document,
    selection_dispatch_change, selection_focus_node, selection_owner_document, selection_range,
    selection_store,
};
use super::selection_callbacks::{
    selection_add_range_callback, selection_attribute_getter_callback, selection_collapse_callback,
    selection_collapse_to_end_callback, selection_collapse_to_start_callback,
    selection_contains_node_callback, selection_delete_from_document_callback,
    selection_extend_callback, selection_get_composed_ranges_callback,
    selection_get_range_at_callback, selection_modify_callback,
    selection_remove_all_ranges_callback, selection_remove_range_callback,
    selection_select_all_children_callback, selection_set_base_and_extent_callback,
    selection_set_position_callback,
};
use super::*;
use crate::native_bridge::SelectionBoundarySnapshot;
use crate::util::{callback_data_index_value, get_private_value, set_private_value};
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiFunctionTemplate;

const WINDOW_SELECTION_OWNER_SLOT: &str = "__moliWindowSelectionOwner";

// Capture the default Window at bootstrap so an old isolated realm cannot
// resolve its Selection against a later Document occupying the same frame.
pub(crate) fn bind_isolated_window_selection_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) {
    set_private_value(scope, window, WINDOW_SELECTION_OWNER_SLOT, owner.into());
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Selection, enumerable)]
struct SelectionPrototypeMethodsDeclaration {
    #[webapi(method, length = 1, callback = selection_get_range_at_callback)]
    get_range_at: (),
    #[webapi(method, length = 1, callback = selection_add_range_callback)]
    add_range: (),
    #[webapi(method, length = 1, callback = selection_remove_range_callback)]
    remove_range: (),
    #[webapi(method, length = 0, callback = selection_remove_all_ranges_callback)]
    remove_all_ranges: (),
    #[webapi(method, length = 0, callback = selection_remove_all_ranges_callback)]
    empty: (),
    #[webapi(method, length = 1, callback = selection_collapse_callback)]
    collapse: (),
    #[webapi(method, length = 1, callback = selection_set_position_callback)]
    set_position: (),
    #[webapi(method, length = 0, callback = selection_collapse_to_start_callback)]
    collapse_to_start: (),
    #[webapi(method, length = 0, callback = selection_collapse_to_end_callback)]
    collapse_to_end: (),
    #[webapi(method, length = 1, callback = selection_extend_callback)]
    extend: (),
    #[webapi(method, length = 1, callback = selection_select_all_children_callback)]
    select_all_children: (),
    #[webapi(method, length = 4, callback = selection_set_base_and_extent_callback)]
    set_base_and_extent: (),
    #[webapi(method, length = 1, callback = selection_contains_node_callback)]
    contains_node: (),
    #[webapi(method, length = 0, callback = selection_delete_from_document_callback)]
    delete_from_document: (),
    #[webapi(method, length = 0, callback = selection_modify_callback)]
    modify: (),
    #[webapi(method, length = 0, callback = selection_get_composed_ranges_callback)]
    get_composed_ranges: (),
    #[webapi(method, length = 0, callback = selection_to_string_callback)]
    to_string: (),
}

#[derive(WebApiFunctionTemplate)]
// These getters return empty selection values when no native selection is present.
#[webapi(interface = web_api_interfaces::Selection, receiver = false)]
struct SelectionPrototypeAccessorsDeclaration {
    #[webapi(
        accessor_property,
        getter = selection_attribute_getter_callback,
        data = callback_data_index_value(scope, 0),
        enumerable
    )]
    anchor_node: (),
    #[webapi(
        accessor_property,
        getter = selection_attribute_getter_callback,
        data = callback_data_index_value(scope, 1),
        enumerable
    )]
    anchor_offset: (),
    #[webapi(
        accessor_property,
        getter = selection_attribute_getter_callback,
        data = callback_data_index_value(scope, 2),
        enumerable
    )]
    focus_node: (),
    #[webapi(
        accessor_property,
        getter = selection_attribute_getter_callback,
        data = callback_data_index_value(scope, 3),
        enumerable
    )]
    focus_offset: (),
    #[webapi(
        accessor_property,
        getter = selection_attribute_getter_callback,
        data = callback_data_index_value(scope, 4),
        enumerable
    )]
    is_collapsed: (),
    #[webapi(
        accessor_property,
        getter = selection_attribute_getter_callback,
        data = callback_data_index_value(scope, 5),
        enumerable
    )]
    range_count: (),
    #[webapi(
        accessor_property = "type",
        getter = selection_attribute_getter_callback,
        data = callback_data_index_value(scope, 6),
        enumerable
    )]
    type_: (),
    #[webapi(
        accessor_property,
        getter = selection_attribute_getter_callback,
        data = callback_data_index_value(scope, 7),
        enumerable
    )]
    direction: (),
}

pub(super) fn install_selection_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name != "Selection" {
        return;
    }
    let prototype = template.prototype_template(scope);
    SelectionPrototypeMethodsDeclaration::initialize_prototype_template(scope, prototype);
    SelectionPrototypeAccessorsDeclaration::initialize_prototype_template(scope, prototype);
}

fn selection_to_string_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(range) = selection_range(scope, args.this()) else {
        rv.set(v8str(scope, "").into());
        return;
    };
    let value = range_selection_string_contents(scope, range).unwrap_or_default();
    match v8_string(scope, &value) {
        Some(value) => rv.set(value.into()),
        None => rv.set(v8str(scope, "").into()),
    }
}

pub(super) fn window_get_selection_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(selection) = selection_value_for_window(scope, args.this()) {
        rv.set(selection.into());
    } else {
        rv.set(v8::undefined(scope).into());
    }
}

pub(super) fn document_get_selection_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(default_view) = args.this().get(scope, v8str(scope, "defaultView").into()) else {
        return;
    };
    if default_view.is_null_or_undefined() {
        rv.set(v8::null(scope).into());
        return;
    }
    let Ok(window) = v8::Local::<v8::Object>::try_from(default_view) else {
        rv.set(v8::null(scope).into());
        return;
    };
    if let Some(selection) = selection_value_for_window(scope, window) {
        rv.set(selection.into());
    } else {
        rv.set(v8::null(scope).into());
    }
}

fn new_selection_object<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    new_selection_runtime_object(scope)
}

/// Read native Selection state without consulting author-replaced accessors.
pub(crate) fn window_selection_is_collapsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> bool {
    selection_value_for_window(scope, window)
        .is_none_or(|selection| super::selection::selection_is_collapsed_internal(scope, selection))
}

/// Focus preserves a selection already inside this host; otherwise editing
/// starts at its beginning. Use native state so author accessors cannot run.
pub(crate) fn focus_editing_host_selection(
    scope: &mut v8::PinScope<'_, '_>,
    target: crate::document_runtime::DomHandle,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let window = scope.get_current_context().global(scope);
    let Some(selection) = selection_value_for_window(scope, window) else {
        return;
    };
    let anchor = selection_anchor_node(scope, selection)
        .and_then(|node| crate::native_bridge::callback_value_dom_handle(scope, node.into()));
    let focus = selection_focus_node(scope, selection)
        .and_then(|node| crate::native_bridge::callback_value_dom_handle(scope, node.into()));
    let host = unsafe { &*host_ptr };
    let dom = host.dom_host().dom();
    if dom.node(target).is_some_and(|node| {
        anchor.is_some_and(|anchor| node.contains(dom, anchor))
            && focus.is_some_and(|focus| node.contains(dom, focus))
    }) {
        return;
    }
    let (start, offset) =
        crate::native_bridge::element::initial_contenteditable_caret(host, target);
    let caret = SelectionBoundarySnapshot {
        container: start,
        offset,
    };
    set_document_selection(scope, selection, caret, caret);
}

pub(crate) fn set_document_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selection: v8::Local<'s, v8::Object>,
    anchor: SelectionBoundarySnapshot,
    focus: SelectionBoundarySnapshot,
) {
    let Some(anchor_node) = crate::util::node_wrapper_from_handle(scope, anchor.container) else {
        return;
    };
    let focus_node = if anchor.container == focus.container {
        anchor_node
    } else if let Some(node) = crate::util::node_wrapper_from_handle(scope, focus.container) {
        node
    } else {
        return;
    };
    let direction = match super::range_algorithms::point_order(
        scope,
        anchor_node,
        anchor.offset,
        focus_node,
        focus.offset,
    ) {
        Some(std::cmp::Ordering::Less) => "forward",
        Some(std::cmp::Ordering::Greater) => "backward",
        Some(std::cmp::Ordering::Equal) => "none",
        None => return,
    };
    let Some(document) = selection_owner_document(scope, selection) else {
        return;
    };
    let Some(range) = super::range::new_range_for_document(scope, document) else {
        return;
    };
    selection_store(
        scope,
        selection,
        range,
        anchor_node,
        anchor.offset,
        focus_node,
        focus.offset,
        direction,
    );
    selection_dispatch_change(scope);
}

pub(crate) fn selection_value_for_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(selection) = get_private_value(scope, window, WINDOW_SELECTION_SLOT)
        .and_then(|value| (!value.is_null_or_undefined()).then_some(value))
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        if selection_owner_document(scope, selection).is_none()
            && let Some(document) = object_property_as_object(scope, window, "document")
        {
            selection_bind_owner_document(scope, selection, document);
        }
        return Some(selection);
    }
    let owner = get_private_value(scope, window, WINDOW_SELECTION_OWNER_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let backing = if let Some(owner) = owner {
        let context = owner.get_creation_context(scope)?;
        let scope = &mut v8::ContextScope::new(scope, context);
        let selection = selection_value_for_window(scope, owner)?;
        Some(v8::Global::new(scope, selection))
    } else {
        None
    };
    let selection = new_selection_object(scope);
    if let Some(backing) = backing {
        let backing = v8::Local::new(scope, &backing);
        world_wrappers::insert(scope, backing, selection);
    } else if let Some(document) = object_property_as_object(scope, window, "document") {
        selection_bind_owner_document(scope, selection, document);
    }
    set_private_value(scope, window, WINDOW_SELECTION_SLOT, selection.into());
    Some(selection)
}

pub(crate) fn sync_selection_owner_document_for_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    document: v8::Local<'s, v8::Object>,
) {
    let Some(selection) = get_private_value(scope, window, WINDOW_SELECTION_SLOT)
        .and_then(|value| (!value.is_null_or_undefined()).then_some(value))
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    selection_bind_owner_document(scope, selection, document);
}

#[cfg(feature = "devtools")]
pub(crate) fn set_editor_line_edge(
    scope: &mut v8::PinScope<'_, '_>,
    ptr: *mut crate::native_bridge::PageScriptHost,
    editor: crate::document_runtime::DomHandle,
    forward: bool,
    extend: bool,
    line_boundary: fn(&str, u32, bool) -> u32,
) -> Option<()> {
    use super::selection::{selection_anchor_offset, selection_focus_offset};
    use crate::native_bridge::element::{
        StyleMode, construct_simple_event_for_target, dispatch_public_event, style_property_value,
    };
    let context = crate::native_bridge::node_owner_document_relevant_context(scope, ptr, editor)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let window = context.global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let runtime = unsafe { &*ptr };
    let dom = runtime.dom_host();
    let doc = dom.owner_document_handle(editor)?;
    let snapshot = runtime.document_selection_snapshot(doc)?;
    let text = dom.first_child(editor)?;
    if dom.next_sibling(text).is_some()
        || snapshot.start.container != text
        || snapshot.end.container != text
    {
        return None;
    }
    dom.node(text)?.as_text()?;
    let units = runtime.character_data_utf16_units(text)?;
    let focus = selection_focus_offset(scope, selection);
    let anchor = selection_anchor_offset(scope, selection);
    let preserve =
        style_property_value(runtime, editor, StyleMode::Computed, "white-space-collapse");
    let offset = if matches!(
        preserve.as_str(),
        "preserve" | "preserve-breaks" | "break-spaces"
    ) {
        line_boundary(&String::from_utf16_lossy(&units), focus, forward)
    } else if forward {
        units.len() as u32
    } else {
        0
    };
    if focus == offset && (extend || anchor == focus) {
        return Some(());
    }
    if extend && anchor == focus {
        let event =
            construct_simple_event_for_target(scope, ptr, text, "selectstart", true, true, false)?;
        if !dispatch_public_event(scope, ptr, text, event).allows_default() {
            return Some(());
        }
        let current = unsafe { &*ptr };
        if current.document_selection_snapshot(doc) != Some(snapshot)
            || current.active_element_handle() != Some(editor)
            || !current.dom_host().child_handles(editor).eq([text])
            || current.character_data_utf16_units(text).as_deref() != Some(&units)
        {
            return Some(());
        }
    }
    let end = SelectionBoundarySnapshot {
        container: text,
        offset,
    };
    let start = if extend {
        SelectionBoundarySnapshot {
            container: text,
            offset: anchor,
        }
    } else {
        end
    };
    set_document_selection(scope, selection, start, end);
    Some(())
}
