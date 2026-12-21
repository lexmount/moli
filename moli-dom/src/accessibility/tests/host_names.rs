use super::*;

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
        check_role_and_name(&document, owner, role, "Tooltip");
        let first = append_element(&mut document, owner, child);
        let text = append_element(&mut document, first, "strong");
        append_text(&mut document, text, " First   label ");
        let second = append_element(&mut document, owner, child);
        append_text(&mut document, second, "Second label");
        check_role_and_name(&document, owner, role, "First label");
        document.set_attribute(first, "aria-label", "Alternative");
        check_role_and_name(&document, owner, role, "Alternative");
        document.set_attribute(owner, "aria-label", "Explicit");
        check_role_and_name(&document, owner, role, "Explicit");
        document.remove_attribute(owner, "aria-label");
        document.set_attribute(first, "aria-hidden", "true");
        check_role_and_name(&document, owner, role, "Second label");
        document.set_attribute(second, "aria-hidden", "true");
        check_role_and_name(&document, owner, role, "Tooltip");
        document.remove_attribute(first, "aria-hidden");
        check_role_and_name(&document, owner, role, "Alternative");
    }
}

#[test]
fn optgroup_uses_an_initial_legend_before_its_label_attribute() {
    let (mut document, host) = document_with_host();
    let select = append_element(&mut document, host, "select");
    let group = append_element(&mut document, select, "optgroup");
    document.set_attribute(group, "title", "Tooltip");
    document.set_attribute(group, "label", "Attribute");
    check_role_and_name(&document, group, "group", "Attribute");
    append_text(&mut document, group, " \n");
    let legend = append_element(&mut document, group, "legend");
    append_text(&mut document, legend, " From ");
    let img = append_element(&mut document, legend, "img");
    document.set_attribute(img, "alt", " Image ");
    let script = append_element(&mut document, legend, "script");
    append_text(&mut document, script, "Ignored");
    let option = append_element(&mut document, group, "option");
    append_text(&mut document, option, "Choice");
    check_role_and_name(&document, group, "group", "From Image");
    document.set_attribute(group, "aria-label", "Override");
    check_role_and_name(&document, group, "group", "Override");
    document.remove_attribute(group, "aria-label");
    assert!(document.append_child(group, legend));
    check_role_and_name(&document, group, "group", "Attribute");
    document.remove_attribute(group, "label");
    check_role_and_name(&document, group, "group", "Tooltip");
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
    check_role_and_name(&document, group, "group", "Fallback");
    assert!(document.remove_child(group, foreign));
    check_role_and_name(&document, group, "group", "Group name");
}
