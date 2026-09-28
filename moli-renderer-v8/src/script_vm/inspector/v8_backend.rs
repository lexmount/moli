#[cfg(feature = "devtools")]
use super::InspectorOutbound;
use super::ReportedExecutionContext;
use super::context_registry::{
    DocumentInspectorContextGroupId, DocumentInspectorContextRegistrationId,
    DocumentInspectorContextRegistry,
};
#[cfg(feature = "devtools")]
use crate::runtime::RendererDevToolsPageCommand;
mod interrupt;
#[cfg(test)]
mod page_target_tests;
mod page_targets;

use page_targets::RendererInspectorPageTargets;

#[cfg(feature = "devtools")]
use crate::devtools::ingress::io::RendererInspectorIoCommand;
use crate::devtools::ingress::io::RendererInspectorIoIngress;
#[cfg(feature = "devtools")]
use crate::devtools::ingress::main::{
    RendererInspectorMainCommand, RendererInspectorMainIngress, RendererInspectorMainOwnerDispatch,
};
use crate::devtools::pause::RendererInspectorPauseBridge;
use crate::devtools::route::RendererInspectorSessionExecutorRouteId;
use crate::devtools::target::RendererDevToolsTargetHandle;
#[cfg(feature = "devtools")]
use crate::inspector_microtasks::with_scoped_inspector_microtasks;
#[cfg(feature = "devtools")]
use crate::inspector_session::InspectorSessionOutput;
#[cfg(feature = "devtools")]
use crate::runtime::{
    NestedNativeInspectorRequest, RendererOwnerReply, RendererPageCommand,
    RendererRuntimeCommandOutput, RendererRuntimeInspectorMessage,
    RendererRuntimeInspectorResponseSender,
};
#[cfg(feature = "devtools")]
use crate::runtime::{
    RendererDevToolsIoCommandKind, RendererDevToolsIoCommandPayload,
    RendererDevToolsMainNestedDispatch,
};
#[cfg(feature = "devtools")]
use crate::runtime::{
    dispatch_nested_main_beforeunload, dispatch_nested_main_page_command,
    nested_main_beforeunload_is_allowed,
};
#[cfg(feature = "devtools")]
pub(crate) use interrupt::dispatch_inspector_main_owner_wake;
pub(in crate::script_vm) use interrupt::finish_page_close_termination;
use interrupt::{
    allocate_session_executor_route_id, dispatch_inspector_interrupt, register_session_executor,
    unregister_session_executor,
};
pub(crate) use interrupt::{dispatch_inspector_io_owner_wake, page_close_termination_active};
#[cfg(feature = "devtools")]
use moli_page_types::V8InspectorSessionState;
#[cfg(feature = "devtools")]
use moli_page_types::{DevToolsSessionKey, RendererDevToolsAgentToken};
#[cfg(feature = "devtools")]
use serde_json::json;
use std::{
    cell::{Cell, OnceCell, RefCell, UnsafeCell},
    collections::HashMap,
    rc::{Rc, Weak},
    sync::atomic::{AtomicI64, Ordering},
};

struct RendererInspectorClient {
    isolate: UnsafeCell<v8::UnsafeRawIsolatePtr>,
    context_registry: DocumentInspectorContextRegistry,
    unique_id_state: Rc<RendererInspectorClientUniqueIdState>,
    #[cfg(feature = "devtools")]
    page_targets: RendererInspectorPageTargets,
}

#[derive(Clone)]
#[cfg(feature = "devtools")]
struct RendererInspectorSessionRoute {
    session: Weak<v8::inspector::V8InspectorSession>,
    outbound: InspectorOutbound,
    agent_token: RendererDevToolsAgentToken,
    session_key: DevToolsSessionKey,
}

#[cfg(feature = "devtools")]
pub(super) struct RendererInspectorSessionExecutorRegistration {
    session_executor: Weak<RendererInspectorSessionExecutorLocal>,
    context_group_id: i32,
    agent_token: RendererDevToolsAgentToken,
    session_key: DevToolsSessionKey,
    session: Weak<v8::inspector::V8InspectorSession>,
}

struct RendererInspectorSessionExecutorLocal {
    execution_stop: Rc<Cell<bool>>,
    isolate: UnsafeCell<v8::UnsafeRawIsolatePtr>,
    #[cfg(feature = "devtools")]
    native_inspector: Weak<OnceCell<v8::inspector::V8Inspector>>,
    target: RendererDevToolsTargetHandle,
    route_id: RendererInspectorSessionExecutorRouteId,
    page_targets: RendererInspectorPageTargets,
    isolate_environment_ingress: Option<RendererInspectorIoIngress>,
    #[cfg(feature = "devtools")]
    output_journal: RefCell<Option<crate::runtime::RendererTurnOutputJournal>>,
    #[cfg(feature = "devtools")]
    sessions: RefCell<HashMap<(i32, DevToolsSessionKey), RendererInspectorSessionRoute>>,
    #[cfg(feature = "devtools")]
    interrupt_sessions: RefCell<
        HashMap<(RendererDevToolsAgentToken, DevToolsSessionKey), RendererInspectorSessionRoute>,
    >,
}

#[cfg(feature = "devtools")]
enum RendererInspectorNestedCommand {
    EnvironmentInvalidation(moli_v8_platform::ProcessEnvironmentInvalidation),
    Main(RendererInspectorMainCommand),
    Io(RendererInspectorIoCommand),
}

impl Drop for RendererInspectorSessionExecutorLocal {
    fn drop(&mut self) {
        self.target.finish_page_close();
        if let Some(environment) = &self.isolate_environment_ingress {
            environment.unregister_page_pause_wake(self.route_id);
        }
        unregister_session_executor(self.route_id);
        #[cfg(feature = "devtools")]
        self.target
            .main_ref()
            .close("Inspector session executor was destroyed");
        self.target
            .io_ref()
            .close("Inspector session executor was destroyed");
    }
}

