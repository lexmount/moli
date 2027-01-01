#[cfg(feature = "devtools")]
use crate::runtime::WorkerInspectorError;
#[cfg(feature = "devtools")]
use anyhow::Result;
#[cfg(feature = "devtools")]
use moli_inspector_json::InspectorJson;
#[cfg(feature = "devtools")]
use moli_protocol_cdp_defs::LocalCdpEvent;
#[cfg(feature = "devtools")]
use std::cell::OnceCell;
use std::cell::{Cell, RefCell, UnsafeCell};
#[cfg(feature = "devtools")]
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

#[cfg(feature = "devtools")]
use serde_json::Value;
#[cfg(feature = "devtools")]
use serde_json::json;

#[cfg(feature = "devtools")]
use crate::inspector_microtasks::with_scoped_inspector_microtasks;
#[cfg(feature = "devtools")]
use crate::inspector_session::InspectorSessionOutput;
#[cfg(feature = "devtools")]
use crate::inspector_session::dispatch_with_runtime_defaults;
#[cfg(feature = "devtools")]
use crate::runtime::{RendererRuntimeInspectorMessage, RendererRuntimeInspectorResponseSender};
use crate::worker::handle::{WorkerRuntimeInspectorMessageBatch, WorkerToParentMessage};
#[cfg(feature = "devtools")]
use crate::worker::inspector_task_runner::WorkerInspectorSessionLifetime;
use crate::worker::inspector_task_runner::{
    WorkerInspectorInterruptExecutor, WorkerInspectorTask, WorkerInspectorTaskRunner,
    register_worker_inspector_executor, unregister_worker_inspector_executor,
};
use tokio::sync::mpsc;

#[cfg(feature = "devtools")]
use super::dispatch::perform_worker_microtask_checkpoint_and_report_pending_promise_rejections;

/// Finish an owner-lane Inspector dispatch after its scoped V8 policy was
/// restored. Interrupt and paused-stack dispatches use the enclosing turn's
/// checkpoint.
#[cfg(feature = "devtools")]
pub(super) fn finish_worker_inspector_dispatch(scope: &mut v8::PinScope<'_, '_>) {
    if moli_v8_util::js::is_stopping(scope) || crate::worker::worker_termination_requested(scope) {
        return;
    }
    perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
}

const WORKER_INSPECTOR_CONTEXT_GROUP_ID: i32 = 1;
#[cfg(feature = "devtools")]
const DEFAULT_WORKER_INSPECTOR_SESSION_KEY: &str = "";

#[cfg(all(test, feature = "devtools"))]
mod pause_detach_tests;

#[derive(Default)]
#[cfg(feature = "devtools")]
struct WorkerInspectorOutboundState {
    pending_notifications: VecDeque<WorkerInspectorPendingMessage>,
    pending_response_callbacks: HashMap<(String, i32), RendererRuntimeInspectorResponseSender>,
    active_dispatch_scopes: Vec<WorkerInspectorDispatchScope>,
}

#[derive(Clone, Default)]
#[cfg(feature = "devtools")]
struct WorkerInspectorOutbound(Rc<RefCell<WorkerInspectorOutboundState>>);

#[cfg(feature = "devtools")]
struct WorkerInspectorSessionOutput<'a> {
    outbound: &'a WorkerInspectorOutbound,
    session_key: &'a str,
}

#[cfg(feature = "devtools")]
impl InspectorSessionOutput for WorkerInspectorSessionOutput<'_> {
    fn capture_internal_response(&self, call_id: i32, dispatch: impl FnOnce()) -> Option<Value> {
        let scope = self
            .outbound
            .push_dispatch_scope(self.session_key, Some(call_id));
        dispatch();
        let mut response = None;
        for message in scope.finish() {
            let value = message.into_v8_inspector_message();
            if value.get("id").and_then(Value::as_i64) == Some(i64::from(call_id)) {
                response = Some(value);
            } else {
                self.outbound.push_value(self.session_key, value);
            }
        }
        response
    }
}

#[derive(Default)]
#[cfg(feature = "devtools")]
struct WorkerInspectorDispatchScope {
    session_key: String,
    internal_call_id: Option<i32>,
    messages: Vec<RendererRuntimeInspectorMessage>,
}

#[cfg(feature = "devtools")]
struct WorkerInspectorPendingMessage {
    session_key: String,
    message: RendererRuntimeInspectorMessage,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg(feature = "devtools")]
struct WorkerInspectorPendingMessageBatch {
    inspector_session_id: Option<String>,
    messages: Vec<RendererRuntimeInspectorMessage>,
}

#[cfg(feature = "devtools")]
struct WorkerInspectorDispatchScopeGuard {
    #[cfg(feature = "devtools")]
    outbound: WorkerInspectorOutbound,
    completed: bool,
}

#[cfg(feature = "devtools")]
impl WorkerInspectorDispatchScopeGuard {
    #[cfg(feature = "devtools")]
    fn finish(mut self) -> Vec<RendererRuntimeInspectorMessage> {
        self.completed = true;
        self.outbound
            .0
            .borrow_mut()
            .active_dispatch_scopes
            .pop()
            .expect("worker inspector dispatch scope stack underflow")
            .messages
    }
}

#[cfg(feature = "devtools")]
impl Drop for WorkerInspectorDispatchScopeGuard {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        let mut guard = self.outbound.0.borrow_mut();
        guard
            .active_dispatch_scopes
            .pop()
            .expect("worker inspector dispatch scope stack underflow");
    }
}

#[cfg(feature = "devtools")]
impl WorkerInspectorOutbound {
    #[cfg(feature = "devtools")]
    fn push_message(
        &self,
        session_key: &str,
        mut message: v8::UniquePtr<v8::inspector::StringBuffer>,
    ) {
        let Some(message) = message.as_mut() else {
            return;
        };
        let view = message.string();
        let message_units = view.len();
        let message_width = if view.is_8bit() { 8 } else { 16 };
        match moli_v8_util::inspector_protocol_json(view) {
            Ok(value) => self.push_value(session_key, value),
            Err(error) => {
                let raw = moli_v8_util::inspector_protocol_message_text(view);
                tracing::warn!(
                    target: "moli::cdp::worker_inspector",
                    %error,
                    %raw,
                    message_units,
                    message_width,
                    "failed to decode worker inspector protocol message; dropping"
                );
            }
        }
    }

    #[cfg(feature = "devtools")]
    fn push_value(&self, session_key: &str, value: impl Into<InspectorJson>) {
        let message = RendererRuntimeInspectorMessage::from_v8_inspector_message(value);
        let mut guard = self.0.borrow_mut();
        if let Some(scope) = guard
            .active_dispatch_scopes
            .last_mut()
            .filter(|scope| scope.session_key == session_key)
        {
            scope.messages.push(message);
        } else {
            guard
                .pending_notifications
                .push_back(WorkerInspectorPendingMessage {
                    session_key: session_key.to_owned(),
                    message,
                });
        }
    }

    #[cfg(feature = "devtools")]
    fn push_response_message(
        &self,
        session_key: &str,
        call_id: i32,
        mut message: v8::UniquePtr<v8::inspector::StringBuffer>,
    ) {
        let Some(message) = message.as_mut() else {
            return;
        };
        let view = message.string();
        let message_units = view.len();
        let message_width = if view.is_8bit() { 8 } else { 16 };
        match moli_v8_util::inspector_protocol_json(view) {
            Ok(value) if value.id_i64() == Some(i64::from(call_id)) => self.push_response_value(session_key, call_id, value),
            Ok(_) => self.push_response_value(session_key, call_id, json!({"id":call_id,"error":{"code":-32603,"message":"Worker Inspector response ID mismatch"}})),
            Err(error) => {
                let raw = moli_v8_util::inspector_protocol_message_text(view);
                tracing::warn!(
                    target: "moli::cdp::worker_inspector",
                    %error,
                    %raw,
                    call_id,
                    message_units,
                    message_width,
                    "failed to decode worker inspector protocol response; returning protocol error"
                );
                self.push_response_value(session_key, call_id, json!({
                    "id": call_id,
                    "error": {
                        "code": -32603,
                        "message": format!("Failed to decode Worker Inspector response: {error}"),
                    },
                }));
            }
        }
    }

    #[cfg(feature = "devtools")]
    fn push_response_value(
        &self,
        session_key: &str,
        call_id: i32,
        value: impl Into<InspectorJson>,
    ) {
        let value = value.into();
        let mut guard = self.0.borrow_mut();
        if let Some(scope) = guard.active_dispatch_scopes.last_mut().filter(|scope| {
            scope.session_key == session_key && scope.internal_call_id == Some(call_id)
        }) {
            scope
                .messages
                .push(RendererRuntimeInspectorMessage::from_v8_inspector_message(
                    value,
                ));
            return;
        }
        if let Some(callback) = guard
            .pending_response_callbacks
            .remove(&(session_key.to_owned(), call_id))
        {
            drop(guard);
            if let Err(message) = callback.send(value) {
                tracing::debug!(
                    call_id,
                    message = ?message,
                    "dropping worker runtime inspector response because deferred receiver was closed"
                );
            }
            return;
        }
        if let Some(scope) = guard
            .active_dispatch_scopes
            .last_mut()
            .filter(|scope| scope.session_key == session_key)
        {
            scope
                .messages
                .push(RendererRuntimeInspectorMessage::from_v8_inspector_message(
                    value,
                ));
        } else {
            tracing::debug!(
                call_id,
                message = ?value,
                "dropping stale worker runtime inspector response without a registered deferred callback"
            );
        }
    }

