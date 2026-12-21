use super::*;

#[test]
fn empty_alt_is_presentational_unless_the_image_is_named_or_focusable() {
    let (mut document, host) = document_with_host();
    let image = append_element(&mut document, host, "img");
    document.set_attribute(image, "src", "portrait.png");
    let label = append_element(&mut document, host, "span");
    document.set_attribute(label, "id", "label");
    append_text(&mut document, label, "Portrait");
    check_role_and_name(&document, image, "image", "");
    document.set_attribute(image, "title", "Tooltip");
    check_role_and_name(&document, image, "image", "Tooltip");
    for alt in ["", " \t\n"] {
        document.set_attribute(image, "alt", alt);
        check_role_and_name(&document, image, "none", "");
        document.set_attribute(image, "aria-label", "  ");
        check_role_and_name(&document, image, "none", "");
        document.set_attribute(image, "aria-label", " Avatar ");
        check_role_and_name(&document, image, "image", "Avatar");
        document.set_attribute(image, "aria-labelledby", "label");
        check_role_and_name(&document, image, "image", "Portrait");
        document.remove_attribute(image, "aria-label");
        document.set_attribute(image, "aria-labelledby", "missing");
        check_role_and_name(&document, image, "none", "");
        document.remove_attribute(image, "aria-labelledby");
    }
    document.set_attribute(image, "tabindex", "0");
    check_role_and_name(&document, image, "image", "");
    document.remove_attribute(image, "tabindex");
    document.set_attribute(image, "role", "button");
    check_role_and_name(&document, image, "button", "");
    document.set_attribute(image, "role", "img");
    check_role_and_name(&document, image, "image", "");
    document.remove_attribute(image, "role");
    document.set_attribute(image, "alt", " Logo ");
    check_role_and_name(&document, image, "image", "Logo");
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
    document.set_attribute(image, "src", "chart.png");
    check_role_and_name(&document, image, "image", "Figure 1");
    document.set_attribute(caption, "aria-label", "Chart");
    check_role_and_name(&document, image, "image", "Chart");
    document.set_attribute(image, "title", "");
    check_role_and_name(&document, image, "image", "");
    document.set_attribute(image, "title", "Tooltip");
    check_role_and_name(&document, image, "image", "Tooltip");
    document.set_attribute(image, "alt", "Photo");
    check_role_and_name(&document, image, "image", "Photo");
    document.remove_attribute(image, "title");
    document.set_attribute(image, "alt", "");
    check_role_and_name(&document, image, "none", "");
    document.remove_attribute(image, "alt");
    let other = append_element(&mut document, figure, "img");
    check_role_and_name(&document, image, "image", "");
    assert!(document.append_child(host, other));
    check_role_and_name(&document, image, "image", "Chart");
    append_text(&mut document, figure, "Other content");
    check_role_and_name(&document, image, "image", "");
}

#[test]
fn an_unsourced_image_needs_a_name_or_focus_support() {
    let (mut document, host) = document_with_host();
    let image = append_element(&mut document, host, "img");
    check_role_and_name(&document, image, "none", "");
    document.set_attribute(image, "src", "");
    document.set_attribute(image, "srcset", " ");
    document.set_attribute(image, "title", "");
    check_role_and_name(&document, image, "none", "");
    for (attr, value) in [("src", "a.png"), ("srcset", "b.png 2x")] {
        document.set_attribute(image, attr, value);
        check_role_and_name(&document, image, "image", "");
        document.remove_attribute(image, attr);
        check_role_and_name(&document, image, "none", "");
    }
    for attr in ["aria-label", "title", "alt"] {
        document.set_attribute(image, attr, "Logo");
        check_role_and_name(&document, image, "image", "Logo");
        document.remove_attribute(image, attr);
    }
    document.set_attribute(image, "tabindex", "-1");
    check_role_and_name(&document, image, "image", "");
    document.remove_attribute(image, "tabindex");
    document.set_attribute(image, "role", "button");
    check_role_and_name(&document, image, "button", "");
}

#[test]
fn an_image_uses_only_preceding_sources_in_an_html_picture() {
    let (mut document, host) = document_with_host();
    let picture = append_element(&mut document, host, "picture");
    let source = append_element(&mut document, picture, "source");
    let image = append_element(&mut document, picture, "img");
    check_role_and_name(&document, image, "none", "");
    document.set_attribute(source, "srcset", "chart.png 2x");
    check_role_and_name(&document, image, "image", "");
    assert!(document.append_child(picture, source));
    check_role_and_name(&document, image, "none", "");
    assert!(document.append_child(host, source));
    assert!(document.append_child(host, image));
    check_role_and_name(&document, image, "none", "");
}
