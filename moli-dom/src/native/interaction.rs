use crate::forms::{InputType, parse_html_integer_prefix};

use super::{Element, NativeDom, NativeNodeId, Node};

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentEditableState {
    Inherit,
    True,
    False,
    PlaintextOnly,
}

impl ContentEditableState {
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::True => "true",
            Self::False => "false",
            Self::PlaintextOnly => "plaintext-only",
        }
    }

    pub(crate) fn is_editable(self) -> bool {
        matches!(self, Self::True | Self::PlaintextOnly)
    }
}

/// Focus support from the DOM. The renderer determines whether the element
/// is rendered and can use geometry to admit a scroll container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusSupport {
    Blocked,
    Supported,
    LayoutDependent,
}

/// A control provided by the user agent can share the DOM anchor of its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusTarget {
    Element(NativeNodeId),
    DetailsSummary(NativeNodeId),
}

impl FocusTarget {
    pub fn anchor(self) -> NativeNodeId {
        match self {
            Self::Element(handle) | Self::DetailsSummary(handle) => handle,
        }
    }
}

impl Element {
    pub fn is_interactive_content(&self) -> bool {
        if self.namespace() != HTML_NS {
            return false;
        }
        match self.local_name() {
            "button" | "details" | "embed" | "iframe" | "label" | "select" | "textarea" => true,
            "a" | "area" => self.has_attribute("href"),
            "audio" | "video" => self.has_attribute("controls"),
            "img" => self.has_attribute("usemap"),
            "input" => self.input_type() != InputType::Hidden,
            _ => false,
        }
    }

    /// The raw target of a navigable HTML or SVG hyperlink, including an empty
    /// target. URL resolution uses the element's owner document.
    pub fn hyperlink_href(&self) -> Option<&str> {
        self.hyperlink_href_from(|namespace| self.attribute_ns(namespace, "href"))
    }

    /// Resolve a hyperlink using the caller's view of its href attributes.
    pub fn hyperlink_href_from<T>(&self, mut href: impl FnMut(&str) -> Option<T>) -> Option<T> {
        match (self.namespace(), self.local_name()) {
            (HTML_NS, "a" | "area") => href(""),
            (SVG_NS, "a") => href("").or_else(|| href(XLINK_NS)),
            _ => None,
        }
    }

    pub fn explicit_tab_index(&self) -> Option<i32> {
        self.attribute("tabindex")
            .and_then(parse_html_integer_prefix)
    }

    pub fn content_editable_state(&self) -> ContentEditableState {
        let Some(value) = self
            .attribute("contenteditable")
            .filter(|_| self.namespace() == HTML_NS)
        else {
            return ContentEditableState::Inherit;
        };
        if value.is_empty() || value.eq_ignore_ascii_case("true") {
            ContentEditableState::True
        } else if value.eq_ignore_ascii_case("false") {
            ContentEditableState::False
        } else if value.eq_ignore_ascii_case("plaintext-only") {
            ContentEditableState::PlaintextOnly
        } else {
            ContentEditableState::Inherit
        }
    }

    /// Candidates for disabled state invalidation. A plain menu item also
    /// needs a menu owner when resolving its current state.
    pub fn supports_disabled(&self) -> bool {
        self.is_form_associated_custom_element()
            || (self.namespace() == HTML_NS
                && matches!(
                    self.local_name(),
                    "button"
                        | "input"
                        | "select"
                        | "textarea"
                        | "option"
                        | "optgroup"
                        | "fieldset"
                        | "rangegroup"
                        | "menuitem"
                        | "menuitemcheckbox"
                        | "menuitemradio"
                ))
    }
}

impl Node {
    pub(super) fn specified_editability(&self, include_design_mode: bool) -> Option<bool> {
        if let Some(document) = self.as_document() {
            return Some(include_design_mode && document.design_mode_enabled());
        }
        match self.as_element()?.content_editable_state() {
            ContentEditableState::Inherit => None,
            state => Some(state.is_editable()),
        }
    }
}

impl NativeDom {
    pub fn main_summary_child(&self, details: NativeNodeId) -> Option<NativeNodeId> {
        if !self.is_html_element_named(details, "details") {
            return None;
        }
        self.child_ids(details)
            .find(|child| self.is_html_element_named(*child, "summary"))
    }