    #[cfg(feature = "devtools")]
    fn register_response_callback(
        &self,
        session_key: &str,
        callback: RendererRuntimeInspectorResponseSender,
    ) {
        let call_id = callback.call_id();
        let mut guard = self.0.borrow_mut();
        let callback_key = (session_key.to_owned(), call_id);
        if guard.pending_response_callbacks.contains_key(&callback_key) {
            tracing::error!(
                session_key,
                call_id,
                "worker runtime inspector response callback registered twice; keeping the existing callback"
            );
            return;
        }
        guard
            .pending_response_callbacks
            .insert(callback_key, callback);
    }

    fn take_all(&self) -> Vec<WorkerInspectorPendingMessageBatch> {
        coalesce_worker_inspector_messages(
            self.0
                .borrow_mut()
                .pending_notifications
                .drain(..)
                .collect(),
        )
    }

    #[cfg(feature = "devtools")]
    fn take_active_dispatch_notifications(&self) -> Vec<WorkerInspectorPendingMessageBatch> {
        let mut state = self.0.borrow_mut();
        let mut messages = Vec::new();
        for scope in &mut state.active_dispatch_scopes {
            let mut responses = Vec::new();
            for message in scope.messages.drain(..) {
                if message.has_v8_inspector_method() {
                    messages.push(WorkerInspectorPendingMessage {
                        session_key: scope.session_key.clone(),
                        message,
                    });
                } else {
                    responses.push(message);
                }
            }
            scope.messages = responses;
        }
        coalesce_worker_inspector_messages(messages)
    }

    #[cfg(feature = "devtools")]
    fn push_dispatch_scope(
        &self,
        session_key: &str,
        internal_call_id: Option<i32>,
    ) -> WorkerInspectorDispatchScopeGuard {
        self.0
            .borrow_mut()
            .active_dispatch_scopes
            .push(WorkerInspectorDispatchScope {
                session_key: session_key.to_owned(),
                internal_call_id,
                messages: Vec::new(),
            });
        WorkerInspectorDispatchScopeGuard {
            outbound: self.clone(),
            completed: false,
        }
    }
}

#[cfg(feature = "devtools")]
struct WorkerInspectorChannel {
    lifetime: WorkerInspectorSessionLifetime,
    #[cfg(feature = "devtools")]
    outbound: WorkerInspectorOutbound,
    session_key: String,
}

#[cfg(feature = "devtools")]
impl v8::inspector::ChannelImpl for WorkerInspectorChannel {
    fn send_response(&self, call_id: i32, message: v8::UniquePtr<v8::inspector::StringBuffer>) {
        if !self.lifetime.is_active() {
            return;
        }
        self.outbound
            .push_response_message(&self.session_key, call_id, message);
    }

    fn send_notification(&self, message: v8::UniquePtr<v8::inspector::StringBuffer>) {
        if !self.lifetime.is_active() {
            return;
        }
        self.outbound.push_message(&self.session_key, message);
    }

    fn flush_protocol_notifications(&self) {}
}

struct WorkerInspectorClient {
    isolate: UnsafeCell<v8::UnsafeRawIsolatePtr>,
    default_context: Rc<RefCell<Option<v8::Global<v8::Context>>>>,
    _executor: Rc<WorkerInspectorExecutor>,
}

impl WorkerInspectorClient {
    fn new(
        isolate: v8::UnsafeRawIsolatePtr,
        default_context: Rc<RefCell<Option<v8::Global<v8::Context>>>>,
        executor: Rc<WorkerInspectorExecutor>,
    ) -> Self {
        Self {
            isolate: UnsafeCell::new(isolate),
            default_context,
            _executor: executor,
        }
    }
}

impl v8::inspector::V8InspectorClientImpl for WorkerInspectorClient {
    fn deep_serialize<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        _max_depth: i32,
        _parameters: Option<v8::Local<'s, v8::Object>>,
    ) -> Option<v8::inspector::DeepSerializationResult<'s>> {
        let object = v8::Local::<v8::Object>::try_from(value).ok()?;
        v8::tc_scope!(let scope, scope);
        moli_webapi_declare::web_api_object_type(scope, object)?;
        crate::common_runtime::opaque_platform_object()
    }

    #[cfg(feature = "devtools")]
    fn run_message_loop_on_pause(&self, _context_group_id: i32) {
        self._executor.run_pause_loop();
    }

    #[cfg(feature = "devtools")]
    fn quit_message_loop_on_pause(&self) {
        self._executor.task_runner.request_quit_pause_loop();
    }

    fn ensure_default_context_in_group(
        &self,
        context_group_id: i32,
    ) -> Option<v8::Local<'_, v8::Context>> {
        if context_group_id != WORKER_INSPECTOR_CONTEXT_GROUP_ID {
            return None;
        }
        let default_context = self.default_context.borrow();
        let default_context = default_context.as_ref()?;
        let isolate = unsafe { &mut *self.isolate.get() };
        let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(isolate) };
        v8::callback_scope!(unsafe let scope, isolate);
        Some(v8::Local::new(scope, default_context))
    }
}

#[cfg(feature = "devtools")]
struct WorkerInspectorSession {
    // Field order is deliberate: complete native retirement (separate from
    // frontend stop acknowledgement) after releasing all Inspector roots.
    native: v8::inspector::V8InspectorSession,
    retirement: WorkerInspectorSessionRetirement,
}

#[cfg(feature = "devtools")]
struct WorkerInspectorSessionRetirement {
    lifetime: WorkerInspectorSessionLifetime,
    task_runner: WorkerInspectorTaskRunner,
    session_key: String,
}

#[cfg(feature = "devtools")]
impl Drop for WorkerInspectorSessionRetirement {
    fn drop(&mut self) {
        self.task_runner
            .complete_retirement(Some(&self.session_key), &self.lifetime);
    }
}

#[cfg(feature = "devtools")]
impl std::ops::Deref for WorkerInspectorSession {
    type Target = v8::inspector::V8InspectorSession;
    fn deref(&self) -> &Self::Target {
        &self.native
    }
}

pub(super) struct WorkerRuntimeInspector {
    #[cfg(feature = "devtools")]
    frontend: WorkerInspectorFrontend,
    inspector: v8::inspector::V8Inspector,
    default_context: Rc<RefCell<Option<v8::Global<v8::Context>>>>,
    default_execution_context_id: Cell<Option<i64>>,
}

#[cfg(feature = "devtools")]
struct WorkerInspectorFrontend {
    debugger_enabled: bool,
    sessions: RefCell<HashMap<String, Rc<WorkerInspectorSession>>>,
    navigator_emulation: Rc<RefCell<moli_page_types::NavigatorEmulationSessions>>,
    identity: OnceCell<WorkerIdentity>,
    outbound: WorkerInspectorOutbound,
    task_runner: WorkerInspectorTaskRunner,
    parent_tx: mpsc::UnboundedSender<WorkerToParentMessage>,
    shared_worker: bool,
}

#[cfg(feature = "devtools")]
struct WorkerIdentity {
    client: crate::network::ResourceRequestClient,
    inherited: Option<std::sync::Arc<moli_browser_profile::BrowserIdentityProfile>>,
}

struct WorkerInspectorExecutor {
    #[cfg(feature = "devtools")]
    isolate: UnsafeCell<v8::UnsafeRawIsolatePtr>,
    inspector: Weak<WorkerRuntimeInspector>,
    task_runner: WorkerInspectorTaskRunner,
}

impl Drop for WorkerInspectorExecutor {
    fn drop(&mut self) {
        unregister_worker_inspector_executor(self.task_runner.route_id());
    }
}

impl WorkerInspectorExecutor {
    #[cfg(feature = "devtools")]
    fn run_pause_loop(&self) {
        let Some(inspector) = self.inspector.upgrade() else {
            return;
        };
        inspector.forward_active_dispatch_messages();
        if !self.task_runner.begin_pause_loop() {
            return;
        }
        while let Some(task) = self.task_runner.wait_for_pause_task() {
            let isolate = unsafe { &mut *self.isolate.get() };
            let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(isolate) };
            inspector.execute_task(isolate, task);
        }
        self.task_runner.finish_pause_loop();
    }
}

impl WorkerInspectorInterruptExecutor for WorkerInspectorExecutor {
    fn dispatch_interrupt(&self, isolate: v8::UnsafeRawIsolatePtr) {
        self.task_runner.interrupt_callback_started();
        let Some(task) = self.task_runner.claim_interrupt_task() else {
            self.task_runner.request_interrupt_if_needed();
            return;
        };
        if let Some(inspector) = self.inspector.upgrade() {
            let mut isolate_ptr = isolate;
            let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(&mut isolate_ptr) };
            inspector.execute_task(isolate, task);
        }
        self.task_runner.request_interrupt_if_needed();
    }
}

