use crate::CssDirection;
use dom::{ElementState, HEADING_LEVEL_OFFSET};

use crate::{
    dom::{
        NodeId,
        forms::{
            InputType, form_control_type_supports_intrinsic_validation, input_range_overflow,
            input_range_underflow, parse_input_numeric_value,
        },
        native::{DomHost, Element, Node},
    },
    stylo::query::QueryElement,
};

impl<'a> QueryElement<'a> {
    /// Full snapshots and masked selector reads use the same predicates. Check
    /// the mask before doing any form validation or inherited HTML lookups.
    pub(in crate::stylo) fn computed_state(self, mask: ElementState) -> ElementState {
        use ElementState as S;
        let element = self.element();
        let mut state = S::empty();

        if mask.intersects(S::DEFINED) && self.matches_defined_pseudo() {
            state |= S::DEFINED;
        }
        if mask.intersects(S::UNVISITED)
            && (element.hyperlink_href().is_some()
                || (element.is_html_element("link") && element.has_attribute("href")))
        {
            state |= S::UNVISITED;
        }
        if mask.intersects(S::CHECKED) && self.matches_checked_pseudo() {
            state |= S::CHECKED;
        }
        if mask.intersects(S::INDETERMINATE) && self.matches_indeterminate_pseudo() {
            state |= S::INDETERMINATE;
        }
        if mask.intersects(S::DISABLED | S::ENABLED) {
            if self.matches_disabled_pseudo() {
                state |= S::DISABLED;
            } else if self.is_disableable_element() {
                state |= S::ENABLED;
            }
        }
        if mask.intersects(S::REQUIRED | S::OPTIONAL_) {
            if self.matches_required_pseudo() {
                state |= S::REQUIRED;
            } else if self.matches_optional_pseudo() {
                state |= S::OPTIONAL_;
            }
        }
        if mask.intersects(S::HAS_SLOTTED)
            && element.is_html_element("slot")
            && self.matches_has_slotted()
        {
            state |= S::HAS_SLOTTED;
        }
        if mask.intersects(S::READONLY | S::READWRITE) {
            state |= if self.matches_read_write_pseudo() {
                S::READWRITE
            } else {
                S::READONLY
            };
        }
        if mask.intersects(S::PLACEHOLDER_SHOWN) && self.matches_placeholder_shown_pseudo() {
            state |= S::PLACEHOLDER_SHOWN;
        }
        if mask.intersects(S::AUTOFILL) && element.autofilled() {
            state |= S::AUTOFILL;
        }
        if mask.intersects(S::TOOL_FORM_ACTIVE) && element.web_mcp_form_active() {
            state |= S::TOOL_FORM_ACTIVE;
        }
        if mask.intersects(S::TOOL_SUBMIT_ACTIVE) && element.web_mcp_submit_active() {
            state |= S::TOOL_SUBMIT_ACTIVE;
        }
        if mask.intersects(S::INVALID | S::VALID | S::USER_INVALID | S::USER_VALID)
            && self.matches_validity_pseudo()
        {
            let invalid = self.is_invalid();
            state |= if invalid { S::INVALID } else { S::VALID };
            if mask.intersects(S::USER_INVALID | S::USER_VALID)
                && self.matches_user_validity_pseudo()
            {
                state |= if invalid {
                    S::USER_INVALID
                } else {
                    S::USER_VALID
                };
            }
        }
        if mask.intersects(S::INRANGE | S::OUTOFRANGE) {
            if self.matches_in_range_pseudo() {
                state |= S::INRANGE;
            } else if self.matches_out_of_range_pseudo() {
                state |= S::OUTOFRANGE;
            }
        }
        if mask.intersects(S::DEFAULT) && self.matches_default_pseudo() {
            state |= S::DEFAULT;
        }
        if mask.intersects(S::FOCUS) && self.host.element_matches_focus(self.handle) {
            state |= S::FOCUS;
        }
        if mask.intersects(S::FOCUSRING) && self.host.element_matches_focus_visible(self.handle) {
            state |= S::FOCUSRING;
        }
        if mask.intersects(S::FOCUS_WITHIN) && self.host.element_matches_focus_within(self.handle) {
            state |= S::FOCUS_WITHIN;
        }
        if mask.intersects(S::HOVER) && self.host.element_matches_hover(self.handle) {
            state |= S::HOVER;
        }
        if mask.intersects(S::URLTARGET) && self.matches_target_pseudo() {
            state |= S::URLTARGET;
        }
        if mask.intersects(S::MODAL) && self.matches_modal_pseudo() {
            state |= S::MODAL;
        }
        if mask.intersects(S::POPOVER_OPEN)
            && element.popover_open()
            && self.host.is_connected(self.handle)
        {
            state |= S::POPOVER_OPEN;
        }
        if mask.intersects(S::HEADING_LEVEL_BITS) {
            state |= self.heading_state();
        }
        if mask.intersects(S::PAUSED | S::MUTED | S::SEEKING) && element.is_html_media() {
            if element.media_paused() {
                state |= S::PAUSED;
            }
            if element.media_muted() {
                state |= S::MUTED;
            }
            if element.media_seeking() {
                state |= S::SEEKING;
            }
        }
        if mask.intersects(S::LTR | S::RTL) {
            state |= match self.resolved_direction() {
                CssDirection::Ltr => S::LTR,
                CssDirection::Rtl => S::RTL,
            };
        }
        state & mask
    }

