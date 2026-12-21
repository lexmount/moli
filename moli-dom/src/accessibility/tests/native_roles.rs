use super::*;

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
        check_role_and_name(&document, node, role, "");
        document.set_attribute(node, "role", "unknown note");
        check_role_and_name(&document, node, "note", "");
        document.remove_attribute(node, "role");
        check_role_and_name(&document, node, role, "");
        let foreign = document.create_element_ns(Some("urn:other"), tag).unwrap();
        assert!(document.append_child(host, foreign));
        check_role_and_name(&document, foreign, "generic", "");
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
        check_role_and_name(&document, input, role, "Volume");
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
