use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use super::*;
use crate::{
    NodeId,
    native::{DomHost, NativeDom},
};

#[derive(Default)]
pub(super) struct FixtureStyles(std::collections::HashMap<NodeId, AccessibilityStyle>);

impl FixtureStyles {
    pub(super) fn visible(document: &crate::native::DomHost) -> Self {
        Self(
            document
                .nodes()
                .iter()
                .filter(|node| node.is_element())
                .map(|node| {
                    (
                        node.id(),
                        AccessibilityStyle {
                            display_none: false,
                            visibility_visible: true,
                            hides_contents: false,
                            block_level: false,
                            atomic_inline: false,
                        },
                    )
                })
                .collect(),
        )
    }

    pub(super) fn insert(&mut self, node: NodeId, style: AccessibilityStyle) {
        self.0.insert(node, style);
    }
}

impl AccessibilityStyleSource for FixtureStyles {
    fn element_style(&mut self, node: NodeId) -> Option<AccessibilityStyle> {
        self.0.get(&node).copied()
    }
}

fn backend_node_id(node: NodeId) -> u32 {
    u32::try_from(node.index() + 1).expect("fixture backend id")
}

fn tree(document: &DomHost) -> Vec<Value> {
    request(
        document,
        &mut FixtureStyles::visible(document),
        document.document_node_id(),
        AccessibilityRequest::Tree { max_depth: None },
    )
    .expect("fixture AX tree")
}

fn request(
    document: &DomHost,
    styles: &mut dyn AccessibilityStyleSource,
    node: NodeId,
    request: AccessibilityRequest,
) -> Option<Vec<Value>> {
    accessibility_payloads_for_document(
        document,
        &mut AccessibilityInput::new(styles, AccessibilityFrameState::Active),
        node,
        request,
        &mut |node| Some(backend_node_id(node)),
    )
}

fn document_with_host() -> (DomHost, NodeId) {
    let mut document = DomHost::from_dom(NativeDom::new_html(
        url::Url::parse("https://example.test/").expect("valid document URL"),
    ));
    let host = append_element(&mut document, NodeId::new(0), "div");
    (document, host)
}

fn append_element(document: &mut DomHost, parent: NodeId, tag: &str) -> NodeId {
    let element = document.create_element(tag);
    assert!(document.append_child(parent, element));
    element
}

fn append_text(document: &mut DomHost, parent: NodeId, text: &str) {
    let text = document.create_text_node(text);
    assert!(document.append_child(parent, text));
}

fn node_by_id(nodes: &[Value], node_id: NodeId) -> &Value {
    let backend_id = backend_node_id(node_id);
    nodes
        .iter()
        .find(|node| node["backendDOMNodeId"] == backend_id)
        .unwrap_or_else(|| panic!("missing AX node for {node_id:?}: {nodes:?}"))
}

fn button_names(nodes: &[Value]) -> Vec<&str> {
    nodes
        .iter()
        .filter(|node| node["role"]["value"] == "button")
        .map(|node| node["name"]["value"].as_str().expect("button name"))
        .collect()
}

#[test]
fn html_element_roles_respect_author_overrides_and_namespaces() {
    let (mut document, host) = document_with_host();
    for (tag, role) in [
        ("dfn", "term"),
        ("dir", "list"),
        ("hgroup", "group"),
        ("mark", "mark"),
        ("menu", "list"),
        ("search", "search"),
    ] {
        let node = append_element(&mut document, host, tag);
        assert_eq!(node_by_id(&tree(&document), node)["role"]["value"], role);
        document.set_attribute(node, "role", "unknown note");
        assert_eq!(node_by_id(&tree(&document), node)["role"]["value"], "note");
        document.remove_attribute(node, "role");
        assert_eq!(node_by_id(&tree(&document), node)["role"]["value"], role);
        let foreign = document.create_element_ns(Some("urn:other"), tag).unwrap();
        assert!(document.append_child(host, foreign));
        assert_eq!(
            node_by_id(&tree(&document), foreign)["role"]["value"],
            "generic"
        );
    }
}

#[test]
fn range_tracks_the_current_input_type_and_keeps_its_label() {
    let (mut document, host) = document_with_host();
    let input = append_element(&mut document, host, "input");
    document.set_attribute(input, "aria-label", "Volume");
    for (kind, role) in [
        ("range", "slider"),
        ("number", "spinbutton"),
        ("text", "textbox"),
        ("RaNgE", "slider"),
    ] {
        document.set_attribute(input, "type", kind);
        let nodes = tree(&document);
        let node = node_by_id(&nodes, input);
        assert_eq!(node["role"]["value"], role);
        assert_eq!(node["name"]["value"], "Volume");
    }
}

