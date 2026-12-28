use std::collections::HashSet;
use std::sync::Arc;

use super::block_selection::{is_inline_node, node_edges, ordered_selection, selection_overlap};
use super::bookmarks::{
    SelectionBookmark, restore_editing_selection, split_bookmarked_element, split_bookmarked_text,
};
use super::{
    boundary_at_ancestor_edge, copy_editing_element, create_editing_element,
    editing_boundary_length, fragment_insertion_point, is_prohibited_paragraph_child, is_text,
    lift_editing_boundary, move_editing_nodes, range_insert_node_at_boundary,
    unwrap_editing_element,
};
use crate::context_bootstrap::{selection::selection_range, selection_value_for_window};
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, DomStringValue, Node};
use crate::native_bridge::document::{XHTML_NS, node_has_rich_editing_host};
use crate::native_bridge::element::{
    StyleObservation, raw_inline_style_property_value, set_style_property_from_object,
    style_for_element_handle,
};
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};
use crate::style_engine::ComputedDisplayKind;
use crate::util::node_wrapper_from_handle;
use style::values::computed::font::FontStyle;
use style_traits::ToCss;

const FONT_FAMILY: &str = "font-family";

#[derive(Clone, Copy)]
pub(crate) enum EditingFont {
    Bold,
    Italic,
}

impl EditingFont {
    const ALL: [Self; 2] = [Self::Bold, Self::Italic];

    fn other(self) -> Self {
        match self {
            Self::Bold => Self::Italic,
            Self::Italic => Self::Bold,
        }
    }

    fn property(self) -> &'static str {
        match self {
            Self::Bold => "font-weight",
            Self::Italic => "font-style",
        }
    }

    fn value(self, enabled: bool) -> &'static str {
        match (self, enabled) {
            (Self::Bold, true) => "bold",
            (Self::Italic, true) => "italic",
            (_, false) => "normal",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Bold => "b",
            Self::Italic => "i",
        }
    }

    fn is_semantic(self, node: &Node) -> bool {
        let equivalent = match self {
            Self::Bold => "strong",
            Self::Italic => "em",
        };
        node.is_html_element_named(self.tag()) || node.is_html_element_named(equivalent)
    }

    fn is_active(self, observation: &mut StyleObservation<'_>, node: DomHandle) -> bool {
        let runtime = observation.runtime();
        let dom = runtime.dom_host();
        let element = if is_text(runtime, node) {
            dom.parent_node(node)
        } else {
            Some(node)
        };
        element
            .and_then(|element| observation.read(element).computed_values())
            .is_some_and(|style| {
                let font = style.get_font();
                match self {
                    Self::Bold => font.font_weight.value() >= 600.0,
                    Self::Italic => font.font_style != FontStyle::NORMAL,
                }
            })
    }
}

#[derive(Clone)]
struct EditingFontFamily {
    css_value: Arc<str>,
    needs_css: bool,
}

impl EditingFontFamily {
    fn parse(value: &str) -> Option<Self> {
        let property =
            moli_css_parse::parse_cssom_property_without_document(FONT_FAMILY, value, false)?;
        let css_value = property.value()?;
        if css_value.is_empty() {
            return None;
        }
        let needs_css = property.has_unresolved_value()
            || matches!(
                css_value.as_str(),
                "inherit" | "initial" | "unset" | "revert" | "revert-layer"
            );
        Some(Self {
            css_value: Arc::from(css_value),
            needs_css,
        })
    }
}

#[derive(Clone, Copy)]
enum FontChange<'a> {
    Toggle(EditingFont, bool),
    Family(&'a EditingFontFamily),
}

