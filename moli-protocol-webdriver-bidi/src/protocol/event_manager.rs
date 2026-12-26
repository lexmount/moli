use std::collections::{BTreeMap, BTreeSet, VecDeque};

use moli_protocol::conn::EventSourceInstallation;
use serde_json::Value;

use super::types::{BidiSubscription, bidi_event_subscribed_channels, bidi_message_with_channel};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BidiEventSourceHookPlan {
    runtime_contexts: Option<Vec<String>>,
    runtime_disabled_contexts: Option<Vec<String>>,
    record_runtime_context_ownership: bool,
    runtime_events_enabled: bool,
    runtime_events_disabled: bool,
    network_contexts: Option<Vec<String>>,
    network_disabled_contexts: Option<Vec<String>>,
    file_dialog_opened_contexts: Option<Vec<String>>,
    file_dialog_opened_disabled_contexts: Option<Vec<String>>,
    download_events_enabled: bool,
    download_events_disabled: bool,
}

impl BidiEventSourceHookPlan {
    pub fn runtime_contexts(&self) -> Option<&[String]> {
        self.runtime_contexts.as_deref()
    }

    pub fn runtime_disabled_contexts(&self) -> Option<&[String]> {
        self.runtime_disabled_contexts.as_deref()
    }

    pub fn records_runtime_context_ownership(&self) -> bool {
        self.record_runtime_context_ownership
    }

    pub fn runtime_events_enabled(&self) -> bool {
        self.runtime_events_enabled
    }

    pub fn runtime_events_disabled(&self) -> bool {
        self.runtime_events_disabled
    }

    pub fn network_contexts(&self) -> Option<&[String]> {
        self.network_contexts.as_deref()
    }

    pub fn network_disabled_contexts(&self) -> Option<&[String]> {
        self.network_disabled_contexts.as_deref()
    }

    pub fn file_dialog_opened_contexts(&self) -> Option<&[String]> {
        self.file_dialog_opened_contexts.as_deref()
    }

    pub fn file_dialog_opened_disabled_contexts(&self) -> Option<&[String]> {
        self.file_dialog_opened_disabled_contexts.as_deref()
    }

    pub fn download_events_enabled(&self) -> bool {
        self.download_events_enabled
    }

    pub fn download_events_disabled(&self) -> bool {
        self.download_events_disabled
    }

    pub(super) fn set_runtime_scope(&mut self, scope: BidiEventSourceHookScope) {
        self.runtime_contexts = Some(scope.into_contexts());
    }

    pub(super) fn record_runtime_context_ownership(&mut self) {
        self.record_runtime_context_ownership = true;
    }

    pub(super) fn enable_runtime_events(&mut self) {
        self.runtime_events_enabled = true;
    }

    pub(super) fn disable_runtime_events(&mut self) {
        self.runtime_events_disabled = true;
    }

    pub(super) fn set_runtime_disable_scope(&mut self, scope: BidiEventSourceHookScope) {
        self.runtime_disabled_contexts = Some(scope.into_contexts());
    }

    pub(super) fn set_network_scope(&mut self, scope: BidiEventSourceHookScope) {
        self.network_contexts = Some(scope.into_contexts());
    }

    pub(super) fn set_network_disable_scope(&mut self, scope: BidiEventSourceHookScope) {
        self.network_disabled_contexts = Some(scope.into_contexts());
    }

    pub(super) fn set_file_dialog_opened_scope(&mut self, scope: BidiEventSourceHookScope) {
        self.file_dialog_opened_contexts = Some(scope.into_contexts());
    }

    pub(super) fn set_file_dialog_opened_disable_scope(&mut self, scope: BidiEventSourceHookScope) {
        self.file_dialog_opened_disabled_contexts = Some(scope.into_contexts());
    }

    pub(super) fn enable_download_events(&mut self) {
        self.download_events_enabled = true;
    }