#[cfg(feature = "devtools")]
impl Drop for RendererInspectorSessionExecutorRegistration {
    fn drop(&mut self) {
        let Some(session_executor) = self.session_executor.upgrade() else {
            return;
        };
        let key = (self.context_group_id, self.session_key.clone());
        let mut sessions = session_executor.sessions.borrow_mut();
        if sessions
            .get(&key)
            .is_some_and(|entry| Weak::ptr_eq(&entry.session, &self.session))
        {
            sessions.remove(&key);
        }
        let interrupt_key = (self.agent_token, self.session_key.clone());
        let mut interrupt_sessions = session_executor.interrupt_sessions.borrow_mut();
        if interrupt_sessions
            .get(&interrupt_key)
            .is_some_and(|entry| Weak::ptr_eq(&entry.session, &self.session))
        {
            interrupt_sessions.remove(&interrupt_key);
        }
    }
}

impl RendererInspectorSessionExecutorLocal {
    fn new(
        isolate: v8::UnsafeRawIsolatePtr,
        #[cfg(feature = "devtools")] native_inspector: Weak<OnceCell<v8::inspector::V8Inspector>>,
        target: RendererDevToolsTargetHandle,
        route_id: RendererInspectorSessionExecutorRouteId,
        page_targets: RendererInspectorPageTargets,
        isolate_environment_ingress: Option<RendererInspectorIoIngress>,
    ) -> Rc<Self> {
        debug_assert_eq!(target.io_ref().route_id(), Some(route_id));
        let session_executor = Rc::new(Self {
            execution_stop: Rc::default(),
            isolate: UnsafeCell::new(isolate),
            #[cfg(feature = "devtools")]
            native_inspector,
            target,
            route_id,
            page_targets,
            isolate_environment_ingress,
            #[cfg(feature = "devtools")]
            output_journal: RefCell::new(None),
            #[cfg(feature = "devtools")]
            sessions: RefCell::new(HashMap::new()),
            #[cfg(feature = "devtools")]
            interrupt_sessions: RefCell::new(HashMap::new()),
        });
        register_session_executor(route_id, &session_executor);
        session_executor
    }

    #[cfg(feature = "devtools")]
    fn register_session(
        self: &Rc<Self>,
        context_group_id: DocumentInspectorContextGroupId,
        agent_token: RendererDevToolsAgentToken,
        session_key: DevToolsSessionKey,
        session: &Rc<v8::inspector::V8InspectorSession>,
        outbound: InspectorOutbound,
    ) -> RendererInspectorSessionExecutorRegistration {
        let weak_session = Rc::downgrade(session);
        let route = RendererInspectorSessionRoute {
            session: weak_session.clone(),
            outbound,
            agent_token,
            session_key: session_key.clone(),
        };
        self.sessions
            .borrow_mut()
            .insert((context_group_id.get(), session_key.clone()), route.clone());
        // Context groups may overlap briefly during document replacement.
        // Active-JS interrupts carry the stable renderer-agent identity rather
        // than a V8 context-group id, so keep an explicit latest-registration
        // index instead of depending on HashMap iteration order.
        self.interrupt_sessions
            .borrow_mut()
            .insert((agent_token, session_key.clone()), route);
        RendererInspectorSessionExecutorRegistration {
            session_executor: Rc::downgrade(self),
            context_group_id: context_group_id.get(),
            agent_token,
            session_key,
            session: weak_session,
        }
    }

