use super::*;

impl PagePreparedOutputs {
    pub(crate) fn from_renderer_window_open_event(
        conn: &CdpConnection,
        owner: &CommandOwnerScope,
        event: RendererPendingWindowOpenEvent,
    ) -> Self {
        Self {
            window_open_events: vec![popup::PagePreparedWindowOpenEvent::new(
                conn.subscribed_page_event_session_ids_for_owner(owner),
                event,
            )],
            ..Self::default()
        }
    }

    pub(crate) fn from_renderer_same_document_navigation(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        page_source: Option<crate::conn::TargetPageResidenceIdentity>,
        navigation: RendererDocumentSourcedSameDocumentNavigation,
    ) -> Self {
        let Some(page_owner) = page_source else {
            return Self::default();
        };
        conn.update_prepared_document_url_for_owner(owner, &page_owner, &navigation);
        Self {
            same_document_navigations: vec![PagePreparedSameDocumentNavigation::new(
                page_owner, navigation,
            )],
            ..Self::default()
        }
    }

    pub(crate) fn from_renderer_child_frame_tree_event(
        conn: &CdpConnection,
        owner: &CommandOwnerScope,
        source_document: RendererDocumentLifecycleIdentity,
        event: ChildFrameTreeEventSnapshot,
    ) -> Self {
        let Some(binding) =
            conn.target_root_document_output_identity_for_owner(owner, source_document)
        else {
            return Self::default();
        };
        let Some((root_frame_id, _, security_origin, secure_context_type)) =
            conn.target_session_owner_frame_tree_identity_for_owner(owner)
        else {
            return Self::default();
        };
        let event = match event {
            ChildFrameTreeEventSnapshot::Attached(attachment) => {
                PagePreparedChildFrameTreeEvent::Attached {
                    frame_id: attachment.frame_id,
                    parent_frame_id: attachment.parent_frame_id.unwrap_or(root_frame_id),
                }
            }
            ChildFrameTreeEventSnapshot::Detached(detachment) => {
                PagePreparedChildFrameTreeEvent::Detached {
                    frame_id: detachment.frame_id,
                }
            }
        };
        let document = PagePreparedChildFrameDocumentActivity::from_parts(
            monotonic_timestamp_seconds(),
            vec![event],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            security_origin,
            secure_context_type,
        );
        Self {
            child_frame_activities: vec![PagePreparedChildFrameActivity::from_document(
                binding, document,
            )],
            ..Self::default()
        }
    }

    pub(crate) fn from_renderer_child_frame_document_opened(
        conn: &CdpConnection,
        owner: &CommandOwnerScope,
        source_document: RendererDocumentLifecycleIdentity,
        mut event: ChildFrameDocumentOpenedSnapshot,
    ) -> Self {
        let Some(binding) =
            conn.target_root_document_output_identity_for_owner(owner, source_document)
        else {
            return Self::default();
        };
        let Some((root_frame_id, _, security_origin, secure_context_type)) =
            conn.target_session_owner_frame_tree_identity_for_owner(owner)
        else {
            return Self::default();
        };
        if event.parent_frame_id.is_none() {
            event.parent_frame_id = Some(root_frame_id);
        }
        let document = PagePreparedChildFrameDocumentActivity::from_parts(
            monotonic_timestamp_seconds(),
            Vec::new(),
            vec![event],
            Vec::new(),
            Vec::new(),
            security_origin,
            secure_context_type,
        );
        Self {
            child_frame_activities: vec![PagePreparedChildFrameActivity::from_document(
                binding, document,
            )],
            ..Self::default()
        }
    }

    pub(crate) fn from_renderer_child_frame_document_network(
        conn: &CdpConnection,
        owner: &CommandOwnerScope,
        source_document: RendererDocumentLifecycleIdentity,
        event: ChildFrameDocumentNetworkActivitySnapshot,
    ) -> Self {
        let Some(binding) =
            conn.target_root_document_output_identity_for_owner(owner, source_document)
        else {
            return Self::default();
        };
        let Some((_, _, security_origin, secure_context_type)) =
            conn.target_session_owner_frame_tree_identity_for_owner(owner)
        else {
            return Self::default();
        };
        let document = PagePreparedChildFrameDocumentActivity::from_parts(
            monotonic_timestamp_seconds(),
            Vec::new(),
            Vec::new(),
            vec![event],
            Vec::new(),
            security_origin,
            secure_context_type,
        );
        Self {
            child_frame_activities: vec![PagePreparedChildFrameActivity::from_document(
                binding, document,
            )],
            ..Self::default()
        }
    }

