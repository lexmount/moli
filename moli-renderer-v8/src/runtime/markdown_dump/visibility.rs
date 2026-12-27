use std::collections::{HashMap, HashSet};

use moli_html2md::{Dom, NodeKind};
use url::Url;

use crate::dom::forms::InputType;
use crate::dom::native::NativeNodeId;
use crate::runtime::page_surface::RendererContentStripOptions;

use super::{
    Element,
    disclosure::{self, Disclosure},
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
/// Explicit disclosure content remains useful in a document dump, even while
/// its tab or section is closed. Other non-rendered UI is not document text.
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

// A hidden pre on the path to a disclosure can only pass that path.
// Only a visible pre or a restored panel template opens a source region.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Children {
    #[default]
    All,
    OnPath,
    None,
    Code,
    PanelTemplate,
}

impl Children {
    fn in_source(self) -> bool {
        matches!(self, Self::Code | Self::PanelTemplate)
    }
}

#[derive(Clone, Copy, Default)]
struct Inherited {
    hidden: bool,
    children: Children,
    restored: bool,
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
        // Stripped subtrees cannot supply visible panel content.
        self.suppressed
            .extend(elements.iter().filter_map(|&Element { node, .. }| {
                dom.native()
                    .node(node)
                    .is_some_and(|node| {
                        super::super::content_filter::should_strip_node(node, self.strip)
                    })
                    .then_some(node)
            }));
        let disclosures = disclosure::plan(dom, elements, styles, &self.suppressed);
        let mut inherited = Vec::<Inherited>::with_capacity(elements.len());
        for (i, &Element { node, parent }) in elements.iter().enumerate() {
            let values = &styles[i];
            let mut outer = parent.map(|p| inherited[p]).unwrap_or_default();
            // An embedded document is a separate page. Its owner still has
            // to pass normal visibility checks, even inside source code.
            if outer.children.in_source() && frames.contains_key(&node) {
                outer.children = Children::All;
            }
            inherited.push(self.apply_visibility(
                node,
                values,
                disclosures[i],
                outer,
                Some(node) == document_element || Some(node) == body,
            ));

            if matches!(
                Dom::node_kind(dom, node),
                NodeKind::Element("input" | "textarea")
            ) && let Some(element) = dom.native().node(node).and_then(|node| node.as_element())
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
                if matches!(Dom::node_kind(dom, node), NodeKind::Element("input"))
                    && (element.checked() || element.attribute("checked").is_some())
                {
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
                    if matches!(
                        Dom::node_kind(dom, node),
                        NodeKind::Element("input" | "textarea" | "select" | "button")
                    ) || display.is_list_item()
                    {
                        self.inline_boundaries.insert(node);
                    }
                } else {
                    self.blocks.insert(node);
                }
            }
            if matches!(Dom::node_kind(dom, node), NodeKind::Element("span")) {
                if values.baseline_shift == Some(BaselineShiftKeyword::Super) {
                    self.superscripts.insert(node);
                } else if values.baseline_shift == Some(BaselineShiftKeyword::Sub) {
                    self.subscripts.insert(node);
                }
            }
            if let Some(base_url) = base_url {
                let tag = match Dom::node_kind(dom, node) {
                    NodeKind::Element(tag) => tag,
                    _ => "",
                };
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
        // Invisible cells still occupy columns. A wholly invisible table/list
        // has no structure to export, unless a descendant restores visibility.
        let mut visible_subtrees = vec![false; elements.len()];
        for (i, &Element { node, parent }) in elements.iter().enumerate().rev() {
            if self.suppressed.contains(&node) {
                continue;
            }
            if !self.invisible.contains(&node) || visible_subtrees[i] {
                if let Some(parent) = parent {
                    visible_subtrees[parent] = true;
                }
            } else if matches!(
                dom.node_kind(node),
                NodeKind::Element("table" | "ul" | "ol" | "dl")
            ) {
                self.suppressed.insert(node);
            }
        }
    }

    fn apply_visibility(
        &mut self,
        node: NativeNodeId,
        style: &ExportStyle,
        mode: Disclosure,
        outer: Inherited,
        document_root: bool,
    ) -> Inherited {
        let kind = self.dom.node_kind(node);
        let in_source = outer.children.in_source();
        let template = outer.children == Children::PanelTemplate;
        let ordinary = matches!(mode, Disclosure::Normal | Disclosure::Excluded);
        let collapsed_row = style.visibility == Some(Visibility::Collapse)
            && matches!(kind, NodeKind::Element("tr" | "thead" | "tbody" | "tfoot"));
        // A restored pre keeps the complete source line. Only follow slots
        // on the assignment path until we reach the panel's light content.
        let skip_slot = in_source
            && matches!(kind, NodeKind::Element("slot"))
            && (disclosure::hidden_slot(style)
                || (template
                    && !matches!(mode, Disclosure::AssignedSlot | Disclosure::SlotWrapper)));
        let suppressed = outer.children == Children::None
            || collapsed_row
            || skip_slot
            || (outer.restored && mode == Disclosure::Excluded)
            || (ordinary
                && (outer.children == Children::OnPath
                    || (!in_source && style.display == Some(Display::None))));
        if suppressed || (ordinary && !in_source && style.hides_contents) {
            if suppressed {
                self.suppressed.insert(node);
            } else {
                // A content-visibility lock keeps the box, e.g. a table cell.
                self.invisible.insert(node);
            }
            return Inherited {
                children: Children::None,
                ..Default::default()
            };
        }

        let root = matches!(mode, Disclosure::Root | Disclosure::SourceTemplate);
        let css_hidden = css_hidden(style);
        let hidden = if in_source || ((document_root || root) && css_hidden) {
            false
        } else if style.own_visibility && style.visibility.is_some() {
            css_hidden
        } else {
            outer.hidden
        };
        let path = mode.restricts_children() && !in_source;
        if path && mode == Disclosure::SlotWrapper {
            // Preserve markup and authored separators between inline slots.
            // The converter handles whitespace collapsing and block edges.
            self.suppressed.extend(self.dom.children(node).filter(|&child| {
                matches!(self.dom.node_kind(child), NodeKind::Text(text) if !text.trim().is_empty())
            }));
        } else if path || (hidden && !root) {
            // A descendant can still override inherited visibility.
            self.invisible.insert(node);
        }

        let children = if path {
            Children::OnPath
        } else if hidden {
            Children::All
        } else if mode == Disclosure::SourceTemplate
            || (template && !matches!(mode, Disclosure::AssignedSlot | Disclosure::Root))
        {
            Children::PanelTemplate
        } else if in_source || matches!(kind, NodeKind::Element("pre")) {
            Children::Code
        } else {
            Children::All
        };
        Inherited {
            hidden,
            children,
            restored: outer.restored || mode.restores_content(),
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
