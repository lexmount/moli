use moli_layout::LayoutError;
use moli_webapi::element_visibility::parse_check_visibility_options;
use smallvec::SmallVec;

use crate::{
    document_runtime::DomHandle,
    dom::native::{Element, Node},
    native_bridge::PageScriptHost,
    style_engine::{
        ComputedDisplayKind, ComputedTextTransformKind, ComputedTextWrapModeKind,
        ComputedWhiteSpaceCollapseKind,
    },
    webidl,
};

use super::{
    super::node::{
        node_is_element, node_runtime_and_handle_from_args_or_detached,
        node_runtime_and_handle_from_object_or_detached, require_element_method_receiver,
        throw_incompatible_getter_receiver, throw_incompatible_method_receiver,
    },
    styles::StyleObservation,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ElementBoxState {
    Box,
    DisplayContents,
    NoBox,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ElementRenderedStyle {
    pub(super) display: ComputedDisplayKind,
    effective_zoom: f32,
    pub(super) visibility_visible: bool,
    pub(super) hides_contents: bool,
    pub(super) opacity_zero: bool,
    pub(super) text_transform: ComputedTextTransformKind,
    pub(super) white_space_collapse: ComputedWhiteSpaceCollapseKind,
    pub(super) text_wrap_mode: ComputedTextWrapModeKind,
}

impl ElementRenderedStyle {
    pub(super) fn read_in_scope(scope: &mut StyleObservation<'_>, handle: DomHandle) -> Self {
        let style = scope.read(handle);
        let effective_zoom = style
            .computed_values()
            .map_or(1.0, |values| values.effective_zoom.value());
        if let Some(facts) = style.rendered_style_facts() {
            return Self {
                display: facts.display,
                effective_zoom,
                visibility_visible: facts.visibility_visible,
                hides_contents: facts.hides_contents,
                opacity_zero: facts.opacity_zero,
                text_transform: facts.text_transform,
                white_space_collapse: facts.white_space_collapse,
                text_wrap_mode: facts.text_wrap_mode,
            };
        }
        let display_value = style.property("display");
        let display = computed_display_kind(&display_value);
        Self {
            display,
            effective_zoom,
            visibility_visible: style.property("visibility") == "visible",
            hides_contents: fallback_content_visibility_applicable(&display_value)
                && style.property("content-visibility") == "hidden",
            opacity_zero: computed_opacity_is_zero(&style.property("opacity")),
            text_transform: computed_text_transform_kind(&style.property("text-transform")),
            white_space_collapse: computed_white_space_collapse_kind(
                &style.property("white-space-collapse"),
            ),
            text_wrap_mode: computed_text_wrap_mode_kind(&style.property("text-wrap-mode")),
        }
    }
}

fn computed_display_kind(value: &str) -> ComputedDisplayKind {
    match value {
        "none" => ComputedDisplayKind::None,
        "contents" => ComputedDisplayKind::Contents,
        "inline" => ComputedDisplayKind::Inline,
        "inline-block" | "inline-flex" | "inline-grid" | "inline-flow-root" => {
            ComputedDisplayKind::InlineAtomic
        }
        "block" => ComputedDisplayKind::Block,
        "table" => ComputedDisplayKind::Table,
        "inline-table" => ComputedDisplayKind::InlineTable,
        "table-row-group" | "table-header-group" | "table-footer-group" | "table-column"
        | "table-column-group" => ComputedDisplayKind::TableInternal,
        "table-row" => ComputedDisplayKind::TableRow,
        "table-cell" => ComputedDisplayKind::TableCell,
        "list-item" => ComputedDisplayKind::ListItem,
        _ => ComputedDisplayKind::Other,
    }
}

fn fallback_content_visibility_applicable(display: &str) -> bool {
    !matches!(
        display,
        "none"
            | "contents"
            | "inline"
            | "table"
            | "inline-table"
            | "table-row-group"
            | "table-column"
            | "table-column-group"
            | "table-header-group"
            | "table-footer-group"
            | "table-row"
            | "table-caption"
    )
}

fn computed_text_transform_kind(value: &str) -> ComputedTextTransformKind {
    value
        .split_ascii_whitespace()
        .find_map(|value| match value.to_ascii_lowercase().as_str() {
            "none" => Some(ComputedTextTransformKind::None),
            "uppercase" => Some(ComputedTextTransformKind::Uppercase),
            "lowercase" => Some(ComputedTextTransformKind::Lowercase),
            "capitalize" => Some(ComputedTextTransformKind::Capitalize),
            _ => None,
        })
        .unwrap_or(ComputedTextTransformKind::Other)
}

fn computed_white_space_collapse_kind(value: &str) -> ComputedWhiteSpaceCollapseKind {
    match value {
        "collapse" => ComputedWhiteSpaceCollapseKind::Collapse,
        "preserve" => ComputedWhiteSpaceCollapseKind::Preserve,
        "preserve-breaks" => ComputedWhiteSpaceCollapseKind::PreserveBreaks,
        "break-spaces" => ComputedWhiteSpaceCollapseKind::BreakSpaces,
        _ => ComputedWhiteSpaceCollapseKind::Other,
    }
}

fn computed_text_wrap_mode_kind(value: &str) -> ComputedTextWrapModeKind {
    match value {
        "wrap" => ComputedTextWrapModeKind::Wrap,
        "nowrap" => ComputedTextWrapModeKind::NoWrap,
        _ => ComputedTextWrapModeKind::Other,
    }
}

/// Computed facts from an element's rendered ancestor path.
pub(super) struct ElementRenderedState {
    display_box: ElementBoxState,
    skipped_by_ancestor: bool,
    target_style: Option<ElementRenderedStyle>,
    has_content_visibility_lock: bool,
    has_zero_opacity: bool,
}

/// Skipping content under content-visibility does not suspend an embedded
/// document's load. A display:none subtree still has no owner box.
pub(in crate::native_bridge) fn can_load_embedded_document(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    ElementRenderedState::read(runtime, handle).display_box == ElementBoxState::Box
}

pub(crate) fn element_is_being_rendered(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    ElementRenderedState::read(runtime, handle).box_state() == ElementBoxState::Box
}

pub(crate) fn rendered_text_sources(
    scope: &mut StyleObservation<'_>,
    document: DomHandle,
    sources: &[DomHandle],
) -> Result<HashSet<DomHandle>, LayoutError> {
    let mut rendered = match super::geometry::observable_sources_with_fragments(
        scope.runtime(),
        document,
        sources,
    ) {
        Ok(rendered) => rendered,
        Err(LayoutError::NoLayoutSnapshot) => HashSet::new(),
        Err(error) => return Err(error),
    };
    // An on-demand layout snapshot can predate DOM edits in this script turn.
    // Resolve missing text sources against the current rendered tree.
    for &source in sources {
        if !rendered.contains(&source) && text_source_is_in_rendered_content(scope, source) {
            rendered.insert(source);
        }
    }
    Ok(rendered)
}

fn text_source_is_in_rendered_content(scope: &mut StyleObservation<'_>, handle: DomHandle) -> bool {
    let state = ElementRenderedState::read_in_scope(scope, handle);
    if state.box_state() == ElementBoxState::NoBox
        || !state
            .path
            .iter()
            .find_map(|entry| entry.style)
            .is_some_and(|style| style.visibility_visible)
    {
        return false;
    }
    rendered_dom_ancestors(scope.runtime(), handle)
        .all(|element| !rendered_element_ignores_dom_children(element) && !element.is_html_select())
}

pub(super) fn rendered_dom_ancestors(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> impl Iterator<Item = &Element> {
    let document = runtime.dom_host().owner_document_handle(handle);
    std::iter::successors(rendered_tree_parent(runtime, handle), move |parent| {
        rendered_tree_parent(runtime, *parent)
    })
    .take_while(move |parent| Some(*parent) != document)
    .filter_map(move |parent| runtime.dom_host().node(parent)?.as_element())
}

pub(super) fn rendered_element_ignores_dom_children(element: &Element) -> bool {
    element.is_html_element("input")
        || element.is_html_element("textarea")
        || element.is_html_element("iframe")
        || element.is_html_element("audio")
        || element.is_html_element("video")
        || element.is_html_element("canvas")
        || element.is_html_element("object")
        || element.is_html_element("img")
        || element.is_html_element("embed")
        || (element.namespace() == "http://www.w3.org/2000/svg"
            && (matches!(element.local_name(), "desc" | "metadata" | "stop" | "title")
                || svg_local_name_is_non_rendered_container(element.local_name())))
}

pub(crate) fn svg_local_name_is_non_rendered_container(local_name: &str) -> bool {
    matches!(
        local_name,
        "clipPath" | "defs" | "marker" | "mask" | "pattern" | "symbol"
    )
}

impl ElementRenderedState {
    pub(super) fn read(runtime: &PageScriptHost, handle: DomHandle) -> Self {
        let mut scope = StyleObservation::new(runtime);
        Self::read_in_scope(&mut scope, handle)
    }

    pub(super) fn read_in_scope(scope: &mut StyleObservation<'_>, handle: DomHandle) -> Self {
        let runtime = scope.runtime();
        let mut state = Self {
            display_box: ElementBoxState::Box,
            skipped_by_ancestor: false,
            target_style: None,
            has_content_visibility_lock: false,
            has_zero_opacity: false,
        };
        if super::details_dialog::node_is_hidden_by_details(scope, handle) {
            state.display_box = ElementBoxState::NoBox;
            state.has_content_visibility_lock = true;
            return state;
        }

        let dom = runtime.dom_host();
        let mut current = handle;
        // DOM insertion and slot assignment keep flat-tree ancestry acyclic.
        // Frame ownership extends the walk through separate document trees.
        let mut documents = SmallVec::<[DomHandle; 4]>::new();
        loop {
            if dom.element(current).is_some() {
                let style = ElementRenderedStyle::read_in_scope(scope, current);
                state.record_style(style, current == handle);
            }
            let parent = if dom.node(current).is_some_and(Node::is_document) {
                if documents.contains(&current) {
                    break;
                }
                documents.push(current);
                runtime.child_browsing_context_host_for_document_handle(current)
            } else {
                dom.flat_tree_parent(current)
            };
            if let Some(parent) = parent {
                current = parent;
            } else if is_active_render_tree_root(runtime, current) {
                return state;
            } else {
                break;
            }
        }
        state.display_box = ElementBoxState::NoBox;
        state.has_content_visibility_lock = false;
        state
    }

    fn record_style(&mut self, style: ElementRenderedStyle, is_target: bool) {
        if is_target {
            self.target_style = Some(style);
            if style.display == ComputedDisplayKind::Contents {
                self.display_box = ElementBoxState::DisplayContents;
            }
        }
        // The outermost suppression determines whether there is an active lock.
        // A display:none subtree cannot create a lock inside itself.
        if style.display == ComputedDisplayKind::None {
            self.display_box = ElementBoxState::NoBox;
            self.has_content_visibility_lock = false;
        } else if style.hides_contents {
            self.has_content_visibility_lock = true;
            self.skipped_by_ancestor |= !is_target;
        }
        self.has_zero_opacity |= style.opacity_zero;
    }

    pub(super) fn box_state(&self) -> ElementBoxState {
        if self.skipped_by_ancestor {
            ElementBoxState::NoBox
        } else {
            self.display_box
        }
    }

    pub(super) fn has_content_visibility_lock(&self) -> bool {
        self.has_content_visibility_lock
    }

    pub(super) fn target_style(&self) -> Option<&ElementRenderedStyle> {
        self.target_style.as_ref()
    }

    /// Returns the cumulative CSS zoom of the target's generated box.
    fn current_css_zoom(&self) -> f64 {
        if self.box_state() != ElementBoxState::Box {
            return 1.0;
        }
        self.target_style()
            .map_or(1.0, |style| f64::from(style.effective_zoom))
    }
}

pub(super) fn rendered_child_participates_in_flat_tree(
    scope: &mut StyleObservation<'_>,
    parent: DomHandle,
    child: DomHandle,
) -> bool {
    let runtime = scope.runtime();
    if !super::details_dialog::details_child_participates(scope, parent, child) {
        return false;
    }
    runtime
        .dom_host()
        .composed_parent(child)
        .is_some_and(|flat_parent| {
            flat_parent == parent
                || ElementRenderedState::read_in_scope(scope, child).box_state()
                    != ElementBoxState::NoBox
        })
}

fn is_active_render_tree_root(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    if handle == runtime.document_handle()
        && runtime
            .dom_host()
            .node(handle)
            .is_some_and(Node::is_document)
    {
        return true;
    }
    runtime
        .lightweight_popup_id_for_document_handle(handle)
        .is_some_and(|popup_id| runtime.lightweight_popup_is_open(popup_id))
}

pub(super) fn node_check_visibility_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_args_or_detached(scope, &args)
    else {
        throw_incompatible_method_receiver(scope, "Element", "checkVisibility");
        rv.set_bool(false);
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !require_element_method_receiver(scope, runtime, handle, "checkVisibility") {
        rv.set_bool(false);
        return;
    }
    let options = match parse_check_visibility_options(scope, &args) {
        Ok(options) => options,
        Err(error) => {
            webidl::throw_error(scope, &error);
            rv.set_bool(false);
            return;
        }
    };

    let rendered_state = ElementRenderedState::read(runtime, handle);
    if rendered_state.box_state() != ElementBoxState::Box {
        rv.set_bool(false);
        return;
    }

    let Some(target_style) = rendered_state.target_style() else {
        rv.set_bool(false);
        return;
    };
    if (options.check_visibility_css || options.visibility_property)
        && !target_style.visibility_visible
    {
        rv.set_bool(false);
        return;
    }

    if (options.check_opacity || options.opacity_property) && rendered_state.has_zero_opacity {
        rv.set_bool(false);
        return;
    }

    // Moli does not skip offscreen `content-visibility:auto` subtrees because
    // it intentionally has no viewport-driven layout locking. The option is
    // still parsed so its Web IDL behavior matches Chromium.
    let _ = options.content_visibility_auto;
    rv.set_bool(true);
}

pub(super) fn node_current_css_zoom_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        throw_incompatible_getter_receiver(scope, "Element", "currentCSSZoom");
        rv.set(v8::Number::new(scope, 1.0).into());
        return;
    };
    let runtime = unsafe { &*runtime_ptr };
    if !node_is_element(runtime, handle) {
        throw_incompatible_getter_receiver(scope, "Element", "currentCSSZoom");
        rv.set(v8::Number::new(scope, 1.0).into());
        return;
    }

    let zoom = ElementRenderedState::read(runtime, handle).current_css_zoom();
    rv.set(v8::Number::new(scope, zoom).into());
}

fn computed_opacity_is_zero(value: &str) -> bool {
    let value = value.trim();
    if let Some(percent) = value.strip_suffix('%') {
        return percent.trim().parse::<f64>().ok() == Some(0.0);
    }
    value.parse::<f64>().ok() == Some(0.0)
}
