use std::collections::{HashMap, HashSet};

use moli_html2md::{Dom, NodeKind};
use url::Url;

use crate::dom::forms::InputType;
use crate::dom::native::NativeNodeId;
use crate::runtime::page_surface::RendererContentStripOptions;

use super::{
    Element, disclosure,
    live_dom::{ChildNodes, MarkdownSource},
};

pub(super) use crate::native_bridge::element::ComputedStyleExportValues as ExportStyle;
use style::{
    computed_values::visibility::T as Visibility,
    values::{
        generics::box_::BaselineShiftKeyword,
        specified::box_::{Display, DisplayOutside},
    },
};

pub(super) fn css_hidden(style: &ExportStyle) -> bool {
    matches!(
        style.visibility,
        Some(Visibility::Hidden | Visibility::Collapse)
    )
}

/// Read the current page's computed visibility without mutating the live DOM.
pub(super) struct MarkdownDom<'a, D: MarkdownSource> {
    dom: &'a D,
    suppressed: HashSet<NativeNodeId>,
    invisible: HashSet<NativeNodeId>,
    blocks: HashSet<NativeNodeId>,
    inline_boundaries: HashSet<NativeNodeId>,
    superscripts: HashSet<NativeNodeId>,
    subscripts: HashSet<NativeNodeId>,
    // A missing entry reads the live attribute. An explicit None hides it.
    attribute_overrides: HashMap<NativeNodeId, HashMap<&'static str, Option<String>>>,
    frame_roots: HashMap<NativeNodeId, NativeNodeId>,
    fragment_links: bool,
    strip: RendererContentStripOptions,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum VisibilityState {
    #[default]
    Visible,
    // A descendant can override inherited visibility.
    Hidden,
    // content-visibility keeps the box and allows explicit disclosures.
    Locked,
    Code,
    // No descendant can override display:none.
    Suppressed,
}

impl VisibilityState {
    fn child(self, tag: &str, style: &ExportStyle, disclosure: bool, document_root: bool) -> Self {
        // No disclosure, slot or code block can reopen a display:none subtree.
        if self == Self::Suppressed || style.display == Some(Display::None) {
            return Self::Suppressed;
        }
        if style.visibility == Some(Visibility::Collapse)
            && matches!(tag, "tr" | "thead" | "tbody" | "tfoot")
        {
            return Self::Suppressed;
        }
        if self == Self::Code {
            return if tag == "slot" && disclosure::hidden_slot(style) {
                Self::Suppressed
            } else {
                Self::Code
            };
        }
        if !disclosure && (self == Self::Locked || style.hides_contents) {
            return Self::Locked;
        }
        let hidden = if style.own_visibility && style.visibility.is_some() {
            css_hidden(style)
        } else {
            self == Self::Hidden
        };
        if hidden && !document_root && !disclosure {
            Self::Hidden
        } else if tag == "pre" {
            Self::Code
        } else {
            Self::Visible
        }
    }
}

impl<'a, D: MarkdownSource> MarkdownDom<'a, D> {
    pub(super) fn new(dom: &'a D, strip: RendererContentStripOptions) -> Self {
        Self {
            dom,
            suppressed: HashSet::new(),
            invisible: HashSet::new(),
            blocks: HashSet::new(),
            inline_boundaries: HashSet::new(),
            superscripts: HashSet::new(),
            subscripts: HashSet::new(),
            attribute_overrides: HashMap::new(),
            frame_roots: HashMap::new(),
            fragment_links: false,
            strip,
        }
    }