impl WorkerRuntimeInspector {
    pub(super) fn new(
        isolate: &mut v8::Isolate,
        task_runner: WorkerInspectorTaskRunner,
        parent_tx: mpsc::UnboundedSender<WorkerToParentMessage>,
        shared_worker: bool,
        _debugger_enabled: bool,
    ) -> Rc<Self> {
        #[cfg(not(feature = "devtools"))]
        let _ = (parent_tx, shared_worker);
        let isolate_ptr = unsafe { isolate.as_raw_isolate_ptr() };
        let default_context = Rc::new(RefCell::new(None));
        let navigator_emulation = Rc::new(RefCell::new(
            moli_page_types::NavigatorEmulationSessions::default(),
        ));
        isolate.set_slot(navigator_emulation.clone());
        Rc::new_cyclic(|weak_inspector| {
            let executor = Rc::new(WorkerInspectorExecutor {
                #[cfg(feature = "devtools")]
                isolate: UnsafeCell::new(isolate_ptr),
                inspector: weak_inspector.clone(),
                task_runner: task_runner.clone(),
            });
            let interrupt_executor: Rc<dyn WorkerInspectorInterruptExecutor> = executor.clone();
            register_worker_inspector_executor(task_runner.route_id(), &interrupt_executor);
            let inspector_client =
                v8::inspector::V8InspectorClient::new(Box::new(WorkerInspectorClient::new(
                    isolate_ptr,
                    Rc::clone(&default_context),
                    executor.clone(),
                )));
            Self {
                #[cfg(feature = "devtools")]
                frontend: WorkerInspectorFrontend {
                    debugger_enabled: _debugger_enabled,
                    sessions: RefCell::new(HashMap::new()),
                    navigator_emulation,
                    identity: OnceCell::new(),
                    outbound: WorkerInspectorOutbound::default(),
                    task_runner,
                    parent_tx,
                    shared_worker,
                },
                inspector: v8::inspector::V8Inspector::create(isolate, inspector_client),
                default_context,
                default_execution_context_id: Cell::new(None),
            }
        })
    }

    #[cfg(all(test, feature = "devtools"))]
    fn new_for_test(isolate: &mut v8::Isolate) -> Rc<Self> {
        Self::new_for_test_with_debugger(isolate, false)
    }

    #[cfg(all(test, feature = "devtools"))]
    fn new_for_test_with_debugger(isolate: &mut v8::Isolate, debugger_enabled: bool) -> Rc<Self> {
        let (wake_tx, _wake_rx) = mpsc::unbounded_channel();
        let (parent_tx, _parent_rx) = mpsc::unbounded_channel();
        let isolate_handle =
            std::sync::Arc::new(parking_lot::Mutex::new(Some(isolate.thread_safe_handle())));
        let task_runner = WorkerInspectorTaskRunner::new(wake_tx, isolate_handle);
        Self::new(isolate, task_runner, parent_tx, false, debugger_enabled)
    }

