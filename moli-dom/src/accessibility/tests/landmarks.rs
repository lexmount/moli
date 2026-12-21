use super::*;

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
        check_role_and_name(&document, nav, "navigation", "");
        document.set_attribute(nav, "aria-labelledby", "missing title");
        check_role_and_name(&document, nav, role, "Inbox");
        document.remove_attribute(nav, "aria-labelledby");
    }
    document.set_attribute(nav, "role", "unknown ReGiOn form missing group");
    document.set_attribute(nav, "aria-label", "  ");
    check_role_and_name(&document, nav, "group", "");
    document.set_attribute(nav, "title", " News ");
    check_role_and_name(&document, nav, "region", "News");
    document.remove_attribute(nav, "title");
    document.set_attribute(nav, "role", "region nonsense");
    check_role_and_name(&document, nav, "navigation", "");
}

#[test]
fn fallback_names_from_contents_do_not_reinstate_a_landmark() {
    let (mut document, host) = document_with_host();
    let button = append_element(&mut document, host, "button");
    append_text(&mut document, button, "Open");
    document.set_attribute(button, "role", "form");
    check_role_and_name(&document, button, "button", "Open");
    let legend = append_element(&mut document, host, "legend");
    append_text(&mut document, legend, "Heading");
    document.set_attribute(legend, "role", "region button");
    check_role_and_name(&document, legend, "button", "Heading");
    let custom = append_element(&mut document, host, "x-action");
    append_text(&mut document, custom, "Send");
    document
        .node_mut(custom)
        .unwrap()
        .data_mut()
        .as_element_mut()
        .unwrap()
        .set_internals_content_attribute("role", Some("region button".into()));
    check_role_and_name(&document, custom, "button", "Send");
    document.set_attribute(custom, "aria-label", "Outbox");
    check_role_and_name(&document, custom, "region", "Outbox");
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
    check_role_and_name(&document, custom, "region", "Labeled");
}

#[test]
fn section_landmarks_follow_live_ancestry_and_names() {
    let (mut document, host) = document_with_host();
    let main = append_element(&mut document, host, "main");
    let wrapper = append_element(&mut document, host, "div");
    let aside = append_element(&mut document, wrapper, "aside");
    let header = append_element(&mut document, wrapper, "header");
    let footer = append_element(&mut document, wrapper, "footer");
    check_role_and_name(&document, aside, "complementary", "");
    check_role_and_name(&document, header, "banner", "");
    check_role_and_name(&document, footer, "contentinfo", "");
    assert!(document.append_child(main, wrapper));
    check_role_and_name(&document, aside, "complementary", "");
    check_role_and_name(&document, header, "sectionheader", "");
    check_role_and_name(&document, footer, "sectionfooter", "");
    for tag in ["article", "aside", "nav", "section"] {
        let section = append_element(&mut document, main, tag);
        assert!(document.append_child(section, wrapper));
        check_role_and_name(&document, aside, "generic", "");
        document.set_attribute(aside, "aria-label", "Tools");
        check_role_and_name(&document, aside, "complementary", "Tools");
        document.remove_attribute(aside, "aria-label");
        document.set_attribute(aside, "role", "complementary");
        check_role_and_name(&document, aside, "complementary", "");
        document.remove_attribute(aside, "role");
    }
    document.set_attribute(header, "role", "banner");
    check_role_and_name(&document, header, "banner", "");
    assert!(document.append_child(host, wrapper));
    check_role_and_name(&document, aside, "complementary", "");
    check_role_and_name(&document, footer, "contentinfo", "");
}
