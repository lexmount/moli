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
use style::properties::{LonghandId, PropertyDeclaration, PropertyDeclarationId};
use style::values::computed::font::FontStyle;
use style::values::computed::text::TextDecorationLine;
use style_traits::ToCss;

const FONT_FAMILY: &str = "font-family";
const TEXT_DECORATION: &str = "text-decoration";
const TEXT_DECORATION_LINE: &str = "text-decoration-line";
const DECORATION_APPEARANCE: [&str; 3] = [
    "text-decoration-style",
    "text-decoration-color",
    "text-decoration-thickness",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditingInlineStyle {
    Bold,
    Italic,
    Underline,
    StrikeThrough,
}

impl EditingInlineStyle {
    const ALL: [Self; 4] = [
        Self::Bold,
        Self::Italic,
        Self::Underline,
        Self::StrikeThrough,
    ];

    fn property(self) -> &'static str {
        match self {
            Self::Bold => "font-weight",
            Self::Italic => "font-style",
            Self::Underline | Self::StrikeThrough => TEXT_DECORATION,
        }
    }

    fn value(self, enabled: bool) -> &'static str {
        match (self, enabled) {
            (Self::Bold, true) => "bold",
            (Self::Italic, true) => "italic",
            (Self::Underline, true) => "underline",
            (Self::StrikeThrough, true) => "line-through",
            (Self::Underline | Self::StrikeThrough, false) => "none",
            (_, false) => "normal",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Bold => "b",
            Self::Italic => "i",
            Self::Underline => "u",
            Self::StrikeThrough => "strike",
        }
    }

    fn is_semantic(self, node: &Node) -> bool {
        node.is_html_element_named(self.tag())
            || match self {
                Self::Bold => node.is_html_element_named("strong"),
                Self::Italic => node.is_html_element_named("em"),
                Self::StrikeThrough => node.is_html_element_named("s"),
                Self::Underline => false,
            }
    }

    fn decoration_line(self) -> Option<TextDecorationLine> {
        match self {
            Self::Underline => Some(TextDecorationLine::UNDERLINE),
            Self::StrikeThrough => Some(TextDecorationLine::LINE_THROUGH),
            Self::Bold | Self::Italic => None,
        }
    }

    fn is_active(self, observation: &mut StyleObservation<'_>, node: DomHandle) -> bool {
        let runtime = observation.runtime();
        let dom = runtime.dom_host();
        let element = if is_text(runtime, node) {
            dom.parent_node(node)
        } else {
            Some(node)
        };
        if let Some(line) = self.decoration_line() {
            // The editing command checks decorations contributed by ancestor
            // elements as well as the selected text's immediate parent.
            return std::iter::successors(element, |&element| dom.parent_node(element))
                .take_while(|&element| dom.node(element).and_then(Node::as_element).is_some())
                .any(|element| computed_decoration_lines(observation, element).contains(line));
        }
        element
            .and_then(|element| observation.read(element).computed_values())
            .is_some_and(|style| {
                let font = style.get_font();
                match self {
                    Self::Bold => font.font_weight.value() >= 600.0,
                    Self::Italic => font.font_style != FontStyle::NORMAL,
                    Self::Underline | Self::StrikeThrough => unreachable!(),
                }
            })
    }
}

fn computed_decoration_lines(
    observation: &mut StyleObservation<'_>,
    node: DomHandle,
) -> TextDecorationLine {
    observation
        .read(node)
        .computed_values()
        .map_or(TextDecorationLine::NONE, |style| {
            style.clone_text_decoration_line()
        })
}

struct DeclaredDecoration {
    lines: TextDecorationLine,
    important: bool,
    simple_shorthand: bool,
    appearance: String,
}

