use crate::util::{get_private_value, set_private_value, throw_type_error, v8_string, v8str};
use moli_selector::GetComputedStylePseudoElement;
use std::ops::ControlFlow;
use style::selector_parser::PseudoElement;

use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    BridgeHandle, ComputedStyleTargetKey, PageScriptHost, bridge_handle_from_object,
};
use crate::style_engine::StyleViewport;
use crate::webidl;

use super::super::node::{node_is_element, node_runtime_and_handle_from_object_or_detached};
mod accessors;
mod computed_names;
mod declaration;
#[cfg(feature = "devtools")]
mod marker_snapshot;
#[cfg(feature = "devtools")]
pub(crate) use marker_snapshot::marker_hosts_for_document_snapshot;
mod methods;
mod named;
mod public_layout;
#[cfg(test)]
mod snapshot_tests;

pub(crate) use accessors::{
    style_css_text_getter_callback, style_css_text_setter_callback, style_length_getter_callback,
};
pub(in crate::native_bridge::element) use declaration::style_base_url;
pub(crate) use declaration::{ComputedStyleRead, StyleObservation};
use declaration::{StyleComputationContext, style_property_count_with_context};
pub(crate) use declaration::{
    StyleMode, css_animation_effect_keyframes, raw_inline_style_property_value,
    with_inline_longhand,
};
pub(crate) use methods::{
    computed_style_map_entries_from_object, computed_style_map_has_from_object,
    computed_style_map_size_from_object, computed_style_map_values_from_object,
    computed_style_property_names_from_object, set_style_property_from_object,
    style_get_property_priority_callback, style_get_property_value_callback, style_item_callback,
    style_remove_property_callback, style_set_property_callback,
};
pub(crate) use named::{live_style_named_property_value, set_live_style_named_property_value};
use named::{style_indexed_enumerator, style_indexed_getter, style_indexed_query};

pub(crate) use style::moli_declaration_block::StyleMapValue;
pub(crate) type StyleMapEntries = Vec<(std::borrow::Cow<'static, str>, Vec<StyleMapValue>)>;

/// The result decides when to stop visiting. A single get() needs no list.
pub(crate) trait StyleMapValues: Default {
    fn accept(&mut self, item: StyleMapValue) -> ControlFlow<()>;
}

impl StyleMapValues for Option<StyleMapValue> {
    fn accept(&mut self, item: StyleMapValue) -> ControlFlow<()> {
        *self = Some(item);
        ControlFlow::Break(())
    }
}

impl StyleMapValues for Vec<StyleMapValue> {
    fn accept(&mut self, item: StyleMapValue) -> ControlFlow<()> {
        self.push(item);
        ControlFlow::Continue(())
    }
}

pub(super) const STYLE_DECLARATION_BASE_URL_SLOT: &str = "__moliStyleDeclarationBaseUrl";
const STYLE_DECLARATION_VIEWPORT_WIDTH_SLOT: &str = "__moliStyleDeclarationViewportWidth";
const STYLE_DECLARATION_VIEWPORT_HEIGHT_SLOT: &str = "__moliStyleDeclarationViewportHeight";
const STYLE_DECLARATION_DEVICE_PIXEL_RATIO_SLOT: &str = "__moliStyleDeclarationDevicePixelRatio";
const STYLE_DECLARATION_SCREEN_WIDTH_SLOT: &str = "__moliStyleDeclarationScreenWidth";
const STYLE_DECLARATION_SCREEN_HEIGHT_SLOT: &str = "__moliStyleDeclarationScreenHeight";
const STYLE_DECLARATION_TARGET_EMPTY_COMPUTED_SLOT: &str =
    "__moliStyleDeclarationTargetEmptyComputed";
const STYLE_DECLARATION_TARGET_CONTEXT_KEY_SLOT: &str = "__moliStyleDeclarationTargetContextKey";
pub(crate) const STYLE_DECLARATION_READ_DOCUMENT_SLOT: &str = "__moliStyleDeclarationReadDocument";
const STYLE_DECLARATION_COMPUTED_PROPERTY_COUNT_SLOT: &str =
    "__moliStyleDeclarationComputedPropertyCount";
const STYLE_DECLARATION_COMPUTED_PROPERTY_COUNT_KEY_SLOT: &str =
    "__moliStyleDeclarationComputedPropertyCountKey";

/// Read the current inline declaration block, including changes made through
/// CSSOM and style attributes. Only return an owned snapshot to the bindings.
pub(crate) fn with_inline_style_declarations<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    read: impl FnOnce(&moli_css_parse::CssDeclarationBlock) -> R,
) -> Option<R> {
    let (runtime, handle) = node_runtime_and_handle_from_object_or_detached(scope, element).ok()?;
    let state = unsafe { &*runtime }.element_inline_style_declaration_state(handle);
    Some(match state.as_deref() {
        Some(state) => read(&state.block),
        None => read(&Default::default()),
    })
}

