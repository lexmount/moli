use super::*;

fn role(document: &DomHost, id: NodeId) -> &'static str {
    let mut styles = FixtureStyles::visible(document);
    let mut input = AccessibilityInput::new(&mut styles, AccessibilityFrameState::Active);
    computed_accessible_role(document, &mut input, id).expect("element role")
}

#[test]
fn computed_roles_and_ax_tree_follow_the_same_live_focusgroup() {
    let (mut document, owner) = document_with_host();
    let wrapper = append_element(&mut document, owner, "span");
    let item = append_element(&mut document, wrapper, "div");
    document.set_attribute(item, "tabindex", "-1");
    append_text(&mut document, item, "Inbox");
    let button = append_element(&mut document, owner, "button");
    document.set_attribute(button, "aria-haspopup", "menu");
    append_text(&mut document, button, "More");
    for (tokens, group, child, control) in [
        ("toolbar", "toolbar", "generic", "button"),
        ("wrap TABLIST menu", "tablist", "tab", "tab"),
        ("radiogroup", "radiogroup", "radio", "radio"),
        ("listbox", "listbox", "option", "option"),
        ("unknown menu nowrap", "menu", "menuitem", "menuitem"),
        ("menubar", "menubar", "menuitem", "menuitem"),
        ("feed", "feed", "article", "button"),
        ("toolbar none menu", "generic", "generic", "button"),
        ("inline wrap", "generic", "generic", "button"),
    ] {
        document.set_attribute(owner, "focusgroup", tokens);
        let nodes = tree(&document);
        for (id, expected) in [
            (owner, group),
            (wrapper, "generic"),
            (item, child),
            (button, control),
        ] {
            assert_eq!(role(&document, id), expected, "{tokens}: {id:?}");
            assert_eq!(
                node_by_id(&nodes, id)["role"]["value"],
                expected,
                "{tokens}: {id:?}"
            );
        }
        assert_eq!(node_by_id(&nodes, button)["name"]["value"], "More");
        if child == "tab" {
            assert_eq!(node_by_id(&nodes, item)["name"]["value"], "Inbox");
        }
    }
}

#[test]
fn inference_respects_native_roles_explicit_roles_and_element_internals() {
    let (mut document, root) = document_with_host();
    let owner = append_element(&mut document, root, "x-group");
    document.set_attribute(owner, "focusgroup", "tablist");
    let link = append_element(&mut document, owner, "a");
    document.set_attribute(link, "href", "#");
    let input = append_element(&mut document, owner, "input");
    let submit = append_element(&mut document, owner, "input");
    document.set_attribute(submit, "type", "submit");
    let button = append_element(&mut document, owner, "button");
    let custom = append_element(&mut document, owner, "x-action");
    document.set_attribute(custom, "tabindex", "0");
    document
        .node_mut(custom)
        .unwrap()
        .data_mut()
        .as_element_mut()
        .unwrap()
        .set_internals_content_attribute("role", Some("checkbox".into()));
    assert_eq!(role(&document, link), "link");
    assert_eq!(role(&document, input), "textbox");
    assert_eq!(role(&document, submit), "button");
    assert_eq!(role(&document, custom), "checkbox");
    document.set_attribute(custom, "role", "switch");
    assert_eq!(role(&document, custom), "switch");
    document.set_attribute(button, "role", "button");
    assert_eq!(role(&document, button), "button");
    document.remove_attribute(button, "role");
    assert_eq!(role(&document, button), "tab");
    document.set_attribute(owner, "role", "tablist");
    assert_eq!(role(&document, button), "button");
    document.set_attribute(owner, "role", "list");
    assert_eq!(role(&document, owner), "list");
    assert_eq!(role(&document, button), "button");
    document.remove_attribute(owner, "role");
    document
        .node_mut(owner)
        .unwrap()
        .data_mut()
        .as_element_mut()
        .unwrap()
        .set_internals_content_attribute("role", Some("toolbar".into()));
    assert_eq!(role(&document, owner), "toolbar");
    assert_eq!(role(&document, button), "button");

    let list = append_element(&mut document, root, "ul");
    document.set_attribute(list, "focusgroup", "menubar");
    let inner = append_element(&mut document, list, "button");
    assert_eq!(role(&document, list), "list");
    assert_eq!(role(&document, inner), "button");
}

#[test]
fn ownership_follows_slots_opt_out_and_top_layer_changes() {
    let (mut document, owner) = document_with_host();
    document.set_attribute(owner, "focusgroup", "menu");
    let item = append_element(&mut document, owner, "button");
    let shadow = document.attach_shadow_root(owner, "open").unwrap();
    let panel = append_element(&mut document, shadow, "div");
    document.set_attribute(panel, "popover", "auto");
    let slot = append_element(&mut document, panel, "slot");
    assert_eq!(role(&document, item), "menuitem");
    document.set_attribute(slot, "focusgroup", "none");
    assert_eq!(role(&document, item), "button");
    document.remove_attribute(slot, "focusgroup");
    document.set_popover_open(panel, true);
    assert_eq!(role(&document, item), "button");
    document.set_attribute(panel, "focusgroup", "radiogroup");
    assert_eq!(role(&document, item), "radio");
    document.set_popover_open(panel, false);
    assert_eq!(role(&document, item), "radio");
    document.remove_attribute(panel, "focusgroup");
    assert_eq!(role(&document, item), "menuitem");
    document.set_attribute(item, "disabled", "");
    assert_eq!(role(&document, item), "button");
    document.remove_attribute(item, "disabled");
    document.set_attribute(item, "focusgroup", "none");
    assert_eq!(role(&document, item), "button");
    document.remove_attribute(item, "focusgroup");
    document.set_attribute(panel, "inert", "");
    assert_eq!(role(&document, item), "button");
    document.remove_attribute(panel, "inert");
    assert_eq!(role(&document, item), "menuitem");
}
