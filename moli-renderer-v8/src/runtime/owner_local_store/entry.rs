use crate::runtime::{page_vm::PageVmSourceDocumentCommit, viewport_frames::ViewportFrames};

use super::navigation_follow::CommittedNavigationBootstrapCompletion;
use super::*;
use crate::runtime::page_vm::InFlightLocationNavigation;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum RendererNavigationFollowState {
    #[default]
    Idle,
    /// The request is still in the ScriptVm slot and can be superseded
    /// before the queued turn gets a chance to take it.
    Queued {
        handoff: crate::page_task_queue::RendererTopLevelNavigationHandoff,
    },
    /// A turn has taken the request. Its lifecycle continuation owns any
    /// subsequent handoffs until it settles or queues the next step.
    Following,
    FailedWithPendingNavigation {
        handoff: crate::page_task_queue::RendererTopLevelNavigationHandoff,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::runtime) struct PublishedReplacementDocument {
    pub(in crate::runtime) navigation_handoff:
        crate::page_task_queue::RendererTopLevelNavigationHandoff,
    pub(in crate::runtime) vm_creation_id: u64,
    pub(in crate::runtime) view_generation: u64,
}

impl RendererNavigationFollowState {
    pub(super) fn claim(
        &mut self,
        current: Option<crate::page_task_queue::RendererTopLevelNavigationHandoff>,
        requested: Option<crate::page_task_queue::RendererTopLevelNavigationHandoff>,
    ) -> bool {
        if matches!(
            *self,
            Self::Queued { handoff } | Self::FailedWithPendingNavigation { handoff }
                if Some(handoff) != current
        ) {
            *self = Self::Idle;
        }
        let Some(current) = current else {
            return false;
        };
        if requested.is_some_and(|requested| requested != current) {
            return false;
        }
        if !matches!(*self, Self::Idle) {
            return false;
        }
        *self = Self::Queued { handoff: current };
        true
    }

    pub(super) fn settle(
        &mut self,
        current: Option<crate::page_task_queue::RendererTopLevelNavigationHandoff>,
        succeeded: bool,
    ) {
        *self = match *self {
            Self::Following | Self::Queued { .. } if !succeeded => current
                .map(|handoff| Self::FailedWithPendingNavigation { handoff })
                .unwrap_or(Self::Idle),
            Self::Following | Self::Queued { .. } => Self::Idle,
            Self::FailedWithPendingNavigation { handoff } if Some(handoff) != current => Self::Idle,
            state => state,
        };
    }
}

pub(in crate::runtime) struct LivePageEntry {
    pub(in crate::runtime) slot: RendererPageSlotHandle,
    pub(super) top_level_navigation_dispatch: RendererTopLevelNavigationDispatch,
    pub(super) renderer_navigation_follow: RendererNavigationFollowState,
    pub(super) location_navigation: Option<Box<InFlightLocationNavigation>>,
    // Keep executable continuation state before `vm`: Rust drops fields in
    // declaration order, so an exceptional entry drop still releases any
    // ScriptVm-bound task before releasing the PageVm itself.
    pub(super) pending_document_lifecycle_turn: Option<PendingDocumentLifecycleTurn>,
    pub(super) post_response_document_lifecycle: Option<RendererDocumentLifecycleIdentity>,
    #[cfg(feature = "devtools")]
    pub(super) wheel_input:
        std::rc::Rc<std::cell::RefCell<crate::wheel_input::WheelInputController>>,
    pub(in crate::runtime) vm: Option<PageVm>,
    pub(super) pending_phase_one_navigation: Option<PageVmPendingPhaseOneNavigation>,
    pub(super) last_published_replacement_document: Option<PublishedReplacementDocument>,
}

/// A checked-out Page that has crossed the navigation commit boundary. It
/// retains the source residence until cleanup completes, then owns replacement
/// bootstrap until a live replacement `PageVm` has been installed.
///
/// This state never enters the stable Page scheduler. It exists only inside
/// the navigation local-task guard, so cancellation and panic return a typed
/// committed residence instead of an invalid [`LivePageEntry`].
pub(in crate::runtime) struct CommittedNavigationEntry {
    entry: LivePageEntry,
    navigation: Box<PageVmCommittedNavigationBootstrap>,
    viewport_frames: ViewportFrames,
}

/// A checked-out Page entry whose final active `PageVm` has been consumed by
/// teardown and which can therefore only return through the retiring
/// residence boundary.
///
/// The wrapped entry is deliberately private: owner code cannot convert this
/// state back into [`LivePageEntry`] or accidentally pass it to a live-entry
/// restore path.
pub(in crate::runtime) struct RetiringPageEntry {
    pub(super) entry: LivePageEntry,
}

impl CommittedNavigationEntry {
    pub(super) fn new(
        entry: LivePageEntry,
        navigation: Box<PageVmCommittedNavigationBootstrap>,
    ) -> Self {
        Self {
            entry,
            navigation,
            viewport_frames: Default::default(),
        }
    }

    /// Called only after the local-task guard owns this committed residence.
    /// A panic during detachment, lifecycle termination or source retirement
    /// must return this type to the owner instead of restoring a live Page.
    pub(super) fn commit_source(&mut self, commit: PageVmSourceDocumentCommit) {
        self.entry.cancel_location_navigation();
        let reused_initial_window = match commit {
            PageVmSourceDocumentCommit::ReplaceWindow(commit) => {
                let previous_unload =
                    commit.unload_and_detach(self.navigation.page_swap_navigation());
                self.navigation
                    .set_previous_document_unload(previous_unload);
                None
            }
            PageVmSourceDocumentCommit::ReuseInitialWindow(window) => {
                if let Err(error) = self
                    .entry
                    .page_vm_mut()
                    .vm_mut()
                    .dispatch_main_page_swap(self.navigation.page_swap_navigation())
                {
                    tracing::debug!(%error, "could not dispatch pageswap before reusing the initial Window");
                }
                Some(window)
            }
        };
        #[cfg(test)]
        self.navigation
            .inject_commit_panic_for_test("x-moli-test-panic-after-source-detach");
        self.entry.page_vm_mut().record_main_navigation_commit();
        self.retire_source(reused_initial_window);
    }

    fn retire_source(
        &mut self,
        reused_initial_window: Option<
            std::rc::Rc<std::cell::RefCell<Option<crate::script_vm::ScriptVm>>>,
        >,
    ) {
        self.entry.retire_document_lifecycle_turn();
        let mut page_vm = if let Some(pending) = self.entry.pending_phase_one_navigation.take() {
            let (residence, mut metadata) = pending.into_parts();
            let mut page_vm = residence.retire_for_committed_navigation();
            metadata.complete_service_worker_follow(&mut page_vm);
            page_vm
        } else {
            self.entry
                .vm
                .take()
                .expect("committed navigation must retain its source PageVm until retirement")
        };
        self.viewport_frames = ViewportFrames::detach(&mut page_vm);
        #[cfg(test)]
        self.navigation
            .inject_commit_panic_for_test("x-moli-test-panic-during-source-retirement");
        if let Some(window) = reused_initial_window {
            let vm = page_vm
                .vm
                .take()
                .expect("initial Window reuse requires the committed source ScriptVm");
            assert!(
                window.replace(Some(vm)).is_none(),
                "an initial Window may only be transferred once"
            );
        } else {
            page_vm.retire_committed_main_script_vm();
        }
        self.entry.vm = None;
    }

    pub(super) async fn bootstrap_replacement(
        &mut self,
    ) -> Result<PageVmFollowedNavigationBuildOutcome> {
        self.navigation.bootstrap().await
    }

    pub(super) fn install_bootstrap_outcome(
        &mut self,
        outcome: PageVmFollowedNavigationBuildOutcome,
    ) -> Result<CommittedNavigationBootstrapCompletion> {
        let outcome = self.navigation.finalize_build_outcome(outcome)?;
        let completion = match outcome {
            PageVmFollowedNavigationBuildOutcome::ContinuePostParseLifecycle {
                page_vm,
                page_tasks,
                stage,
                started,
            } => {
                self.entry.install_resumed_phase_one_page_vm(page_vm);
                CommittedNavigationBootstrapCompletion::ContinuePostParseLifecycle {
                    page_tasks,
                    stage,
                    started,
                }
            }
            PageVmFollowedNavigationBuildOutcome::PendingPhaseOne(pending) => {
                let wake_token = self
                    .entry
                    .install_new_pending_phase_one_navigation(pending)?;
                CommittedNavigationBootstrapCompletion::PendingPhaseOne { wake_token }
            }
            PageVmFollowedNavigationBuildOutcome::TriggeredNavigation { page_vm, stage } => {
                self.entry.install_resumed_phase_one_page_vm(page_vm);
                CommittedNavigationBootstrapCompletion::TriggeredNavigation { stage }
            }
            PageVmFollowedNavigationBuildOutcome::Download(_) => unreachable!(
                "committed bootstrap finalization must reject outcomes without a replacement PageVm"
            ),
        };
        if self.viewport_frames.is_subscribed() {
            std::mem::take(&mut self.viewport_frames).attach(self.entry.page_vm_mut());
        }
        Ok(completion)
    }

    pub(super) fn ensure_live_replacement(&self) -> Result<()> {
        ensure!(
            self.entry
                .active_page_vm()
                .is_some_and(PageVm::has_live_script_vm),
            "a completed committed navigation must produce a live replacement PageVm"
        );
        Ok(())
    }

    pub(super) fn into_live(self) -> LivePageEntry {
        self.entry
    }

    pub(in crate::runtime) fn reject_and_retire(mut self, failure: &str) -> RetiringPageEntry {
        self.navigation.reject(failure);
        // Detachment and source cleanup may unwind before releasing the source
        // residence. Bootstrap may also leave a partially installed replacement.
        // Both belong to this committed state and must be retired in place.
        if self.entry.active_page_vm().is_some() {
            tracing::error!(
                failure,
                "retiring a PageVm retained by a committed navigation"
            );
            self.entry.close_for_context_teardown();
            self.entry.vm = None;
        }
        RetiringPageEntry::new(self.entry)
    }

    pub(in crate::runtime) fn settle_renderer_navigation_follow(&mut self, succeeded: bool) {
        self.entry
            .renderer_navigation_follow
            .settle(None, succeeded);
    }
}

impl RetiringPageEntry {
    pub(super) fn new(entry: LivePageEntry) -> Self {
        assert!(
            entry.active_page_vm().is_none(),
            "a retiring Page entry must not retain an active PageVm"
        );
        Self { entry }
    }

    pub(in crate::runtime) fn settle_renderer_navigation_follow(&mut self, succeeded: bool) {
        self.entry.settle_renderer_navigation_follow(succeeded);
    }
}

impl std::fmt::Debug for LivePageEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LivePageEntry")
            .field("slot", &self.slot)
            .field(
                "top_level_navigation_dispatch",
                &self.top_level_navigation_dispatch,
            )
            .field(
                "renderer_navigation_follow",
                &self.renderer_navigation_follow,
            )
            .field("vm", &self.vm)
            .field(
                "pending_document_lifecycle_turn",
                &self
                    .pending_document_lifecycle_turn
                    .as_ref()
                    .map(|pending| pending.document),
            )
            .field(
                "post_response_document_lifecycle",
                &self.post_response_document_lifecycle,
            )
            .field(
                "has_pending_phase_one_navigation",
                &self.pending_phase_one_navigation.is_some(),
            )
            .field(
                "last_published_replacement_document",
                &self.last_published_replacement_document,
            )
            .finish()
    }
}