pub(crate) fn edit_inline_style_declaration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
    change: Option<crate::css_style::CssPropertyInput<'_>>,
) {
    let Ok((runtime, handle)) = node_runtime_and_handle_from_object_or_detached(scope, element)
    else {
        return;
    };
    // Typed OM uses the current or backup reaction queue, with no new
    // synchronous [CEReactions] scope. Empty deletions must be silent.
    if let Some(input) = change {
        declaration::set_inline_style_property(scope, runtime, handle, input);
    } else if unsafe { &*runtime }
        .element_inline_style_declaration_state(handle)
        .is_some_and(|state| !state.block.is_empty())
    {
        let base = style_base_url(unsafe { &*runtime }, handle);
        declaration::set_inline_style_css_text(scope, runtime, handle, "", &base);
    }
}

/// Commit a computed effect's longhands as one style attribute update. Native
/// state is installed before custom-element reactions can reenter script.
pub(crate) fn commit_animation_style_values(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: *mut PageScriptHost,
    handle: DomHandle,
    values: Vec<style::properties::PropertyDeclaration>,
) {
    if values.is_empty() {
        return;
    }
    let host = unsafe { &*runtime };
    let base_url = style_base_url(host, handle);
    let mut block = host
        .element_inline_style_declaration_state(handle)
        .map(|state| state.block.clone())
        .unwrap_or_default();
    use moli_css_parse::{CssSetResult, ParsedCssomProperty};
    crate::custom_elements::with_custom_element_reaction_scope(scope, runtime, |scope| {
        declaration::replace_inline_style_block(scope, runtime, handle, &base_url, |_| {
            let mut changed = false;
            for value in values {
                changed |= matches!(
                    block.set_parsed_property(ParsedCssomProperty::from_declaration(value)),
                    CssSetResult::ModifiedExisting | CssSetResult::ChangedPropertySet,
                );
            }
            changed.then_some(block)
        });
    });
}

enum EmptyComputedStyle {
    Invalid,
    InactiveTarget,
}

fn style_object_read_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    mode: StyleMode,
) -> Result<Option<PseudoElement>, EmptyComputedStyle> {
    if mode != StyleMode::Computed {
        return Ok(None);
    }
    let Ok((runtime_ptr, BridgeHandle::ComputedStyle(handle, descriptor))) =
        bridge_handle_from_object(scope, style)
    else {
        return Err(EmptyComputedStyle::Invalid);
    };
    let runtime = unsafe { &*runtime_ptr };
    runtime.drain_pending_style_invalidations_for_computed_style_read();
    let pseudo = match &descriptor.pseudo {
        GetComputedStylePseudoElement::EmptyStyle => return Err(EmptyComputedStyle::Invalid),
        GetComputedStylePseudoElement::OriginatingElement => None,
        GetComputedStylePseudoElement::PseudoElement(pseudo) => Some(pseudo.clone()),
    };
    // A target can retain its child or popup document while detached. Check
    // connection before consulting the cached browsing-context state.
    if !runtime.dom_host().is_connected_to_document(handle) {
        runtime.retire_computed_style_for_inactive_handle(handle);
        return Err(EmptyComputedStyle::InactiveTarget);
    }
    // The cached verdict only holds while the target's Document is still
    // active: once it retires, its epoch key falls back to the lifecycle
    // floor, which can match the key the verdict was cached under.
    if let Some(value) =
        get_private_value(scope, style, STYLE_DECLARATION_TARGET_EMPTY_COMPUTED_SLOT)
        && value.is_boolean()
    {
        let (document, epoch) = runtime.style_target_context_key(handle);
        if document_is_active(runtime, document)
            && private_key_equals(
                scope,
                style,
                STYLE_DECLARATION_TARGET_CONTEXT_KEY_SLOT,
                [document.index() as u64, epoch],
            )
        {
            return if value.boolean_value(scope) {
                Err(EmptyComputedStyle::InactiveTarget)
            } else {
                Ok(pseudo)
            };
        }
    }
    let empty = match descriptor.target {
        ComputedStyleTargetKey::ChildFrame(_) => {
            // A live declaration follows its Element after adoption. An
            // outgoing Document still becomes empty when it is retired.
            let context = computed_style_target_context(scope, runtime, handle, None);
            let empty = context.returns_empty_style(runtime);
            cache_computed_style_target(scope, runtime, style, handle, context, empty);
            empty
        }
        ComputedStyleTargetKey::PopupDocument(document_handle) => {
            !popup_document_target_is_active(runtime, handle, document_handle)
        }
        ComputedStyleTargetKey::Dynamic => {
            computed_style_target_context(scope, runtime, handle, None).returns_empty_style(runtime)
        }
    };
    if empty {
        runtime.retire_computed_style_for_inactive_handle(handle);
        return Err(EmptyComputedStyle::InactiveTarget);
    }
    Ok(pseudo)
}

