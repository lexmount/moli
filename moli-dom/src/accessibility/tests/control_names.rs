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
    check_role_and_name(&document, checkbox, "checkbox", "Send to Alex Hello");
    document.set_input_value(field, "Blair");
    document.set_input_value(message, "Good morning");
    check_role_and_name(
        &document,
        checkbox,
        "checkbox",
        "Send to Blair Good morning",
    );
    check_role_and_name(&document, field, "textbox", "Recipient");
    check_role_and_name(&document, message, "textbox", "Message");
    document.set_input_value(field, "");
    check_role_and_name(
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
    check_role_and_name(&document, button, "button", "Birds");
    check_role_and_name(&document, field, "searchbox", "Search terms");
    document.set_attribute(field, "type", "password");
    document.set_input_value(field, "a😀");
    check_role_and_name(&document, button, "button", "•••");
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
    check_role_and_name(&document, button, "button", "Volume 2");
    document.set_attribute(level, "aria-valuenow", "3");
    check_role_and_name(&document, button, "button", "Volume 3");
    document.set_attribute(level, "aria-valuetext", "Low");
    check_role_and_name(&document, button, "button", "Volume Low");
    check_role_and_name(&document, level, "slider", "Level");
    let step = append_element(&mut document, button, "span");
    document.set_attribute(step, "role", "spinbutton");
    document.set_attribute(step, "aria-label", "Step");
    document.set_attribute(step, "aria-valuenow", "4");
    append_text(&mut document, step, "4.00");
    check_role_and_name(&document, button, "button", "Volume Low 4");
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
    check_role_and_name(&document, host, "button", "Route Berlin");
    check_role_and_name(&document, select, "listbox", "Start");
    document.set_attribute(second, "aria-label", "Berlin Central");
    check_role_and_name(&document, host, "button", "Route Berlin Central");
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
    check_role_and_name(&document, host, "button", "Route Berlin Paris");
    check_role_and_name(&document, list, "listbox", "Stop");
    document.set_attribute(stop, "aria-selected", "false");
    check_role_and_name(&document, host, "button", "Route Berlin Stop");
    document.remove_attribute(list, "aria-label");
    check_role_and_name(&document, host, "button", "Route Berlin");
    document.set_attribute(other, "aria-selected", "true");
    check_role_and_name(&document, host, "button", "Route Berlin Rome");
    document.set_attribute(list, "role", "combobox");
    check_role_and_name(&document, host, "button", "Route Berlin Rome");
}