    pub(crate) fn from_renderer_child_frame_commit(
        conn: &CdpConnection,
        owner: &CommandOwnerScope,
        source_document: RendererDocumentLifecycleIdentity,
        mut event: ChildFrameNavigationSnapshot,
        document_network: Option<ChildFrameDocumentNetworkActivitySnapshot>,
    ) -> Self {
        let Some(binding) =
            conn.target_root_document_output_identity_for_owner(owner, source_document)
        else {
            return Self::default();
        };
        let Some((root_frame_id, _, security_origin, secure_context_type)) =
            conn.target_session_owner_frame_tree_identity_for_owner(owner)
        else {
            return Self::default();
        };
        if event.parent_frame_id.is_none() {
            event.parent_frame_id = Some(root_frame_id);
        }
        let mut document = PagePreparedChildFrameDocumentActivity::from_parts(
            monotonic_timestamp_seconds(),
            Vec::new(),
            Vec::new(),
            document_network.into_iter().collect(),
            Vec::new(),
            security_origin,
            secure_context_type,
        );
        document.commits.push(
            super::child_frame_activity::PagePreparedChildFrameNavigationCommit::from_snapshot(
                event,
            ),
        );
        Self {
            child_frame_activities: vec![PagePreparedChildFrameActivity::from_document(
                binding, document,
            )],
            ..Self::default()
        }
    }

