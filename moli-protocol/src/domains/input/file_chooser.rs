use std::collections::{BTreeMap, VecDeque};

use anyhow::{Context as _, Result};
use moli_core::{RendererDevToolsPageCommand, RendererOutputCursor};

use moli_core::page::{
    CompletedPageCommand, PendingPageCommand, RendererDocumentLifecycleIdentity,
    RendererDomBidiNodeSharedIdResolution, RendererPendingFileChooserActivation,
};

use crate::automation::{
    AutomationEvent, DevToolsRemoteHandleId, PageFileChooserOpenedEvent,
    webdriver_bidi_node_shared_id_for_backend_node_id,
};
use crate::conn::{
    BackgroundProtocolEvent, CdpConnection, CommandOwnerScope, NoDocumentLoaded,
    ProtocolWorkflowDriver, TargetPageResidenceIdentity,
};

/// A renderer file-chooser activation bound to the exact Page residence from
/// which it was captured, with its causal Document and frame frozen as event
/// metadata.
///
/// The renderer resolves a live source node to a backend id before this value
/// is built. Capture resolves the compact root-frame representation once.
/// Apply may survive `document.open()` within the same Page, but a replacement
/// Page attachment replacement retires the prepared activation before a
/// colliding backend id can be observed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PreparedFileChooserActivation {
    page_owner: TargetPageResidenceIdentity,
    source_document: RendererDocumentLifecycleIdentity,
    source_frame_id: String,
    backend_node_id: u32,
    allow_multiple: bool,
    command_target: Option<moli_core::page::PageDocumentCommandTarget>,
}

impl PreparedFileChooserActivation {
    pub(crate) fn node_reference(&self) -> (u32, &str) {
        (self.backend_node_id, &self.source_frame_id)
    }

    pub(crate) fn capture(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        page_owner: TargetPageResidenceIdentity,
        activation: RendererPendingFileChooserActivation,
    ) -> Option<Self> {
        let renderer_page = conn.renderer_page_residence_identity_for_owner(owner);
        Self::capture_from_source(conn, owner, page_owner, renderer_page, activation)
    }

    pub(crate) fn capture_for_renderer_record(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        page_owner: TargetPageResidenceIdentity,
        renderer_page: crate::conn::RendererPageResidenceIdentity,
        activation: RendererPendingFileChooserActivation,
    ) -> Option<Self> {
        Self::capture_from_source(conn, owner, page_owner, Some(renderer_page), activation)
    }

    fn capture_from_source(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        page_owner: TargetPageResidenceIdentity,
        renderer_page: Option<crate::conn::RendererPageResidenceIdentity>,
        activation: RendererPendingFileChooserActivation,
    ) -> Option<Self> {
        let source_document = activation.source_document();
        let source_frame_id = activation
            .source_frame_id()
            .map(str::to_owned)
            .or_else(|| {
                conn.target_session_owner_frame_tree_identity_for_owner(owner)
                    .map(|(frame_id, _, _, _)| frame_id)
            })?;
        let command_target = renderer_page.and_then(|renderer_page| {
            conn.capture_document_output_command_target(
                owner,
                &page_owner,
                renderer_page,
                source_document,
            )
            .ok()
        });
        Some(Self {
            command_target,
            page_owner,
            source_document,
            source_frame_id,
            backend_node_id: activation.backend_node_id(),
            allow_multiple: activation.allow_multiple(),
        })
    }

    #[cfg(test)]
    pub(super) fn from_renderer_for_test(
        page_owner: TargetPageResidenceIdentity,
        root_frame_id: &str,
        activation: RendererPendingFileChooserActivation,
    ) -> Self {
        let source_document = activation.source_document();
        let source_frame_id = activation
            .source_frame_id()
            .unwrap_or(root_frame_id)
            .to_owned();
        Self {
            command_target: None,
            page_owner,
            source_document,
            source_frame_id,
            backend_node_id: activation.backend_node_id(),
            allow_multiple: activation.allow_multiple(),
        }
    }

    #[cfg(test)]
    pub(super) fn source_document(&self) -> RendererDocumentLifecycleIdentity {
        self.source_document
    }

