use super::*;
use crate::context_bootstrap::range;
use crate::util::{get_private_value, set_private_value};
use crate::web_api_interfaces;
use moli_webapi::events::subclasses::InputEventInit;

const INPUT_EVENT_TARGET_RANGES_SLOT: &str = "__moliInputEventTargetRanges";

const INPUT_EVENT_RANGE_TARGET_SLOT: &str = "__moliInputEventRangeTarget";

/// Restrict the ranges to listeners seeing the original dispatch target.
/// Keep the target with the ranges so Node dispatch releases both together.
pub(crate) fn bind_input_event_range_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Object>,
) {
    let event = event_backing(scope, event);
    if let Some(ranges) = get_private_value(scope, event, INPUT_EVENT_TARGET_RANGES_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        set_private_value(
            scope,
            ranges.into(),
            INPUT_EVENT_RANGE_TARGET_SLOT,
            target.into(),
        );
    }
}

pub(crate) fn set_beforeinput_target_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: &crate::native_bridge::PageScriptHost,
    event: v8::Local<'s, v8::Object>,
    host: crate::document_runtime::DomHandle,
    input_type: crate::native_bridge::element::TextEditInputType,
) {
    let Some(range) = beforeinput_target_range(scope, runtime, host, input_type) else {
        return;
    };
    let event = event_backing(scope, event);
    let ranges = v8::Array::new_with_elements(scope, &[range.into()]);
    set_private_value(scope, event, INPUT_EVENT_TARGET_RANGES_SLOT, ranges.into());
}

pub(crate) fn clear_input_event_target_ranges<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) {
    let event = event_backing(scope, event);
    if web_api_interfaces::InputEvent::is_instance(scope, event) {
        set_private_value(
            scope,
            event,
            INPUT_EVENT_TARGET_RANGES_SLOT,
            v8::undefined(scope).into(),
        );
    }
}

pub(super) fn initialize_input_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    init: InputEventInit<'s>,
) -> bool {
    if !init.values.initialize(scope, event) {
        return false;
    }
    let ranges = init
        .target_ranges
        .into_iter()
        .map(|range| range::live_range_from_static_range(scope, range).map(Into::into))
        .collect::<Option<Vec<_>>>();
    let Some(ranges) = ranges else {
        return false;
    };
    let array = v8::Array::new_with_elements(scope, &ranges);
    set_private_value(scope, event, INPUT_EVENT_TARGET_RANGES_SLOT, array.into());
    true
}

pub(in crate::context_bootstrap) fn input_event_get_target_ranges_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let event = event_backing(scope, args.this());
    let mut snapshots = Vec::new();
    if let Some(ranges) = get_private_value(scope, event, INPUT_EVENT_TARGET_RANGES_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    {
        if let Some(original) =
            get_private_value(scope, ranges.into(), INPUT_EVENT_RANGE_TARGET_SLOT)
            && !event_attribute(scope, event, "target")
                .is_some_and(|target| target.strict_equals(original))
        {
            rv.set(v8::Array::new(scope, 0).into());
            return;
        }
        snapshots.reserve(ranges.length() as usize);
        for index in 0..ranges.length() {
            let Some(range) = ranges
                .get_index(scope, index)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            else {
                return;
            };
            let Some(snapshot) = range::static_range_snapshot(scope, range) else {
                return;
            };
            snapshots.push(snapshot.into());
        }
    }
    rv.set(v8::Array::new_with_elements(scope, &snapshots).into());
}

fn beforeinput_target_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: &crate::native_bridge::PageScriptHost,
    host: crate::document_runtime::DomHandle,
    input_type: crate::native_bridge::element::TextEditInputType,
) -> Option<v8::Local<'s, v8::Object>> {
    use crate::native_bridge::element::TextEditInputType;
    use crate::util::{
        node_wrapper_from_handle, utf16_next_scalar_boundary, utf16_previous_scalar_boundary,
        utf16_scalar_boundary_at_or_after,
    };
    use range::RangeBoundarySide;
    let dom = runtime.dom_host();
    let document = dom.owner_document_handle(host)?;
    let selection = runtime.document_selection_snapshot(document)?;
    let (mut start, mut end) = selection.ordered_in_dom(dom)?;
    if [start, end]
        .iter()
        .any(|point| dom.dom().contenteditable_editing_host(point.container) != Some(host))
    {
        return None;
    }
    if start == end
        && matches!(
            input_type,
            TextEditInputType::DeleteContentBackward | TextEditInputType::DeleteContentForward
        )
    {
        let units = runtime.character_data_utf16_units(start.container)?;
        let caret = utf16_scalar_boundary_at_or_after(&units, start.offset as usize);
        if matches!(input_type, TextEditInputType::DeleteContentBackward) {
            start.offset = utf16_previous_scalar_boundary(&units, caret) as u32;
            end.offset = caret as u32;
        } else {
            start.offset = caret as u32;
            end.offset = utf16_next_scalar_boundary(&units, caret) as u32;
        }
    }
    let document = node_wrapper_from_handle(scope, document)?;
    let range = range::new_range_for_document(scope, document)?;
    for (side, point) in [
        (RangeBoundarySide::Start, start),
        (RangeBoundarySide::End, end),
    ] {
        let node = node_wrapper_from_handle(scope, point.container)?;
        range::set_range_boundary(scope, range, side, node, point.offset);
    }
    Some(range)
}