    #[cfg(feature = "devtools")]
    fn run_message_loop_on_pause(&self, context_group_id: i32) {
        let Some(pause_loop_policy) = self.target.pause_ref().enter_pause() else {
            return;
        };
        let mut prefer_main = true;
        let exit_reason = loop {
            let work = self.target.pause_ref().wait_for_pause_work(|| {
                // These are actual posted owner tasks, not an environment-version
                // check. Service them in both pause modes, before a following
                // Inspector observation; they never execute page JavaScript.
                if let Some(invalidation) =
                    self.environment_ingress().claim_environment_invalidation()
                {
                    return Some(RendererInspectorNestedCommand::EnvironmentInvalidation(
                        invalidation,
                    ));
                }
                let command = match pause_loop_policy {
                    crate::devtools::pause::RendererInspectorPauseLoopPolicy::IoOnly => self
                        .target
                        .io_ref()
                        .claim_for_pause()
                        .map(RendererInspectorNestedCommand::Io),
                    crate::devtools::pause::RendererInspectorPauseLoopPolicy::MainAndIo
                        if prefer_main =>
                    {
                        self.target
                            .main_ref()
                            .claim_for_pause(nested_main_beforeunload_is_allowed())
                            .map(RendererInspectorNestedCommand::Main)
                            .or_else(|| {
                                self.target
                                    .io_ref()
                                    .claim_for_pause()
                                    .map(RendererInspectorNestedCommand::Io)
                            })
                    }
                    crate::devtools::pause::RendererInspectorPauseLoopPolicy::MainAndIo => self
                        .target
                        .io_ref()
                        .claim_for_pause()
                        .map(RendererInspectorNestedCommand::Io)
                        .or_else(|| {
                            self.target
                                .main_ref()
                                .claim_for_pause(nested_main_beforeunload_is_allowed())
                                .map(RendererInspectorNestedCommand::Main)
                        }),
                };
                if command.is_some()
                    && pause_loop_policy
                        == crate::devtools::pause::RendererInspectorPauseLoopPolicy::MainAndIo
                {
                    prefer_main = !prefer_main;
                }
                command
            });
            let command = match work {
                Ok(command) => command,
                Err(reason) => break reason,
            };
            match command {
                RendererInspectorNestedCommand::EnvironmentInvalidation(invalidation) => {
                    let isolate = unsafe { &mut *self.isolate.get() };
                    let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(isolate) };
                    invalidation.notify_isolate(isolate);
                }
                RendererInspectorNestedCommand::Main(command) => {
                    self.dispatch_main_command(context_group_id, command);
                }
                RendererInspectorNestedCommand::Io(command) => {
                    self.dispatch_io_command(context_group_id, command);
                }
            }
        };
        if exit_reason
            == crate::devtools::pause::RendererInspectorPauseExitReason::DocumentReplacement
        {
            // Like Chromium's UnpauseAndTerminate, unwind the paused old
            // document before preparing its replacement on the owner thread.
            // Later pauses observe the same renderer preparation scope until
            // it commits or is discarded. No debugger setting leaks
            // into the replacement document's Inspector restore snapshots.
            let sessions: Vec<_> = self
                .sessions
                .borrow()
                .iter()
                .filter(|((group, _), _)| *group == context_group_id)
                .filter_map(|(_, route)| route.session.upgrade())
                .collect();
            for session in sessions {
                session.resume(true);
            }
        }
        self.target.pause_ref().leave_pause();
    }

    fn environment_ingress(&self) -> &RendererInspectorIoIngress {
        self.isolate_environment_ingress
            .as_ref()
            .unwrap_or_else(|| self.target.io_ref())
    }

    #[cfg(feature = "devtools")]
    fn dispatch_io_command(&self, context_group_id: i32, command: RendererInspectorIoCommand) {
        let session_key = command.ticket().session().clone();
        let session = self
            .sessions
            .borrow()
            .get(&(context_group_id, session_key))
            .filter(|session| session.agent_token == command.agent_token)
            .cloned();
        self.dispatch_io_command_to_session(command, session);
    }

    #[cfg(feature = "devtools")]
    fn dispatch_main_command(
        &self,
        context_group_id: i32,
        mut command: RendererInspectorMainCommand,
    ) {
        match command.nested_dispatch() {
            RendererDevToolsMainNestedDispatch::BeforeUnload => {
                let first_dispatch = self.target.main_ref().first_dispatch_guard(&mut command);
                let reply_tx = command.into_nested_beforeunload_reply();
                // SAFETY: V8 synchronously called this pause loop on the owner
                // thread with this isolate entered. Reuse its callback scope;
                // borrowing the ScriptVm's isolate holder again would reenter
                // the suspended owner's mutable isolate borrow.
                let isolate = unsafe { &mut *self.isolate.get() };
                let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(isolate) };
                v8::callback_scope!(unsafe let scope, isolate);
                let result = dispatch_nested_main_beforeunload(scope, first_dispatch)
                    .map(|output| RendererOwnerReply::AsyncPageCommandRan(Box::new(output)));
                let _ = reply_tx.send(result);
                return;
            }
            RendererDevToolsMainNestedDispatch::PageAgent => {
                let first_dispatch = self.target.main_ref().first_dispatch_guard(&mut command);
                let (page_command, reply_tx) = command.into_nested_agent_parts();
                let result = dispatch_nested_main_page_command(page_command, first_dispatch)
                    .map(|output| RendererOwnerReply::AsyncPageCommandRan(Box::new(output)));
                let _ = reply_tx.send(result);
                return;
            }
            RendererDevToolsMainNestedDispatch::InspectorSession
            | RendererDevToolsMainNestedDispatch::NativeInspectorSession => {}
            RendererDevToolsMainNestedDispatch::OwnerOnly => {
                unreachable!("an owner-only Main command cannot be claimed by the pause loop")
            }
        }
        let session_key = command.ticket().session().clone();
        let session = self
            .sessions
            .borrow()
            .get(&(context_group_id, session_key))
            .filter(|session| session.agent_token == command.agent_token)
            .cloned();
        if command.nested_dispatch() == RendererDevToolsMainNestedDispatch::NativeInspectorSession {
            self.dispatch_native_main_command_to_session(command, session);
        } else {
            self.dispatch_main_command_to_session(context_group_id, command, session);
        }
    }

    #[cfg(feature = "devtools")]
    fn dispatch_native_main_command_to_session(
        &self,
        mut command: RendererInspectorMainCommand,
        session: Option<RendererInspectorSessionRoute>,
    ) {
        let mut first_dispatch = self.target.main_ref().first_dispatch_guard(&mut command);
        let (page_command, reply_tx) = command.into_nested_agent_parts();
        let RendererPageCommand::DevTools(RendererDevToolsPageCommand::Native(call)) = page_command
        else {
            unreachable!("native Inspector dispatch must retain its native terminal")
        };
        first_dispatch.release();
        let session = session
            .as_ref()
            .ok_or("Inspector session is not available")
            .and_then(|route| {
                route
                    .session
                    .upgrade()
                    .map(|session| (route, session))
                    .ok_or("Inspector session has been detached")
            });
        let command = match call.nested_inspector_request() {
            NestedNativeInspectorRequest::RemoveRuntimeBinding(name) => {
                let output = session
                    .and_then(|(route, v8_session)| {
                        const INTERNAL_REMOVE_BINDING_ID: i32 = 900_006;
                        let raw_json = json!({
                            "id": INTERNAL_REMOVE_BINDING_ID,
                            "method": "Runtime.removeBinding",
                            "params": {"name": name},
                        })
                        .to_string();
                        let response = route
                            .outbound
                            .capture_internal_response(INTERNAL_REMOVE_BINDING_ID, || {
                                v8_session.dispatch_protocol_message(
                                    v8::inspector::StringView::from(raw_json.as_bytes()),
                                )
                            })
                            .ok_or("Runtime binding command did not complete")?;
                        let messages = if response.get("error").is_some() {
                            vec![RendererRuntimeInspectorMessage::protocol(response)]
                        } else {
                            Vec::new()
                        };
                        let mut output = RendererRuntimeCommandOutput::from_messages(messages);
                        output.set_v8_state_update(V8InspectorSessionState::from_bytes(
                            v8_session.state(),
                        ));
                        Ok(output)
                    })
                    .map_err(str::to_owned);
                call.into_runtime_binding_removal_commit(output)
            }
            NestedNativeInspectorRequest::ResolveOverlayNode(object_id) => {
                let node = session
                    .and_then(|(_, v8_session)| {
                        self.overlay_node_for_runtime_object(&v8_session, object_id)
                            .ok_or("Could not find node with given id")
                    })
                    .map_err(str::to_owned);
                call.into_overlay_node_commit(node)
            }
        };
        // The Inspector stage uses the live session. Only the resolved command
        // and its original terminal cross back to the native Page agent.
        let result = dispatch_nested_main_page_command(command, first_dispatch)
            .map(|output| RendererOwnerReply::AsyncPageCommandRan(Box::new(output)));
        let _ = reply_tx.send(result);
    }

    #[cfg(feature = "devtools")]
    fn overlay_node_for_runtime_object(
        &self,
        session: &v8::inspector::V8InspectorSession,
        object_id: &str,
    ) -> Option<u32> {
        // The pause callback already runs inside this isolate on its owner thread.
        let isolate =
            unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(&mut *self.isolate.get()) };
        let scope = std::pin::pin!(v8::HandleScope::new(isolate));
        let scope = &mut scope.init();
        let context = v8::Global::new(&*scope, scope.try_get_entered_or_microtask_context()?);
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);
        let (runtime, handle) =
            super::super::unwrap_live_inspector_node(scope, session, object_id)?;
        unsafe { &*runtime }.renderer_backend_node_id_for_live_handle(handle)
    }

    #[cfg(feature = "devtools")]
    fn dispatch_next_io_command_from_interrupt(&self) {
        let Some(command) = self.target.io_ref().claim_for_interrupt() else {
            return;
        };
        let session_key = command.ticket().session();
        let session = self
            .interrupt_sessions
            .borrow()
            .get(&(command.agent_token, session_key.clone()))
            .cloned();
        self.dispatch_io_command_to_session(command, session);
    }

    #[cfg(feature = "devtools")]
    fn dispatch_next_io_command_from_owner(&self) -> bool {
        let Some(command) = self.target.io_ref().claim_for_owner() else {
            return false;
        };
        let session_key = command.ticket().session();
        let session = self
            .interrupt_sessions
            .borrow()
            .get(&(command.agent_token, session_key.clone()))
            .cloned();
        let completes_termination = command.completes_idle_termination() && session.is_some();
        self.dispatch_io_command_to_session(command, session);
        completes_termination
    }

    #[cfg(feature = "devtools")]
    fn claim_next_main_command_from_owner(&self) -> Option<RendererInspectorMainOwnerDispatch> {
        let command = self.target.main_ref().claim_for_owner()?;
        Some(self.target.main_ref().prepare_owner_dispatch(command))
    }

    #[cfg(feature = "devtools")]
    fn dispatch_main_command_to_session(
        &self,
        context_group_id: i32,
        mut command: RendererInspectorMainCommand,
        session: Option<RendererInspectorSessionRoute>,
    ) {
        let mut first_dispatch = self.target.main_ref().first_dispatch_guard(&mut command);
        let Some(session) = session else {
            first_dispatch.reject("Inspector session is not available");
            return;
        };
        let Some(v8_session) = session.session.upgrade() else {
            let (_, _, response) = command.into_protocol_parts();
            let response = session.outbound.route_frontend_response(response);
            send_inspector_dispatch_error(Some(response), "Inspector session has been detached");
            first_dispatch.release();
            return;
        };
        let _command_dispatch = self.target.pause_ref().begin_command_dispatch(
            command.command_id(),
            command.ticket(),
            command.pause_effect(),
            Some(command.response().call_id()),
        );
        let (_, request, response) = command.into_protocol_parts();
        let raw_json = request.json;
        let private_call = request
            .webdriver_script_bindings
            .map(|bindings| {
                self.prepare_webdriver_script(context_group_id, &v8_session, &raw_json, bindings)
            })
            .transpose();
        let private_call = match private_call {
            Ok(private_call) => private_call,
            Err(error) => {
                let response = session.outbound.route_frontend_response(response);
                send_inspector_dispatch_error(Some(response), &error.to_string());
                first_dispatch.release();
                return;
            }
        };
        session
            .outbound
            .register_frontend_response_callback(response);
        first_dispatch.release();
        if let Some(private_call) = private_call {
            // The nested pause loop already runs inside this isolate on its
            // owner thread. The prepared call enters the target realm.
            let isolate =
                unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(&mut *self.isolate.get()) };
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            private_call.dispatch(&mut scope.init());
        } else {
            v8_session
                .dispatch_protocol_message(v8::inspector::StringView::from(raw_json.as_bytes()));
        }
        self.target.pause_ref().record_v8_state_update(
            session.agent_token,
            session.session_key,
            V8InspectorSessionState::from_bytes(v8_session.state()),
        );
    }

    #[cfg(feature = "devtools")]
    fn prepare_webdriver_script<'session>(
        &self,
        context_group_id: i32,
        session: &'session v8::inspector::V8InspectorSession,
        raw_json: &str,
        bindings: moli_page_types::RendererWebDriverScriptBindings,
    ) -> anyhow::Result<super::PreparedWebDriverScript<'session>> {
        use anyhow::Context as _;
        let inspector = self.native_inspector.upgrade();
        let inspector = inspector
            .as_ref()
            .and_then(|inspector| inspector.get())
            .context("Inspector backend is not available")?;
        let context = self
            .page_targets
            .default_context_for_group(context_group_id)
            .context("Inspector context group has no live default realm")?;
        // This always runs on the paused Inspector isolate.
        let isolate =
            unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(&mut *self.isolate.get()) };
        let scope = std::pin::pin!(v8::HandleScope::new(isolate));
        let scope = &mut scope.init();
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);
        super::PreparedWebDriverScript::prepare(
            scope, inspector, session, context, raw_json, bindings,
        )
    }

    #[cfg(feature = "devtools")]
    fn publish_native_response(
        &self,
        agent: RendererDevToolsAgentToken,
        session: DevToolsSessionKey,
        response: RendererRuntimeInspectorResponseSender,
        message: serde_json::Value,
    ) {
        let response = if response.response_delivery()
            == moli_page_types::RendererInspectorResponseDelivery::SessionSink
        {
            let journal = self
                .output_journal
                .borrow()
                .clone()
                .expect("native frontend response has a Page output journal");
            let attachment = response
                .renderer_agent_attachment_id()
                .expect("native frontend response has an attachment");
            response.route_to_devtools_session_output(
                crate::runtime::RendererDevToolsSessionOutputHost::new(
                    agent, session, attachment, journal,
                ),
            )
        } else {
            response
        };
        let _ = response.send(message);
    }

    #[cfg(feature = "devtools")]
    fn dispatch_io_command_to_session(
        &self,
        mut command: RendererInspectorIoCommand,
        session: Option<RendererInspectorSessionRoute>,
    ) {
        let mut first_dispatch = self.target.io_ref().first_dispatch_guard(&mut command);
        let agent_token = command.agent_token;
        let session_key = command.ticket().session().clone();
        match command.kind() {
            RendererDevToolsIoCommandKind::Performance => {
                let RendererDevToolsIoCommandPayload::PerformanceGetMetrics { result, response } =
                    command.into_payload()
                else {
                    unreachable!("Performance IO command kind must carry a Performance payload")
                };
                if let Some(response) = response {
                    let call_id = response.call_id();
                    self.publish_native_response(
                        agent_token,
                        session_key,
                        response,
                        json!({ "id": call_id, "result": result }),
                    );
                }
                first_dispatch.release();
                return;
            }
            RendererDevToolsIoCommandKind::Emulation => {
                let RendererDevToolsIoCommandPayload::SetScriptExecutionDisabled {
                    control,
                    disabled,
                    response,
                } = command.into_payload()
                else {
                    unreachable!("Emulation IO command kind must carry an Emulation payload")
                };
                control.set_disabled(disabled);
                if let Some(response) = response {
                    let call_id = response.call_id();
                    self.publish_native_response(
                        agent_token,
                        session_key,
                        response,
                        json!({ "id": call_id, "result": {} }),
                    );
                }
                first_dispatch.release();
                return;
            }
            RendererDevToolsIoCommandKind::Inspector => {}
        }
        if session.is_none()
            && !self
                .page_targets
                .has_default_context_for_executor(self.route_id)
            && serde_json::from_str::<serde_json::Value>(command.raw_json())
                .ok()
                .is_some_and(|message| message["method"] == "Runtime.terminateExecution")
        {
            if let Some(response) = command.take_response() {
                let call_id = response.call_id();
                self.publish_native_response(
                    agent_token,
                    session_key,
                    response,
                    json!({ "id": call_id, "result": {} }),
                );
            }
            first_dispatch.release();
            return;
        }
        let Some(session) = session else {
            drop(command.take_response());
            first_dispatch.reject("Inspector session is not available");
            return;
        };
        let Some(v8_session) = session.session.upgrade() else {
            let response = command
                .take_response()
                .map(|response| session.outbound.route_frontend_response(response));
            send_inspector_dispatch_error(response, "Inspector session has been detached");
            first_dispatch.release();
            return;
        };
        let _command_dispatch = self.target.pause_ref().begin_command_dispatch(
            command.command_id(),
            command.ticket(),
            command.pause_effect(),
            command.response().map(|response| response.call_id()),
        );
        if let Some(response) = command.take_response() {
            session
                .outbound
                .register_frontend_response_callback(response);
        }
        first_dispatch.release();
        v8_session.dispatch_protocol_message(v8::inspector::StringView::from(
            command.raw_json().as_bytes(),
        ));
        self.target.pause_ref().record_v8_state_update(
            session.agent_token,
            session.session_key,
            V8InspectorSessionState::from_bytes(v8_session.state()),
        );
    }

    #[cfg(feature = "devtools")]
    fn quit_message_loop_on_pause(&self) {
        self.target.pause_ref().request_quit();
    }
}

