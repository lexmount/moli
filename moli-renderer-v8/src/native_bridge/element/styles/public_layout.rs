use moli_layout::LayoutError;
use style::computed_value_flags::ComputedValueFlags;

use super::declaration::{
    ComputedStyleRead, StyleComputationContext, style_property_value_for_pseudo_with_context,
    style_property_value_with_context,
};
use super::{
    DomHandle, PageScriptHost, StyleMode, style_object_computation_context,
    style_object_pseudo_element,
};
use crate::{css_style::canonical_style_property_name, util::v8_string};

/// Public CSSOM observation boundary. Internal layout style resolution never
/// enters here: it already owns a pass-specific viewport and style context.
pub(super) fn prepare_public_style_read(
    runtime: &PageScriptHost,
    handle: DomHandle,
    mode: StyleMode,
    property: Option<&str>,
) -> Result<(), LayoutError> {
    if mode == StyleMode::Computed
        && runtime.layout_policy().is_realtime()
        && let Some(document) = runtime.layout_document_for_source(handle)
        && style_read_needs_layout(runtime, handle, document, || {
            property.is_some_and(property_may_observe_used_geometry)
        })
    {
        runtime.ensure_observable_document_layout(document)?;
    }
    Ok(())
}

fn style_read_needs_layout(
    runtime: &PageScriptHost,
    handle: DomHandle,
    document: DomHandle,
    observes_used_geometry: impl FnOnce() -> bool,
) -> bool {
    if !runtime.dom_host().is_connected_to_document(handle) {
        return false;
    }
    runtime.layout_frame_for_document(document).is_some()
        || (runtime.owner_dispatch_scope_for_node(handle).is_some()
            && (observes_used_geometry() || size_container_style_needs_layout(runtime, handle)))
}

fn size_container_style_needs_layout(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    // Stylo records size containers on the flat-tree style path. Refresh the
    // connected element's style as a whole when that geometry can be stale,
    // including queries originating from its pseudos and inherited values.
    !runtime.realtime_main_layout_is_current()
        && ComputedStyleRead::new(runtime, handle)
            .computed_values()
            .is_none_or(|style| {
                style
                    .flags
                    .contains(ComputedValueFlags::SELF_OR_ANCESTOR_HAS_SIZE_CONTAINER_TYPE)
            })
}

/// Deliberately conservative for used-value families. A pure root-document
/// color read has no layout demand; a child color may depend on media queries
/// evaluated against a changed parent-produced frame viewport.
fn property_may_observe_used_geometry(property: &str) -> bool {
    let property = canonical_style_property_name(property);
    matches!(
        property.as_str(),
        "width"
            | "height"
            | "inline-size"
            | "block-size"
            | "left"
            | "right"
            | "top"
            | "bottom"
            | "transform"
            | "-webkit-transform"
            | "transform-origin"
            | "perspective-origin"
    ) || ["min-", "max-", "margin", "padding", "inset", "grid", "flex"]
        .iter()
        .any(|prefix| property.starts_with(prefix))
}

/// Complete the batch's freshness barrier before any style observation owns
/// prepared inputs. One snapshot batch has at most one canonical root build.
#[cfg(feature = "devtools")]
pub(super) fn prepare_public_style_batch(
    runtime: &PageScriptHost,
    handles: &[DomHandle],
    properties: &[String],
) -> Result<(), LayoutError> {
    if !runtime.layout_policy().is_realtime() || properties.is_empty() {
        return Ok(());
    }
    let used_geometry = properties
        .iter()
        .any(|property| property_may_observe_used_geometry(property));
    let needs_layout = handles.iter().copied().any(|handle| {
        runtime
            .layout_document_for_source(handle)
            .is_some_and(|document| {
                style_read_needs_layout(runtime, handle, document, || used_geometry)
            })
    });
    if needs_layout {
        runtime.ensure_observable_layout()?;
    }
    Ok(())
}

pub(super) fn live_style_read_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    mode: StyleMode,
    property: Option<&str>,
) -> Option<StyleComputationContext> {
    if let Err(error) = prepare_public_style_read(runtime, handle, mode, property) {
        if let Some(message) = v8_string(scope, &format!("Layout failed: {error}")) {
            let exception = v8::Exception::error(scope, message);
            scope.throw_exception(exception);
        }
        return None;
    }
    // A screen layout pass can update the viewport of a child document.
    Some(style_object_computation_context(scope, style))
}

pub(super) fn read_live_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    mode: StyleMode,
    property: &str,
) -> Option<String> {
    let runtime = unsafe { &*runtime_ptr };
    let context = live_style_read_context(scope, style, runtime, handle, mode, Some(property))?;
    if mode != StyleMode::Computed {
        return Some(style_property_value_with_context(
            runtime, handle, mode, property, context,
        ));
    }
    let read = ComputedStyleRead::new_with_context(runtime, handle, context);
    let transition_style = read.transition_style();
    let animations =
        (!runtime.css_animation_samples_are_current(handle)).then(|| read.active_css_animations());
    unsafe { &mut *runtime_ptr }.observe_css_transition_style(
        scope,
        handle,
        None,
        transition_style,
    );
    if let Some(metadata) = animations {
        // A style read can discover new CSS animations or cancel animations
        // whose rules have stopped matching since the last observation.
        let target = if metadata.is_empty() {
            unsafe { &*runtime_ptr }
                .native_bridge()
                .cached_handle_wrapper(scope, handle)
        } else {
            unsafe { &mut *runtime_ptr }
                .native_bridge_mut()
                .wrap_handle(scope, runtime_ptr, handle)
        };
        if let Some(target) = target
            && let Some(animation) =
                crate::context_bootstrap::synchronize_css_animations(scope, target, &metadata)
                    .first()
        {
            crate::context_bootstrap::request_css_animation_sample(scope, *animation);
        }
    }
    if let Some(pseudo) = style_object_pseudo_element(scope, style, mode) {
        let samples = crate::style_engine::stylo_pseudo_element_for_computed_style(&pseudo)
            .map_or_else(Vec::new, |pseudo| {
                crate::context_bootstrap::script_animation_samples_for_node(
                    scope,
                    runtime_ptr,
                    handle,
                    Some(&pseudo),
                )
            });
        return Some(style_property_value_for_pseudo_with_context(
            unsafe { &*runtime_ptr },
            handle,
            &pseudo,
            property,
            context,
            &samples,
        ));
    }
    let script_samples = crate::context_bootstrap::script_animation_samples_for_node(
        scope,
        runtime_ptr,
        handle,
        None,
    );
    let runtime = unsafe { &*runtime_ptr };
    Some(
        ComputedStyleRead::new_with_context(runtime, handle, context)
            .property_with_script_animations(property, &script_samples),
    )
}
