//! What a session history entry gives back to the next Document at its step.
//!
//! A Page keeps this list while its main Documents come and go. The browser
//! sends only a position with a commit, so the outgoing Document leaves its
//! entries here, and a reload or traversal reads the one at its step.

use super::{ScriptVm, main_world::PendingMainWorld};
use crate::native_bridge::PageScriptHost;
use moli_history::{HistoryEntry, ScrollRestoration, SerializedScriptValue, WindowHistory};

#[derive(Clone, Debug)]
pub(crate) struct RetainedHistoryEntry {
    url: String,
    scroll_restoration: ScrollRestoration,
    history_state: Option<SerializedScriptValue>,
    navigation_state: Option<SerializedScriptValue>,
    scroll_position: (f64, f64),
}

impl RetainedHistoryEntry {
    pub(crate) fn new(entry: &HistoryEntry, scroll_position: (f64, f64)) -> Self {
        Self {
            url: entry.url.clone(),
            scroll_restoration: entry.scroll_restoration,
            history_state: entry.history_state.clone(),
            navigation_state: entry.navigation_state.clone(),
            scroll_position,
        }
    }

    fn without_state(url: &str) -> Self {
        Self {
            url: url.to_owned(),
            scroll_restoration: ScrollRestoration::Auto,
            history_state: None,
            navigation_state: None,
            scroll_position: (0.0, 0.0),
        }
    }

    pub(crate) fn restore_to(&self, history: &mut WindowHistory) {
        history.set_scroll_restoration(self.scroll_restoration);
        history.set_state(self.history_state.clone());
        if let Some(entry) = history.current_entry() {
            entry.borrow_mut().navigation_state = self.navigation_state.clone();
        }
    }

    fn has_something_to_restore(&self) -> bool {
        self.scroll_restoration != ScrollRestoration::Auto
            || self.history_state.is_some()
            || self.navigation_state.is_some()
            || self.scroll_position != (0.0, 0.0)
    }
}

/// Indexed by joint session history step.
#[derive(Debug, Default)]
pub(crate) struct RetainedHistory(Vec<Option<RetainedHistoryEntry>>);

impl RetainedHistory {
    pub(crate) fn forget_steps_from(&mut self, length: usize) {
        self.0.truncate(length);
    }

    pub(crate) fn forget_step(&mut self, step: usize) {
        if let Some(slot) = self.0.get_mut(step) {
            *slot = None;
        }
    }

    pub(crate) fn retain(&mut self, step: usize, entry: RetainedHistoryEntry) {
        let entry = entry.has_something_to_restore().then_some(entry);
        if let Some(slot) = self.0.get_mut(step) {
            *slot = entry;
        } else if entry.is_some() {
            self.0.resize_with(step, || None);
            self.0.push(entry);
        }
    }

    fn entry(&self, step: usize, url: &str) -> Option<RetainedHistoryEntry> {
        self.0
            .get(step)?
            .as_ref()
            .filter(|entry| entry.url == url)
            .cloned()
    }
}

/// An exact URL match proves the same origin only if the URL has one.
fn document_origin_follows_from_url(host: &PageScriptHost) -> bool {
    !moli_url::is_opaque_origin(host.document_url())
        && !host.document_sandbox_policy().forces_opaque_origin
}

/// Without a main world no script has added or changed an entry, but the user
/// can have scrolled. What an earlier Document left at the step does not stay.
fn retain_unscripted_history(
    host: &PageScriptHost,
    pending: &PendingMainWorld,
    retained: &mut RetainedHistory,
) {
    let position = pending
        .history_entry
        .as_ref()
        .and_then(|seed| seed.session_history.traversable.as_ref())
        .map(|history| history.position())
        .or(pending.history_position)
        .unwrap_or(moli_session_history::SessionHistoryPosition::INITIAL);

    retained.forget_steps_from(position.length());
    retained.forget_step(position.index());
    if !document_origin_follows_from_url(host) {
        return;
    }

    let mut entry = pending
        .restored_history_entry
        .clone()
        .unwrap_or_else(|| RetainedHistoryEntry::without_state(host.document_url().as_str()));
    entry.scroll_position = host.scroll_position_to_retain();
    retained.retain(position.index(), entry);
}

impl ScriptVm {
    /// Called while the outgoing Document is still alive.
    pub(crate) fn retain_history_for_next_document(&mut self) {
        let Some(environment) = self.renderer_page_script_environment.clone() else {
            return;
        };
        if let Some(pending) = self.main_world.pending() {
            retain_unscripted_history(
                &self._context_host.borrow(),
                pending,
                &mut environment.retained_history().borrow_mut(),
            );
            return;
        }

        let (can_restore, scroll_position) = {
            let host = self._context_host.borrow();
            (
                document_origin_follows_from_url(&host),
                host.scroll_position_to_retain(),
            )
        };

        let result = self.with_default_context_scope(|scope, _| {
            crate::context_bootstrap::retain_document_history(
                scope,
                &mut environment.retained_history().borrow_mut(),
                can_restore,
                scroll_position,
            );
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(%error, "failed to retain the history of a Document");
        }
    }

    /// Gives a reloaded or traversed Document what the last Document left at
    /// its step. A redirect to another URL gets nothing.
    pub(crate) fn restore_retained_history_entry(&mut self, step: usize) {
        let Some(environment) = self.renderer_page_script_environment.clone() else {
            return;
        };
        let entry = {
            let host = self._context_host.borrow();
            if !document_origin_follows_from_url(&host) {
                return;
            }
            let retained = environment.retained_history().borrow();
            let Some(entry) = retained.entry(step, host.document_url().as_str()) else {
                return;
            };
            if entry.scroll_restoration == ScrollRestoration::Auto {
                host.wait_to_restore_scroll_position(entry.scroll_position);
            }
            entry
        };

        if let Some(pending) = self.main_world.pending_mut() {
            pending.restored_history_entry = Some(entry);
            return;
        }
        let result = self.with_default_context_scope(|scope, _| {
            crate::context_bootstrap::restore_current_history_entry(scope, &entry);
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(%error, "failed to restore a history entry");
        }
    }
}