#[cfg(feature = "devtools")]
fn send_inspector_dispatch_error(
    response: Option<RendererRuntimeInspectorResponseSender>,
    message: &str,
) {
    let Some(response) = response else {
        return;
    };
    let call_id = response.call_id();
    let _ = response.send(json!({
        "id": call_id,
        "error": {
            "code": -32000,
            "message": message,
        },
    }));
}

pub(super) struct RendererInspectorClientUniqueIdState {
    capture_depth: Cell<usize>,
    captured_ids: RefCell<Vec<i64>>,
}

struct RendererInspectorUniqueIdCaptureGuard<'a> {
    state: &'a RendererInspectorClientUniqueIdState,
}

impl Drop for RendererInspectorUniqueIdCaptureGuard<'_> {
    fn drop(&mut self) {
        let depth = self.state.capture_depth.get();
        debug_assert!(depth > 0, "V8 inspector unique-id capture underflow");
        self.state.capture_depth.set(depth.saturating_sub(1));
    }
}

impl RendererInspectorClientUniqueIdState {
    pub(super) fn new() -> Self {
        Self {
            capture_depth: Cell::new(0),
            captured_ids: RefCell::new(Vec::new()),
        }
    }

    pub(super) fn generate_unique_id(&self) -> i64 {
        static NEXT_UNIQUE_ID: AtomicI64 = AtomicI64::new(1);

        let id = NEXT_UNIQUE_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("V8 inspector unique id exhausted");
        assert!(id > 0, "V8 inspector unique id exhausted");
        if self.capture_depth.get() > 0 {
            self.captured_ids.borrow_mut().push(id);
        }
        id
    }