#[test]
fn nested_list_levels_count_only_html_list_containers() {
    let (mut document, host) = document_with_host();
    let menu = append_element(&mut document, host, "menu");
    let dir = append_element(&mut document, menu, "dir");
    let item = append_element(&mut document, dir, "li");
    let level = |document: &DomHost| {
        let nodes = tree(document);
        let properties = node_by_id(&nodes, item)["properties"].as_array().unwrap();
        properties.iter().find(|p| p["name"] == "level").unwrap()["value"]["value"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(level(&document), 2);
    let foreign = document
        .create_element_ns(Some("urn:other"), "menu")
        .unwrap();
    assert!(document.append_child(host, foreign));
    assert!(document.append_child(foreign, dir));
    assert_eq!(level(&document), 1);
}

#[test]
fn ax_requires_styles_for_connected_elements() {
    let (document, _) = document_with_host();
    assert!(
        request(
            &document,
            &mut FixtureStyles::default(),
            document.document_node_id(),
            AccessibilityRequest::Tree { max_depth: None },
        )
        .is_none(),
        "missing computed style must not become a visible default"
    );
}

#[test]
fn ax_hidden_reference_names_cross_transparent_shadow_roots() {
    for mode in ["open", "closed"] {
        let (mut document, host) = document_with_host();
        assert!(document.set_attribute(host, "id", "label"));
        append_text(&mut document, host, "assigned");
        let root = document
            .attach_shadow_root(host, mode)
            .expect("shadow root");
        append_text(&mut document, root, "Shadow ");
        append_element(&mut document, root, "slot");
        let document_id = document.document_node_id();
        let button = append_element(&mut document, document_id, "button");
        assert!(document.set_attribute(button, "aria-labelledby", "label"));
        let mut styles = FixtureStyles::visible(&document);
        styles.insert(
            host,
            AccessibilityStyle {
                display_none: true,
                visibility_visible: true,
                hides_contents: false,
                block_level: true,
                atomic_inline: false,
            },
        );
        let nodes = request(
            &document,
            &mut styles,
            document_id,
            AccessibilityRequest::Tree { max_depth: None },
        )
        .expect("AX tree");
        assert_eq!(
            node_by_id(&nodes, button)["name"]["value"],
            "Shadow assigned"
        );
        assert!(
            !nodes
                .iter()
                .any(|node| node["backendDOMNodeId"] == backend_node_id(host))
        );
    }
}

fn assert_owner_name(document: &DomHost, id: NodeId, role: &str, name: &str) {
    let nodes = tree(document);
    let value = node_by_id(&nodes, id);
    assert_eq!(value["role"]["value"], role);
    assert_eq!(value["name"]["value"].as_str().unwrap_or_default(), name);
}

#[test]
fn the_first_visible_direct_html_legend_or_caption_names_its_owner() {
    for (tag, role, child) in [
        ("fieldset", "group", "legend"),
        ("table", "table", "caption"),
    ] {
        let (mut document, host) = document_with_host();
        let owner = append_element(&mut document, host, tag);
        document.set_attribute(owner, "title", "Tooltip");
        let nested = append_element(&mut document, owner, "div");
        let indirect = append_element(&mut document, nested, child);
        append_text(&mut document, indirect, "Nested");
        let foreign = document
            .create_element_ns(Some("urn:other"), child)
            .unwrap();
        assert!(document.append_child(owner, foreign));
        append_text(&mut document, foreign, "Foreign");
        assert_owner_name(&document, owner, role, "Tooltip");
        let first = append_element(&mut document, owner, child);
        let text = append_element(&mut document, first, "strong");
        append_text(&mut document, text, " First   label ");
        let second = append_element(&mut document, owner, child);
        append_text(&mut document, second, "Second label");
        assert_owner_name(&document, owner, role, "First label");
        document.set_attribute(first, "aria-label", "Alternative");
        assert_owner_name(&document, owner, role, "Alternative");
        document.set_attribute(owner, "aria-label", "Explicit");
        assert_owner_name(&document, owner, role, "Explicit");
        document.remove_attribute(owner, "aria-label");
        document.set_attribute(first, "aria-hidden", "true");
        assert_owner_name(&document, owner, role, "Second label");
        document.set_attribute(second, "aria-hidden", "true");
        assert_owner_name(&document, owner, role, "Tooltip");
        document.remove_attribute(first, "aria-hidden");
        assert_owner_name(&document, owner, role, "Alternative");
    }
}

#[test]
fn ax_tree_queries_shadow_roots_from_hosts() {
    for mode in ["open", "closed"] {
        let (mut document, host) = document_with_host();
        let root = document
            .attach_shadow_root(host, mode)
            .expect("shadow root");
        let button = append_element(&mut document, root, "button");
        append_text(&mut document, button, "Shadow action");
        let document_id = document.document_node_id();
        let outside = append_element(&mut document, document_id, "button");
        append_text(&mut document, outside, "Outside action");

        let nodes = request(
            &document,
            &mut FixtureStyles::visible(&document),
            root,
            AccessibilityRequest::Tree { max_depth: None },
        )
        .expect("fixture AX tree");
        assert_eq!(nodes[0]["backendDOMNodeId"], backend_node_id(host));
        assert_eq!(button_names(&nodes), ["Shadow action"]);
        assert_eq!(
            node_by_id(&nodes, button)["nodeId"],
            node_by_id(&tree(&document), button)["nodeId"]
        );
        assert!(!nodes.iter().any(|node| {
            node["backendDOMNodeId"] == backend_node_id(root)
                || node["backendDOMNodeId"] == backend_node_id(outside)
        }));
    }
}

fn assert_group_name(document: &DomHost, id: NodeId, role: &str, name: &str) {
    let nodes = tree(document);
    let value = node_by_id(&nodes, id);
    assert_eq!(value["role"]["value"], role);
    assert_eq!(value["name"]["value"].as_str().unwrap_or_default(), name);
}

#[test]
fn optgroup_uses_an_initial_legend_before_its_label_attribute() {
    let (mut document, host) = document_with_host();
    let select = append_element(&mut document, host, "select");
    let group = append_element(&mut document, select, "optgroup");
    document.set_attribute(group, "title", "Tooltip");
    document.set_attribute(group, "label", "Attribute");
    assert_group_name(&document, group, "group", "Attribute");
    append_text(&mut document, group, " \n");
    let legend = append_element(&mut document, group, "legend");
    append_text(&mut document, legend, " From ");
    let img = append_element(&mut document, legend, "img");
    document.set_attribute(img, "alt", " Image ");
    let script = append_element(&mut document, legend, "script");
    append_text(&mut document, script, "Ignored");
    let option = append_element(&mut document, group, "option");
    append_text(&mut document, option, "Choice");
    assert_group_name(&document, group, "group", "From Image");
    document.set_attribute(group, "aria-label", "Override");
    assert_group_name(&document, group, "group", "Override");
    document.remove_attribute(group, "aria-label");
    assert!(document.append_child(group, legend));
    assert_group_name(&document, group, "group", "Attribute");
    document.remove_attribute(group, "label");
    assert_group_name(&document, group, "group", "Tooltip");
}

#[test]
fn optgroup_name_uses_the_first_element_and_checks_the_legend_namespace() {
    let (mut document, host) = document_with_host();
    let select = append_element(&mut document, host, "select");
    let group = append_element(&mut document, select, "optgroup");
    document.set_attribute(group, "label", "Fallback");
    let comment = document.create_comment("ignored");
    assert!(document.append_child(group, comment));
    append_text(&mut document, group, "prefix");
    let foreign = document
        .create_element_ns(Some("urn:test"), "legend")
        .unwrap();
    assert!(document.append_child(group, foreign));
    append_text(&mut document, foreign, "Foreign");
    let legend = append_element(&mut document, group, "legend");
    append_text(&mut document, legend, "Group name");
    assert_group_name(&document, group, "group", "Fallback");
    assert!(document.remove_child(group, foreign));
    assert_group_name(&document, group, "group", "Group name");
}

#[test]
fn caption_names_the_only_image_after_alt_and_title() {
    let (mut document, host) = document_with_host();
    let figure = append_element(&mut document, host, "figure");
    let caption = append_element(&mut document, figure, "figcaption");
    let emphasis = append_element(&mut document, caption, "em");
    append_text(&mut document, emphasis, " Figure 1 ");
    append_text(&mut document, figure, " \n");
    let image = append_element(&mut document, figure, "img");
    let image_name = |document: &DomHost| {
        node_by_id(&tree(document), image)["name"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(image_name(&document), "Figure 1");
    document.set_attribute(caption, "aria-label", "Chart");
    assert_eq!(image_name(&document), "Chart");
    document.set_attribute(image, "title", "");
    assert_eq!(image_name(&document), "");
    document.set_attribute(image, "title", "Tooltip");
    assert_eq!(image_name(&document), "Tooltip");
    document.set_attribute(image, "alt", "Photo");
    assert_eq!(image_name(&document), "Photo");
    document.remove_attribute(image, "title");
    document.set_attribute(image, "alt", "");
    assert_eq!(image_name(&document), "");
    document.remove_attribute(image, "alt");
    let other = append_element(&mut document, figure, "img");
    assert_eq!(image_name(&document), "");
    assert!(document.append_child(host, other));
    assert_eq!(image_name(&document), "Chart");
    append_text(&mut document, figure, "Other content");
    assert_eq!(image_name(&document), "");
}

#[test]
fn ax_tree_names_shadow_hosts_from_composed_contents() {
    for mode in ["open", "closed"] {
        let (mut document, host) = document_with_host();
        assert!(document.set_attribute(host, "role", "button"));
        append_text(&mut document, host, "host name");
        let root = document
            .attach_shadow_root(host, mode)
            .expect("shadow root");
        append_text(&mut document, root, "Shadow ");
        append_element(&mut document, root, "slot");

        assert_eq!(
            node_by_id(&tree(&document), host)["name"]["value"],
            "Shadow host name"
        );
    }
}

#[test]
fn ax_tree_includes_nested_shadow_controls_and_host_ancestors() {
    for mode in ["open", "closed"] {
        let (mut document, host) = document_with_host();
        let root = document
            .attach_shadow_root(host, mode)
            .expect("shadow root");
        let nested_host = append_element(&mut document, root, "div");
        let nested_root = document
            .attach_shadow_root(nested_host, mode)
            .expect("nested shadow root");
        let button = append_element(&mut document, nested_root, "button");
        append_text(&mut document, button, "Shadow action");

        let nodes = tree(&document);
        let button_node = node_by_id(&nodes, button);
        assert_eq!(button_node["role"]["value"], "button");
        assert_eq!(button_node["name"]["value"], "Shadow action");
        assert_eq!(button_node["ignored"], false);
        assert_eq!(
            button_node["parentId"],
            node_by_id(&nodes, nested_host)["nodeId"]
        );
        assert_eq!(
            node_by_id(&nodes, nested_host)["parentId"],
            node_by_id(&nodes, host)["nodeId"]
        );

        let ancestors = request(
            &document,
            &mut FixtureStyles::visible(&document),
            button,
            AccessibilityRequest::Ancestors,
        )
        .expect("fixture AX ancestors");
        let backend_ids = ancestors
            .iter()
            .map(|node| node["backendDOMNodeId"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            backend_ids,
            [button, nested_host, host, document.document_node_id()]
                .map(|id| json!(backend_node_id(id)))
        );
    }
}

#[test]
fn ax_tree_uses_slot_order_and_replaces_fallback_after_assignment_changes() {
    let (mut document, host) = document_with_host();
    let first = append_element(&mut document, host, "button");
    assert!(document.set_attribute(first, "slot", "second"));
    append_text(&mut document, first, "First");
    let second = append_element(&mut document, host, "button");
    assert!(document.set_attribute(second, "slot", "first"));
    append_text(&mut document, second, "Second");
    let unassigned = append_element(&mut document, host, "button");
    append_text(&mut document, unassigned, "Unassigned");

    let root = document
        .attach_shadow_root(host, "open")
        .expect("shadow root");
    let first_slot = append_element(&mut document, root, "slot");
    assert!(document.set_attribute(first_slot, "name", "first"));
    let fallback = append_element(&mut document, first_slot, "button");
    append_text(&mut document, fallback, "Fallback");
    let second_slot = append_element(&mut document, root, "slot");
    assert!(document.set_attribute(second_slot, "name", "second"));

    let nodes = tree(&document);
    assert_eq!(button_names(&nodes), ["Second", "First"]);
    assert_eq!(
        node_by_id(&nodes, second)["parentId"],
        node_by_id(&nodes, first_slot)["nodeId"]
    );

    assert!(document.set_attribute(second, "slot", "missing"));
    let nodes = tree(&document);
    assert_eq!(button_names(&nodes), ["Fallback", "First"]);
}

fn assert_control_name(document: &DomHost, id: NodeId, role: &str, name: &str) {
    let nodes = tree(document);
    let value = node_by_id(&nodes, id);
    assert_eq!(value["role"]["value"], role);
    assert_eq!(value["name"]["value"].as_str().unwrap_or_default(), name);
}

#[test]
fn image_button_uses_alt_then_title_before_the_submit_default() {
    let (mut document, host) = document_with_host();
    let button = append_element(&mut document, host, "input");
    document.set_attribute(button, "type", "image");
    assert_control_name(&document, button, "button", "Submit");
    document.set_attribute(button, "title", "  Save  draft ");
    assert_control_name(&document, button, "button", "Save draft");
    document.set_attribute(button, "value", "internal");
    assert_control_name(&document, button, "button", "Save draft");
    document.set_attribute(button, "alt", "");
    assert_control_name(&document, button, "button", "");
    document.set_attribute(button, "alt", "Disk");
    assert_control_name(&document, button, "button", "Disk");
    document.set_attribute(button, "aria-label", "Upload");
    assert_control_name(&document, button, "button", "Upload");
    document.remove_attribute(button, "aria-label");
    document.remove_attribute(button, "alt");
    document.set_attribute(button, "title", " ");
    assert_control_name(&document, button, "button", "Submit");
}

#[test]
fn button_names_distinguish_a_missing_value_from_an_empty_one() {
    let (mut document, host) = document_with_host();
    let button = append_element(&mut document, host, "input");
    document.set_attribute(button, "title", "Continue");
    for (kind, default) in [
        ("button", "Continue"),
        ("submit", "Submit"),
        ("reset", "Reset"),
    ] {
        document.set_attribute(button, "type", kind);
        assert_control_name(&document, button, "button", default);
        document.set_attribute(button, "value", "  Next  ");
        assert_control_name(&document, button, "button", "Next");
        document.set_attribute(button, "value", "");
        assert_control_name(&document, button, "button", "Continue");
        document.remove_attribute(button, "value");
    }
}

#[test]
fn aria_placeholder_is_the_last_name_source_for_text_controls_only() {
    let (mut document, host) = document_with_host();
    for tag in ["input", "textarea"] {
        let control = append_element(&mut document, host, tag);
        document.set_attribute(control, "aria-placeholder", "  Last   resort  ");
        assert_control_name(&document, control, "textbox", "Last resort");
        document.set_attribute(control, "placeholder", "  ");
        assert_control_name(&document, control, "textbox", "Last resort");
        document.set_attribute(control, "placeholder", "Example");
        assert_control_name(&document, control, "textbox", "Example");
        document.set_attribute(control, "title", "Hint");
        assert_control_name(&document, control, "textbox", "Hint");
        document.set_attribute(control, "aria-label", "Name");
        assert_control_name(&document, control, "textbox", "Name");
    }
    let checkbox = append_element(&mut document, host, "input");
    document.set_attribute(checkbox, "type", "checkbox");
    document.set_attribute(checkbox, "aria-placeholder", "Unused");
    assert_control_name(&document, checkbox, "checkbox", "");
}

#[test]
fn ax_tree_names_shadow_controls_from_assigned_text_and_scoped_labels() {
    let (mut document, host) = document_with_host();
    let assigned = append_element(&mut document, host, "span");
    append_text(&mut document, assigned, "Assigned name");
    let document_id = document.document_node_id();
    let outside_label = append_element(&mut document, document_id, "span");
    assert!(document.set_attribute(outside_label, "id", "label"));
    append_text(&mut document, outside_label, "Outside label");

    let root = document
        .attach_shadow_root(host, "open")
        .expect("shadow root");
    let button = append_element(&mut document, root, "button");
    let slot = append_element(&mut document, button, "slot");
    append_text(&mut document, slot, "Fallback name");
    let label = append_element(&mut document, root, "span");
    assert!(document.set_attribute(label, "id", "label"));
    append_text(&mut document, label, "Shadow label");
    let labelled_button = append_element(&mut document, root, "button");
    assert!(document.set_attribute(labelled_button, "aria-labelledby", "label"));

    let nodes = tree(&document);
    assert_eq!(node_by_id(&nodes, button)["name"]["value"], "Assigned name");
    assert_eq!(
        node_by_id(&nodes, labelled_button)["name"]["value"],
        "Shadow label"
    );
}

fn assert_aside_name(document: &DomHost, id: NodeId, role: &str, name: &str) {
    let nodes = tree(document);
    let value = node_by_id(&nodes, id);
    assert_eq!(value["role"]["value"], role);
    assert_eq!(value["name"]["value"].as_str().unwrap_or_default(), name);
}

#[test]
fn aside_landmarks_follow_live_ancestry_and_names() {
    let (mut document, host) = document_with_host();
    let main = append_element(&mut document, host, "main");
    let wrapper = append_element(&mut document, host, "div");
    let aside = append_element(&mut document, wrapper, "aside");
    assert_aside_name(&document, aside, "complementary", "");
    assert!(document.append_child(main, wrapper));
    assert_aside_name(&document, aside, "complementary", "");
    for tag in ["article", "aside", "nav", "section"] {
        let section = append_element(&mut document, main, tag);
        assert!(document.append_child(section, wrapper));
        assert_aside_name(&document, aside, "generic", "");
        document.set_attribute(aside, "aria-label", "Tools");
        assert_aside_name(&document, aside, "complementary", "Tools");
        document.remove_attribute(aside, "aria-label");
        document.set_attribute(aside, "role", "complementary");
        assert_aside_name(&document, aside, "complementary", "");
        document.remove_attribute(aside, "role");
    }
    assert!(document.append_child(host, wrapper));
    assert_aside_name(&document, aside, "complementary", "");
}

#[test]
fn ax_tree_inherits_aria_hidden_from_shadow_host() {
    let (mut document, host) = document_with_host();
    assert!(document.set_attribute(host, "aria-hidden", "true"));
    let root = document
        .attach_shadow_root(host, "open")
        .expect("shadow root");
    let button = append_element(&mut document, root, "button");
    append_text(&mut document, button, "Hidden action");

    let nodes = tree(&document);
    let button_node = node_by_id(&nodes, button);
    assert_eq!(button_node["ignored"], true);
    assert_eq!(
        button_node["ignoredReasons"][0]["name"],
        "ariaHiddenSubtree"
    );
    assert_eq!(
        button_node["ignoredReasons"][0]["value"]["relatedNodes"][0]["backendDOMNodeId"],
        backend_node_id(host)
    );
}

struct RecordingStyles {
    facts: FixtureStyles,
    missing: HashSet<NodeId>,
    reads: Vec<NodeId>,
}

impl RecordingStyles {
    fn new(document: &DomHost) -> Self {
        Self {
            facts: FixtureStyles::visible(document),
            missing: HashSet::new(),
            reads: Vec::new(),
        }
    }

    fn assert_read_once(&self) {
        assert_eq!(
            self.reads.len(),
            self.reads.iter().collect::<HashSet<_>>().len(),
            "each required element style must be read once: {:?}",
            self.reads
        );
    }
}

impl AccessibilityStyleSource for RecordingStyles {
    fn element_style(&mut self, node: NodeId) -> Option<AccessibilityStyle> {
        self.reads.push(node);
        if self.missing.contains(&node) {
            None
        } else {
            self.facts.element_style(node)
        }
    }
}

#[test]
fn local_requests_only_read_their_dependencies_as_unrelated_subtrees_grow() {
    for size in [0, 2048] {
        let (mut document, host) = document_with_host();
        let target = append_element(&mut document, host, "button");
        document.set_attribute(target, "aria-label", "Target");
        let child = append_element(&mut document, target, "span");
        append_text(&mut document, child, "Contents");
        let unrelated = append_element(&mut document, host, "div");
        let untouched = (0..size)
            .map(|_| {
                let node = append_element(&mut document, unrelated, "span");
                append_text(&mut document, node, "Unrelated");
                node
            })
            .collect::<HashSet<_>>();

        for (query, reads_sibling) in [
            (AccessibilityRequest::Node, false),
            (
                AccessibilityRequest::Partial {
                    fetch_relatives: false,
                },
                false,
            ),
            (
                AccessibilityRequest::Partial {
                    fetch_relatives: true,
                },
                true,
            ),
            (AccessibilityRequest::Ancestors, true),
            (AccessibilityRequest::Tree { max_depth: None }, false),
        ] {
            let mut styles = RecordingStyles::new(&document);
            styles.missing = untouched.clone();
            if !reads_sibling {
                styles.missing.insert(unrelated);
            }
            let mut refs = HashMap::new();
            let nodes = accessibility_payloads_for_document(
                &document,
                &mut AccessibilityInput::new(&mut styles, AccessibilityFrameState::Active),
                target,
                query,
                &mut |node| Some(*refs.entry(node).or_insert(backend_node_id(node))),
            )
            .expect("unrelated missing styles must not affect a local AX request");
            assert_eq!(node_by_id(&nodes, target)["name"]["value"], "Target");
            let mut expected = HashSet::from([host, target, child]);
            if reads_sibling {
                expected.insert(unrelated);
            }
            assert_eq!(
                styles.reads.iter().copied().collect::<HashSet<_>>(),
                expected,
                "{query:?}, unrelated size {size}"
            );
            styles.assert_read_once();
            assert!(
                refs.keys().all(|id| !untouched.contains(id)),
                "unrelated descendants must not receive backend refs"
            );
        }
    }
}

#[test]
fn local_names_can_read_hidden_shadow_labels_outside_the_projected_subtree() {
    for mode in ["open", "closed"] {
        let (mut document, host) = document_with_host();
        let target = append_element(&mut document, host, "button");
        document.set_attribute(target, "aria-labelledby", "external-label");
        let root = document.document_node_id();
        let label = append_element(&mut document, root, "div");
        document.set_attribute(label, "id", "external-label");
        let assigned = append_element(&mut document, label, "span");
        append_text(&mut document, assigned, "assigned");
        let shadow = document
            .attach_shadow_root(label, mode)
            .expect("shadow root");
        append_text(&mut document, shadow, "Shadow");
        let slot = append_element(&mut document, shadow, "slot");
        let unrelated = append_element(&mut document, root, "div");
        for query in [
            AccessibilityRequest::Node,
            AccessibilityRequest::Partial {
                fetch_relatives: false,
            },
            AccessibilityRequest::Tree { max_depth: None },
        ] {
            let mut styles = RecordingStyles::new(&document);
            let hidden = AccessibilityStyle {
                display_none: true,
                visibility_visible: true,
                hides_contents: false,
                block_level: true,
                atomic_inline: false,
            };
            styles.facts.insert(label, hidden);
            styles.missing.insert(unrelated);
            let nodes =
                request(&document, &mut styles, target, query).expect("local named AX node");
            assert_eq!(
                node_by_id(&nodes, target)["name"]["value"],
                "Shadow assigned"
            );
            assert!(
                nodes
                    .iter()
                    .all(|node| node["backendDOMNodeId"] != backend_node_id(label))
            );
            assert_eq!(
                styles.reads.iter().copied().collect::<HashSet<_>>(),
                HashSet::from([host, target, label, assigned, slot])
            );
            styles.assert_read_once();

            styles.missing.insert(label);
            assert!(
                request(&document, &mut styles, target, query).is_none(),
                "a required external label style must not become an empty name"
            );
        }
    }
}

#[test]
fn required_content_and_child_id_styles_fail_the_whole_request() {
    let (mut document, host) = document_with_host();
    let target = append_element(&mut document, host, "button");
    let child = append_element(&mut document, target, "span");
    append_text(&mut document, child, "Action");
    for explicit_name in [false, true] {
        if explicit_name {
            document.set_attribute(target, "aria-label", "Explicit");
        }
        let mut styles = RecordingStyles::new(&document);
        styles.missing.insert(child);
        assert!(
            request(&document, &mut styles, target, AccessibilityRequest::Node).is_none(),
            "required name contents and childIds must propagate missing styles"
        );
    }
}

#[test]
fn descendant_text_alternatives_read_only_required_external_styles() {
    let (mut document, host) = document_with_host();
    let target = append_element(&mut document, host, "button");
    let child = append_element(&mut document, target, "span");
    document.set_attribute(child, "aria-labelledby", "external");
    let root = document.document_node_id();
    let label = append_element(&mut document, root, "span");
    document.set_attribute(label, "id", "external");
    document.set_attribute(label, "aria-label", "Copy");
    let unrelated = append_element(&mut document, root, "div");
    for query in [
        AccessibilityRequest::Node,
        AccessibilityRequest::Partial {
            fetch_relatives: false,
        },
    ] {
        let mut styles = RecordingStyles::new(&document);
        styles.facts.insert(
            label,
            AccessibilityStyle {
                display_none: true,
                visibility_visible: true,
                hides_contents: false,
                block_level: false,
                atomic_inline: false,
            },
        );
        styles.missing.insert(unrelated);
        let nodes = request(&document, &mut styles, target, query).expect("local named AX node");
        assert_eq!(node_by_id(&nodes, target)["name"]["value"], "Copy");
        assert_eq!(
            styles.reads.iter().copied().collect::<HashSet<_>>(),
            HashSet::from([host, target, child, label])
        );
        styles.assert_read_once();

        styles.missing.insert(label);
        assert!(
            request(&document, &mut styles, target, query).is_none(),
            "required descendant reference styles must not become an empty name"
        );
    }
}

#[test]
fn full_tree_does_not_read_styles_below_a_not_rendered_branch() {
    let (mut document, host) = document_with_host();
    let hidden = append_element(&mut document, host, "div");
    let child = append_element(&mut document, hidden, "button");
    append_text(&mut document, child, "Hidden action");
    let mut styles = RecordingStyles::new(&document);
    styles.facts.insert(
        hidden,
        AccessibilityStyle {
            display_none: true,
            visibility_visible: true,
            hides_contents: false,
            block_level: true,
            atomic_inline: false,
        },
    );
    styles.missing.insert(child);
    let nodes = request(
        &document,
        &mut styles,
        document.document_node_id(),
        AccessibilityRequest::Tree { max_depth: None },
    )
    .expect("hidden descendants need no AX styles");
    assert!(button_names(&nodes).is_empty());
    assert_eq!(
        styles.reads.iter().copied().collect::<HashSet<_>>(),
        HashSet::from([host, hidden])
    );
    styles.assert_read_once();
}

#[test]
fn ax_child_document_root_uses_its_own_title_url_and_focus() {
    let mut document = DomHost::from_dom(NativeDom::new_html(
        url::Url::parse("https://example.test/top.html").expect("valid document URL"),
    ));
    let top = document.document_node_id();
    let top_html = append_element(&mut document, top, "html");
    let top_head = append_element(&mut document, top_html, "head");
    let top_title = append_element(&mut document, top_head, "title");
    append_text(&mut document, top_title, "Top title");
    let child = document.create_detached_html_document_with_url(
        url::Url::parse("https://example.test/sub/child.html").expect("valid child URL"),
    );
    let html = append_element(&mut document, child, "html");
    let head = append_element(&mut document, html, "head");
    let title = append_element(&mut document, head, "title");
    append_text(&mut document, title, "Child title");
    append_element(&mut document, html, "body");

    let root = |nodes: Vec<Value>, node: NodeId| -> (String, Value) {
        let root = node_by_id(&nodes, node).clone();
        (
            root["name"]["value"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            root["properties"].clone(),
        )
    };
    let property = |properties: &Value, name: &str| {
        properties
            .as_array()
            .and_then(|all| all.iter().find(|p| p["name"] == name))
            .map(|p| p["value"]["value"].clone())
    };
    let (name, properties) = root(tree(&document), top);
    assert_eq!(name, "Top title");
    assert_eq!(property(&properties, "focused"), Some(json!(true)));
    let child_nodes = request(
        &document,
        &mut FixtureStyles::visible(&document),
        child,
        AccessibilityRequest::Tree { max_depth: None },
    )
    .expect("child AX tree");
    let (name, properties) = root(child_nodes, child);
    assert_eq!(name, "Child title");
    assert_eq!(
        property(&properties, "url"),
        Some(json!("https://example.test/sub/child.html"))
    );
    assert_eq!(property(&properties, "focused"), None);
}

fn check_embedded_name(document: &DomHost, id: NodeId, role: &str, name: &str) {
    let nodes = tree(document);
    let value = node_by_id(&nodes, id);
    assert_eq!(value["role"]["value"], role);
    assert_eq!(value["name"]["value"].as_str().unwrap_or_default(), name);
}

#[test]
fn embedded_text_fields_contribute_their_current_value_to_a_native_label() {
    let (mut document, host) = document_with_host();
    let label = append_element(&mut document, host, "label");
    let checkbox = append_element(&mut document, label, "input");
    document.set_attribute(checkbox, "type", "checkbox");
    append_text(&mut document, label, "Send to ");
    let field = append_element(&mut document, label, "input");
    document.set_attribute(field, "aria-label", "Recipient");
    document.set_attribute(field, "value", "Alex");
    let message = append_element(&mut document, label, "textarea");
    document.set_attribute(message, "aria-label", "Message");
    append_text(&mut document, message, "Hello");
    check_embedded_name(&document, checkbox, "checkbox", "Send to Alex Hello");
    document.set_input_value(field, "Blair");
    document.set_input_value(message, "Good morning");
    check_embedded_name(
        &document,
        checkbox,
        "checkbox",
        "Send to Blair Good morning",
    );
    check_embedded_name(&document, field, "textbox", "Recipient");
    check_embedded_name(&document, message, "textbox", "Message");
    document.set_input_value(field, "");
    check_embedded_name(
        &document,
        checkbox,
        "checkbox",
        "Send to Recipient Good morning",
    );
}

#[test]
fn embedded_textbox_references_distinguish_the_owner_from_another_control() {
    let (mut document, host) = document_with_host();
    let button = append_element(&mut document, host, "button");
    let field = append_element(&mut document, host, "input");
    document.set_attribute(field, "id", "field");
    document.set_attribute(field, "aria-label", "Search terms");
    document.set_attribute(field, "aria-labelledby", "field");
    document.set_attribute(field, "type", "search");
    document.set_attribute(field, "value", "Birds");
    document.set_attribute(button, "aria-labelledby", "field");
    check_embedded_name(&document, button, "button", "Birds");
    check_embedded_name(&document, field, "searchbox", "Search terms");
    document.set_attribute(field, "type", "password");
    document.set_input_value(field, "a😀");
    check_embedded_name(&document, button, "button", "•••");
}

#[test]
fn embedded_range_controls_prefer_value_text_then_number_then_native_value() {
    let (mut document, host) = document_with_host();
    let button = append_element(&mut document, host, "button");
    append_text(&mut document, button, "Volume");
    let level = append_element(&mut document, button, "input");
    document.set_attribute(level, "type", "range");
    document.set_attribute(level, "value", "2");
    document.set_attribute(level, "aria-label", "Level");
    check_embedded_name(&document, button, "button", "Volume 2");
    document.set_attribute(level, "aria-valuenow", "3");
    check_embedded_name(&document, button, "button", "Volume 3");
    document.set_attribute(level, "aria-valuetext", "Low");
    check_embedded_name(&document, button, "button", "Volume Low");
    check_embedded_name(&document, level, "slider", "Level");
    let step = append_element(&mut document, button, "span");
    document.set_attribute(step, "role", "spinbutton");
    document.set_attribute(step, "aria-label", "Step");
    document.set_attribute(step, "aria-valuenow", "4");
    append_text(&mut document, step, "4.00");
    check_embedded_name(&document, button, "button", "Volume Low 4");
}

#[test]
fn embedded_listboxes_contribute_only_the_names_of_selected_options() {
    let (mut document, host) = document_with_host();
    document.set_attribute(host, "role", "button");
    append_text(&mut document, host, "Route");
    let select = append_element(&mut document, host, "select");
    document.set_attribute(select, "aria-label", "Start");
    document.set_attribute(select, "size", "3");
    let first = append_element(&mut document, select, "option");
    append_text(&mut document, first, "Oslo");
    let second = append_element(&mut document, select, "option");
    document.set_attribute(second, "value", "BER");
    document.set_attribute(second, "label", "Berlin");
    document.set_attribute(second, "selected", "");
    check_embedded_name(&document, host, "button", "Route Berlin");
    check_embedded_name(&document, select, "listbox", "Start");
    document.set_attribute(second, "aria-label", "Berlin Central");
    check_embedded_name(&document, host, "button", "Route Berlin Central");
    document.remove_attribute(second, "aria-label");

    let list = append_element(&mut document, host, "div");
    document.set_attribute(list, "role", "listbox");
    document.set_attribute(list, "aria-label", "Stop");
    let group = append_element(&mut document, list, "div");
    document.set_attribute(group, "role", "group");
    let stop = append_element(&mut document, group, "span");
    document.set_attribute(stop, "role", "option");
    document.set_attribute(stop, "aria-selected", "true");
    document.set_attribute(stop, "aria-label", "Paris");
    append_text(&mut document, stop, "CDG");
    let other = append_element(&mut document, list, "span");
    document.set_attribute(other, "role", "option");
    append_text(&mut document, other, "Rome");
    check_embedded_name(&document, host, "button", "Route Berlin Paris");
    check_embedded_name(&document, list, "listbox", "Stop");
    document.set_attribute(stop, "aria-selected", "false");
    check_embedded_name(&document, host, "button", "Route Berlin Stop");
    document.remove_attribute(list, "aria-label");
    check_embedded_name(&document, host, "button", "Route Berlin");
    document.set_attribute(other, "aria-selected", "true");
    check_embedded_name(&document, host, "button", "Route Berlin Rome");
    let popup = append_element(&mut document, list, "div");
    document.set_attribute(popup, "role", "listbox");
    let nested = append_element(&mut document, popup, "span");
    document.set_attribute(nested, "role", "option");
    document.set_attribute(nested, "aria-selected", "true");
    append_text(&mut document, nested, "Porto");
    check_embedded_name(&document, host, "button", "Route Berlin Rome");
    document.set_attribute(list, "role", "combobox");
    check_embedded_name(&document, host, "button", "Route Berlin Rome Porto");
    document.set_attribute(popup, "role", "combobox");
    check_embedded_name(&document, host, "button", "Route Berlin Rome");
}

#[test]
fn ax_embedded_combobox_contributes_its_value_without_replacing_its_own_name() {
    let (mut document, host) = document_with_host();
    assert!(document.set_attribute(host, "role", "button"));
    append_text(&mut document, host, "Move");
    let input = append_element(&mut document, host, "input");
    assert!(document.set_attribute(input, "role", "combobox"));
    assert!(document.set_attribute(input, "aria-label", "Origin"));
    assert!(document.set_attribute(input, "value", "Paris"));
    append_text(&mut document, host, "to");
    let select = append_element(&mut document, host, "select");
    assert!(document.set_attribute(select, "aria-label", "Destination"));
    let first = append_element(&mut document, select, "option");
    append_text(&mut document, first, "London");
    let second = append_element(&mut document, select, "option");
    assert!(document.set_attribute(second, "label", "Berlin"));
    append_text(&mut document, second, "BER");

    let nodes = tree(&document);
    assert_eq!(
        node_by_id(&nodes, host)["name"]["value"],
        "Move Paris to London"
    );
    assert_eq!(node_by_id(&nodes, input)["name"]["value"], "Origin");
    assert_eq!(node_by_id(&nodes, select)["name"]["value"], "Destination");
    assert!(document.set_attribute(second, "selected", ""));
    assert_eq!(
        node_by_id(&tree(&document), host)["name"]["value"],
        "Move Paris to Berlin"
    );
}

#[test]
fn an_unsourced_image_needs_a_name_or_focus_support() {
    let (mut document, host) = document_with_host();
    let image = append_element(&mut document, host, "img");
    assert_control_name(&document, image, "none", "");
    document.set_attribute(image, "src", "");
    document.set_attribute(image, "srcset", " ");
    document.set_attribute(image, "title", "");
    assert_control_name(&document, image, "none", "");
    for (attr, value) in [("src", "a.png"), ("srcset", "b.png 2x")] {
        document.set_attribute(image, attr, value);
        assert_control_name(&document, image, "image", "");
        document.remove_attribute(image, attr);
        assert_control_name(&document, image, "none", "");
    }
    for attr in ["aria-label", "title", "alt"] {
        document.set_attribute(image, attr, "Logo");
        assert_control_name(&document, image, "image", "Logo");
        document.remove_attribute(image, attr);
    }
    document.set_attribute(image, "tabindex", "-1");
    assert_control_name(&document, image, "image", "");
    document.remove_attribute(image, "tabindex");
    document.set_attribute(image, "role", "button");
    assert_control_name(&document, image, "button", "");
}

#[test]
fn an_image_uses_only_preceding_sources_in_an_html_picture() {
    let (mut document, host) = document_with_host();
    let picture = append_element(&mut document, host, "picture");
    let source = append_element(&mut document, picture, "source");
    let image = append_element(&mut document, picture, "img");
    assert_control_name(&document, image, "none", "");
    document.set_attribute(source, "srcset", "chart.png 2x");
    assert_control_name(&document, image, "image", "");
    assert!(document.append_child(picture, source));
    assert_control_name(&document, image, "none", "");
    assert!(document.append_child(host, source));
    assert!(document.append_child(host, image));
    assert_control_name(&document, image, "none", "");
}