    pub(super) fn attach_context<'s>(
        &self,
        context: v8::Local<'s, v8::Context>,
        default_context: v8::Global<v8::Context>,
        script_url: &str,
    ) {
        *self.default_context.borrow_mut() = Some(default_context);
        self.inspector.context_created(
            context,
            WORKER_INSPECTOR_CONTEXT_GROUP_ID,
            v8::inspector::StringView::from(script_url.as_bytes()),
            v8::inspector::StringView::from(script_url.as_bytes()),
            v8::inspector::StringView::from(&br#"{"isDefault":true,"type":"worker"}"#[..]),
        );
        self.default_execution_context_id.set(Some(i64::from(
            v8::inspector::V8Inspector::execution_context_id(context),
        )));
    }

    pub(super) fn context_destroyed<'s>(&self, context: v8::Local<'s, v8::Context>) {
        self.inspector.context_destroyed(context);
    }

    #[cfg(feature = "devtools")]
    pub(super) fn bind_request_client(&self, client: crate::network::ResourceRequestClient) {
        let inherited = client.page_network_policy().browser_identity_override();
        assert!(
            self.frontend
                .identity
                .set(WorkerIdentity { client, inherited })
                .is_ok(),
            "Worker identity must be bound once"
        );
    }

    #[cfg(feature = "devtools")]
    fn update_user_agent_override(&self) {
        let Some(worker) = self.frontend.identity.get() else {
            return;
        };
        let client = &worker.client;
        let base = worker
            .inherited
            .as_deref()
            .unwrap_or_else(|| client.browser_identity());
        let identity = self
            .frontend
            .navigator_emulation
            .borrow()
            .effective_user_agent_override()
            .map(|value| {
                std::sync::Arc::new(
                    moli_browser_profile::BrowserIdentityProfile::from_devtools_override(
                        base,
                        value.user_agent,
                        value.accept_language,
                        None,
                        value.user_agent_metadata,
                    ),
                )
            });
        client
            .page_network_policy()
            .set_browser_identity_override(identity.or_else(|| worker.inherited.clone()));
    }

    #[cfg(test)]
    #[cfg(feature = "devtools")]
    pub(super) fn detach_session(&self, inspector_session_id: Option<&str>) {
        if let Ok(lifetime) = self
            .frontend
            .task_runner
            .retire_lifetime(inspector_session_id)
        {
            self.detach_session_incarnation(inspector_session_id, &lifetime);
        }
    }

    #[cfg(feature = "devtools")]
    fn detach_session_incarnation(
        &self,
        id: Option<&str>,
        lifetime: &WorkerInspectorSessionLifetime,
    ) {
        let key = worker_inspector_session_key(id);
        let mut sessions = self.frontend.sessions.borrow_mut();
        if sessions
            .get(&key)
            .is_some_and(|session| session.retirement.lifetime.matches(lifetime))
        {
            let session = sessions.remove(&key).expect("matching native session");
            drop(sessions);
            // Stop only this session's debugger. V8 exits the pause loop if
            // no remaining agent accepts it, preserving other frontends'
            // pause ownership. Never resume/terminate the whole Worker here.
            session.stop();
            self.frontend
                .outbound
                .0
                .borrow_mut()
                .pending_response_callbacks
                .retain(|(session, _), _| session != &key);
            self.frontend.navigator_emulation.borrow_mut().remove(
                &id.map(|id| moli_page_types::DevToolsSessionKey::Attached(id.to_owned()))
                    .unwrap_or(moli_page_types::DevToolsSessionKey::Primary),
            );
            self.update_user_agent_override();
            // A suspended synchronous dispatch may still own an Rc until a
            // peer resumes execution. Its destructor remains responsible for
            // final Inspector roots; frontend detachment must not wait on it.
            drop(session);
        } else if !lifetime.native_was_created() {
            self.frontend.task_runner.complete_retirement(id, lifetime);
        }
        lifetime.complete_detachment(Ok(()));
    }

    #[cfg(test)]
    #[cfg(feature = "devtools")]
    pub(super) fn attach_session(&self, inspector_session_id: Option<&str>) {
        let lifetime = self
            .frontend
            .task_runner
            .attach_lifetime(inspector_session_id)
            .unwrap();
        self.ensure_session(
            &worker_inspector_session_key(inspector_session_id),
            &lifetime,
        );
    }

    #[cfg(test)]
    #[cfg(feature = "devtools")]
    pub(super) fn dispatch_protocol_message(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        inspector_session_id: Option<&str>,
        raw_json: &str,
    ) -> Result<Vec<RendererRuntimeInspectorMessage>> {
        self.dispatch_protocol_message_with_optional_deferred_response(
            scope,
            inspector_session_id,
            raw_json,
            None,
        )
    }

    #[cfg(test)]
    #[cfg(feature = "devtools")]
    fn dispatch_protocol_message_with_optional_deferred_response(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        inspector_session_id: Option<&str>,
        raw_json: &str,
        deferred_response: Option<RendererRuntimeInspectorResponseSender>,
    ) -> Result<Vec<RendererRuntimeInspectorMessage>> {
        let messages = with_scoped_inspector_microtasks(scope, || {
            self.dispatch_protocol_message_scoped(inspector_session_id, raw_json, deferred_response)
        })?;
        finish_worker_inspector_dispatch(scope);
        Ok(messages)
    }

    #[cfg(test)]
    #[cfg(feature = "devtools")]
    fn dispatch_protocol_message_scoped(
        &self,
        inspector_session_id: Option<&str>,
        raw_json: &str,
        deferred_response: Option<RendererRuntimeInspectorResponseSender>,
    ) -> Result<Vec<RendererRuntimeInspectorMessage>> {
        let lifetime = self
            .frontend
            .task_runner
            .session_lifetime(inspector_session_id)?;
        self.dispatch_protocol_message_for_incarnation(
            inspector_session_id,
            raw_json,
            deferred_response,
            &lifetime,
        )
    }

    #[cfg(feature = "devtools")]
    fn dispatch_protocol_message_for_incarnation(
        &self,
        inspector_session_id: Option<&str>,
        raw_json: &str,
        deferred_response: Option<RendererRuntimeInspectorResponseSender>,
        lifetime: &WorkerInspectorSessionLifetime,
    ) -> Result<Vec<RendererRuntimeInspectorMessage>> {
        let session_key = worker_inspector_session_key(inspector_session_id);
        anyhow::ensure!(lifetime.is_active(), WorkerInspectorError::Detached);
        let dispatch_scope = self
            .frontend
            .outbound
            .push_dispatch_scope(&session_key, None);
        let session = self.ensure_session(&session_key, lifetime);
        if let Some(callback) = deferred_response {
            self.frontend
                .outbound
                .register_response_callback(&session_key, callback);
        }
        if let Some(response) = self.dispatch_emulation(inspector_session_id, raw_json) {
            if let Some(call_id) = response["id"]
                .as_i64()
                .and_then(|id| i32::try_from(id).ok())
            {
                self.frontend
                    .outbound
                    .push_response_value(&session_key, call_id, response);
            }
        } else {
            dispatch_with_runtime_defaults(
                &session,
                raw_json,
                &WorkerInspectorSessionOutput {
                    outbound: &self.frontend.outbound,
                    session_key: &session_key,
                },
            )?;
        }
        let messages = dispatch_scope.finish();
        self.record_execution_context_state(&messages);
        Ok(messages)
    }

    #[cfg(feature = "devtools")]
    fn dispatch_emulation(&self, session_id: Option<&str>, raw_json: &str) -> Option<Value> {
        let command: Value = serde_json::from_str(raw_json).ok()?;
        let key = session_id
            .map(|id| moli_page_types::DevToolsSessionKey::Attached(id.to_owned()))
            .unwrap_or(moli_page_types::DevToolsSessionKey::Primary);
        let invalid =
            |message| Some(json!({"id":command["id"],"error":{"code":-32602,"message":message}}));
        match command["method"].as_str()? {
            "Emulation.setUserAgentOverride" | "Network.setUserAgentOverride" => {
                let Ok(value) = serde_json::from_value::<moli_browser_profile::UserAgentOverride>(
                    command["params"].clone(),
                ) else {
                    return invalid("InvalidParams");
                };
                if let Err(message) = value.validate() {
                    return invalid(message);
                }
                self.frontend
                    .navigator_emulation
                    .borrow_mut()
                    .set_user_agent_override(&key, value);
                self.update_user_agent_override();
            }
            "Emulation.setHardwareConcurrencyOverride" => {
                let value = command["params"]["hardwareConcurrency"]
                    .as_u64()
                    .filter(|value| *value <= i32::MAX as u64)
                    .and_then(|value| std::num::NonZeroU32::new(value as u32));
                let Some(value) = value else {
                    return invalid("HardwareConcurrency must be a positive int32");
                };
                self.frontend
                    .navigator_emulation
                    .borrow_mut()
                    .session_mut(&key)
                    .hardware_concurrency = Some(value);
            }
            "Emulation.setAutomationOverride" => {
                let Some(enabled) = command["params"]["enabled"].as_bool() else {
                    return invalid("InvalidParams");
                };
                self.frontend
                    .navigator_emulation
                    .borrow_mut()
                    .set_automation(&key, enabled);
            }
            "Emulation.setDataSaverOverride" => {
                let value = &command["params"]["dataSaverEnabled"];
                if !value.is_null() && !value.is_boolean() {
                    return invalid("InvalidParams");
                }
                self.frontend
                    .navigator_emulation
                    .borrow_mut()
                    .session_mut(&key)
                    .data_saver = value.as_bool();
            }
            _ => return None,
        }
        Some(json!({"id":command["id"],"result":{}}))
    }

    /// Execute one Inspector route item. Successful protocol dispatches own an
    /// embedder checkpoint when selected by the Worker owner loop.
    pub(super) fn execute_task(
        &self,
        isolate: &mut v8::Isolate,
        task: WorkerInspectorTask,
    ) -> bool {
        // Owner messages for the two Inspector modes use separate queues. An
        // already-published notification must also precede DontInterrupt work
        // if that wake is selected before the environment fallback message.
        #[cfg(feature = "devtools")]
        if !matches!(task, WorkerInspectorTask::EnvironmentInvalidation(_))
            && let Some(invalidation) = self.frontend.task_runner.claim_environment_invalidation()
        {
            invalidation.notify_isolate(isolate);
        }
        let dispatched = match task {
            WorkerInspectorTask::EnvironmentInvalidation(invalidation) => {
                invalidation.notify_isolate(isolate);
                false
            }
            #[cfg(feature = "devtools")]
            WorkerInspectorTask::Devtools(crate::worker::inspector_task_runner::WorkerInspectorProtocolTask::DispatchProtocolMessage {
                lifetime,
                inspector_session_id,
                raw_json,
                deferred_response,
                response_tx,
            }) => {
                let deferred_response = deferred_response.map(|response| {
                    if self.frontend.shared_worker
                        || response.response_delivery()
                            == moli_page_types::RendererInspectorResponseDelivery::SessionSink
                    {
                        response.defer_publication_to_worker_parent(self.frontend.parent_tx.clone())
                    } else {
                        response
                    }
                });
                let result = with_scoped_inspector_microtasks(isolate, || {
                    self.dispatch_protocol_message_for_incarnation(
                        inspector_session_id.as_deref(),
                        &raw_json,
                        deferred_response,
                        &lifetime,
                    )
                });
                if result.is_ok()
                    && worker_runtime_protocol_message_is_run_if_waiting_for_debugger(&raw_json)
                {
                    self.frontend.task_runner.request_resume();
                }
                let dispatched = result.is_ok();
                let _ = response_tx.send(result);
                dispatched
            }
            #[cfg(feature = "devtools")]
            WorkerInspectorTask::Devtools(crate::worker::inspector_task_runner::WorkerInspectorProtocolTask::AttachSession {
                inspector_session_id,
                lifetime,
            }) => {
                if lifetime.is_active() {
                    self.ensure_session(
                        &worker_inspector_session_key(inspector_session_id.as_deref()),
                        &lifetime,
                    );
                }
                false
            }
            #[cfg(feature = "devtools")]
            WorkerInspectorTask::Devtools(crate::worker::inspector_task_runner::WorkerInspectorProtocolTask::DetachSession {
                inspector_session_id,
                lifetime,
            }) => {
                self.detach_session_incarnation(inspector_session_id.as_deref(), &lifetime);
                false
            }
            #[cfg(feature = "devtools")]
            WorkerInspectorTask::Devtools(crate::worker::inspector_task_runner::WorkerInspectorProtocolTask::RunIfWaitingForDebugger) => {
                self.frontend.task_runner.request_resume();
                false
            }
        };
        self.forward_pending_messages();
        dispatched
    }

    #[cfg(feature = "devtools")]
    pub(super) fn take_pending_messages(&self) -> Vec<WorkerRuntimeInspectorMessageBatch> {
        let batches = self.frontend.outbound.take_all();
        for batch in &batches {
            self.record_execution_context_state(&batch.messages);
        }
        batches
            .into_iter()
            .map(worker_runtime_inspector_message_batch)
            .collect()
    }

    #[cfg(feature = "devtools")]
    pub(super) fn worker_script_loaded_messages(&self) -> Vec<WorkerRuntimeInspectorMessageBatch> {
        let sessions = self.frontend.sessions.borrow();
        let mut session_keys = sessions.keys().collect::<Vec<_>>();
        session_keys.sort_unstable();
        session_keys
            .into_iter()
            .map(|session_key| WorkerRuntimeInspectorMessageBatch {
                inspector_session_id: worker_inspector_session_id_from_key(session_key),
                messages: vec![RendererRuntimeInspectorMessage::from_v8_inspector_message(
                    json!({
                        "method": LocalCdpEvent::InspectorWorkerScriptLoaded.method(),
                        "params": {}
                    }),
                )],
            })
            .collect()
    }

    #[cfg(feature = "devtools")]
    fn ensure_session(
        &self,
        session_key: &str,
        lifetime: &WorkerInspectorSessionLifetime,
    ) -> Rc<WorkerInspectorSession> {
        let existing = self.frontend.sessions.borrow().get(session_key).cloned();
        if let Some(session) = existing {
            if session.retirement.lifetime.matches(lifetime) {
                return session;
            }
            // Attach can overtake a queued detach after ingress was revoked.
            // Stop the old incarnation before installing the new callback or
            // session; its paused dispatch may still own a native Rc.
            self.detach_session_incarnation(
                worker_inspector_session_id_from_key(session_key).as_deref(),
                &session.retirement.lifetime,
            );
        }
        let session = self.inspector.connect(
            WORKER_INSPECTOR_CONTEXT_GROUP_ID,
            v8::inspector::Channel::new(Box::new(WorkerInspectorChannel {
                outbound: self.frontend.outbound.clone(),
                session_key: session_key.to_owned(),
                lifetime: lifetime.clone(),
            })),
            v8::inspector::StringView::from(&b"{}"[..]),
            v8::inspector::V8InspectorClientTrustLevel::FullyTrusted,
        );
        session.set_skip_all_pauses(!self.frontend.debugger_enabled);
        lifetime.mark_native_created();
        let session = Rc::new(WorkerInspectorSession {
            native: session,
            retirement: WorkerInspectorSessionRetirement {
                lifetime: lifetime.clone(),
                task_runner: self.frontend.task_runner.clone(),
                session_key: session_key.to_owned(),
            },
        });
        self.frontend
            .sessions
            .borrow_mut()
            .insert(session_key.to_owned(), session.clone());
        session
    }

    #[cfg(feature = "devtools")]
    fn record_execution_context_state(&self, messages: &[RendererRuntimeInspectorMessage]) {
        for message in messages {
            match message {
                RendererRuntimeInspectorMessage::RuntimeContext(
                    crate::protocol_types::RuntimeContextRestoreEvent::Created(event),
                ) => {
                    if event.context_type.as_deref() == Some("worker")
                        && let Some(id) = event.context_id
                    {
                        self.default_execution_context_id.set(Some(id));
                    }
                }
                RendererRuntimeInspectorMessage::RuntimeContext(
                    crate::protocol_types::RuntimeContextRestoreEvent::Destroyed(event),
                ) => {
                    if event.context_id == self.default_execution_context_id.get() {
                        self.default_execution_context_id.set(None);
                    }
                }
                RendererRuntimeInspectorMessage::RuntimeContext(
                    crate::protocol_types::RuntimeContextRestoreEvent::Cleared(_),
                ) => {
                    self.default_execution_context_id.set(None);
                }
                _ => {}
            }
        }
    }

    #[cfg(feature = "devtools")]
    fn forward_pending_messages(&self) {
        let messages = self.take_pending_messages();
        if !messages.is_empty() {
            let _ = self
                .frontend
                .parent_tx
                .send(WorkerToParentMessage::RuntimeInspectorMessages(messages));
        }
    }

    #[cfg(feature = "devtools")]
    fn forward_active_dispatch_messages(&self) {
        let batches = self.frontend.outbound.take_active_dispatch_notifications();
        for batch in &batches {
            self.record_execution_context_state(&batch.messages);
        }
        let messages = batches
            .into_iter()
            .map(worker_runtime_inspector_message_batch)
            .collect::<Vec<_>>();
        if !messages.is_empty() {
            let _ = self
                .frontend
                .parent_tx
                .send(WorkerToParentMessage::RuntimeInspectorMessages(messages));
        }
    }
}

