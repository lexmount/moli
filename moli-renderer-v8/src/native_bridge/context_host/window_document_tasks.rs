use super::{OwnerDispatchScope, PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::document_runtime::DomHandle;
use crate::runtime::{RendererDocumentLifecycleIdentity, RendererWindowDocumentSource};
use slotmap::{DenseSlotMap, Key};

/// The payload retained by the host after a task is published to a Page source.
#[derive(Debug)]
pub(crate) struct PendingWindowTask<K, P, T> {
    target: T,
    kind: K,
    payload: P,
}

impl<K: Copy, P, T: Copy> PendingWindowTask<K, P, T> {
    pub(super) const fn target(&self) -> T {
        self.target
    }

    pub(super) const fn kind(&self) -> K {
        self.kind
    }

    pub(super) const fn payload(&self) -> &P {
        &self.payload
    }

    pub(crate) fn into_payload(self) -> P {
        self.payload
    }
}

/// PageVm-local storage for Window tasks. The Page source owns execution
/// order, and the ledger key identifies the exact lifetime of one payload.
#[derive(Debug)]
pub(crate) struct WindowTaskLedger<I: Key, K, P, T> {
    pending: DenseSlotMap<I, PendingWindowTask<K, P, T>>,
}

impl<I: Key, K, P, T> Default for WindowTaskLedger<I, K, P, T> {
    fn default() -> Self {
        Self {
            pending: DenseSlotMap::with_key(),
        }
    }
}

impl<I: Key, K: Copy + Eq, P, T: Copy + Eq> WindowTaskLedger<I, K, P, T> {
    pub(crate) fn insert(&mut self, target: T, kind: K, payload: P) -> I {
        self.pending.insert(PendingWindowTask {
            target,
            kind,
            payload,
        })
    }

    pub(super) fn insert_with_key(
        &mut self,
        target: T,
        kind: K,
        payload: impl FnOnce(I) -> P,
    ) -> I {
        self.pending.insert_with_key(|key| PendingWindowTask {
            target,
            kind,
            payload: payload(key),
        })
    }

    pub(super) fn pending(&self, key: I) -> Option<&PendingWindowTask<K, P, T>> {
        self.pending.get(key)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &PendingWindowTask<K, P, T>> {
        self.pending.values()
    }

    pub(super) fn targets(&self) -> impl Iterator<Item = T> + '_ {
        self.iter().map(PendingWindowTask::target)
    }

    pub(super) fn find_key(
        &self,
        target: T,
        kind: K,
        payload_matches: impl Fn(&P) -> bool,
    ) -> Option<I> {
        self.pending.iter().find_map(|(key, pending)| {
            (pending.target() == target
                && pending.kind() == kind
                && payload_matches(pending.payload()))
            .then_some(key)
        })
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&PendingWindowTask<K, P, T>) -> bool) {
        self.pending.retain(|_, pending| keep(pending));
    }

    pub(crate) fn clear(&mut self) {
        self.pending.clear();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub(crate) fn remove(&mut self, key: I) -> Option<PendingWindowTask<K, P, T>> {
        self.pending.remove(key)
    }

    pub(crate) fn remove_exact(
        &mut self,
        key: I,
        target: T,
        kind: K,
    ) -> Option<PendingWindowTask<K, P, T>> {
        let pending = self.pending(key)?;
        if pending.target() != target || pending.kind() != kind {
            return None;
        }
        self.remove(key)
    }
}

pub(super) type ExactWindowDocumentTaskLedger<I, K, P> =
    WindowTaskLedger<I, K, P, WindowDocumentTaskTarget>;

impl<I: Key, K: Copy + Eq> ExactWindowDocumentTaskLedger<I, K, ()> {
    /// Admit one notification per target and kind, and release its key if
    /// the route closes before publication.
    pub(super) fn enqueue_notification(
        &mut self,
        target: WindowDocumentTaskTarget,
        kind: K,
        send: impl FnOnce(I) -> bool,
    ) -> bool {
        if self.find_key(target, kind, |_| true).is_some() {
            return true;
        }
        let key = self.insert(target, kind, ());
        if send(key) {
            return true;
        }
        self.remove(key);
        false
    }
}

/// Realm and Document handle resolved for an already-authorized Window task.
///
/// Resolution may materialize a child or popup default context, but it does not
/// decide current/stale ownership. The Page arbiter must match the exact target
/// before handing a task to an executor that calls this helper.
pub(super) struct ResolvedWindowDocumentTaskContext<'s> {
    pub(super) document_handle: DomHandle,
    pub(super) context: v8::Local<'s, v8::Context>,
}

