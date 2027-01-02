use super::{DomHandle, PageScriptHost};
use crate::native_bridge::element::{
    focus_target_is_available_with_picker, is_focusable, update_focus,
};
use std::borrow::Cow;
use std::time::{Duration, Instant};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Default)]
pub(super) struct TypeAhead {
    owner: Option<DomHandle>,
    prefix: String,
    last_key: Option<Instant>,
}

impl TypeAhead {
    /// A fresh search or a repeated initial cycles from the next item.
    /// A longer prefix can still match the current item.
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

pub(in crate::native_bridge) struct TypeAheadSearch {
    prefix: String,
    cycle: bool,
}

impl TypeAheadSearch {
    pub(in crate::native_bridge) fn matches(&self, label: &str) -> bool {
        let mut label = folded(label.trim_start());
        self.prefix.chars().all(|ch| label.next() == Some(ch))
    }

    pub(in crate::native_bridge) fn find(
        &self,
        items: &[DomHandle],
        current: Option<DomHandle>,
        mut matches: impl FnMut(DomHandle) -> bool,
    ) -> Option<DomHandle> {
        let start = current
            .and_then(|current| items.iter().position(|&id| id == current))
            .map_or(0, |index| index + usize::from(self.cycle));
        let (before, after) = items.split_at(start);
        after.iter().chain(before).copied().find(|&id| matches(id))
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn type_ahead_search(
        &mut self,
        document: DomHandle,
        owner: DomHandle,
        text: &str,
    ) -> Option<TypeAheadSearch> {
        let mut chars = text.chars();
        if chars.next()?.is_control() || chars.next().is_some() {
            return None;
        }
        let key: String = folded(text).collect();
        if key.is_empty() {
            return None;
        }
        let state = self.document_focus_changes.get_mut(&document)?;
        let search = state.type_ahead.get_or_insert_default();
        // Moving a focused item between controls can preserve focus.
        if search.owner != Some(owner) {
            search.owner = Some(owner);
            search.last_key = None;
        }
        let cycle = search.push(&key, Instant::now());
        Some(TypeAheadSearch {
            prefix: search.prefix.clone(),
            cycle,
        })
    }

    pub(crate) fn select_type_ahead_target(
        &mut self,
        select: DomHandle,
        text: &str,
    ) -> Option<DomHandle> {
        let (document, focused) = self.focused_document_and_element();
        let focused = focused?;
        let in_listbox = focused != select;
        if in_listbox && self.dom_host().option_nearest_ancestor_select(focused) != Some(select) {
            return None;
        }
        let search = self.type_ahead_search(document, select, text)?;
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
        search.find(&options, current, |id| {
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
            search.matches(&label)
                && (!in_listbox || is_focusable(self, id))
                && (!closed_custom || focus_target_is_available_with_picker(self, id, Some(select)))
        })
    }

    pub(crate) fn focus_type_ahead_match(
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        target: DomHandle,
    ) {
        // Focus changes normally end a search. Carry the prefix through this
        // move only if a focus listener did not redirect focus or start a search.
        let runtime = unsafe { &mut *runtime_ptr };
        let (document, _) = runtime.focused_document_and_element();
        let search = runtime
            .document_focus_changes
            .get_mut(&document)
            .and_then(|state| state.type_ahead.take());
        update_focus(scope, runtime_ptr, Some(target));
        let runtime = unsafe { &mut *runtime_ptr };
        if runtime.focused_document_and_element() == (document, Some(target))
            && let Some(state) = runtime.document_focus_changes.get_mut(&document)
            && state.type_ahead.is_none()
        {
            state.type_ahead = search;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_ahead_cycles_extends_and_expires() {
        let mut search = TypeAhead::default();
        let now = Instant::now();
        assert!(search.push("b", now));
        assert!(search.push("b", now));
        assert!(!search.push("l", now + Duration::from_millis(500)));
        assert_eq!(search.prefix, "bl");
        assert!(search.push("n", now + Duration::from_secs(2)));
        assert_eq!(search.prefix, "n");
    }
}
