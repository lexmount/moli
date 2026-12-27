use moli_layout::LayoutError;
use style::computed_value_flags::ComputedValueFlags;

use super::declaration::{
    ComputedStyleRead, StyleComputationContext, style_property_value_for_pseudo_with_context,
};
use super::{DomHandle, PageScriptHost, StyleMode, style_object_computation_context};
use crate::{style_engine::StyleMapProperty, util::v8_string};

pub(super) enum StyleReadTarget<'a> {
    Names,
    Computed,
    Property(&'a str),
    #[cfg(feature = "devtools")]
    AllValues,
}

/// Public CSSOM observation boundary. Internal layout style resolution never
/// enters here: it already owns a pass-specific viewport and style context.
pub(super) fn prepare_public_style_read(
    runtime: &PageScriptHost,
    handle: DomHandle,
    target: StyleReadTarget<'_>,
) -> Result<(), LayoutError> {
    if runtime.layout_policy().is_realtime()
        && let Some(document) = runtime.layout_document_for_source(handle)
        && style_read_needs_layout(runtime, handle, document, || match target {
            StyleReadTarget::Names | StyleReadTarget::Computed => false,
            StyleReadTarget::Property(property) => property_may_observe_used_geometry(property),
            #[cfg(feature = "devtools")]
            StyleReadTarget::AllValues => true,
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
    matches!(
        property,
        "width"
            | "height"
            | "inline-size"
            | "block-size"
            | "left"
            | "right"
            | "top"
            | "bottom"
            | "transform"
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
    properties: &super::declaration::SnapshotProperties,
) -> Result<(), LayoutError> {
    if !runtime.layout_policy().is_realtime() {
        return Ok(());
    }
    let used_geometry = properties.names().any(property_may_observe_used_geometry);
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
    target: StyleReadTarget<'_>,
) -> Option<StyleComputationContext> {
    // Inline values and enumeration only need the declaration block.
    if mode == StyleMode::Inline {
        return Some(StyleComputationContext::default());
    }
    if let Err(error) = prepare_public_style_read(runtime, handle, target) {
        if let Some(message) = v8_string(scope, &format!("Layout failed: {error}")) {
            let exception = v8::Exception::error(scope, message);
            scope.throw_exception(exception);
        }
        return None;
    }
    // A screen layout pass can update the viewport of a child document.
    Some(style_object_computation_context(
        scope, style, runtime, handle,
    ))
}

pub(super) fn read_live_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    mode: StyleMode,
    pseudo: Option<&style::selector_parser::PseudoElement>,
    property: &str,
) -> Option<String> {
    if mode == StyleMode::Inline {
        return Some(
            runtime
                .element_inline_style_declaration_state(handle)
                .and_then(|state| state.block.property_value(property))
                .unwrap_or_default(),
        );
    }
    let Some(query) = StyleMapProperty::computed(property) else {
        return Some(String::new());
    };
    let context = live_style_read_context(
        scope,
        style,
        runtime,
        handle,
        mode,
        StyleReadTarget::Property(&query.name),
    )?;
    Some(match pseudo {
        Some(pseudo) => {
            style_property_value_for_pseudo_with_context(runtime, handle, pseudo, &query, context)
        }
        None => ComputedStyleRead::new_with_context(runtime, handle, context)
            .property_by_id(&query.name, &query.id),
    })
}
