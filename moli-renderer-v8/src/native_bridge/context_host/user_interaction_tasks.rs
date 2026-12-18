use crate::{
    context_bootstrap::{DataTransferStringCallbackTask, DataTransferStringCallbackTaskEffect},
    document_runtime::DomHandle,
    page_task_queue::{
        PageUserInteractionBodyEffect, RendererPageUserInteractionEventKind,
        RendererPageUserInteractionTaskId, RendererPageUserInteractionTaskKind,
    },
};
use moli_webidl_callback::WebIdlCallbackFunction;

use super::window_document_tasks::ExactWindowDocumentTaskLedger;
use super::{PageScriptHost, WindowDocumentTaskTarget};

pub(crate) enum PendingUserInteractionTaskPayload {
    EventTarget(DomHandle),
    DataTransferString(DataTransferStringCallbackTask),
    #[cfg(feature = "molio")]
    ClipboardWrite {
        resolver: v8::Global<v8::PromiseResolver>,
        written: tokio::sync::oneshot::Receiver<bool>,
    },
    FocusCheck,
}

pub(super) type UserInteractionTaskState = ExactWindowDocumentTaskLedger<
    RendererPageUserInteractionTaskId,
    RendererPageUserInteractionTaskKind,
    PendingUserInteractionTaskPayload,
>;

impl PageScriptHost {
    /// Keep V8 handles on the owning page. The desktop only acknowledges the
    /// write and wakes the exact Window/Document that requested it.
    #[cfg(feature = "molio")]
    pub(crate) fn write_viewport_clipboard(
        &mut self,
        target: WindowDocumentTaskTarget,
        snapshot: crate::runtime::ClipboardSnapshot,
        resolver: Option<v8::Global<v8::PromiseResolver>>,
    ) -> bool {
        let Some(document) = self.input_document_for_owner(target) else {
            return false;
        };
        if !self.document_activity().visible || !self.document_has_focus(document) {
            return false;
        }
        let Some(root_document) = self.root_document_lifecycle_identity() else {
            return false;
        };
        let Some((_, bytes)) = snapshot
            .representations
            .iter()
            .find(|(kind, _)| kind == "text/plain")
        else {
            return false;
        };
        let runtime = self.browser_context_runtime();
        let Some(permit) = runtime
            .viewport_clipboard()
            .and_then(|tx| tx.try_reserve().ok())
        else {
            return false;
        };
        let text = String::from_utf8_lossy(bytes).into_owned();
        let pending = resolver.map(|resolver| {
            let (reply, written) = tokio::sync::oneshot::channel();
            let id = self.user_interaction_tasks.insert(
                target,
                RendererPageUserInteractionTaskKind::ClipboardWrite,
                PendingUserInteractionTaskPayload::ClipboardWrite { resolver, written },
            );
            (self.page_user_interaction_sender(), id, reply)
        });
        let context = runtime.clone();
        permit.send(crate::runtime::RendererViewportClipboardWrite {
            window: self.window_identity().clone(),
            document: root_document,
            text,
            complete: Some(Box::new(move |success| {
                if success {
                    context.set_clipboard_snapshot(snapshot);
                }
                if let Some((sender, id, reply)) = pending {
                    let _ = reply.send(success);
                    let _ = sender.send(
                        target,
                        id,
                        RendererPageUserInteractionTaskKind::ClipboardWrite,
                    );
                }
            })),
        });
        true
    }

    /// Queue one event on the stable HTML user-interaction task source.
    ///
    /// The event target determines exact Document ownership. A Document
    /// selectionchange requested by a text control is retargeted to that
    /// control's owner Document before the immutable target is captured.
    pub(crate) fn queue_user_interaction_event_task(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        event_kind: RendererPageUserInteractionEventKind,
        requested_target: DomHandle,
    ) -> bool {
        let event_target = if matches!(
            event_kind,
            RendererPageUserInteractionEventKind::DocumentSelectionChange
        ) {
            self.dom_host()
                .owner_document_handle(requested_target)
                .unwrap_or(requested_target)
        } else {
            requested_target
        };
        let Some(target) = self.window_document_task_target_for_node(scope, event_target) else {
            return false;
        };
        let kind = RendererPageUserInteractionTaskKind::Event(event_kind);
        if event_kind.coalesces()
            && self
                .user_interaction_tasks
                .find_key(target, kind, |payload| {
                    matches!(
                        payload,
                        PendingUserInteractionTaskPayload::EventTarget(pending_target)
                            if *pending_target == event_target
                    )
                })
                .is_some()
        {
            return true;
        }
        self.publish_user_interaction_task(
            target,
            kind,
            PendingUserInteractionTaskPayload::EventTarget(event_target),
        )
    }

    /// Queue one typed `DataTransferItem.getAsString` callback on the calling
    /// Realm's exact Window/Document user-interaction source.
    pub(crate) fn queue_data_transfer_string_callback_task(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        callback: WebIdlCallbackFunction,
        value: String,
    ) -> bool {
        let Some(target) = self.current_window_document_task_target(scope) else {
            return false;
        };
        let callback = DataTransferStringCallbackTask::new(scope, self, callback, value);
        self.publish_user_interaction_task(
            target,
            RendererPageUserInteractionTaskKind::DataTransferGetAsString,
            PendingUserInteractionTaskPayload::DataTransferString(callback),
        )
    }