/// An Element connected to an active Document but outside its flat tree (an
/// unassigned child of a shadow host) keeps its property names in Chromium;
/// only the values read empty. Detached or retired targets have no names.
fn style_object_lists_empty_computed_names(
    runtime: &PageScriptHost,
    handle: DomHandle,
    reason: EmptyComputedStyle,
) -> bool {
    matches!(reason, EmptyComputedStyle::InactiveTarget)
        && target_is_outside_flat_tree_in_active_document(runtime, handle)
}

fn target_is_outside_flat_tree_in_active_document(
    host: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    let Some(document) = host.dom_host().owner_document_handle(handle) else {
        return false;
    };
    host.dom_host().is_connected_to_document(handle)
        && !computed_style_target_is_in_document_flat_tree(host, handle, document)
        && document_is_active(host, document)
}

/// A Document is active while it is the main Document, the current Document
/// of a child browsing context, or the Document of an open popup.
fn document_is_active(host: &PageScriptHost, document: DomHandle) -> bool {
    document == host.document_handle()
        || host
            .child_browsing_context_host_for_document_handle(document)
            .is_some()
        || host
            .lightweight_popup_id_for_document_handle(document)
            .is_some_and(|popup_id| host.lightweight_popup_is_open(popup_id))
}

fn popup_document_target_is_active(
    runtime: &PageScriptHost,
    target: DomHandle,
    popup_document: DomHandle,
) -> bool {
    let target_document = runtime
        .dom_host()
        .node(target)
        .and_then(crate::dom::native::Node::owner_document);
    target_document == Some(popup_document)
        && computed_style_target_is_in_document_flat_tree(runtime, target, popup_document)
        && runtime
            .lightweight_popup_id_for_document_handle(popup_document)
            .is_some_and(|popup_id| runtime.lightweight_popup_is_open(popup_id))
}

/// Populate the same viewport and availability cache on creation and on a
/// live declaration's first read after its target context changes.
pub(crate) fn cache_computed_style_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: &PageScriptHost,
    style: v8::Local<'s, v8::Object>,
    handle: DomHandle,
    context: ComputedStyleTargetContext,
    empty: bool,
) {
    if matches!(
        context,
        ComputedStyleTargetContext::ChildFrameDocument { .. }
    ) {
        let (document, epoch) = runtime.style_target_context_key(handle);
        cache_private_key(
            scope,
            style,
            STYLE_DECLARATION_TARGET_CONTEXT_KEY_SLOT,
            &[document.index() as u64, epoch],
        );
        let value = v8::Boolean::new(scope, empty);
        set_private_value(
            scope,
            style,
            STYLE_DECLARATION_TARGET_EMPTY_COMPUTED_SLOT,
            value.into(),
        );
    }
    let viewport = if empty {
        StyleViewport::default()
    } else {
        context.viewport(runtime)
    };
    for (slot, value) in [
        (STYLE_DECLARATION_VIEWPORT_WIDTH_SLOT, viewport.width),
        (STYLE_DECLARATION_VIEWPORT_HEIGHT_SLOT, viewport.height),
        (STYLE_DECLARATION_SCREEN_WIDTH_SLOT, viewport.screen_width),
        (STYLE_DECLARATION_SCREEN_HEIGHT_SLOT, viewport.screen_height),
        (
            STYLE_DECLARATION_DEVICE_PIXEL_RATIO_SLOT,
            viewport.device_pixel_ratio,
        ),
    ] {
        let value = value
            .map(|number| v8::Number::new(scope, number).into())
            .unwrap_or_else(|| v8::undefined(scope).into());
        set_private_value(scope, style, slot, value);
    }
}

fn style_object_viewport_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    get_private_value(scope, style, STYLE_DECLARATION_VIEWPORT_WIDTH_SLOT)
        .and_then(|value| value.number_value(scope))
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn style_object_viewport_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    get_private_value(scope, style, STYLE_DECLARATION_VIEWPORT_HEIGHT_SLOT)
        .and_then(|value| value.number_value(scope))
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn style_object_screen_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    get_private_value(scope, style, STYLE_DECLARATION_SCREEN_WIDTH_SLOT)
        .and_then(|value| value.number_value(scope))
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn style_object_screen_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    get_private_value(scope, style, STYLE_DECLARATION_SCREEN_HEIGHT_SLOT)
        .and_then(|value| value.number_value(scope))
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn style_object_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> StyleViewport {
    StyleViewport::new(
        style_object_viewport_width(scope, style),
        style_object_viewport_height(scope, style),
    )
    .with_screen_size(
        style_object_screen_width(scope, style),
        style_object_screen_height(scope, style),
    )
    .with_device_pixel_ratio(
        get_private_value(scope, style, STYLE_DECLARATION_DEVICE_PIXEL_RATIO_SLOT)
            .and_then(|value| value.number_value(scope))
            .filter(|value| value.is_finite() && *value > 0.0),
    )
}

