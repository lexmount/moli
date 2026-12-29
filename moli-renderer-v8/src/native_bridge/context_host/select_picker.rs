use super::PageScriptHost;
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, DomMutationEffects, Element, select_display_size};
use crate::native_bridge::element::ComputedStyleRead;
use dom::ElementState;
use style::values::computed::Appearance;

fn is_listbox(select: &Element) -> bool {
    // A zero size uses the default display size, just like an omitted size.
    match select_display_size(select) {
        0 => select.has_attribute("multiple"),
        1 => false,
        _ => true,
    }
}

fn can_open_picker(host: &DomHost, select: DomHandle) -> bool {
    let Some(element) = host
        .dom()
        .element(select)
        .filter(|element| element.is_html_select())
    else {
        return false;
    };
    !is_listbox(element)
        && host.is_connected_to_document(select)
        && !host.dom().is_disabled_form_control(select)
}

impl PageScriptHost {
    pub(crate) fn is_base_select_listbox(&self, select: DomHandle) -> bool {
        self.dom_host()
            .dom()
            .element(select)
            .is_some_and(|element| element.is_html_select() && is_listbox(element))
            && ComputedStyleRead::new(self, select)
                .computed_values()
                .is_some_and(|style| style.get_box().clone_appearance() == Appearance::BaseSelect)
    }

    pub(crate) fn base_select_listbox_for_option(&self, option: DomHandle) -> Option<DomHandle> {
        self.dom_host()
            .option_nearest_ancestor_select(option)
            .filter(|&select| self.is_base_select_listbox(select))
    }

    pub(crate) fn can_open_select_picker(&self, select: DomHandle) -> bool {
        self.dom_host().open_select_picker().is_none() && can_open_picker(self.dom_host(), select)
    }

    pub(crate) fn show_select_picker(&mut self, select: DomHandle) -> bool {
        if !self.can_open_select_picker(select) {
            return false;
        }
        self.set_select_picker_open(select, true);
        true
    }

    pub(crate) fn hide_select_picker(&mut self) {
        if let Some(select) = self.dom_host().open_select_picker() {
            self.set_select_picker_open(select, false);
        }
    }

    fn set_select_picker_open(&mut self, select: DomHandle, open: bool) {
        let old_state = self.retained_current_element_state(select);
        self.dom_host()
            .set_open_select_picker(open.then_some(select));
        self.note_element_state_style_activity_with_old_state(
            select,
            ElementState::OPEN,
            old_state,
        );
    }

    pub(crate) fn recheck_select_picker(&mut self, dom: &DomHost, effects: &DomMutationEffects) {
        let Some(select) = dom.open_select_picker() else {
            return;
        };
        if effects
            .tree()
            .disconnected_roots()
            .iter()
            .any(|&root| dom.shadow_including_contains(root, select))
            || !can_open_picker(dom, select)
        {
            self.hide_select_picker();
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn select_picker_mouse_down(&mut self, target: DomHandle) {
        if let Some(open) = self.dom_host().open_select_picker() {
            if self.dom_host().option_nearest_ancestor_select(target) == Some(open) {
                // Let option activation finish before closing the picker.
                return;
            }
            self.hide_select_picker();
            if open == target {
                return;
            }
        }
        if self.dom_host().active_element_handle() == Some(target) {
            self.show_select_picker(target);
        }
    }
}
