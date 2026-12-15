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
#[cfg(feature = "devtools")]
use crate::document_runtime::DomHandle;
#[cfg(feature = "devtools")]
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
    set_editing_host_caret(scope, selection, start, offset);
}

fn set_editing_host_caret<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selection: v8::Local<'s, v8::Object>,
    start: crate::document_runtime::DomHandle,
    offset: u32,
) {
    if let Some(node) = crate::util::node_wrapper_from_handle(scope, start)
        && let Some(document) = selection_owner_document(scope, selection)
        && let Some(range) = super::range::new_range_for_document(scope, document)
    {
        selection_store(scope, selection, range, node, offset, node, offset, "none");
        selection_dispatch_change(scope);
    }
}

#[cfg(feature = "devtools")]
#[derive(Clone, Copy)]
struct MouseEditingHost {
    editor: DomHandle,
    document: DomHandle,
    owner: native_bridge::WindowDocumentTaskTarget,
}

#[cfg(feature = "devtools")]
impl MouseEditingHost {
    fn is_focused(self, host: &PageScriptHost) -> bool {
        host.input_document_for_owner(self.owner) == Some(self.document)
            && host.active_element_handle() == Some(self.editor)
    }

    fn normalize_position(
        self,
        host: &PageScriptHost,
        source: DomHandle,
        offset: usize,
        at_source_start: bool,
    ) -> Option<SelectionBoundarySnapshot> {
        let dom = host.dom_host();
        if !dom.is_connected(source)
            || dom.owner_document_handle(source) != Some(self.document)
            || dom.is_inert_in_document(source)
            || native_bridge::element::contenteditable_editing_host(host, source)
                != Some(self.editor)
        {
            return None;
        }
        let text = dom.node(source)?.as_text()?.data();
        let offset = moli_layout::text_caret_offset(text, offset, at_source_start)?;
        Some(SelectionBoundarySnapshot {
            container: source,
            offset: u32::try_from(offset).ok()?,
        })
    }

    fn caret_at(
        self,
        host: &PageScriptHost,
        point: moli_layout::LayoutPoint,
    ) -> Result<Option<SelectionBoundarySnapshot>, moli_layout::LayoutError> {
        // A nearby text fragment can belong to a non-editable placeholder.
        let caret = native_bridge::element::observable_caret_position(host, self.document, point)?;
        Ok(caret.and_then(|caret| {
            self.normalize_position(
                host,
                caret.source,
                caret.utf16_offset?,
                caret.at_source_start,
            )
        }))
    }

    fn apply(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        position: SelectionBoundarySnapshot,
    ) {
        let host = unsafe { &*host_ptr };
        if host
            .document_selection_snapshot(self.document)
            .is_some_and(|range| range.start == position && range.end == position)
        {
            return;
        }
        let Some(context) =
            native_bridge::node_owner_document_relevant_context(scope, host_ptr, self.editor)
        else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let window = scope.get_current_context().global(scope);
        if let Some(selection) = selection_value_for_window(scope, window) {
            set_editing_host_caret(scope, selection, position.container, position.offset);
        }
    }
}

/// A press inside a selection may start a drag. Retain the selection, but
/// resolve the insertion point only after the mouseup listeners have run.
#[cfg(feature = "devtools")]
#[derive(Clone, Copy)]
pub(crate) struct PendingSelectionCollapse {
    target: MouseEditingHost,
    selection: native_bridge::DocumentSelectionSnapshot,
}

#[cfg(feature = "devtools")]
impl PendingSelectionCollapse {
    pub(crate) fn release(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        point: moli_layout::LayoutPoint,
    ) -> Result<(), moli_layout::LayoutError> {
        let host = unsafe { &*host_ptr };
        if self.target.is_focused(host)
            && host.document_selection_snapshot(self.target.document) == Some(self.selection)
            && let Some(position) = self.target.caret_at(host, point)?
        {
            self.target.apply(scope, host_ptr, position);
        }
        Ok(())
    }
}

/// Resolve the position after mousedown and focus handlers have run. Only
/// mouse selection dispatches selectstart, including in an already focused host.
#[cfg(feature = "devtools")]
pub(crate) fn place_mouse_caret_in_editing_host(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    hit: DomHandle,
    painted: Option<DomHandle>,
    point: moli_layout::LayoutPoint,
    selection_before_focus: Option<native_bridge::DocumentSelectionSnapshot>,
) -> Result<Option<PendingSelectionCollapse>, moli_layout::LayoutError> {
    use native_bridge::element::{
        construct_simple_event_for_target, contenteditable_editing_host, dispatch_public_event,
    };

    // SAFETY: the input dispatch owns the live host for the current isolate.
    let host = unsafe { &*host_ptr };
    let dom = host.dom_host();
    let Some(editor) = host.active_element_handle() else {
        return Ok(None);
    };
    if contenteditable_editing_host(host, hit) != Some(editor) || !dom.is_connected(hit) {
        return Ok(None);
    }
    let Some(document) = dom.owner_document_handle(hit) else {
        return Ok(None);
    };
    let Some(owner) = host.input_owner_for_document(document) else {
        return Ok(None);
    };
    let target = MouseEditingHost {
        editor,
        document,
        owner,
    };
    let range = host
        .document_selection_snapshot(document)
        .filter(|selection| selection.start != selection.end);
    // A range created by focus or focusin belongs to the page. A press
    // outside it still fires selectstart, but neither press nor release
    // should collapse it.
    let selected_on_focus = range.is_some() && range != selection_before_focus;
    if let Some(selection) = range
        && super::range_algorithms::selection_boundaries_at_point(
            scope,
            host,
            selection,
            point.x.into(),
            point.y.into(),
        )
        .is_some()
    {
        return Ok((!selected_on_focus).then_some(PendingSelectionCollapse { target, selection }));
    }

    let Some(position) = target.caret_at(host, point)? else {
        return Ok(None);
    };
    // Text hits target the text node. Blank space targets the hit element,
    // even when the nearest caret is at the end of a descendant's text.
    let event_target = painted
        .filter(|node| *node == position.container)
        .unwrap_or(hit);
    let Some(event) = construct_simple_event_for_target(
        scope,
        host_ptr,
        event_target,
        "selectstart",
        true,
        true,
        false,
    ) else {
        return Ok(None);
    };
    if !dispatch_public_event(scope, host_ptr, event_target, event).allows_default()
        || selected_on_focus
    {
        return Ok(None);
    }

    let host = unsafe { &*host_ptr };
    if !target.is_focused(host) {
        return Ok(None);
    }
    let Some(position) =
        target.normalize_position(host, position.container, position.offset as usize, false)
    else {
        return Ok(None);
    };
    // Preserve the original DOM boundary across reflow. If it disappeared
    // from layout, a nearby visible fragment in the same editor may replace it.
    host.ensure_observable_document_layout(document)?;
    let visible = host.with_latest_layout_tree_for_document(document, |tree| {
        tree.is_caret_candidate(position.container, position.offset as usize)
    });
    if visible == Some(true) {
        target.apply(scope, host_ptr, position);
    } else if let Some(replacement) = target.caret_at(host, point)? {
        target.apply(scope, host_ptr, replacement);
    }
    Ok(None)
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