    pub(super) fn disable_download_events(&mut self) {
        self.download_events_disabled = true;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct BidiEventSourceOwnership {
    runtime: EventSources,
    network: EventSources,
    file_dialog_opened_contexts: BTreeSet<String>,
    download_events: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum BidiEventSource {
    Runtime,
    Network,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EventSourceState {
    Disabled,
    Installing(EventSourceInstallation),
    Enabled,
}

impl EventSourceState {
    fn is_owned(&self) -> bool {
        match self {
            Self::Disabled => false,
            Self::Installing(receipt) => receipt.result() != Some(false),
            Self::Enabled => true,
        }
    }

    fn settle(&mut self) {
        if let Self::Installing(receipt) = self
            && let Some(succeeded) = receipt.result()
        {
            *self = if succeeded {
                Self::Enabled
            } else {
                Self::Disabled
            };
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct EventSources {
    root: Option<EventSourceState>,
    contexts: BTreeMap<String, EventSourceState>,
}

impl EventSources {
    fn get(&self, context: Option<&str>) -> Option<&EventSourceState> {
        match context {
            Some(context) => self.contexts.get(context),
            None => self.root.as_ref(),
        }
    }

    fn set(&mut self, context: Option<&str>, state: EventSourceState) {
        if let Some(context) = context {
            self.contexts.insert(context.to_owned(), state);
        } else {
            self.root = Some(state);
        }
    }

    fn opened_contexts(&self) -> BTreeSet<String> {
        self.contexts
            .iter()
            .filter(|(_, state)| state.is_owned())
            .map(|(context, _)| context.clone())
            .collect()
    }

    fn settle(&mut self) {
        for state in self.root.iter_mut().chain(self.contexts.values_mut()) {
            state.settle();
        }
    }
}

impl BidiEventSourceOwnership {
    fn sources(&self, source: BidiEventSource) -> &EventSources {
        match source {
            BidiEventSource::Runtime => &self.runtime,
            BidiEventSource::Network => &self.network,
        }
    }

    pub(super) fn needs_installation(
        &self,
        source: BidiEventSource,
        context: Option<&str>,
        already_subscribed: bool,
    ) -> bool {
        self.sources(source)
            .get(context)
            .map_or(!already_subscribed, |state| !state.is_owned())
    }

    pub(super) fn install(
        &mut self,
        source: BidiEventSource,
        context: Option<&str>,
        receipt: EventSourceInstallation,
    ) {
        let sources = match source {
            BidiEventSource::Runtime => &mut self.runtime,
            BidiEventSource::Network => &mut self.network,
        };
        sources.set(context, EventSourceState::Installing(receipt));
    }

    pub(super) fn pending_installations<'a>(
        &'a self,
        source: BidiEventSource,
        contexts: &'a [String],
    ) -> impl Iterator<Item = EventSourceInstallation> + 'a {
        let sources = self.sources(source);
        sources
            .root
            .iter()
            .chain(sources.contexts.iter().filter_map(move |(context, state)| {
                (contexts.is_empty() || contexts.contains(context)).then_some(state)
            }))
            .filter_map(|state| match state {
                EventSourceState::Installing(receipt) => Some(receipt.clone()),
                _ => None,
            })
    }

    pub(super) fn settle_installations(&mut self) {
        self.runtime.settle();
        self.network.settle();
    }

    pub(super) fn runtime_global_opened(&self) -> bool {
        self.runtime
            .root
            .as_ref()
            .is_some_and(EventSourceState::is_owned)
    }

    pub(super) fn opened_runtime_contexts(&self) -> BTreeSet<String> {
        self.runtime.opened_contexts()
    }

    pub(super) fn opened_network_contexts(&self) -> BTreeSet<String> {
        self.network.opened_contexts()
    }

    pub(super) fn opened_file_dialog_contexts(&self) -> BTreeSet<String> {
        self.file_dialog_opened_contexts.clone()
    }

    pub(super) fn download_events_opened(&self) -> bool {
        self.download_events
    }

    pub(super) fn record_runtime_global_opened(&mut self) {
        self.runtime.set(None, EventSourceState::Enabled);
    }

    pub(super) fn record_runtime_global_closed(&mut self) {
        self.runtime.root = None;
    }

    pub(super) fn record_runtime_context_opened(&mut self, context: &str) {
        self.runtime.set(Some(context), EventSourceState::Enabled);
    }

    pub(super) fn record_runtime_context_closed(&mut self, context: &str) {
        self.runtime.contexts.remove(context);
    }

    pub(super) fn record_network_context_opened(&mut self, context: &str) {
        self.network.set(Some(context), EventSourceState::Enabled);
    }

    pub(super) fn record_network_context_closed(&mut self, context: &str) {
        self.network.contexts.remove(context);
    }

    pub(super) fn record_file_dialog_context_opened(&mut self, context: &str) {
        self.file_dialog_opened_contexts.insert(context.to_owned());
    }

    pub(super) fn record_file_dialog_context_closed(&mut self, context: &str) {
        self.file_dialog_opened_contexts.remove(context);
    }

    pub(super) fn record_download_events_opened(&mut self) {
        self.download_events = true;
    }

    pub(super) fn record_download_events_closed(&mut self) {
        self.download_events = false;
    }

    pub(super) fn forget_context(&mut self, context: &str) {
        self.runtime.contexts.remove(context);
        self.network.contexts.remove(context);
        self.file_dialog_opened_contexts.remove(context);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BidiEventSourceHookScope {
    Global,
    Contexts(BTreeSet<String>),
}

impl BidiEventSourceHookScope {
    fn into_contexts(self) -> Vec<String> {
        match self {
            Self::Global => Vec::new(),
            Self::Contexts(contexts) => contexts.into_iter().collect(),
        }
    }
}

pub(super) fn is_bidi_runtime_source_event_name(event: &str) -> bool {
    matches!(
        event,
        "log.entryAdded" | "script.realmCreated" | "script.realmDestroyed"
    )
}

pub(super) fn is_bidi_network_event_name(event: &str) -> bool {
    event.starts_with("network.")
}

pub(super) fn is_bidi_download_event_name(event: &str) -> bool {
    matches!(
        event,
        "browsingContext.downloadWillBegin" | "browsingContext.downloadEnd"
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BidiBufferedEventStore {
    capacity: usize,
    next_event_id: u64,
    events: VecDeque<BidiBufferedEvent>,
    last_sent_by_key: BTreeMap<BidiBufferedEventKey, u64>,
}

impl BidiBufferedEventStore {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity,
            next_event_id: 0,
            events: VecDeque::new(),
            last_sent_by_key: BTreeMap::new(),
        }
    }

    pub(super) fn buffer_event(&mut self, event: Value) -> u64 {
        self.next_event_id = self.next_event_id.saturating_add(1);
        let id = self.next_event_id;
        if self.events.len() >= self.capacity {
            self.events.pop_front();
        }
        self.events.push_back(BidiBufferedEvent { id, event });
        id
    }

    pub(super) fn mark_event_sent(&mut self, id: u64, channel: Option<&str>) {
        let Some(event) = self.events.iter().find(|event| event.id == id) else {
            return;
        };
        self.mark_event_sent_by_key(id, &event.key(channel));
    }

    pub(super) fn forget_context(&mut self, context: &str) {
        self.events
            .retain(|event| bidi_event_context(&event.event).as_deref() != Some(context));
        self.last_sent_by_key
            .retain(|key, _| key.context.as_deref() != Some(context));
    }

    pub(super) fn replay_matching_events(
        &mut self,
        subscriptions: &[BidiSubscription],
        frame_index: &moli_protocol::frame_index::FrameIndex,
    ) -> Vec<Value> {
        let replayed = self
            .events
            .iter()
            .flat_map(|event| {
                bidi_event_subscribed_channels(subscriptions, &event.event, frame_index)
                    .into_iter()
                    .filter(|channel| self.event_is_new_for_channel(event, channel.as_deref()))
                    .map(|channel| {
                        let key = event.key(channel.as_deref());
                        let message =
                            bidi_message_with_channel(event.event.clone(), channel.as_deref());
                        (event.id, key, message)
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (id, key, _) in &replayed {
            self.mark_event_sent_by_key(*id, key);
        }
        replayed
            .into_iter()
            .map(|(_, _, event)| event)
            .collect::<Vec<_>>()
    }

    fn event_is_new_for_channel(&self, event: &BidiBufferedEvent, channel: Option<&str>) -> bool {
        self.last_sent_by_key
            .get(&event.key(channel))
            .is_none_or(|last_sent_id| event.id > *last_sent_id)
    }

    fn mark_event_sent_by_key(&mut self, id: u64, key: &BidiBufferedEventKey) {
        self.last_sent_by_key
            .entry(key.clone())
            .and_modify(|last_sent_id| *last_sent_id = (*last_sent_id).max(id))
            .or_insert(id);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BidiBufferedEvent {
    id: u64,
    event: Value,
}

impl BidiBufferedEvent {
    fn key(&self, channel: Option<&str>) -> BidiBufferedEventKey {
        BidiBufferedEventKey {
            method: self
                .event
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            context: bidi_event_context(&self.event),
            channel: channel.map(str::to_owned),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct BidiBufferedEventKey {
    method: String,
    context: Option<String>,
    channel: Option<String>,
}

fn bidi_event_context(event: &Value) -> Option<String> {
    let params = event.get("params")?;
    params
        .get("context")
        .and_then(Value::as_str)
        .or_else(|| {
            params
                .get("source")
                .and_then(|source| source.get("context"))
                .and_then(Value::as_str)
        })
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::*;

    fn log_subscription_for_context(context: &str) -> BidiSubscription {
        BidiSubscription {
            id: "subscription-1".to_owned(),
            events: BTreeSet::from(["log.entryAdded".to_owned()]),
            contexts: BTreeSet::from([context.to_owned()]),
            user_contexts: BTreeSet::new(),
            channel: None,
        }
    }

    fn log_subscription_for_context_and_channel(
        context: &str,
        channel: Option<&str>,
    ) -> BidiSubscription {
        BidiSubscription {
            id: format!("subscription-{channel:?}"),
            events: BTreeSet::from(["log.entryAdded".to_owned()]),
            contexts: BTreeSet::from([context.to_owned()]),
            user_contexts: BTreeSet::new(),
            channel: channel.map(str::to_owned),
        }
    }

    fn context_index(context: &str) -> moli_protocol::frame_index::FrameIndex {
        let mut index = moli_protocol::frame_index::FrameIndex::default();
        index.insert(moli_protocol::frame_index::FrameRecord::new(
            context,
            None,
            context,
            Some("default".to_owned()),
        ));
        index
    }

    fn log_entry(context: &str, text: &str) -> Value {
        json!({
            "method": "log.entryAdded",
            "params": {
                "level": "info",
                "method": "log",
                "text": text,
                "source": {
                    "realm": "realm-1",
                    "context": context
                }
            }
        })
    }

    #[test]
    fn buffered_event_replay_tracks_last_sent_without_draining() {
        let mut store = BidiBufferedEventStore::with_capacity(8);
        store.buffer_event(log_entry("FRAME-1", "cached"));

        let subscriptions = vec![log_subscription_for_context("FRAME-1")];
        let frame_index = context_index("FRAME-1");

        let replayed = store.replay_matching_events(&subscriptions, &frame_index);
        assert_eq!(replayed.len(), 1);
        assert_eq!(store.events.len(), 1);

        let replayed_again = store.replay_matching_events(&subscriptions, &frame_index);
        assert!(replayed_again.is_empty());
        assert_eq!(store.events.len(), 1);
    }

    #[test]
    fn live_sent_buffered_event_is_not_replayed_to_same_channel() {
        let mut store = BidiBufferedEventStore::with_capacity(8);
        let event_id = store.buffer_event(log_entry("FRAME-1", "live"));
        store.mark_event_sent(event_id, None);

        let subscriptions = vec![log_subscription_for_context("FRAME-1")];
        let frame_index = context_index("FRAME-1");
        let replayed = store.replay_matching_events(&subscriptions, &frame_index);

        assert!(replayed.is_empty());
        assert_eq!(store.events.len(), 1);
    }

    #[test]
    fn buffered_event_last_sent_is_tracked_per_channel() {
        let mut store = BidiBufferedEventStore::with_capacity(8);
        let event_id = store.buffer_event(log_entry("FRAME-1", "cached"));
        store.mark_event_sent(event_id, Some("alpha"));

        let subscriptions = vec![
            log_subscription_for_context_and_channel("FRAME-1", Some("alpha")),
            log_subscription_for_context_and_channel("FRAME-1", Some("beta")),
        ];
        let frame_index = context_index("FRAME-1");

        let replayed = store.replay_matching_events(&subscriptions, &frame_index);

        assert_eq!(replayed.len(), 1);
        assert_eq!(replayed[0]["goog:channel"], json!("beta"));
        assert_eq!(store.events.len(), 1);
    }
}