impl PageScriptHost {
    /// Freezes the exact Window/Document source of a browser-owner handoff.
    ///
    /// The returned root lifecycle identity is causal metadata for the owning
    /// Page. Child and popup ids identify the concrete initiating Window; a
    /// later protocol consumer must not replace either with the then-current
    /// root frame.
    pub(crate) fn current_renderer_window_document_source(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<(
        WindowDocumentTaskTarget,
        RendererDocumentLifecycleIdentity,
        RendererWindowDocumentSource,
    )> {
        let dispatch_scope = self
            .current_runtime_window_execution_context_identity(scope)?
            .dispatch_scope();
        self.renderer_window_document_source_for_dispatch_scope(dispatch_scope)
    }

    pub(crate) fn renderer_window_document_source_for_dispatch_scope(
        &self,
        dispatch_scope: OwnerDispatchScope,
    ) -> Option<(
        WindowDocumentTaskTarget,
        RendererDocumentLifecycleIdentity,
        RendererWindowDocumentSource,
    )> {
        let root_document = self.root_document_lifecycle_identity()?;
        let target = self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)?;
        let source = match (target.owner(), target.dispatch_scope()) {
            (WindowDocumentOwner::Frame(_), OwnerDispatchScope::Top) => {
                RendererWindowDocumentSource::RootFrame
            }
            (WindowDocumentOwner::Frame(owner), OwnerDispatchScope::Child(handle)) => {
                let frame_id = self.frame_owner_frame_id_for_child_handle(handle)?.0;
                RendererWindowDocumentSource::ChildFrame {
                    frame_id,
                    local_window_id: owner.local_window_id.0,
                    document_id: owner.document_id.0,
                }
            }
            (
                WindowDocumentOwner::LightweightPopup(owner),
                OwnerDispatchScope::LightweightPopup(popup_id),
            ) if owner.popup_id() == popup_id => RendererWindowDocumentSource::LightweightPopup {
                popup_id,
                popup_document_id: owner.document_id().as_u64(),
            },
            _ => return None,
        };
        Some((target, root_document, source))
    }