impl LivePageEntry {
    pub(super) fn new(slot: RendererPageSlotHandle, mut vm: PageVm) -> Result<Self> {
        vm.bind_script_execution_control(slot.script_execution_control());
        #[cfg(feature = "devtools")]
        let wheel_input = std::rc::Rc::clone(&vm.vm().wheel_input);
        Ok(Self {
            #[cfg(feature = "devtools")]
            wheel_input,
            slot,
            top_level_navigation_dispatch:
                RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter,
            renderer_navigation_follow: RendererNavigationFollowState::Idle,
            location_navigation: None,
            pending_document_lifecycle_turn: None,
            post_response_document_lifecycle: None,
            vm: Some(vm),
            pending_phase_one_navigation: None,
            last_published_replacement_document: None,
        })
    }

    pub(super) fn new_with_pending_phase_one_navigation(
        slot: RendererPageSlotHandle,
        mut pending: PageVmPendingPhaseOneNavigation,
    ) -> Result<Self> {
        pending
            .page_vm_mut()
            .bind_script_execution_control(slot.script_execution_control());
        #[cfg(feature = "devtools")]
        let wheel_input = std::rc::Rc::clone(&pending.page_vm_mut().vm().wheel_input);
        let mut entry = Self {
            #[cfg(feature = "devtools")]
            wheel_input,
            slot,
            top_level_navigation_dispatch:
                RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter,
            renderer_navigation_follow: RendererNavigationFollowState::Idle,
            location_navigation: None,
            pending_document_lifecycle_turn: None,
            post_response_document_lifecycle: None,
            vm: None,
            pending_phase_one_navigation: None,
            last_published_replacement_document: None,
        };
        entry.prepare_pending_phase_one_navigation_install(&mut pending)?;
        entry.pending_phase_one_navigation = Some(pending);
        Ok(entry)
    }