#[cfg(feature = "devtools")]
fn worker_runtime_protocol_message_is_run_if_waiting_for_debugger(raw_json: &str) -> bool {
    serde_json::from_str::<Value>(raw_json).is_ok_and(|value| {
        value
            .get("method")
            .and_then(Value::as_str)
            .is_some_and(|method| method == "Runtime.runIfWaitingForDebugger")
    })
}

#[cfg(feature = "devtools")]
fn worker_inspector_session_key(inspector_session_id: Option<&str>) -> String {
    inspector_session_id
        .filter(|session_id| !session_id.is_empty())
        .unwrap_or(DEFAULT_WORKER_INSPECTOR_SESSION_KEY)
        .to_owned()
}

#[cfg(feature = "devtools")]
fn worker_inspector_session_id_from_key(session_key: &str) -> Option<String> {
    if session_key == DEFAULT_WORKER_INSPECTOR_SESSION_KEY {
        None
    } else {
        Some(session_key.to_owned())
    }
}

#[cfg(feature = "devtools")]
fn coalesce_worker_inspector_messages(
    messages: Vec<WorkerInspectorPendingMessage>,
) -> Vec<WorkerInspectorPendingMessageBatch> {
    let mut batches = Vec::<WorkerInspectorPendingMessageBatch>::new();
    for pending in messages {
        let inspector_session_id = worker_inspector_session_id_from_key(&pending.session_key);
        if let Some(batch) = batches
            .last_mut()
            .filter(|batch| batch.inspector_session_id.as_ref() == inspector_session_id.as_ref())
        {
            batch.messages.push(pending.message);
            continue;
        }
        batches.push(WorkerInspectorPendingMessageBatch {
            inspector_session_id,
            messages: vec![pending.message],
        });
    }
    batches
}

#[cfg(feature = "devtools")]
fn worker_runtime_inspector_message_batch(
    batch: WorkerInspectorPendingMessageBatch,
) -> WorkerRuntimeInspectorMessageBatch {
    WorkerRuntimeInspectorMessageBatch {
        inspector_session_id: batch.inspector_session_id,
        messages: batch.messages,
    }
}

#[cfg(all(test, feature = "devtools"))]
mod tests {
    use super::*;
    use crate::worker::inspector_task_runner::WorkerInspectorTaskMode;
    #[cfg(feature = "devtools")]
    use serde_json::Value;
    #[cfg(feature = "devtools")]
    use serde_json::json;
    use std::pin::pin;

    fn inspector_message(value: Value) -> RendererRuntimeInspectorMessage {
        RendererRuntimeInspectorMessage::from_v8_inspector_message(value)
    }