fn style_object_computation_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> StyleComputationContext {
    let read_document = style_object_read_document(scope, style);
    // The caller already resolved this declaration's receiver. Only popup
    // declarations have a pinned read document and use the stored viewport.
    let live_viewport = if read_document.is_none() {
        live_computed_style_viewport(scope, runtime, handle)
    } else {
        None
    };
    let viewport = live_viewport.unwrap_or_else(|| style_object_viewport(scope, style));
    let mut context = StyleComputationContext::new(viewport).with_read_document(read_document);
    if runtime.layout_policy().is_realtime()
        && let Some(document) = runtime.layout_document_for_source(handle)
        && runtime
            .child_browsing_context_host_for_document_handle(document)
            .is_some()
    {
        // A hidden frame has no member tree. A zero-sized frame can still have used values.
        context.boxless_document = runtime
            .with_latest_layout_tree_for_document(document, |_| ())
            .is_none();
    }
    context
}

fn live_computed_style_viewport(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<StyleViewport> {
    if let Some(frame) = computed_style_target_child_frame_handle(scope, runtime, handle) {
        return iframe_handle_viewport(runtime, frame);
    }
    let document = runtime.dom_host().owner_document_handle(handle)?;
    if !computed_style_target_is_in_document_flat_tree(runtime, handle, document) {
        return None;
    }
    Some(style_viewport_for_document(runtime, document))
}

fn style_object_property_count_with_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    mode: StyleMode,
    context: StyleComputationContext,
) -> usize {
    if mode != StyleMode::Computed {
        return style_property_count_with_context(runtime, handle, mode, context);
    }

    // An effect can introduce or remove a custom property between samples
    // without invalidating the document's computed-style generation.
    let animated = || {
        let service = runtime.animation_service();
        service.has_effects()
            && service.affects_path(
                crate::native_bridge::animation::service::animation_owner_for_node(runtime, handle),
                runtime.dom_host(),
                handle,
                None,
            )
    };
    if animated() {
        return style_property_count_with_context(runtime, handle, mode, context);
    }
    let (document, epoch) = runtime.style_target_context_key(handle);
    let generation = runtime.computed_style_cache_generation_for_document(document);
    let key = [document.index() as u64, epoch, generation];
    if private_key_equals(
        scope,
        style,
        STYLE_DECLARATION_COMPUTED_PROPERTY_COUNT_KEY_SLOT,
        key,
    ) && let Some(count) =
        get_private_value(scope, style, STYLE_DECLARATION_COMPUTED_PROPERTY_COUNT_SLOT)
            .and_then(|value| value.uint32_value(scope))
    {
        return count as usize;
    }

    let count = style_property_count_with_context(runtime, handle, mode, context);
    // The first observation can start a CSS animation.
    if animated() {
        return count;
    }
    let count_value = v8::Integer::new_from_unsigned(scope, count as u32);
    set_private_value(
        scope,
        style,
        STYLE_DECLARATION_COMPUTED_PROPERTY_COUNT_SLOT,
        count_value.into(),
    );
    cache_private_key(
        scope,
        style,
        STYLE_DECLARATION_COMPUTED_PROPERTY_COUNT_KEY_SLOT,
        &key,
    );
    count
}

// Store the components in separate BigInt words so equality is exact. V8
// omits high zero words, which the zero-initialized buffer restores.
fn private_key_equals<'s, const N: usize>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
    expected: [u64; N],
) -> bool {
    let Some(value) = get_private_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
    else {
        return false;
    };
    let mut words = [0; N];
    let _ = value.to_words_array(&mut words);
    words == expected
}

fn cache_private_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
    words: &[u64],
) {
    let value = v8::BigInt::new_from_words(scope, false, words)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into());
    set_private_value(scope, object, slot, value);
}

fn style_object_read_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    get_private_value(scope, style, STYLE_DECLARATION_READ_DOCUMENT_SLOT)
        .and_then(|value| value.uint32_value(scope))
        .map(|index| DomHandle::new(index as usize))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComputedStyleTargetContext {
    ActiveDocument,
    PopupDocument {
        document_handle: DomHandle,
    },
    ChildFrameDocument {
        frame_handle: DomHandle,
        rendered: bool,
        in_flat_tree: bool,
    },
    EmptyForDetached,
}