    #[cfg(test)]
    pub(super) fn source_frame_id(&self) -> &str {
        &self.source_frame_id
    }
}

pub(in crate::domains) fn project_file_choosers(
    conn: &mut CdpConnection,
    context: &mut crate::domains::activity::ProtocolOutputProjectionContext<'_>,
    payloads: &mut crate::domains::activity::ProtocolOutputPayloads,
) {
    let Some(activations) = payloads
        .input_mut()
        .and_then(super::InputPreparedOutputSlot::take_file_chooser_activations)
    else {
        return;
    };
    for activation in activations {
        if let Some(event) = activation.project(conn, context.owner(), context.renderer_source) {
            context.command.protocol_events_mut().push(event);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BidiFileDialogRoute {
    pub(crate) owner: CommandOwnerScope,
    page: TargetPageResidenceIdentity,
    subscription: u64,
}

impl BidiFileDialogRoute {
    pub(crate) fn is_current(&self, conn: &CdpConnection) -> bool {
        conn.target_page_output_residence_is_current(&self.page)
            && conn
                .target_page_session_state_for_owner(&self.owner)
                .and_then(|state| state.bidi_file_dialog_subscription)
                == Some(self.subscription)
    }

    fn key(&self) -> (TargetPageResidenceIdentity, u64) {
        (self.page.clone(), self.subscription)
    }
}

#[derive(Default)]
pub(crate) struct PendingBidiFileDialogs {
    next_sequence: u64,
    deliveries: BTreeMap<(TargetPageResidenceIdentity, u64), VecDeque<BidiFileDialogEntry>>,
}

struct BidiFileDialogEntry {
    sequence: u64,
    completed: bool,
    activation: PreparedFileChooserActivation,
    source: Option<RendererOutputCursor>,
    shared_id: Option<DevToolsRemoteHandleId>,
}

pub(crate) struct ReadyBidiFileDialog {
    pub(crate) activation: PreparedFileChooserActivation,
    pub(crate) source: Option<RendererOutputCursor>,
    pub(crate) shared_id: DevToolsRemoteHandleId,
}

impl PendingBidiFileDialogs {
    pub(crate) fn admit(
        &mut self,
        route: &BidiFileDialogRoute,
        activation: PreparedFileChooserActivation,
        source: Option<RendererOutputCursor>,
    ) -> u64 {
        self.next_sequence = self
            .next_sequence
            .checked_add(1)
            .expect("file dialog sequence exhausted");
        self.deliveries
            .entry(route.key())
            .or_default()
            .push_back(BidiFileDialogEntry {
                sequence: self.next_sequence,
                completed: false,
                activation,
                source,
                shared_id: None,
            });
        self.next_sequence
    }

    pub(crate) fn finish(
        &mut self,
        route: &BidiFileDialogRoute,
        sequence: u64,
        shared_id: Option<DevToolsRemoteHandleId>,
    ) -> Vec<ReadyBidiFileDialog> {
        let key = route.key();
        let Some(queue) = self.deliveries.get_mut(&key) else {
            return Vec::new();
        };
        let Some(entry) = queue
            .iter_mut()
            .find(|entry| entry.sequence == sequence && !entry.completed)
        else {
            return Vec::new();
        };
        entry.completed = true;
        entry.shared_id = shared_id;
        let mut ready = Vec::new();
        while queue.front().is_some_and(|entry| entry.completed) {
            let entry = queue.pop_front().unwrap();
            if let Some(shared_id) = entry.shared_id {
                ready.push(ReadyBidiFileDialog {
                    activation: entry.activation,
                    source: entry.source,
                    shared_id,
                });
            }
        }
        if queue.is_empty() {
            self.deliveries.remove(&key);
        }
        ready
    }
}

async fn resolve_shared_id(
    driver: &mut ProtocolWorkflowDriver,
    route: &BidiFileDialogRoute,
    activation: &PreparedFileChooserActivation,
) -> Option<DevToolsRemoteHandleId> {
    let query_activation = activation.clone();
    let query_route = route.clone();
    let pending = match driver.with_state(move |state| {
        state.start_input_file_chooser_query(&query_route, &query_activation)
    }) {
        Ok(Some(pending)) => pending,
        Ok(None) | Err(_) => return None,
    };
    let resolution = match pending {
        Ok(pending) => match pending.wait().await {
            Ok(completed) => {
                let query_activation = activation.clone();
                driver
                    .with_state(move |state| {
                        state.finish_input_file_chooser_query(&query_activation, completed)
                    })
                    .and_then(std::convert::identity)
            }
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    let element_shared_id = match resolution {
        Ok(RendererDomBidiNodeSharedIdResolution::SharedId(shared_id)) => shared_id.into(),
        resolution => {
            if let Err(error) = resolution {
                tracing::debug!(%error, backend_node_id = activation.backend_node_id,
                    "failed to resolve renderer BiDi shared id for file chooser");
            }
            let shared_id =
                webdriver_bidi_node_shared_id_for_backend_node_id(activation.backend_node_id);
            let registration_activation = activation.clone();
            let registration_route = route.clone();
            let binding = shared_id.as_str().to_owned();
            let pending = driver
                .with_state(move |state| {
                    state.start_input_file_chooser_binding(
                        &registration_route,
                        &registration_activation,
                        binding,
                    )
                })
                .and_then(std::convert::identity);
            let registered = match pending {
                Ok(pending) => match pending.wait().await {
                    Ok(completed) => {
                        let registration_activation = activation.clone();
                        driver
                            .with_state(move |state| {
                                state.finish_input_file_chooser_binding(
                                    &registration_activation,
                                    completed,
                                )
                            })
                            .and_then(std::convert::identity)
                    }
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            };
            if let Err(error) = registered {
                tracing::debug!(%error, shared_id = shared_id.as_str(), backend_node_id = activation.backend_node_id,
                    "failed to register renderer BiDi shared id for file chooser; preserving event identity");
            }
            shared_id
        }
    };
    Some(element_shared_id)
}

impl PreparedFileChooserActivation {
    pub(crate) fn project(
        self,
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        source: Option<RendererOutputCursor>,
    ) -> Option<BackgroundProtocolEvent> {
        if !activation_is_current(conn, &self) || !owner_matches_activation(conn, owner, &self) {
            trace_stale_activation(owner.session_id(), &self);
            return None;
        }
        let cdp = conn
            .target_page_session_state_for_owner(owner)
            .filter(|state| {
                state.page_intercept_file_chooser_dialog_enabled
                    || state.page_file_chooser_opened_event_enabled
            })
            .map(|_| {
                BackgroundProtocolEvent::page_file_chooser_opened(
                    owner.session_id(),
                    &self.source_frame_id,
                    self.mode(),
                    self.backend_node_id,
                    None,
                )
            });

        if let Some(route) = self.bidi_route(conn) {
            // Journal activations inherit their publication's delivery. A
            // command-local activation can still depend on its target's creation.
            let source = source.or_else(|| {
                self.page_owner
                    .target_id()
                    .and_then(|target| conn.target_creation_output_predecessor(target))
            });
            let sequence = conn.admit_bidi_file_dialog(&route, self.clone(), source);
            let access = conn.protocol_state_access();
            let target = self.page_owner.target_id().map(str::to_owned);
            let workflow = crate::conn::PreparedCommandWorkflow::new(move |context| async move {
                let mut driver = ProtocolWorkflowDriver::new(access);
                let shared_id = resolve_shared_id(&mut driver, &route, &self).await;
                let _ = driver.with_state(move |state| {
                    state.finish_bidi_file_dialog(route, sequence, shared_id);
                });
                context.complete(crate::domains::command_output::CommandOutputPlan::default())
            });
            crate::conn::PendingProtocolSchedulerWork::publish_workflow(
                conn, workflow, target, None,
            );
        }
        cdp
    }

    fn bidi_route(&self, conn: &CdpConnection) -> Option<BidiFileDialogRoute> {
        let owner = CommandOwnerScope::for_route(
            conn.target_session_route_for_target_id(self.page_owner.target_id()?)?,
        );
        let subscription = conn
            .target_page_session_state_for_owner(&owner)?
            .bidi_file_dialog_subscription?;
        let route = BidiFileDialogRoute {
            owner,
            page: self.page_owner.clone(),
            subscription,
        };
        route.is_current(conn).then_some(route)
    }

    fn mode(&self) -> &'static str {
        if self.allow_multiple {
            "selectMultiple"
        } else {
            "selectSingle"
        }
    }

    pub(crate) fn matches_source_document(&self, conn: &CdpConnection) -> bool {
        conn.browsing_context_owner(&self.source_frame_id)
            .and_then(|frame| frame.document)
            == Some(self.source_document)
    }

    pub(crate) fn bidi_event(
        &self,
        route: BidiFileDialogRoute,
        shared_id: DevToolsRemoteHandleId,
    ) -> BackgroundProtocolEvent {
        BackgroundProtocolEvent::automation_only(AutomationEvent::PageFileChooserOpened(
            PageFileChooserOpenedEvent {
                frame_id: self.source_frame_id.as_str().into(),
                mode: self.mode().to_owned(),
                backend_node_id: self.backend_node_id,
                element_shared_id: Some(shared_id),
            },
        ))
        .bind_bidi_file_dialog(route)
    }

    pub(crate) fn start_query(
        &self,
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
    ) -> Option<Result<PendingPageCommand>> {
        if !activation_is_current(conn, self) || !owner_matches_activation(conn, owner, self) {
            trace_stale_activation(owner.session_id(), self);
            return None;
        }
        let inspector = conn.target_renderer_runtime_inspector_session_id_for_owner(owner);
        Some(
            self.command_target
                .as_ref()
                .context(NoDocumentLoaded)
                .and_then(|target| {
                    target.start(moli_core::RendererPageCommand::DevTools(
                        RendererDevToolsPageCommand::DocumentBidiNodeSharedIdForBackendNodeId {
                            inspector_session_id: inspector,
                            backend_node_id: self.backend_node_id,
                        },
                    ))
                }),
        )
    }

    pub(crate) fn finish_query(
        &self,
        conn: &mut CdpConnection,
        completed: CompletedPageCommand,
    ) -> Result<RendererDomBidiNodeSharedIdResolution> {
        if !activation_is_current(conn, self) {
            return Err(NoDocumentLoaded.into());
        }
        completed.into_document_bidi_node_shared_id()
    }

    pub(crate) fn start_binding(
        &self,
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        shared_id: String,
    ) -> Result<PendingPageCommand> {
        if !activation_is_current(conn, self) || !owner_matches_activation(conn, owner, self) {
            return Err(NoDocumentLoaded.into());
        }
        let inspector_session_id =
            conn.target_renderer_runtime_inspector_session_id_for_owner(owner);
        self.command_target
            .as_ref()
            .context(NoDocumentLoaded)?
            .start(moli_core::RendererPageCommand::DevTools(
                RendererDevToolsPageCommand::RegisterDocumentBidiNodeBinding {
                    inspector_session_id,
                    shared_id,
                    backend_node_id: self.backend_node_id,
                },
            ))
    }

    pub(crate) fn finish_binding(
        &self,
        conn: &mut CdpConnection,
        completed: CompletedPageCommand,
    ) -> Result<()> {
        if !activation_is_current(conn, self) {
            return Err(NoDocumentLoaded.into());
        }
        completed.into_document_bidi_node_binding()
    }
}

fn activation_is_current(conn: &CdpConnection, activation: &PreparedFileChooserActivation) -> bool {
    conn.target_page_output_residence_is_current(&activation.page_owner)
}

fn owner_matches_activation(
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
    activation: &PreparedFileChooserActivation,
) -> bool {
    conn.target_owner_identity_for_owner(owner)
        .is_some_and(|(context, target)| {
            context == activation.page_owner.browser_context_id()
                && target.as_deref() == activation.page_owner.target_id()
        })
}

fn trace_stale_activation(session_id: Option<&str>, activation: &PreparedFileChooserActivation) {
    tracing::debug!(
        session_id,
        ?activation.source_document,
        source_frame_id = activation.source_frame_id,
        backend_node_id = activation.backend_node_id,
        browser_context_id = activation.page_owner.browser_context_id(),
        target_id = activation.page_owner.target_id(),
        page_attachment_id = activation.page_owner.page_attachment_id().get(),
        "dropping file chooser produced by a stale Page residence"
    );
}