    pub(super) fn capture_context_unique_id(&self, op: impl FnOnce()) -> Option<String> {
        debug_assert_eq!(
            self.capture_depth.get(),
            0,
            "nested V8 inspector context unique-id capture"
        );
        self.captured_ids.borrow_mut().clear();
        self.capture_depth.set(self.capture_depth.get() + 1);
        {
            let _capture_guard = RendererInspectorUniqueIdCaptureGuard { state: self };
            op();
        }
        let ids = self.captured_ids.borrow();
        (ids.len() >= 2).then(|| format!("{}.{}", ids[0], ids[1]))
    }

    #[cfg(test)]
    pub(super) fn capture_depth_for_test(&self) -> usize {
        self.capture_depth.get()
    }
}

#[allow(clippy::too_many_arguments)]
fn create_inspector_context<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    inspector: &v8::inspector::V8Inspector,
    unique_id_state: &RendererInspectorClientUniqueIdState,
    route_id: Option<RendererInspectorSessionExecutorRouteId>,
    context: v8::Local<'s, v8::Context>,
    context_group_id: DocumentInspectorContextGroupId,
    name: &[u8],
    origin: &[u8],
    aux_data: &[u8],
) -> ReportedExecutionContext {
    if let Some(route_id) = route_id {
        let previous = context.set_slot(Rc::new(route_id));
        assert!(
            previous.is_none_or(|previous| *previous == route_id),
            "an Inspector context must retain its Page executor"
        );
    }
    context.set_slot(Rc::new(context_group_id));
    let unique_id = unique_id_state.capture_context_unique_id(|| {
        inspector.context_created(
            context,
            context_group_id.get(),
            v8::inspector::StringView::from(name),
            v8::inspector::StringView::from(origin),
            v8::inspector::StringView::from(aux_data),
        );
    });
    crate::context_bootstrap::install_registered_window_console_memory(scope, context)
        .expect("could not finish Window console registration");
    ReportedExecutionContext {
        id: i64::from(v8::inspector::V8Inspector::execution_context_id(context)),
        unique_id,
    }
}

