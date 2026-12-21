use super::*;

#[test]
fn image_button_uses_alt_then_title_before_the_submit_default() {
    let (mut document, host) = document_with_host();
    let button = append_element(&mut document, host, "input");
    document.set_attribute(button, "type", "image");
    check_role_and_name(&document, button, "button", "Submit");
    document.set_attribute(button, "title", "  Save  draft ");
    check_role_and_name(&document, button, "button", "Save draft");
    document.set_attribute(button, "value", "internal");
    check_role_and_name(&document, button, "button", "Save draft");
    document.set_attribute(button, "alt", "");
    check_role_and_name(&document, button, "button", "");
    document.set_attribute(button, "alt", "Disk");
    check_role_and_name(&document, button, "button", "Disk");
    document.set_attribute(button, "aria-label", "Upload");
    check_role_and_name(&document, button, "button", "Upload");
    document.remove_attribute(button, "aria-label");
    document.remove_attribute(button, "alt");
    document.set_attribute(button, "title", " ");
    check_role_and_name(&document, button, "button", "Submit");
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
        check_role_and_name(&document, button, "button", default);
        document.set_attribute(button, "value", "  Next  ");
        check_role_and_name(&document, button, "button", "Next");
        document.set_attribute(button, "value", "");
        check_role_and_name(&document, button, "button", "Continue");
        document.remove_attribute(button, "value");
    }
}

#[test]
fn aria_placeholder_is_the_last_name_source_for_text_controls_only() {
    let (mut document, host) = document_with_host();
    for tag in ["input", "textarea"] {
        let control = append_element(&mut document, host, tag);
        document.set_attribute(control, "aria-placeholder", "  Last   resort  ");
        check_role_and_name(&document, control, "textbox", "Last resort");
        document.set_attribute(control, "placeholder", "  ");
        check_role_and_name(&document, control, "textbox", "Last resort");
        document.set_attribute(control, "placeholder", "Example");
        check_role_and_name(&document, control, "textbox", "Example");
        document.set_attribute(control, "title", "Hint");
        check_role_and_name(&document, control, "textbox", "Hint");
        document.set_attribute(control, "aria-label", "Name");
        check_role_and_name(&document, control, "textbox", "Name");
    }
    let checkbox = append_element(&mut document, host, "input");
    document.set_attribute(checkbox, "type", "checkbox");
    document.set_attribute(checkbox, "aria-placeholder", "Unused");
    check_role_and_name(&document, checkbox, "checkbox", "");
}
