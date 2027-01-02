use super::{DomHandle, NavigationHistoryDocumentId, PageScriptHost};
use crate::dom::native::{DomHost, DomStringValue, Element};
use crate::native_bridge::document::XHTML_NS;
use moli_dom::forms::InputType;
use moli_page_types::{NavigationHistoryEntrySeed, SessionHistoryCommit};
use std::collections::HashMap;
use std::hash::Hash;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ControlKey<K> {
    form: Option<usize>,
    id: DomStringValue,
    name: DomStringValue,
    kind: K,
}

pub(super) fn history_controls<K: Copy + Eq + Hash>(
    dom: &DomHost,
    document: DomHandle,
    local_name: &str,
    kind: impl Fn(&Element) -> Option<K>,
) -> Vec<((ControlKey<K>, usize), DomHandle)> {
    let controls = dom.elements_by_tag_name_ns(document, Some(XHTML_NS), local_name, false);
    if controls.is_empty() {
        return Vec::new();
    }
    let forms: HashMap<_, _> = dom
        .elements_by_tag_name_ns(document, Some(XHTML_NS), "form", false)
        .into_iter()
        .enumerate()
        .map(|(i, form)| (form, i))
        .collect();
    let mut counts = HashMap::new();
    controls
        .into_iter()
        .filter_map(|control| {
            let element = dom.element(control)?;
            let form = dom.form_control_owner(control);
            let key = ControlKey {
                form: form.and_then(|form| forms.get(&form).copied()),
                id: element.attribute_dom_string("id").unwrap_or_default(),
                name: element.attribute_dom_string("name").unwrap_or_default(),
                kind: kind(element)?,
            };
            // Count even skipped controls so that toggling disabled or
            // autocomplete cannot shift a value to a same-named sibling.
            let count = counts.entry(key.clone()).or_insert(0);
            let index = *count;
            *count += 1;
            let autocomplete = element
                .attribute_ns("", "autocomplete")
                .or_else(|| dom.element(form?)?.attribute_ns("", "autocomplete"));
            if autocomplete.is_some_and(|value| value.eq_ignore_ascii_case("off"))
                || dom.dom().is_disabled_form_control(control)
            {
                return None;
            }
            Some(((key, index), control))
        })
        .collect()
}

type InputKey = (ControlKey<InputType>, usize);

pub(super) struct InputValues {
    origin: String,
    url: url::Url,
    values: HashMap<InputKey, DomStringValue>,
}

// Same-document entries share a single snapshot. Do not retain live DOM
// handles in session history or expose the saved field values in logs.
#[derive(Default)]
pub(crate) struct InputHistory {
    documents: HashMap<NavigationHistoryDocumentId, InputValues>,
}

impl std::fmt::Debug for InputHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputHistory")
            .field("documents", &self.documents.len())
            .finish()
    }
}

fn inputs(dom: &DomHost, document: DomHandle) -> Vec<(InputKey, DomHandle)> {
    history_controls(dom, document, "input", |element| {
        let kind = element.input_type();
        if kind.value_mode().reflects_content_attribute()
            || matches!(kind, InputType::File | InputType::Password)
        {
            return None;
        }
        Some(kind)
    })
}

impl InputHistory {
    pub(super) fn remember(&mut self, id: NavigationHistoryDocumentId, inputs: InputValues) {
        self.documents.insert(id, inputs);
    }

    pub(super) fn take_for_commit(
        &mut self,
        seed: Option<&NavigationHistoryEntrySeed>,
    ) -> Option<Box<InputValues>> {
        if self.documents.is_empty() {
            return None;
        }
        let Some(seed) = seed else {
            self.documents.clear();
            return None;
        };
        // A replacement or a push after going back can discard saved documents.
        self.documents
            .retain(|id, _| seed.entries.iter().any(|entry| &entry.document_id == id));
        let destination = seed
            .entries
            .iter()
            .find(|entry| entry.history_index == seed.current_index)?;
        let saved = self.documents.remove(&destination.document_id)?;
        (seed.session_history.commit == SessionHistoryCommit::Traverse).then(|| Box::new(saved))
    }
}

impl PageScriptHost {
    pub(super) fn remember_main_document_inputs(&self) {
        if let Some(inputs) =
            self.history_inputs(self.document_handle(), || Some(self.main_document_origin()))
            && let Some(id) = self.top_level_navigation_history.current_document_id()
        {
            self.top_level_navigation_history
                .input_history
                .lock()
                .remember(id, inputs);
        }
    }

    pub(super) fn history_inputs(
        &self,
        document: DomHandle,
        origin: impl FnOnce() -> Option<String>,
    ) -> Option<InputValues> {
        let dom = self.dom_host();
        let values: HashMap<_, _> = inputs(dom, document)
            .into_iter()
            .filter_map(|(key, handle)| {
                let input = dom.element(handle)?;
                input
                    .input_value_dirty()
                    .then(|| (key, input.input_value_dom_string()))
            })
            .collect();
        if values.is_empty() {
            return None;
        }
        let origin = origin()?;
        let url = dom.document_url_for_handle(document)?.clone();
        (origin != "null").then_some(InputValues {
            origin,
            url,
            values,
        })
    }

    pub(super) fn restore_history_inputs(
        &mut self,
        document: DomHandle,
        mut saved: InputValues,
        origin: String,
    ) {
        // Do not transfer values to a different document after a redirect.
        let Some(url) = self.dom_host().document_url_for_handle(document) else {
            return;
        };
        if origin != saved.origin
            || url[..url::Position::BeforeFragment] != saved.url[..url::Position::BeforeFragment]
        {
            return;
        }
        for (key, input) in inputs(self.dom_host(), document) {
            if let Some(value) = saved.values.remove(&key) {
                // Use the IDL value path for sanitization and dirty state.
                // History restoration is not a user edit and fires no events.
                self.set_input_value(input, value);
            }
        }
    }
}