    pub(super) fn apply_document(
        &mut self,
        document: NativeNodeId,
        elements: &[Element],
        styles: &[ExportStyle],
        frames: &HashMap<NativeNodeId, NativeNodeId>,
    ) {
        // Element IDs are unique across the native arena. Author IDs and
        // inherited visibility are local to this Document.
        let dom = self.dom;
        let document_element = dom.native().document_element_handle_for_document(document);
        let body = dom.native().document_body_handle_for_document(document);
        let base_url = dom
            .native()
            .node(document)
            .and_then(|node| node.as_document())
            .map(|doc| doc.base_url());
        self.fragment_links |= elements.iter().any(|element| {
            dom.attribute(element.node, "href").is_some_and(|href| {
                href.strip_prefix('#')
                    .is_some_and(|fragment| !fragment.is_empty())
            })
        });
        let disclosures = disclosure::roots(dom, elements, styles);
        let mut states = Vec::<VisibilityState>::with_capacity(elements.len());
        for (i, &Element { node, parent }) in elements.iter().enumerate() {
            let values = &styles[i];
            let NodeKind::Element(tag) = dom.node_kind(node) else {
                unreachable!()
            };
            let mut outer = parent.map(|p| states[p]).unwrap_or_default();
            // A frame owner must pass normal visibility checks even in source code.
            if outer == VisibilityState::Code && frames.contains_key(&node) {
                outer = VisibilityState::Visible;
            }
            let document_root = Some(node) == document_element || Some(node) == body;
            let state = outer.child(tag, values, disclosures[i], document_root);
            if state == VisibilityState::Suppressed
                || dom.native().node(node).is_some_and(|node| {
                    super::super::content_filter::should_strip_node(node, self.strip)
                })
            {
                self.suppressed.insert(node);
                states.push(VisibilityState::Suppressed);
                continue;
            }
            states.push(state);
            if matches!(state, VisibilityState::Hidden | VisibilityState::Locked) {
                self.invisible.insert(node);
            }

            if matches!(tag, "input" | "textarea")
                && let Some(element) = dom.native().node(node).and_then(|node| node.as_element())
            {
                // A clean textarea gets its default from child text, not the
                // control-state slot (which is initially empty). Once dirty,
                // even an empty live value is authoritative.
                // Range and color always sanitize a value; export it only when
                // the author supplied one, as the sanitized `.value` reports.
                let authored_control =
                    matches!(element.input_type(), InputType::Range | InputType::Color)
                        && element.attribute("value").is_none_or(str::is_empty);
                if (element.is_html_input() && !authored_control) || element.input_value_dirty() {
                    self.override_attribute(node, "value", Some(element.input_value()));
                }
                if tag == "input" && (element.checked() || element.attribute("checked").is_some()) {
                    self.override_attribute(node, "checked", element.checked().then(String::new));
                }
            }
            let parent_item = parent.and_then(|p| item_blocks(&styles[p]));
            let out_of_flow = values.positioned || (parent_item.is_none() && values.floated);
            let item_block = if values.positioned { None } else { parent_item };
            if let Some(block) = item_block {
                if block {
                    self.blocks.insert(node);
                } else {
                    self.inline_boundaries.insert(node);
                }
            } else if !out_of_flow
                && let Some(display) = values.original_display.or(values.display)
                && !matches!(display, Display::None | Display::Contents | Display::Inline)
            {
                // -webkit-inline-box is a legacy box, serialized with a vendor prefix.
                if display.outside() == DisplayOutside::Inline
                    && display != Display::WebkitInlineBox
                {
                    // Atomic inline glyph wrappers do not invent word spaces.
                    if matches!(tag, "input" | "textarea" | "select" | "button")
                        || display.is_list_item()
                    {
                        self.inline_boundaries.insert(node);
                    }
                } else {
                    self.blocks.insert(node);
                }
            }
            if tag == "span" {
                if values.baseline_shift == Some(BaselineShiftKeyword::Super) {
                    self.superscripts.insert(node);
                } else if values.baseline_shift == Some(BaselineShiftKeyword::Sub) {
                    self.subscripts.insert(node);
                }
            }
            if let Some(base_url) = base_url {
                for name in moli_html2md::resource_url_attributes(tag) {
                    let Some(value) = Dom::attribute(dom, node, name)
                        .map(str::trim)
                        .filter(|value| !value.is_empty() && !value.starts_with('#'))
                    else {
                        continue;
                    };
                    // A source makes the converter emit a media link instead
                    // of traversing the embedded document, including for lazy
                    // source attributes. Mask it in this export only.
                    if frames.contains_key(&node) {
                        self.override_attribute(node, name, None);
                        continue;
                    }
                    let resolved = if matches!(name, "srcset" | "data-srcset") {
                        resolve_srcset(base_url, value)
                    } else {
                        base_url.join(value).ok().map(|url| url.to_string())
                    };
                    if let Some(url) = resolved {
                        self.override_attribute(node, name, Some(url));
                    }
                }
            }
        }
        // A locked box still occupies its place (e.g. a table cell). Drop
        // children without a disclosure and wholly invisible tables/lists.
        let mut visible_subtrees = vec![false; elements.len()];
        for (i, &Element { node, parent }) in elements.iter().enumerate().rev() {
            if self.suppressed.contains(&node) {
                continue;
            }
            if !self.invisible.contains(&node) || visible_subtrees[i] {
                if let Some(parent) = parent {
                    visible_subtrees[parent] = true;
                }
            } else if parent.is_some_and(|p| states[p] == VisibilityState::Locked)
                || matches!(
                    dom.node_kind(node),
                    NodeKind::Element("table" | "ul" | "ol" | "dl")
                )
            {
                self.suppressed.insert(node);
            }
        }
    }

