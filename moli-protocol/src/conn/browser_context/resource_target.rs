use crate::conn::{
    CdpConnection, CdpSessionRoute, CommandOwnerScope, PageTargetHost, TargetRuntimeSlot,
    state::{TargetFetchOwner, WorkerResourceState},
};
use moli_core::{
    network::ResourceInterceptionPolicy,
    page::{PendingPageCommand, RendererPageRequestPolicyUpdate, SubresourceInterceptionClasses},
    runtime::NavigationEngine,
};
use moli_page_types::DevToolsSessionKey;

enum ResourceTargetRoute<'a> {
    Page {
        target_id: Option<&'a str>,
        session_key: &'a DevToolsSessionKey,
    },
    SharedWorker(&'a str),
    DedicatedWorker(&'a str),
    ServiceWorker(&'a str),
}

impl<'a> ResourceTargetRoute<'a> {
    fn from_session(route: &'a CdpSessionRoute) -> Option<Self> {
        Some(match route {
            CdpSessionRoute::Browser | CdpSessionRoute::BrowserContext { .. } => Self::Page {
                target_id: None,
                session_key: &DevToolsSessionKey::Primary,
            },
            CdpSessionRoute::PageTarget {
                target_id,
                session_key,
                ..
            } => Self::Page {
                target_id: Some(target_id),
                session_key,
            },
            CdpSessionRoute::SharedWorkerTarget { target_id, .. } => Self::SharedWorker(target_id),
            CdpSessionRoute::DedicatedWorkerTarget { target_id, .. } => {
                Self::DedicatedWorker(target_id)
            }
            CdpSessionRoute::ServiceWorkerTarget { target_id, .. } => {
                Self::ServiceWorker(target_id)
            }
            CdpSessionRoute::TabTarget { .. } => return None,
        })
    }
}

pub(super) struct ResourceTargetStateRef<'a> {
    pub(super) browser_context_id: &'a str,
    pub(super) target_id: &'a str,
    pub(super) fetch_owner: &'a TargetFetchOwner,
    pub(super) runtime_slot: &'a TargetRuntimeSlot,
    pub(super) is_worker: bool,
}

enum ResourceTargetPolicy<'a> {
    Page {
        navigation_engine: Option<&'a NavigationEngine>,
        session_key: DevToolsSessionKey,
    },
    Worker(Option<&'a ResourceInterceptionPolicy>),
}

/// Borrowed resource state for the target resolved by the command route.
/// Page-only capabilities stay on the Page owner.
pub(super) struct ResourceTargetStateMut<'a> {
    pub(super) browser_context_id: &'a str,
    pub(super) target_id: &'a str,
    pub(super) command_session_id: Option<String>,
    pub(super) fetch_owner: &'a mut TargetFetchOwner,
    pub(super) runtime_slot: &'a mut TargetRuntimeSlot,
    policy: ResourceTargetPolicy<'a>,
}

impl<'a> ResourceTargetStateMut<'a> {
    pub(super) fn for_page(
        browser_context_id: &'a str,
        target: &'a mut PageTargetHost,
        session_key: DevToolsSessionKey,
    ) -> Self {
        let (target_id, fetch_owner, runtime_slot, navigation_engine) = target.resource_parts_mut();
        Self {
            browser_context_id,
            target_id,
            command_session_id: None,
            fetch_owner,
            runtime_slot,
            policy: ResourceTargetPolicy::Page {
                navigation_engine,
                session_key,
            },
        }
    }

    fn for_worker(
        browser_context_id: &'a str,
        target_id: &'a str,
        resources: &'a mut WorkerResourceState,
    ) -> Self {
        Self {
            browser_context_id,
            target_id,
            command_session_id: None,
            fetch_owner: &mut resources.fetch_owner,
            runtime_slot: &mut resources.runtime_slot,
            policy: ResourceTargetPolicy::Worker(resources.interception_policy.as_ref()),
        }
    }

    pub(super) fn is_worker(&self) -> bool {
        matches!(self.policy, ResourceTargetPolicy::Worker(_))
    }

    pub(super) fn runtime_slot_for_command(&mut self) -> &mut TargetRuntimeSlot {
        if let ResourceTargetPolicy::Page { session_key, .. } = &self.policy
            && let Some(page) = self.runtime_slot.loaded_page_mut()
        {
            page.set_renderer_devtools_command_session_id(
                session_key.wire_session_id().map(str::to_owned),
            );
        }
        self.runtime_slot
    }