impl ComputedStyleTargetContext {
    pub(crate) fn returns_empty_style(self, host: &PageScriptHost) -> bool {
        match self {
            Self::ActiveDocument | Self::PopupDocument { .. } => false,
            Self::ChildFrameDocument {
                rendered,
                in_flat_tree,
                ..
            } => !in_flat_tree || (!rendered && !host.layout_policy().is_realtime()),
            Self::EmptyForDetached => true,
        }
    }

    pub(crate) fn viewport(self, host: &PageScriptHost) -> StyleViewport {
        match self {
            Self::ChildFrameDocument { frame_handle, .. } => {
                iframe_handle_viewport(host, frame_handle).unwrap_or_default()
            }
            Self::ActiveDocument | Self::PopupDocument { .. } => host.style_viewport(),
            Self::EmptyForDetached => StyleViewport::default(),
        }
    }
}

pub(crate) fn computed_style_target_context(
    scope: &mut v8::PinScope<'_, '_>,
    host: &PageScriptHost,
    handle: DomHandle,
    requesting_child_window: Option<DomHandle>,
) -> ComputedStyleTargetContext {
    let Some(document) = host.dom_host().owner_document_handle(handle) else {
        return ComputedStyleTargetContext::EmptyForDetached;
    };
    if !computed_style_target_is_in_document_flat_tree(host, handle, document) {
        return ComputedStyleTargetContext::EmptyForDetached;
    }
    if let Some(frame_handle) = computed_style_target_child_frame_handle(scope, host, handle)
        .or_else(|| {
            computed_style_target_requesting_child_frame_handle(
                host,
                handle,
                requesting_child_window,
            )
        })
    {
        let rendered = super::rendered_state::ElementRenderedState::read(host, frame_handle)
            .box_state()
            == super::rendered_state::ElementBoxState::Box;
        return ComputedStyleTargetContext::ChildFrameDocument {
            frame_handle,
            rendered,
            in_flat_tree: computed_style_target_is_in_document_flat_tree(host, handle, document),
        };
    }
    if document == host.document_handle() {
        ComputedStyleTargetContext::ActiveDocument
    } else if host
        .lightweight_popup_id_for_document_handle(document)
        .is_some_and(|popup_id| host.lightweight_popup_is_open(popup_id))
    {
        ComputedStyleTargetContext::PopupDocument {
            document_handle: document,
        }
    } else {
        ComputedStyleTargetContext::EmptyForDetached
    }
}

fn computed_style_target_child_frame_handle(
    scope: &mut v8::PinScope<'_, '_>,
    host: &PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    let document_handle = host
        .dom_host()
        .node(handle)
        .and_then(crate::dom::native::Node::owner_document)?;
    host.child_browsing_context_handle_by_document_handle(scope, document_handle)
}

fn computed_style_target_requesting_child_frame_handle(
    host: &PageScriptHost,
    handle: DomHandle,
    requesting_child_window: Option<DomHandle>,
) -> Option<DomHandle> {
    let frame_handle = requesting_child_window?;
    let target_document = host
        .dom_host()
        .node(handle)
        .and_then(crate::dom::native::Node::owner_document)?;
    host.child_browsing_context_document_handle(frame_handle)
        .filter(|document| *document == target_document)
        .map(|_| frame_handle)
}

pub(crate) fn iframe_handle_viewport(
    host: &PageScriptHost,
    frame_handle: DomHandle,
) -> Option<StyleViewport> {
    iframe_handle_viewport_with_depth(host, frame_handle, 0)
}

pub(crate) fn style_viewport_for_document(
    host: &PageScriptHost,
    document: DomHandle,
) -> StyleViewport {
    if document == host.document_handle() {
        return host.style_viewport();
    }
    if let Some(popup_id) = host.lightweight_popup_id_for_document_handle(document)
        && host.lightweight_popup_is_open(popup_id)
    {
        return host
            .window_viewport_surface(crate::native_bridge::OwnerDispatchScope::LightweightPopup(
                popup_id,
            ))
            .map_or_else(
                || host.style_viewport(),
                StyleViewport::from_viewport_surface,
            );
    }
    host.child_browsing_context_host_for_document_handle(document)
        .and_then(|frame| iframe_handle_viewport(host, frame))
        .unwrap_or_default()
}

#[cfg(feature = "devtools")]
pub(crate) fn computed_style_property_values_for_document_snapshot(
    host: &PageScriptHost,
    handles: impl IntoIterator<Item = DomHandle>,
    properties: &[String],
) -> Result<Vec<Vec<String>>, moli_layout::LayoutError> {
    let columns = declaration::SnapshotProperties::new(properties);
    if host.layout_policy().is_realtime() && !properties.is_empty() {
        let handles = handles.into_iter().collect::<Vec<_>>();
        public_layout::prepare_public_style_batch(host, &handles, &columns)?;
        return Ok(sample_style_property_values(host, handles, &columns));
    }
    Ok(sample_style_property_values(host, handles, &columns))
}