    pub(in crate::runtime) fn page_vm(&self) -> &PageVm {
        self.active_page_vm()
            .expect("resident renderer page entry must retain an active PageVm")
    }

    pub(in crate::runtime) fn set_top_level_navigation_dispatch(
        &mut self,
        dispatch: RendererTopLevelNavigationDispatch,
    ) {
        self.top_level_navigation_dispatch = dispatch;
        if let Some(environment) = self
            .active_page_vm()
            .and_then(PageVm::renderer_page_script_environment)
        {
            environment.set_top_level_navigation_dispatch(dispatch);
        }
    }

    pub(in crate::runtime) fn has_planned_standalone_form_navigation(&self) -> bool {
        self.top_level_navigation_dispatch
            == RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter
            && self
                .page_vm()
                .vm()
                .has_planned_form_navigation_to(crate::native_bridge::OwnerDispatchScope::Top)
    }

    /// Route the request produced by this turn, even when the turn itself
    /// followed a renderer-owned javascript: URL. Only the browser commits
    /// a delegated Document. The source page remains live in the meantime.
    pub(in crate::runtime) fn delegate_pending_document_navigation(&mut self) -> Result<bool> {
        match self.top_level_navigation_dispatch {
            RendererTopLevelNavigationDispatch::DelegateToBrowser => self
                .page_vm_mut()
                .vm_mut()
                .publish_pending_document_location_navigation(),
            RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter => Ok(false),
        }
    }

