use std::collections::{HashMap, HashSet};

use moli_html2md::{Dom, NodeKind};
use url::Url;

use crate::dom::forms::InputType;
use crate::dom::native::NativeNodeId;
use crate::runtime::page_surface::RendererContentStripOptions;

use super::live_dom::{ChildNodes, MarkdownSource};

pub(super) use crate::native_bridge::element::ComputedStyleExportValues as ExportStyle;
use style::{
    computed_values::visibility::T as Visibility,
    values::{
        generics::box_::BaselineShiftKeyword,
        specified::box_::{Display, DisplayOutside},
    },
};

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VisibilityMode {
    Normal,
    RootVeil,
    DisclosureVeil,
    Hidden,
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
        styles: &[(NativeNodeId, ExportStyle)],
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
        let document_visibility_is_hidden = styles.iter().any(|(node, values)| {
            (Some(*node) == document_element || Some(*node) == body)
                && matches!(
                    values.visibility,
                    Some(Visibility::Hidden | Visibility::Collapse)
                )
        });
        self.fragment_links |= styles.iter().any(|(node, _)| {
            Dom::attribute(dom, *node, "href").is_some_and(|href| {
                href.strip_prefix('#')
                    .is_some_and(|fragment| !fragment.is_empty())
            })
        });
        let mut disclosures = HashSet::new();
        let mut targets = HashMap::new();
        for (node, _) in styles {
            if let Some(id) = Dom::attribute(dom, *node, "id") {
                targets.entry(id).or_insert(*node);
            }
        }
        for (node, _) in styles {
            if (Dom::attribute(dom, *node, "aria-expanded").is_some()
                || Dom::attribute(dom, *node, "role").is_some_and(|role| has_role(role, "tab")))
                && !Dom::attribute(dom, *node, "aria-haspopup").is_some_and(has_popup)
                && let Some(controlled) = Dom::attribute(dom, *node, "aria-controls")
            {
                disclosures.extend(
                    controlled
                        .split_ascii_whitespace()
                        .filter(|id| target_is_disclosure(dom, &targets, id)),
                );
            }
        }
        let mut disclosure_roots: HashSet<_> = disclosures
            .iter()
            .filter_map(|id| targets.get(id).copied())
            .collect();
        let mut panel_slots = HashSet::new();
        for &(node, _) in styles {
            let panel =
                Dom::attribute(dom, node, "role").is_some_and(|role| has_role(role, "tabpanel"));
            let searchable = Dom::attribute(dom, node, "hidden")
                .is_some_and(|value| value.eq_ignore_ascii_case("until-found"));
            if !(panel || searchable) || !content_context(dom, node) {
                continue;
            }
            disclosure_roots.insert(node);
            // A custom panel can hide its shadow wrapper instead of the host.
            // Follow assigned slots only, leaving fallback and unrelated UI hidden.
            if panel {
                for child in dom.native().child_ids(node) {
                    if let Some(slot) = dom.parent_node(child)
                        && slot != node
                        && matches!(dom.node_kind(slot), NodeKind::Element("slot"))
                    {
                        panel_slots.insert(slot);
                    }
                }
            }
        }
        let mut hidden_nodes = HashSet::new();
        for (node, values) in styles {
            if values.display == Some(Display::None) || values.hides_contents {
                hidden_nodes.insert(*node);
            }
            if values.own_visibility
                && matches!(
                    values.visibility,
                    Some(Visibility::Hidden | Visibility::Collapse)
                )
            {
                panel_slots.remove(node);
            }
        }
        panel_slots.retain(|&slot| !hidden_nodes.contains(&slot) && content_context(dom, slot));
        let mut disclosure_paths = HashSet::new();
        let mut slot_wrappers = HashSet::new();
        for &target in disclosure_roots.iter().chain(&panel_slots) {
            let slot_path = panel_slots.contains(&target);
            let mut chain = Vec::new();
            let mut current = dom.parent_node(target);
            while let Some(node) = current {
                // An inner disclosure must not turn a shared slot into a
                // path that hides its other assigned children, or vice versa.
                if panel_slots.contains(&node) || (slot_path && disclosure_roots.contains(&node)) {
                    break;
                }
                chain.push(node);
                current = dom.parent_node(node);
            }
            if let Some(last_hidden) = chain.iter().rposition(|node| hidden_nodes.contains(node)) {
                let paths = if slot_path {
                    &mut slot_wrappers
                } else {
                    &mut disclosure_paths
                };
                paths.extend(chain.into_iter().take(last_hidden + 1));
            }
        }
        let mut restored_content = HashSet::new();
        let mut visibility_modes = HashMap::new();
        // Only the panel template filters slots. Assigned components own
        // their own slot assignments and fallback content.
        let mut source_regions = HashMap::new();
        let mut hidden_contents = HashSet::new();
        // Flex/grid item flow is determined by the parent, while absolute and
        // floating descendants do not introduce document paragraphs.
        let item_blocks: HashMap<_, _> = styles
            .iter()
            .filter_map(|(node, values)| {
                let blocks = match values.display? {
                    Display::Flex | Display::InlineFlex => values.flex_column,
                    Display::Grid => true,
                    Display::InlineGrid => false,
                    _ => return None,
                };
                Some((*node, blocks))
            })
            .collect();
        for &(node, ref values) in styles {
            debug_assert!(
                dom.parent_node(node).is_none_or(|parent| {
                    !matches!(Dom::node_kind(dom, parent), NodeKind::Element(_))
                        || visibility_modes.contains_key(&parent)
                }),
                "document export requires parent-before-child styles"
            );
            // A visible preformatted block is source text. Collapsible line spans
            // belong to that source. An embedded document is a separate page
            // and its owner must still pass the usual visibility checks.
            let source_parent = dom
                .parent_node(node)
                .and_then(|parent| source_regions.get(&parent).copied())
                .filter(|_| !frames.contains_key(&node));
            let in_source = source_parent.is_some();
            let in_template = source_parent == Some(true);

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
            let parent_is_disclosure_path = dom
                .parent_node(node)
                .is_some_and(|parent| disclosure_paths.contains(&parent));
            // A pre containing a slot is an indivisible source block.
            // Preserve the entire line, including text on both sides of the slot.
            let slot_wrapper = slot_wrappers.contains(&node);
            let source_block =
                slot_wrapper && matches!(dom.node_kind(node), NodeKind::Element("pre"));
            if source_block || in_template {
                // A searchable descendant must not hide the rest of the line.
                disclosure_paths.remove(&node);
            } else if slot_wrapper && !in_source {
                disclosure_paths.insert(node);
            }
            let restored_slot =
                source_block || (parent_is_disclosure_path && panel_slots.contains(&node));
            let restored_child = dom
                .parent_node(node)
                .is_some_and(|p| restored_content.contains(&p));
            if restored_slot || restored_child {
                restored_content.insert(node);
            }
            let disclosure_root = disclosure_roots.contains(&node) || source_block;
            let disclosure_path = disclosure_paths.contains(&node);
            let hides_contents =
                values.hides_contents && !in_source && !disclosure_root && !disclosure_path;
            if hides_contents {
                // A content-visibility lock hides descendants, not the element's
                // own box. Keep structural cells so their columns remain intact.
                hidden_contents.insert(node);
                self.invisible.insert(node);
            }
            if disclosure_path && slot_wrapper {
                // Keep heading, link and list semantics around a slot.
                // Unassigned template text is not part of the panel content.
                self.suppressed.extend(
                    dom.children(node)
                        .filter(|&child| matches!(dom.node_kind(child), NodeKind::Text(_))),
                );
            } else if disclosure_path {
                self.invisible.insert(node);
            }
            let document_root = Some(node) == document_element || Some(node) == body;
            let parent_visibility = dom
                .parent_node(node)
                .and_then(|parent| visibility_modes.get(&parent).copied())
                .unwrap_or(VisibilityMode::Normal);
            let hidden = matches!(
                values.visibility,
                Some(Visibility::Hidden | Visibility::Collapse)
            );
            let visibility_mode = if in_source {
                VisibilityMode::Normal
            } else if document_root && document_visibility_is_hidden && hidden {
                VisibilityMode::RootVeil
            } else if disclosure_root && hidden {
                VisibilityMode::DisclosureVeil
            } else if !values.own_visibility {
                // Inherited visibility follows the same distributed parent
                // as traversal, including across a slot assignment.
                parent_visibility
            } else if values.visibility == Some(Visibility::Visible) {
                VisibilityMode::Normal
            } else if hidden {
                VisibilityMode::Hidden
            } else {
                parent_visibility
            };
            visibility_modes.insert(node, visibility_mode);
            let collapsed_table_part = values.visibility == Some(Visibility::Collapse)
                && matches!(
                    Dom::node_kind(dom, node),
                    NodeKind::Element("tr" | "thead" | "tbody" | "tfoot")
                );
            if collapsed_table_part
                // Source formatting preserves collapsed lines, but must not
                // expose fallback text. A nested slot can forward the panel slot.
                || (in_template && matches!(dom.node_kind(node), NodeKind::Element("slot"))
                    && !(panel_slots.contains(&node) || slot_wrapper))
                || (restored_child && (is_control_context(dom, node)
                    || (matches!(dom.node_kind(node), NodeKind::Element("header" | "footer"))
                        && !content_context(dom, node))))
                || (values.display == Some(Display::None)
                    && !in_source
                    && !disclosure_root
                    && !disclosure_path)
                || (parent_is_disclosure_path
                    && !restored_slot
                    && !disclosure_root
                    && !disclosure_path)
                || dom.parent_node(node).is_some_and(|parent| {
                    self.suppressed.contains(&parent) || hidden_contents.contains(&parent)
                }) && !disclosure_root
                    && !disclosure_path
            {
                self.suppressed.insert(node);
            }
            if !self.suppressed.contains(&node)
                && !hides_contents
                && visibility_mode != VisibilityMode::Hidden
                && (in_source || matches!(Dom::node_kind(dom, node), NodeKind::Element("pre")))
            {
                source_regions.insert(
                    node,
                    source_block || (in_template && !panel_slots.contains(&node)),
                );
            }
            let parent_item = dom
                .parent_node(node)
                .and_then(|parent| item_blocks.get(&parent).copied());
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
            if visibility_mode == VisibilityMode::Hidden && !disclosure_root && !disclosure_path {
                self.invisible.insert(node);
            }
        }
        // Invisible cells still occupy columns. A wholly invisible table/list
        // has no structure to export, unless a descendant restores visibility.
        let mut visible_subtrees = HashSet::new();
        for &(node, _) in styles.iter().rev() {
            if self.suppressed.contains(&node) {
                continue;
            }
            if !self.invisible.contains(&node) || visible_subtrees.contains(&node) {
                if let Some(parent) = dom.parent_node(node) {
                    visible_subtrees.insert(parent);
                }
            } else if matches!(
                Dom::node_kind(dom, node),
                NodeKind::Element("table" | "ul" | "ol" | "dl")
            ) {
                self.suppressed.insert(node);
            }
        }
        self.suppressed
            .extend(styles.iter().filter_map(|&(node, _)| {
                dom.native()
                    .node(node)
                    .is_some_and(|node| {
                        super::super::content_filter::should_strip_node(node, self.strip)
                    })
                    .then_some(node)
            }));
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

fn is_control_context(dom: &impl MarkdownSource, node: NativeNodeId) -> bool {
    matches!(
        Dom::node_kind(dom, node),
        NodeKind::Element("nav" | "menu" | "dialog")
    ) || Dom::attribute(dom, node, "popover").is_some()
        || Dom::attribute(dom, node, "role").is_some_and(|role| {
            [
                "navigation",
                "banner",
                "contentinfo",
                "menu",
                "dialog",
                "alertdialog",
            ]
            .iter()
            .any(|excluded| has_role(role, excluded))
        })
}

fn content_context(dom: &impl MarkdownSource, mut node: NativeNodeId) -> bool {
    let mut page_chrome = false;
    loop {
        if is_control_context(dom, node) {
            return false;
        }
        match dom.node_kind(node) {
            NodeKind::Element("header" | "footer") => page_chrome = true,
            NodeKind::Element("article") => page_chrome = false,
            _ => {}
        }
        let Some(parent) = dom.parent_node(node) else {
            return !page_chrome;
        };
        node = parent;
    }
}

fn target_is_disclosure(
    dom: &impl MarkdownSource,
    targets: &HashMap<&str, NativeNodeId>,
    id: &str,
) -> bool {
    targets.get(id).is_some_and(|&target| {
        content_context(dom, target)
            && (matches!(
                Dom::node_kind(dom, target),
                NodeKind::Element("section" | "article" | "details")
            ) || Dom::attribute(dom, target, "role").is_some_and(|role| {
                ["tabpanel", "region"]
                    .iter()
                    .any(|value| has_role(role, value))
            }))
    })
}

fn has_popup(value: &str) -> bool {
    ["true", "menu", "listbox", "tree", "grid", "dialog"]
        .iter()
        .any(|popup| value.eq_ignore_ascii_case(popup))
}

fn has_role(value: &str, expected: &str) -> bool {
    value
        .split_ascii_whitespace()
        .any(|token| token.eq_ignore_ascii_case(expected))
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