    fn protocol_response(messages: &[RendererRuntimeInspectorMessage], call_id: i64) -> Value {
        messages
            .iter()
            .find_map(|message| match message {
                RendererRuntimeInspectorMessage::Protocol(message)
                    if message.payload().id_i64() == Some(call_id) =>
                {
                    Some(message.value().clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing worker Inspector response {call_id}: {messages:#?}"))
    }

    fn force_gc_and_report_worker_inspector_policy_for_test(
        scope: &mut v8::PinScope<'_, '_>,
        _args: v8::FunctionCallbackArguments<'_>,
        mut rv: v8::ReturnValue<'_, v8::Value>,
    ) {
        let inspector_policy_is_scoped =
            scope.get_microtasks_policy() == v8::MicrotasksPolicy::Scoped;
        scope.memory_pressure_notification(v8::MemoryPressureLevel::Critical);
        scope.low_memory_notification();
        rv.set(v8::Boolean::new(scope, inspector_policy_is_scoped).into());
    }

    #[tokio::test]
    async fn worker_environment_notifications_precede_inspector_work_without_an_owner_loop_turn() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        let (wake_tx, _wake_rx) = mpsc::unbounded_channel();
        let (parent_tx, _parent_rx) = mpsc::unbounded_channel();
        let task_runner = WorkerInspectorTaskRunner::new(
            wake_tx,
            std::sync::Arc::new(parking_lot::Mutex::new(Some(isolate.thread_safe_handle()))),
        );
        let inspector =
            WorkerRuntimeInspector::new(&mut isolate, task_runner.clone(), parent_tx, false, false);
        let registration = moli_v8_platform::V8PlatformIsolateRegistration::register(
            &mut isolate,
            moli_v8_platform::V8ForegroundTaskWake::queued(|_| {}),
            task_runner.environment_notifier(),
        );
        {
            let scope = pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            inspector.attach_context(
                context,
                v8::Global::new(scope, context),
                "https://worker-environment.test/worker.js",
            );
        }
        let read_defaults = |isolate: &mut v8::Isolate, pump_interrupts: bool| {
            let (response_tx, mut response_rx) = tokio::sync::oneshot::channel();
            assert!(task_runner.append_protocol_message(
                None,
                json!({
                        "id": 1,
                        "method": "Runtime.callFunctionOn",
                        "params": {
                            "functionDeclaration": "function() { return [new Intl.NumberFormat().resolvedOptions().locale, new Intl.DateTimeFormat().resolvedOptions().timeZone, new Date('2024-01-01T00:00:00Z').getTimezoneOffset()]; }",
                            "executionContextId": inspector.default_execution_context_id.get().unwrap(),
                            "returnByValue": true,
                        },
                }).to_string(),
                None,
                response_tx,
            ));
            // Pump explicit owner notifications before the non-interrupting
            // evaluation. No global-version check or normal Worker entry is
            // involved, and a nested pause can consume these same notifications.
            if pump_interrupts {
                while let Some(task) = task_runner.claim_interrupt_task() {
                    assert!(!inspector.execute_task(isolate, task));
                }
            }
            let task = task_runner
                .claim_task(WorkerInspectorTaskMode::DontInterrupt)
                .unwrap();
            assert!(inspector.execute_task(isolate, task));
            let messages = response_rx.try_recv().unwrap().unwrap();
            let response = protocol_response(&messages, 1);
            assert!(response.get("error").is_none(), "{response:#?}");
            response["result"]["result"]["value"].clone()
        };
        let baseline = read_defaults(&mut isolate, true);
        let owner = moli_v8_platform::ProcessEnvironmentOwner::default();
        owner.set_locale(Some("fr_FR")).unwrap();
        owner.set_timezone(Some("Europe/Paris")).unwrap();
        assert_eq!(
            read_defaults(&mut isolate, true),
            json!(["fr-FR", "Europe/Paris", -60])
        );
        owner.set_locale(Some("de_DE")).unwrap();
        owner.set_timezone(Some("Asia/Shanghai")).unwrap();
        // Deliberately choose the non-interrupting command ahead of the
        // mailbox's fallback wake. It still observes both committed changes.
        assert_eq!(
            read_defaults(&mut isolate, false),
            json!(["de-DE", "Asia/Shanghai", -480])
        );
        owner.release();
        assert_eq!(read_defaults(&mut isolate, false), baseline);
        registration.unregister();
        task_runner.dispose(WorkerInspectorError::Closed);
    }

    #[test]
    fn worker_inspector_dispatch_scopes_microtasks_and_restores_owner_policy() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        let inspector = WorkerRuntimeInspector::new_for_test(&mut isolate);
        let context = {
            let scope = pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let callback =
                v8::Function::new(scope, force_gc_and_report_worker_inspector_policy_for_test)
                    .expect("worker test GC callback");
            let key = v8::String::new(scope, "__moliWorkerForceGcAndReportInspectorPolicyForTest")
                .expect("worker test GC callback key");
            assert_eq!(
                context
                    .global(scope)
                    .set(scope, key.into(), callback.into()),
                Some(true),
                "worker test GC callback should install"
            );
            let retained_context = v8::Global::new(scope, context);
            inspector.attach_context(
                context,
                v8::Global::new(scope, context),
                "https://worker-inspector-microtasks.test/worker.js",
            );
            retained_context
        };

        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let messages = inspector
            .dispatch_protocol_message(
                scope,
                None,
                &json!({
                    "id": 81,
                    "method": "Runtime.evaluate",
                    "params": {
                        "expression": r#"(() => {
                            Promise.resolve().then(() => {
                                const values = [];
                                for (let index = 0; index < 5000; index += 1) {
                                    values.push({ index, text: "x".repeat(128) });
                                }
                                globalThis.__workerQueuedAllocationCount = values.length;
                                globalThis.__workerInspectorPolicyWasScoped =
                                    __moliWorkerForceGcAndReportInspectorPolicyForTest();
                            });
                            return "worker-sync-result";
                        })()"#,
                        "awaitPromise": true,
                        "returnByValue": true,
                    }
                })
                .to_string(),
            )
            .expect("worker awaitPromise dispatch");
        let response = protocol_response(&messages, 81);
        assert!(
            response.get("error").is_none(),
            "worker synchronous awaitPromise result must survive its Inspector checkpoint: {response:#?}"
        );
        assert_eq!(
            response["result"]["result"]["value"],
            json!("worker-sync-result")
        );
        assert_eq!(
            scope.get_microtasks_policy(),
            v8::MicrotasksPolicy::Explicit,
            "worker awaitPromise dispatch must restore the owner policy"
        );

        let messages = inspector
            .dispatch_protocol_message(
                scope,
                None,
                &json!({
                    "id": 82,
                    "method": "Runtime.evaluate",
                    "params": {
                        "expression": "({ count: globalThis.__workerQueuedAllocationCount, queuedScoped: globalThis.__workerInspectorPolicyWasScoped, scoped: __moliWorkerForceGcAndReportInspectorPolicyForTest() })",
                        "returnByValue": true,
                    }
                })
                .to_string(),
            )
            .expect("worker non-await Runtime.evaluate dispatch");
        let response = protocol_response(&messages, 82);
        assert_eq!(response["result"]["result"]["value"]["count"], json!(5000));
        assert_eq!(
            response["result"]["result"]["value"]["queuedScoped"],
            json!(true)
        );
        assert_eq!(response["result"]["result"]["value"]["scoped"], json!(true));
        assert_eq!(
            scope.get_microtasks_policy(),
            v8::MicrotasksPolicy::Explicit,
            "worker non-await dispatch must restore the owner policy"
        );
    }

    #[test]
    fn worker_inspector_outbound_captures_dispatch_and_drops_stale_late_response() {
        let outbound = WorkerInspectorOutbound::default();

        let dispatch_scope = outbound.push_dispatch_scope("SID-1", None);
        outbound.push_response_value("SID-1", 1, json!({"id": 1, "result": "command-tail"}));
        let current = dispatch_scope.finish();
        outbound.push_response_value("SID-1", 2, json!({"id": 2, "result": "late"}));

        assert_eq!(
            current,
            vec![inspector_message(
                json!({"id": 1, "result": "command-tail"})
            )],
            "stale worker inspector responses without callbacks must not be forwarded as target lifecycle output"
        );
        assert!(
            outbound.take_all().is_empty(),
            "stale worker late response must not contaminate pending notifications"
        );
    }

    #[test]
    fn worker_debugger_initializes_each_session_with_startup_setting() {
        crate::ensure_v8_for_test();
        for debugger_enabled in [false, true] {
            let mut isolate = v8::Isolate::new(Default::default());
            let inspector =
                WorkerRuntimeInspector::new_for_test_with_debugger(&mut isolate, debugger_enabled);
            let scope = pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            inspector.attach_context(
                context,
                v8::Global::new(scope, context),
                "https://worker-debugger.test/worker.js",
            );
            for key in ["", "peer"] {
                inspector.attach_session(Some(key));
                let state = v8::crdtp::cbor_to_json(
                    &inspector
                        .ensure_session(
                            key,
                            &inspector
                                .frontend
                                .task_runner
                                .session_lifetime(Some(key))
                                .unwrap(),
                        )
                        .state(),
                )
                .expect("worker session state");
                let state: Value = serde_json::from_slice(&state).expect("worker session JSON");
                assert_eq!(state["Debugger"]["skipAllPauses"], !debugger_enabled);
            }
            assert!(inspector.take_pending_messages().is_empty());
            let scope = &mut v8::ContextScope::new(scope, context);
            if !debugger_enabled {
                crate::inspector_session::tests::assert_debugger_defaults(|request| {
                    inspector
                        .dispatch_protocol_message(scope, None, request)
                        .expect("worker Inspector dispatch")
                        .into_iter()
                        .map(RendererRuntimeInspectorMessage::into_v8_inspector_message)
                        .collect()
                });
            }
            inspector
                .dispatch_protocol_message(
                    scope,
                    None,
                    r#"{"id":10,"method":"Debugger.setSkipAllPauses","params":{"skip":false}}"#,
                )
                .expect("explicit worker pause override");
            inspector
                .dispatch_protocol_message(scope, None, r#"{"id":11,"method":"Debugger.enable"}"#)
                .expect("worker Debugger.enable");
            let state = v8::crdtp::cbor_to_json(
                &inspector
                    .ensure_session(
                        "",
                        &inspector
                            .frontend
                            .task_runner
                            .session_lifetime(None)
                            .unwrap(),
                    )
                    .state(),
            )
            .expect("worker state");
            let state: Value = serde_json::from_slice(&state).expect("worker state JSON");
            assert_eq!(state["Debugger"]["skipAllPauses"], false);
        }
    }

    #[test]
    fn worker_runtime_enable_hides_the_internal_stack_capture_limit_response() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let inspector = WorkerRuntimeInspector::new_for_test(&mut isolate);
        let context = {
            let scope = pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            inspector.attach_context(
                context,
                v8::Global::new(scope, context),
                "https://worker-runtime-limit.test/worker.js",
            );
            v8::Global::new(scope, context)
        };
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);

        let (tx, mut rx) = tokio::sync::oneshot::channel();
        inspector
            .dispatch_protocol_message_with_optional_deferred_response(
                scope,
                None,
                r#"{"id":-1,"method":"Runtime.evaluate","params":{"expression":"new Promise(resolve => globalThis.resolveStackCaptureProbe = resolve)","awaitPromise":true}}"#,
                Some(RendererRuntimeInspectorResponseSender::new(-1, tx)),
            )
            .expect("pending frontend evaluation before Runtime.enable");
        let messages = inspector
            .dispatch_protocol_message(scope, None, r#"{"id":41,"method":"Runtime.enable"}"#)
            .expect("worker Runtime.enable dispatch");
        assert_eq!(protocol_response(&messages, 41)["result"], json!({}));
        assert!(
            messages.iter().all(|message| match message {
                RendererRuntimeInspectorMessage::Protocol(message) => message
                    .value()
                    .get("id")
                    .and_then(Value::as_i64)
                    .is_none_or(|call_id| call_id >= 0),
                RendererRuntimeInspectorMessage::RuntimeContext(_) => true,
            }),
            "the private stack-capture command response must not enter worker CDP output: {messages:#?}"
        );
        assert!(
            matches!(
                rx.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ),
            "the internal -1 response must not settle the pending frontend -1 command"
        );
        inspector.dispatch_protocol_message(
            scope,
            None,
            r#"{"id":40,"method":"Runtime.evaluate","params":{"expression":"resolveStackCaptureProbe(7)"}}"#,
        ).expect("resolve frontend evaluation");
        let completion = rx.try_recv().expect("frontend promise response");
        assert_eq!(
            completion
                .output
                .protocol_response(-1)
                .expect("response ID -1")["result"]["result"]["value"],
            json!(7)
        );

        let messages = inspector
            .dispatch_protocol_message(
                scope,
                None,
                r#"{"id":42,"method":"Runtime.setMaxCallStackSizeToCapture","params":{"size":8}}"#,
            )
            .expect("frontend worker stack-capture command");
        assert_eq!(
            protocol_response(&messages, 42)["result"],
            json!({}),
            "the private default must not prevent a frontend override"
        );

        inspector
            .dispatch_protocol_message(scope, None, r#"{"id":43,"method":"Runtime.disable"}"#)
            .expect("disable before checking the session lifecycle");
        crate::inspector_session::tests::assert_session_lifecycle(|request| {
            inspector
                .dispatch_protocol_message(scope, None, request)
                .expect("Worker Inspector dispatch")
                .into_iter()
                .map(RendererRuntimeInspectorMessage::into_v8_inspector_message)
                .collect()
        });
        inspector
            .dispatch_protocol_message(scope, None, r#"{"id":44,"method":"Runtime.disable"}"#)
            .expect("disable the default session before testing independent limits");
        crate::inspector_session::tests::assert_multiple_sessions(|session, request| {
            inspector.attach_session(Some(session));
            inspector
                .dispatch_protocol_message(scope, Some(session), request)
                .expect("Worker Inspector session dispatch")
                .into_iter()
                .map(RendererRuntimeInspectorMessage::into_v8_inspector_message)
                .collect()
        });
    }

    #[test]
    fn worker_internal_response_capture_preserves_frontend_output() {
        let outbound = WorkerInspectorOutbound::default();
        let scope = outbound.push_dispatch_scope("SID-1", None);
        let queued = json!({"id": -1, "result": "queued"});
        let notification = json!({"method": "Runtime.consoleAPICalled", "params": {}});
        outbound.push_response_value("SID-1", -1, queued.clone());
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        outbound.register_response_callback(
            "SID-1",
            RendererRuntimeInspectorResponseSender::new(-1, tx),
        );
        let (peer_tx, mut peer_rx) = tokio::sync::oneshot::channel();
        outbound.register_response_callback(
            "SID-2",
            RendererRuntimeInspectorResponseSender::new(-1, peer_tx),
        );
        let output = WorkerInspectorSessionOutput {
            outbound: &outbound,
            session_key: "SID-1",
        };

        let response = output.capture_internal_response(-1, || {
            outbound.push_response_value("SID-1", -1, json!({"id": -1, "result": "outer"}));
            let nested = output.capture_internal_response(-1, || {
                outbound.push_response_value("SID-2", -1, json!({"id": -1, "result": "peer"}));
                outbound.push_value("SID-1", notification.clone());
                outbound.push_response_value("SID-1", -1, json!({"id": -1, "result": "inner"}));
            });
            assert_eq!(nested, Some(json!({"id": -1, "result": "inner"})));
        });
        assert_eq!(response, Some(json!({"id": -1, "result": "outer"})));
        assert_eq!(
            peer_rx
                .try_recv()
                .expect("peer callback must not be intercepted")
                .output
                .protocol_response(-1),
            Some(&json!({"id": -1, "result": "peer"}))
        );
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        outbound.push_response_value("SID-1", -1, json!({"id": -1, "result": "frontend"}));
        let completion = rx
            .try_recv()
            .expect("frontend callback must remain registered");
        assert_eq!(
            completion.output.protocol_response(-1),
            Some(&json!({"id": -1, "result": "frontend"}))
        );
        assert_eq!(
            scope.finish(),
            vec![inspector_message(queued), inspector_message(notification)]
        );
        assert!(outbound.take_all().is_empty());
    }

    #[test]
    fn worker_internal_response_capture_restores_routing_after_unwind() {
        let outbound = WorkerInspectorOutbound::default();
        let scope = outbound.push_dispatch_scope("SID-1", None);
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        outbound.register_response_callback(
            "SID-1",
            RendererRuntimeInspectorResponseSender::new(-1, tx),
        );
        let output = WorkerInspectorSessionOutput {
            outbound: &outbound,
            session_key: "SID-1",
        };
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                output.capture_internal_response(-1, || panic!("test dispatch unwind"));
            }))
            .is_err()
        );
        outbound.push_response_value("SID-1", -1, json!({"id": -1, "result": {}}));
        assert!(rx.try_recv().is_ok());
        assert!(scope.finish().is_empty());
    }

    #[test]
    fn worker_inspector_outbound_duplicate_response_callback_keeps_existing_callback() {
        let outbound = WorkerInspectorOutbound::default();
        let (first_tx, mut first_rx) = tokio::sync::oneshot::channel();
        let (second_tx, mut second_rx) = tokio::sync::oneshot::channel();

        outbound.register_response_callback(
            "SID-1",
            RendererRuntimeInspectorResponseSender::new(7, first_tx),
        );
        outbound.register_response_callback(
            "SID-1",
            RendererRuntimeInspectorResponseSender::new(7, second_tx),
        );
        outbound.push_response_value("SID-1", 7, json!({"id": 7, "result": "first"}));

        let completion = first_rx.try_recv().expect("first deferred response");
        assert_eq!(completion.call_id, 7);
        assert_eq!(
            completion.output.protocol_response(7),
            Some(&json!({"id": 7, "result": "first"}))
        );
        assert!(matches!(
            second_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ));
        assert!(
            outbound.take_all().is_empty(),
            "duplicate worker callback registration must not leave pending notification output"
        );
    }

    #[test]
    fn worker_inspector_outbound_isolates_callbacks_by_session() {
        let outbound = WorkerInspectorOutbound::default();
        let (first_tx, mut first_rx) = tokio::sync::oneshot::channel();
        let (second_tx, mut second_rx) = tokio::sync::oneshot::channel();

        outbound.register_response_callback(
            "SID-1",
            RendererRuntimeInspectorResponseSender::new(7, first_tx),
        );
        outbound.register_response_callback(
            "SID-2",
            RendererRuntimeInspectorResponseSender::new(7, second_tx),
        );

        outbound.push_response_value("SID-2", 7, json!({"id": 7, "result": "second"}));
        outbound.push_response_value("SID-1", 7, json!({"id": 7, "result": "first"}));

        let first_completion = first_rx.try_recv().expect("first session response");
        assert_eq!(first_completion.call_id, 7);
        assert_eq!(
            first_completion.output.protocol_response(7),
            Some(&json!({"id": 7, "result": "first"}))
        );
        let second_completion = second_rx.try_recv().expect("second session response");
        assert_eq!(second_completion.call_id, 7);
        assert_eq!(
            second_completion.output.protocol_response(7),
            Some(&json!({"id": 7, "result": "second"}))
        );
    }

    #[test]
    fn worker_inspector_outbound_raw_utf16_and_id_validation_preserve_session_authority() {
        let outbound = WorkerInspectorOutbound::default();
        let (peer_tx, mut peer_rx) = tokio::sync::oneshot::channel();
        outbound.register_response_callback(
            "peer",
            RendererRuntimeInspectorResponseSender::new(7, peer_tx),
        );
        for (call_id, raw) in [
            (7, r#"{"id":7,"result":{"value":"\ud800"}}"#),
            (8, r#"{"id":9,"result":{"value":"\udfff"}}"#),
        ] {
            let (tx, mut rx) = tokio::sync::oneshot::channel();
            outbound.register_response_callback(
                "owner",
                RendererRuntimeInspectorResponseSender::new(call_id, tx),
            );
            outbound.push_response_message(
                "owner",
                call_id,
                v8::inspector::StringBuffer::create(v8::inspector::StringView::from(
                    raw.as_bytes(),
                )),
            );
            let completion = rx.try_recv().expect("the owning call completes");
            let response = completion
                .output
                .protocol_response_payload(call_id)
                .unwrap();
            if call_id == 7 {
                assert!(!response.is_materialized());
                assert!(response.to_string().contains(r"\ud800"));
            } else {
                assert_eq!(response.value()["error"]["code"], -32603);
                assert_eq!(response.id_i64(), Some(8));
            }
            assert!(matches!(
                peer_rx.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ));
        }
    }

    #[test]
    fn worker_inspector_outbound_decode_error_settles_only_the_matching_session() {
        let outbound = WorkerInspectorOutbound::default();
        let (first_tx, mut first_rx) = tokio::sync::oneshot::channel();
        let (second_tx, mut second_rx) = tokio::sync::oneshot::channel();
        outbound.register_response_callback(
            "SID-1",
            RendererRuntimeInspectorResponseSender::new(7, first_tx),
        );
        outbound.register_response_callback(
            "SID-2",
            RendererRuntimeInspectorResponseSender::new(7, second_tx),
        );

        let raw = br#"{"id":7,"result":]}"#;
        let message =
            v8::inspector::StringBuffer::create(v8::inspector::StringView::from(&raw[..]));
        outbound.push_response_message("SID-1", 7, message);
        let completion = first_rx
            .try_recv()
            .expect("a malformed response must settle its callback");
        assert_eq!(
            completion.output.protocol_response(7).unwrap()["error"]["code"],
            -32603
        );
        assert!(matches!(
            second_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));

        let raw = br#"{"id":7,"result":{"value":42}}"#;
        let message =
            v8::inspector::StringBuffer::create(v8::inspector::StringView::from(&raw[..]));
        outbound.push_response_message("SID-2", 7, message);
        let completion = second_rx
            .try_recv()
            .expect("the peer session must remain usable");
        assert_eq!(
            completion.output.protocol_response(7).unwrap()["result"]["value"],
            42
        );
        assert!(outbound.take_all().is_empty());
    }

    #[test]
    fn worker_inspector_outbound_tags_peer_session_pending_messages() {
        let outbound = WorkerInspectorOutbound::default();

        let dispatch_scope = outbound.push_dispatch_scope("SID-1", None);
        outbound.push_value(
            "SID-2",
            json!({"method": "Runtime.executionContextCreated"}),
        );
        outbound.push_value("SID-1", json!({"id": 1, "result": {}}));
        let current = dispatch_scope.finish();

        assert_eq!(
            current,
            vec![inspector_message(json!({"id": 1, "result": {}}))]
        );
        assert_eq!(
            outbound.take_all(),
            vec![WorkerInspectorPendingMessageBatch {
                inspector_session_id: Some("SID-2".to_owned()),
                messages: vec![inspector_message(json!({
                    "method": "Runtime.executionContextCreated"
                }))],
            }]
        );
    }

    #[test]
    fn worker_pause_flushes_active_notifications_but_retains_command_response() {
        let outbound = WorkerInspectorOutbound::default();
        let dispatch_scope = outbound.push_dispatch_scope("SID-1", None);
        outbound.push_value("SID-1", json!({"method": "Debugger.paused", "params": {}}));
        outbound.push_response_value("SID-1", 7, json!({"id": 7, "result": {}}));

        assert_eq!(
            outbound.take_active_dispatch_notifications(),
            vec![WorkerInspectorPendingMessageBatch {
                inspector_session_id: Some("SID-1".to_owned()),
                messages: vec![inspector_message(
                    json!({"method": "Debugger.paused", "params": {}})
                )],
            }]
        );
        assert_eq!(
            dispatch_scope.finish(),
            vec![inspector_message(json!({"id": 7, "result": {}}))],
        );
    }

    #[test]
    fn worker_native_inspector_owns_object_namespaces_and_groups() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let inspector = WorkerRuntimeInspector::new_for_test(&mut isolate);
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        inspector.attach_context(
            context,
            v8::Global::new(scope, context),
            "https://worker-native-objects.test/worker.js",
        );
        let scope = &mut v8::ContextScope::new(scope, context);
        crate::inspector_session::tests::object_lifecycle::assert_object_namespaces_and_groups(
            |session, request| {
                inspector.attach_session(Some(session));
                inspector
                    .dispatch_protocol_message(scope, Some(session), request)
                    .expect("Worker native Inspector dispatch")
                    .into_iter()
                    .map(RendererRuntimeInspectorMessage::into_v8_inspector_message)
                    .collect()
            },
        );
    }

    #[test]
    fn worker_inspector_survives_values_too_deep_to_return() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let inspector = WorkerRuntimeInspector::new_for_test(&mut isolate);
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        inspector.attach_context(
            context,
            v8::Global::new(scope, context),
            "https://worker-deep-values.test/worker.js",
        );
        let scope = &mut v8::ContextScope::new(scope, context);
        inspector.attach_session(Some("SID"));
        crate::inspector_session::tests::assert_too_deep_values_fail_alone(|request| {
            inspector
                .dispatch_protocol_message(scope, Some("SID"), request)
                .expect("Worker native Inspector dispatch")
                .into_iter()
                .map(RendererRuntimeInspectorMessage::into_v8_inspector_message)
                .collect()
        });
    }

    #[test]
    fn worker_inspector_session_churn_reclaims_retired_runner_entries() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let inspector = WorkerRuntimeInspector::new_for_test(&mut isolate);
        let initial_sessions = inspector.frontend.task_runner.session_count();
        for index in 0..4096 {
            let id = format!("churn-{index}");
            inspector.attach_session(Some(&id));
            let lifetime = inspector
                .frontend
                .task_runner
                .session_lifetime(Some(&id))
                .unwrap();
            let mut retired = lifetime.retirement();
            inspector.detach_session(Some(&id));
            retired.try_recv().unwrap().unwrap();
            assert!(!lifetime.is_active());
        }
        assert!(inspector.frontend.sessions.borrow().is_empty());
        assert_eq!(
            inspector.frontend.task_runner.session_count(),
            initial_sessions
        );
    }

    #[test]
    fn detached_worker_inspector_session_is_not_lazily_recreated() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let inspector = WorkerRuntimeInspector::new_for_test(&mut isolate);
        inspector.attach_session(Some("SID-detached"));
        inspector.detach_session(Some("SID-detached"));

        assert_eq!(
            inspector
                .dispatch_protocol_message_scoped(
                    Some("SID-detached"),
                    &json!({"id": 1, "method": "Runtime.enable"}).to_string(),
                    None,
                )
                .expect_err("detached session must reject a queued late command")
                .downcast::<crate::runtime::WorkerInspectorError>()
                .unwrap(),
            crate::runtime::WorkerInspectorError::Detached
        );
    }
    #[test]
    fn worker_native_retirement_receipt_follows_last_owner_and_frees_inspector_roots() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let inspector = WorkerRuntimeInspector::new_for_test(&mut isolate);
        inspector.attach_session(Some("A"));
        let initial_sessions = inspector.frontend.task_runner.session_count();
        let (id, weak) = {
            let scope = pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            inspector.attach_context(
                context,
                v8::Global::new(scope, context),
                "https://worker-roots.test/worker.js",
            );
            let scope = &mut v8::ContextScope::new(scope, context);
            let response = inspector.dispatch_protocol_message(scope, Some("A"), r#"{"id":1,"method":"Runtime.evaluate","params":{"expression":"({tag:'only-inspector'})","objectGroup":"same"}}"#).unwrap();
            let id = protocol_response(&response, 1)["result"]["result"]["objectId"]
                .as_str()
                .unwrap()
                .to_owned();
            let session = inspector.frontend.sessions.borrow()["A"].clone();
            let (value, _, _) = session
                .unwrap_object(scope, v8::inspector::StringView::from(id.as_bytes()))
                .unwrap();
            (
                id,
                v8::Weak::new(scope, value.try_cast::<v8::Object>().unwrap()),
            )
        };
        let held = inspector.frontend.sessions.borrow()["A"].clone();
        let lifetime = inspector
            .frontend
            .task_runner
            .retire_lifetime(Some("A"))
            .unwrap();
        let mut receipt = lifetime.retirement();
        inspector.detach_session_incarnation(Some("A"), &lifetime);
        assert_eq!(
            inspector.frontend.task_runner.session_count(),
            initial_sessions
        );
        isolate.clear_kept_objects();
        isolate.low_memory_notification();
        assert!(!weak.is_empty());
        assert!(matches!(
            receipt.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        drop(held);
        assert_eq!(
            inspector.frontend.task_runner.session_count(),
            initial_sessions - 1
        );
        receipt
            .try_recv()
            .expect("the native destructor settles the receipt")
            .unwrap();
        isolate.clear_kept_objects();
        isolate.low_memory_notification();
        assert!(weak.is_empty(), "the native session released {id}");
    }

    #[test]
    fn retired_worker_channel_cannot_settle_a_reused_wire_call_id() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let inspector = WorkerRuntimeInspector::new_for_test(&mut isolate);
        inspector.attach_session(Some("A"));
        inspector.attach_session(Some("B"));
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        inspector.attach_context(
            context,
            v8::Global::new(scope, context),
            "https://worker-channel.test/worker.js",
        );
        let scope = &mut v8::ContextScope::new(scope, context);
        let (tx, mut old_reply) = tokio::sync::oneshot::channel();
        inspector.dispatch_protocol_message_with_optional_deferred_response(scope, Some("A"), r#"{"id":99,"method":"Runtime.evaluate","params":{"expression":"new Promise(resolve => globalThis.resolveOld = resolve)","awaitPromise":true}}"#, Some(RendererRuntimeInspectorResponseSender::new(99, tx))).unwrap();
        let old_session = inspector.frontend.sessions.borrow()["A"].clone();
        inspector.detach_session(Some("A"));
        assert!(matches!(
            old_reply.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ));
        inspector.attach_session(Some("A"));
        let (tx, mut new_reply) = tokio::sync::oneshot::channel();
        inspector.dispatch_protocol_message_with_optional_deferred_response(scope, Some("A"), r#"{"id":99,"method":"Runtime.evaluate","params":{"expression":"new Promise(resolve => globalThis.resolveNew = resolve)","awaitPromise":true,"returnByValue":true}}"#, Some(RendererRuntimeInspectorResponseSender::new(99, tx))).unwrap();
        inspector.dispatch_protocol_message(scope, Some("B"), r#"{"id":1,"method":"Runtime.evaluate","params":{"expression":"resolveOld('old')"}}"#).unwrap();
        assert!(
            matches!(
                new_reply.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ),
            "a retired channel must not claim the successor's response slot"
        );
        inspector.dispatch_protocol_message(scope, Some("B"), r#"{"id":2,"method":"Runtime.evaluate","params":{"expression":"resolveNew('new')"}}"#).unwrap();
        let completion = new_reply.try_recv().unwrap();
        assert_eq!(
            completion.output.protocol_response(99).unwrap()["result"]["result"]["value"],
            "new"
        );
        drop(old_session);
    }
}

#[cfg(not(feature = "devtools"))]
impl WorkerRuntimeInspector {
    pub(super) fn take_pending_messages(&self) -> Vec<WorkerRuntimeInspectorMessageBatch> {
        Vec::new()
    }
    pub(super) fn worker_script_loaded_messages(&self) -> Vec<WorkerRuntimeInspectorMessageBatch> {
        Vec::new()
    }
    fn forward_pending_messages(&self) {}
}