    pub(super) fn matches_has_slotted(self) -> bool {
        !self
            .host
            .assigned_nodes_for_slot_with_options(self.handle, true)
            .is_empty()
    }

    pub(super) fn matches_modal_pseudo(self) -> bool {
        self.element().dialog_modal() && self.host.is_connected(self.handle)
    }

    pub(super) fn heading_state(self) -> ElementState {
        heading_state_for_element(self.host, self.handle)
    }

    pub(in crate::stylo) fn resolved_direction(self) -> CssDirection {
        self.host.html_directionality(self.handle)
    }

    pub(in crate::stylo) fn directionality_hint(self) -> Option<CssDirection> {
        self.host.directionality_hint(self.handle)
    }

    pub(super) fn matches_target_pseudo(self) -> bool {
        self.host.element_matches_target(self.handle)
    }

    pub(super) fn is_barred_from_constraint_validation(self) -> bool {
        !self.matches_validity_pseudo()
    }

    fn has_invalid_form_control(self) -> bool {
        if self.element().is_html_element("form") {
            return self
                .host
                .resolve_live_collection(self.handle, "formControls", None, false)
                .unwrap_or_default()
                .into_iter()
                .any(|handle| self.is_invalid_form_control(handle));
        }
        let mut stack = self.host.child_handles(self.handle).collect::<Vec<_>>();
        while let Some(handle) = stack.pop() {
            stack.extend(self.host.child_handles(handle));
            if self.host.node(handle).is_some_and(Node::is_element)
                && self.is_invalid_form_control(handle)
            {
                return true;
            }
        }
        false
    }

    fn is_invalid_form_control(self, handle: NodeId) -> bool {
        let control = Self { handle, ..self };
        control.is_constraint_validation_candidate() && control.is_locally_invalid()
    }

    pub(super) fn is_invalid(self) -> bool {
        if let Some(invalid) = self
            .validity_states
            .and_then(|states| states.get(&self.handle))
        {
            return *invalid;
        }
        if self.is_locally_invalid() {
            return true;
        }
        matches!(self.element().local_name(), "form" | "fieldset")
            && self.has_invalid_form_control()
    }

