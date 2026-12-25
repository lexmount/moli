use super::super::child_documents::ChildInitialEmptyDocumentInit;
use super::*;
use crate::document_script_scheduler::FrameDocumentClassicScriptSchedulerWork;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// Own the loading prohibition without borrowing the host across author JS.
/// Counts preserve outer prohibitions when nested retirement exits first.
#[must_use]
pub(crate) struct SubframeLoadingDisabler {
    state: Rc<RefCell<HashMap<DomHandle, usize>>>,
    documents: Vec<DomHandle>,
}

impl Drop for SubframeLoadingDisabler {
    fn drop(&mut self) {
        let mut state = self.state.borrow_mut();
        for document in &self.documents {
            let count = state
                .get_mut(document)
                .expect("a loading disabler must retain its registered Document");
            *count -= 1;
            if *count == 0 {
                state.remove(document);
            }
        }
    }
}

/// Identity captured before author callbacks. The DOM handle can be reused by
/// a newly attached browsing context while the old Window is being canceled.
struct ChildWindowRetirement {
    handle: DomHandle,
    frame_id: String,
    local_window: Option<crate::frame_owner_model::LocalWindowId>,
}

impl PageScriptHost {
    /// Stop every outgoing Document in this subtree from admitting another
    /// browsing context before cancellation dispatches author callbacks.
    pub(crate) fn disable_subframe_loading_for_document_subtree(
        &self,
        document: DomHandle,
    ) -> SubframeLoadingDisabler {
        let mut documents = HashSet::new();
        let mut pending = vec![document];
        while let Some(document) = pending.pop() {
            if !documents.insert(document) {
                continue;
            }
            let mut children = Vec::new();
            self.collect_child_browsing_context_host_handles(document, &mut children);
            for child in children {
                if let Some(document) = self.child_browsing_context_document_handle(child) {
                    pending.push(document);
                }
            }
        }
        let documents = documents.into_iter().collect::<Vec<_>>();
        let state = self.subframe_loading_disabled_documents.clone();
        for document in &documents {
            *state.borrow_mut().entry(*document).or_default() += 1;
        }
        SubframeLoadingDisabler { state, documents }
    }

    fn retire_child_history(
        &mut self,
        handle: DomHandle,
        entry: &ChildBrowsingContextEntry,
        fallback: ChildHistoryRetirement,
    ) {
        let Some(binding) = self
            .session_histories
            .unbind(super::super::OwnerDispatchScope::Child(handle))
        else {
            return;
        };
        let history = self.session_histories.get_mut(binding.popup);
        if entry.retirement.unwrap_or(fallback) == ChildHistoryRetirement::Preserve {
            history.detach(binding.context);
            return;
        }
        let removed = history.remove_child_history(binding.context);
        let position = history.position();
        let root = binding.popup.map_or(
            super::super::OwnerDispatchScope::Top,
            super::super::OwnerDispatchScope::LightweightPopup,
        );
        if let Some(identity) = &entry.history_identity {
            self.nested_history_store(root).remove(identity);
        }
        self.remember_nested_histories(root);
        if removed.is_empty() {
            return;
        }
        self.update_history_delta_positions_after_removal(binding.popup, &removed);
        // Only lightweight popups share this host with their opener. A CDP
        // popup Page has its own host and publishes through its main history.
        if binding.popup.is_none() {
            // Pruning only changes the joint timeline. No surviving root URL
            // needs to be rewritten, even when the current step is removed.
            self.record_session_history_update(moli_page_types::SessionHistoryUpdate {
                position,
                update: moli_page_types::SessionHistoryUpdateKind::RemoveChildSteps {
                    indices: removed.iter().map(|step| step.index).collect(),
                },
                root_url: self.document_url().to_string(),
                root_entry_steps: Vec::new(),
            });
        }
    }

    fn remove_inactive_child_browsing_context_entry(&mut self, handle: DomHandle) {
        // A refresh or registry sweep may run while an outgoing Document
        // temporarily prohibits loading its children.
        let retirement = if self.child_frame_loading_disabled_for_document(handle)
            || self.child_frame_loading_disabled_by_loader(handle)
        {
            ChildHistoryRetirement::Preserve
        } else {
            ChildHistoryRetirement::Discard
        };
        self.remove_child_browsing_context_entry(handle, retirement);
    }

    fn remove_child_browsing_context_entry(
        &mut self,
        handle: DomHandle,
        fallback: ChildHistoryRetirement,
    ) -> Option<ChildBrowsingContextEntry> {
        self.clear_focused_window(
            super::super::PendingWindowMessageEndpoint::ChildWindow(handle),
            None,
        );
        self.history_update_limits
            .remove(super::super::OwnerDispatchScope::Child(handle));
        let entry = self.child_browsing_contexts.shift_remove(&handle)?;
        self.retire_child_history(handle, &entry, fallback);
        self.document_layout_state
            .borrow_mut()
            .retire_frame_viewport(handle);
        Some(entry)
    }