#[cfg(any(feature = "devtools", test))]
fn sample_style_property_values(
    host: &PageScriptHost,
    handles: impl IntoIterator<Item = DomHandle>,
    columns: &declaration::SnapshotProperties,
) -> Vec<Vec<String>> {
    map_document_snapshot_styles(
        host,
        handles,
        || columns.empty_values(),
        |read| columns.values_for(read),
    )
}

/// Document export consumes a small set of computed facts. Keep them typed
/// so it doesn't have to serialize and re-interpret a CSS declaration per node.
#[derive(Default)]
pub(crate) struct ComputedStyleExportValues {
    pub(crate) display: Option<style::values::specified::box_::Display>,
    pub(crate) original_display: Option<style::values::specified::box_::Display>,
    pub(crate) visibility: Option<style::computed_values::visibility::T>,
    pub(crate) baseline_shift: Option<style::values::generics::box_::BaselineShiftKeyword>,
    pub(crate) positioned: bool,
    pub(crate) floated: bool,
    pub(crate) flex_column: bool,
    pub(crate) hides_contents: bool,
}

pub(crate) fn computed_style_export_values_for_document_snapshot(
    host: &PageScriptHost,
    handles: impl IntoIterator<Item = DomHandle>,
) -> Vec<ComputedStyleExportValues> {
    map_document_snapshot_styles(host, handles, Default::default, |read| read.export_values())
}