    fn is_locally_invalid(self) -> bool {
        if !self.is_constraint_validation_candidate() {
            return false;
        }
        if self.element().is_form_associated_custom_element() {
            return !self.element().internals_form_validity().valid();
        }
        if !self.element().custom_validation_message().is_empty() {
            return true;
        }
        match self.element().local_name() {
            "form" | "fieldset" => false,
            "select" => {
                if !self.element().has_attribute("required") {
                    return false;
                }
                self.select_suffers_required_value_missing()
            }
            "input" | "textarea" => {
                if self.matches_range_underflow_pseudo() || self.matches_range_overflow_pseudo() {
                    return true;
                }
                if self.matches_required_pseudo() {
                    let ty = self.input_type();
                    if ty.is_checkable() {
                        return !self.element().checked();
                    }
                    return self.element().input_value().is_empty();
                }
                self.element().local_name() == "input"
                    && self.input_type() == InputType::Number
                    && !self.element().input_value().is_empty()
                    && parse_input_numeric_value(InputType::Number, &self.element().input_value())
                        .is_none()
            }
            _ => false,
        }
    }

    pub(super) fn input_type(self) -> InputType {
        self.element().input_type()
    }

    pub(super) fn select_suffers_required_value_missing(self) -> bool {
        let selected_options = self.host.select_selected_option_elements(self.handle);
        if selected_options.is_empty() {
            return true;
        }
        selected_options.len() == 1
            && self.host.dom().select_placeholder_label_option(self.handle)
                == Some(selected_options[0])
    }

    pub(super) fn is_disableable_element(self) -> bool {
        self.element().supports_disabled()
    }

    pub(super) fn matches_disabled_pseudo(self) -> bool {
        self.is_disableable_element()
            && (self.host.dom().is_disabled_form_control(self.handle)
                || (matches!(self.element().local_name(), "option" | "optgroup")
                    && self.disabled_associated_select().is_some()))
    }

    pub(super) fn disabled_associated_select(self) -> Option<NodeId> {
        let select = match self.element().local_name() {
            "option" => self.host.option_nearest_ancestor_select(self.handle),
            "optgroup" => self.host.optgroup_nearest_ancestor_select(self.handle),
            _ => None,
        }?;
        self.host
            .node(select)
            .and_then(Node::as_element)
            .is_some_and(|element| element.has_attribute("disabled"))
            .then_some(select)
    }

    pub(super) fn can_match_required_pseudo(self) -> bool {
        match self.element().local_name() {
            "select" | "textarea" => true,
            "input" => self.input_type().supports_required(),
            _ => false,
        }
    }

    pub(super) fn matches_required_pseudo(self) -> bool {
        self.can_match_required_pseudo() && self.element().has_attribute("required")
    }

    pub(super) fn matches_optional_pseudo(self) -> bool {
        // Blink treats every built-in input/button control as optional when it
        // is not required, including input states such as hidden for which the
        // required attribute does not apply. Keep this membership separate
        // from can_match_required_pseudo().
        matches!(
            self.element().local_name(),
            "button" | "input" | "select" | "textarea"
        ) && !self.matches_required_pseudo()
    }

    pub(super) fn matches_read_write_pseudo(self) -> bool {
        if self.element().is_form_associated_custom_element() {
            // The author controls whether a custom element is editable.
            return self.is_editable();
        }
        if self.matches_disabled_pseudo() {
            return false;
        }
        match self.element().local_name() {
            "textarea" => !self.element().has_attribute("readonly"),
            "input" => {
                self.input_type().supports_readonly() && !self.element().has_attribute("readonly")
            }
            _ => self.is_editable(),
        }
    }

    pub(super) fn matches_read_only_pseudo(self) -> bool {
        !self.matches_read_write_pseudo()
    }

    pub(super) fn is_editable(self) -> bool {
        self.host.is_content_editable(self.handle)
    }

    pub(super) fn matches_placeholder_shown_pseudo(self) -> bool {
        if self.element().attribute("placeholder").is_none()
            || !self.element().input_value().is_empty()
        {
            return false;
        }
        match self.element().local_name() {
            "textarea" => true,
            "input" => self.input_type().supports_placeholder(),
            _ => false,
        }
    }