    pub(super) fn into_runtime_slot_for_command(mut self) -> &'a mut TargetRuntimeSlot {
        self.runtime_slot_for_command();
        self.runtime_slot
    }

    pub(super) fn start_fetch_policy_update(
        &self,
        classes: SubresourceInterceptionClasses,
    ) -> anyhow::Result<Option<PendingPageCommand>> {
        match self.policy {
            ResourceTargetPolicy::Page {
                navigation_engine, ..
            } => self.runtime_slot.start_page_policy_update(
                navigation_engine,
                RendererPageRequestPolicyUpdate::FetchInterception { classes },
            ),
            ResourceTargetPolicy::Worker(policy) => {
                if let Some(policy) = policy {
                    policy.set_interception(classes);
                }
                Ok(None)
            }
        }
    }
}

impl CdpConnection {
    pub(crate) fn native_network_request_id(
        &mut self,
        handle: moli_core::page::SubresourceNetworkRequestHandle,
    ) -> String {
        self.network_request_id_allocator
            .request_id_for_native(handle)
    }

    pub(crate) fn ingest_worker_network_output(
        &mut self,
        owner: &CommandOwnerScope,
        item: &moli_core::page::ScriptNetworkOutputItem,
    ) -> Option<crate::domains::network::PendingNetworkBacklogDeliverySnapshot> {
        let mut allocator = std::mem::take(&mut self.network_request_id_allocator);
        let delivery = self
            .resource_target_state_mut_for_owner(owner)
            .filter(|target| target.is_worker())
            .map(|target| {
                target
                    .runtime_slot
                    .ingest_worker_network_output(item, &mut allocator)
            });
        self.network_request_id_allocator = allocator;
        delivery
    }