impl<'a> FontChange<'a> {
    fn property(self) -> &'static str {
        match self {
            Self::Toggle(font, _) => font.property(),
            Self::Family(_) => FONT_FAMILY,
        }
    }

    fn css_value(self) -> &'a str {
        match self {
            Self::Toggle(font, enabled) => font.value(enabled),
            Self::Family(family) => &family.css_value,
        }
    }

    fn legacy_tag(self, css: bool) -> Option<&'static str> {
        if css {
            return None;
        }
        match self {
            Self::Toggle(font, true) => Some(font.tag()),
            Self::Family(family) if !family.needs_css => Some("font"),
            _ => None,
        }
    }

    fn declaration(self) -> String {
        format!("{}: {};", self.property(), self.css_value())
    }

    fn matches(self, observation: &mut StyleObservation<'_>, node: DomHandle) -> bool {
        match self {
            Self::Toggle(font, enabled) => font.is_active(observation, node) == enabled,
            Self::Family(family) => {
                if family.needs_css {
                    // A CSS-wide value or var() has no fixed computed family.
                    let runtime = observation.runtime();
                    return std::iter::successors(Some(node), |&node| {
                        runtime.dom_host().parent_node(node)
                    })
                    .find(|&node| self.specified(runtime, node))
                    .and_then(|node| raw_inline_style_property_value(runtime, node, FONT_FAMILY))
                    .is_some_and(|value| value == *family.css_value);
                }
                effective_font_family(observation, node)
                    .is_some_and(|value| value.eq_ignore_ascii_case(&family.css_value))
            }
        }
    }

    fn specified(self, runtime: &PageScriptHost, node: DomHandle) -> bool {
        let Some(element) = runtime.dom_host().node(node) else {
            return false;
        };
        let presentation = match self {
            Self::Toggle(font, _) => font.is_semantic(element),
            Self::Family(_) => element.as_element().is_some_and(|element| {
                element.is_html_element("font") && element.has_attribute("face")
            }),
        };
        presentation || raw_inline_style_property_value(runtime, node, self.property()).is_some()
    }

    fn preserves_other_wrapper(self, node: &Node) -> bool {
        match self {
            Self::Toggle(font, _) => font.other().is_semantic(node),
            Self::Family(_) => EditingFont::ALL
                .into_iter()
                .any(|font| font.is_semantic(node)),
        }
    }

    fn can_inherit_through(self, observation: &mut StyleObservation<'_>, node: DomHandle) -> bool {
        if !matches!(self, Self::Family(_)) {
            return true;
        }
        let dom = observation.runtime().dom_host();
        let Some(parent) = dom.parent_node(node) else {
            return false;
        };
        effective_font_family(observation, node) == effective_font_family(observation, parent)
    }
}

fn effective_font_family(
    observation: &mut StyleObservation<'_>,
    node: DomHandle,
) -> Option<String> {
    let runtime = observation.runtime();
    let element = if is_text(runtime, node) {
        runtime.dom_host().parent_node(node)?
    } else {
        node
    };
    Some(
        observation
            .read(element)
            .computed_values()?
            .clone_font_family()
            .to_css_string(),
    )
}

#[derive(Clone)]
pub(crate) struct EditingFontOverrides {
    pub(crate) host: DomHandle,
    bold: Option<bool>,
    italic: Option<bool>,
    family: Option<EditingFontFamily>,
}

impl EditingFontOverrides {
    fn get(&self, font: EditingFont) -> Option<bool> {
        match font {
            EditingFont::Bold => self.bold,
            EditingFont::Italic => self.italic,
        }
    }

    fn set(&mut self, value: FontChange<'_>) {
        match value {
            FontChange::Toggle(EditingFont::Bold, enabled) => self.bold = Some(enabled),
            FontChange::Toggle(EditingFont::Italic, enabled) => self.italic = Some(enabled),
            FontChange::Family(family) => self.family = Some(family.clone()),
        }
    }

    fn changes(&self) -> [Option<FontChange<'_>>; 3] {
        [
            self.family.as_ref().map(FontChange::Family),
            self.bold
                .map(|value| FontChange::Toggle(EditingFont::Bold, value)),
            self.italic
                .map(|value| FontChange::Toggle(EditingFont::Italic, value)),
        ]
    }
}

pub(crate) fn editing_fonts_at_caret(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
) -> Option<EditingFontOverrides> {
    let overrides = runtime.document_editing_font_overrides(document)?;
    let point = runtime.document_editing_selection(document)?;
    (overrides.host == host
        && point.start == point.end
        && node_has_rich_editing_host(runtime, document, host, point.start.container))
    .then_some(overrides)
}

pub(crate) struct EditingFontState {
    pub(crate) active: bool,
    pub(crate) indeterminate: bool,
}

pub(crate) struct EditingFontFamilyState {
    pub(crate) value: String,
    pub(crate) indeterminate: bool,
}

pub(crate) fn editable_selection_font_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    font: EditingFont,
) -> Option<EditingFontState> {
    let bounds = ordered_selection(runtime, document)?;
    let selected = FontSelection::new(runtime, document, host, bounds)?;
    Some(selected.state(runtime, document, host, bounds[0], font))
}