    pub(crate) fn from_renderer_child_frame_load(
        conn: &CdpConnection,
        owner: &CommandOwnerScope,
        source_document: RendererDocumentLifecycleIdentity,
        mut event: ChildFrameNavigationSnapshot,
    ) -> Self {
        let Some(binding) =
            conn.target_root_document_output_identity_for_owner(owner, source_document)
        else {
            return Self::default();
        };
        let Some((root_frame_id, _, security_origin, secure_context_type)) =
            conn.target_session_owner_frame_tree_identity_for_owner(owner)
        else {
            return Self::default();
        };
        if event.parent_frame_id.is_none() {
            event.parent_frame_id = Some(root_frame_id);
        }
        let document = PagePreparedChildFrameDocumentActivity::from_parts(
            monotonic_timestamp_seconds(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![event],
            security_origin,
            secure_context_type,
        );
        Self {
            child_frame_activities: vec![PagePreparedChildFrameActivity::from_document(
                binding, document,
            )],
            ..Self::default()
        }
    }

    pub(super) fn has_child_frame_activity(&self) -> bool {
        !self.child_frame_activities.is_empty()
    }

    pub(super) fn push_child_frame_activity(&mut self, activity: PagePreparedChildFrameActivity) {
        self.child_frame_activities.push(activity);
    }

    pub(crate) fn from_renderer_document_lifecycle_event(
        event: moli_core::page::RendererDocumentLifecycleEvent,
    ) -> Self {
        Self {
            document_lifecycle_events: vec![event],
            ..Default::default()
        }
    }

    pub(crate) fn from_renderer_document_title_change(
        change: RendererDocumentTitleChanged,
    ) -> Self {
        Self {
            document_title_changes: vec![change],
            ..Default::default()
        }
    }

    pub(crate) fn extend(&mut self, other: Self) {
        #[cfg(test)]
        self.javascript_dialogs.extend(other.javascript_dialogs);
        self.window_open_events.extend(other.window_open_events);
        #[cfg(test)]
        self.popup_activations.extend(other.popup_activations);
        self.document_title_changes
            .extend(other.document_title_changes);
        self.document_lifecycle_events
            .extend(other.document_lifecycle_events);
        for activity in other.child_frame_activities {
            self.push_child_frame_activity(activity);
        }
        self.same_document_navigations
            .extend(other.same_document_navigations);
        #[cfg(test)]
        if self.top_level_location_navigation.is_none() {
            self.top_level_location_navigation = other.top_level_location_navigation;
        }
    }

    pub(in crate::domains) fn append_to_window_open_output_sink(
        self,
        sink: &mut (impl ProtocolOutputSink + ?Sized),
    ) {
        if !self.window_open_events.is_empty() {
            sink.push_produced_slot(SLOT_WINDOW_OPEN);
            sink.push_prepared_payload(PagePreparedOutputSlot::from_outputs(self).into());
        }
    }

    pub(in crate::domains) fn append_to_document_lifecycle_output_sink(
        self,
        sink: &mut (impl ProtocolOutputSink + ?Sized),
    ) {
        if !self.document_lifecycle_events.is_empty() {
            sink.push_produced_slot(SLOT_DOCUMENT_LIFECYCLE);
            sink.push_prepared_payload(PagePreparedOutputSlot::from_outputs(self).into());
        }
    }

    pub(in crate::domains) fn append_to_document_title_output_sink(
        self,
        sink: &mut (impl ProtocolOutputSink + ?Sized),
    ) {
        if !self.document_title_changes.is_empty() {
            sink.push_produced_slot(SLOT_DOCUMENT_TITLE_CHANGED);
            sink.push_prepared_payload(PagePreparedOutputSlot::from_outputs(self).into());
        }
    }

    pub(in crate::domains) fn append_to_child_frame_output_sink(
        self,
        sink: &mut (impl ProtocolOutputSink + ?Sized),
    ) {
        if self.has_child_frame_activity() {
            sink.push_produced_slot(SLOT_CHILD_FRAME_ACTIVITY);
            sink.push_prepared_payload(PagePreparedOutputSlot::from_outputs(self).into());
        }
    }

    pub(in crate::domains) fn append_to_same_document_navigation_output_sink(
        self,
        sink: &mut (impl ProtocolOutputSink + ?Sized),
    ) {
        if !self.same_document_navigations.is_empty() {
            sink.push_produced_slot(SLOT_SAME_DOCUMENT_NAVIGATION);
            sink.push_prepared_payload(PagePreparedOutputSlot::from_outputs(self).into());
        }
    }

    #[cfg(test)]
    pub(crate) fn from_javascript_dialogs_for_test(
        page_owner: crate::conn::TargetPageResidenceIdentity,
        source_session_id: Option<&str>,
        dialog_scope: crate::conn::TargetJavaScriptDialogScopeObserver,
        root_frame_id: &str,
        dialogs: Vec<moli_core::page::RendererPendingJavaScriptDialog>,
    ) -> Self {
        Self {
            javascript_dialogs: dialogs
                .into_iter()
                .map(|dialog| {
                    javascript_dialog::capture_for_test(
                        page_owner.clone(),
                        source_session_id,
                        dialog_scope.clone(),
                        root_frame_id,
                        dialog,
                    )
                })
                .collect(),
            window_open_events: Vec::new(),
            popup_activations: Vec::new(),
            document_title_changes: Vec::new(),
            document_lifecycle_events: Vec::new(),
            child_frame_activities: Vec::new(),
            same_document_navigations: Vec::new(),
            top_level_location_navigation: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn from_popup_activations_for_test(
        page_owner: crate::conn::TargetPageResidenceIdentity,
        activations: Vec<moli_core::page::RendererPendingPopupActivation>,
    ) -> Self {
        Self {
            javascript_dialogs: Vec::new(),
            window_open_events: Vec::new(),
            popup_activations: activations
                .into_iter()
                .map(|activation| {
                    popup::PagePreparedPopupActivation::from_renderer_for_test(
                        page_owner.clone(),
                        activation,
                    )
                })
                .collect(),
            document_title_changes: Vec::new(),
            document_lifecycle_events: Vec::new(),
            child_frame_activities: Vec::new(),
            same_document_navigations: Vec::new(),
            top_level_location_navigation: None,
        }
    }

    #[cfg(test)]
    pub(super) fn child_frame_document_activity_for_test() -> PagePreparedChildFrameDocumentActivity
    {
        let mut document = PagePreparedChildFrameDocumentActivity::from_parts(
            12.5,
            vec![PagePreparedChildFrameTreeEvent::Attached {
                frame_id: "CHILD-FRAME-1".to_owned(),
                parent_frame_id: "TID-1".to_owned(),
            }],
            Vec::new(),
            Vec::new(),
            vec![ChildFrameNavigationSnapshot {
                frame_id: "CHILD-FRAME-1".to_owned(),
                parent_frame_id: None,
                loader_id: Some("LOADER-CHILD-FRAME-1".to_owned()),
                name: Some("child-frame".to_owned()),
                url: "https://example.test/child".to_owned(),
                document_open_replacement: false,
                security_origin_inherited: false,
                security_origin_opaque: false,
            }],
            "https://example.test".to_owned(),
            "Secure".to_owned(),
        );
        document.commits = document
            .loads
            .iter()
            .map(|load| load.navigation_commit.clone())
            .collect();
        document
    }

    #[cfg(test)]
    pub(crate) fn from_child_frame_tree_event_for_test(
        binding: crate::conn::TargetRootDocumentProtocolAttachmentIdentity,
        frame_id: String,
        parent_frame_id: Option<String>,
    ) -> Self {
        let event = match parent_frame_id {
            Some(parent_frame_id) => PagePreparedChildFrameTreeEvent::Attached {
                frame_id,
                parent_frame_id,
            },
            None => PagePreparedChildFrameTreeEvent::Detached { frame_id },
        };
        let document = PagePreparedChildFrameDocumentActivity::from_parts(
            12.5,
            vec![event],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            String::new(),
            String::new(),
        );
        Self {
            child_frame_activities: vec![PagePreparedChildFrameActivity::from_document(
                binding, document,
            )],
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn from_child_frame_activity_for_test(
        binding: crate::conn::TargetRootDocumentProtocolAttachmentIdentity,
    ) -> Self {
        let activity = PagePreparedChildFrameActivity::from_document(
            binding,
            Self::child_frame_document_activity_for_test(),
        );
        Self {
            javascript_dialogs: Vec::new(),
            window_open_events: Vec::new(),
            popup_activations: Vec::new(),
            document_title_changes: Vec::new(),
            document_lifecycle_events: Vec::new(),
            child_frame_activities: vec![activity],
            same_document_navigations: Vec::new(),
            top_level_location_navigation: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn from_same_document_navigations_for_test(
        owner: crate::conn::TargetPageResidenceIdentity,
        navigations: Vec<RendererDocumentSourcedSameDocumentNavigation>,
    ) -> Self {
        Self {
            javascript_dialogs: Vec::new(),
            window_open_events: Vec::new(),
            popup_activations: Vec::new(),
            document_title_changes: Vec::new(),
            document_lifecycle_events: Vec::new(),
            child_frame_activities: Vec::new(),
            same_document_navigations: navigations
                .into_iter()
                .map(|navigation| {
                    PagePreparedSameDocumentNavigation::new(owner.clone(), navigation)
                })
                .collect(),
            top_level_location_navigation: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn from_top_level_location_navigation_for_test(
        owner: crate::conn::TargetPageResidenceIdentity,
        navigation: Option<RendererDocumentSourcedTopLevelLocationNavigation>,
    ) -> Self {
        Self {
            javascript_dialogs: Vec::new(),
            window_open_events: Vec::new(),
            popup_activations: Vec::new(),
            document_title_changes: Vec::new(),
            document_lifecycle_events: Vec::new(),
            child_frame_activities: Vec::new(),
            same_document_navigations: Vec::new(),
            top_level_location_navigation: navigation
                .map(|navigation| PagePreparedTopLevelLocationNavigation::new(owner, navigation)),
        }
    }
}

impl PagePreparedOutputSlot {
    pub(crate) fn from_outputs(outputs: PagePreparedOutputs) -> Self {
        Self { outputs }
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.outputs.extend(other.outputs);
    }

    #[cfg(test)]
    pub(super) fn take_javascript_dialogs(
        &mut self,
    ) -> Option<Vec<javascript_dialog::PreparedJavaScriptDialog>> {
        (!self.outputs.javascript_dialogs.is_empty())
            .then(|| std::mem::take(&mut self.outputs.javascript_dialogs))
    }

    #[cfg(test)]
    pub(crate) fn take_popup_activations(
        &mut self,
    ) -> Option<Vec<popup::PagePreparedPopupActivation>> {
        (!self.outputs.popup_activations.is_empty())
            .then(|| std::mem::take(&mut self.outputs.popup_activations))
    }

    pub(crate) fn take_window_open_events(
        &mut self,
    ) -> Option<Vec<popup::PagePreparedWindowOpenEvent>> {
        (!self.outputs.window_open_events.is_empty())
            .then(|| std::mem::take(&mut self.outputs.window_open_events))
    }

    pub(crate) fn take_document_lifecycle_events(
        &mut self,
    ) -> Option<Vec<RendererDocumentLifecycleEvent>> {
        (!self.outputs.document_lifecycle_events.is_empty())
            .then(|| std::mem::take(&mut self.outputs.document_lifecycle_events))
    }

    pub(super) fn take_document_title_changes(
        &mut self,
    ) -> Option<Vec<RendererDocumentTitleChanged>> {
        (!self.outputs.document_title_changes.is_empty())
            .then(|| std::mem::take(&mut self.outputs.document_title_changes))
    }

    pub(crate) fn take_child_frame_activity(
        &mut self,
    ) -> Option<Vec<PagePreparedChildFrameActivity>> {
        (!self.outputs.child_frame_activities.is_empty())
            .then(|| std::mem::take(&mut self.outputs.child_frame_activities))
    }

    pub(super) fn take_same_document_navigations(
        &mut self,
    ) -> Option<Vec<PagePreparedSameDocumentNavigation>> {
        (!self.outputs.same_document_navigations.is_empty())
            .then(|| std::mem::take(&mut self.outputs.same_document_navigations))
    }

    #[cfg(test)]
    pub(super) fn take_top_level_location_navigation(
        &mut self,
    ) -> Option<PagePreparedTopLevelLocationNavigation> {
        self.outputs.top_level_location_navigation.take()
    }
}

pub(in crate::domains) fn project_page_output_finite(
    output: ProtocolOutputSlot,
    conn: &mut CdpConnection,
    context: &mut ProtocolOutputProjectionContext<'_>,
    prepared_outputs: &mut ProtocolOutputPayloads,
) {
    let owner = context.owner().clone();
    match output {
        ProtocolOutputSlot::DocumentLifecycle => {
            if let Some(renderer_events) = prepared_outputs
                .page_mut()
                .and_then(PagePreparedOutputSlot::take_document_lifecycle_events)
            {
                let output = super::project_renderer_document_lifecycle_background_events(
                    conn,
                    &owner,
                    renderer_events,
                );
                context.command.protocol_events_mut().extend(output);
            }
        }
        ProtocolOutputSlot::DocumentTitleChanged => {
            if let Some(changes) = prepared_outputs
                .page_mut()
                .and_then(PagePreparedOutputSlot::take_document_title_changes)
            {
                let mut events = Vec::new();
                for change in changes {
                    if conn
                        .apply_renderer_document_title_for_owner(&owner, &change)
                        .unwrap_or(false)
                    {
                        crate::domains::target::emit_target_info_changed_for_owner_background_event(
                            conn,
                            &mut events,
                            &owner,
                        );
                    }
                }
                context.command.protocol_events_mut().extend(events);
            }
        }
        #[cfg(test)]
        ProtocolOutputSlot::JavascriptDialog => {
            emit_javascript_dialog_activity_background_events(
                conn,
                context.command.protocol_events_mut(),
                prepared_outputs,
            );
        }
        ProtocolOutputSlot::WindowOpen => {
            if let Some(events) = prepared_outputs
                .page_mut()
                .and_then(PagePreparedOutputSlot::take_window_open_events)
            {
                let mut protocol_events = Vec::new();
                popup::emit_window_open_events(&mut protocol_events, events);
                context
                    .command
                    .protocol_events_mut()
                    .extend(protocol_events);
            }
        }
        ProtocolOutputSlot::ChildFrameActivity => {
            if let Some(activities) = prepared_outputs
                .page_mut()
                .and_then(PagePreparedOutputSlot::take_child_frame_activity)
            {
                let mut events = Vec::new();
                for activity in activities {
                    emit_prepared_child_frame_activity(conn, &mut events, activity, None);
                }
                context.command.protocol_events_mut().extend(events);
            }
        }
        #[cfg(test)]
        ProtocolOutputSlot::TopLevelLocationNavigation => {
            publish_prepared_top_level_navigation_owner_action(
                conn,
                &owner,
                prepared_outputs,
                context.renderer_source,
            );
        }
        ProtocolOutputSlot::SameDocumentNavigation => {
            let mut events = Vec::new();
            emit_same_document_navigation_activity_background_events(
                conn,
                &mut events,
                &owner,
                prepared_outputs,
            );
            context.command.protocol_events_mut().extend(events);
        }
        _ => unreachable!("only Page output families use this projector"),
    }
}
