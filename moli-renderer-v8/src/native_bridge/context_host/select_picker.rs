use super::PageScriptHost;
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, DomMutationEffects, Element, select_display_size};
use crate::native_bridge::element::{
    ComputedStyleRead, initial_select_option, select_picker_tab_target, update_focus,
};
use dom::ElementState;
use style::selector_parser::PseudoElement;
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

    pub(crate) fn uses_base_select_picker(&self, select: DomHandle) -> bool {
        if !self
            .dom_host()
            .dom()
            .element(select)
            .is_some_and(|element| element.is_html_select() && !is_listbox(element))
        {
            return false;
        }
        // A customized button can still use the native picker. Only the
        // joint opt-in lets DOM focus move through the popup's options.
        let style = ComputedStyleRead::new(self, select);
        style
            .computed_values()
            .is_some_and(|style| style.get_box().clone_appearance() == Appearance::BaseSelect)
            && style
                .pseudo_computed_values(&PseudoElement::Picker)
                .is_some_and(|style| style.get_box().clone_appearance() == Appearance::BaseSelect)
    }

    pub(crate) fn focusable_option_select(&self, option: DomHandle) -> Option<DomHandle> {
        let select = self.dom_host().option_nearest_ancestor_select(option)?;
        (self.is_base_select_listbox(select)
            || (self.dom_host().open_select_picker() == Some(select)
                && self.uses_base_select_picker(select)))
        .then_some(select)
    }

    pub(crate) fn can_open_select_picker(&self, select: DomHandle) -> bool {
        self.dom_host().open_select_picker().is_none() && can_open_picker(self.dom_host(), select)
    }

    pub(crate) fn show_select_picker(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut Self,
        select: DomHandle,
    ) -> bool {
        let runtime = unsafe { &mut *runtime_ptr };
        if !runtime.can_open_select_picker(select) {
            return false;
        }
        runtime.set_select_picker_open(select, true);
        if runtime.uses_base_select_picker(select)
            && let Some(target) = select_picker_tab_target(runtime, select, None, false)
                .or_else(|| initial_select_option(runtime, select))
        {
            update_focus(scope, runtime_ptr, Some(target));
        }
        true
    }

    pub(crate) fn close_base_select_picker(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut Self,
        select: DomHandle,
    ) {
        // An input or change listener can already have moved focus outside,
        // removed the control, or opened a different picker.
        let runtime = unsafe { &mut *runtime_ptr };
        if runtime.dom_host().open_select_picker() == Some(select) {
            let restore = runtime.dom_host().element_matches_focus_within(select);
            runtime.hide_select_picker();
            if restore {
                update_focus(scope, runtime_ptr, Some(select));
            }
        }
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
}