    pub(in crate::runtime) fn pending_javascript_navigation_handoff(
        &self,
    ) -> Option<crate::page_task_queue::RendererTopLevelNavigationHandoff> {
        let vm = self.active_page_vm()?.vm();
        vm.has_pending_javascript_location_navigation()
            .then(|| vm.pending_location_navigation_handoff())
            .flatten()
    }

    pub(in crate::runtime) fn renderer_owned_pending_navigation_handoff(
        &self,
    ) -> Option<crate::page_task_queue::RendererTopLevelNavigationHandoff> {
        if matches!(
            self.top_level_navigation_dispatch,
            RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter
        ) {
            return self
                .active_page_vm()
                .and_then(|page_vm| page_vm.vm().pending_location_navigation_handoff());
        }
        self.pending_javascript_navigation_handoff()
    }

    /// Claim the renderer-owned chain for the current pending location
    /// navigation. Standalone pages keep every navigation in the renderer;
    /// delegated pages retain schemes such as `javascript:` that must not
    /// cross the browser navigation boundary.
    pub(in crate::runtime) fn begin_renderer_navigation_follow(&mut self) -> bool {
        self.begin_renderer_navigation_follow_for_handoff(None)
    }

    /// Claim a producer handoff only while the same request still occupies
    /// the ScriptVm's unique pending navigation slot. A delayed wake for an
    /// overwritten request therefore cannot start the replacement request.
    pub(in crate::runtime) fn begin_renderer_navigation_follow_from_handoff(
        &mut self,
        handoff: crate::page_task_queue::RendererTopLevelNavigationHandoff,
    ) -> bool {
        self.begin_renderer_navigation_follow_for_handoff(Some(handoff))
    }

    pub(super) fn begin_renderer_navigation_follow_for_handoff(
        &mut self,
        requested: Option<crate::page_task_queue::RendererTopLevelNavigationHandoff>,
    ) -> bool {
        let current = self.renderer_owned_pending_navigation_handoff();
        if let Some(current) = current
            && requested.is_none_or(|requested| requested == current)
            && self
                .location_navigation
                .as_ref()
                .is_some_and(|navigation| navigation.key.handoff != current)
        {
            self.cancel_location_navigation();
        }
        self.renderer_navigation_follow.claim(current, requested)
    }

    pub(in crate::runtime) fn queue_navigation_follow_step(
        &mut self,
    ) -> Option<crate::page_task_queue::LocationNavigationKey> {
        let key = self.navigation_follow_key()?;
        self.cancel_location_navigation();
        self.renderer_navigation_follow = RendererNavigationFollowState::Queued {
            handoff: key.handoff,
        };
        Some(key)
    }

    pub(in crate::runtime) fn start_navigation_follow_step(&mut self) {
        self.renderer_navigation_follow = RendererNavigationFollowState::Following;
    }

