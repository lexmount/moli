use super::{DomHandle, PageScriptHost, local_history::current_entry};
use crate::dom::native::{DomHost, DomStringValue};
use crate::native_bridge::{context_host::FrameDocumentLoadDeliveryTask, document::XHTML_NS};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ControlKey {
    form: Option<usize>,
    id: DomStringValue,
    name: DomStringValue,
    multiple: bool,
}

#[derive(Debug, Default)]
pub(super) struct SelectHistory {
    // The ordinal disambiguates unnamed controls and repeated names within a form.
    controls: HashMap<(ControlKey, usize), Vec<(usize, DomStringValue)>>,
}

fn controls(dom: &DomHost, document: DomHandle) -> Vec<((ControlKey, usize), DomHandle)> {
    let selects = dom.elements_by_tag_name_ns(document, Some(XHTML_NS), "select", false);
    if selects.is_empty() {
        return Vec::new();
    }
    let forms: HashMap<_, _> = dom
        .elements_by_tag_name_ns(document, Some(XHTML_NS), "form", false)
        .into_iter()
        .enumerate()
        .map(|(i, form)| (form, i))
        .collect();
    let mut counts = HashMap::new();
    selects
        .into_iter()
        .filter_map(|select| {
            let element = dom.element(select)?;
            let form = dom.form_control_owner(select);
            let key = ControlKey {
                form: form.and_then(|form| forms.get(&form).copied()),
                id: element.attribute_dom_string("id").unwrap_or_default(),
                name: element.attribute_dom_string("name").unwrap_or_default(),
                multiple: element.has_attribute("multiple"),
            };
            let count = counts.entry(key.clone()).or_insert(0);
            let index = *count;
            *count += 1;
            let autocomplete = element
                .attribute_ns("", "autocomplete")
                .or_else(|| dom.element(form?)?.attribute_ns("", "autocomplete"));
            if autocomplete.is_some_and(|value| value.eq_ignore_ascii_case("off"))
                || dom.dom().is_disabled_form_control(select)
            {
                return None;
            }
            Some(((key, index), select))
        })
        .collect()
}

fn capture(dom: &DomHost, select: DomHandle) -> Option<Vec<(usize, DomStringValue)>> {
    let options = dom.select_option_elements(select);
    if !dom.element(select)?.select_explicit_none()
        && !options
            .iter()
            .any(|&option| dom.element(option).is_some_and(|e| e.selected_dirty()))
    {
        return None;
    }
    let selected: HashSet<_> = dom
        .select_selected_option_elements(select)
        .into_iter()
        .collect();
    options
        .into_iter()
        .enumerate()
        .filter(|(_, option)| selected.contains(option))
        .map(|(i, option)| Some((i, dom.option_value_dom_string(option)?)))
        .collect()
}

fn restored_options(
    dom: &DomHost,
    select: DomHandle,
    saved: &[(usize, DomStringValue)],
) -> Option<Vec<(DomHandle, bool)>> {
    let mut states: Vec<_> = dom
        .select_option_elements(select)
        .into_iter()
        .map(|opt| (opt, false))
        .collect();
    let mut missing = HashMap::new();
    // Prefer an exact index/value match, so equal-valued options stay distinct.
    // If options moved, consume each remaining value at most as often as saved.
    for (index, value) in saved {
        if let Some((option, selected)) = states.get_mut(*index)
            && dom.option_value_dom_string(*option).as_ref() == Some(value)
        {
            *selected = true;
        } else {
            *missing.entry(value).or_insert(0usize) += 1;
        }
    }
    if !missing.is_empty() {
        for (option, selected) in &mut states {
            if !*selected
                && let Some(count) = missing.get_mut(&dom.option_value_dom_string(*option)?)
                && *count > 0
            {
                *selected = true;
                *count -= 1;
            }
        }
    }
    // A stale value leaves the new markup's defaults alone. An explicitly
    // empty selection, on the other hand, must clear those defaults.
    (saved.is_empty() || states.iter().any(|(_, selected)| *selected)).then_some(states)
}

impl PageScriptHost {
    pub(in crate::native_bridge::context_host) fn remember_child_select_state(
        &mut self,
        handle: DomHandle,
        document: DomHandle,
    ) {
        let dom = self.dom_host();
        let controls: HashMap<_, _> = controls(dom, document)
            .into_iter()
            .filter_map(|(key, select)| Some((key, capture(dom, select)?)))
            .collect();
        if controls.is_empty() {
            return;
        }
        let Some(entry) = self.child_browsing_contexts.get_mut(&handle) else {
            return;
        };
        let Some(current) = current_entry(&entry.committed_navigation_entry_seed) else {
            return;
        };
        entry
            .document_history
            .entry(current.document_id.clone())
            .or_default()
            .selections = Some(Arc::new(SelectHistory { controls }));
        self.remember_child_history(handle);
    }

    pub(in crate::native_bridge::context_host) fn restore_child_select_state(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        task: FrameDocumentLoadDeliveryTask,
    ) -> bool {
        let handle = task.child_handle;
        let Some(document) = self.child_browsing_context_document_handle(handle) else {
            return false;
        };
        let Some(saved) = self
            .child_browsing_contexts
            .get_mut(&handle)
            .and_then(|entry| {
                let current = current_entry(&entry.committed_navigation_entry_seed)?;
                entry
                    .document_history
                    .get_mut(&current.document_id)?
                    .selections
                    .take()
            })
        else {
            return false;
        };
        let mut changed = false;
        for (key, select) in controls(self.dom_host(), document) {
            let dom = self.dom_host();
            if !dom.is_connected(select) || dom.owner_document_handle(select) != Some(document) {
                continue;
            }
            let Some(selection) = saved.controls.get(&key) else {
                continue;
            };
            let Some(states) = restored_options(dom, select, selection) else {
                continue;
            };
            let runtime = unsafe { &mut *self.document_runtime };
            changed |= runtime.apply_select_option_states(scope, host_ptr, select, states);
            if !self.child_host_load_task_owner_is_current(task) {
                break;
            }
        }
        changed
    }
}