    pub(super) fn matches_checked_pseudo(self) -> bool {
        match self.element().local_name() {
            "option" => self.element().selected(),
            "input" => self.input_type().is_checkable() && self.element().checked(),
            _ => false,
        }
    }

    pub(super) fn matches_indeterminate_pseudo(self) -> bool {
        match self.element().local_name() {
            "progress" => !self.element().has_attribute("value"),
            "input" if self.input_type() == InputType::Checkbox => self.element().indeterminate(),
            "input" if self.input_type() == InputType::Radio => {
                !self.radio_group_has_checked_input()
            }
            _ => false,
        }
    }

    pub(super) fn radio_group_has_checked_input(self) -> bool {
        if self.element().checked() {
            return true;
        }
        self.host
            .radio_group_members(self.handle)
            .into_iter()
            .any(|handle| {
                self.host
                    .node(handle)
                    .and_then(Node::as_element)
                    .is_some_and(|radio| radio.checked())
            })
    }

    pub(super) fn is_constraint_validation_candidate(self) -> bool {
        if self.element().is_form_associated_custom_element() {
            return self
                .host
                .dom()
                .form_associated_custom_element_will_validate(self.handle);
        }
        if self.matches_disabled_pseudo() || self.is_readonly_barred_from_constraint_validation() {
            return false;
        }
        form_control_type_supports_intrinsic_validation(
            self.element().local_name(),
            self.element()
                .is_html_input()
                .then(|| self.element().input_type()),
            self.host.button_is_submit_button(self.handle),
        ) && !self.host.form_control_has_datalist_ancestor(self.handle)
    }

    pub(super) fn is_readonly_barred_from_constraint_validation(self) -> bool {
        if !self.element().has_attribute("readonly") {
            return false;
        }
        matches!(self.element().local_name(), "input" | "textarea")
    }

    pub(super) fn matches_validity_pseudo(self) -> bool {
        self.validity_states
            .is_some_and(|states| states.contains_key(&self.handle))
            || matches!(self.element().local_name(), "form" | "fieldset")
            || self.is_constraint_validation_candidate()
    }

    pub(super) fn matches_user_validity_pseudo(self) -> bool {
        self.element().user_validity() && self.is_constraint_validation_candidate()
    }

    pub(super) fn numeric_input_value(self) -> Option<f64> {
        if self.element().local_name() != "input" || !self.is_constraint_validation_candidate() {
            return None;
        }
        let input_type = self.input_type();
        let value = parse_input_numeric_value(input_type, &self.element().input_value())?;
        if input_type != InputType::Range {
            return Some(value);
        }
        let min = self
            .element()
            .attribute("min")
            .and_then(|value| parse_input_numeric_value(InputType::Range, value))
            .unwrap_or(0.0);
        let max = self
            .element()
            .attribute("max")
            .and_then(|value| parse_input_numeric_value(InputType::Range, value))
            .unwrap_or(100.0);
        Some(if min <= max {
            value.clamp(min, max)
        } else {
            value
        })
    }

    pub(super) fn has_range_limitations(self) -> bool {
        if self.element().local_name() != "input" {
            return false;
        }
        self.input_type().supports_value_as_number()
            && (self.input_type() == InputType::Range
                || self.element().attribute("min").is_some()
                || self.element().attribute("max").is_some())
    }

    pub(super) fn matches_range_underflow_pseudo(self) -> bool {
        self.has_range_limitations()
            && self.numeric_input_value().is_some_and(|value| {
                input_range_underflow(
                    self.input_type(),
                    value,
                    self.element().attribute("min"),
                    self.element().attribute("max"),
                )
            })
    }

    pub(super) fn matches_range_overflow_pseudo(self) -> bool {
        self.has_range_limitations()
            && self.numeric_input_value().is_some_and(|value| {
                input_range_overflow(
                    self.input_type(),
                    value,
                    self.element().attribute("min"),
                    self.element().attribute("max"),
                )
            })
    }

    pub(super) fn matches_in_range_pseudo(self) -> bool {
        self.has_range_limitations()
            && self.numeric_input_value().is_some()
            && !self.matches_range_underflow_pseudo()
            && !self.matches_range_overflow_pseudo()
    }