    pub(super) fn attach_frame(&mut self, owner: NativeNodeId, child: NativeNodeId) -> bool {
        if self.suppressed.contains(&owner) || self.invisible.contains(&owner) {
            return false;
        }
        // Use the same conversion root as a standalone document. Keep the
        // actual owner for its position, anchors and outer layout.
        let root = self
            .dom
            .native()
            .document_body_handle_for_document(child)
            .unwrap_or(child);
        self.frame_roots.insert(owner, root);
        true
    }

    pub(super) fn override_attribute(
        &mut self,
        node: NativeNodeId,
        name: &'static str,
        value: Option<String>,
    ) {
        self.attribute_overrides
            .entry(node)
            .or_default()
            .insert(name, value);
    }

    fn next_retained(&self, mut node: Option<NativeNodeId>) -> Option<NativeNodeId> {
        while let Some(id) = node {
            if !self.suppressed.contains(&id) {
                return Some(id);
            }
            node = self.dom.next_sibling(id);
        }
        None
    }
}

// Flex/grid item flow is determined by the parent.
fn item_blocks(style: &ExportStyle) -> Option<bool> {
    match style.display? {
        Display::Flex | Display::InlineFlex => Some(style.flex_column),
        Display::Grid => Some(true),
        Display::InlineGrid => Some(false),
        _ => None,
    }
}

fn resolve_srcset(base_url: &Url, value: &str) -> Option<String> {
    let resolved: Vec<_> = moli_html2md::parse_srcset(value)
        .into_iter()
        .filter_map(|candidate| {
            let url = base_url.join(candidate.url).ok()?;
            Some(if candidate.descriptor.is_empty() {
                url.to_string()
            } else {
                format!("{url} {}", candidate.descriptor)
            })
        })
        .collect();
    (!resolved.is_empty()).then(|| resolved.join(", "))
}

impl<D: MarkdownSource> Dom for MarkdownDom<'_, D> {
    type NodeId = NativeNodeId;

    fn node_kind(&self, node: Self::NodeId) -> NodeKind<'_> {
        if self.suppressed.contains(&node) {
            return NodeKind::Other;
        }
        let kind = Dom::node_kind(self.dom, node);
        if self.invisible.contains(&node)
            && !matches!(
                kind,
                NodeKind::Element(
                    "table"
                        | "thead"
                        | "tbody"
                        | "tfoot"
                        | "tr"
                        | "td"
                        | "th"
                        | "caption"
                        | "ul"
                        | "ol"
                        | "li"
                        | "dl"
                        | "dt"
                        | "dd"
                )
            )
        {
            // Visibility can be overridden by a descendant. Keep traversing
            // without emitting this element's own image, link or formatting.
            return NodeKind::Document;
        }
        if matches!(kind, NodeKind::Text(_))
            && self
                .dom
                .parent_node(node)
                .is_some_and(|parent| self.invisible.contains(&parent))
        {
            return NodeKind::Other;
        }
        if self.superscripts.contains(&node) {
            return NodeKind::Element("sup");
        }
        if self.subscripts.contains(&node) {
            return NodeKind::Element("sub");
        }
        kind
    }

    fn first_child(&self, node: Self::NodeId) -> Option<Self::NodeId> {
        self.frame_roots.get(&node).copied().map_or_else(
            || self.next_retained(self.dom.first_child(node)),
            |root| (!self.suppressed.contains(&root)).then_some(root),
        )
    }

    fn next_sibling(&self, node: Self::NodeId) -> Option<Self::NodeId> {
        self.next_retained(self.dom.next_sibling(node))
    }

    fn children(&self, node: Self::NodeId) -> impl Iterator<Item = Self::NodeId> {
        let children = match self.frame_roots.get(&node) {
            Some(&root) => ChildNodes::Projected(std::iter::once(root)),
            None => ChildNodes::Native(self.dom.children(node)),
        };
        children.filter(|node| !self.suppressed.contains(node))
    }

    fn attribute(&self, node: Self::NodeId, name: &str) -> Option<&str> {
        if (self.strip.css && name == "style") || (self.strip.js && name.starts_with("on")) {
            return None;
        }
        match self
            .attribute_overrides
            .get(&node)
            .and_then(|attrs| attrs.get(name))
        {
            Some(value) => value.as_deref(),
            None => Dom::attribute(self.dom, node, name),
        }
    }

    fn control_value(&self, node: Self::NodeId) -> Option<&str> {
        self.attribute_overrides
            .get(&node)
            .and_then(|attributes| attributes.get("value"))
            .and_then(Option::as_deref)
    }

    fn has_block_layout(&self, node: Self::NodeId) -> bool {
        self.blocks.contains(&node)
    }

    fn has_text_boundary(&self, node: Self::NodeId) -> bool {
        self.inline_boundaries.contains(&node)
    }

    fn may_have_fragment_links(&self) -> bool {
        self.fragment_links
    }
}