pub(crate) fn toggle_editable_selection_font(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    font: EditingFont,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let bounds = ordered_selection(runtime, document)?;
    let selected = FontSelection::new(runtime, document, host, bounds)?;
    let enabled = !selected
        .state(runtime, document, host, bounds[0], font)
        .active;
    selected.apply(
        scope,
        runtime_ptr,
        document,
        host,
        bounds,
        FontChange::Toggle(font, enabled),
    )
}

pub(crate) fn set_editable_selection_font_family(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    value: &str,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let bounds = ordered_selection(runtime, document)?;
    let Some(family) = EditingFontFamily::parse(value) else {
        return Some(false);
    };
    FontSelection::new(runtime, document, host, bounds)?.apply(
        scope,
        runtime_ptr,
        document,
        host,
        bounds,
        FontChange::Family(&family),
    )
}

pub(crate) fn editable_selection_font_family_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: Option<DomHandle>,
) -> Option<EditingFontFamilyState> {
    let bounds = ordered_selection(runtime, document)?;
    let mut observation = StyleObservation::new(runtime);
    let selection = if let Some(host) = host {
        FontSelection::new(runtime, document, host, bounds)?
    } else {
        FontSelection::default()
    };
    let mut families = selection
        .leaves
        .iter()
        .filter_map(|&node| effective_font_family(&mut observation, node));
    if let Some(value) = families.next() {
        let indeterminate = families.any(|family| !family.eq_ignore_ascii_case(&value));
        return Some(EditingFontFamilyState {
            value,
            indeterminate,
        });
    }
    let value = runtime
        .document_editing_font_overrides(document)
        .filter(|overrides| Some(overrides.host) == host)
        .and_then(|overrides| overrides.family.map(|family| family.css_value.to_string()))
        .or_else(|| effective_font_family(&mut observation, bounds[0].container))
        .unwrap_or_default();
    Some(EditingFontFamilyState {
        value,
        indeterminate: false,
    })
}

#[derive(Default)]
struct FontSelection {
    leaves: Vec<DomHandle>,
    elements: Vec<DomHandle>,
}