    pub(crate) fn current_window_document_task_target_for_dispatch_scope(
        &self,
        dispatch_scope: OwnerDispatchScope,
    ) -> Option<WindowDocumentTaskTarget> {
        let owner = match dispatch_scope {
            OwnerDispatchScope::Top => {
                WindowDocumentOwner::Frame(self.current_main_document_task_owner()?)
            }
            OwnerDispatchScope::Child(handle) => {
                WindowDocumentOwner::Frame(self.current_child_document_task_owner(handle)?)
            }
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                WindowDocumentOwner::LightweightPopup(
                    self.current_lightweight_popup_document_owner(popup_id)?,
                )
            }
        };
        Some(WindowDocumentTaskTarget::new(owner, dispatch_scope))
    }

    pub(crate) fn input_document_for_owner(
        &self,
        owner: WindowDocumentTaskTarget,
    ) -> Option<DomHandle> {
        let scope = owner.dispatch_scope();
        if self.current_window_document_task_target_for_dispatch_scope(scope) != Some(owner) {
            return None;
        }
        self.window_document_handle_for_dispatch_scope(scope)
    }

    pub(crate) fn window_document_handle_for_dispatch_scope(
        &self,
        scope: OwnerDispatchScope,
    ) -> Option<DomHandle> {
        match scope {
            OwnerDispatchScope::Top => Some(self.document_handle()),
            OwnerDispatchScope::Child(frame) => self
                .child_browsing_context_host_is_active(frame)
                .then(|| self.child_browsing_context_document_handle(frame))
                .flatten(),
            OwnerDispatchScope::LightweightPopup(popup) => {
                self.lightweight_popup_document_handle(popup)
            }
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn input_owner_for_document(
        &self,
        document: DomHandle,
    ) -> Option<WindowDocumentTaskTarget> {
        if document == self.document_handle() {
            return self
                .current_window_document_task_target_for_dispatch_scope(OwnerDispatchScope::Top);
        }
        // A live child Document can receive captured input even when its frame
        // has no box in the published layout.
        let scope = self.owner_dispatch_scope_for_node(document)?;
        let owner = self.current_window_document_task_target_for_dispatch_scope(scope)?;
        (self.input_document_for_owner(owner) == Some(document)).then_some(owner)
    }

    pub(crate) fn current_window_document_task_target(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<WindowDocumentTaskTarget> {
        let dispatch_scope = self
            .current_runtime_window_execution_context_identity(scope)?
            .dispatch_scope();
        self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
    }

    /// Resolve the task target from a node's owner Document, not from the realm
    /// whose JavaScript happened to mutate it. This matters when parent script
    /// directly changes an element in a same-origin child Document.
    ///
    /// Inert Documents created by APIs such as DOMParser do not own a modeled
    /// Window/scheduler residence. Their asynchronous element work is projected
    /// onto the incumbent Window task source, which is the only runnable realm
    /// that can observe their event listeners in this runtime.
    pub(crate) fn window_document_task_target_for_node(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        node: DomHandle,
    ) -> Option<WindowDocumentTaskTarget> {
        match self.owner_dispatch_scope_for_node(node) {
            Some(dispatch_scope) => {
                self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
            }
            None => self.current_window_document_task_target(scope),
        }
    }

    pub(super) fn resolve_authorized_window_document_task_context<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: WindowDocumentTaskTarget,
    ) -> Option<ResolvedWindowDocumentTaskContext<'s>> {
        let dispatch_scope = target.dispatch_scope();
        let document_handle = match dispatch_scope {
            OwnerDispatchScope::Top => self.document_handle(),
            OwnerDispatchScope::Child(handle) => {
                self.ensure_prebootstrapped_child_default_context(scope, handle)
                    .ok()?;
                self.child_browsing_context_document_handle(handle)?
            }
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                self.ensure_lightweight_popup_execution_context(scope, popup_id)
                    .then_some(())?;
                self.lightweight_popup_document_handle(popup_id)?
            }
        };
        let identity = self.current_registered_window_execution_context_identity(dispatch_scope)?;
        let (_, context) =
            self.window_execution_context(scope, identity.owner(), dispatch_scope)?;
        Some(ResolvedWindowDocumentTaskContext {
            document_handle,
            context,
        })
    }
}

#[cfg(test)]
mod ledger_tests {
    use super::*;
    use slotmap::DefaultKey;

    #[test]
    fn window_task_ledger_rejects_old_keys_and_checks_the_exact_target() {
        let mut ledger = WindowTaskLedger::<DefaultKey, _, _, _>::default();
        let first = ledger.insert(1, 'f', "first");
        assert!(ledger.remove_exact(first, 2, 'f').is_none());
        assert!(ledger.remove_exact(first, 1, 's').is_none());
        assert_eq!(
            ledger.remove_exact(first, 1, 'f').unwrap().into_payload(),
            "first"
        );

        let replacement = ledger.insert(1, 'f', "replacement");
        assert_ne!(replacement, first);
        assert!(ledger.remove_exact(first, 1, 'f').is_none());
        assert_eq!(
            ledger
                .remove_exact(replacement, 1, 'f')
                .unwrap()
                .into_payload(),
            "replacement"
        );
    }
}