impl RendererInspectorClient {
    fn new(
        isolate: v8::UnsafeRawIsolatePtr,
        context_registry: DocumentInspectorContextRegistry,
        unique_id_state: Rc<RendererInspectorClientUniqueIdState>,
        #[cfg(feature = "devtools")] page_targets: RendererInspectorPageTargets,
    ) -> Self {
        Self {
            isolate: UnsafeCell::new(isolate),
            context_registry,
            unique_id_state,
            #[cfg(feature = "devtools")]
            page_targets,
        }
    }
}

impl v8::inspector::V8InspectorClientImpl for RendererInspectorClient {
    #[cfg(feature = "devtools")]
    fn install_additional_command_line_api<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        api: v8::Local<'s, v8::Object>,
    ) {
        let name = crate::util::v8str(scope, "getEventListeners");
        let Some(function) =
            v8::Function::builder(crate::script_vm::dom_debugger::get_event_listeners)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .side_effect_type(v8::SideEffectType::HasNoSideEffect)
                .build(scope)
        else {
            return;
        };
        function.set_name(name);
        api.create_data_property(scope, name.into(), function.into());
    }

    fn deep_serialize<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        max_depth: i32,
        parameters: Option<v8::Local<'s, v8::Object>>,
    ) -> Option<v8::inspector::DeepSerializationResult<'s>> {
        super::remote_objects::deep_serialize(
            scope,
            value,
            &self.context_registry,
            max_depth,
            parameters,
        )
    }

    fn value_subtype<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
    ) -> Option<v8::UniquePtr<v8::inspector::StringBuffer>> {
        super::remote_objects::subtype(scope, value)
    }

    fn description_for_value_subtype<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
    ) -> Option<v8::UniquePtr<v8::inspector::StringBuffer>> {
        super::remote_objects::description(scope, value)
    }

    #[cfg(feature = "devtools")]
    fn run_message_loop_on_pause(&self, context_group_id: i32) {
        // A pause may originate in an ordinary page task, outside the guarded
        // frontend dispatch path. Keep every nested pause-loop command under
        // the same Inspector policy boundary without adding another isolate
        // pointer or changing the pause bridge protocol.
        let isolate = unsafe { &mut *self.isolate.get() };
        let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(isolate) };
        let Some(executor) = self.page_targets.executor_for_group(context_group_id) else {
            return;
        };
        let _pause = self.page_targets.enter_pause(&executor);
        with_scoped_inspector_microtasks(isolate, || {
            executor.run_message_loop_on_pause(context_group_id);
        });
    }

    #[cfg(feature = "devtools")]
    fn quit_message_loop_on_pause(&self) {
        if let Some(executor) = self.page_targets.paused_executor() {
            executor.quit_message_loop_on_pause();
        }
    }

    fn generate_unique_id(&self) -> i64 {
        self.unique_id_state.generate_unique_id()
    }

    fn ensure_default_context_in_group(
        &self,
        context_group_id: i32,
    ) -> Option<v8::Local<'_, v8::Context>> {
        let context_group_id = DocumentInspectorContextGroupId::from_raw(context_group_id);

        let isolate = unsafe { &mut *self.isolate.get() };
        let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(isolate) };
        v8::callback_scope!(unsafe let scope, isolate);
        self.context_registry
            .with_default_context(context_group_id, |default_context| {
                v8::Local::new(scope, default_context)
            })
    }
}

struct RendererInspectorIsolateBackendIdentity;

/// Opaque reference tying a renderer agent to its isolate's Inspector backend.
///
/// The document-isolate holder remains the backend owner and controls isolate
/// entry and teardown. Native callbacks can use the weak Inspector reference
/// only with a scope of that already-entered isolate.
#[derive(Clone)]
pub(crate) struct RendererInspectorIsolateBackendHandle {
    endpoint: Rc<RendererInspectorPageEndpoint>,
}

// Keep the immutable control endpoint shared as one unit. These handles travel
// through Page bootstrap and navigation futures, so clones must stay small.
struct RendererInspectorPageEndpoint {
    identity: Rc<RendererInspectorIsolateBackendIdentity>,
    native_inspector: Weak<OnceCell<v8::inspector::V8Inspector>>,
    unique_id_state: Weak<RendererInspectorClientUniqueIdState>,
    target: RendererDevToolsTargetHandle,
    isolate_environment_ingress: RendererInspectorIoIngress,
    session_executor: Option<Rc<RendererInspectorSessionExecutorLocal>>,
    shutdown_registry: Option<crate::devtools::target::RendererDevToolsTargetShutdownRegistry>,
    _shutdown_registration:
        Option<crate::devtools::target::RendererDevToolsTargetShutdownRegistration>,
}

