use crate::{
    NodeData, NodeId,
    forms::InputType,
    native::{DomHost, Element, FocusSupport, NativeDom, Node},
};
use serde_json::{Value, json};
use std::collections::HashSet;
use url::Url;

use super::ax_dom::{ax_child_ids, ax_child_ids_reversed};
use super::ax_projection::{AxTreeProjection, AxUnavailable};
use super::ax_roles::{heading_level, is_image, is_link};

const MAX_AX_NAME_VISITED_OBJECTS: usize = 100;

#[derive(Default)]
struct AxName {
    value: String,
    from_contents: bool,
}

impl AxName {
    fn contents(value: String) -> Self {
        Self {
            value,
            from_contents: true,
        }
    }

    fn alternative(value: String) -> Self {
        Self {
            value,
            from_contents: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AxNameTraversal {
    Direct(&'static str),
    Contents,
    AriaReference {
        include_hidden: bool,
        labelled_node: NodeId,
    },
    NativeLabel,
}

impl AxNameTraversal {
    fn follows_aria_labelledby(self) -> bool {
        !matches!(self, Self::AriaReference { .. })
    }

    fn includes_contents(self) -> bool {
        !matches!(self, Self::Direct(_))
    }

    fn includes_hidden(self) -> bool {
        matches!(
            self,
            Self::AriaReference {
                include_hidden: true,
                ..
            }
        )
    }

    fn can_embed_control(self, node_id: NodeId) -> bool {
        match self {
            Self::Contents => true,
            // A self-reference still uses the control's own name.
            Self::AriaReference { labelled_node, .. } => labelled_node != node_id,
            Self::Direct(_) | Self::NativeLabel => false,
        }
    }

    fn descendants(self) -> Self {
        match self {
            Self::AriaReference { .. } => self,
            _ => Self::Contents,
        }
    }
}

pub(super) fn ax_name(
    document: &DomHost,
    projection: &mut AxTreeProjection<'_, '_>,
    node: &Node,
    role: &'static str,
) -> Result<String, AxUnavailable> {
    match node.kind() {
        NodeData::Document(_) => Ok(ax_document_name(document, node)),
        NodeData::Element(_) => Ok(normalize_ax_whitespace(
            &ax_node_name(
                document,
                projection,
                node.id(),
                AxNameTraversal::Direct(role),
                &mut HashSet::new(),
            )?
            .value,
        )),
        NodeData::Text(text) => Ok(normalize_ax_whitespace(text.data())),
        NodeData::CDataSection(cdata) => Ok(normalize_ax_whitespace(cdata.data())),
        _ => Ok(String::new()),
    }
}

/// Name sources in order are ARIA relations, embedded control values,
/// aria-label, native HTML alternatives, contents and tooltip fallbacks.
fn ax_node_name(
    document: &DomHost,
    projection: &mut AxTreeProjection<'_, '_>,
    node_id: NodeId,
    traversal: AxNameTraversal,
    visited: &mut HashSet<NodeId>,
) -> Result<AxName, AxUnavailable> {
    let state = projection.state(node_id)?;
    if state.inert_reason.is_some()
        || (!traversal.includes_hidden()
            && (state.not_rendered
                || state.aria_hidden_root.is_some()
                || (matches!(traversal, AxNameTraversal::Direct(_)) && !state.visibility_visible)))
    {
        return Ok(AxName::default());
    }
    // Blink shares its visited-object budget between contents and relations.
    // ARIA targets may be revisited, with further labelledby traversal disabled.
    if visited.len() > MAX_AX_NAME_VISITED_OBJECTS
        || (visited.contains(&node_id)
            && !matches!(traversal, AxNameTraversal::AriaReference { .. }))
    {
        return Ok(AxName::default());
    }
    visited.insert(node_id);

    let node = document.node(node_id).ok_or(AxUnavailable)?;
    Ok(match node.kind() {
        NodeData::Element(element) => ax_element_name(
            document, projection, node_id, node, element, traversal, visited,
        )?,
        NodeData::Text(text) if traversal.includes_hidden() || state.visibility_visible => {
            AxName::contents(text.data().to_owned())
        }
        NodeData::CDataSection(cdata)
            if traversal.includes_hidden() || state.visibility_visible =>
        {
            AxName::contents(cdata.data().to_owned())
        }
        NodeData::DocumentFragment(_) => AxName::contents(ax_content_text(
            document, projection, node_id, traversal, visited,
        )?),
        _ => AxName::default(),
    })
}

fn ax_element_name(
    document: &DomHost,
    projection: &mut AxTreeProjection<'_, '_>,
    node_id: NodeId,
    node: &Node,
    element: &Element,
    traversal: AxNameTraversal,
    visited: &mut HashSet<NodeId>,
) -> Result<AxName, AxUnavailable> {
    // Slots cannot be named, but their assigned/fallback contents contribute.
    if element.is_html_element("slot") {
        return Ok(if traversal.includes_contents() {
            AxName::contents(ax_content_text(
                document, projection, node_id, traversal, visited,
            )?)
        } else {
            AxName::default()
        });
    }
    // A visibility:hidden wrapper can have visible descendants. Its own
    // alternative is hidden, but the contents traversal must reach them.
    if !traversal.includes_hidden() && !projection.state(node_id)?.visibility_visible {
        return Ok(AxName::contents(ax_content_text(
            document, projection, node_id, traversal, visited,
        )?));
    }
    if traversal.follows_aria_labelledby() {
        // Check the reference in the owner's tree before following a shadow
        // host's reference target. A missing target permits fallback, but a
        // valid target with an empty name still takes precedence.
        let mut label_ids = ax_labelled_by_handles(
            document,
            node_id,
            element,
            projection.allow_legacy_labelledby_attribute,
        )
        .into_iter()
        .filter_map(|id| document.resolve_reference_target_chain(id))
        .peekable();
        if label_ids.peek().is_some() {
            let mut parts = Vec::new();
            for label_id in label_ids {
                let include_hidden = projection.state(label_id)?.hidden_for_name();
                let part = ax_node_name(
                    document,
                    projection,
                    label_id,
                    AxNameTraversal::AriaReference {
                        include_hidden,
                        labelled_node: node_id,
                    },
                    visited,
                )?;
                if !part.value.is_empty() {
                    parts.push(part.value);
                }
            }
            return Ok(AxName::alternative(parts.join(" ")));
        }
    }

    let role = match traversal {
        AxNameTraversal::Direct(role) => role,
        _ => projection.role_for_name(node),
    };
    let embedded = traversal.can_embed_control(node_id);
    if embedded
        && let Some(value) = ax_embedded_control_value(
            document, projection, node, element, role, traversal, visited,
        )?
    {
        return Ok(AxName::alternative(value));
    }

    if let Some(aria_label) = element.effective_aria_attribute("aria-label") {
        let aria_label = normalize_ax_whitespace(aria_label);
        if !aria_label.is_empty() {
            return Ok(AxName::alternative(aria_label));
        }
    }

    if let Some(native_name) =
        ax_native_element_name(document, projection, node_id, element, visited)?
    {
        return Ok(AxName::alternative(native_name));
    }

    // Recursive descendants contribute text alternatives even when their own
    // role does not take a name from contents.
    let content = if embedded && matches!(role, "listbox" | "combobox" | "textbox" | "searchbox") {
        // Do not fall back to unselected options or a textarea's initial text.
        String::new()
    } else if traversal.includes_contents()
        || ax_name_comes_from_contents(projection, node, element, role)
    {
        ax_content_text(document, projection, node_id, traversal, visited)?
    } else {
        String::new()
    };
    if content.bytes().any(|byte| !byte.is_ascii_whitespace()) {
        return Ok(AxName::contents(content));
    }

    // Generic descendants do not acquire a name solely from a tooltip.
    if matches!(
        traversal,
        AxNameTraversal::Contents | AxNameTraversal::NativeLabel
    ) && role == "generic"
    {
        return Ok(AxName::contents(content));
    }

    let alternative = element
        .attribute("title")
        .and_then(nonempty_ax_text)
        .or_else(|| {
            if !ax_is_text_control(element) {
                return None;
            }
            element
                .attribute("placeholder")
                .and_then(nonempty_ax_text)
                .or_else(|| {
                    element
                        .effective_aria_attribute("aria-placeholder")
                        .and_then(nonempty_ax_text)
                })
        });
    Ok(alternative.map_or_else(|| AxName::contents(content), AxName::alternative))
}

/// AccName's Embedded Control step uses the value only while naming another widget.
fn ax_embedded_control_value(
    document: &DomHost,
    projection: &mut AxTreeProjection<'_, '_>,
    node: &Node,
    element: &Element,
    role: &str,
    traversal: AxNameTraversal,
    visited: &mut HashSet<NodeId>,
) -> Result<Option<String>, AxUnavailable> {
    let value = match role {
        "textbox" | "searchbox" | "combobox"
            if element.is_html_input() || element.is_html_textarea() =>
        {
            ax_native_field_value(document, node, element)
        }
        "textbox" | "searchbox" => {
            ax_content_text(document, projection, node.id(), traversal, visited)?
        }
        "combobox" | "listbox" => {
            let options = if element.is_html_select() {
                Some(document.select_selected_option_elements(node.id()))
            } else {
                ax_selected_aria_options(document, projection, node.id())?
            };
            if let Some(options) = options {
                let mut names = Vec::new();
                for id in options {
                    if visited.len() > MAX_AX_NAME_VISITED_OBJECTS {
                        break;
                    }
                    names.push(ax_node_name(document, projection, id, traversal, visited)?.value);
                }
                names.join(" ")
            } else if role == "combobox" {
                ax_content_text(document, projection, node.id(), traversal, visited)?
            } else {
                return Ok(None);
            }
        }
        "slider" | "spinbutton" | "scrollbar" => {
            if let Some(text) = element.effective_aria_attribute("aria-valuetext") {
                return Ok(Some(text.to_owned()));
            }
            if let Some(number) = element.effective_aria_attribute("aria-valuenow") {
                number.to_owned()
            } else if element.is_html_input() {
                ax_native_field_value(document, node, element)
            } else {
                element.attribute("value").unwrap_or_default().to_owned()
            }
        }
        _ => return Ok(None),
    };
    // Empty controls can still contribute their own label, including native labels.
    Ok((!value.is_empty()).then_some(value))
}

/// Distinguish an empty selection from a combobox that displays its value
/// directly as text without any option descendants.
fn ax_selected_aria_options(
    document: &DomHost,
    projection: &mut AxTreeProjection<'_, '_>,
    owner: NodeId,
) -> Result<Option<Vec<NodeId>>, AxUnavailable> {
    let mut selected = None;
    let mut pending = ax_child_ids_reversed(document, owner).collect::<Vec<_>>();
    while let Some(id) = pending.pop() {
        let node = document.node(id).ok_or(AxUnavailable)?;
        match projection.role_for_name(node) {
            "option" => {
                let ids = selected.get_or_insert_with(Vec::new);
                if node
                    .as_element()
                    .and_then(|option| option.effective_aria_attribute("aria-selected"))
                    .is_some_and(|value| value.eq_ignore_ascii_case("true"))
                {
                    ids.push(id);
                }
            }
            "combobox" => {}
            _ => pending.extend(ax_child_ids_reversed(document, id)),
        }
    }
    Ok(selected)
}

fn ax_content_text(
    document: &DomHost,
    projection: &mut AxTreeProjection<'_, '_>,
    node_id: NodeId,
    traversal: AxNameTraversal,
    visited: &mut HashSet<NodeId>,
) -> Result<String, AxUnavailable> {
    if projection.state(node_id)?.hides_contents && !traversal.includes_hidden() {
        return Ok(String::new());
    }
    // AccName joins pseudo-element text directly to the contents. Preserve
    // authored spaces until the complete name is normalized.
    let mut text = String::new();
    if let Some(generated) = projection.generated_text(node_id) {
        text.push_str(&generated.before);
    }
    for child in ax_child_ids(document, node_id) {
        if visited.len() > MAX_AX_NAME_VISITED_OBJECTS {
            break;
        }
        let state = projection.state(child)?;
        if state.inert_reason.is_some()
            || (!traversal.includes_hidden()
                && (state.not_rendered || state.aria_hidden_root.is_some()))
        {
            continue;
        }
        let name = ax_node_name(
            document,
            projection,
            child,
            traversal.descendants(),
            visited,
        )?;
        // Ordinary inline text stays contiguous. An atomic inline contributes
        // a separate run only when it has accessible text of its own.
        let separate = (!name.value.is_empty() && (!name.from_contents || state.atomic_inline))
            || state.block_level
            || (traversal.includes_hidden() && state.not_rendered);
        if separate {
            text.push(' ');
        }
        text.push_str(&name.value);
        if separate {
            text.push(' ');
        }
    }
    if let Some(generated) = projection.generated_text(node_id) {
        text.push_str(&generated.after);
    }
    Ok(text)
}

fn ax_native_element_name(
    document: &DomHost,
    projection: &mut AxTreeProjection<'_, '_>,
    node_id: NodeId,
    element: &Element,
    visited: &mut HashSet<NodeId>,
) -> Result<Option<String>, AxUnavailable> {
    if ax_is_labelable(element) {
        let labels = ax_labels_for_control(document, node_id);
        if !labels.is_empty() {
            let mut parts = Vec::new();
            for label_id in labels {
                let part = ax_node_name(
                    document,
                    projection,
                    label_id,
                    AxNameTraversal::NativeLabel,
                    visited,
                )?;
                if !part.value.is_empty() {
                    parts.push(part.value);
                }
            }
            return Ok(Some(parts.join(" ")));
        }
    }

    if element.is_html_option() {
        return Ok(Some(element.option_label(document, node_id)));
    }

    let label = if element.is_html_element("fieldset") {
        first_visible_label_child(document, projection, node_id, "legend")?
    } else if element.is_html_element("table") {
        first_visible_label_child(document, projection, node_id, "caption")?
    } else if element.is_html_element("img")
        && !element.has_attribute("alt")
        && !element.has_attribute("title")
    {
        // An empty alt or title still takes precedence over the caption.
        sole_image_caption(document, node_id)
    } else {
        None
    };
    if let Some(label) = label {
        let name = ax_node_name(
            document,
            projection,
            label,
            AxNameTraversal::NativeLabel,
            visited,
        )?;
        return Ok((!name.value.trim_ascii().is_empty()).then_some(name.value));
    }

    if element.is_html_element("optgroup") {
        return Ok(element
            .optgroup_label(document, node_id)
            .filter(|label| !label.trim_ascii().is_empty()));
    }

    Ok(match element.local_name() {
        "input" => match element.input_type() {
            // Only a missing value supplies the submit/reset default.
            // Empty labels fall through to the ordinary title fallback.
            InputType::Button => element.attribute("value").and_then(nonempty_ax_text),
            InputType::Submit => nonempty_ax_text(element.attribute("value").unwrap_or("Submit")),
            InputType::Reset => nonempty_ax_text(element.attribute("value").unwrap_or("Reset")),
            // The submission value is not the image button's label. Preserve
            // an explicit alt, including empty alt, before using the tooltip.
            InputType::Image => Some(
                element
                    .attribute("alt")
                    .map(normalize_ax_whitespace)
                    .or_else(|| element.attribute("title").and_then(nonempty_ax_text))
                    .unwrap_or_else(|| "Submit".to_owned()),
            ),
            _ => None,
        },
        "img" | "area" => element.attribute("alt").map(normalize_ax_whitespace),
        _ => None,
    })
}

fn first_visible_label_child(
    document: &NativeDom,
    projection: &mut AxTreeProjection<'_, '_>,
    owner: NodeId,
    tag: &str,
) -> Result<Option<NodeId>, AxUnavailable> {
    for child in document.child_ids(owner) {
        if document.is_html_element_named(child, tag) && !projection.state(child)?.hidden_for_name()
        {
            return Ok(Some(child));
        }
    }
    Ok(None)
}

// A figure with additional flow content describes the group as a whole.
fn sole_image_caption(document: &NativeDom, image: NodeId) -> Option<NodeId> {
    let figure = document.node(image)?.parent_node_id()?;
    if !document.element(figure)?.is_html_element("figure") {
        return None;
    }
    let mut caption = None;
    for child in document.child_ids(figure) {
        if child == image {
            continue;
        }
        match document.node(child)?.kind() {
            NodeData::Element(element)
                if caption.is_none() && element.is_html_element("figcaption") =>
            {
                caption = Some(child);
            }
            NodeData::Comment(_) | NodeData::ProcessingInstruction(_) => {}
            NodeData::Text(text) if text.data().trim_ascii().is_empty() => {}
            NodeData::CDataSection(text) if text.data().trim_ascii().is_empty() => {}
            _ => return None,
        }
    }
    caption
}

fn nonempty_ax_text(value: &str) -> Option<String> {
    let value = normalize_ax_whitespace(value);
    (!value.is_empty()).then_some(value)
}

fn ax_labels_for_control(document: &NativeDom, control_id: NodeId) -> Vec<NodeId> {
    let Some(control) = document.node(control_id).and_then(Node::as_element) else {
        return Vec::new();
    };
    if !ax_is_labelable(control) {
        return Vec::new();
    }

    let tree_scope = ax_tree_scope_root(document, control_id);
    document
        .elements_by_tag_name(tree_scope, "label", true)
        .into_iter()
        .filter(|label_id| ax_label_controls(document, *label_id, control_id, tree_scope))
        .collect()
}

fn ax_label_controls(
    document: &NativeDom,
    label_id: NodeId,
    control_id: NodeId,
    tree_scope: NodeId,
) -> bool {
    let Some(label) = document.node(label_id).and_then(Node::as_element) else {
        return false;
    };
    if !label.is_html_label() {
        return false;
    }

    if let Some(for_id) = label.attribute("for") {
        return ax_element_by_id(document, tree_scope, for_id) == Some(control_id)
            && document
                .node(control_id)
                .and_then(Node::as_element)
                .is_some_and(ax_is_labelable);
    }

    ax_first_labelable_descendant(document, label_id) == Some(control_id)
}

fn ax_first_labelable_descendant(document: &NativeDom, label_id: NodeId) -> Option<NodeId> {
    let mut stack = document.child_ids_reversed(label_id).collect::<Vec<_>>();
    while let Some(node_id) = stack.pop() {
        if document
            .node(node_id)
            .and_then(Node::as_element)
            .is_some_and(ax_is_labelable)
        {
            return Some(node_id);
        }
        stack.extend(document.child_ids_reversed(node_id));
    }
    None
}

fn ax_is_labelable(element: &Element) -> bool {
    if element.namespace() != "http://www.w3.org/1999/xhtml" {
        return false;
    }
    match element.local_name() {
        "button" | "meter" | "output" | "progress" | "select" | "textarea" => true,
        "input" => element.is_html_input() && element.input_type() != InputType::Hidden,
        _ => false,
    }
}

fn ax_is_text_control(element: &Element) -> bool {
    element.is_html_textarea()
        || (element.is_html_input()
            && matches!(
                element.input_type(),
                InputType::Email
                    | InputType::Number
                    | InputType::Password
                    | InputType::Search
                    | InputType::Tel
                    | InputType::Text
                    | InputType::Url
            ))
}

pub(super) fn ax_name_comes_from_contents(
    projection: &mut AxTreeProjection<'_, '_>,
    node: &Node,
    element: &Element,
    role: &str,
) -> bool {
    if matches!(role, "form" | "region") {
        return false;
    }
    if role == "row" {
        return ax_row_name_comes_from_contents(projection, node);
    }

    is_link(role)
        || matches!(
            role,
            "button"
                | "cell"
                | "checkbox"
                | "columnheader"
                | "gridcell"
                | "heading"
                | "menuitem"
                | "menuitemcheckbox"
                | "menuitemradio"
                | "option"
                | "radio"
                | "rowheader"
                | "switch"
                | "tab"
                | "tooltip"
                | "treeitem"
        )
        || matches!(element.local_name(), "caption" | "figcaption" | "legend")
}

fn ax_row_name_comes_from_contents(projection: &mut AxTreeProjection<'_, '_>, node: &Node) -> bool {
    let mut ancestor = node.parent_node_id();
    while let Some(ancestor_id) = ancestor {
        let Some(ancestor_node) = projection.document.node(ancestor_id) else {
            return false;
        };
        match projection.role_for_name(ancestor_node) {
            "grid" | "treegrid" => return true,
            "generic" | "none" | "group" | "rowgroup" => {
                ancestor = ancestor_node.parent_node_id();
            }
            _ => return false,
        }
    }
    false
}

fn ax_labelled_by_handles(
    document: &DomHost,
    owner: NodeId,
    element: &Element,
    allow_legacy_labelledby_attribute: bool,
) -> Vec<NodeId> {
    if let Some(references) = element.explicit_element_references("aria-labelledby") {
        return references
            .iter()
            .copied()
            .filter(|&candidate| document.element_reference_is_in_valid_scope(owner, candidate))
            .collect();
    }
    let labelled_by = element.attribute_ns("", "aria-labelledby").or_else(|| {
        if allow_legacy_labelledby_attribute {
            element.attribute_ns("", "aria-labeledby")
        } else {
            None
        }
    });
    if let Some(labelled_by) = labelled_by {
        let tree_scope = ax_tree_scope_root(document, owner);
        return labelled_by
            .split_whitespace()
            .filter_map(|id| ax_element_by_id(document, tree_scope, id))
            .collect();
    }
    document
        .internals_element_reference_handles(owner, "aria-labelledby")
        .unwrap_or_default()
}

fn ax_tree_scope_root(document: &NativeDom, node_id: NodeId) -> NodeId {
    let mut root = node_id;
    while let Some(parent) = document.parent_node(root) {
        root = parent;
    }
    root
}

fn ax_element_by_id(document: &NativeDom, root: NodeId, id: &str) -> Option<NodeId> {
    if id.is_empty() {
        return None;
    }

    let mut stack = vec![root];
    while let Some(node_id) = stack.pop() {
        if document
            .node(node_id)
            .and_then(Node::as_element)
            .is_some_and(|element| element.id() == Some(id))
        {
            return Some(node_id);
        }
        stack.extend(document.child_ids_reversed(node_id));
    }
    None
}

fn normalize_ax_whitespace(value: &str) -> String {
    // Blink's AXObject::SimplifyName folds HTML space, preserving NBSP and
    // other Unicode spaces as part of the accessible name.
    value.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

/// Name of the projected Document itself, which may be a child frame's
/// Document sharing the arena with the page.
fn ax_document_name(document: &NativeDom, node: &Node) -> String {
    let title = document
        .document_head_handle_for_document(node.id())
        .and_then(|head| first_direct_html_child(document, head, "title"))
        .and_then(|title| document.text_content(title))
        .map(|title| title.trim().to_owned())
        .filter(|title| !title.is_empty());
    title
        .or_else(|| node.as_document().map(|own| own.url().to_string()))
        .unwrap_or_default()
}

fn first_direct_html_child(
    document: &NativeDom,
    parent: NodeId,
    local_name: &str,
) -> Option<NodeId> {
    document.find_child(parent, |handle| {
        document
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| element.is_html_element(local_name))
    })
}

fn ax_native_field_value(document: &NativeDom, node: &Node, element: &Element) -> String {
    if element.is_html_textarea() && !element.input_value_dirty() {
        return node.direct_text_content(document);
    }
    let value = element.input_value();
    // Chromium exposes a password value as one bullet per UTF-16 code unit.
    if element.is_html_input() && element.input_type() == InputType::Password {
        "\u{2022}".repeat(value.encode_utf16().count())
    } else {
        value
    }
}

pub(super) fn ax_value(document: &NativeDom, node_id: NodeId, node: &Node) -> Option<Value> {
    let element = node.as_element()?;
    let value = match element.local_name() {
        "input"
            if !matches!(
                element.input_type(),
                InputType::Button
                    | InputType::Checkbox
                    | InputType::Hidden
                    | InputType::Image
                    | InputType::Radio
                    | InputType::Reset
                    | InputType::Submit
            ) =>
        {
            ax_native_field_value(document, node, element)
        }
        "textarea" => ax_native_field_value(document, node, element),
        "select" => element.select_value(document, node_id, |child| {
            ax_option_is_selected(document, child)
        }),
        _ => String::new(),
    };
    if value.is_empty() {
        return None;
    }
    Some(json!({
        "type": "string",
        "value": value,
    }))
}

pub(super) fn ax_properties(
    document: &NativeDom,
    node_id: NodeId,
    node: &Node,
    role: &str,
) -> Vec<Value> {
    let mut properties = Vec::new();
    match node.kind() {
        NodeData::Document(own) => {
            properties.push(ax_string_property("url", own.url().as_str()));
            properties.push(ax_bool_property("focusable", "booleanOrUndefined", true));
            // Moli has no AX focus tracking yet; report the page's Document
            // as focused and omit the property elsewhere, as Chromium does
            // for unfocused roots.
            if node_id == document.document_node_id() {
                properties.push(ax_bool_property("focused", "booleanOrUndefined", true));
            }
        }
        NodeData::Element(element) => {
            if role == "status" {
                let live = element
                    .attribute("aria-live")
                    .map(str::trim)
                    .filter(|value| {
                        matches_ignore_ascii_case(value, &["off", "polite", "assertive"])
                    })
                    .unwrap_or("polite");
                properties.push(ax_token_property("live", live));

                let atomic = element
                    .attribute("aria-atomic")
                    .map(str::trim)
                    .and_then(|value| {
                        if value.eq_ignore_ascii_case("true") {
                            Some(true)
                        } else if value.eq_ignore_ascii_case("false") {
                            Some(false)
                        } else {
                            None
                        }
                    })
                    .unwrap_or(true);
                properties.push(ax_bool_property("atomic", "boolean", atomic));

                let relevant = element
                    .attribute("aria-relevant")
                    .map(normalize_ax_token_list)
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "additions text".to_owned());
                properties.push(ax_token_list_property("relevant", &relevant));
            }
            if role == "heading"
                && let Some(level) = heading_level(element.local_name())
            {
                properties.push(ax_integer_property("level", level));
            }
            if element.is_html_element("li") {
                use super::ax_roles::listitem_level;
                properties.push(ax_integer_property("level", listitem_level(document, node)));
            }
            if let Some(url) = ax_element_url(document, node, element, role) {
                properties.push(ax_string_property("url", url.as_str()));
            }
            let focus_support = document.focus_support(node_id);
            let disabled = focus_support == FocusSupport::Blocked
                && document.is_disabled_form_control(node_id);
            if disabled {
                properties.push(ax_bool_property("disabled", "boolean", true));
            } else if focus_support == FocusSupport::Supported || element.is_html_element("option")
            {
                properties.push(ax_bool_property("focusable", "booleanOrUndefined", true));
            }
            if element.is_html_element("button") {
                properties.push(ax_token_property("invalid", "false"));
            }
            if matches!(
                role,
                "menuitemcheckbox" | "menuitemradio" | "checkbox" | "radio"
            ) && element.is_checkable_menu_item()
            {
                properties.push(ax_tristate_property(
                    "checked",
                    if element.checked() { "true" } else { "false" },
                ));
            }
            if element.is_html_element("hr") {
                properties.push(ax_bool_property("settable", "booleanOrUndefined", true));
                properties.push(ax_token_property("orientation", "horizontal"));
            }
            if element.is_html_element("input") {
                match element.input_type() {
                    InputType::Text
                    | InputType::Email
                    | InputType::Tel
                    | InputType::Url
                    | InputType::Search
                    | InputType::Password
                    | InputType::Number => {
                        properties.push(ax_token_property("invalid", "false"));
                        properties.push(ax_token_property("editable", "plaintext"));
                        if !disabled {
                            properties.push(ax_bool_property(
                                "settable",
                                "booleanOrUndefined",
                                true,
                            ));
                        }
                        properties.push(ax_bool_property("multiline", "boolean", false));
                        properties.push(ax_bool_property(
                            "readonly",
                            "boolean",
                            element.has_attribute("readonly"),
                        ));
                        properties.push(ax_bool_property(
                            "required",
                            "boolean",
                            element.has_attribute("required"),
                        ));
                    }
                    InputType::Checkbox | InputType::Radio => {
                        properties.push(ax_token_property("invalid", "false"));
                        properties.push(ax_tristate_property(
                            "checked",
                            if element.is_indeterminate_checkbox() {
                                "mixed"
                            } else if element.checked() {
                                "true"
                            } else {
                                "false"
                            },
                        ));
                    }
                    InputType::Button | InputType::Submit | InputType::Reset | InputType::Image => {
                        properties.push(ax_token_property("invalid", "false"));
                    }
                    _ => {}
                }
            }
            if element.is_html_element("textarea") {
                properties.push(ax_token_property("invalid", "false"));
                properties.push(ax_token_property("editable", "plaintext"));
                if !disabled {
                    properties.push(ax_bool_property("settable", "booleanOrUndefined", true));
                }
                properties.push(ax_bool_property("multiline", "boolean", true));
                properties.push(ax_bool_property(
                    "readonly",
                    "boolean",
                    element.has_attribute("readonly"),
                ));
                properties.push(ax_bool_property(
                    "required",
                    "boolean",
                    element.has_attribute("required"),
                ));
            }
            if element.is_html_element("select") {
                properties.push(ax_token_property("invalid", "false"));
                properties.push(ax_token_property("hasPopup", "menu"));
                properties.push(ax_bool_property("expanded", "booleanOrUndefined", false));
            }
            if element.is_html_element("option") && ax_option_is_selected(document, node_id) {
                properties.push(ax_bool_property("selected", "booleanOrUndefined", true));
            }
        }
        NodeData::DocumentType(_)
        | NodeData::Text(_)
        | NodeData::CDataSection(_)
        | NodeData::Comment(_)
        | NodeData::ProcessingInstruction(_)
        | NodeData::DocumentFragment(_) => {}
    }
    properties
}

fn ax_option_is_selected(document: &NativeDom, option_id: NodeId) -> bool {
    let Some(option_node) = document.node(option_id) else {
        return false;
    };
    let Some(option) = option_node.as_element() else {
        return false;
    };
    if !option.is_html_option() {
        return false;
    }
    if option.selected() {
        return true;
    }

    let Some(parent_id) = option_node.parent_node_id() else {
        return false;
    };
    let Some(parent) = document.node(parent_id).and_then(Node::as_element) else {
        return false;
    };
    if !parent.is_html_select() || parent.has_attribute("multiple") {
        return false;
    }

    let option_ids = document
        .child_element_nodes(parent_id)
        .into_iter()
        .filter(|child_id| {
            document
                .node(*child_id)
                .and_then(Node::as_element)
                .is_some_and(|element| element.is_html_option())
        })
        .collect::<Vec<_>>();

    if option_ids.iter().any(|child_id| {
        document
            .node(*child_id)
            .and_then(Node::as_element)
            .is_some_and(|element| element.selected())
    }) {
        return false;
    }

    option_ids
        .into_iter()
        .find(|child_id| {
            document
                .node(*child_id)
                .and_then(Node::as_element)
                .is_some_and(|element| !element.has_attribute("disabled"))
        })
        .is_some_and(|selected_id| selected_id == option_id)
}

pub(super) fn ax_string_property(name: &str, value: &str) -> Value {
    json!({
        "name": name,
        "value": {
            "type": "string",
            "value": value,
        }
    })
}

pub(super) fn ax_bool_property(name: &str, kind: &str, value: bool) -> Value {
    json!({
        "name": name,
        "value": {
            "type": kind,
            "value": value,
        }
    })
}

pub(super) fn ax_token_property(name: &str, value: &str) -> Value {
    json!({
        "name": name,
        "value": {
            "type": "token",
            "value": value,
        }
    })
}

fn ax_token_list_property(name: &str, value: &str) -> Value {
    json!({
        "name": name,
        "value": {
            "type": "tokenList",
            "value": value,
        }
    })
}

fn matches_ignore_ascii_case(value: &str, expected: &[&str]) -> bool {
    expected
        .iter()
        .any(|expected| value.eq_ignore_ascii_case(expected))
}

fn normalize_ax_token_list(value: &str) -> String {
    value
        .split_whitespace()
        .filter(|token| matches_ignore_ascii_case(token, &["additions", "removals", "text", "all"]))
        .map(str::to_owned)
        .collect::<Vec<_>>()
        .join(" ")
}

fn ax_tristate_property(name: &str, value: &str) -> Value {
    json!({
        "name": name,
        "value": {
            "type": "tristate",
            "value": value,
        }
    })
}

pub(super) fn ax_integer_property(name: &str, value: usize) -> Value {
    json!({
        "name": name,
        "value": {
            "type": "integer",
            "value": value,
        }
    })
}

fn ax_element_url(document: &NativeDom, node: &Node, element: &Element, role: &str) -> Option<Url> {
    // Follow Blink's AXNodeObject::Url: the computed role selects the kind of
    // URL, and the native element must provide that kind of address.
    let value = if is_link(role) {
        element.hyperlink_href()
    } else if is_image(role) && element.is_html_element("img") {
        element
            .attribute("src")
            .filter(|src| !trim_html_spaces(src).is_empty())
    } else if role == "button"
        && element.is_html_input()
        && element.input_type() == InputType::Image
    {
        element.attribute("src")
    } else {
        None
    }?;
    let base = node
        .owner_document()
        .and_then(|owner| document.node(owner))
        .and_then(Node::as_document)
        .map(|document| document.base_url());
    Url::options()
        .base_url(base)
        .parse(trim_html_spaces(value))
        .ok()
}

fn trim_html_spaces(value: &str) -> &str {
    value.trim_matches(|character: char| character.is_ascii_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document_with_root() -> (NativeDom, NodeId) {
        let mut document =
            NativeDom::new_html(Url::parse("https://example.test/").expect("valid document URL"));
        let root = document.create_element("div");
        assert!(document.append_child(document.document_node_id(), root));
        (document, root)
    }

    fn append_text(document: &mut NativeDom, parent: NodeId, text: &str) {
        let text = document.create_text_node(text);
        assert!(document.append_child(parent, text));
    }

    #[test]
    fn image_url_empty_filter_preserves_vertical_tab() {
        let (mut document, root) = document_with_root();
        let image = document.create_element("img");
        assert!(document.append_child(root, image));
        for source in ["", " ", "\t", "\n", "\r", "\u{c}", " \t\n\r\u{c}"] {
            assert!(document.set_attribute(image, "src", source));
            let node = document.node(image).unwrap();
            let element = node.as_element().unwrap();
            assert_eq!(
                ax_element_url(&document, node, element, "image"),
                None,
                "src={source:?}"
            );
        }
        for source in ["\u{b}", " \t\u{b}\r "] {
            assert!(!trim_html_spaces(source).is_empty());
            assert!(document.set_attribute(image, "src", source));
            let node = document.node(image).unwrap();
            let element = node.as_element().unwrap();
            assert_eq!(
                ax_element_url(&document, node, element, "image"),
                Some(Url::parse("https://example.test/").unwrap()),
                "src={source:?}"
            );
        }
    }

    #[test]
    fn hyperlink_url_uses_the_owner_documents_base() {
        let (mut document, _) = document_with_root();
        let owner =
            document.create_document(Url::parse("https://example.test/frame/page").unwrap());
        let anchor = document.create_element("a");
        assert!(document.append_child(owner, anchor));
        assert!(document.set_attribute(anchor, "href", "next"));
        let node = document.node(anchor).unwrap();
        let element = node.as_element().unwrap();
        assert_eq!(
            ax_element_url(&document, node, element, "link"),
            Some(Url::parse("https://example.test/frame/next").unwrap())
        );
    }

    fn node_name(document: &NativeDom, node_id: NodeId) -> String {
        let host = DomHost::from_dom(document.clone());
        let mut styles = super::super::tests::FixtureStyles::visible(&host);
        let mut input = super::super::AccessibilityInput::new(
            &mut styles,
            super::super::AccessibilityFrameState::Active,
        );
        let mut projection =
            AxTreeProjection::new(&host, node_id, &mut input).expect("fixture projection");
        let node = host.node(node_id).expect("named node");
        let role = projection.role_for_name(node);
        ax_name(&host, &mut projection, node, role).expect("fixture name")
    }

    #[test]
    fn aria_labelledby_reference_uses_target_contents_not_its_labelledby() {
        let (mut document, root) = document_with_root();

        let button = document.create_element("button");
        assert!(document.set_attribute(button, "aria-labelledby", "middle"));
        append_text(&mut document, button, "Fallback");
        assert!(document.append_child(root, button));

        let middle = document.create_element("span");
        assert!(document.set_attribute(middle, "id", "middle"));
        assert!(document.set_attribute(middle, "aria-labelledby", "end"));
        append_text(&mut document, middle, "Middle");
        assert!(document.append_child(root, middle));

        let end = document.create_element("span");
        assert!(document.set_attribute(end, "id", "end"));
        append_text(&mut document, end, "End");
        assert!(document.append_child(root, end));

        assert_eq!(node_name(&document, button), "Middle");
    }

    #[test]
    fn valid_empty_aria_labelledby_target_does_not_fall_back_to_contents() {
        let (mut document, root) = document_with_root();

        let button = document.create_element("button");
        assert!(document.set_attribute(button, "aria-labelledby", "empty"));
        append_text(&mut document, button, "Fallback");
        assert!(document.append_child(root, button));

        let empty = document.create_element("span");
        assert!(document.set_attribute(empty, "id", "empty"));
        assert!(document.append_child(root, empty));

        assert_eq!(node_name(&document, button), "");
    }

    #[test]
    fn contents_use_descendant_aria_and_native_text_alternatives() {
        for tag in ["span", "svg", "img"] {
            let (mut document, root) = document_with_root();
            let button = document.create_element("button");
            document.append_child(root, button);
            let child = if tag == "svg" {
                document
                    .create_element_ns(Some("http://www.w3.org/2000/svg"), tag)
                    .expect("SVG element")
            } else {
                document.create_element(tag)
            };
            document.append_child(button, child);
            document.set_attribute(
                child,
                if tag == "img" { "alt" } else { "aria-label" },
                "Copy",
            );
            append_text(&mut document, child, "Visual fallback");
            assert_eq!(node_name(&document, button), "Copy", "{tag}");

            document.set_attribute(button, "aria-label", "Explicit");
            assert_eq!(node_name(&document, button), "Explicit", "{tag}");
        }
    }

    #[test]
    fn contents_preserve_inline_text_and_separate_author_alternatives() {
        let (mut document, root) = document_with_root();
        let button = document.create_element("button");
        document.append_child(root, button);
        append_text(&mut document, button, "Save");
        let span = document.create_element("span");
        document.append_child(button, span);
        append_text(&mut document, span, "document");
        append_text(&mut document, button, "now");
        assert_eq!(node_name(&document, button), "Savedocumentnow");
        document.set_attribute(span, "aria-label", "document");
        assert_eq!(node_name(&document, button), "Save document now");
    }

    #[test]
    fn whitespace_contents_preserve_inline_spacing_and_tooltip_names() {
        let (mut document, root) = document_with_root();
        let button = document.create_element("button");
        document.set_attribute(button, "title", "Tooltip");
        document.append_child(root, button);
        let span = document.create_element("span");
        document.append_child(button, span);
        append_text(&mut document, span, " \n ");
        assert_eq!(node_name(&document, button), "Tooltip");

        let before = document.create_text_node("Before");
        document.insert_before(button, before, Some(span));
        append_text(&mut document, button, "After");
        assert_eq!(node_name(&document, button), "Before After");
    }

    #[test]
    fn accessible_names_preserve_non_html_whitespace() {
        for space in [
            '\u{a0}', '\u{85}', '\u{2002}', '\u{2003}', '\u{2009}', '\u{202f}', '\u{3000}', '\u{b}',
        ] {
            for value in [
                format!("A{space}B"),
                format!("{space}A{space}"),
                format!("A{space}{space}B"),
            ] {
                for attribute in [None, Some("aria-label"), Some("title"), Some("alt")] {
                    let (mut document, root) = document_with_root();
                    let element = document.create_element(if attribute == Some("alt") {
                        "img"
                    } else {
                        "button"
                    });
                    document.append_child(root, element);
                    if let Some(attribute) = attribute {
                        document.set_attribute(element, attribute, &value);
                    } else {
                        append_text(&mut document, element, &value);
                    }
                    assert_eq!(
                        node_name(&document, element),
                        value,
                        "{attribute:?}, {space:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn non_html_whitespace_names_take_precedence_over_fallbacks() {
        for space in ["\u{a0}", "\u{2003}", "\u{202f}", "\u{3000}"] {
            let (mut document, root) = document_with_root();
            let button = document.create_element("button");
            document.append_child(root, button);
            document.set_attribute(button, "title", "Tooltip");
            let span = document.create_element("span");
            document.append_child(button, span);
            append_text(&mut document, span, space);
            assert_eq!(node_name(&document, button), space);

            append_text(&mut document, button, "Fallback");
            document.set_attribute(button, "aria-label", space);
            assert_eq!(node_name(&document, button), space);
        }
    }

    #[test]
    fn accessible_names_still_collapse_html_whitespace() {
        let (mut document, root) = document_with_root();
        let button = document.create_element("button");
        document.append_child(root, button);
        append_text(&mut document, button, "A \t\n\r\u{c} B");
        assert_eq!(node_name(&document, button), "A B");

        document.set_attribute(button, "aria-label", "C \t\n\r\u{c} D");
        assert_eq!(node_name(&document, button), "C D");
        document.set_attribute(button, "aria-label", " \t\n\r\u{c} ");
        assert_eq!(node_name(&document, button), "A B");
    }

    #[test]
    fn contents_and_relations_share_cycle_detection() {
        let (mut document, root) = document_with_root();
        let button = document.create_element("button");
        document.set_attribute(button, "id", "button");
        document.append_child(root, button);
        append_text(&mut document, button, "Prefix");
        let span = document.create_element("span");
        document.set_attribute(span, "aria-labelledby", "button");
        document.set_attribute(span, "aria-label", "Fallback");
        document.append_child(button, span);
        append_text(&mut document, button, "Suffix");
        assert_eq!(
            node_name(&document, button),
            "Prefix Prefix Fallback Suffix"
        );

        document.set_attribute(span, "id", "self");
        document.set_attribute(span, "aria-labelledby", "self");
        assert_eq!(node_name(&document, button), "Prefix Fallback Suffix");
    }

    #[test]
    fn contents_and_relations_share_the_object_budget() {
        for depth in [99, 100] {
            let (mut document, root) = document_with_root();
            let button = document.create_element("button");
            document.append_child(root, button);
            let mut parent = button;
            for _ in 0..depth {
                let span = document.create_element("span");
                document.append_child(parent, span);
                parent = span;
            }
            append_text(&mut document, parent, "End");
            assert_eq!(
                node_name(&document, button),
                if depth == 99 { "End" } else { "" }
            );
        }
    }

    fn alternating_relation_chain_name(pair_count: usize) -> String {
        let (mut document, root) = document_with_root();

        let button = document.create_element("button");
        assert!(document.set_attribute(button, "aria-labelledby", "input0"));
        append_text(&mut document, button, "Fallback");
        assert!(document.append_child(root, button));

        for index in 0..pair_count {
            let input_id = format!("input{index}");
            let target_id = if index + 1 < pair_count {
                format!("input{}", index + 1)
            } else {
                "end".to_owned()
            };

            let label = document.create_element("label");
            assert!(document.set_attribute(label, "for", &input_id));
            assert!(document.set_attribute(label, "aria-labelledby", &target_id));
            assert!(document.append_child(root, label));

            let input = document.create_element("input");
            assert!(document.set_attribute(input, "id", &input_id));
            assert!(document.append_child(root, input));
        }

        let end = document.create_element("span");
        assert!(document.set_attribute(end, "id", "end"));
        append_text(&mut document, end, "End");
        assert!(document.append_child(root, end));

        node_name(&document, button)
    }

    #[test]
    fn accessible_name_relation_budget_matches_chromium_boundary() {
        assert_eq!(alternating_relation_chain_name(49), "End");
        assert_eq!(alternating_relation_chain_name(50), "");
    }

    #[test]
    fn password_value_is_masked_per_utf16_code_unit() {
        // Chromium's Accessibility.getFullAXTree masks both initial and live values.
        for (password, bullet_count) in [
            ("secret", 6),
            ("密码", 2),
            ("😀", 2),
            ("a😀密", 4),
            ("e\u{301}", 2),
            ("👩\u{200d}💻", 5),
            ("", 0),
        ] {
            for live_value in [false, true] {
                let (mut document, root) = document_with_root();
                let input = document.create_element("input");
                assert!(document.set_attribute(input, "type", "password"));
                assert!(document.append_child(root, input));
                if live_value {
                    assert!(document.set_attribute(input, "value", "initial"));
                    let element = document
                        .node_mut(input)
                        .expect("password input")
                        .data_mut()
                        .as_element_mut()
                        .expect("password input element");
                    assert!(element.set_input_value(password));
                } else {
                    assert!(document.set_attribute(input, "value", password));
                }

                let value = ax_value(
                    &document,
                    input,
                    document.node(input).expect("password input"),
                );
                let expected = (bullet_count > 0).then(|| {
                    json!({
                        "type": "string",
                        "value": "\u{2022}".repeat(bullet_count),
                    })
                });
                assert_eq!(value, expected, "password={password:?}, live={live_value}");
            }
        }
    }
}