    pub(crate) fn queue_focused_element_check(&mut self, active: DomHandle) {
        let Some(target) = self
            .owner_dispatch_scope_for_node(active)
            .and_then(|scope| self.current_window_document_task_target_for_dispatch_scope(scope))
        else {
            return;
        };
        let kind = RendererPageUserInteractionTaskKind::FocusCheck;
        if self
            .user_interaction_tasks
            .find_key(target, kind, |_| true)
            .is_none()
        {
            self.publish_user_interaction_task(
                target,
                kind,
                PendingUserInteractionTaskPayload::FocusCheck,
            );
        }
    }

    fn publish_user_interaction_task(
        &mut self,
        target: WindowDocumentTaskTarget,
        kind: RendererPageUserInteractionTaskKind,
        payload: PendingUserInteractionTaskPayload,
    ) -> bool {
        let task_id = self.user_interaction_tasks.insert(target, kind, payload);
        if self
            .page_user_interaction_sender()
            .send(target, task_id, kind)
            .is_err()
        {
            self.user_interaction_tasks.remove(task_id);
            tracing::debug!(
                ?target,
                ?task_id,
                ?kind,
                "retired user-interaction task after stable route closure"
            );
            return false;
        }
        true
    }

    pub(crate) fn current_pending_user_interaction_task(
        &self,
        task_id: RendererPageUserInteractionTaskId,
    ) -> Option<(
        WindowDocumentTaskTarget,
        RendererPageUserInteractionTaskKind,
    )> {
        let pending = self.user_interaction_tasks.pending(task_id)?;
        let current_target = self.current_window_document_task_target_for_dispatch_scope(
            pending.target().dispatch_scope(),
        )?;
        Some((current_target, pending.kind()))
    }

    pub(crate) fn take_pending_user_interaction_task_for_exact_target(
        &mut self,
        task_id: RendererPageUserInteractionTaskId,
        target: WindowDocumentTaskTarget,
        kind: RendererPageUserInteractionTaskKind,
    ) -> Option<PendingUserInteractionTaskPayload> {
        self.user_interaction_tasks
            .remove_exact(task_id, target, kind)
            .map(|pending| pending.into_payload())
    }

    pub(crate) fn discard_pending_user_interaction_task(
        &mut self,
        task_id: RendererPageUserInteractionTaskId,
    ) -> bool {
        self.user_interaction_tasks.remove(task_id).is_some()
    }

    /// Dispatch one task already authorized against its exact Document.
    pub(crate) fn dispatch_authorized_user_interaction_task(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: WindowDocumentTaskTarget,
        kind: RendererPageUserInteractionTaskKind,
        payload: PendingUserInteractionTaskPayload,
    ) -> anyhow::Result<PageUserInteractionBodyEffect> {
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            return Ok(PageUserInteractionBodyEffect::NotApplied);
        };
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let dispatch_scope = target.dispatch_scope();
        let previous_scope = dispatch_scope.enter(scope);
        let effect = match (kind, payload) {
            (
                RendererPageUserInteractionTaskKind::Event(event_kind),
                PendingUserInteractionTaskPayload::EventTarget(event_target),
            ) => {
                let (event_type, bubbles) = match event_kind {
                    RendererPageUserInteractionEventKind::DocumentSelectionChange => {
                        ("selectionchange", false)
                    }
                    RendererPageUserInteractionEventKind::TextControlSelectionChange => {
                        ("selectionchange", true)
                    }
                    RendererPageUserInteractionEventKind::TextControlSelect => ("select", true),
                    RendererPageUserInteractionEventKind::DialogClose => ("close", false),
                };
                if super::super::element::construct_simple_event(
                    scope, event_type, bubbles, false, false,
                )
                .is_some_and(|event| {
                    let _ = super::super::element::dispatch_public_event(
                        scope,
                        host_ptr,
                        event_target,
                        event,
                    );
                    true
                }) {
                    PageUserInteractionBodyEffect::Applied
                } else {
                    PageUserInteractionBodyEffect::NotApplied
                }
            }
            (
                RendererPageUserInteractionTaskKind::DataTransferGetAsString,
                PendingUserInteractionTaskPayload::DataTransferString(callback),
            ) => match callback.invoke(scope, host_ptr) {
                DataTransferStringCallbackTaskEffect::CallbackInvoked => {
                    PageUserInteractionBodyEffect::Applied
                }
                DataTransferStringCallbackTaskEffect::CallbackNotInvoked => {
                    PageUserInteractionBodyEffect::NotApplied
                }
            },
            #[cfg(feature = "molio")]
            (
                RendererPageUserInteractionTaskKind::ClipboardWrite,
                PendingUserInteractionTaskPayload::ClipboardWrite {
                    resolver,
                    mut written,
                },
            ) => {
                let resolver = v8::Local::new(scope, resolver);
                if written.try_recv().unwrap_or(false) {
                    let _ = resolver.resolve(scope, v8::undefined(scope).into());
                } else {
                    let reason = crate::context_bootstrap::new_dom_exception_value(
                        scope,
                        "Clipboard write was cancelled.",
                        "NotAllowedError",
                    );
                    let _ = resolver.reject(scope, reason);
                }
                PageUserInteractionBodyEffect::Applied
            }
            (
                RendererPageUserInteractionTaskKind::FocusCheck,
                PendingUserInteractionTaskPayload::FocusCheck,
            ) => {
                if super::super::element::clear_focused_element_if_unavailable(
                    scope,
                    host_ptr,
                    resolved.document_handle,
                ) {
                    PageUserInteractionBodyEffect::Applied
                } else {
                    PageUserInteractionBodyEffect::NotApplied
                }
            }
            _ => {
                dispatch_scope.restore(scope, previous_scope);
                anyhow::bail!("user-interaction task kind did not match its Host-local payload");
            }
        };
        dispatch_scope.restore(scope, previous_scope);
        Ok(effect)
    }
}
