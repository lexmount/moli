//! Exact-target DedicatedWorker client-event body execution.
//!
//! This component owns Worker state transitions, realm entry, and event
//! dispatch only. The Page arbiter authorizes the exact target before entry;
//! the selected-task dispatcher owns the ordinary task-end checkpoint and
//! callback reconciliation after this component returns a typed effect.

use anyhow::Result;

use super::{
    ScriptVm,
    dedicated_worker_error_dispatch::{
        dispatch_error_and_maybe_propagate, dispatch_script_load_failure,
    },
};
use crate::{
    context_bootstrap::{dispatch_worker_event, worker_has_message_delivery_listener},
    page_task_queue::{RendererDedicatedWorkerClientEvent, RendererDedicatedWorkerMessageEvent},
    runtime::AuthorizedCurrentPageDedicatedWorkerClientEvent,
    worker::WorkerToParentMessage,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DedicatedWorkerClientEventBodyEffect {
    /// A non-callback Worker state transition, such as ScriptLoaded or relay
    /// drainage, changed the exact current Worker record.
    StateTransitionApplied,
    /// The exact Worker or owning Window dispatched callback-visible work.
    CallbackDispatched,
    /// The exact Worker remained current, but this event had no matching
    /// listener and therefore produced no callback follow-up.
    CurrentTargetHadNoCallback,
    /// Page arbitration authorized the target, but it disappeared before the
    /// body could apply its state transition or enter its realm.
    CurrentTargetDisappeared,
}

#[derive(Clone, Copy)]
struct AuthorizedWorkerEventTarget<'s> {
    owner: crate::native_bridge::OwnerDispatchScope,
    wrapper: Option<v8::Local<'s, v8::Object>>,
}

impl ScriptVm {
    fn apply_dedicated_worker_startup_policy(
        &mut self,
        owner: crate::page_task_queue::RendererPageDedicatedWorkerClientEventOwner,
        event: RendererDedicatedWorkerClientEvent,
    ) -> Result<Option<RendererDedicatedWorkerClientEvent>> {
        let RendererDedicatedWorkerClientEvent::ScriptLoaded {
            network_response,
            policy_context,
            creator_policy_context,
            ..
        } = &event
        else {
            return Ok(Some(event));
        };
        let worker_id = owner.worker_id();
        if policy_context
            .cross_origin_embedder_policy
            .enables_cross_origin_isolation()
            || !(creator_policy_context
                .cross_origin_embedder_policy
                .enables_cross_origin_isolation()
                || creator_policy_context
                    .cross_origin_embedder_policy_report_only
                    .enables_cross_origin_isolation())
            || !self
                ._context_host
                .borrow()
                .loading_worker_can_start(worker_id)
        {
            return Ok(Some(event));
        }
        let context_host = self._context_host.clone();
        let allowed = self.with_default_context_scope(|scope, _| {
            let host = context_host.borrow();
            let Some((dispatch_scope, context, _)) = host
                .authorized_dedicated_worker_dispatch_target(
                    scope,
                    worker_id,
                    owner.execution_context(),
                    false,
                )
            else {
                return Ok(None);
            };
            let Some(owner_url) =
                crate::context_bootstrap::worker_creator_document_url(&host, dispatch_scope)
            else {
                return Ok(None);
            };
            drop(host);
            let scope = &mut v8::ContextScope::new(scope, context);
            let previous_owner = dispatch_scope.enter(scope);
            let allowed = crate::context_bootstrap::check_dedicated_worker_embedder_policy(
                scope,
                *creator_policy_context,
                policy_context.cross_origin_embedder_policy,
                &owner_url,
                &network_response.final_url,
            );
            dispatch_scope.restore(scope, previous_owner);
            Ok(Some(allowed))
        })?;
        let Some(allowed) = allowed else {
            return Ok(None);
        };
        if allowed {
            return Ok(Some(event));
        }
        let RendererDedicatedWorkerClientEvent::ScriptLoaded {
            script_url,
            network_response,
            ..
        } = event
        else {
            unreachable!("only loaded scripts require a COEP startup check");
        };
        Ok(Some(RendererDedicatedWorkerClientEvent::ScriptLoadFailed {
            script_url,
            error_message: "Worker script was blocked by Cross-Origin-Embedder-Policy.".to_owned(),
            network_response: Some(network_response),
        }))
    }