    pub(super) fn matches_out_of_range_pseudo(self) -> bool {
        self.matches_range_underflow_pseudo() || self.matches_range_overflow_pseudo()
    }

    pub(super) fn matches_default_pseudo(self) -> bool {
        match self.element().local_name() {
            "option" => self.element().selected(),
            "input" if self.input_type().is_checkable() => self.element().has_attribute("checked"),
            "input" if self.input_type().is_submit_button() => {
                self.is_first_default_submit_button()
            }
            "button" => {
                let ty = self
                    .element()
                    .attribute("type")
                    .unwrap_or("submit")
                    .trim()
                    .to_ascii_lowercase();
                !matches!(ty.as_str(), "button" | "reset") && self.is_first_default_submit_button()
            }
            _ => false,
        }
    }

    pub(super) fn is_first_default_submit_button(self) -> bool {
        let Some(form) = self.nearest_ancestor_form() else {
            return false;
        };
        self.first_default_submit_button_in_subtree(form) == Some(self.handle)
    }

    pub(super) fn nearest_ancestor_form(self) -> Option<NodeId> {
        let mut current = self.node().parent_node();
        while let Some(parent) = current {
            if self
                .host
                .node(parent)
                .and_then(Node::as_element)
                .is_some_and(|element| element.local_name() == "form")
            {
                return Some(parent);
            }
            current = self.host.node(parent).and_then(Node::parent_node);
        }
        None
    }

    pub(super) fn first_default_submit_button_in_subtree(self, root: NodeId) -> Option<NodeId> {
        let mut stack = self.host.child_handles_reversed(root).collect::<Vec<_>>();
        while let Some(child) = stack.pop() {
            if self
                .host
                .node(child)
                .and_then(Node::as_element)
                .is_some_and(default_submit_button_element)
            {
                return Some(child);
            }
            stack.extend(self.host.child_handles_reversed(child));
        }
        None
    }
}

pub(crate) fn heading_state_for_element(host: &DomHost, handle: NodeId) -> ElementState {
    let Some(base_level) = host
        .node(handle)
        .and_then(Node::as_element)
        .and_then(heading_base_level)
    else {
        return ElementState::empty();
    };

    // Heading offsets follow DOM ancestors and cross shadow roots at the host.
    // An assigned node does not inherit offsets from its slot.
    let mut level = base_level;
    let mut current = Some(handle);
    while let Some(node) = current.and_then(|id| host.node(id)) {
        if let Some(element) = node.as_element()
            && element.namespace() == "http://www.w3.org/1999/xhtml"
        {
            level = (level + element.heading_offset()).min(9);
            if level == 9 || element.heading_reset() {
                break;
            }
        }
        current = node
            .parent_node()
            .map(|parent| host.shadow_root_host(parent).unwrap_or(parent));
    }

    ElementState::from_bits_retain(u64::from(level) << HEADING_LEVEL_OFFSET)
}

pub(crate) fn heading_descendants(
    host: &DomHost,
    root: NodeId,
) -> impl Iterator<Item = NodeId> + '_ {
    host.shadow_including_subtree(root).skip(1).filter(|&id| {
        host.node(id)
            .and_then(Node::as_element)
            .and_then(heading_base_level)
            .is_some()
    })
}

fn heading_base_level(element: &Element) -> Option<u32> {
    ["h1", "h2", "h3", "h4", "h5", "h6"]
        .iter()
        .position(|name| element.is_html_element(name))
        .map(|index| index as u32 + 1)
}

fn default_submit_button_element(element: &Element) -> bool {
    match element.local_name() {
        "button" => {
            let ty = element
                .attribute("type")
                .unwrap_or("submit")
                .trim()
                .to_ascii_lowercase();
            !matches!(ty.as_str(), "button" | "reset")
        }
        "input" => element.input_type().is_submit_button(),
        _ => false,
    }
}
