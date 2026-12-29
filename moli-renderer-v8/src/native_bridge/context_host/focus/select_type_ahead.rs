use super::{DomHandle, PageScriptHost};
use crate::native_bridge::element::{focus_target_is_available, is_focusable, update_focus};
use std::borrow::Cow;
use std::time::{Duration, Instant};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Default)]
pub(super) struct SelectTypeAhead {
    prefix: String,
    last_key: Option<Instant>,
}

impl SelectTypeAhead {
    /// A fresh search or a repeated initial cycles from the next option.
    /// A longer prefix can still match the current option.
    fn push(&mut self, key: &str, now: Instant) -> bool {
        let cycle = self
            .last_key
            .is_none_or(|last| now.duration_since(last) > Duration::from_secs(1))
            || self.prefix == key;
        if cycle {
            self.prefix.clear();
        }
        self.prefix.push_str(key);
        self.last_key = Some(now);
        cycle
    }
}

fn folded(text: &str) -> impl Iterator<Item = char> {
    text.nfd()
        .filter(|&ch| !is_combining_mark(ch))
        .flat_map(char::to_lowercase)
}

impl PageScriptHost {
    pub(crate) fn select_type_ahead_target(
        &mut self,
        select: DomHandle,
        text: &str,
    ) -> Option<DomHandle> {
        let mut chars = text.chars();
        if chars.next()?.is_control() || chars.next().is_some() {
            return None;
        }
        let (document, focused) = self.focused_document_and_element();
        let key: String = folded(text).collect();
        let focused = focused?;
        let in_listbox = focused != select;
        if key.is_empty()
            || (in_listbox
                && self.dom_host().option_nearest_ancestor_select(focused) != Some(select))
        {
            return None;
        }
        let state = self.document_focus_changes.get_mut(&document)?;
        let search = state.select_type_ahead.get_or_insert_default();
        let cycle = search.push(&key, Instant::now());
        let prefix = search.prefix.clone();

        let closed_custom = !in_listbox && self.uses_base_select_picker(select);
        let host = self.dom_host();
        let options = host.select_option_elements(select);
        let current = if in_listbox {
            Some(focused)
        } else {
            host.select_selected_option_elements(select)
                .first()
                .copied()
        };
        let start = current
            .and_then(|current| options.iter().position(|&id| id == current))
            .map_or(0, |index| index + usize::from(cycle));
        let (before, after) = options.split_at(start);
        after.iter().chain(before).copied().find(|&id| {
            if host.option_is_disabled(id) {
                return false;
            }
            let Some(option) = host.element(id) else {
                return false;
            };
            let label = option
                .attribute("label")
                .filter(|s| !s.is_empty())
                .map_or_else(
                    || Cow::Owned(option.option_text(host.dom(), id)),
                    Cow::Borrowed,
                );
            let mut label = folded(label.trim_start());
            prefix.chars().all(|ch| label.next() == Some(ch))
                && (!in_listbox || is_focusable(self, id))
                && (!closed_custom || focus_target_is_available(self, id))
        })
    }

    pub(crate) fn focus_select_type_ahead_match(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        option: DomHandle,
    ) {
        // Focus changes normally end a search. Carry the prefix through this
        // move only if a focus listener did not redirect focus or start a search.
        let runtime = unsafe { &mut *runtime_ptr };
        let (document, _) = runtime.focused_document_and_element();
        let search = runtime
            .document_focus_changes
            .get_mut(&document)
            .and_then(|state| state.select_type_ahead.take());
        update_focus(scope, runtime_ptr, Some(option));
        let runtime = unsafe { &mut *runtime_ptr };
        if runtime.focused_document_and_element() == (document, Some(option))
            && let Some(state) = runtime.document_focus_changes.get_mut(&document)
            && state.select_type_ahead.is_none()
        {
            state.select_type_ahead = search;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_ahead_cycles_extends_and_expires() {
        let mut search = SelectTypeAhead::default();
        let now = Instant::now();
        assert!(search.push("b", now));
        assert!(search.push("b", now));
        assert!(!search.push("l", now + Duration::from_millis(500)));
        assert_eq!(search.prefix, "bl");
        assert!(search.push("n", now + Duration::from_secs(2)));
        assert_eq!(search.prefix, "n");
    }
}
