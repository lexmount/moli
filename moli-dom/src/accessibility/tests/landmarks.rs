use super::*;

fn check(document: &DomHost, id: NodeId, expected: &str, name: &str) {
    let mut styles = FixtureStyles::visible(document);
    let mut input = AccessibilityInput::new(&mut styles, AccessibilityFrameState::Active);
    assert_eq!(
        computed_accessible_role(document, &mut input, id),
        Some(expected)
    );
    assert_eq!(
        computed_accessible_name(document, &mut input, id).as_deref(),
        Some(name)
    );
    let nodes = tree(document);
    let node = node_by_id(&nodes, id);
    assert_eq!(node["role"]["value"], expected);
    assert_eq!(node["name"]["value"].as_str().unwrap_or_default(), name);
}

#[test]
fn unnamed_landmarks_use_fallback_tokens_or_native_semantics() {
    let (mut document, host) = document_with_host();
    let nav = append_element(&mut document, host, "nav");
    append_text(&mut document, nav, "Contents");
    let title = append_element(&mut document, host, "span");
    document.set_attribute(title, "id", "title");
    append_text(&mut document, title, " Inbox ");
    for role in ["form", "region"] {
        document.set_attribute(nav, "role", role);
        check(&document, nav, "navigation", "");
        document.set_attribute(nav, "aria-labelledby", "missing title");
        check(&document, nav, role, "Inbox");
        document.remove_attribute(nav, "aria-labelledby");
    }
    document.set_attribute(nav, "role", "unknown ReGiOn form missing group");
    document.set_attribute(nav, "aria-label", "  ");
    check(&document, nav, "group", "");
    document.set_attribute(nav, "title", " News ");
    check(&document, nav, "region", "News");
    document.remove_attribute(nav, "title");
    document.set_attribute(nav, "role", "region nonsense");
    check(&document, nav, "navigation", "");
}

#[test]
fn fallback_names_from_contents_do_not_reinstate_a_landmark() {
    let (mut document, host) = document_with_host();
    let button = append_element(&mut document, host, "button");
    append_text(&mut document, button, "Open");
    document.set_attribute(button, "role", "form");
    check(&document, button, "button", "Open");
    let legend = append_element(&mut document, host, "legend");
    append_text(&mut document, legend, "Heading");
    document.set_attribute(legend, "role", "region button");
    check(&document, legend, "button", "Heading");
    let custom = append_element(&mut document, host, "x-action");
    append_text(&mut document, custom, "Send");
    document
        .node_mut(custom)
        .unwrap()
        .data_mut()
        .as_element_mut()
        .unwrap()
        .set_internals_content_attribute("role", Some("region button".into()));
    check(&document, custom, "button", "Send");
    document.set_attribute(custom, "aria-label", "Outbox");
    check(&document, custom, "region", "Outbox");
    document.remove_attribute(custom, "aria-label");
    document.set_attribute(custom, "role", "region presentation");
    let child = append_element(&mut document, custom, "button");
    append_text(&mut document, child, "Inner");
    let nodes = tree(&document);
    let node = node_by_id(&nodes, custom);
    assert_eq!(node["ignored"], true);
    assert_eq!(node["role"]["value"], "none");
    let children = request(
        &document,
        &mut FixtureStyles::visible(&document),
        host,
        AccessibilityRequest::Children,
    )
    .unwrap();
    assert_eq!(node_by_id(&children, child)["name"]["value"], "Inner");
    document.set_attribute(custom, "title", "Labeled");
    check(&document, custom, "region", "Labeled");
}

#[test]
fn section_landmarks_follow_live_ancestry_and_names() {
    let (mut document, host) = document_with_host();
    let main = append_element(&mut document, host, "main");
    let wrapper = append_element(&mut document, host, "div");
    let aside = append_element(&mut document, wrapper, "aside");
    let header = append_element(&mut document, wrapper, "header");
    let footer = append_element(&mut document, wrapper, "footer");
    check(&document, aside, "complementary", "");
    check(&document, header, "banner", "");
    check(&document, footer, "contentinfo", "");
    assert!(document.append_child(main, wrapper));
    check(&document, aside, "complementary", "");
    check(&document, header, "sectionheader", "");
    check(&document, footer, "sectionfooter", "");
    for tag in ["article", "aside", "nav", "section"] {
        let section = append_element(&mut document, main, tag);
        assert!(document.append_child(section, wrapper));
        check(&document, aside, "generic", "");
        document.set_attribute(aside, "aria-label", "Tools");
        check(&document, aside, "complementary", "Tools");
        document.remove_attribute(aside, "aria-label");
        document.set_attribute(aside, "role", "complementary");
        check(&document, aside, "complementary", "");
        document.remove_attribute(aside, "role");
    }
    document.set_attribute(header, "role", "banner");
    check(&document, header, "banner", "");
    assert!(document.append_child(host, wrapper));
    check(&document, aside, "complementary", "");
    check(&document, footer, "contentinfo", "");
}