    // Only the standalone adapter waits for a planned form submission.
    // The scheduler still sees no pending request until the form task runs.
    pub(in crate::runtime) fn navigation_follow_key(
        &self,
    ) -> Option<crate::page_task_queue::LocationNavigationKey> {
        self.pending_location_navigation_key().or_else(|| {
            if self.top_level_navigation_dispatch
                != RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter
            {
                return None;
            }
            let vm = self.active_page_vm()?;
            Some(crate::page_task_queue::LocationNavigationKey {
                document: vm.document_lifecycle.identity(),
                handoff: vm.vm().planned_top_level_form_handoff()?,
            })
        })
    }

    pub(in crate::runtime) fn pending_location_navigation_key(
        &self,
    ) -> Option<crate::page_task_queue::LocationNavigationKey> {
        let vm = self.active_page_vm()?;
        Some(crate::page_task_queue::LocationNavigationKey {
            document: vm.document_lifecycle.identity(),
            handoff: vm.vm().pending_location_navigation_handoff()?,
        })
    }

    pub(in crate::runtime) fn has_in_flight_location_navigation(&self) -> bool {
        self.location_navigation.is_some()
    }

    pub(super) fn retire_stale_location_navigation(&mut self) {
        if let Some(load) = &self.location_navigation
            && let Some(vm) = self.active_page_vm()
            && (vm.document_lifecycle.identity() != load.key.document
                || vm.vm().has_pending_location_navigation())
        {
            self.cancel_location_navigation();
        }
    }

    pub(in crate::runtime) fn cancel_location_navigation(&mut self) {
        if let Some(load) = self.location_navigation.take() {
            load.cancel(self.page_vm_mut());
            self.renderer_navigation_follow = RendererNavigationFollowState::Idle;
        }
    }

    pub(in crate::runtime) fn settle_renderer_navigation_follow(&mut self, succeeded: bool) {
        let current = self
            .active_page_vm()
            .and_then(|page_vm| page_vm.vm().pending_location_navigation_handoff());
        self.renderer_navigation_follow.settle(current, succeeded);
    }

    pub(super) fn validate_prepared_document_response(
        &mut self,
        expected_vm_creation_id: u64,
        residence: RendererPreparedDocumentResidence,
    ) -> Result<PageVmValidatedFollowedNavigationCommit> {
        let stable = self.slot.entry();
        ensure!(
            stable.is_active()
                && stable.vm_creation_id() == expected_vm_creation_id
                && self.page_vm().creation_id == expected_vm_creation_id
                && self.page_vm().has_live_script_vm(),
            "prepared replacement no longer belongs to the active Document"
        );
        let RendererPreparedDocumentResidence {
            request,
            isolate_bootstrap,
            isolate_reservation,
            ..
        } = residence;
        let dispatch = request.top_level_navigation_dispatch;
        let navigation = self.page_vm_mut().validate_prepared_document_response(
            request,
            isolate_bootstrap,
            isolate_reservation,
        )?;
        self.top_level_navigation_dispatch = dispatch;
        Ok(navigation)
    }

    /// A replacement PageVm becomes the active owner-local runtime before its
    /// view is committed to the stable cross-thread Page slot.
    pub(in crate::runtime) fn has_uncommitted_page_vm(&self) -> bool {
        self.uncommitted_page_vm_creation_id().is_some()
    }

    pub(in crate::runtime) fn uncommitted_page_vm_creation_id(&self) -> Option<u64> {
        let stable_entry = self.slot.entry();
        if !stable_entry.is_active() {
            return None;
        }
        self.active_page_vm().and_then(|page_vm| {
            (stable_entry.vm_creation_id() != page_vm.creation_id).then_some(page_vm.creation_id)
        })
    }

    pub(super) fn publish_replacement_document_commit(
        &mut self,
    ) -> Result<PublishedReplacementDocument> {
        self.publish_replacement_document_commit_with_initiator(
            NavigationInitiatorMetadata::Preserve,
        )
    }

