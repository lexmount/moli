use super::super::selection::{
    SelectionRangeUpdateState, selection_clear, selection_composed_boundary_order,
    selection_range_update_states, selection_sync_associated_range,
};
use super::*;
use crate::context_bootstrap::range_algorithms::{ExpansionUnit, expanded_range};
use crate::util::node_wrapper_from_handle;
use crate::webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Range.setStart")]
struct RangeSetStartArgs<'s> {
    #[webidl(required, interface = crate::web_api_interfaces::Node)]
    container: v8::Local<'s, v8::Object>,
    #[webidl(required)]
    offset: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Range.setEnd")]
struct RangeSetEndArgs<'s> {
    #[webidl(required, interface = crate::web_api_interfaces::Node)]
    container: v8::Local<'s, v8::Object>,
    #[webidl(required)]
    offset: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Range.selectNodeContents")]
struct RangeSelectNodeContentsArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Node)]
    node: v8::Local<'s, v8::Object>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Range.selectNode")]
struct RangeSelectNodeArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Node)]
    node: v8::Local<'s, v8::Object>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Range.collapse")]
struct RangeCollapseArgs {
    #[webidl(default = false)]
    to_start: bool,
}

pub(super) fn range_set_start_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<RangeSetStartArgs<'s>>(scope, &args) else {
        return;
    };
    if set_range_boundary_checked(
        scope,
        instance.target(),
        RangeBoundarySide::Start,
        parsed.container,
        parsed.offset,
    )
    .is_none()
    {
        return;
    }
    rv.set_undefined();
}

pub(super) fn range_set_end_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<RangeSetEndArgs<'s>>(scope, &args) else {
        return;
    };
    if set_range_boundary_checked(
        scope,
        instance.target(),
        RangeBoundarySide::End,
        parsed.container,
        parsed.offset,
    )
    .is_none()
    {
        return;
    }
    rv.set_undefined();
}

// Shared by public setters and native StaticRange-to-Range conversion. Inspect
// native nodes, not author-overridable nodeType/length/parentNode properties.
pub(in crate::context_bootstrap) fn set_range_boundary_checked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    side: RangeBoundarySide,
    container: v8::Local<'s, v8::Object>,
    offset: u32,
) -> Option<()> {
    let point = native_boundary_point_from_node(scope, container, offset);
    if point.is_some_and(|point| native_boundary_point_is_doctype(scope, point)) {
        throw_named_dom_exception(
            scope,
            "InvalidNodeTypeError",
            match side {
                RangeBoundarySide::Start => "Range.setStart cannot target a DocumentType.",
                RangeBoundarySide::End => "Range.setEnd cannot target a DocumentType.",
            },
        );
        return None;
    }
    if !point.is_some_and(|point| native_boundary_point_is_valid(scope, point)) {
        throw_named_dom_exception(
            scope,
            "IndexSizeError",
            "Index or size is negative or greater than the allowed amount.",
        );
        return None;
    }
    range_set_boundary_and_sync_selection(scope, range, side, container, offset);
    Some(())
}

pub(super) fn range_select_node_contents_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let range = instance.target();
    let Some(parsed) = webidl::parse_args::<RangeSelectNodeContentsArgs<'s>>(scope, &args) else {
        return;
    };
    let node = parsed.node;
    if node_is_doctype(scope, node) {
        throw_named_dom_exception(
            scope,
            "InvalidNodeTypeError",
            "Range.selectNodeContents cannot target a DocumentType.",
        );
        return;
    }
    let selection_updates = selection_range_update_states(scope, range);
    let end_offset = range_node_length(scope, node).unwrap_or(0);
    set_range_boundary(scope, range, RangeBoundarySide::Start, node, 0);
    set_range_boundary(scope, range, RangeBoundarySide::End, node, end_offset);
    range_sync_selection_to_current_range(scope, selection_updates, range);
    rv.set_undefined();
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Range.expand")]
struct RangeExpandArgs {
    #[webidl(default = "")]
    unit: String,
}

pub(super) fn range_expand_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<RangeExpandArgs>(scope, &args) else {
        return;
    };
    let unit = match parsed.unit.as_str() {
        "word" => ExpansionUnit::Word,
        "sentence" => ExpansionUnit::Sentence,
        "block" => ExpansionUnit::Block,
        "document" => ExpansionUnit::Document,
        _ => return,
    };
    let range = instance.target();
    let Some(bounds) = expanded_range(scope, range, unit) else {
        return;
    };
    let (Some(start), Some(end)) = (
        node_wrapper_from_handle(scope, bounds.start.container),
        node_wrapper_from_handle(scope, bounds.end.container),
    ) else {
        return;
    };
    let updates = selection_range_update_states(scope, range);
    set_range_boundary(
        scope,
        range,
        RangeBoundarySide::Start,
        start,
        bounds.start.offset,
    );
    set_range_boundary(scope, range, RangeBoundarySide::End, end, bounds.end.offset);
    range_sync_selection_to_current_range(scope, updates, range);
    rv.set_undefined();
}