fn map_document_snapshot_styles<T: Default>(
    host: &PageScriptHost,
    handles: impl IntoIterator<Item = DomHandle>,
    hidden_frame: impl Fn() -> T,
    project: impl Fn(&ComputedStyleRead<'_>) -> T,
) -> Vec<T> {
    let mut observation = StyleObservation::new(host);
    let handles = handles.into_iter();
    let mut values = Vec::with_capacity(handles.size_hint().0);
    let mut available = Vec::with_capacity(values.capacity());
    for handle in handles {
        let context = document_snapshot_style_context(host, handle, |handle| {
            observation.target_is_in_flat_tree(handle)
        });
        let value = match context {
            None => T::default(),
            Some(DocumentSnapshotStyleComputation::HiddenChildFrame) => hidden_frame(),
            Some(DocumentSnapshotStyleComputation::Available { .. }) => {
                available.push((values.len(), handle));
                T::default()
            }
        };
        values.push(value);
    }
    observation.prepare_targets(available.iter().map(|&(_, handle)| handle));
    for (index, handle) in available {
        values[index] = project(&observation.read(handle));
    }
    values
}

#[cfg(feature = "devtools")]
pub(crate) fn computed_style_properties_for_inspector_handle(
    host: &PageScriptHost,
    handle: DomHandle,
) -> Result<Option<Vec<(String, String)>>, moli_layout::LayoutError> {
    let Some(node) = host.dom_host().node(handle) else {
        return Ok(None);
    };
    if !node.is_element() {
        return Ok(Some(Vec::new()));
    }
    // The complete computed declaration includes used dimensions. Establish
    // geometry before constructing its viewport-specific style context.
    public_layout::prepare_public_style_read(
        host,
        handle,
        public_layout::StyleReadTarget::AllValues,
    )?;
    let Some(DocumentSnapshotStyleComputation::Available { context }) =
        style_computation_context_for_document_snapshot(host, handle)
    else {
        // Chromium resolves the node identity independently from whether the
        // node currently participates in a rendered document. Preserve that
        // distinction: an existing detached or hidden-frame element has an
        // empty computed declaration, while a missing handle returns None.
        return Ok(Some(Vec::new()));
    };
    Ok(Some(
        ComputedStyleRead::new_with_context(host, handle, context).properties(),
    ))
}

enum DocumentSnapshotStyleComputation {
    Available {
        #[cfg(feature = "devtools")]
        context: StyleComputationContext,
    },
    HiddenChildFrame,
}

#[cfg(feature = "devtools")]
fn style_computation_context_for_document_snapshot(
    host: &PageScriptHost,
    handle: DomHandle,
) -> Option<DocumentSnapshotStyleComputation> {
    document_snapshot_style_context(host, handle, |handle| {
        computed_style_target_is_in_document_flat_tree(host, handle, host.document_handle())
    })
}

fn document_snapshot_style_context(
    host: &PageScriptHost,
    handle: DomHandle,
    target_is_in_flat_tree: impl FnOnce(DomHandle) -> bool,
) -> Option<DocumentSnapshotStyleComputation> {
    let document = host
        .dom_host()
        .node(handle)
        .filter(|node| node.is_element())?
        .owner_document()?;
    if document == host.document_handle() {
        if !target_is_in_flat_tree(handle) {
            return None;
        }
        Some(DocumentSnapshotStyleComputation::Available {
            #[cfg(feature = "devtools")]
            context: StyleComputationContext::new(host.style_viewport())
                .with_read_document(Some(document)),
        })
    } else {
        if !computed_style_target_is_in_document_flat_tree(host, handle, document) {
            return None;
        }
        let frame_handle = host.child_browsing_context_host_for_document_handle(document)?;
        if ComputedStyleRead::new(host, frame_handle)
            .display()
            .is_none()
        {
            return Some(DocumentSnapshotStyleComputation::HiddenChildFrame);
        }
        Some(DocumentSnapshotStyleComputation::Available {
            #[cfg(feature = "devtools")]
            context: StyleComputationContext::new(style_viewport_for_document(host, document))
                .with_read_document(Some(document)),
        })
    }
}

fn iframe_handle_viewport_with_depth(
    host: &PageScriptHost,
    frame_handle: DomHandle,
    depth: usize,
) -> Option<StyleViewport> {
    if depth > 32 {
        return None;
    }
    let parent_document = host
        .dom_host()
        .owner_document_handle(frame_handle)
        .unwrap_or_else(|| host.document_handle());
    let parent_viewport = host
        .child_browsing_context_host_for_document_handle(parent_document)
        .filter(|parent_frame| *parent_frame != frame_handle)
        .and_then(|parent_frame| iframe_handle_viewport_with_depth(host, parent_frame, depth + 1));
    let parent_viewport = parent_viewport.unwrap_or_else(|| host.style_viewport());
    if let Some(viewport) = host.frame_viewport(frame_handle) {
        return Some(
            StyleViewport::new(
                Some(f64::from(viewport.css_width)),
                Some(f64::from(viewport.css_height)),
            )
            .with_screen_size(parent_viewport.screen_width, parent_viewport.screen_height)
            .with_device_pixel_ratio(parent_viewport.device_pixel_ratio),
        );
    }
    Some(
        host.inferred_frame_style_viewport(frame_handle, parent_document, parent_viewport, || {
            let (width, height) = ComputedStyleRead::new_with_context(
                host,
                frame_handle,
                StyleComputationContext::new(parent_viewport),
            )
            .frame_dimensions();
            let width = width.or_else(|| {
                host.dom_host()
                    .get_attribute(frame_handle, "width")
                    .and_then(|value| iframe_width_attribute_viewport_width(&value))
            });
            let height = height
                .or_else(|| {
                    host.dom_host()
                        .get_attribute(frame_handle, "height")
                        .and_then(|value| iframe_dimension_attribute_viewport_size(&value))
                })
                .or(Some(
                    moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE.inner_height,
                ));
            StyleViewport::new(width, height)
                .with_screen_size(parent_viewport.screen_width, parent_viewport.screen_height)
                .with_device_pixel_ratio(parent_viewport.device_pixel_ratio)
        }),
    )
}

fn computed_style_target_is_in_document_flat_tree(
    host: &PageScriptHost,
    handle: DomHandle,
    document: DomHandle,
) -> bool {
    let mut current = handle;
    loop {
        match computed_style_flat_tree_step_for_document(host, current, document) {
            ControlFlow::Break(connected) => return connected,
            ControlFlow::Continue(parent) => current = parent,
        }
    }
}

fn computed_style_flat_tree_step(
    host: &PageScriptHost,
    current: DomHandle,
) -> ControlFlow<bool, DomHandle> {
    computed_style_flat_tree_step_for_document(host, current, host.document_handle())
}

fn computed_style_flat_tree_step_for_document(
    host: &PageScriptHost,
    current: DomHandle,
    document: DomHandle,
) -> ControlFlow<bool, DomHandle> {
    #[cfg(test)]
    snapshot_tests::note_flat_tree_step();
    if let Some(slot) = host.dom_host().assigned_slot_for_node(current) {
        return ControlFlow::Continue(slot);
    }
    let Some(parent) = host
        .dom_host()
        .node(current)
        .and_then(crate::dom::native::Node::parent_node)
    else {
        return ControlFlow::Break(
            current == document
                && host
                    .dom_host()
                    .node(current)
                    .is_some_and(crate::dom::native::Node::is_document),
        );
    };
    if host.dom_host().is_shadow_root(parent) {
        return match host.dom_host().shadow_root_host(parent) {
            Some(shadow_host) => ControlFlow::Continue(shadow_host),
            None => ControlFlow::Break(false),
        };
    }
    if host.dom_host().shadow_root_handle(parent).is_some()
        && computed_style_node_is_slotable_for_flat_tree(host, current)
    {
        return ControlFlow::Break(false);
    }
    if host
        .dom_host()
        .node(parent)
        .is_some_and(|node| node.is_html_element_named("slot"))
        && host.dom_host().containing_shadow_root(parent).is_some()
        && !host
            .dom_host()
            .assigned_nodes_for_slot_with_options(parent, false)
            .is_empty()
    {
        return ControlFlow::Break(false);
    }
    ControlFlow::Continue(parent)
}

fn computed_style_node_is_slotable_for_flat_tree(host: &PageScriptHost, handle: DomHandle) -> bool {
    host.dom_host()
        .node(handle)
        .is_some_and(|node| node.is_element() || node.is_text())
}

pub(crate) fn iframe_width_attribute_viewport_width(value: &str) -> Option<f64> {
    let value = value.trim();
    if let Some(percent) = value
        .strip_suffix('%')
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
    {
        return Some(
            moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE.inner_width * percent / 100.0,
        );
    }
    html_non_negative_integer_prefix(value)
        .filter(|value| *value > 0)
        .map(f64::from)
}

fn iframe_dimension_attribute_viewport_size(value: &str) -> Option<f64> {
    html_non_negative_integer_prefix(value)
        .filter(|value| *value > 0)
        .map(f64::from)
}

fn html_non_negative_integer_prefix(value: &str) -> Option<u32> {
    let mut chars = value.chars().skip_while(|ch| ch.is_ascii_whitespace());
    if chars.clone().next() == Some('+') {
        let _ = chars.next();
    }
    let mut acc: u64 = 0;
    let mut had_digit = false;
    for ch in chars {
        if !ch.is_ascii_digit() {
            break;
        }
        had_digit = true;
        acc = acc
            .saturating_mul(10)
            .saturating_add((ch as u8 - b'0') as u64);
        if acc > u32::MAX as u64 {
            return Some(u32::MAX);
        }
    }
    had_digit.then_some(acc as u32)
}

pub(crate) fn install_style_indexed_handlers<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    // Live styles use field 1 for the reflector and foreign computed
    // styles also carry their producer realm in field 2.
    let instance = template.instance_template(scope);
    assert!(instance.set_internal_field_count(3));
    instance.set_indexed_property_handler(
        v8::IndexedPropertyHandlerConfiguration::new()
            .getter(style_indexed_getter)
            .query(style_indexed_query)
            .enumerator(style_indexed_enumerator),
    );
}