impl FontSelection {
    fn apply(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        bounds: [Boundary; 2],
        change: FontChange<'_>,
    ) -> Option<bool> {
        let runtime = unsafe { &*runtime_ptr };
        if self.leaves.is_empty() {
            let mut overrides = runtime
                .document_editing_font_overrides(document)
                .filter(|overrides| overrides.host == host)
                .unwrap_or(EditingFontOverrides {
                    host,
                    bold: None,
                    italic: None,
                    family: None,
                });
            overrides.set(change);
            unsafe { &mut *runtime_ptr }.set_document_editing_font_overrides(document, overrides);
            return Some(false);
        }
        if matches!(change, FontChange::Family(_)) {
            let mut observation = StyleObservation::new(runtime);
            if self
                .leaves
                .iter()
                .all(|&node| change.matches(&mut observation, node))
                && !self
                    .elements
                    .iter()
                    .any(|&node| change.specified(runtime, node))
            {
                return Some(false);
            }
        }

        let dom = runtime.dom_host();
        let mut bookmarks = [
            SelectionBookmark::new(dom, bounds[0], false),
            SelectionBookmark::new(dom, bounds[1], true),
        ];
        let backward = runtime.document_selection_is_backward(document);
        let css = css_styling_enabled(runtime, document);
        let window = scope.get_current_context().global(scope);
        let selection = selection_value_for_window(scope, window)?;
        let range = selection_range(scope, selection)?;
        with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            let mut edit = FontEdit {
                scope,
                runtime_ptr,
                document,
                host,
                change,
                css,
                bookmarks: &mut bookmarks,
            };
            let changed = edit.apply()?;
            if changed {
                restore_editing_selection(
                    scope,
                    unsafe { &*runtime_ptr }.dom_host(),
                    selection,
                    range,
                    &bookmarks,
                    backward,
                )?;
            }
            Some(changed)
        })
    }

    fn new(
        runtime: &PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        [start, end]: [Boundary; 2],
    ) -> Option<Self> {
        let mut selected = Self::default();
        if start == end {
            return Some(selected);
        }
        let dom = runtime.dom_host();
        let start = lift_editing_boundary(dom, host, start, false);
        let end = lift_editing_boundary(dom, host, end, true);
        let mut observation = StyleObservation::new(runtime);
        let mut pending = dom.child_handles_reversed(host).collect::<Vec<_>>();
        while let Some(handle) = pending.pop() {
            let Some([first, last]) = selection_overlap(dom, handle, [start, end])? else {
                continue;
            };
            if !node_has_rich_editing_host(runtime, document, host, handle) {
                continue;
            }
            let node = dom.node(handle)?;
            if is_text(runtime, handle) {
                let length = editing_boundary_length(dom, node, handle);
                let from = first.map_or(0, |point| point.offset as usize);
                let to = last.map_or(length, |point| point.offset as usize);
                if from < to && to <= length {
                    selected.leaves.push(handle);
                }
                continue;
            }
            let Some(element) = node.as_element() else {
                continue;
            };
            if element.namespace() != XHTML_NS
                || matches!(element.local_name(), "script" | "style" | "template")
                || observation
                    .read(handle)
                    .rendered_style_facts()
                    .is_some_and(|style| style.display == ComputedDisplayKind::None)
            {
                continue;
            }
            if first.is_none() && last.is_none() {
                selected.elements.push(handle);
                if matches!(element.local_name(), "img" | "br") {
                    selected.leaves.push(handle);
                }
            }
            pending.extend(dom.child_handles_reversed(handle));
        }
        Some(selected)
    }

    fn state(
        &self,
        runtime: &PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        start: Boundary,
        font: EditingFont,
    ) -> EditingFontState {
        let mut observation = StyleObservation::new(runtime);
        if self.leaves.is_empty() {
            let active = runtime
                .document_editing_font_overrides(document)
                .filter(|overrides| overrides.host == host)
                .and_then(|overrides| overrides.get(font))
                .unwrap_or_else(|| font.is_active(&mut observation, start.container));
            return EditingFontState {
                active,
                indeterminate: false,
            };
        }
        let active = self
            .leaves
            .iter()
            .filter(|&&leaf| font.is_active(&mut observation, leaf))
            .count();
        EditingFontState {
            active: active == self.leaves.len(),
            indeterminate: active != 0 && active != self.leaves.len(),
        }
    }
}

struct FontEdit<'a, 's, 'p> {
    scope: &'a mut v8::PinScope<'s, 'p>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    change: FontChange<'a>,
    css: bool,
    bookmarks: &'a mut [SelectionBookmark; 2],
}