pub(super) fn range_collapse_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let range = instance.target();
    let Some(parsed) = webidl::parse_args::<RangeCollapseArgs>(scope, &args) else {
        return;
    };
    let to_start = parsed.to_start;
    let target_side = if to_start {
        RangeBoundarySide::Start
    } else {
        RangeBoundarySide::End
    };
    let target_container = range_boundary_container_object(scope, range, target_side);
    let target_offset = range_boundary_offset(scope, range, target_side) as u32;
    let Some(target_container) = target_container else {
        rv.set_undefined();
        return;
    };
    let selection_updates = selection_range_update_states(scope, range);
    set_range_boundary(
        scope,
        range,
        RangeBoundarySide::Start,
        target_container,
        target_offset,
    );
    set_range_boundary(
        scope,
        range,
        RangeBoundarySide::End,
        target_container,
        target_offset,
    );
    range_sync_selection_to_current_range(scope, selection_updates, range);
    rv.set_undefined();
}

pub(super) fn range_select_node_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let range = instance.target();
    let Some(parsed) = webidl::parse_args::<RangeSelectNodeArgs<'s>>(scope, &args) else {
        return;
    };
    let node = parsed.node;
    let Some(parent) = range_node_parent(scope, node) else {
        throw_named_dom_exception(
            scope,
            "InvalidNodeTypeError",
            "Range.selectNode requires a node with a parent.",
        );
        return;
    };
    let Some(index) = child_index(scope, parent, node) else {
        rv.set_undefined();
        return;
    };
    let selection_updates = selection_range_update_states(scope, range);
    set_range_boundary(scope, range, RangeBoundarySide::Start, parent, index);
    set_range_boundary(scope, range, RangeBoundarySide::End, parent, index + 1);
    range_sync_selection_to_current_range(scope, selection_updates, range);
    rv.set_undefined();
}

pub(super) fn range_set_start_before_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    range_set_boundary_relative(scope, instance.target(), args, rv, true, false);
}

pub(super) fn range_set_start_after_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    range_set_boundary_relative(scope, instance.target(), args, rv, true, true);
}

pub(super) fn range_set_end_before_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    range_set_boundary_relative(scope, instance.target(), args, rv, false, false);
}

pub(super) fn range_set_end_after_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    range_set_boundary_relative(scope, instance.target(), args, rv, false, true);
}

pub(super) fn range_clone_range_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let range = instance.target();
    let Some(document) =
        super::super::range::range_attribute_document(scope, range).or_else(|| {
            range_boundary_container_object(scope, range, RangeBoundarySide::Start)
                .and_then(|node| node_owner_document_or_self(scope, node))
        })
    else {
        rv.set_undefined();
        return;
    };
    let Some(clone) = new_range_for_document(scope, document) else {
        rv.set_undefined();
        return;
    };
    for side in [RangeBoundarySide::Start, RangeBoundarySide::End] {
        let Some(container) = range_boundary_container_object(scope, range, side) else {
            continue;
        };
        let offset = range_boundary_offset(scope, range, side) as u32;
        set_range_boundary(scope, clone, side, container, offset);
    }
    rv.set(clone.into());
}

/// True iff `node`'s nodeType is 10 (DocumentType). Used by Range boundary
/// setters and other DOM algorithms that reject doctype targets per spec.
fn node_is_doctype<'s>(scope: &mut v8::PinScope<'s, '_>, node: v8::Local<'s, v8::Object>) -> bool {
    range_node_type(scope, node) == Some(10)
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Range boundary method")]
struct RangeRelativeBoundaryArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Node)]
    node: v8::Local<'s, v8::Object>,
}

fn range_set_boundary_relative<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    is_start: bool,
    after: bool,
) {
    let Some(parsed) = webidl::parse_args::<RangeRelativeBoundaryArgs<'s>>(scope, &args) else {
        return;
    };
    let node = parsed.node;
    // Spec setStartBefore/setStartAfter/setEndBefore/setEndAfter(node):
    // If node has no parent, throw InvalidNodeTypeError (the node is not a
    // child of any container, so before/after has no boundary point). WPT
    // tests this explicitly with detached / document-root nodes.
    let Some(parent) = range_node_parent(scope, node) else {
        throw_named_dom_exception(
            scope,
            "InvalidNodeTypeError",
            "Range boundary method requires a node with a parent.",
        );
        return;
    };
    let Some(index) = child_index(scope, parent, node) else {
        rv.set_undefined();
        return;
    };
    let offset = index + u32::from(after);
    let side = if is_start {
        RangeBoundarySide::Start
    } else {
        RangeBoundarySide::End
    };
    range_set_boundary_and_sync_selection(scope, range, side, parent, offset);
    rv.set_undefined();
}