    pub(super) fn publish_replacement_document_commit_with_initiator(
        &mut self,
        initiator: NavigationInitiatorMetadata,
    ) -> Result<PublishedReplacementDocument> {
        let stable_before = self.slot.entry();
        ensure!(
            stable_before.is_active(),
            "replacement Document cannot commit into a retired Page slot"
        );
        let page_vm = self
            .active_page_vm()
            .ok_or_else(|| anyhow!("replacement Document commit lost its active PageVm"))?;
        let vm_creation_id = page_vm.creation_id;
        let navigation_handoff =
            page_vm
                .replacement_document_commit_handoff()
                .ok_or_else(|| {
                    anyhow!("replacement PageVm is missing its navigation commit identity")
                })?;
        ensure!(
            stable_before.vm_creation_id() != vm_creation_id,
            "replacement Document commit attempted to republish stable PageVm {vm_creation_id}"
        );
        ensure!(
            self.last_published_replacement_document
                .is_none_or(|published| {
                    published.vm_creation_id != vm_creation_id
                        && published.navigation_handoff != navigation_handoff
                }),
            "replacement Document commit attempted to reuse a published navigation or PageVm identity"
        );

        self.page_vm_mut()
            .settle_replacement_document_commit(navigation_handoff)?;
        match initiator {
            NavigationInitiatorMetadata::Preserve => {
                RendererOwnerLocalStore::commit_active_vm_page_state_on_entry(self)?;
            }
            NavigationInitiatorMetadata::Replace(url) => {
                RendererOwnerLocalStore::commit_replacement_vm_page_state_on_entry(self, url)?;
            }
        }
        let stable_after = self.slot.entry();
        ensure!(
            stable_after.vm_creation_id() == vm_creation_id,
            "replacement Document publication did not install its PageVm identity"
        );
        ensure!(
            stable_after.view_generation > stable_before.view_generation,
            "replacement Document publication did not advance the stable view generation"
        );
        let published = PublishedReplacementDocument {
            navigation_handoff,
            vm_creation_id,
            view_generation: stable_after.view_generation,
        };
        self.last_published_replacement_document = Some(published);

        // Pending phase one owns the committed replacement. The old PageVm
        // was already terminated before the response commit and can no longer
        // be a rollback candidate.
        if self.pending_phase_one_navigation.is_some() {
            self.vm = None;
        }
        Ok(published)
    }

    pub(in crate::runtime) fn active_page_vm(&self) -> Option<&PageVm> {
        self.pending_phase_one_navigation
            .as_ref()
            .map(PageVmPendingPhaseOneNavigation::page_vm)
            .or(self.vm.as_ref())
    }

    pub(in crate::runtime) fn page_vm_mut(&mut self) -> &mut PageVm {
        let control = self.slot.script_execution_control();
        let page_vm = if let Some(pending) = self.pending_phase_one_navigation.as_mut() {
            pending.page_vm_mut()
        } else {
            self.vm
                .as_mut()
                .expect("resident renderer page entry must retain an active PageVm")
        };
        page_vm.bind_script_execution_control(control);
        page_vm
    }

    pub(super) fn page_vm_and_document_lifecycle_turn_mut(
        &mut self,
    ) -> (&mut PageVm, &mut Option<PendingDocumentLifecycleTurn>) {
        self.retire_stale_document_lifecycle_turn();
        let Self {
            vm,
            pending_document_lifecycle_turn,
            pending_phase_one_navigation,
            ..
        } = self;
        let page_vm = if let Some(pending) = pending_phase_one_navigation.as_mut() {
            pending.page_vm_mut()
        } else {
            vm.as_mut()
                .expect("resident renderer page entry must retain an active PageVm")
        };
        (page_vm, pending_document_lifecycle_turn)
    }

    pub(super) fn retire_document_lifecycle_turn(&mut self) {
        self.pending_document_lifecycle_turn = None;
        self.post_response_document_lifecycle = None;
    }

    pub(super) fn retire_stale_document_lifecycle_turn(&mut self) {
        let Some(pending_document) = self
            .pending_document_lifecycle_turn
            .as_ref()
            .map(|pending| pending.document)
        else {
            // A bounded lifecycle action may retire its resident before a
            // later operation in the same action fails. A post-response
            // continuation cannot survive without that exact resident.
            self.post_response_document_lifecycle = None;
            return;
        };
        let current_document = self.active_page_vm().map(|page_vm| {
            RendererDocumentLifecycleIdentity::from(page_vm.document_lifecycle.current_snapshot())
        });
        if current_document == Some(pending_document) {
            return;
        }
        tracing::debug!(
            ?pending_document,
            ?current_document,
            "retired stale lifecycle continuation at the stable page-residence boundary"
        );
        self.retire_document_lifecycle_turn();
    }

    pub(in crate::runtime) fn pending_document_lifecycle_identity(
        &mut self,
    ) -> Option<RendererDocumentLifecycleIdentity> {
        self.retire_stale_document_lifecycle_turn();
        self.pending_document_lifecycle_turn
            .as_ref()
            .map(|pending| pending.document)
    }

    pub(in crate::runtime) fn defer_document_lifecycle_until_response(
        &mut self,
        document: RendererDocumentLifecycleIdentity,
    ) -> Result<()> {
        anyhow::ensure!(
            self.pending_document_lifecycle_identity() == Some(document),
            "post-response lifecycle continuation does not match the resident Document"
        );
        self.post_response_document_lifecycle = Some(document);
        Ok(())
    }