impl FontEdit<'_, '_, '_> {
    fn apply(&mut self) -> Option<bool> {
        let mut changed = self.split_endpoint(true)?;
        changed |= self.split_endpoint(false)?;
        for node in self.selection()?.elements {
            changed |= self.clear_conflicting_style(node)?;
        }
        let selection = self.selection()?;
        let targets = self.wrapping_targets(&selection);
        for target in targets {
            self.wrap(target, self.css)?;
            changed = true;
        }
        // An inline wrapper cannot override a descendant's own CSS rule.
        // Apply the value directly to the remaining leaves in that case.
        for leaf in selection.leaves {
            if self.matches(leaf) {
                continue;
            }
            if is_text(self.runtime(), leaf) {
                if self.can_wrap(leaf) {
                    self.wrap(leaf, true)?;
                    changed = true;
                }
            } else {
                self.write_property(leaf, self.change.css_value())?;
                changed = true;
            }
        }
        Some(changed)
    }

    fn selection(&self) -> Option<FontSelection> {
        FontSelection::new(
            self.runtime(),
            self.document,
            self.host,
            [
                self.bookmarks[0].resolve(self.dom())?,
                self.bookmarks[1].resolve(self.dom())?,
            ],
        )
    }

    fn split_endpoint(&mut self, end: bool) -> Option<bool> {
        let mut point = self.bookmarks[usize::from(end)].resolve(self.dom())?;
        let node = self.dom().node(point.container)?;
        let split_text = is_text(self.runtime(), point.container)
            && point.offset != 0
            && (point.offset as usize) < editing_boundary_length(self.dom(), node, point.container);
        if split_text {
            point =
                split_bookmarked_text(self.scope, self.runtime_ptr, point, end, self.bookmarks)?;
        } else {
            point = lift_editing_boundary(self.dom(), self.host, point, end);
        }
        let ancestor =
            std::iter::successors(Some(point.container), |&node| self.dom().parent_node(node))
                .take_while(|&node| {
                    node != self.host
                        && self.is_editable(node)
                        && is_inline_node(self.runtime(), node)
                })
                .filter(|&node| {
                    self.change.specified(self.runtime(), node)
                        && !self.matches(node)
                        && boundary_at_ancestor_edge(self.dom(), point, node).is_none()
                })
                .last();
        let Some(ancestor) = ancestor else {
            return Some(split_text);
        };
        loop {
            let element = point.container;
            point = split_bookmarked_element(self.scope, self.runtime_ptr, point, self.bookmarks)?;
            if element == ancestor {
                return Some(true);
            }
        }
    }

    fn clear_conflicting_style(&mut self, node: DomHandle) -> Option<bool> {
        let element = self.dom().node(node)?.as_element()?;
        let family_command = matches!(self.change, FontChange::Family(_));
        if !self.change.specified(self.runtime(), node)
            || (!family_command && self.matches(node))
            || !self.subtree_is_editable(node)
        {
            return Some(false);
        }
        let remove_tag = matches!(self.change, FontChange::Toggle(font, false) if font.is_semantic(self.dom().node(node)?))
            && !element.has_attribute("is");
        let remove_face =
            family_command && element.is_html_element("font") && element.has_attribute("face");
        let has_property =
            raw_inline_style_property_value(self.runtime(), node, self.change.property()).is_some();
        if has_property {
            self.write_property(node, "")?;
        }
        if remove_face {
            unsafe { &mut *self.runtime_ptr }
                .remove_attribute_ns_appending_to_current_reaction_queue(
                    self.scope,
                    self.runtime_ptr,
                    node,
                    None,
                    "face",
                );
        }
        let element = self.dom().node(node)?.as_element()?;
        let empty_style_wrapper = (has_property && element.is_html_element("span") || remove_face)
            && element.attributes().is_empty()
            && is_inline_node(self.runtime(), node);
        if (remove_tag && element.attributes().is_empty()) || empty_style_wrapper {
            unwrap_editing_element(self.scope, self.runtime_ptr, node, self.bookmarks)?;
        } else if remove_tag {
            self.replace_with_span(node)?;
        }
        Some(has_property || remove_tag || remove_face)
    }

    fn replace_with_span(&mut self, node: DomHandle) -> Option<()> {
        let (before, _) = node_edges(self.dom(), node)?;
        let children = self.dom().child_handles(node).collect::<Vec<_>>();
        let runtime = unsafe { &mut *self.runtime_ptr };
        let span = copy_editing_element(runtime, self.document, node, "span", false)?;
        runtime
            .insert_before_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                before.container,
                span,
                Some(node),
            )
            .then_some(())?;
        move_editing_nodes(self.scope, self.runtime_ptr, children, span, None)?;
        unsafe { &mut *self.runtime_ptr }
            .remove_child_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                before.container,
                node,
            )
            .then_some(())?;
        for bookmark in &mut *self.bookmarks {
            bookmark.follow_replaced_node(node, span);
        }
        Some(())
    }

    fn wrapping_targets(&self, selection: &FontSelection) -> Vec<DomHandle> {
        let contained: HashSet<_> = selection.elements.iter().copied().collect();
        let mut observation = StyleObservation::new(self.runtime());
        let mut seen = HashSet::new();
        let mut targets = Vec::new();
        let keeps_existing_wrapper = |node| {
            self.dom()
                .node(node)
                .is_some_and(|node| self.change.preserves_other_wrapper(node))
                && selection
                    .leaves
                    .first()
                    .zip(selection.leaves.last())
                    .is_some_and(|(&first, &last)| {
                        let dom = self.dom().dom();
                        dom.is_ancestor(node, first) && dom.is_ancestor(node, last)
                    })
        };
        for &leaf in &selection.leaves {
            if self.change.matches(&mut observation, leaf) {
                continue;
            }
            let target = std::iter::successors(Some(leaf), |&node| self.dom().parent_node(node))
                .take_while(|&node| {
                    self.can_wrap(node)
                        && (node == leaf
                            || (contained.contains(&node)
                                && !self.change.specified(self.runtime(), node)
                                && !keeps_existing_wrapper(node)
                                && is_inline_node(self.runtime(), node)
                                && self.subtree_is_editable(node)
                                && !self.change.matches(&mut observation, node)
                                && self.change.can_inherit_through(&mut observation, node)))
                })
                .last();
            if let Some(target) = target
                && seen.insert(target)
            {
                targets.push(target);
            }
        }
        targets.retain(|&target| {
            std::iter::successors(self.dom().parent_node(target), |&parent| {
                self.dom().parent_node(parent)
            })
            .take_while(|&parent| parent != self.host)
            .all(|parent| !seen.contains(&parent))
        });
        targets
    }

    fn wrap(&mut self, node: DomHandle, css: bool) -> Option<()> {
        let parent = self.dom().parent_node(node)?;
        let previous = self
            .dom()
            .previous_sibling(node)
            .filter(|&sibling| self.compatible_wrapper(sibling, css));
        let next = self
            .dom()
            .next_sibling(node)
            .filter(|&sibling| self.compatible_wrapper(sibling, css));
        if let Some(previous) = previous {
            move_editing_nodes(self.scope, self.runtime_ptr, [node], previous, None)?;
            if let Some(next) = next {
                self.merge_wrappers(previous, next)?;
            }
        } else if let Some(next) = next {
            let first_child = self.dom().first_child(next);
            move_editing_nodes(self.scope, self.runtime_ptr, [node], next, first_child)?;
        } else {
            let runtime = unsafe { &mut *self.runtime_ptr };
            let wrapper = create_font_wrapper(runtime, self.document, self.change, css);
            runtime
                .insert_before_appending_to_current_reaction_queue(
                    self.scope,
                    self.runtime_ptr,
                    parent,
                    wrapper,
                    Some(node),
                )
                .then_some(())?;
            move_editing_nodes(self.scope, self.runtime_ptr, [node], wrapper, None)?;
        }
        Some(())
    }

    fn compatible_wrapper(&self, node: DomHandle, css: bool) -> bool {
        let Some(element) = self.dom().node(node).and_then(Node::as_element) else {
            return false;
        };
        let matches = match (self.change.legacy_tag(css), self.change) {
            (Some(_), FontChange::Toggle(font, _)) => {
                element.attributes().is_empty()
                    && self
                        .dom()
                        .node(node)
                        .is_some_and(|node| font.is_semantic(node))
            }
            (Some("font"), FontChange::Family(family)) => {
                element.is_html_element("font")
                    && element.attributes().len() == 1
                    && element
                        .attribute("face")
                        .is_some_and(|value| value == &*family.css_value)
            }
            _ => {
                element.is_html_element("span")
                    && element.attributes().len() == 1
                    && element
                        .attribute("style")
                        .is_some_and(|value| value == self.change.declaration())
            }
        };
        matches && self.is_editable(node) && self.subtree_is_editable(node) && self.matches(node)
    }

    fn merge_wrappers(&mut self, first: DomHandle, second: DomHandle) -> Option<()> {
        let parent = self.dom().parent_node(second)?;
        let offset = self.dom().child_handles(first).count() as u32;
        let children = self.dom().child_handles(second).collect::<Vec<_>>();
        let count = children.len() as u32;
        move_editing_nodes(self.scope, self.runtime_ptr, children, first, None)?;
        unsafe { &mut *self.runtime_ptr }
            .remove_child_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                parent,
                second,
            )
            .then_some(())?;
        let dom = unsafe { &*self.runtime_ptr }.dom_host();
        for (bookmark, end) in self.bookmarks.iter_mut().zip([false, true]) {
            bookmark.follow_removed_container(
                dom,
                second,
                Boundary {
                    container: first,
                    offset,
                },
                count,
                end,
            );
        }
        Some(())
    }

    fn write_property(&mut self, node: DomHandle, value: &str) -> Option<()> {
        let style = style_for_element_handle(self.scope, self.runtime_ptr, node)?;
        set_style_property_from_object(self.scope, style, self.change.property(), value, false);
        if value.is_empty()
            && self.dom().get_attribute_ns(node, None, "style").as_deref() == Some("")
        {
            unsafe { &mut *self.runtime_ptr }
                .remove_attribute_ns_appending_to_current_reaction_queue(
                    self.scope,
                    self.runtime_ptr,
                    node,
                    None,
                    "style",
                );
        }
        Some(())
    }

    fn can_wrap(&self, node: DomHandle) -> bool {
        let dom = self.dom();
        node != self.host
            && dom
                .node(node)
                .is_some_and(|node| !is_prohibited_paragraph_child(node))
            && dom
                .parent_node(node)
                .and_then(|parent| dom.node(parent))
                .and_then(Node::as_element)
                .is_some_and(|parent| {
                    parent.namespace() == XHTML_NS
                        && !matches!(
                            parent.local_name(),
                            "table"
                                | "colgroup"
                                | "thead"
                                | "tbody"
                                | "tfoot"
                                | "tr"
                                | "ol"
                                | "ul"
                                | "dl"
                                | "select"
                                | "optgroup"
                                | "option"
                        )
                })
    }

    fn subtree_is_editable(&self, node: DomHandle) -> bool {
        let mut pending = self.dom().child_handles_reversed(node).collect::<Vec<_>>();
        while let Some(child) = pending.pop() {
            if !self.is_editable(child) {
                return false;
            }
            pending.extend(self.dom().child_handles_reversed(child));
        }
        true
    }

    fn is_editable(&self, node: DomHandle) -> bool {
        node_has_rich_editing_host(self.runtime(), self.document, self.host, node)
    }

    fn matches(&self, node: DomHandle) -> bool {
        self.change
            .matches(&mut StyleObservation::new(self.runtime()), node)
    }

    fn runtime(&self) -> &PageScriptHost {
        unsafe { &*self.runtime_ptr }
    }

    fn dom(&self) -> &DomHost {
        self.runtime().dom_host()
    }
}