// Direct and relative setters use the same Range adjustment and Selection
// notification, after their argument and boundary validation has succeeded.
fn range_set_boundary_and_sync_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    side: RangeBoundarySide,
    container: v8::Local<'s, v8::Object>,
    offset: u32,
) {
    let selection_updates = selection_range_update_states(scope, range);
    set_range_boundary(scope, range, side, container, offset);
    let other_side = match side {
        RangeBoundarySide::Start => RangeBoundarySide::End,
        RangeBoundarySide::End => RangeBoundarySide::Start,
    };
    let order = native_boundary_point_from_node(scope, container, offset)
        .zip(native_boundary_point_from_range_boundary(
            scope, range, other_side,
        ))
        .and_then(|(point, other)| match side {
            RangeBoundarySide::Start => native_boundary_point_order(scope, point, other),
            RangeBoundarySide::End => native_boundary_point_order(scope, other, point),
        });
    if order.is_none_or(|order| order == std::cmp::Ordering::Greater) {
        set_range_boundary(scope, range, other_side, container, offset);
    }
    match side {
        RangeBoundarySide::Start => {
            range_sync_selection_after_set_start(scope, selection_updates, range, container, offset)
        }
        RangeBoundarySide::End => {
            range_sync_selection_after_set_end(scope, selection_updates, range, container, offset)
        }
    }
}

fn range_sync_selection_after_set_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selection_updates: Vec<SelectionRangeUpdateState<'s>>,
    range: v8::Local<'s, v8::Object>,
    new_start_node: v8::Local<'s, v8::Object>,
    new_start_offset: u32,
) {
    for selection_update in selection_updates {
        let old_end_node = selection_update.old_composed_end_node;
        let old_end_offset = selection_update.old_composed_end_offset;
        let collapse_composed = selection_composed_boundary_order(
            scope,
            new_start_node,
            new_start_offset,
            old_end_node,
            old_end_offset,
        )
        .is_none_or(|order| order == std::cmp::Ordering::Greater);
        let (composed_start_node, composed_start_offset, composed_end_node, composed_end_offset) =
            if collapse_composed {
                (
                    new_start_node,
                    new_start_offset,
                    new_start_node,
                    new_start_offset,
                )
            } else {
                (
                    new_start_node,
                    new_start_offset,
                    old_end_node,
                    old_end_offset,
                )
            };
        selection_sync_associated_range(
            scope,
            selection_update,
            range,
            composed_start_node,
            composed_start_offset,
            composed_end_node,
            composed_end_offset,
        );
    }
}

fn range_sync_selection_after_set_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selection_updates: Vec<SelectionRangeUpdateState<'s>>,
    range: v8::Local<'s, v8::Object>,
    new_end_node: v8::Local<'s, v8::Object>,
    new_end_offset: u32,
) {
    for selection_update in selection_updates {
        let old_start_node = selection_update.old_composed_start_node;
        let old_start_offset = selection_update.old_composed_start_offset;
        let collapse_composed = selection_composed_boundary_order(
            scope,
            old_start_node,
            old_start_offset,
            new_end_node,
            new_end_offset,
        )
        .is_none_or(|order| order == std::cmp::Ordering::Greater);
        let (composed_start_node, composed_start_offset, composed_end_node, composed_end_offset) =
            if collapse_composed {
                (new_end_node, new_end_offset, new_end_node, new_end_offset)
            } else {
                (
                    old_start_node,
                    old_start_offset,
                    new_end_node,
                    new_end_offset,
                )
            };
        selection_sync_associated_range(
            scope,
            selection_update,
            range,
            composed_start_node,
            composed_start_offset,
            composed_end_node,
            composed_end_offset,
        );
    }
}

fn range_sync_selection_to_current_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selection_updates: Vec<SelectionRangeUpdateState<'s>>,
    range: v8::Local<'s, v8::Object>,
) {
    for selection_update in selection_updates {
        let Some(start_node) =
            range_boundary_container_object(scope, range, RangeBoundarySide::Start)
        else {
            selection_clear(scope, selection_update.selection);
            continue;
        };
        let Some(end_node) = range_boundary_container_object(scope, range, RangeBoundarySide::End)
        else {
            selection_clear(scope, selection_update.selection);
            continue;
        };
        let start_offset = range_boundary_offset(scope, range, RangeBoundarySide::Start) as u32;
        let end_offset = range_boundary_offset(scope, range, RangeBoundarySide::End) as u32;
        selection_sync_associated_range(
            scope,
            selection_update,
            range,
            start_node,
            start_offset,
            end_node,
            end_offset,
        );
    }
}