impl std::fmt::Debug for RendererInspectorIsolateBackendHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RendererInspectorIsolateBackendHandle")
            .field("identity_key", &Rc::as_ptr(&self.endpoint.identity))
            .finish()
    }
}

pub(in crate::script_vm) struct RendererInspectorIsolateBackend {
    identity: Rc<RendererInspectorIsolateBackendIdentity>,
    inspector: Rc<OnceCell<v8::inspector::V8Inspector>>,
    isolate_ptr: v8::UnsafeRawIsolatePtr,
    pub(super) context_registry: DocumentInspectorContextRegistry,
    unique_id_state: Rc<RendererInspectorClientUniqueIdState>,
    target: RendererDevToolsTargetHandle,
    session_executor: Rc<RendererInspectorSessionExecutorLocal>,
    page_targets: RendererInspectorPageTargets,
    shutdown_registry: Option<crate::devtools::target::RendererDevToolsTargetShutdownRegistry>,
}

impl RendererInspectorIsolateBackend {
    pub(in crate::script_vm) fn native_inspector(
        &self,
    ) -> Rc<OnceCell<v8::inspector::V8Inspector>> {
        Rc::clone(&self.inspector)
    }

    fn inspector(&self) -> &v8::inspector::V8Inspector {
        self.inspector.get_or_init(|| {
            let client =
                v8::inspector::V8InspectorClient::new(Box::new(RendererInspectorClient::new(
                    self.isolate_ptr,
                    self.context_registry.clone(),
                    self.unique_id_state.clone(),
                    #[cfg(feature = "devtools")]
                    self.page_targets.clone(),
                )));
            let mut isolate_ptr = self.isolate_ptr;
            // Backend operations are owner-lane-only and run while this exact
            // isolate is entered; the holder outlives the deferred Inspector.
            let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(&mut isolate_ptr) };
            v8::inspector::V8Inspector::create(isolate, client)
        })
    }

    pub(in crate::script_vm) fn new(isolate: &mut v8::Isolate) -> Self {
        let isolate_ptr = unsafe { isolate.as_raw_isolate_ptr() };
        let context_registry = DocumentInspectorContextRegistry::default();
        let unique_id_state = Rc::new(RendererInspectorClientUniqueIdState::new());
        let pause_bridge = RendererInspectorPauseBridge::default();
        let route_id =
            RendererInspectorSessionExecutorRouteId::new(allocate_session_executor_route_id());
        #[cfg(feature = "devtools")]
        let main_ingress =
            RendererInspectorMainIngress::new(route_id, pause_bridge.pause_loop_wake());
        let io_ingress = RendererInspectorIoIngress::new(
            pause_bridge.pause_loop_wake(),
            Some((
                isolate.thread_safe_handle(),
                dispatch_inspector_interrupt,
                route_id,
            )),
        );
        let target = RendererDevToolsTargetHandle::new(
            pause_bridge,
            #[cfg(feature = "devtools")]
            main_ingress,
            io_ingress,
        );
        let page_targets = RendererInspectorPageTargets::new(
            #[cfg(feature = "devtools")]
            context_registry.clone(),
        );
        let inspector = Rc::new(OnceCell::new());
        let session_executor = RendererInspectorSessionExecutorLocal::new(
            isolate_ptr,
            #[cfg(feature = "devtools")]
            Rc::downgrade(&inspector),
            target.clone(),
            route_id,
            page_targets.clone(),
            None,
        );
        let identity = Rc::new(RendererInspectorIsolateBackendIdentity);
        assert!(
            isolate.set_slot(identity.clone()),
            "one Inspector backend must own this isolate"
        );
        Self {
            identity,
            inspector,
            isolate_ptr,
            context_registry,
            unique_id_state,
            target,
            session_executor,
            page_targets,
            shutdown_registry: None,
        }
    }

    pub(in crate::script_vm) fn with_shutdown_registry(
        mut self,
        registry: Option<crate::devtools::target::RendererDevToolsTargetShutdownRegistry>,
    ) -> Self {
        self.shutdown_registry = registry;
        self
    }

    pub(crate) fn handle(&self) -> RendererInspectorIsolateBackendHandle {
        RendererInspectorIsolateBackendHandle {
            endpoint: Rc::new(RendererInspectorPageEndpoint {
                identity: Rc::clone(&self.identity),
                native_inspector: Rc::downgrade(&self.inspector),
                unique_id_state: Rc::downgrade(&self.unique_id_state),
                target: self.target.clone(),
                isolate_environment_ingress: self.target.io_ref().clone(),
                session_executor: Some(self.session_executor.clone()),
                shutdown_registry: self.shutdown_registry.clone(),
                _shutdown_registration: None,
            }),
        }
    }

    pub(in crate::script_vm) fn devtools_target(&self) -> RendererDevToolsTargetHandle {
        self.target.clone()
    }

    pub(super) fn connect_session(
        &mut self,
        context_group_id: DocumentInspectorContextGroupId,
        channel: v8::inspector::Channel,
        state: &[u8],
    ) -> v8::inspector::V8InspectorSession {
        self.inspector().connect(
            context_group_id.get(),
            channel,
            v8::inspector::StringView::from(state),
            v8::inspector::V8InspectorClientTrustLevel::FullyTrusted,
        )
    }

    pub(super) fn create_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_, ()>,
        context: v8::Local<'s, v8::Context>,
        context_group_id: DocumentInspectorContextGroupId,
        name: &[u8],
        origin: &[u8],
        aux_data: &[u8],
    ) -> ReportedExecutionContext {
        let route_id = self
            .page_targets
            .executor_for_group(context_group_id.get())
            .map(|executor| executor.route_id);
        create_inspector_context(
            scope,
            self.inspector(),
            &self.unique_id_state,
            route_id,
            context,
            context_group_id,
            name,
            origin,
            aux_data,
        )
    }

    pub(in crate::script_vm) fn context_destroyed<'s>(&self, context: v8::Local<'s, v8::Context>) {
        self.inspector().context_destroyed(context);
    }

    fn reset_context_group(&self, context_group_id: DocumentInspectorContextGroupId) {
        self.inspector().reset_context_group(context_group_id.get());
    }

    pub(super) fn default_context_destroyed<'s>(
        &self,
        context_group_id: DocumentInspectorContextGroupId,
        registration_id: DocumentInspectorContextRegistrationId,
        context: v8::Local<'s, v8::Context>,
    ) {
        if self
            .context_registry
            .default_context_is_owned_by(context_group_id, registration_id)
        {
            self.reset_context_group(context_group_id);
            self.context_registry
                .remove_default_context_if_owned_by(context_group_id, registration_id);
        }
        self.inspector().context_destroyed(context);
    }

    pub(super) fn detach_default_context_if_same(
        &self,
        context_group_id: DocumentInspectorContextGroupId,
        registration_id: DocumentInspectorContextRegistrationId,
    ) {
        if self
            .context_registry
            .default_context_is_owned_by(context_group_id, registration_id)
        {
            self.reset_context_group(context_group_id);
            self.context_registry
                .remove_default_context_if_owned_by(context_group_id, registration_id);
        }
    }

    pub(super) fn reset_default_context_group_before_replacement(
        &self,
        context_group_id: DocumentInspectorContextGroupId,
    ) -> bool {
        if self.context_registry.has_default_context(context_group_id) {
            self.reset_context_group(context_group_id);
            self.context_registry
                .remove_default_context(context_group_id);
            true
        } else {
            false
        }
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(in crate::script_vm) fn default_context_registry_count(&self) -> usize {
        self.context_registry.len()
    }
}