    pub(crate) fn clear_child_browsing_context_current_document(
        &mut self,
        handle: DomHandle,
    ) -> Option<crate::frame_owner_model::FrameDocumentOwnerTransition> {
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.clear_current_document_loader_id();
            entry.clear_document_internal_ancestor_origins();
        }
        let transition = self.frame_owner_store.detach_current_child_document(handle);
        let retired_owner = transition.and_then(|item| item.retired_owner());
        self.remove_child_browsing_context_current_document_storage(handle, retired_owner);
        transition
    }

    pub(crate) fn take_pending_child_document_owner_retirements(
        &mut self,
    ) -> Vec<crate::frame_owner_model::FrameDocumentOwnerTransition> {
        self.frame_owner_store
            .take_pending_document_owner_retirements()
    }

    pub(in crate::native_bridge::context_host) fn retire_child_document_external_state(
        &mut self,
        handle: DomHandle,
        retired_owner: crate::frame_owner_model::FrameDocumentTaskOwner,
        document_handle: DomHandle,
    ) {
        self.retire_child_document_custom_elements(document_handle);
        #[cfg(feature = "devtools")]
        self.retire_wheel_scroll_targets(crate::native_bridge::WindowDocumentOwner::Frame(
            retired_owner,
        ));
        self.retire_embedded_document_fonts(document_handle);
        self.retire_document_layout_publication(document_handle, retired_owner);
        self.retire_rendering_document(crate::native_bridge::WindowDocumentOwner::Frame(
            retired_owner,
        ));
        self.retire_web_mcp_document(crate::native_bridge::WindowDocumentOwner::Frame(
            retired_owner,
        ));
        // Discarding a child Document releases its leases before another
        // same-turn query can snapshot the shared lock manager. Realm handle
        // destruction may be deferred, but the locks must not outlive it.
        self.retire_web_locks_execution_context_owner(
            super::super::WindowExecutionContextOwner::Frame(retired_owner.local_window_id),
        );
        self.claimed_child_histories.remove(&document_handle);
        let loader = self.retire_document_resource_loader(
            crate::native_bridge::WindowDocumentOwner::Frame(retired_owner),
        );
        unsafe { &mut *self.document_runtime }.retire_document_stylesheets(
            document_handle,
            loader.map(|loader| loader.identity().value()),
        );
        self.cancel_document_visual_subresource_fetches(retired_owner);
        self.retire_image_state_for_document(document_handle);
        self.cancel_pending_media_loads_for_document(document_handle);
        self.cancel_pending_text_track_loads_for_document(document_handle);
        self.detach_child_contexts_for_retired_document(document_handle);
        self.clear_document_render_blockers(document_handle);
        self.clear_document_expect_links(document_handle);
        self.cancel_child_document_script_work_for_owner(handle, retired_owner);
        self.retire_child_frame_realm_materialization_request(handle, retired_owner);
        self.note_style_subtree_context_change(document_handle);
        self.retire_document_popovers(document_handle);
        self.dom_host_mut()
            .mark_subtree_disconnected_preserving_owner_document(document_handle);
        // The retired child realm exposes no further rendered style surface.
        // Drop its heavyweight Stylist/source state after disconnecting the DOM;
        // the global retirement-generation barrier keeps stale
        // CSSStyleDeclaration wrappers invalid without retaining the world.
        self.style_engine
            .retire_document_style_world(document_handle);
        self.document_layout_state
            .borrow_mut()
            .latest_layout
            .embedded
            .remove(&document_handle);
    }

    fn remove_child_browsing_context_current_document_storage(
        &mut self,
        handle: DomHandle,
        retired_owner: Option<crate::frame_owner_model::FrameDocumentTaskOwner>,
    ) -> Option<DomHandle> {
        let document_handle = self
            .child_browsing_context_document_handles
            .remove(&handle)?;
        if let Some(owner) = retired_owner {
            self.retire_child_document_external_state(handle, owner, document_handle);
            return Some(document_handle);
        }
        self.retire_child_document_custom_elements(document_handle);
        self.retire_image_state_for_document(document_handle);
        self.cancel_pending_media_loads_for_document(document_handle);
        self.cancel_pending_text_track_loads_for_document(document_handle);
        self.detach_child_contexts_for_retired_document(document_handle);
        self.cancel_child_classic_document_script_work(handle);
        self.note_style_subtree_context_change(document_handle);
        self.retire_document_popovers(document_handle);
        self.clear_document_render_blockers(document_handle);
        self.clear_document_expect_links(document_handle);
        self.dom_host_mut()
            .mark_subtree_disconnected_preserving_owner_document(document_handle);
        self.style_engine
            .retire_document_style_world(document_handle);
        self.document_layout_state
            .borrow_mut()
            .latest_layout
            .embedded
            .remove(&document_handle);
        Some(document_handle)
    }

    pub(in crate::native_bridge::context_host) fn child_browsing_context_is_retiring(
        &self,
        handle: DomHandle,
    ) -> bool {
        self.child_browsing_contexts
            .get(&handle)
            .is_some_and(|entry| entry.retirement.is_some())
    }

    fn refresh_child_browsing_context(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        navigation_attribute_changed: bool,
    ) -> Option<FrameDocumentClassicScriptSchedulerWork> {
        // Reinsertion from a cancellation or unload handler creates a new
        // Window. Dismiss a prepared sibling before installing its successor.
        if let Some(history) = self
            .child_browsing_contexts
            .get(&handle)
            .and_then(|entry| entry.retirement)
        {
            Self::retire_child_browsing_context_subtree(scope, self, handle, history);
        }
        if self.refresh_invalid_object_resource_selection(scope, handle) {
            return None;
        }
        self.refresh_embedded_content_csp_admission(scope, handle);
        self.refresh_embedded_image_resource(scope, handle);
        match self.child_browsing_context_bootstrap_for_handle(handle) {
            Some(attribute_bootstrap) => {
                self.object_fallback_bootstraps.remove(&handle);
                // Rediscovery, identity changes and updates to the parent's
                // base URL must not resolve a lazy iframe's src a second time.
                let attribute_bootstrap = if !navigation_attribute_changed
                    && let Some(entry) = self.child_browsing_contexts.get(&handle)
                    && entry.loading != ChildFrameLoading::Eager
                {
                    entry.attribute_bootstrap().clone()
                } else {
                    attribute_bootstrap
                };
                if self
                    .child_browsing_contexts
                    .get(&handle)
                    .is_some_and(|entry| {
                        entry.attribute_bootstrap_changed(&attribute_bootstrap)
                            && entry.has_pending_javascript_url_navigation()
                    })
                    && self.child_frame_attribute_bootstrap_repeats_ancestor(
                        handle,
                        &attribute_bootstrap,
                    )
                {
                    // Rejecting a recursive replacement must not leave the
                    // superseded attribute script queued for execution.
                    self.cancel_child_browsing_context_attribute_navigation(handle);
                }
                let existing = self.child_browsing_contexts.get(&handle).cloned();
                let is_new = existing.is_none();
                let history_identity = existing
                    .as_ref()
                    .and_then(|entry| entry.history_identity.clone())
                    .or_else(|| self.child_history_identity(scope, handle));
                let restored_history = if is_new {
                    history_identity
                        .as_ref()
                        .and_then(|identity| self.child_history_for_restoration(handle, identity))
                } else {
                    None
                };
                // Initial about:blank completes the iframe's newly created
                // Document in place, even when an ancestor is also blank.
                let dispatches_initial_iframe_load = is_new
                    && restored_history.is_none()
                    && self.dom_host().is_html_element_named(handle, "iframe")
                    && child_browsing_context_bootstrap_is_initial_about_blank(
                        &attribute_bootstrap,
                    );
                let ignored_attribute_bootstrap = (existing.as_ref().is_some_and(|entry| {
                    entry.ignored_attribute_bootstrap.as_ref() == Some(&attribute_bootstrap)
                }) || (!dispatches_initial_iframe_load
                    && self.child_frame_attribute_bootstrap_repeats_ancestor(
                        handle,
                        &attribute_bootstrap,
                    )))
                .then(|| attribute_bootstrap.clone());
                let same_document_attribute_bootstrap = (!is_new
                    && ignored_attribute_bootstrap.is_none()
                    && self.dom_host().is_html_element_named(handle, "iframe")
                    && (existing.as_ref().is_some_and(|entry| {
                        entry.same_document_attribute_bootstrap.as_ref()
                            == Some(&attribute_bootstrap)
                    }) || Self::child_browsing_context_bootstrap_url(&attribute_bootstrap)
                        .is_some_and(|url| {
                            self.child_frame_attribute_navigation_is_same_document(handle, &url)
                        })))
                .then(|| attribute_bootstrap.clone());
                let attribute_bootstrap = if ignored_attribute_bootstrap.is_some()
                    || same_document_attribute_bootstrap.is_some()
                {
                    existing
                        .as_ref()
                        .map_or(ChildBrowsingContextBootstrap::AboutBlank, |entry| {
                            entry.attribute_bootstrap().clone()
                        })
                } else {
                    attribute_bootstrap
                };
                let initial_attribute_navigation_ignored =
                    is_new && ignored_attribute_bootstrap.is_some();
                // Setting srcdoc navigates even if its markup is unchanged. Rediscovering
                // the same frame or refreshing its name must keep the live Document.
                let is_srcdoc = matches!(
                    attribute_bootstrap,
                    ChildBrowsingContextBootstrap::Srcdoc { .. }
                );
                let attribute_bootstrap_changed = existing.as_ref().is_some_and(|entry| {
                    (navigation_attribute_changed
                        && (is_srcdoc || self.should_defer_iframe_navigation(handle))
                        && ignored_attribute_bootstrap.is_none()
                        && same_document_attribute_bootstrap.is_none())
                        || entry.attribute_bootstrap_changed(&attribute_bootstrap)
                });
                // Keep an existing document while hidden. Rediscovery starts
                // the latest requested navigation once the owner has a box.
                if (is_new || attribute_bootstrap_changed)
                    && self.embedded_document_owner_is_undisplayed(handle)
                {
                    return None;
                }
                let frame_id = existing
                    .as_ref()
                    .map(|entry| entry.frame_id().to_owned())
                    .unwrap_or_else(|| self.next_child_browsing_context_frame_id());
                let live_bootstrap = existing
                    .as_ref()
                    .map(|entry| entry.live_bootstrap())
                    .unwrap_or_else(|| {
                        Self::child_browsing_context_initial_live_bootstrap(&attribute_bootstrap)
                    });
                let srcdoc_attribute_changed = attribute_bootstrap_changed && is_srcdoc;
                let attribute_pushes_history = srcdoc_attribute_changed
                    && Self::child_browsing_context_navigation_entry_url(&attribute_bootstrap)
                        .is_some_and(|url| {
                            !self.child_frame_attribute_navigation_replaces_current_entry(
                                handle, &url,
                            )
                        });
                let javascript_attribute_target = matches!(
                    &attribute_bootstrap,
                    ChildBrowsingContextBootstrap::Url(url) if url.scheme() == "javascript"
                );
                let navigation_entry_seed = if javascript_attribute_target
                    && (is_new || attribute_bootstrap_changed)
                {
                    // Script evaluation does not navigate to the javascript:
                    // URL. Only a string completion can replace the active
                    // entry, retaining its URL and key.
                    existing
                        .as_ref()
                        .map(|entry| entry.committed_navigation_entry_seed())
                        .unwrap_or_else(|| {
                            Self::child_browsing_context_single_entry_seed(&live_bootstrap)
                        })
                } else if attribute_bootstrap_changed {
                    let mut seed = existing
                        .as_ref()
                        .map(|entry| {
                            if srcdoc_attribute_changed {
                                entry.committed_navigation_entry_seed()
                            } else {
                                entry.navigation_entry_seed()
                            }
                        })
                        .unwrap_or_else(|| {
                            Self::child_browsing_context_single_entry_seed(&live_bootstrap)
                        });
                    if let Some(url) =
                        Self::child_browsing_context_navigation_entry_url(&attribute_bootstrap)
                    {
                        if attribute_pushes_history {
                            Self::apply_child_browsing_context_navigation_to_entry_seed(
                                &mut seed,
                                &url,
                                moli_page_types::NavigationSourceDocument::from_initial_empty(
                                    existing.is_none()
                                        || self.child_current_document_is_initial_empty(handle),
                                ),
                            );
                        } else {
                            // Srcdoc inherits its creator's origin. URL-origin
                            // comparison alone treats about:srcdoc as opaque
                            // and would lose a same-origin replacement's key.
                            let replacement_key = (srcdoc_attribute_changed
                                && self.child_frame_attribute_initiator_has_same_origin(handle)
                                && !self
                                    .child_browsing_context_sandbox_policy_from_owner(handle)
                                    .forces_opaque_origin)
                                .then(|| {
                                    seed.entries
                                        .iter()
                                        .find(|entry| entry.history_index == seed.current_index)
                                        .map(|entry| entry.key.clone())
                                })
                                .flatten();
                            Self::replace_child_browsing_context_navigation_in_entry_seed(
                                &mut seed,
                                &url,
                                moli_page_types::NavigationSourceDocument::from_initial_empty(
                                    existing.is_none()
                                        || self.child_current_document_is_initial_empty(handle),
                                ),
                            );
                            if let Some(key) = replacement_key {
                                if let Some(entry) = seed
                                    .entries
                                    .iter_mut()
                                    .find(|entry| entry.history_index == seed.current_index)
                                {
                                    entry.key = key.clone();
                                }
                                if let Some(activation) = seed.activation.as_mut() {
                                    activation.entry.key = key;
                                }
                            }
                        }
                    }
                    seed
                } else {
                    existing
                        .as_ref()
                        .map(|entry| entry.navigation_entry_seed())
                        .unwrap_or_else(|| {
                            Self::child_browsing_context_single_entry_seed(&attribute_bootstrap)
                        })
                };
                let committed_navigation_entry_seed = if is_new {
                    // The target entry is planned when a frame owner with a
                    // non-blank navigation attribute is discovered, but its
                    // live Document is still the synchronous initial empty
                    // document. Keep the committed projection pinned to that
                    // actual Document until NavigationCommit installs the
                    // fetched/srcdoc target. Otherwise a pending iframe can
                    // expose the target URL together with the old complete
                    // about:blank Document.
                    Self::child_browsing_context_single_entry_seed(&live_bootstrap)
                } else if attribute_bootstrap_changed {
                    existing
                        .as_ref()
                        .map(|entry| entry.committed_navigation_entry_seed())
                        .unwrap_or_else(|| {
                            Self::child_browsing_context_single_entry_seed(&live_bootstrap)
                        })
                } else {
                    existing
                        .as_ref()
                        .map(|entry| entry.committed_navigation_entry_seed())
                        .unwrap_or_else(|| navigation_entry_seed.clone())
                };
                let performance_time_origin = if is_new {
                    ChildPerformanceTimeOrigin::now()
                } else {
                    existing
                        .as_ref()
                        .map(|entry| entry.performance_time_origin())
                        .unwrap_or_else(ChildPerformanceTimeOrigin::now)
                };
                let cached_snapshot = existing.as_ref().and_then(|entry| entry.cached_snapshot());
                let initial_empty_policy_container = is_new
                    .then(|| self.initial_child_about_blank_policy_container_from_parent(handle));
                let existing_document_policy = existing
                    .as_ref()
                    .map(|entry| entry.document_policy_container_snapshot());
                // The owner element's `name` attribute seeds the navigable target name only
                // when the child navigable is created. Preserve later `window.name` writes
                // across ordinary DOM-to-runtime record refreshes.
                let name = existing
                    .as_ref()
                    .map(|entry| entry.name.clone())
                    .unwrap_or_else(|| self.dom_host().get_attribute(handle, "name"))
                    .filter(|value| !value.is_empty());
                let id = self.dom_host().get_attribute(handle, "id");
                let credentialless = self
                    .dom_host()
                    .get_attribute(handle, "credentialless")
                    .is_some();
                let sandbox_policy_from_owner =
                    self.child_browsing_context_sandbox_policy_from_owner(handle);
                let ancestor_origins_referrer_policy_snapshot =
                    if is_new || attribute_bootstrap_changed {
                        self.child_ancestor_origins_referrer_policy_from_owner_attribute(handle)
                    } else {
                        existing
                            .as_ref()
                            .map(|entry| entry.ancestor_origins_referrer_policy_snapshot())
                            .unwrap_or_default()
                    };
                let document_internal_ancestor_origins = existing
                    .as_ref()
                    .map(|entry| entry.document_internal_ancestor_origins())
                    .unwrap_or_default();
                let document_credentialless = if is_new {
                    self.child_browsing_context_document_credentialless_for_owner(
                        handle,
                        credentialless,
                    )
                } else {
                    existing_document_policy
                        .as_ref()
                        .map(|policy| policy.credentialless)
                        .unwrap_or_else(|| {
                            self.child_browsing_context_document_credentialless_for_owner(
                                handle,
                                credentialless,
                            )
                        })
                };
                let credentialless_storage_nonce = if attribute_bootstrap_changed || is_new {
                    self.child_document_credentialless_storage_nonce(document_credentialless)
                } else {
                    existing_document_policy
                        .as_ref()
                        .and_then(|policy| policy.credentialless_storage_nonce)
                        .or_else(|| {
                            self.child_document_credentialless_storage_nonce(
                                document_credentialless,
                            )
                        })
                };
                let parent_frame_id = self.child_browsing_context_parent_frame_id(handle);
                let frame_identity_changed = self
                    .frame_owner_store
                    .frame_id_for_child_handle(handle)
                    .is_some_and(|current| current.0.as_str() != frame_id);
                self.frame_owner_store.ensure_child_frame(
                    handle,
                    frame_id.clone(),
                    parent_frame_id.clone(),
                );
                self.apply_pending_parent_descendant_completions();
                self.rebind_active_child_frame_load_to_parent(handle);
                if is_new {
                    self.queue_child_frame_attachment_event(ChildFrameAttachmentSnapshot {
                        frame_id: frame_id.clone(),
                        parent_frame_id: parent_frame_id.clone(),
                    });
                }
                let initial_about_blank_document_is_complete = is_new
                    && !initial_attribute_navigation_ignored
                    && restored_history.is_none()
                    && child_browsing_context_bootstrap_is_initial_about_blank(
                        &attribute_bootstrap,
                    );
                let initial_navigation_uses_initial_empty_load = is_new
                    && restored_history.is_none()
                    && child_browsing_context_bootstrap_uses_initial_empty_load(
                        &attribute_bootstrap,
                    );
                let pending_attribute_bootstrap_commit = !initial_attribute_navigation_ignored
                    && ChildBrowsingContextEntry::pending_attribute_bootstrap_commit_for_refresh(
                        existing.as_ref(),
                        is_new,
                        attribute_bootstrap_changed,
                        initial_about_blank_document_is_complete,
                    );
                let loading = if !is_new && !attribute_bootstrap_changed {
                    existing
                        .as_ref()
                        .map(|entry| entry.loading)
                        .unwrap_or_default()
                } else if pending_attribute_bootstrap_commit
                    && restored_history.is_none()
                    && self.should_defer_iframe_navigation(handle)
                {
                    ChildFrameLoading::Deferred
                } else {
                    ChildFrameLoading::Eager
                };
                let pending_attribute_navigation = if !pending_attribute_bootstrap_commit {
                    None
                } else if !is_new && !attribute_bootstrap_changed {
                    existing
                        .as_ref()
                        .and_then(|entry| entry.pending_attribute_navigation.clone())
                } else {
                    let target_url =
                        Self::child_browsing_context_bootstrap_url(&attribute_bootstrap)
                            .unwrap_or_else(|| self.document_url_for_child_context(handle));
                    let initiator = self.owner_dispatch_scope_for_node(handle);
                    let blob_resource = self.capture_child_blob_resource(&target_url, initiator);
                    let document_url = self
                        .dom_host()
                        .owner_document_handle(handle)
                        .map(|document| self.document_url_for_handle(document));
                    let timing_initiator =
                        crate::context_bootstrap::ResourceTimingInitiator::capture_window(
                            scope,
                            self,
                            document_url.as_ref(),
                        );
                    Some(PendingChildAttributeNavigation {
                        navigation_start: (std::time::Instant::now(), std::time::SystemTime::now()),
                        target_snapshot: self
                            .snapshot_child_navigation_target(handle, &target_url)
                            .with_resource_timing_initiator(timing_initiator),
                        blob_resource,
                    })
                };
                let pending_attribute_permissions_policy =
                    pending_attribute_bootstrap_commit.then(|| {
                        self.child_browsing_context_permissions_policy_for_navigation(
                            handle,
                            &attribute_bootstrap,
                        )
                    });
                let creator_document_url = self.document_url_for_child_context(handle);
                let refresh_policy_source = if is_new {
                    initial_empty_policy_container.as_ref()
                } else if attribute_bootstrap_changed {
                    cached_snapshot
                        .as_ref()
                        .map(|snapshot| &snapshot.policy_container)
                } else {
                    existing_document_policy.as_ref()
                };
                // The internal initial empty Document starts with the creator
                // URL. A later explicit about:blank navigation must run that
                // URL through Referrer Policy even though it sends no request.
                let document_referrer = if !is_new
                    && attribute_bootstrap_changed
                    && let ChildBrowsingContextBootstrap::Url(target) = &attribute_bootstrap
                    && target.as_str() == "about:blank"
                {
                    let creator_policy =
                        self.initial_child_about_blank_policy_container_from_parent(handle);
                    moli_fetch::referrer_value(
                        &creator_document_url,
                        target,
                        None,
                        creator_policy.referrer_policy.as_deref(),
                    )
                    .unwrap_or_default()
                } else if attribute_bootstrap_changed || is_new {
                    creator_document_url.to_string()
                } else {
                    refresh_policy_source
                        .map(|policy| policy.document_referrer.clone())
                        .unwrap_or_else(|| creator_document_url.to_string())
                };
                let document_policy_container = ChildDocumentPolicyContainer {
                    document_referrer,
                    referrer_policy: refresh_policy_source
                        .and_then(|policy| policy.referrer_policy.clone()),
                    cross_origin_embedder_policy: refresh_policy_source
                        .map(|policy| policy.cross_origin_embedder_policy)
                        .unwrap_or_default(),
                    cross_origin_embedder_policy_report_only: refresh_policy_source
                        .map(|policy| policy.cross_origin_embedder_policy_report_only)
                        .unwrap_or_default(),
                    document_isolation_policy: refresh_policy_source
                        .map(|policy| policy.document_isolation_policy)
                        .unwrap_or_default(),
                    cross_origin_isolated: refresh_policy_source
                        .is_some_and(|policy| policy.cross_origin_isolated),
                    coop_coep_isolation: refresh_policy_source
                        .is_some_and(|policy| policy.coop_coep_isolation),
                    document_content_security_policies: refresh_policy_source
                        .map(|policy| policy.document_content_security_policies.clone())
                        .unwrap_or_default(),
                    credentialless: document_credentialless,
                    credentialless_storage_nonce,
                    sandbox: if attribute_bootstrap_changed || is_new {
                        refresh_policy_source
                            .map(|policy| {
                                policy.sandbox.with_response_content_security_policy(
                                    sandbox_policy_from_owner,
                                )
                            })
                            .unwrap_or(sandbox_policy_from_owner)
                    } else {
                        refresh_policy_source
                            .map(|policy| policy.sandbox)
                            .unwrap_or(sandbox_policy_from_owner)
                    },
                    response_content_security_policies: refresh_policy_source
                        .map(|policy| policy.response_content_security_policies.clone())
                        .unwrap_or_default(),
                    response_content_security_report_only_policies: refresh_policy_source
                        .map(|policy| {
                            policy
                                .response_content_security_report_only_policies
                                .clone()
                        })
                        .unwrap_or_default(),
                    content_security_reporting_endpoints: refresh_policy_source
                        .map(|policy| policy.content_security_reporting_endpoints.clone())
                        .unwrap_or_default(),
                    inherited_meta_content_security_policies: refresh_policy_source
                        .map(|policy| policy.inherited_meta_content_security_policies.clone())
                        .unwrap_or_default(),
                    content_security_policy_self_url: refresh_policy_source
                        .and_then(|policy| policy.content_security_policy_self_url.clone()),
                    required_content_security_policy: refresh_policy_source
                        .and_then(|policy| policy.required_content_security_policy.clone()),
                    permissions_policy: if is_new {
                        // The synchronous initial about:blank Document is
                        // already subject to the iframe's container policy.
                        // Use its live inherited origin, not a pending target
                        // navigation's origin, when applying the allowlist.
                        self.child_browsing_context_permissions_policy_for_navigation(
                            handle,
                            &live_bootstrap,
                        )
                    } else {
                        refresh_policy_source
                            .map(|policy| policy.permissions_policy.clone())
                            .unwrap_or_default()
                    },
                };
                let initial_empty_document_init: Option<ChildInitialEmptyDocumentInit> = is_new
                    .then(|| {
                        let document_url =
                            Self::child_browsing_context_bootstrap_url(&live_bootstrap)
                                .filter(moli_url::is_about_blank)
                                .expect("an initial live child bootstrap must match about:blank");
                        self.capture_child_initial_empty_document_init(
                            handle,
                            document_url,
                            document_policy_container.clone(),
                        )
                    });
                let pending_javascript_initiator_origin = if is_new || attribute_bootstrap_changed {
                    match &attribute_bootstrap {
                        ChildBrowsingContextBootstrap::Url(url) if url.scheme() == "javascript" => {
                            self.owner_dispatch_scope_for_node(handle)
                                .and_then(|source| {
                                    self.window_access_origin_for_dispatch_scope(source)
                                })
                        }
                        _ => None,
                    }
                } else {
                    existing
                        .as_ref()
                        .and_then(|entry| entry.pending_javascript_initiator_origin())
                };
                self.child_browsing_contexts.insert(
                    handle,
                    ChildBrowsingContextEntry {
                        frame_id,
                        pending_download_policy: existing
                            .as_ref()
                            .and_then(|entry| entry.pending_download_policy),
                        retirement: None,
                        history_identity,
                        restoring_history: existing
                            .as_ref()
                            .is_some_and(|entry| entry.restoring_history),
                        restored_history_positions: existing
                            .as_ref()
                            .and_then(|entry| entry.restored_history_positions.clone()),
                        current_document_loader_id: existing.as_ref().and_then(|entry| {
                            entry.current_document_loader_id().map(ToOwned::to_owned)
                        }),
                        name,
                        id: id.filter(|value| !value.is_empty()),
                        attribute_bootstrap,
                        ignored_attribute_bootstrap,
                        same_document_attribute_bootstrap,
                        loading,
                        pending_attribute_navigation,
                        pending_javascript_initiator_origin,
                        pending_live_navigation: existing.as_ref().and_then(|entry| {
                            entry.pending_live_navigation_for_refresh(attribute_bootstrap_changed)
                        }),
                        pending_live_navigation_reflects_window_state: existing
                            .as_ref()
                            .is_some_and(|entry| {
                                entry.pending_live_navigation_reflects_window_state_for_refresh(
                                    attribute_bootstrap_changed,
                                )
                            }),
                        live_bootstrap,
                        navigation_entry_seed,
                        committed_navigation_entry_seed,
                        cached_snapshot,
                        local_history: existing
                            .as_ref()
                            .map(|entry| entry.local_history.clone())
                            .unwrap_or_default(),
                        document_policy_container,
                        can_navigate_top_without_user_gesture: existing
                            .as_ref()
                            .is_some_and(|entry| entry.can_navigate_top_without_user_gesture),
                        document_internal_ancestor_origins,
                        ancestor_origins_referrer_policy_snapshot,
                        completed_frame_owner_resource_timing: existing.as_ref().and_then(
                            |entry| {
                                entry.completed_frame_owner_resource_timing_for_refresh(
                                    attribute_bootstrap_changed,
                                )
                            },
                        ),
                        performance_time_origin,
                        pending_stylesheet_resource_timing: existing
                            .as_ref()
                            .map(|entry| entry.pending_stylesheet_resource_timing.clone())
                            .unwrap_or_default(),
                        pending_document_load_id: existing.as_ref().and_then(|entry| {
                            entry.pending_document_load_id_for_refresh(attribute_bootstrap_changed)
                        }),
                        classic_script_document_state: existing
                            .as_ref()
                            .map(|entry| entry.classic_script_document_state.clone())
                            .unwrap_or_default(),
                        // Navigation attributes do not replace the current Document.
                        // Keep its domain through unload or a cancelled navigation;
                        // committing the new Document resets this state.
                        document_domain_override: existing
                            .as_ref()
                            .map(|entry| entry.document_domain_override.clone())
                            .unwrap_or_default(),
                        credentialless,
                        service_worker_client_id: existing
                            .as_ref()
                            .and_then(|entry| entry.service_worker_client_id()),
                        pending_service_worker_client_navigation: existing
                            .as_ref()
                            .and_then(|entry| entry.pending_service_worker_client_navigation()),
                    },
                );
                if is_new || attribute_bootstrap_changed || frame_identity_changed {
                    self.note_child_frame_load_started_for_parent(handle);
                }
                if attribute_bootstrap_changed {
                    let _ = self.replace_child_navigation_load(handle);
                }
                if attribute_bootstrap_changed {
                    self.reject_replaced_service_worker_child_client_navigation(
                        handle,
                        "The navigation was canceled.".to_owned(),
                    );
                }
                if is_new {
                    self.cancel_child_meta_refresh_navigation(handle);
                    self.disconnect_shared_worker_clients_for_child_context(handle);
                    self.clear_custom_element_registry_associations_for_child_context(handle);
                    self.clear_child_browsing_context_current_document(handle);
                    // A hidden frame has no placement in either parent snapshot, so
                    // an incremental publication may skip frame geometry entirely.
                    if self.layout_policy.is_realtime() {
                        let surface = self.viewport_surface().unwrap_or_default();
                        self.document_layout_state
                            .borrow_mut()
                            .initialize_frame_viewport(handle, surface.device_pixel_ratio as f32);
                    }
                    let initialization = self.initialize_child_frame_with_initial_empty_document(
                        handle,
                        initial_empty_document_init.expect(
                            "new child frame refresh must capture initial-empty init inputs",
                        ),
                    );
                    if initial_about_blank_document_is_complete
                        || initial_navigation_uses_initial_empty_load
                    {
                        self.publish_child_frame_navigation_commit(handle, None);
                        // Document-start scripts and bindings also observe a
                        // committed initial about:blank. Run their setup via
                        // the ordinary Page-owned realm task.
                        if !self.stored_document_start_scripts.is_empty()
                            || !self.stored_runtime_bindings.is_empty()
                        {
                            self.request_child_frame_realm_materialization(handle);
                        }
                    }
                    if initial_about_blank_document_is_complete {
                        let _ = self.dispatch_ready_child_initial_empty_load_synchronously(
                            scope,
                            initialization.suppressed_load_delivery,
                        );
                    } else if initial_attribute_navigation_ignored
                        || loading == ChildFrameLoading::Deferred
                        || !initial_navigation_uses_initial_empty_load
                    {
                        let suppressed = self.suppress_ready_child_initial_empty_load(
                            initialization.suppressed_load_delivery,
                        );
                        assert!(
                            suppressed,
                            "a pending child navigation must consume the initial-empty load delivery"
                        );
                    }
                    if !self
                        .child_browsing_contexts
                        .get(&handle)
                        .is_some_and(|entry| entry.pending_attribute_bootstrap_commit())
                    {
                        self.register_or_update_service_worker_child_client(handle);
                    }
                }
                if let Some(policy) = pending_attribute_permissions_policy
                    && let Some(entry) = self.child_browsing_contexts.get_mut(&handle)
                {
                    entry.set_document_permissions_policy(policy);
                }
                if let Some(restored) = restored_history {
                    self.restore_child_history_after_initial_empty(scope, handle, restored);
                }
                if attribute_bootstrap_changed {
                    self.cancel_child_meta_refresh_navigation(handle);
                }
                if is_new || attribute_bootstrap_changed {
                    if let Some(url) = self.child_frame_attribute_bootstrap_url(handle)
                        && self
                            .child_browsing_contexts
                            .get(&handle)
                            .is_some_and(|entry| entry.pending_attribute_bootstrap_commit())
                        && !self.allows_child_frame_attribute_navigation_by_csp(scope, handle, &url)
                        && let Some(navigation_load) = self.ensure_child_navigation_load(handle)
                    {
                        self.cancel_child_javascript_url_navigation_without_execution(
                            handle,
                            navigation_load,
                        );
                    }
                    if self
                        .child_browsing_contexts
                        .get(&handle)
                        .is_some_and(|entry| entry.pending_attribute_bootstrap_commit())
                    {
                        if loading != ChildFrameLoading::Deferred {
                            self.queue_child_browsing_context_navigation_commit(handle);
                        }
                    } else if !initial_about_blank_document_is_complete {
                        let _ = self.queue_child_document_complete_lifecycle_if_ready(handle);
                    }
                }
                None
            }
            None => {
                self.cancel_child_meta_refresh_navigation(handle);
                self.clear_pending_child_document_loads_for_handle(handle);
                self.unregister_service_worker_child_client(handle);
                self.clear_child_browsing_context_current_document(handle);
                self.remove_inactive_child_browsing_context_entry(handle);
                self.detach_child_frame_owner_and_wake_parent(handle);
                self.clear_live_child_window_proxy_records(handle);
                self.clear_child_window_event_listeners(handle);
                self.close_broadcast_channels_for_child_context(handle);
                self.disconnect_shared_worker_clients_for_child_context(handle);
                self.child_web_storage_opaque_context_nonces.remove(&handle);
                self.retire_current_child_navigation_commit_task(handle);
                self.cancel_child_document_script_work(handle);
                None
            }
        }
    }

    pub(crate) fn cancel_child_browsing_context_attribute_navigation(&mut self, handle: DomHandle) {
        let Some(attribute_bootstrap) = self.child_browsing_context_bootstrap_for_handle(handle)
        else {
            return;
        };
        if !self.clear_child_browsing_context_pending_navigation(handle) {
            return;
        }
        let Some(entry) = self.child_browsing_contexts.get_mut(&handle) else {
            return;
        };
        entry.replace_attribute_bootstrap(attribute_bootstrap);
        entry.clear_pending_document_load();
        self.retire_current_child_navigation_commit_task(handle);
        self.cancel_child_document_script_work(handle);
        let navigation_load = self.current_child_navigation_load(handle);
        if let Some(navigation_load) = navigation_load {
            let _ =
                self.finish_child_frame_navigation_without_load_dispatch(handle, navigation_load);
        }
        self.clear_pending_child_document_loads_for_handle(handle);
    }

    fn child_browsing_context_subtree_ready_work(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        root: DomHandle,
    ) -> (bool, Vec<FrameDocumentClassicScriptSchedulerWork>) {
        let mut handles = Vec::new();
        self.collect_child_browsing_context_host_handles(root, &mut handles);
        if handles.is_empty() {
            return (false, Vec::new());
        }
        let ready_work = handles
            .into_iter()
            .filter_map(|handle| self.refresh_child_browsing_context(scope, handle, false))
            .collect();
        (true, ready_work)
    }

    pub(crate) fn sync_child_browsing_context_subtree_into_ready_work(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        root: DomHandle,
    ) -> Vec<FrameDocumentClassicScriptSchedulerWork> {
        self.child_browsing_context_subtree_ready_work(scope, root)
            .1
    }

    pub(crate) fn sync_child_browsing_context_subtree(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        root: DomHandle,
    ) -> bool {
        let (had_handles, ready_work) = self.child_browsing_context_subtree_ready_work(scope, root);
        for work in ready_work {
            self.push_child_document_script_ready_input(work);
        }
        had_handles
    }

    fn detach_child_contexts_for_retired_document(&mut self, document: DomHandle) {
        let mut handles = Vec::new();
        self.collect_child_browsing_context_host_handles(document, &mut handles);
        // Navigation preserves these steps. On DOM removal the parent already
        // owns pruning the entire subtree, including detached descendants.
        self.drop_child_browsing_context_handles(&handles, ChildHistoryRetirement::Preserve);
    }

    pub(crate) fn moving_into_disconnecting_subtree(&self, parent: DomHandle) -> bool {
        self.disconnecting_frame_roots.iter().any(|&root| {
            self.dom_host()
                .is_host_including_inclusive_ancestor(root, parent)
        })
    }

    /// An intercepted navigation may synchronously move more frames into the
    /// outgoing subtree. Keep the DOM intact until the callbacks have run.
    pub(crate) fn cancel_interceptions_before_tree_removal(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        root: DomHandle,
    ) -> bool {
        let host = unsafe { &*host_ptr };
        if host.child_browsing_contexts.is_empty() || !host.dom_host().is_connected(root) {
            return false;
        }
        let handles = host
            .dom_host()
            .child_browsing_context_host_candidate_handles_in_subtree_in_document_order(root);
        let mut canceled = false;
        for handle in handles {
            let host = unsafe { &mut *host_ptr };
            // A previous handler may have moved this frame out of the subtree.
            if canceled
                && !host
                    .dom_host()
                    .is_host_including_inclusive_ancestor(root, handle)
            {
                continue;
            }
            let Some(window) = host.child_window_proxy_records.live_window(scope, handle) else {
                continue;
            };
            let Some(context) = window.get_creation_context(scope) else {
                continue;
            };
            host.disconnecting_frame_roots.push(root);
            let scope = &mut v8::ContextScope::new(scope, context);
            canceled |=
                crate::context_bootstrap::cancel_interception_before_frame_removal(scope, window);
            let removed = unsafe { &mut *host_ptr }.disconnecting_frame_roots.pop();
            debug_assert_eq!(removed, Some(root));
        }
        canceled
    }

    /// Removing a frame owner from the DOM destroys its nested history.
    pub(crate) fn drop_child_browsing_context_subtree_with_window_realm(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        root: DomHandle,
    ) {
        Self::retire_child_browsing_context_subtree(
            scope,
            host_ptr,
            root,
            ChildHistoryRetirement::Discard,
        );
    }

    /// The outgoing Document may still be reached by history traversal.
    pub(crate) fn retire_child_browsing_contexts_for_navigation(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        document: DomHandle,
    ) {
        Self::retire_child_browsing_context_subtree(
            scope,
            host_ptr,
            document,
            ChildHistoryRetirement::Preserve,
        );
    }

    /// Orchestrate synchronous cancellation without borrowing the host across
    /// author JS. Callers must also release their host borrow before entering.
    fn retire_child_browsing_context_subtree(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        root: DomHandle,
        history: ChildHistoryRetirement,
    ) {
        let (retirements, _subframe_loading_disablers) = {
            let host = unsafe { &mut *host_ptr };
            let mut handles = Vec::new();
            host.collect_child_browsing_context_host_handles(root, &mut handles);
            let mut retirements = Vec::new();
            let mut disablers = Vec::new();
            // Mark the whole batch before the first callback: a handler for A
            // can reattach B before B reaches its own cancellation boundary.
            for handle in handles {
                host.cancel_embedded_image_resource(handle);
                host.embedded_content_csp_admissions.remove(&handle);
                let Some(entry) = host.child_browsing_contexts.get_mut(&handle) else {
                    continue;
                };
                // A sibling may be prepared by the outer batch but not yet
                // dismissed. Its Document's unload claim prevents repetition
                // during self-removal; preparation must not skip its events.
                if entry.retirement != Some(ChildHistoryRetirement::Discard) {
                    entry.retirement = Some(history);
                }
                let frame_id = entry.frame_id.clone();
                let owner = host.current_child_document_task_owner(handle);
                let retirement = ChildWindowRetirement {
                    handle,
                    frame_id,
                    local_window: owner.map(|owner| owner.local_window_id),
                };
                if let Some(document) = host.child_browsing_context_document_handle(handle) {
                    disablers.push(host.disable_subframe_loading_for_document_subtree(document));
                }
                host.prepare_child_window_retirement(handle);
                if let Some(owner) = owner {
                    host.clear_service_worker_controllers_for_window(
                        scope,
                        crate::native_bridge::WindowDocumentOwner::Frame(owner),
                    );
                }
                let window = host.child_window_proxy_records.live_window(scope, handle);
                retirements.push((retirement, window));
            }
            (retirements, disablers)
        };
        for (retirement, window) in retirements {
            // Chromium dismisses a removed child before destroying its realm.
            // Settle the captured old Window even if an earlier callback has
            // already replaced it. Looking up by handle here would cancel its
            // successor, or leave the old Window's promises pending forever.
            if let Some(window) = window
                && let Some(context) = window.get_creation_context(scope)
            {
                let scope = &mut v8::ContextScope::new(scope, context);
                crate::context_bootstrap::inform_about_canceled_navigation_for_window(
                    scope,
                    window,
                    crate::context_bootstrap::NavigationCancellationReason::LocalWindowRetirement,
                );
            }
            if unsafe { &*host_ptr }.child_window_retirement_is_current(&retirement) {
                Self::dispatch_child_document_tree_unload_without_beforeunload(
                    scope,
                    host_ptr,
                    retirement.handle,
                    false,
                );
            }
            if unsafe { &*host_ptr }.child_window_retirement_is_current(&retirement) {
                crate::context_bootstrap::finish_joint_history_without_document_commit(
                    scope,
                    host_ptr,
                    super::super::OwnerDispatchScope::Child(retirement.handle),
                );
            }
            if let Some(local_window) = retirement.local_window {
                Self::retire_window_xhr_instances_for_owner(
                    scope,
                    host_ptr,
                    super::super::WindowExecutionContextOwner::Frame(local_window),
                );
            }
            let host = unsafe { &mut *host_ptr };
            if host.child_window_retirement_is_current(&retirement) {
                host.drop_child_browsing_context_handles(&[retirement.handle], history);
            }
        }
    }

    fn child_window_retirement_is_current(&self, retirement: &ChildWindowRetirement) -> bool {
        self.child_browsing_contexts
            .get(&retirement.handle)
            .is_some_and(|entry| entry.frame_id == retirement.frame_id)
            && self
                .current_child_document_task_owner(retirement.handle)
                .map(|owner| owner.local_window_id)
                == retirement.local_window
    }

    fn prepare_child_window_retirement(&mut self, handle: DomHandle) {
        if let Some(owner) = self.current_child_document_task_owner(handle) {
            self.pending_history_traversal_admissions.retire_owner(
                super::super::WindowExecutionContextOwner::Frame(owner.local_window_id),
            );
        }
        self.cancel_child_meta_refresh_navigation(handle);
        self.clear_pending_child_document_loads_for_handle(handle);
        self.retire_current_child_navigation_commit_task(handle);
        self.unregister_service_worker_child_client(handle);
    }

    pub(in crate::native_bridge::context_host) fn enter_object_fallback_state(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) {
        let Some(attribute_bootstrap) = self
            .child_browsing_contexts
            .get(&handle)
            .map(|entry| entry.attribute_bootstrap().clone())
        else {
            return;
        };
        Self::drop_child_browsing_context_subtree_with_window_realm(scope, self, handle);
        if self.child_browsing_context_host_is_object_element(handle)
            && self
                .child_browsing_context_bootstrap_for_handle(handle)
                .as_ref()
                == Some(&attribute_bootstrap)
        {
            self.object_fallback_bootstraps
                .insert(handle, attribute_bootstrap);
        }
    }

    /// Callers must specify how to retire unmarked frames. Use `Discard` for
    /// DOM removal and `Preserve` for descendants of a retiring Document.
    /// A mark recorded before author callbacks takes precedence on reentry.
    fn drop_child_browsing_context_handles(
        &mut self,
        handles: &[DomHandle],
        history: ChildHistoryRetirement,
    ) {
        for &handle in handles {
            self.cancel_object_resource_selection(handle);
            self.cancel_embedded_image_resource(handle);
            self.object_fallback_bootstraps.remove(&handle);
            self.embedded_content_csp_admissions.remove(&handle);
            let frame_id = self
                .child_browsing_contexts
                .get(&handle)
                .map(|entry| entry.frame_id().to_owned());
            #[cfg(test)]
            if let Some(frame_id) = frame_id.as_deref() {
                self.completed_child_browsing_context_loads
                    .retain(|load| load.frame_id != frame_id);
            }
            self.prepare_child_window_retirement(handle);
            self.clear_child_parser_classic_runner_for_current_document(handle);
            let removed = self
                .remove_child_browsing_context_entry(handle, history)
                .is_some();
            // Publish the parent removal before retiring its document can
            // recursively remove nested Frames. The core can then revoke and
            // describe the complete subtree from its captured FrameIndex.
            if removed && let Some(frame_id) = frame_id {
                self.queue_child_frame_detachment_event(frame_id);
            }
            self.clear_child_browsing_context_current_document(handle);
            self.detach_child_frame_owner_and_wake_parent(handle);
            self.clear_live_child_window_proxy_records(handle);
            self.clear_child_window_event_listeners(handle);
            self.close_broadcast_channels_for_child_context(handle);
            self.disconnect_shared_worker_clients_for_child_context(handle);
            self.child_web_storage_opaque_context_nonces.remove(&handle);
        }
    }

    pub(crate) fn drop_child_browsing_contexts_moved_into_own_document_subtree(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        root: DomHandle,
    ) {
        let handles = {
            let host = unsafe { &*host_ptr };
            let mut handles = Vec::new();
            host.collect_child_browsing_context_host_handles(root, &mut handles);
            handles
        };
        for handle in handles {
            let should_drop = {
                let host = unsafe { &*host_ptr };
                host.dom_host()
                    .owner_document_handle(handle)
                    .is_some_and(|document| {
                        host.child_browsing_context_host_is_ancestor_of_document(handle, document)
                    })
            };
            if should_drop {
                Self::drop_child_browsing_context_subtree_with_window_realm(
                    scope, host_ptr, handle,
                );
            }
        }
    }

    pub(crate) fn resync_child_browsing_contexts(&mut self, scope: &mut v8::PinScope<'_, '_>) {
        let ready_work = self.resync_child_browsing_contexts_into_ready_work(scope);
        for work in ready_work {
            self.push_child_document_script_ready_input(work);
        }
    }

    pub(crate) fn resync_child_browsing_contexts_into_ready_work(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Vec<FrameDocumentClassicScriptSchedulerWork> {
        self.dom_host()
            .compact_child_browsing_context_host_candidates();
        let handles = self
            .dom_host()
            .child_browsing_context_host_candidate_handles()
            .into_iter()
            .filter(|handle| {
                self.is_child_browsing_context_host_handle(*handle)
                    && self.child_browsing_context_host_is_active(*handle)
            })
            .collect::<Vec<_>>();
        let mut handles = handles;
        for popup_id in self.open_lightweight_popup_ids() {
            if let Some(document_handle) = self.lightweight_popup_document_handle(popup_id) {
                self.collect_child_browsing_context_host_handles(document_handle, &mut handles);
            }
        }
        handles.retain(|handle| {
            self.is_child_browsing_context_host_handle(*handle)
                && self.child_browsing_context_host_is_active(*handle)
        });
        let live_handles = handles.iter().copied().collect::<HashSet<_>>();
        self.retain_live_object_resource_selections(&live_handles);
        let stale_meta_refresh_handles = self
            .child_meta_refresh_navigations
            .keys()
            .copied()
            .filter(|handle| !live_handles.contains(handle))
            .collect::<Vec<_>>();
        for handle in stale_meta_refresh_handles {
            self.cancel_child_meta_refresh_navigation(handle);
        }
        let stale_shared_worker_client_handles = self
            .child_shared_worker_client_owner_ids
            .keys()
            .copied()
            .filter(|handle| !live_handles.contains(handle))
            .collect::<Vec<_>>();
        for handle in stale_shared_worker_client_handles {
            self.disconnect_shared_worker_clients_for_child_context(handle);
        }
        // Freeze outermost removals while parent ownership is still known.
        // Retiring their documents below can recursively clear nested entries.
        let stale_frame_ids = self
            .child_browsing_contexts
            .iter()
            .filter(|(handle, _)| !live_handles.contains(handle))
            .map(|(_, entry)| entry.frame_id().to_owned())
            .collect::<std::collections::HashSet<_>>();
        let detached_roots = self
            .child_browsing_contexts
            .iter()
            .filter(|(handle, _)| !live_handles.contains(handle))
            .filter(|(handle, _)| {
                self.child_browsing_context_parent_frame_id(**handle)
                    .is_none_or(|parent| !stale_frame_ids.contains(&parent))
            })
            .map(|(_, entry)| entry.frame_id().to_owned())
            .collect::<Vec<_>>();
        for frame_id in detached_roots {
            self.queue_child_frame_detachment_event(frame_id);
        }
        let stale_document_handles = self
            .child_browsing_context_document_handles
            .keys()
            .copied()
            .filter(|handle| !live_handles.contains(handle))
            .collect::<Vec<_>>();
        for handle in stale_document_handles {
            self.clear_child_browsing_context_current_document(handle);
        }
        let stale_child_context_handles = self
            .child_browsing_contexts
            .keys()
            .copied()
            .filter(|handle| !live_handles.contains(handle))
            .collect::<Vec<_>>();
        for &handle in &stale_child_context_handles {
            self.clear_child_parser_classic_runner_for_current_document(handle);
            self.detach_child_frame_owner_and_wake_parent(handle);
        }
        for handle in stale_child_context_handles {
            self.remove_inactive_child_browsing_context_entry(handle);
        }
        self.object_fallback_bootstraps
            .retain(|handle, _| live_handles.contains(handle));
        self.retain_live_child_window_proxy_records(&live_handles);
        self.child_browsing_context_document_handles
            .retain(|handle, _| live_handles.contains(handle));
        self.compact_child_custom_element_registries();
        self.clear_child_window_listeners_matching(|child| !live_handles.contains(&child));
        self.child_web_storage_opaque_context_nonces
            .retain(|handle, _| live_handles.contains(handle));
        self.pending_child_document_navigations
            .retain(|_, pending| live_handles.contains(&pending.target.child_handle()));
        live_handles
            .iter()
            .copied()
            .filter_map(|handle| self.refresh_child_browsing_context(scope, handle, false))
            .collect()
    }

    pub(crate) fn refresh_child_browsing_context_and_queue_ready_work(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        navigation_attribute_changed: bool,
    ) {
        if let Some(work) =
            self.refresh_child_browsing_context(scope, handle, navigation_attribute_changed)
        {
            self.push_child_document_script_ready_input(work);
        }
    }
}

fn child_browsing_context_bootstrap_is_initial_about_blank(
    bootstrap: &ChildBrowsingContextBootstrap,
) -> bool {
    matches!(bootstrap, ChildBrowsingContextBootstrap::AboutBlank)
        || matches!(
            bootstrap,
            ChildBrowsingContextBootstrap::Url(url) if moli_url::is_about_blank(url)
        )
}

fn child_browsing_context_bootstrap_uses_initial_empty_load(
    bootstrap: &ChildBrowsingContextBootstrap,
) -> bool {
    matches!(
        bootstrap,
        ChildBrowsingContextBootstrap::Url(url)
            if moli_url::is_about_blank(url) || url.scheme() == "javascript"
    )
}
