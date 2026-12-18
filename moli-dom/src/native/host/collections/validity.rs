use super::*;
use crate::forms::{
    FormControlValidity, InputType, form_control_type_supports_intrinsic_validation,
    input_range_overflow, input_range_underflow, input_step, input_step_base,
    input_type_value_mismatch, normalize_textarea_dom_string_value, number_aligns_to_step,
    number_step_mismatch, parse_input_numeric_value, text_control_suffers_too_long,
    text_control_suffers_too_short,
};
use crate::native::DomStringValue;

impl DomHost {
    pub fn text_control_value_dom_string(&self, handle: DomHandle) -> DomStringValue {
        self.text_control_value(handle, Element::input_value_dom_string)
    }

    pub fn text_control_editing_text(&self, handle: DomHandle) -> String {
        self.text_control_editing_value(handle)
            .as_str_lossy()
            .to_owned()
    }

    pub fn text_control_editing_value(&self, handle: DomHandle) -> DomStringValue {
        self.text_control_value(handle, Element::input_editor_value_dom_string)
    }

    fn text_control_value(
        &self,
        handle: DomHandle,
        input_value: fn(&Element) -> DomStringValue,
    ) -> DomStringValue {
        let Some(node) = self.node(handle) else {
            return DomStringValue::default();
        };
        let Some(element) = node.as_element() else {
            return DomStringValue::default();
        };
        if element.is_html_input() {
            return input_value(element);
        }
        if element.is_html_textarea() {
            let value = if element.input_value_dirty() {
                element.input_value_dom_string()
            } else {
                node.direct_text_content_dom_string(self.dom())
            };
            return normalize_textarea_dom_string_value(&value);
        }
        DomStringValue::default()
    }

    pub fn form_control_has_datalist_ancestor(&self, handle: DomHandle) -> bool {
        let mut current = self.parent_node(handle);
        while let Some(parent) = current {
            if self.is_html_element_named(parent, "datalist") {
                return true;
            }
            current = self.parent_node(parent);
        }
        false
    }

    pub fn builtin_form_control_will_validate(&self, handle: DomHandle) -> bool {
        let Some(element) = self.node(handle).and_then(Node::as_element) else {
            return false;
        };
        !self.dom().is_disabled_form_control(handle)
            && !self.form_control_has_datalist_ancestor(handle)
            && !element.is_readonly_barred_from_constraint_validation()
            && form_control_type_supports_intrinsic_validation(
                element.local_name(),
                element.is_html_input().then(|| element.input_type()),
                self.button_is_submit_button(handle),
            )
    }

    /// Computes native constraint flags. The renderer supplies the V8 pattern result.
    pub fn builtin_form_control_validity(&self, handle: DomHandle) -> FormControlValidity {
        let Some(element) = self.node(handle).and_then(Node::as_element) else {
            return FormControlValidity::default();
        };
        let mut validity = FormControlValidity {
            custom_error: !element.custom_validation_message().is_empty(),
            ..Default::default()
        };
        let input_type = element.is_html_input().then(|| element.input_type());
        if !form_control_type_supports_intrinsic_validation(element.local_name(), input_type, false)
        {
            return validity;
        }

        let value = self.text_control_value_dom_string(handle);
        let value = value.as_str_lossy();
        validity.value_missing = self.builtin_form_control_value_missing(handle, element, value);
        if element.input_value_user_edited()
            && (element.is_html_textarea()
                || input_type.is_some_and(InputType::supports_text_length_validation))
            && self.builtin_form_control_will_validate(handle)
        {
            validity.too_long =
                text_control_suffers_too_long(value, element.attribute("maxlength"));
            validity.too_short =
                text_control_suffers_too_short(value, element.attribute("minlength"));
        }
        if let Some(input_type) = input_type {
            validity.type_mismatch = !value.is_empty()
                && input_type_value_mismatch(input_type, value, element.has_attribute("multiple"));
            validity.bad_input = input_type == InputType::Number && element.input_bad_input();
            if let Some(number) = parse_input_numeric_value(input_type, value) {
                let min = element.attribute("min");
                let max = element.attribute("max");
                let step = element.attribute("step");
                let default_value = element.attribute("value");
                validity.range_underflow = input_range_underflow(input_type, number, min, max);
                validity.range_overflow = input_range_overflow(input_type, number, min, max);
                let exact_step_mismatch = if input_type == InputType::Number {
                    number_step_mismatch(value, step, min, default_value)
                } else {
                    None
                };
                validity.step_mismatch = exact_step_mismatch.unwrap_or_else(|| {
                    input_step(input_type, step).is_some_and(|step| {
                        let base = input_step_base(input_type, min, default_value);
                        !number_aligns_to_step(number, base, step)
                    })
                });
            }
        }
        validity
    }

    fn builtin_form_control_value_missing(
        &self,
        handle: DomHandle,
        element: &Element,
        value: &str,
    ) -> bool {
        if element.is_html_input() && element.input_type() == InputType::Radio {
            let members = self.radio_group_members(handle);
            return members.iter().any(|&member| {
                self.node(member)
                    .and_then(Node::as_element)
                    .is_some_and(|radio| radio.has_attribute("required"))
            }) && !members.into_iter().any(|member| {
                self.node(member)
                    .and_then(Node::as_element)
                    .is_some_and(Element::checked)
            });
        }
        if !element.has_attribute("required")
            || (element.is_html_input() && !element.input_type().supports_required())
        {
            return false;
        }
        let immutable =
            element.has_attribute("readonly") || self.dom().is_disabled_form_control(handle);
        if immutable
            && (element.is_html_textarea()
                || (element.is_html_input() && element.input_type().supports_readonly()))
        {
            return false;
        }
        if element.is_html_select() {
            return match self.select_selected_option_elements(handle).as_slice() {
                [] => true,
                [option] => self.dom().select_placeholder_label_option(handle) == Some(*option),
                _ => false,
            };
        }
        if element.is_html_input() && element.input_type() == InputType::Checkbox {
            return !element.checked();
        }
        (element.is_html_input() || element.is_html_textarea()) && value.is_empty()
    }
}