    pub fn has_default_summary(&self, details: NativeNodeId) -> bool {
        self.is_html_element_named(details, "details") && self.main_summary_child(details).is_none()
    }

    /// Resolve both explicit editing hosts and the implicit hosts of a
    /// designMode document. A non-editable ancestor or a shadow root stops
    /// inheritance before the walk reaches the Document.
    pub fn contenteditable_editing_host(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        let mut current = Some(node_id);
        let mut editing_host = None;
        while let Some(id) = current {
            let node = self.node(id)?;
            if let Some(document) = node.as_document()
                && document.design_mode_enabled()
            {
                // Edits inside the body stay scoped to it. Editable content
                // elsewhere in the document uses the document element.
                return document
                    .body_handle(self, id)
                    .filter(|&body| self.contains(body, node_id))
                    .or_else(|| {
                        document
                            .document_element_handle(self, id)
                            .filter(|&root| self.contains(root, node_id))
                    });
            }
            match node.as_element().map(Element::content_editable_state) {
                Some(ContentEditableState::True | ContentEditableState::PlaintextOnly) => {
                    editing_host = Some(id);
                }
                Some(ContentEditableState::False) => break,
                _ => {}
            }
            current = node.parent_node_id();
        }
        editing_host
    }

    /// A document in design mode supplies the editing host unless an element
    /// on the path explicitly sets contenteditable.
    pub fn editing_host_including_design_mode(
        &self,
        node_id: NativeNodeId,
    ) -> Option<NativeNodeId> {
        self.editable_ancestor(node_id, true)
    }

    pub fn is_content_editable(&self, node_id: NativeNodeId) -> bool {
        self.editing_host_including_design_mode(node_id).is_some()
    }

    fn editable_ancestor(
        &self,
        node_id: NativeNodeId,
        include_design_mode: bool,
    ) -> Option<NativeNodeId> {
        let mut current = Some(node_id);
        while let Some(id) = current {
            let node = self.node(id)?;
            if let Some(editable) = node.specified_editability(include_design_mode) {
                return editable.then_some(id);
            }
            current = node.parent_node_id();
        }
        None
    }

    /// Only the first summary child activates its parent details element.
    pub fn details_for_main_summary(&self, summary: NativeNodeId) -> Option<NativeNodeId> {
        self.parent_node(summary)
            .filter(|&parent| self.main_summary_child(parent) == Some(summary))
    }

    pub fn focus_support(&self, node_id: NativeNodeId) -> FocusSupport {
        let Some(element) = self.node(node_id).and_then(Node::as_element) else {
            return FocusSupport::Blocked;
        };
        if (element.is_html_input() && element.input_type() == InputType::Hidden)
            || self.is_disabled_form_control(node_id)
        {
            return FocusSupport::Blocked;
        }
        if element.explicit_tab_index().is_some() || self.has_default_focus_behavior(node_id) {
            return FocusSupport::Supported;
        }
        FocusSupport::LayoutDependent
    }

    pub fn has_default_focus_behavior(&self, node_id: NativeNodeId) -> bool {
        let Some(element) = self.node(node_id).and_then(Node::as_element) else {
            return false;
        };
        let native_behavior = match (element.namespace(), element.local_name()) {
            (
                HTML_NS,
                "button" | "input" | "select" | "textarea" | "frame" | "iframe" | "dialog"
                | "object" | "menuitemcheckbox" | "menuitemradio",
            ) => true,
            (HTML_NS, "menuitem") => self.menu_item_owner(node_id).is_some(),
            (HTML_NS, "audio" | "video") => element.has_attribute_ns("", "controls"),
            (HTML_NS, "summary") => self.details_for_main_summary(node_id).is_some(),
            ("http://www.w3.org/1998/Math/MathML", "a") => element.has_attribute_ns("", "href"),
            _ => element.hyperlink_href().is_some(),
        };
        native_behavior
            || ((element.content_editable_state().is_editable()
                || element.is_html_element("body")
                || element.is_html_element("html"))
                && self.contenteditable_editing_host(node_id) == Some(node_id))
    }