pub(in crate::native_bridge) fn node_style_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    match style_for_element(scope, args.this()) {
        Some(style) => rv.set(style.into()),
        None => throw_type_error(
            scope,
            "Failed to get 'style' on 'Element': Illegal invocation.",
        ),
    }
}

pub(in crate::native_bridge) fn node_style_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let target = match webidl::property_result(
        scope,
        args.this(),
        "style",
        webidl::Context::member("Element", "style"),
    ) {
        Ok(Some(target)) => target,
        Ok(None) => {
            throw_type_error(scope, "Element.style getter did not return an object.");
            return;
        }
        Err(_) => return,
    };
    let Ok(target) = v8::Local::<v8::Object>::try_from(target) else {
        throw_type_error(scope, "Element.style getter did not return an object.");
        return;
    };
    // [PutForwards=cssText] performs ordinary [[Get]] and [[Set]]. This keeps
    // author-defined accessors observable and preserves exceptions from either
    // side. A false [[Set]] result is intentionally ignored by WebIDL.
    let _ = target.set(scope, v8str(scope, "cssText").into(), args.get(0));
}

fn style_for_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let (runtime_ptr, handle) =
        node_runtime_and_handle_from_object_or_detached(scope, receiver).ok()?;
    let context = crate::native_bridge::node_relevant_context(scope, receiver)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    // Windowless elements have native handles too. Sharing their declaration
    // with the handle preserves typed values, held style objects, and attribute
    // synchronization when the element is adopted or connected.
    style_for_element_handle(scope, runtime_ptr, handle)
}

pub(crate) fn style_for_element_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    if !node_is_element(unsafe { &*runtime_ptr }, handle) {
        return None;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    let style = runtime
        .native_bridge_mut()
        .wrap_style(scope, runtime_ptr, handle)?;
    if get_private_value(scope, style, STYLE_DECLARATION_BASE_URL_SLOT).is_none() {
        let base_url = style_base_url(runtime, handle);
        if runtime.dom_host().has_attribute(handle, "style") {
            runtime.ensure_element_inline_style_base_url(handle, base_url.clone());
        }
        if let Some(value) = v8_string(scope, base_url.as_str()) {
            set_private_value(scope, style, STYLE_DECLARATION_BASE_URL_SLOT, value.into());
        }
    }
    Some(style)
}