    pub(crate) fn current_dedicated_worker_client_event_identity(
        &self,
        worker_id: crate::types::DedicatedWorkerId,
    ) -> Option<crate::native_bridge::WindowExecutionContextIdentity> {
        self._context_host
            .borrow()
            .current_dedicated_worker_client_event_identity(worker_id)
    }

    pub(crate) fn dedicated_worker_owner_window_is_current(
        &self,
        owner: crate::native_bridge::WindowExecutionContextIdentity,
    ) -> bool {
        self._context_host
            .borrow()
            .window_execution_context_identity_is_current(owner)
    }

    /// Apply one exact DedicatedWorker client-event body.
    ///
    /// The selected Page-task dispatcher owns the ordinary task-end
    /// checkpoint and callback follow-up. Worker error dispatch retains the
    /// established inner checkpoint used to determine cancellation before
    /// propagating an uncanceled error; that does not replace the selected
    /// task's completion boundary.
    pub(crate) fn apply_current_dedicated_worker_client_event_body(
        &mut self,
        authorized: AuthorizedCurrentPageDedicatedWorkerClientEvent,
    ) -> Result<DedicatedWorkerClientEventBodyEffect> {
        let task = authorized.into_task();
        let owner = task.owner();
        let worker_id = owner.worker_id();
        let propagates_to_window = task.propagates_to_window();
        let Some(event) = self.apply_dedicated_worker_startup_policy(owner, task.into_event())?
        else {
            return Ok(DedicatedWorkerClientEventBodyEffect::CurrentTargetDisappeared);
        };
        match event {
            RendererDedicatedWorkerClientEvent::ScriptLoaded {
                script_url,
                script_source,
                network_response,
                script_kind,
                secure_context,
                response_referrer_policy,
                network_partition_key,
                policy_context,
                creator_policy_context: _,
                content_security_policies,
                content_security_report_only_policies,
                content_security_reporting_endpoints,
            } => {
                let handled = self._context_host.borrow_mut().finish_loading_worker(
                    worker_id,
                    script_url,
                    script_source,
                    Some(network_response),
                    script_kind,
                    secure_context,
                    response_referrer_policy,
                    network_partition_key,
                    policy_context,
                    content_security_policies,
                    content_security_report_only_policies,
                    content_security_reporting_endpoints,
                );
                Ok(if handled {
                    DedicatedWorkerClientEventBodyEffect::StateTransitionApplied
                } else {
                    DedicatedWorkerClientEventBodyEffect::CurrentTargetDisappeared
                })
            }
            RendererDedicatedWorkerClientEvent::ClientSourceDrained => {
                let handled = self
                    ._context_host
                    .borrow_mut()
                    .mark_dedicated_worker_client_source_drained(worker_id);
                Ok(if handled {
                    DedicatedWorkerClientEventBodyEffect::StateTransitionApplied
                } else {
                    DedicatedWorkerClientEventBodyEffect::CurrentTargetDisappeared
                })
            }
            event @ (RendererDedicatedWorkerClientEvent::ScriptLoadFailed { .. }
            | RendererDedicatedWorkerClientEvent::Message(_)) => {
                if let RendererDedicatedWorkerClientEvent::ScriptLoadFailed {
                    script_url,
                    error_message,
                    network_response,
                    ..
                } = &event
                {
                    let recorded = self
                        ._context_host
                        .borrow_mut()
                        .record_dedicated_worker_target_script_load_failed(
                            worker_id,
                            script_url.clone(),
                            error_message.clone(),
                            network_response.clone(),
                        );
                    if !recorded {
                        return Ok(DedicatedWorkerClientEventBodyEffect::CurrentTargetDisappeared);
                    }
                }
                let context_host = self._context_host.clone();
                self.with_default_context_scope(|scope, host_ptr| {
                    let target = context_host
                        .borrow()
                        .authorized_dedicated_worker_dispatch_target(
                            scope,
                            worker_id,
                            owner.execution_context(),
                            propagates_to_window,
                        );
                    let Some((dispatch_scope, context, worker)) = target else {
                        return Ok(DedicatedWorkerClientEventBodyEffect::CurrentTargetDisappeared);
                    };
                    let scope = &mut v8::ContextScope::new(scope, context);
                    let target = AuthorizedWorkerEventTarget {
                        owner: dispatch_scope,
                        wrapper: worker,
                    };
                    let previous_owner_context = target.owner.enter(scope);
                    let dispatched = match (target.wrapper, event) {
                        (
                            Some(worker),
                            RendererDedicatedWorkerClientEvent::ScriptLoadFailed {
                                script_url,
                                error_message,
                                ..
                            },
                        ) => {
                            dispatch_script_load_failure(
                                scope,
                                worker,
                                &error_message,
                                &script_url,
                            );
                            context_host
                                .borrow_mut()
                                .release_loading_worker_service_worker_client(worker_id);
                            context_host.borrow_mut().forget_worker(worker_id);
                            true
                        }
                        (
                            Some(worker),
                            RendererDedicatedWorkerClientEvent::Message(
                                RendererDedicatedWorkerMessageEvent::Message(payload),
                            ),
                        ) => {
                            let has_message_listener =
                                worker_has_message_delivery_listener(scope, worker);
                            let _ = dispatch_worker_event(
                                scope,
                                worker,
                                &WorkerToParentMessage::Post(*payload),
                            );
                            has_message_listener
                        }
                        (
                            Some(worker),
                            RendererDedicatedWorkerClientEvent::Message(
                                RendererDedicatedWorkerMessageEvent::AudioWorkletConstructed {
                                    id,
                                    error,
                                },
                            ),
                        ) => crate::context_bootstrap::receive_audio_worklet_construction(
                            scope, worker, id, error,
                        ),
                        (
                            Some(worker),
                            RendererDedicatedWorkerClientEvent::Message(
                                RendererDedicatedWorkerMessageEvent::AudioWorkletModuleLoaded {
                                    url,
                                    error,
                                },
                            ),
                        ) => crate::context_bootstrap::receive_audio_worklet_module(
                            scope, worker, url, error,
                        ),
                        (
                            worker,
                            RendererDedicatedWorkerClientEvent::Message(
                                RendererDedicatedWorkerMessageEvent::Error(error),
                            ),
                        ) => {
                            if let Err(error) = dispatch_error_and_maybe_propagate(
                                scope,
                                host_ptr,
                                owner.execution_context(),
                                worker,
                                error,
                            ) {
                                target.owner.restore(scope, previous_owner_context);
                                return Err(error);
                            }
                            true
                        }
                        (
                            None,
                            RendererDedicatedWorkerClientEvent::ScriptLoadFailed { .. }
                            | RendererDedicatedWorkerClientEvent::Message(
                                RendererDedicatedWorkerMessageEvent::Message(_)
                                | RendererDedicatedWorkerMessageEvent::AudioWorkletConstructed {
                                    ..
                                }
                                | RendererDedicatedWorkerMessageEvent::AudioWorkletModuleLoaded {
                                    ..
                                },
                            ),
                        ) => false,
                        (
                            _,
                            RendererDedicatedWorkerClientEvent::ScriptLoaded { .. }
                            | RendererDedicatedWorkerClientEvent::ClientSourceDrained,
                        ) => {
                            unreachable!(
                                "non-dispatch DedicatedWorker event entered V8 dispatch path"
                            )
                        }
                    };
                    if dispatched {
                        target.owner.defer_restore(scope, previous_owner_context);
                    } else {
                        target.owner.restore(scope, previous_owner_context);
                    }
                    Ok(if dispatched {
                        DedicatedWorkerClientEventBodyEffect::CallbackDispatched
                    } else {
                        DedicatedWorkerClientEventBodyEffect::CurrentTargetHadNoCallback
                    })
                })
            }
        }
    }
}
