use super::{DomHandle, PageScriptHost};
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
        if focused != Some(select) || key.is_empty() {
            return None;
        }
        let state = self.document_focus_changes.get_mut(&document)?;
        let search = state.select_type_ahead.get_or_insert_default();
        let cycle = search.push(&key, Instant::now());
        let prefix = search.prefix.clone();

        let host = self.dom_host();
        let options = host.select_option_elements(select);
        let start = host
            .select_selected_option_elements(select)
            .first()
            .and_then(|current| options.iter().position(|id| id == current))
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
        })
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
