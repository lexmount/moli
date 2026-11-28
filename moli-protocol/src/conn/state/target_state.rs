//! State owned for the lifetime of one stable protocol target.

use moli_page_types::{DevToolsSessionKey, FrontendCommandId};

use crate::automation::{
    DevToolsBidiChannelProperties, DevToolsRealmId, DevToolsRemoteHandleId, DevToolsTargetId,
};

use super::{
    page_slot::DocumentStartScript,
    pending_renderer_command::{
        DuplicatePendingRendererCommand, PendingRendererCommandRegistry,
        PreparedRendererCallDispatch, PreparedRendererCallReplay, PreparedRendererCallTermination,
        RegisterRendererCallError, RendererCallIdExhausted, RendererCommandCorrelation,
        RendererCommandDescriptor,
    },
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TargetCrashState {
    crashed: bool,
}

impl TargetCrashState {
    pub(crate) fn mark_crashed(&mut self) {
        self.crashed = true;
    }

    pub(crate) fn clear(&mut self) {
        self.crashed = false;
    }

    pub(crate) fn is_crashed(self) -> bool {
        self.crashed
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingBidiChannelListener {
    target_id: DevToolsTargetId,
    realm_id: DevToolsRealmId,
    channel_handle: DevToolsRemoteHandleId,
    channel_object_group: String,
    properties: DevToolsBidiChannelProperties,
}

impl PendingBidiChannelListener {
    pub(crate) fn new(
        target_id: Option<DevToolsTargetId>,
        realm_id: Option<DevToolsRealmId>,
        channel_handle: DevToolsRemoteHandleId,
        channel_object_group: String,
        properties: DevToolsBidiChannelProperties,
    ) -> Option<Self> {
        Some(Self {
            target_id: target_id?,
            realm_id: realm_id?,
            channel_handle,
            channel_object_group,
            properties,
        })
    }

    pub(crate) fn target_id(&self) -> &DevToolsTargetId {
        &self.target_id
    }

    pub(crate) fn realm_id(&self) -> &DevToolsRealmId {
        &self.realm_id
    }

    pub(crate) fn channel_handle(&self) -> &DevToolsRemoteHandleId {
        &self.channel_handle
    }

    pub(crate) fn channel_object_group(&self) -> &str {
        &self.channel_object_group
    }

    pub(crate) fn properties(&self) -> &DevToolsBidiChannelProperties {
        &self.properties
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingInspectorAwait {
    session_id: Option<String>,
    bidi_channel_listener: Option<crate::conn::BidiChannelListenerResidence>,
    renderer_correlation: Option<RendererCommandCorrelation>,
}

impl PendingInspectorAwait {
    pub(crate) fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub(crate) fn bidi_channel_listener(
        &self,
    ) -> Option<&crate::conn::BidiChannelListenerResidence> {
        self.bidi_channel_listener.as_ref()
    }

    pub(crate) fn renderer_correlation(&self) -> Option<RendererCommandCorrelation> {
        self.renderer_correlation
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TargetPendingInspectorAwaitRegistry {
    entries: PendingRendererCommandRegistry<PendingInspectorAwait>,
}

impl TargetPendingInspectorAwaitRegistry {
    pub(crate) fn try_insert(
        &mut self,
        cdp_request_id: u64,
        session_id: Option<&str>,
    ) -> Result<(), DuplicatePendingRendererCommand> {
        let frontend_command_id = FrontendCommandId::new(cdp_request_id);
        self.entries.try_insert(
            frontend_command_id,
            PendingInspectorAwait {
                session_id: session_id.map(str::to_owned),
                bidi_channel_listener: None,
                renderer_correlation: None,
            },
        )
    }

    pub(crate) fn try_insert_bidi_channel_listener(
        &mut self,
        cdp_request_id: u64,
        session_id: Option<&str>,

        listener: crate::conn::BidiChannelListenerResidence,
    ) -> Result<(), DuplicatePendingRendererCommand> {
        let frontend_command_id = FrontendCommandId::new(cdp_request_id);
        let renderer_correlation = self.entries.renderer_call_for_frontend(frontend_command_id);
        self.entries.try_insert(
            frontend_command_id,
            PendingInspectorAwait {
                session_id: session_id.map(str::to_owned),
                bidi_channel_listener: Some(listener),
                renderer_correlation,
            },
        )
    }

    pub(crate) fn insert_bidi_channel_listener(
        &mut self,
        cdp_request_id: u64,
        session_id: Option<&str>,

        listener: crate::conn::BidiChannelListenerResidence,
    ) {
        self.try_insert_bidi_channel_listener(cdp_request_id, session_id, listener)
            .expect("pending BiDi listener frontend command id must be unique per session");
    }

    pub(crate) fn try_register_renderer_call(
        &mut self,
        cdp_request_id: u64,
        dispatched_attachment_id: Option<moli_page_types::RendererAgentAttachmentId>,
        descriptor: RendererCommandDescriptor,
    ) -> Result<PreparedRendererCallDispatch, RegisterRendererCallError> {
        let dispatch = self.entries.try_register_renderer_call(
            FrontendCommandId::new(cdp_request_id),
            dispatched_attachment_id,
            descriptor,
        )?;
        if let Some(entry) = self.entries.get_mut(FrontendCommandId::new(cdp_request_id)) {
            entry.renderer_correlation = Some(dispatch.correlation());
        }
        Ok(dispatch)
    }

    pub(crate) fn take_renderer_call_for_frontend(
        &mut self,
        cdp_request_id: u64,
    ) -> Option<RendererCommandCorrelation> {
        let removed = self
            .entries
            .take_renderer_call_for_frontend(FrontendCommandId::new(cdp_request_id));
        self.clear_consumed_renderer_correlation(removed);
        removed
    }

    pub(crate) fn renderer_call_for_frontend(
        &self,
        cdp_request_id: u64,
    ) -> Option<RendererCommandCorrelation> {
        self.entries
            .renderer_call_for_frontend(FrontendCommandId::new(cdp_request_id))
    }

    pub(crate) fn prepare_renderer_call_replays(
        &mut self,
        old_attachment_id: moli_page_types::RendererAgentAttachmentId,
        new_attachment_id: moli_page_types::RendererAgentAttachmentId,
    ) -> Result<Vec<PreparedRendererCallReplay>, RendererCallIdExhausted> {
        let result = self
            .entries
            .prepare_replays_from_attachment(old_attachment_id, new_attachment_id);
        self.refresh_renderer_correlations();
        result
    }

    pub(crate) fn prepare_renderer_call_terminations(
        &mut self,
        old_attachment_id: moli_page_types::RendererAgentAttachmentId,
        terminal_attachment_id: moli_page_types::RendererAgentAttachmentId,
    ) -> Result<Vec<PreparedRendererCallTermination>, RendererCallIdExhausted> {
        let result = self
            .entries
            .prepare_terminations_from_attachment(old_attachment_id, terminal_attachment_id);
        self.refresh_renderer_correlations();
        result
    }

    pub(crate) fn terminate_all_renderer_calls(
        &mut self,
        reason: &str,
    ) -> Vec<RendererCommandCorrelation> {
        let removed = self.entries.terminate_all_renderer_calls(reason);
        for correlation in &removed {
            self.clear_consumed_renderer_correlation(Some(*correlation));
        }
        removed
    }

    pub(crate) fn take_renderer_call_for_frontend_if_matches(
        &mut self,
        cdp_request_id: u64,
        renderer_call_id: moli_page_types::RendererCallId,
        dispatched_attachment_id: Option<moli_page_types::RendererAgentAttachmentId>,
    ) -> Option<RendererCommandCorrelation> {
        let removed = self.entries.take_renderer_call_for_frontend_if_matches(
            FrontendCommandId::new(cdp_request_id),
            renderer_call_id,
            dispatched_attachment_id,
        );
        self.clear_consumed_renderer_correlation(removed);
        removed
    }

    pub(crate) fn take_frontend_command_for_renderer_if_attachment_matches(
        &mut self,
        renderer_call_id: moli_page_types::RendererCallId,
        dispatched_attachment_id: Option<moli_page_types::RendererAgentAttachmentId>,
    ) -> Option<RendererCommandCorrelation> {
        let removed = self
            .entries
            .take_frontend_command_for_renderer_if_attachment_matches(
                renderer_call_id,
                dispatched_attachment_id,
            );
        self.clear_consumed_renderer_correlation(removed);
        removed
    }

    fn clear_consumed_renderer_correlation(&mut self, removed: Option<RendererCommandCorrelation>) {
        if let Some(correlation) = removed
            && let Some(entry) = self.entries.get_mut(correlation.frontend_command_id())
            && entry.renderer_correlation == Some(correlation)
        {
            entry.renderer_correlation = None;
        }
    }

    fn refresh_renderer_correlations(&mut self) {
        // A lease rotation retains its frontend await. Update that await even
        // if allocating a later lease failed after earlier calls had rotated.
        let correlations = self
            .entries
            .iter()
            .filter_map(|(id, entry)| {
                entry
                    .renderer_correlation
                    .map(|_| (*id, self.entries.renderer_call_for_frontend(*id)))
            })
            .collect::<Vec<_>>();
        for (id, correlation) in correlations {
            self.entries
                .get_mut(id)
                .expect("a registered await remains present during lease rotation")
                .renderer_correlation = correlation;
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn remove(&mut self, cdp_request_id: u64) -> Option<PendingInspectorAwait> {
        self.entries.remove(FrontendCommandId::new(cdp_request_id))
    }

    pub(crate) fn drain_all(&mut self) -> Vec<(u64, PendingInspectorAwait)> {
        let to_remove = self.entries.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        to_remove
            .into_iter()
            .filter_map(|id| {
                self.remove_for_cancellation(id)
                    .map(|entry| (id.get(), entry))
            })
            .collect()
    }

    fn remove_for_cancellation(
        &mut self,
        frontend_command_id: FrontendCommandId,
    ) -> Option<PendingInspectorAwait> {
        let entry = self.entries.remove(frontend_command_id)?;
        if let Some(correlation) = entry.renderer_correlation {
            let removed = self.entries.take_renderer_call_for_frontend_if_matches(
                frontend_command_id,
                correlation.renderer_call_id(),
                correlation.dispatched_attachment_id(),
            );
            debug_assert_eq!(removed, Some(correlation));
        }
        Some(entry)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum TargetWindowSurfaceState {
    #[default]
    Normal,
    Maximized,
    Minimized,
    Fullscreen,
}

impl TargetWindowSurfaceState {
    pub(crate) fn document_hidden(self) -> bool {
        matches!(self, Self::Minimized)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Maximized => "maximized",
            Self::Minimized => "minimized",
            Self::Fullscreen => "fullscreen",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TargetWindowSurfaceGeometry {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) x: i32,
    pub(crate) y: i32,
}

/// Scripts configured on a target and reused by its future Documents.
#[derive(Debug, Default)]
pub(crate) struct TargetDocumentStartScripts {
    pub(crate) next_id: u32,
    pub(crate) entries: Vec<(String, DocumentStartScript)>,
}

impl TargetDocumentStartScripts {
    pub(crate) fn has_bidi_channel_preload_script(&self) -> bool {
        self.entries
            .iter()
            .any(|(_, script)| script.has_bidi_channel_argument)
    }

    pub(crate) fn document_start_script_registry_keys_for_session(
        &self,
        devtools_session: &DevToolsSessionKey,
    ) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|(_, script)| {
                (script.devtools_session.as_ref() == Some(devtools_session))
                    .then(|| script.registry_key.clone())
                    .flatten()
            })
            .collect()
    }

    pub(crate) fn remove_document_start_scripts_for_session(
        &mut self,
        devtools_session: &DevToolsSessionKey,
    ) {
        self.entries
            .retain(|(_, script)| script.devtools_session.as_ref() != Some(devtools_session));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_page_types::{RendererAgentAttachmentId, RendererInspectorResponseDelivery};
    use serde_json::json;

    #[test]
    fn pending_await_correlation_follows_rotated_and_consumed_renderer_leases() {
        for method in ["Runtime.evaluate", "Profiler.stop"] {
            for consume_before_drain in [false, true] {
                let mut registry = TargetPendingInspectorAwaitRegistry::default();
                let frontend = FrontendCommandId::new(902_000_042);
                let old_attachment = RendererAgentAttachmentId::allocate();
                let next_attachment = RendererAgentAttachmentId::allocate();
                registry.try_insert(frontend.get(), None).unwrap();
                let raw = json!({"id":frontend.get(),"method":method,"params":{}}).to_string();
                let parsed = crate::conn::ParsedCdpCommand::parse_str(raw.clone()).unwrap();
                let dispatch = registry
                    .try_register_renderer_call(
                        frontend.get(),
                        Some(old_attachment),
                        RendererCommandDescriptor::from_frontend_policy(
                            raw,
                            parsed.renderer_policy(),
                            RendererInspectorResponseDelivery::AdapterReply,
                        ),
                    )
                    .unwrap();
                let initial = dispatch.correlation();
                let next = if method == "Runtime.evaluate" {
                    registry
                        .prepare_renderer_call_terminations(old_attachment, next_attachment)
                        .unwrap()[0]
                        .correlation()
                } else {
                    registry
                        .prepare_renderer_call_replays(old_attachment, next_attachment)
                        .unwrap()[0]
                        .correlation()
                };
                assert_ne!(initial, next);
                assert_eq!(
                    registry.take_renderer_call_for_frontend_if_matches(
                        frontend.get(),
                        initial.renderer_call_id(),
                        initial.dispatched_attachment_id(),
                    ),
                    None
                );
                assert_eq!(
                    registry
                        .entries
                        .get_mut(frontend)
                        .unwrap()
                        .renderer_correlation(),
                    Some(next)
                );
                if consume_before_drain {
                    let removed = if method == "Runtime.evaluate" {
                        registry.take_renderer_call_for_frontend_if_matches(
                            frontend.get(),
                            next.renderer_call_id(),
                            next.dispatched_attachment_id(),
                        )
                    } else {
                        registry.take_frontend_command_for_renderer_if_attachment_matches(
                            next.renderer_call_id(),
                            next.dispatched_attachment_id(),
                        )
                    };
                    assert_eq!(removed, Some(next));
                    assert_eq!(
                        registry
                            .entries
                            .get_mut(frontend)
                            .unwrap()
                            .renderer_correlation(),
                        None
                    );
                }
                assert_eq!(registry.drain_all().len(), 1);
                assert!(registry.is_empty());
                assert_eq!(registry.renderer_call_for_frontend(frontend.get()), None);
            }
        }
    }
}