    pub(super) fn resource_target_state_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<ResourceTargetStateRef<'_>> {
        let resolved = owner.route_for_lookup(&self.target_control)?;
        let route = ResourceTargetRoute::from_session(resolved)?;
        let context = match resolved.browser_context_id() {
            Some(id) => self.browser_context_by_id(id)?,
            None => self.browser_context.as_ref()?,
        };
        let (target_id, resources) = match route {
            ResourceTargetRoute::Page { target_id, .. } => {
                let id = target_id.or_else(|| context.active_target_id())?;
                let target = context.page_target(id)?;
                return Some(ResourceTargetStateRef {
                    browser_context_id: &context.id,
                    target_id: target.target_id(),
                    fetch_owner: &target.fetch_owner,
                    runtime_slot: &target.runtime_slot,
                    is_worker: false,
                });
            }
            ResourceTargetRoute::ServiceWorker(id) => {
                let target = context.service_worker_target(id)?;
                (&target.target_id, &target.resources)
            }
            ResourceTargetRoute::SharedWorker(id) => {
                let target = context.shared_worker_target(id)?;
                (&target.target_id, &target.resources)
            }
            ResourceTargetRoute::DedicatedWorker(id) => {
                let target = context.dedicated_worker_target(id)?;
                (&target.target_id, &target.resources)
            }
        };
        Some(ResourceTargetStateRef {
            browser_context_id: &context.id,
            target_id,
            fetch_owner: &resources.fetch_owner,
            runtime_slot: &resources.runtime_slot,
            is_worker: true,
        })
    }

    /// Native resources belong to the target, independently of attached sessions.
    pub(crate) fn document_resource_owner_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<CommandOwnerScope> {
        let target = self.resource_target_state_for_owner(owner)?;
        if target.is_worker {
            return None;
        }
        Some(CommandOwnerScope::for_route(CdpSessionRoute::PageTarget {
            browser_context_id: target.browser_context_id.to_owned(),
            target_id: target.target_id.to_owned(),
            session_key: DevToolsSessionKey::Primary,
        }))
    }

    pub(crate) fn owner_has_worker_resource_target(&self, owner: &CommandOwnerScope) -> bool {
        self.resource_target_state_for_owner(owner)
            .is_some_and(|target| target.is_worker)
    }

    pub(super) fn resource_target_state_mut_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Option<ResourceTargetStateMut<'_>> {
        let resolved = owner.route_for_lookup(&self.target_control)?;
        let route = ResourceTargetRoute::from_session(resolved)?;
        let context = match resolved.browser_context_id() {
            Some(id) => super::lookup::find_browser_context_mut(
                self.browser_context.as_mut(),
                &mut self.inactive_browser_contexts,
                id,
            )?,
            None => self.browser_context.as_mut()?,
        };
        let mut target = match route {
            ResourceTargetRoute::Page {
                target_id,
                session_key,
            } => {
                let page = match target_id {
                    Some(id) => context.page_targets.get_mut(id)?,
                    None => context.page_targets.active_mut()?,
                };
                ResourceTargetStateMut::for_page(&context.id, page, session_key.clone())
            }
            ResourceTargetRoute::ServiceWorker(target_id) => {
                let target = context
                    .service_worker_targets
                    .values_mut()
                    .find(|target| target.target_id == target_id)?;
                ResourceTargetStateMut::for_worker(
                    &context.id,
                    &target.target_id,
                    &mut target.resources,
                )
            }
            ResourceTargetRoute::SharedWorker(target_id) => {
                let target = context
                    .shared_worker_targets
                    .values_mut()
                    .find(|target| target.target_id == target_id)?;
                ResourceTargetStateMut::for_worker(
                    &context.id,
                    &target.target_id,
                    &mut target.resources,
                )
            }
            ResourceTargetRoute::DedicatedWorker(target_id) => {
                let target = context
                    .dedicated_worker_targets
                    .values_mut()
                    .find(|target| target.target_id == target_id)?;
                ResourceTargetStateMut::for_worker(
                    &context.id,
                    &target.inner.target_id,
                    &mut target.inner.resources,
                )
            }
        };
        target.command_session_id = owner.session_id().map(str::to_owned);
        Some(target)
    }

    pub(super) fn resource_target_state_mut(
        &mut self,
        session: Option<&str>,
    ) -> Option<ResourceTargetStateMut<'_>> {
        let owner = CommandOwnerScope::capture(self, session);
        self.resource_target_state_mut_for_owner(&owner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn::{BrowserContext, SharedWorkerTargetState};
    use moli_core::RendererOwnerLocalHostId;
    use moli_shared_worker::SharedWorkerInstanceId;

    #[test]
    fn attached_resource_edit_preserves_the_inactive_page_and_session() {
        let mut conn = CdpConnection::default();
        conn.install_browser_context_fixture_for_test(BrowserContext::new_with_page_for_test(
            "BID-active",
            "TID-active",
        ));
        let mut other = BrowserContext::new_with_page_for_test("BID-other", "TID-other");
        other.attach_active_session("SID-primary");
        assert!(other.assign_attached_session_to_target("TID-other", "SID-secondary".to_owned()));
        conn.push_inactive_browser_context_fixture_for_test(other);

        let live = CommandOwnerScope::for_session("SID-secondary");
        let captured = CommandOwnerScope::for_route(live.resolve_route(&conn).unwrap());
        for owner in [&live, &captured] {
            let target = conn.resource_target_state_mut_for_owner(owner).unwrap();
            assert_eq!(target.browser_context_id, "BID-other");
            assert_eq!(target.target_id, "TID-other");
            assert_eq!(target.command_session_id.as_deref(), owner.session_id());
            let ResourceTargetPolicy::Page { session_key, .. } = target.policy else {
                panic!("expected the attached page");
            };
            assert_eq!(session_key.wire_session_id(), Some("SID-secondary"));
        }
    }

    #[test]
    fn scoped_worker_stream_resolves_only_for_its_target() {
        let mut context = BrowserContext::new_with_page_for_test("BID-stream", "TID-page");
        let mut worker = SharedWorkerTargetState::new(
            RendererOwnerLocalHostId::new_for_testing(1),
            SharedWorkerInstanceId::from_u64(1),
            "TID-worker".to_owned(),
            None,
            "https://example.test/worker.js".to_owned(),
            String::new(),
        );
        worker.attach_session("SID-worker".to_owned());
        context.insert_shared_worker_target(worker);
        let mut conn = CdpConnection::default();
        conn.install_browser_context_fixture_for_test(context);

        let handle = conn
            .open_io_stream_for_session_owner(Some("SID-worker"), vec![1, 2, 3])
            .unwrap();
        assert!(conn.io_stream_for_stream_owner(None, &handle).is_none());
        assert!(!conn.close_io_stream_for_stream_owner(None, &handle));
        assert!(
            conn.io_stream_for_stream_owner(Some("SID-worker"), &handle)
                .is_some()
        );
        assert!(conn.close_io_stream_for_stream_owner(Some("SID-worker"), &handle));
        assert!(
            conn.io_stream_for_stream_owner(Some("SID-worker"), &handle)
                .is_none()
        );
    }
}