    pub(super) fn document_lifecycle_is_deferred_until_response(&mut self) -> bool {
        let pending_document = self.pending_document_lifecycle_identity();
        if self.post_response_document_lifecycle == pending_document {
            return pending_document.is_some();
        }
        if self.post_response_document_lifecycle.is_some() {
            self.post_response_document_lifecycle = None;
        }
        false
    }

    pub(super) fn release_document_lifecycle_after_response(
        &mut self,
        document: RendererDocumentLifecycleIdentity,
    ) -> bool {
        if self.post_response_document_lifecycle != Some(document) {
            return false;
        }
        self.post_response_document_lifecycle = None;
        self.pending_document_lifecycle_identity() == Some(document)
    }

    pub(in crate::runtime) fn has_ready_main_parser_script_continuation(&mut self) -> bool {
        self.retire_stale_document_lifecycle_turn();
        let has_sealed_queue = self
            .pending_document_lifecycle_turn
            .as_ref()
            .is_some_and(|pending| pending.has_sealed_main_parser_script_queue);
        has_sealed_queue
            && self
                .page_vm_mut()
                .sealed_main_parser_script_continuation_is_ready()
    }

    pub(in crate::runtime) fn document_lifecycle_owner_turn_is_runnable(&mut self) -> bool {
        self.retire_stale_document_lifecycle_turn();
        self.pending_document_lifecycle_turn
            .as_ref()
            .is_some_and(|pending| pending.owner_turn_is_runnable)
    }

    pub(super) fn observe_document_lifecycle(
        &mut self,
        document: RendererDocumentLifecycleIdentity,
        target_stage: PageVmInitStage,
    ) -> DocumentLifecycleObserverOutcome {
        self.retire_stale_document_lifecycle_turn();
        let page_vm = self.page_vm();
        let current_document = page_vm.document_lifecycle.identity();
        if current_document != document {
            return DocumentLifecycleObserverOutcome::DocumentReplaced {
                document: current_document,
            };
        }

        // An independent navigation turn may already have taken the
        // ScriptVm request. Its source can be either reached or interrupted.
        // Wait for that turn to publish the replacement or failure.
        if self.has_in_flight_location_navigation() {
            return DocumentLifecycleObserverOutcome::Pending;
        }
        match page_vm.document_lifecycle_wait_outcome(
            renderer_document_lifecycle_milestone_for_stage(target_stage),
        ) {
            RendererDocumentLifecycleWaitOutcome::Reached(_) => {
                DocumentLifecycleObserverOutcome::Reached
            }
            RendererDocumentLifecycleWaitOutcome::Interrupted(termination) => {
                DocumentLifecycleObserverOutcome::Interrupted(termination)
            }
            RendererDocumentLifecycleWaitOutcome::Pending => {
                classify_pending_document_lifecycle_residence(
                    page_vm.vm().has_pending_location_navigation(),
                    self.pending_phase_one_navigation.is_some(),
                    self.pending_document_lifecycle_turn
                        .as_ref()
                        .is_some_and(|pending| pending.document == document),
                    page_vm.has_blocked_document_replacement_lifecycle_admission(document),
                )
            }
        }
    }

    pub(super) fn prepare_pending_phase_one_navigation_install(
        &self,
        pending: &mut PageVmPendingPhaseOneNavigation,
    ) -> Result<RendererPageToken> {
        pending
            .page_vm_mut()
            .bind_script_execution_control(self.slot.script_execution_control());
        #[cfg(feature = "devtools")]
        pending
            .page_vm_mut()
            .bind_wheel_input_controller(std::rc::Rc::clone(&self.wheel_input));
        let validation = if self.pending_phase_one_navigation.is_some() {
            Err(anyhow!(
                "renderer page already owns a pending phase-one navigation"
            ))
        } else if self.vm.as_ref().is_some_and(PageVm::has_live_script_vm) {
            Err(anyhow!(
                "phase-one-blocked replacement must be installed after the old document context is detached"
            ))
        } else {
            Ok(())
        };
        if let Err(error) = validation {
            Self::reject_pending_phase_one_navigation_state(
                pending,
                format!("Cannot install navigation: {error}"),
            );
            return Err(error);
        }
        let Some(wake_token) = pending.owner_wake_token() else {
            let error = anyhow!("pending phase-one navigation requires an owner wake token");
            Self::reject_pending_phase_one_navigation_state(
                pending,
                format!("Cannot install navigation: {error}"),
            );
            return Err(error);
        };
        Ok(wake_token)
    }