impl RendererInspectorIsolateBackendHandle {
    pub(in crate::script_vm) fn page_execution_stop(&self) -> Rc<Cell<bool>> {
        let executor = self
            .endpoint
            .session_executor
            .as_ref()
            .expect("a live Page has an executor");
        Rc::clone(&executor.execution_stop)
    }

    pub(crate) fn page_close_requested(&self) -> bool {
        self.endpoint.target.page_close_requested()
    }

    pub(super) fn create_context_on_entered_isolate<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
        context_group_id: DocumentInspectorContextGroupId,
        name: &[u8],
        origin: &[u8],
        aux_data: &[u8],
    ) -> Option<ReportedExecutionContext> {
        let inspector = self.endpoint.native_inspector.upgrade()?;
        let inspector = inspector.get()?;
        let unique_id = self.endpoint.unique_id_state.upgrade()?;
        let executor = self.endpoint.session_executor.as_ref()?;
        self.assert_entered_isolate(scope);
        Some(create_inspector_context(
            scope,
            inspector,
            &unique_id,
            Some(executor.route_id),
            context,
            context_group_id,
            name,
            origin,
            aux_data,
        ))
    }

    pub(super) fn destroy_context_on_entered_isolate<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
    ) {
        self.assert_entered_isolate(scope);
        if let Some(inspector) = self.endpoint.native_inspector.upgrade()
            && let Some(inspector) = inspector.get()
        {
            inspector.context_destroyed(context);
        }
    }

    fn assert_entered_isolate(&self, scope: &mut v8::PinScope<'_, '_>) {
        assert!(
            scope
                .get_slot::<Rc<RendererInspectorIsolateBackendIdentity>>()
                .is_some_and(|identity| Rc::ptr_eq(identity, &self.endpoint.identity)),
            "child Inspector context must use its entered isolate"
        );
    }

    #[cfg(feature = "devtools")]
    pub(super) fn register_session_executor_route(
        &self,
        context_group_id: DocumentInspectorContextGroupId,
        agent_token: RendererDevToolsAgentToken,
        session_key: DevToolsSessionKey,
        session: &Rc<v8::inspector::V8InspectorSession>,
        outbound: InspectorOutbound,
    ) -> RendererInspectorSessionExecutorRegistration {
        self.endpoint
            .session_executor
            .as_ref()
            .expect("a live Inspector Page has an executor")
            .register_session(
                context_group_id,
                agent_token,
                session_key,
                session,
                outbound,
            )
    }

    pub(crate) fn devtools_target(&self) -> RendererDevToolsTargetHandle {
        self.endpoint.target.clone()
    }

    pub(super) fn assert_matches(&self, backend: &RendererInspectorIsolateBackend) {
        assert!(
            Rc::ptr_eq(&self.endpoint.identity, &backend.identity),
            "renderer DevTools agent used a different isolate Inspector backend"
        );
    }

    #[cfg(all(test, feature = "devtools"))]
    pub(super) fn new_for_test() -> Self {
        let pause_bridge = RendererInspectorPauseBridge::default();
        let route_id = RendererInspectorSessionExecutorRouteId::new(1);
        #[cfg(feature = "devtools")]
        let main_ingress =
            RendererInspectorMainIngress::new(route_id, pause_bridge.pause_loop_wake());
        let io_ingress = RendererInspectorIoIngress::new(pause_bridge.pause_loop_wake(), None);
        Self {
            endpoint: Rc::new(RendererInspectorPageEndpoint {
                identity: Rc::new(RendererInspectorIsolateBackendIdentity),
                native_inspector: Weak::new(),
                unique_id_state: Weak::new(),
                isolate_environment_ingress: io_ingress.clone(),
                target: RendererDevToolsTargetHandle::new(
                    pause_bridge,
                    #[cfg(feature = "devtools")]
                    main_ingress,
                    io_ingress,
                ),
                session_executor: None,
                shutdown_registry: None,
                _shutdown_registration: None,
            }),
        }
    }

    #[cfg(all(test, feature = "devtools"))]
    pub(super) fn is_same_backend(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.endpoint.identity, &other.endpoint.identity)
    }
}
