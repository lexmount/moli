use super::*;

#[test]
fn menu_roles_follow_the_outermost_menu_after_moves() {
    let (mut document, host) = document_with_host();
    let bar = append_element(&mut document, host, "menubar");
    let submenu = append_element(&mut document, bar, "submenu");
    let item = append_element(&mut document, submenu, "menuitem");
    append_text(&mut document, item, "Open");
    let list = append_element(&mut document, submenu, "menulist");
    let sibling = append_element(&mut document, bar, "menulist");
    let other = append_element(&mut document, host, "menulist");
    let bad = append_element(&mut document, list, "button");

    for id in [bar, list, sibling] {
        check_role_and_name(&document, id, "group", "");
    }
    check_role_and_name(&document, item, "button", "Open");
    check_role_and_name(&document, other, "menu", "");

    assert!(document.append_child(other, list));
    check_role_and_name(&document, bar, "menubar", "");
    check_role_and_name(&document, sibling, "menu", "");
    check_role_and_name(&document, item, "menuitem", "Open");
    check_role_and_name(&document, other, "group", "");
    assert!(document.remove_child(list, bad));
    check_role_and_name(&document, other, "menu", "");
    check_role_and_name(&document, list, "menu", "");
}

#[test]
fn menu_recovers_after_the_last_content_violation_is_removed() {
    let (mut document, host) = document_with_host();
    let list = append_element(&mut document, host, "menulist");
    append_text(&mut document, list, " \t\n");
    let script = append_element(&mut document, list, "script");
    append_text(&mut document, script, "void 0");
    let template = append_element(&mut document, list, "template");
    append_element(&mut document, template, "button");
    let wrapper = append_element(&mut document, list, "div");
    let item = append_element(&mut document, wrapper, "menuitem");
    let label = append_element(&mut document, item, "div");
    append_text(&mut document, label, "Save");
    check_role_and_name(&document, list, "menu", "");
    for index in ["1", "2"] {
        document.set_attribute(wrapper, "tabindex", index);
        check_role_and_name(&document, list, "group", "");
    }
    document.remove_attribute(wrapper, "tabindex");
    check_role_and_name(&document, list, "menu", "");

    let button = append_element(&mut document, label, "button");
    check_role_and_name(&document, list, "group", "");
    let text = document.create_text_node("\u{a0}");
    assert!(document.append_child(wrapper, text));
    assert!(document.remove_child(label, button));
    check_role_and_name(&document, list, "group", "");
    assert!(document.remove_child(wrapper, text));
    check_role_and_name(&document, list, "menu", "");
}

#[test]
fn checkable_menu_items_keep_their_names_and_checked_state_in_fallback() {
    let (mut document, host) = document_with_host();
    let menu = append_element(&mut document, host, "menulist");
    let group = append_element(&mut document, menu, "fieldset");
    let legend = append_element(&mut document, group, "legend");
    append_text(&mut document, legend, "Settings");
    for (tag, fallback) in [("menuitemcheckbox", "checkbox"), ("menuitemradio", "radio")] {
        let item = append_element(&mut document, group, tag);
        append_text(&mut document, item, "Show");
        let check = |document: &DomHost, expected: &str, checked: &str| {
            check_role_and_name(document, item, expected, "Show");
            let nodes = tree(document);
            let properties = node_by_id(&nodes, item)["properties"].as_array().unwrap();
            assert!(
                properties
                    .iter()
                    .any(|p| p["name"] == "checked" && p["value"]["value"] == checked)
            );
        };
        assert!(document.set_checked_state(item, true));
        check(&document, tag, "true");
        document.set_attribute(group, "tabindex", "0");
        check(&document, fallback, "true");
        assert!(document.set_checked_state(item, false));
        check(&document, fallback, "false");
        document.remove_attribute(group, "tabindex");
        check(&document, tag, "false");
    }
}

#[test]
fn native_menu_roles_respect_namespace_ownership_and_author_roles() {
    let (mut document, host) = document_with_host();
    let legacy = append_element(&mut document, host, "menu");
    let legacy_item = append_element(&mut document, legacy, "menuitem");
    check_role_and_name(&document, legacy, "list", "");
    check_role_and_name(&document, legacy_item, "generic", "");
    let foreign = document
        .create_element_ns(Some("urn:other"), "menulist")
        .unwrap();
    assert!(document.append_child(host, foreign));
    check_role_and_name(&document, foreign, "generic", "");

    let bar = append_element(&mut document, host, "menubar");
    let item = append_element(&mut document, bar, "menuitem");
    document.set_attribute(item, "role", "link");
    append_text(&mut document, item, "Help");
    check_role_and_name(&document, item, "link", "Help");
    append_element(&mut document, bar, "button");
    check_role_and_name(&document, item, "link", "Help");
}