    /// Only items belonging to the nearest native menu participate in its navigation.
    pub fn menu_item_owner(&self, item: NativeNodeId) -> Option<NativeNodeId> {
        let element = self.node(item)?.as_element()?;
        if !element.is_html_element("menuitem") && !element.is_checkable_menu_item() {
            return None;
        }
        std::iter::successors(self.parent_node(item), |&id| self.parent_node(id)).find(|&id| {
            self.is_html_element_named(id, "menubar") || self.is_html_element_named(id, "menulist")
        })
    }

    /// A submenu pairs its leading menuitem with the following menulist.
    /// Resolve the pair from the current tree, including after click listeners run.
    pub fn submenu_for_invoker(&self, item: NativeNodeId) -> Option<NativeNodeId> {
        let node = self.node(item)?;
        let element = node.as_element()?;
        if !element.is_html_element("menuitem")
            || element.has_attribute("command")
            || element.has_attribute("commandfor")
        {
            return None;
        }
        let parent = node.parent_node()?;
        if !self.is_html_element_named(parent, "submenu")
            || self.node(parent)?.first_element_child(self) != Some(item)
        {
            return None;
        }
        self.menu_item_owner(item)?;
        let list = node.next_element_sibling(self)?;
        self.is_html_element_named(list, "menulist").then_some(list)
    }

    /// None means that neither :enabled nor :disabled applies. The historical
    /// `<menu>` element does not give its descendants native menu item behavior.
    pub fn form_control_disabled_state(&self, node_id: NativeNodeId) -> Option<bool> {
        let element = self.node(node_id)?.as_element()?;
        if !element.supports_disabled() {
            return None;
        }
        if element.is_html_element("menuitem") {
            self.menu_item_owner(node_id)?;
        }
        Some(
            element.has_attribute("disabled")
                || (element.is_html_option() && self.option_is_disabled(node_id))
                || self.disabled_form_group_ancestor(node_id).is_some()
                || (element.is_html_element("rangegroup")
                    && self.range_group_participants_disabled(node_id)),
        )
    }

    pub fn is_disabled_form_control(&self, node_id: NativeNodeId) -> bool {
        self.form_control_disabled_state(node_id) == Some(true)
    }

    // Only range inputs belonging to this group participate. An aggregate
    // disabled state applies to the group itself and never disables children.
    fn range_group_participants_disabled(&self, group: NativeNodeId) -> bool {
        let mut has_participant = false;
        let mut pending: Vec<_> = self.child_ids_reversed(group).collect();
        while let Some(id) = pending.pop() {
            let Some(element) = self.node(id).and_then(Node::as_element) else {
                continue;
            };
            if element.is_html_element("rangegroup") {
                continue;
            }
            if element.is_html_input() && element.input_type() == InputType::Range {
                if !self.is_disabled_form_control(id) {
                    return false;
                }
                has_participant = true;
            }
            pending.extend(self.child_ids_reversed(id));
        }
        has_participant
    }

    pub fn form_associated_custom_element_will_validate(&self, node_id: NativeNodeId) -> bool {
        let Some(element) = self.node(node_id).and_then(Node::as_element) else {
            return false;
        };
        if element.has_attribute_ns("", "disabled")
            || element.has_attribute_ns("", "readonly")
            || self.disabled_form_group_ancestor(node_id).is_some()
        {
            return false;
        }
        let mut current = self.parent_node(node_id);
        while let Some(parent) = current {
            if self.is_html_element_named(parent, "datalist") {
                return false;
            }
            current = self.parent_node(parent);
        }
        true
    }

    pub fn disabled_form_group_ancestor(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        let mut current = self.parent_node(node_id);
        while let Some(parent) = current {
            if self
                .node(parent)
                .and_then(Node::as_element)
                .is_some_and(|element| {
                    element.is_html_form_control_group() && element.has_attribute("disabled")
                })
            {
                let legend = self
                    .child_ids(parent)
                    .find(|child| self.is_html_element_named(*child, "legend"));
                if legend.is_none_or(|legend| !self.contains(legend, node_id)) {
                    return Some(parent);
                }
            }
            current = self.parent_node(parent);
        }
        None
    }
}
