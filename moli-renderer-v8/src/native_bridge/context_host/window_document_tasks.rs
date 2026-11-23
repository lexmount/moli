use super::{OwnerDispatchScope, PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::document_runtime::DomHandle;
use crate::pending_ledger::PendingLedger;
use crate::runtime::{RendererDocumentLifecycleIdentity, RendererWindowDocumentSource};
use slotmap::Key;

pub(crate) type WindowTaskLedger<I, K, P, T> = PendingLedger<I, K, P, T>;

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

    pub(crate) fn window_document_target_is_current(
        &self,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        self.current_window_document_task_target_for_dispatch_scope(target.dispatch_scope())
            == Some(target)
    }

    pub(crate) fn window_document_owner_is_current_for_dispatch_scope(
        &self,
        owner: WindowDocumentOwner,
        dispatch_scope: OwnerDispatchScope,
    ) -> bool {
        self.window_document_target_is_current(WindowDocumentTaskTarget::new(owner, dispatch_scope))
    }

    pub(crate) fn input_document_for_owner(
        &self,
        owner: WindowDocumentTaskTarget,
    ) -> Option<DomHandle> {
        let scope = owner.dispatch_scope();
        if !self.window_document_target_is_current(owner) {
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

    pub(crate) fn window_document_task_target_for_owner(
        &self,
        owner: WindowDocumentOwner,
    ) -> Option<WindowDocumentTaskTarget> {
        let dispatch_scope = match owner {
            WindowDocumentOwner::Frame(frame) => {
                if self.current_main_document_task_owner() == Some(frame) {
                    OwnerDispatchScope::Top
                } else {
                    OwnerDispatchScope::Child(
                        self.frame_owner_store
                            .child_handle_for_document_task_owner(frame)?,
                    )
                }
            }
            WindowDocumentOwner::LightweightPopup(popup) => {
                OwnerDispatchScope::LightweightPopup(popup.popup_id())
            }
        };
        self.window_document_owner_is_current_for_dispatch_scope(owner, dispatch_scope)
            .then(|| WindowDocumentTaskTarget::new(owner, dispatch_scope))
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

    pub(crate) fn register_html_fragment_module_load(
        &mut self,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
        node: DomHandle,
        target: crate::page_task_queue::HtmlFragmentModuleTaskTarget,
    ) {
        let previous = self
            .html_fragment_module_loads
            .insert((owner, node), target);
        debug_assert!(previous.is_none(), "streamed module root was started twice");
    }

    pub(crate) fn take_html_fragment_module_load(
        &mut self,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
        node: DomHandle,
    ) -> Option<crate::page_task_queue::HtmlFragmentModuleTaskTarget> {
        self.html_fragment_module_loads.remove(&(owner, node))
    }

    pub(crate) fn retire_html_fragment_module_loads(
        &mut self,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) {
        let streams: std::collections::HashSet<_> = self
            .html_fragment_module_loads
            .extract_if(|(task_owner, _), _| *task_owner == owner)
            .map(|(_, target)| (target.document, target.stream))
            .collect();
        if let Some(sender) = self.html_fragment_script_task_sender() {
            for (document, stream) in streams {
                let _ = sender.send_html_fragment_script(
                    document,
                    stream,
                    crate::page_task_queue::HtmlFragmentScriptTaskKind::Retire,
                );
            }
        }
    }

    pub(crate) fn current_html_fragment_script_context<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: WindowDocumentTaskTarget,
        document: DomHandle,
    ) -> Option<v8::Local<'s, v8::Context>> {
        if self.current_window_document_task_target_for_dispatch_scope(target.dispatch_scope())
            != Some(target)
        {
            return None;
        }
        let resolved = self.resolve_authorized_window_document_task_context(scope, target)?;
        (resolved.document_handle == document).then_some(resolved.context)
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