impl DeclaredDecoration {
    fn read(runtime: &PageScriptHost, node: DomHandle) -> Option<Self> {
        let attribute = runtime.dom_host().dom().find_attribute(node, "style")?;
        let cssom = runtime.element_inline_style_declaration_state(node);
        let parsed;
        let declaration = if let Some(state) = &cssom {
            &state.block
        } else {
            parsed = moli_css_parse::parse_declaration_block(attribute.value());
            &parsed
        };
        let line_block = declaration
            .select_properties([TEXT_DECORATION_LINE])?
            .into_inner();
        let (PropertyDeclaration::TextDecorationLine(lines), priority) = line_block.get(
            PropertyDeclarationId::Longhand(LonghandId::TextDecorationLine),
        )?
        else {
            return None;
        };
        let simple_shorthand = declaration
            .property_value(TEXT_DECORATION)
            .is_some_and(|value| value == lines.to_css_string());
        let appearance = if simple_shorthand {
            String::new()
        } else {
            let properties = DECORATION_APPEARANCE
                .into_iter()
                .filter(|name| declaration.property_is_declared(name));
            declaration
                .select_properties(properties)
                .map_or_else(String::new, |block| block.css_text())
        };
        Some(Self {
            lines: *lines,
            important: priority.important(),
            simple_shorthand,
            appearance,
        })
    }

    fn retained_declaration(&self, line: TextDecorationLine) -> Option<String> {
        if self.appearance.is_empty() && !self.important {
            return None;
        }
        let priority = if self.important { " !important" } else { "" };
        Some(format!(
            "{TEXT_DECORATION_LINE}: {}{priority}; {}",
            line.to_css_string(),
            self.appearance,
        ))
    }
}

#[derive(Clone)]
struct EditingFontFamily {
    css_value: Arc<str>,
    needs_css: bool,
}

impl EditingFontFamily {
    fn parse(value: &str) -> Option<Self> {
        let property = style::moli_declaration_block::with_detached_style_context(|context| {
            moli_css_parse::ParsedCssomProperty::parse(FONT_FAMILY, value, false, context)
        })?;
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
enum InlineStyleChange<'a> {
    Toggle(EditingInlineStyle, bool),
    Family(&'a EditingFontFamily),
}

impl<'a> InlineStyleChange<'a> {
    fn removed_decoration(self) -> Option<EditingInlineStyle> {
        match self {
            Self::Toggle(style, false) if style.decoration_line().is_some() => Some(style),
            _ => None,
        }
    }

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
            Self::Toggle(style, _) if style.decoration_line().is_some() => {
                return style.is_semantic(element)
                    || raw_inline_style_property_value(runtime, node, TEXT_DECORATION_LINE)
                        .is_some_and(|lines| {
                            lines
                                .split_ascii_whitespace()
                                .any(|line| line == style.value(true))
                        });
            }
            Self::Toggle(font, _) => font.is_semantic(element),
            Self::Family(_) => element.as_element().is_some_and(|element| {
                element.is_html_element("font") && element.has_attribute("face")
            }),
        };
        presentation || raw_inline_style_property_value(runtime, node, self.property()).is_some()
    }