fn css_styling_enabled(runtime: &PageScriptHost, document: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(document)
        .and_then(Node::as_document)
        .is_some_and(|document| document.css_styling_enabled())
}

fn create_font_wrapper(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    change: FontChange<'_>,
    css: bool,
) -> DomHandle {
    if let Some(tag) = change.legacy_tag(css) {
        let wrapper = create_editing_element(runtime, document, tag);
        if let FontChange::Family(family) = change {
            runtime
                .dom_host_mut()
                .set_attribute_ns(wrapper, None, None, "face", &family.css_value);
        }
        return wrapper;
    }
    let span = create_editing_element(runtime, document, "span");
    runtime
        .dom_host_mut()
        .set_attribute_ns(span, None, None, "style", &change.declaration());
    span
}

pub(super) fn typing_font_changes(
    runtime: &PageScriptHost,
    document: DomHandle,
    point: Boundary,
) -> Option<EditingFontOverrides> {
    let overrides = runtime.document_editing_font_overrides(document)?;
    let mut overrides = editing_fonts_at_caret(runtime, document, overrides.host)?;
    let (container, _) = fragment_insertion_point(runtime, point.container, point.offset);
    let mut observation = StyleObservation::new(runtime);
    for font in EditingFont::ALL {
        if overrides.get(font) == Some(font.is_active(&mut observation, container)) {
            match font {
                EditingFont::Bold => overrides.bold = None,
                EditingFont::Italic => overrides.italic = None,
            }
        }
    }
    if overrides
        .family
        .as_ref()
        .is_some_and(|family| FontChange::Family(family).matches(&mut observation, container))
    {
        overrides.family = None;
    }
    let has_changes = overrides
        .changes()
        .into_iter()
        .any(|change| change.is_some());
    has_changes.then_some(overrides)
}

pub(super) fn insert_text_with_editing_fonts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    range: v8::Local<'s, v8::Object>,
    point: Boundary,
    data: DomStringValue,
    fonts: EditingFontOverrides,
) -> Option<DomHandle> {
    let runtime = unsafe { &mut *runtime_ptr };
    let (container, offset) = fragment_insertion_point(runtime, point.container, point.offset);
    let css = css_styling_enabled(runtime, document);
    let text = runtime.create_text_node_for_document(document, data.as_str_lossy());
    let mut root = text;
    for change in fonts.changes().into_iter().rev().flatten() {
        let wrapper = create_font_wrapper(runtime, document, change, css);
        runtime
            .insert_before_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                wrapper,
                root,
                None,
            )
            .then_some(())?;
        root = wrapper;
    }
    let insertion_node = node_wrapper_from_handle(scope, container)?;
    let root = node_wrapper_from_handle(scope, root)?;
    range_insert_node_at_boundary(scope, range, insertion_node, offset, root)?;
    Some(text)
}