    /// Install a newly created replacement Document while retaining the Page's
    /// stable typed resource source. The replacement PageVm must share the
    /// source carried by its Page runtime environment; no receiver transfer is
    /// part of Document installation.
    pub(in crate::runtime) fn install_new_pending_phase_one_navigation(
        &mut self,
        mut pending: PageVmPendingPhaseOneNavigation,
    ) -> Result<RendererPageToken> {
        let wake_token = self.prepare_pending_phase_one_navigation_install(&mut pending)?;
        pending.attach_committed_response();
        self.retire_document_lifecycle_turn();
        self.pending_phase_one_navigation = Some(pending);
        Ok(wake_token)
    }

    /// Re-park the same phase-one creation runtime after one bounded
    /// phase-one turn. Its typed resource source already lives in the stable
    /// Page runtime environment and must not be replaced.
    pub(super) fn restore_pending_phase_one_navigation(
        &mut self,
        mut pending: PageVmPendingPhaseOneNavigation,
    ) -> Result<RendererPageToken> {
        let wake_token = self.prepare_pending_phase_one_navigation_install(&mut pending)?;
        self.pending_phase_one_navigation = Some(pending);
        Ok(wake_token)
    }

    pub(super) fn install_resumed_phase_one_page_vm(&mut self, mut page_vm: PageVm) {
        debug_assert!(
            self.pending_phase_one_navigation.is_none(),
            "a resumed phase-one PageVm cannot coexist with its consumed residence"
        );
        self.retire_document_lifecycle_turn();
        page_vm.bind_script_execution_control(self.slot.script_execution_control());
        #[cfg(feature = "devtools")]
        page_vm.bind_wheel_input_controller(std::rc::Rc::clone(&self.wheel_input));
        self.vm = Some(page_vm);
    }

    pub(super) fn reject_pending_phase_one_navigation_state(
        pending: &mut PageVmPendingPhaseOneNavigation,
        message: String,
    ) {
        let browser_context_runtime = pending
            .page_vm()
            .runtime_hooks
            .browser_context_runtime
            .clone();
        pending.metadata.reject(&browser_context_runtime, message);
        pending.page_vm_mut().close_for_context_teardown();
    }

    pub(in crate::runtime) fn take_pending_phase_one_navigation(
        &mut self,
    ) -> Result<PageVmPendingPhaseOneNavigation> {
        self.pending_phase_one_navigation
            .take()
            .ok_or_else(|| anyhow!("renderer page has no pending phase-one navigation to resume"))
    }

    pub(super) fn reject_pending_phase_one_navigation_in_place(&mut self, message: &str) {
        let Some(mut pending) = self.pending_phase_one_navigation.take() else {
            return;
        };
        Self::reject_pending_phase_one_navigation_state(&mut pending, message.to_owned());
    }

    /// Reject the committed phase-one navigation and irreversibly transition
    /// this checked-out entry out of the live state.
    pub(in crate::runtime) fn reject_pending_phase_one_navigation(
        mut self,
        message: &str,
    ) -> RetiringPageEntry {
        self.reject_pending_phase_one_navigation_in_place(message);
        RetiringPageEntry::new(self)
    }

    pub(super) fn close_for_context_teardown(&mut self) {
        self.cancel_location_navigation();
        self.retire_document_lifecycle_turn();
        self.reject_pending_phase_one_navigation_in_place(
            "Location navigation was cancelled because its page was retired.",
        );
        if let Some(vm) = self.vm.as_mut() {
            vm.close_for_context_teardown();
        }
    }

    pub(super) fn next_javascript_timer_deadline(&self) -> Option<std::time::Instant> {
        self.page_vm().vm().next_timeout_deadline()
    }
}

pub(super) fn classify_pending_document_lifecycle_residence(
    has_pending_location_navigation: bool,
    has_pending_phase_one_navigation: bool,
    has_exact_document_lifecycle_turn: bool,
    has_blocked_document_replacement_lifecycle_admission: bool,
) -> DocumentLifecycleObserverOutcome {
    if has_pending_location_navigation {
        DocumentLifecycleObserverOutcome::NavigationPending
    } else if has_pending_phase_one_navigation
        || has_exact_document_lifecycle_turn
        || has_blocked_document_replacement_lifecycle_admission
    {
        DocumentLifecycleObserverOutcome::Pending
    } else {
        DocumentLifecycleObserverOutcome::MissingResident
    }
}