    fn preserves_other_wrapper(self, node: &Node) -> bool {
        let styles = match self {
            Self::Toggle(style, _) if style.decoration_line().is_some() => {
                &EditingInlineStyle::ALL[..]
            }
            _ => &[EditingInlineStyle::Bold, EditingInlineStyle::Italic],
        };
        styles.iter().copied().any(|style| {
            style.is_semantic(node) && !matches!(self, Self::Toggle(command, _) if style == command)
        })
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
pub(crate) struct EditingInlineStyleOverrides {
    pub(crate) host: DomHandle,
    toggles: [Option<bool>; EditingInlineStyle::ALL.len()],
    family: Option<EditingFontFamily>,
}

impl EditingInlineStyleOverrides {
    fn get(&self, style: EditingInlineStyle) -> Option<bool> {
        self.toggles[style as usize]
    }

    fn set(&mut self, value: InlineStyleChange<'_>) {
        match value {
            InlineStyleChange::Toggle(style, enabled) => {
                self.toggles[style as usize] = Some(enabled)
            }
            InlineStyleChange::Family(family) => self.family = Some(family.clone()),
        }
    }

    fn changes(&self) -> impl DoubleEndedIterator<Item = InlineStyleChange<'_>> + '_ {
        self.family
            .as_ref()
            .map(InlineStyleChange::Family)
            .into_iter()
            .chain(EditingInlineStyle::ALL.into_iter().filter_map(|style| {
                self.get(style)
                    .map(|value| InlineStyleChange::Toggle(style, value))
            }))
    }
}

pub(crate) fn editing_styles_at_caret(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
) -> Option<EditingInlineStyleOverrides> {
    let overrides = runtime.document_editing_style_overrides(document)?;
    let point = runtime.document_editing_selection(document)?;
    (overrides.host == host
        && point.start == point.end
        && node_has_rich_editing_host(runtime, document, host, point.start.container))
    .then_some(overrides)
}

pub(crate) struct EditingInlineStyleState {
    pub(crate) active: bool,
    pub(crate) indeterminate: bool,
}

pub(crate) struct EditingFontFamilyState {
    pub(crate) value: String,
    pub(crate) indeterminate: bool,
}

pub(crate) fn editable_selection_inline_style_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    font: EditingInlineStyle,
) -> Option<EditingInlineStyleState> {
    let bounds = ordered_selection(runtime, document)?;
    let selected = InlineStyleSelection::new(runtime, document, host, bounds)?;
    Some(selected.state(runtime, document, host, bounds[0], font))
}

pub(crate) fn toggle_editable_selection_inline_style(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    font: EditingInlineStyle,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let bounds = ordered_selection(runtime, document)?;
    let selected = InlineStyleSelection::new(runtime, document, host, bounds)?;
    let enabled = !selected
        .state(runtime, document, host, bounds[0], font)
        .active;
    selected.apply(
        scope,
        runtime_ptr,
        document,
        host,
        bounds,
        InlineStyleChange::Toggle(font, enabled),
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
    InlineStyleSelection::new(runtime, document, host, bounds)?.apply(
        scope,
        runtime_ptr,
        document,
        host,
        bounds,
        InlineStyleChange::Family(&family),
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
        InlineStyleSelection::new(runtime, document, host, bounds)?
    } else {
        InlineStyleSelection::default()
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
        .document_editing_style_overrides(document)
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
struct InlineStyleSelection {
    leaves: Vec<DomHandle>,
    elements: Vec<DomHandle>,
}

impl InlineStyleSelection {
    fn apply(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        bounds: [Boundary; 2],
        change: InlineStyleChange<'_>,
    ) -> Option<bool> {
        let runtime = unsafe { &*runtime_ptr };
        if self.leaves.is_empty() {
            let mut overrides = runtime
                .document_editing_style_overrides(document)
                .filter(|overrides| overrides.host == host)
                .unwrap_or(EditingInlineStyleOverrides {
                    host,
                    toggles: [None; EditingInlineStyle::ALL.len()],
                    family: None,
                });
            overrides.set(change);
            unsafe { &mut *runtime_ptr }.set_document_editing_style_overrides(document, overrides);
            return Some(false);
        }
        if matches!(change, InlineStyleChange::Family(_)) {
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
            let mut edit = InlineStyleEdit {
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
        font: EditingInlineStyle,
    ) -> EditingInlineStyleState {
        let mut observation = StyleObservation::new(runtime);
        if self.leaves.is_empty() {
            let active = runtime
                .document_editing_style_overrides(document)
                .filter(|overrides| overrides.host == host)
                .and_then(|overrides| overrides.get(font))
                .unwrap_or_else(|| font.is_active(&mut observation, start.container));
            return EditingInlineStyleState {
                active,
                indeterminate: false,
            };
        }
        let active = self
            .leaves
            .iter()
            .filter(|&&leaf| font.is_active(&mut observation, leaf))
            .count();
        EditingInlineStyleState {
            active: active == self.leaves.len(),
            indeterminate: active != 0 && active != self.leaves.len(),
        }
    }
}

struct InlineStyleEdit<'a, 's, 'p> {
    scope: &'a mut v8::PinScope<'s, 'p>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    change: InlineStyleChange<'a>,
    css: bool,
    bookmarks: &'a mut [SelectionBookmark; 2],
}

impl InlineStyleEdit<'_, '_, '_> {
    fn apply(&mut self) -> Option<bool> {
        if let Some(style) = self.change.removed_decoration() {
            return self.remove_decoration(style, style.decoration_line()?);
        }
        let mut changed = self.split_endpoint(true)?;
        changed |= self.split_endpoint(false)?;
        let added_line = match self.change {
            InlineStyleChange::Toggle(style, true) => style.decoration_line(),
            _ => None,
        };
        for node in self.selection()?.elements {
            if let Some(line) = added_line {
                if self.css {
                    changed |= self.combine_decorations(node, line)?;
                }
            } else {
                changed |= self.clear_conflicting_style(node)?;
            }
        }
        let selection = self.selection()?;
        let targets = self.wrapping_targets(&selection);
        for target in targets {
            self.wrap(target, self.change, self.css, None)?;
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
                    self.wrap(leaf, self.change, true, None)?;
                    changed = true;
                }
            } else {
                self.write_property(leaf, self.change.css_value())?;
                changed = true;
            }
        }
        Some(changed)
    }

    fn selection(&self) -> Option<InlineStyleSelection> {
        InlineStyleSelection::new(self.runtime(), self.document, self.host, self.bounds()?)
    }

    fn bounds(&self) -> Option<[Boundary; 2]> {
        Some([
            self.bookmarks[0].resolve(self.dom())?,
            self.bookmarks[1].resolve(self.dom())?,
        ])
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
        }
        // Decorations must be removed at their source. Keeping the ancestor
        // intact lets us reapply the line to unselected children, including
        // when the source of the decoration is a block.
        if self.change.removed_decoration().is_some() {
            return Some(split_text);
        }
        if !split_text {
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

    fn remove_decoration(
        &mut self,
        style: EditingInlineStyle,
        line: TextDecorationLine,
    ) -> Option<bool> {
        let mut seen = HashSet::new();
        let mut sources = Vec::new();
        let mut observation = StyleObservation::new(self.runtime());
        for leaf in self.selection()?.leaves {
            for node in std::iter::successors(Some(leaf), |&node| self.dom().parent_node(node))
                .take_while(|&node| node != self.host && self.is_editable(node))
            {
                if seen.insert(node)
                    && self.dom().node(node).and_then(Node::as_element).is_some()
                    && computed_decoration_lines(&mut observation, node).contains(line)
                    && self.subtree_is_editable(node)
                {
                    let declared = DeclaredDecoration::read(self.runtime(), node);
                    if style.is_semantic(self.dom().node(node)?)
                        || declared
                            .as_ref()
                            .is_some_and(|declared| declared.lines.contains(line))
                    {
                        sources.push((node, declared));
                    }
                }
            }
        }
        if sources.is_empty() {
            return Some(false);
        }
        self.split_endpoint(true)?;
        self.split_endpoint(false)?;
        for (node, declared) in sources {
            let outside = self.unselected_children(node)?;
            let originally_presentational = is_decoration_element(self.dom().node(node)?);
            let element = self.dom().node(node)?.as_element()?;
            let remaining = declared
                .as_ref()
                .map_or(TextDecorationLine::NONE, |declared| declared.lines - line);
            let remove_tag = originally_presentational
                && !element.has_attribute("is")
                && (style.is_semantic(self.dom().node(node)?) || remaining.is_empty());
            if let Some(declared) = &declared {
                let property = if declared.simple_shorthand {
                    TEXT_DECORATION
                } else {
                    TEXT_DECORATION_LINE
                };
                let value = if remaining.is_empty() && (!originally_presentational || remove_tag) {
                    String::new()
                } else {
                    remaining.to_css_string()
                };
                self.write_style(node, property, &value, declared.important)?;
            } else if !remove_tag {
                // Preserve a customized built-in element while clearing its
                // own decoration directly on that element.
                self.write_style(node, TEXT_DECORATION_LINE, "none", false)?;
            }
            let element = self.dom().node(node)?.as_element()?;
            if (remove_tag || element.is_html_element("span")) && element.attributes().is_empty() {
                unwrap_editing_element(self.scope, self.runtime_ptr, node, self.bookmarks)?;
            } else if remove_tag {
                self.replace_with_span(node)?;
            }
            let declaration = declared
                .as_ref()
                .and_then(|declared| declared.retained_declaration(line));
            for child in outside {
                self.wrap(
                    child,
                    InlineStyleChange::Toggle(style, true),
                    self.css,
                    declaration.as_deref(),
                )?;
            }
        }
        Some(true)
    }

    fn unselected_children(&self, node: DomHandle) -> Option<Vec<DomHandle>> {
        let dom = self.dom();
        let [start, end] = self.bounds()?;
        let bounds = [
            lift_editing_boundary(dom, self.host, start, false),
            lift_editing_boundary(dom, self.host, end, true),
        ];
        let mut outside = Vec::new();
        let mut pending = dom.child_handles_reversed(node).collect::<Vec<_>>();
        while let Some(child) = pending.pop() {
            match selection_overlap(dom, child, bounds)? {
                Some([None, None]) => {}
                None if self.can_wrap(child) && is_inline_node(self.runtime(), child) => {
                    outside.push(child);
                }
                _ => pending.extend(dom.child_handles_reversed(child)),
            }
        }
        Some(outside)
    }

    fn combine_decorations(&mut self, node: DomHandle, line: TextDecorationLine) -> Option<bool> {
        let element = self.dom().node(node)?.as_element()?;
        let presentation = is_decoration_element(self.dom().node(node)?);
        let declared = DeclaredDecoration::read(self.runtime(), node);
        if !(presentation || element.is_html_element("span") && declared.is_some())
            || !self.subtree_is_editable(node)
        {
            return Some(false);
        }
        let lines = computed_decoration_lines(&mut StyleObservation::new(self.runtime()), node);
        if lines.is_empty() || lines.contains(line) {
            return Some(false);
        }
        let node = if presentation
            && (element.attributes().is_empty()
                || element.attributes().len() == 1 && element.has_attribute("style"))
        {
            self.replace_with_span(node)?
        } else {
            node
        };
        let (property, important) =
            declared
                .as_ref()
                .map_or((TEXT_DECORATION, false), |declared| {
                    (
                        if declared.simple_shorthand {
                            TEXT_DECORATION
                        } else {
                            TEXT_DECORATION_LINE
                        },
                        declared.important,
                    )
                });
        self.write_style(node, property, &(lines | line).to_css_string(), important)?;
        Some(true)
    }

    fn clear_conflicting_style(&mut self, node: DomHandle) -> Option<bool> {
        let element = self.dom().node(node)?.as_element()?;
        let family_command = matches!(self.change, InlineStyleChange::Family(_));
        if !self.change.specified(self.runtime(), node)
            || (!family_command && self.matches(node))
            || !self.subtree_is_editable(node)
        {
            return Some(false);
        }
        let remove_tag = matches!(self.change, InlineStyleChange::Toggle(font, false) if font.is_semantic(self.dom().node(node)?))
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

    fn replace_with_span(&mut self, node: DomHandle) -> Option<DomHandle> {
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
        Some(span)
    }

    fn wrapping_targets(&self, selection: &InlineStyleSelection) -> Vec<DomHandle> {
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

    fn wrap(
        &mut self,
        node: DomHandle,
        change: InlineStyleChange<'_>,
        css: bool,
        declaration: Option<&str>,
    ) -> Option<()> {
        let parent = self.dom().parent_node(node)?;
        let previous = self
            .dom()
            .previous_sibling(node)
            .filter(|&sibling| self.compatible_wrapper(sibling, change, css, declaration));
        let next = self
            .dom()
            .next_sibling(node)
            .filter(|&sibling| self.compatible_wrapper(sibling, change, css, declaration));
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
            let wrapper =
                create_inline_style_wrapper(runtime, self.document, change, css, declaration);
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

    fn compatible_wrapper(
        &self,
        node: DomHandle,
        change: InlineStyleChange<'_>,
        css: bool,
        declaration: Option<&str>,
    ) -> bool {
        let Some(element) = self.dom().node(node).and_then(Node::as_element) else {
            return false;
        };
        let matches = match (change.legacy_tag(css || declaration.is_some()), change) {
            (Some(_), InlineStyleChange::Toggle(font, _)) => {
                element.attributes().is_empty()
                    && self
                        .dom()
                        .node(node)
                        .is_some_and(|node| font.is_semantic(node))
            }
            (Some("font"), InlineStyleChange::Family(family)) => {
                element.is_html_element("font")
                    && element.attributes().len() == 1
                    && element
                        .attribute("face")
                        .is_some_and(|value| value == &*family.css_value)
            }
            _ => {
                element.is_html_element("span")
                    && element.attributes().len() == 1
                    && element.attribute("style").is_some_and(|value| {
                        declaration
                            .map_or_else(|| value == change.declaration(), |style| value == style)
                    })
            }
        };
        matches
            && self.is_editable(node)
            && self.subtree_is_editable(node)
            && change.matches(&mut StyleObservation::new(self.runtime()), node)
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
        self.write_style(node, self.change.property(), value, false)
    }

    fn write_style(
        &mut self,
        node: DomHandle,
        property: &str,
        value: &str,
        important: bool,
    ) -> Option<()> {
        let style = style_for_element_handle(self.scope, self.runtime_ptr, node)?;
        set_style_property_from_object(self.scope, style, property, value, important);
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

fn is_decoration_element(node: &Node) -> bool {
    EditingInlineStyle::Underline.is_semantic(node)
        || EditingInlineStyle::StrikeThrough.is_semantic(node)
}

fn create_inline_style_wrapper(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    change: InlineStyleChange<'_>,
    css: bool,
    declaration: Option<&str>,
) -> DomHandle {
    if let Some(tag) = change.legacy_tag(css || declaration.is_some()) {
        let wrapper = create_editing_element(runtime, document, tag);
        if let InlineStyleChange::Family(family) = change {
            runtime
                .dom_host_mut()
                .set_attribute_ns(wrapper, None, None, "face", &family.css_value);
        }
        return wrapper;
    }
    let span = create_editing_element(runtime, document, "span");
    if let Some(style) = declaration {
        runtime
            .dom_host_mut()
            .set_attribute_ns(span, None, None, "style", style);
    } else {
        runtime
            .dom_host_mut()
            .set_attribute_ns(span, None, None, "style", &change.declaration());
    }
    span
}

pub(super) fn typing_style_changes(
    runtime: &PageScriptHost,
    document: DomHandle,
    point: Boundary,
) -> Option<EditingInlineStyleOverrides> {
    let overrides = runtime.document_editing_style_overrides(document)?;
    let mut overrides = editing_styles_at_caret(runtime, document, overrides.host)?;
    let (container, _) = fragment_insertion_point(runtime, point.container, point.offset);
    let mut observation = StyleObservation::new(runtime);
    for style in EditingInlineStyle::ALL {
        if overrides
            .get(style)
            .is_some_and(|enabled| enabled == style.is_active(&mut observation, container))
        {
            overrides.toggles[style as usize] = None;
        }
    }
    if overrides.family.as_ref().is_some_and(|family| {
        InlineStyleChange::Family(family).matches(&mut observation, container)
    }) {
        overrides.family = None;
    }
    let has_changes = overrides.changes().next().is_some();
    has_changes.then_some(overrides)
}

pub(super) fn insert_text_with_editing_styles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    range: v8::Local<'s, v8::Object>,
    point: Boundary,
    data: DomStringValue,
    styles: EditingInlineStyleOverrides,
) -> Option<DomHandle> {
    let runtime = unsafe { &mut *runtime_ptr };
    let (container, offset) = fragment_insertion_point(runtime, point.container, point.offset);
    let css = css_styling_enabled(runtime, document);
    let text = runtime.create_text_node_for_document(document, data.as_str_lossy());
    let mut root = text;
    for change in styles
        .changes()
        .rev()
        .filter(|change| change.removed_decoration().is_none())
    {
        let wrapper = create_inline_style_wrapper(runtime, document, change, css, None);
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
    // A nested declaration cannot cancel a propagated line. Edit the inserted
    // text's range so the decoration remains on either side of the new text.
    for change in styles
        .changes()
        .filter(|change| change.removed_decoration().is_some())
    {
        let runtime = unsafe { &*runtime_ptr };
        if !node_has_rich_editing_host(runtime, document, styles.host, text) {
            break;
        }
        let dom = runtime.dom_host();
        let length = editing_boundary_length(dom, dom.node(text)?, text) as u32;
        let mut bookmarks = [
            SelectionBookmark::new(
                dom,
                Boundary {
                    container: text,
                    offset: 0,
                },
                false,
            ),
            SelectionBookmark::new(
                dom,
                Boundary {
                    container: text,
                    offset: length,
                },
                true,
            ),
        ];
        with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            InlineStyleEdit {
                scope,
                runtime_ptr,
                document,
                host: styles.host,
                change,
                css,
                bookmarks: &mut bookmarks,
            }
            .apply()
        })?;
    }
    Some(text)
}
