use crate::{
    context_bootstrap::dispatch_window_promise_rejection_event,
    exception_reporting::log_unhandled_promise_rejection,
    native_bridge::{
        PageScriptHost, WindowExecutionContextBinding, WindowExecutionContextIdentity,
        WindowTaskLedger,
    },
    page_task_queue::{
        PagePromiseRejectionTurnAction, RendererPagePromiseRejectionTask,
        RendererPagePromiseRejectionTaskId,
    },
    util::context_host_ptr_from_global_bridge,
    v8_execution_watchdog::V8ExecutionWatchdog,
};
use indexmap::IndexMap;
use std::{
    cell::RefCell,
    num::NonZeroU32,
    pin::pin,
    rc::{Rc, Weak},
    time::Instant,
};

struct PendingPromiseRejections {
    realm: WindowExecutionContextBinding,
    promises: Vec<PendingPromiseRejection>,
}

/// Frames kept for a rejection reason that carries no stack of its own,
/// matching the uncaught-exception capture limit of the document isolate.
const REJECTION_SITE_STACK_FRAMES: usize = 32;

struct PendingPromiseRejection {
    promise: v8::Global<v8::Promise>,
    // Chromium captures the rejection site when V8 reports the rejection, so
    // `Promise.reject(42)` is attributed to its script although `42` has no
    // stack. By the time the report task runs that stack is gone.
    site: Option<v8::Global<v8::StackTrace>>,
}

enum PromiseRejectionNotification {
    Unhandled(PendingPromiseRejections),
    Handled {
        realm: WindowExecutionContextBinding,
        promise: v8::Global<v8::Promise>,
        inspector_exception_id: Option<NonZeroU32>,
    },
}

struct ReportedPromiseRejection {
    promise: v8::Weak<v8::Promise>,
    context: v8::Weak<v8::Context>,
    execution_context: WindowExecutionContextIdentity,
    // V8 Inspector id of the `Runtime.exceptionThrown` report, revoked once a
    // handler is attached. `None` when the report was canceled or no Inspector exists.
    inspector_exception_id: Option<NonZeroU32>,
}

#[derive(Default)]
struct WindowPromiseRejections {
    upcoming: IndexMap<WindowExecutionContextIdentity, PendingPromiseRejections>,
    queued: WindowTaskLedger<
        RendererPagePromiseRejectionTaskId,
        (),
        PromiseRejectionNotification,
        WindowExecutionContextIdentity,
    >,
}

#[derive(Clone)]
pub(crate) struct PromiseRejectDispatchSlot {
    pub(super) host_weak: Weak<RefCell<PageScriptHost>>,
    rejections: Rc<RefCell<WindowPromiseRejections>>,
}

#[derive(Default)]
struct AgentPromiseRejections {
    pending_slots: Vec<PromiseRejectDispatchSlot>,
    // A handler can be attached from a different Window realm in this agent.
    // Keep the originating context and Promise weak after notification.
    reported: Vec<ReportedPromiseRejection>,
}

fn queue_agent_promise_rejection_state(
    scope: &mut v8::PinScope<'_, '_>,
    slot: &PromiseRejectDispatchSlot,
) {
    if scope.get_slot::<AgentPromiseRejections>().is_none() {
        assert!(scope.set_slot(AgentPromiseRejections::default()));
    }
    let pending = &mut scope
        .get_slot_mut::<AgentPromiseRejections>()
        .unwrap()
        .pending_slots;
    if !pending
        .iter()
        .any(|previous| Rc::ptr_eq(&previous.rejections, &slot.rejections))
    {
        pending.push(slot.clone());
    }
}

impl WindowPromiseRejections {
    fn queue(
        &mut self,
        host: &PageScriptHost,
        execution_context: WindowExecutionContextIdentity,
        notification: PromiseRejectionNotification,
    ) {
        if !host.window_execution_context_identity_is_current(execution_context) {
            return;
        }
        let Some(sender) = host.page_dom_manipulation_sender() else {
            return;
        };
        let id = self.queued.insert(execution_context, (), notification);
        if sender
            .send_promise_rejection(execution_context, id)
            .is_err()
        {
            self.queued.remove(id);
        }
    }
}

fn queue_agent_pending_promise_rejection_tasks(scope: &mut v8::PinScope<'_, '_>) -> usize {
    let Some(agent) = scope.get_slot_mut::<AgentPromiseRejections>() else {
        return 0;
    };
    let pending = std::mem::take(&mut agent.pending_slots);
    if !pending.is_empty() {
        agent
            .reported
            .retain(|entry| !entry.promise.is_empty() && !entry.context.is_empty());
    }
    let mut pending_count = 0;
    for slot in pending {
        let mut rejections = slot.rejections.borrow_mut();
        let upcoming = std::mem::take(&mut rejections.upcoming);
        let Some(host) = slot.host_weak.upgrade() else {
            continue;
        };
        let host = unsafe { &*host.as_ptr() };
        for (identity, mut batch) in upcoming {
            batch
                .promises
                .retain(|pending| !v8::Local::new(scope, &pending.promise).has_handler());
            if batch.promises.is_empty() {
                continue;
            }
            pending_count += batch.promises.len();
            rejections.queue(
                host,
                identity,
                PromiseRejectionNotification::Unhandled(batch),
            );
        }
    }
    pending_count
}

pub(super) fn promise_reject_dispatch_slot(
    host_rc: Rc<RefCell<PageScriptHost>>,
) -> PromiseRejectDispatchSlot {
    PromiseRejectDispatchSlot {
        host_weak: Rc::downgrade(&host_rc),
        rejections: Rc::new(RefCell::new(WindowPromiseRejections::default())),
    }
}

pub(super) fn install_promise_reject_dispatch_for_context(
    context: v8::Local<'_, v8::Context>,
    slot: &PromiseRejectDispatchSlot,
) {
    let _previous = context.set_slot(Rc::new(slot.clone()));
}

#[cfg(test)]
pub(super) fn promise_reject_dispatch_is_available_for_test(
    scope: &mut v8::PinScope<'_, '_>,
) -> bool {
    scope
        .get_current_context()
        .get_slot::<PromiseRejectDispatchSlot>()
        .is_some_and(|slot| slot.host_weak.strong_count() != 0)
}

pub(super) fn clear_promise_rejection_dispatch_state(slot: &PromiseRejectDispatchSlot) {
    let mut rejections = slot.rejections.borrow_mut();
    rejections.upcoming.clear();
    rejections.queued.clear();
}

fn window_rejection_binding(
    scope: &mut v8::PinScope<'_, '_>,
    execution_context: WindowExecutionContextIdentity,
) -> WindowExecutionContextBinding {
    WindowExecutionContextBinding::new(
        execution_context.owner(),
        execution_context.dispatch_scope(),
        execution_context.realm_token(),
        v8::Global::new(scope, scope.get_current_context()),
    )
}

impl PendingPromiseRejections {
    fn dispatch(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        identity: WindowExecutionContextIdentity,
    ) -> Option<PagePromiseRejectionTurnAction> {
        let Self { realm, promises } = self;
        realm.with_current_scope(scope, host_ptr, |scope, dispatch_scope| {
            let mut action = PagePromiseRejectionTurnAction::AlreadyHandled;
            for PendingPromiseRejection { promise, site } in promises {
                if V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope) {
                    break;
                }
                let promise = v8::Local::new(scope, &promise);
                if promise.has_handler() {
                    continue;
                }
                // An earlier listener in this batch can retire the Window.
                if !unsafe { &*host_ptr }.window_execution_context_identity_is_current(identity) {
                    break;
                }
                let reason = Some(promise.result(scope));
                let outcome = dispatch_window_promise_rejection_event(
                    scope,
                    host_ptr,
                    dispatch_scope,
                    "unhandledrejection",
                    promise,
                    reason,
                );
                action = PagePromiseRejectionTurnAction::Dispatched;
                // A listener's TryCatch can clear V8 termination during dispatch.
                if V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope) {
                    break;
                }
                let inspector_exception_id = if matches!(outcome, Ok(true)) {
                    let value = promise.result(scope);
                    let (message, filename, lineno, colno) =
                        crate::exception_reporting::exception_message_details(scope, value);
                    let site = site.as_ref().map(|site| v8::Local::new(scope, site));
                    super::report_exception_to_inspector(
                        scope,
                        super::InspectorExceptionKind::UnhandledRejection,
                        reason,
                        &message,
                        &filename,
                        (lineno, colno),
                        site,
                    )
                } else {
                    None
                };
                if !promise.has_handler()
                    && unsafe { &*host_ptr }.window_execution_context_identity_is_current(identity)
                {
                    let context = scope.get_current_context();
                    let entry = ReportedPromiseRejection {
                        promise: v8::Weak::new(scope, promise),
                        context: v8::Weak::new(scope, context),
                        execution_context: identity,
                        inspector_exception_id,
                    };
                    scope
                        .get_slot_mut::<AgentPromiseRejections>()
                        .expect("a queued rejection task belongs to an agent")
                        .reported
                        .push(entry);
                }
                if let Ok(allows_default) = outcome {
                    unsafe { &*host_ptr }.emit_diagnostic(|source| {
                        Some(
                            crate::exception_reporting::diagnostic_from_unhandled_rejection(
                                scope,
                                source,
                                reason,
                                !allows_default,
                            ),
                        )
                    });
                    if allows_default
                        && !V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope)
                    {
                        log_unhandled_promise_rejection(scope, reason);
                    }
                }
            }
            action
        })
    }
}

impl super::ScriptVm {
    pub(crate) fn apply_promise_rejection_task(
        &mut self,
        task: RendererPagePromiseRejectionTask,
    ) -> anyhow::Result<PagePromiseRejectionTurnAction> {
        let identity = task.owner.execution_context;
        let notification = self
            .promise_reject_dispatch
            .rejections
            .borrow_mut()
            .queued
            .remove_exact(task.id, identity, ())
            .map(|pending| pending.into_payload());
        let Some(notification) = notification else {
            return Ok(PagePromiseRejectionTurnAction::Retired);
        };
        self.with_default_context_scope(|scope, host_ptr| {
            if !unsafe { &*host_ptr }.window_execution_context_identity_is_current(identity) {
                return Ok(PagePromiseRejectionTurnAction::Retired);
            }
            V8ExecutionWatchdog::with_lifecycle_budget(
                scope,
                "promise rejection notification",
                |scope| {
                    let action = match notification {
                        PromiseRejectionNotification::Unhandled(batch) => {
                            batch.dispatch(scope, host_ptr, identity)
                        }
                        PromiseRejectionNotification::Handled {
                            realm,
                            promise,
                            inspector_exception_id,
                        } => realm.with_current_scope(scope, host_ptr, |scope, dispatch_scope| {
                            let promise = v8::Local::new(scope, &promise);
                            let reason = Some(promise.result(scope));
                            let _ = dispatch_window_promise_rejection_event(
                                scope,
                                host_ptr,
                                dispatch_scope,
                                "rejectionhandled",
                                promise,
                                reason,
                            );
                            // Chromium revokes after `rejectionhandled`, in the same task.
                            if let Some(exception_id) = inspector_exception_id {
                                let context = scope.get_current_context();
                                super::revoke_inspector_exception(scope, context, exception_id);
                            }
                            PagePromiseRejectionTurnAction::Dispatched
                        }),
                    };
                    Ok(action.unwrap_or(PagePromiseRejectionTurnAction::Retired))
                },
            )
        })
    }

    #[cfg(test)]
    pub(super) fn has_queued_promise_rejections_for_test(&self) -> bool {
        !self
            .promise_reject_dispatch
            .rejections
            .borrow()
            .queued
            .is_empty()
    }
}

/// V8 drains the queue on exit from the outermost Scoped callback. Nested
/// dispatches, including a dispatch made by a Promise reaction, must leave
/// cleanup to the entry which actually completes the checkpoint.
pub(crate) fn finish_scoped_window_callback(scope: &mut v8::PinScope<'_, '_>) {
    if !scope.is_execution_terminating()
        && scope
            .get_current_context()
            .get_microtask_queue()
            .is_some_and(|queue| {
                queue.get_microtasks_scope_depth() == 0 && !queue.is_running_microtasks()
            })
        && context_host_ptr_from_global_bridge(scope).is_some()
    {
        finish_window_microtask_checkpoint(scope);
    }
}

fn finish_window_microtask_checkpoint(scope: &mut v8::PinScope<'_, '_>) -> usize {
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        let host = unsafe { &mut *host_ptr };
        crate::native_bridge::restore_deferred_active_child_window_scope_if_present(scope, host);
        crate::native_bridge::restore_deferred_active_lightweight_popup_scope_if_present(
            scope, host,
        );
        host.finish_deferred_child_subresource_request_scope_pop();
    }
    let pending_rejections = queue_agent_pending_promise_rejection_tasks(scope);
    crate::context_bootstrap::run_end_of_microtask_checkpoint_tasks(scope);
    if let Some(host) = context_host_ptr_from_global_bridge(scope)
        && let Some(environment) = unsafe { &*host }.page_script_environment()
    {
        environment.finish_related_page_turn_completions();
    }
    pending_rejections
}

pub(crate) fn perform_window_microtask_checkpoint(scope: &mut v8::PinScope<'_, '_>) {
    let trace_enabled = moli_trace::cdp_runtime_trace_enabled();
    let dom_binding_trace_enabled = trace_enabled && moli_trace::dom_binding_timing_enabled();
    let trace_started = trace_enabled.then(Instant::now);
    if trace_started.is_some() {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "microtask_checkpoint_start",
        );
        let _ = moli_trace::take_promise_hook_stats();
        if dom_binding_trace_enabled {
            let _ = moli_trace::take_dom_binding_operation_stats();
        }
    }
    let checkpoint_started = trace_enabled.then(Instant::now);
    scope.perform_microtask_checkpoint();
    let promise_stats = if trace_enabled {
        moli_trace::take_promise_hook_stats()
    } else {
        moli_trace::PromiseHookStats::default()
    };
    let dom_binding_stats = if dom_binding_trace_enabled {
        moli_trace::take_dom_binding_operation_stats()
    } else {
        Vec::new()
    };
    let dom_operation_count: u64 = dom_binding_stats.iter().map(|stat| stat.count).sum();
    let dom_total_us: u128 = dom_binding_stats.iter().map(|stat| stat.total_us).sum();
    let dom_max = dom_binding_stats
        .iter()
        .max_by_key(|stat| stat.max_us)
        .map(|stat| (stat.op, stat.max_us))
        .unwrap_or(("<none>", 0));
    let dom_operations = dom_binding_stats
        .iter()
        .map(|stat| {
            format!(
                "{}:count={},total_us={},max_us={}",
                stat.op, stat.count, stat.total_us, stat.max_us
            )
        })
        .collect::<Vec<_>>()
        .join(";");
    if let Some(started) = checkpoint_started {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "microtask_checkpoint_v8_done",
            promise_init_count = promise_stats.init_count,
            promise_resolve_count = promise_stats.resolve_count,
            promise_reaction_before_count = promise_stats.reaction_before_count,
            promise_reaction_after_count = promise_stats.reaction_after_count,
            dom_operation_count,
            dom_total_us,
            dom_max_op = dom_max.0,
            dom_max_op_us = dom_max.1,
            dom_operations = %dom_operations,
            elapsed_us = %started.elapsed().as_micros(),
        );
    }
    let pending_rejections = finish_window_microtask_checkpoint(scope);
    if let Some(started) = trace_started {
        tracing::info!(
            target: "moli_cdp_runtime",
            stage = "microtask_checkpoint_done",
            pending_rejections,
            promise_init_count = promise_stats.init_count,
            promise_resolve_count = promise_stats.resolve_count,
            promise_reaction_before_count = promise_stats.reaction_before_count,
            promise_reaction_after_count = promise_stats.reaction_after_count,
            dom_operation_count,
            dom_total_us,
            dom_max_op = dom_max.0,
            dom_max_op_us = dom_max.1,
            dom_operations = %dom_operations,
            elapsed_us = %started.elapsed().as_micros(),
        );
    }
}

pub(super) unsafe extern "C" fn promise_trace_hook(
    hook_type: v8::PromiseHookType,
    _promise: v8::Local<v8::Promise>,
    _parent: v8::Local<v8::Value>,
) {
    match hook_type {
        v8::PromiseHookType::Init => moli_trace::record_promise_hook_init(),
        v8::PromiseHookType::Resolve => moli_trace::record_promise_hook_resolve(),
        // V8 documents Before/After as PromiseReactionJob boundaries. Counting
        // Before gives the number of promise reaction callbacks entered during
        // the currently active trace window.
        v8::PromiseHookType::Before => moli_trace::record_promise_reaction_before(),
        v8::PromiseHookType::After => moli_trace::record_promise_reaction_after(),
    }
}

pub(super) unsafe extern "C" fn promise_reject_callback(message: v8::PromiseRejectMessage<'_>) {
    let scope = pin!(unsafe { v8::CallbackScope::new(&message) });
    let scope = &mut scope.init();
    let promise = message.get_promise();
    let context = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, context);
    match message.get_event() {
        v8::PromiseRejectEvent::PromiseRejectWithNoHandler => {
            let Some(slot) = context.get_slot::<PromiseRejectDispatchSlot>() else {
                return;
            };
            let Some(host) = slot.host_weak.upgrade() else {
                return;
            };
            let host = unsafe { &*host.as_ptr() };
            let Some(identity) = host.current_runtime_window_execution_context_identity(scope)
            else {
                return;
            };
            queue_agent_promise_rejection_state(scope, &slot);
            let mut rejections = slot.rejections.borrow_mut();
            let batch =
                rejections
                    .upcoming
                    .entry(identity)
                    .or_insert_with(|| PendingPromiseRejections {
                        realm: window_rejection_binding(scope, identity),
                        promises: Vec::new(),
                    });
            let site = message
                .get_value()
                .filter(|reason| v8::Exception::get_stack_trace(scope, *reason).is_none())
                .and_then(|_| {
                    v8::StackTrace::current_stack_trace(scope, REJECTION_SITE_STACK_FRAMES)
                })
                .map(|site| v8::Global::new(scope, site));
            batch.promises.push(PendingPromiseRejection {
                promise: v8::Global::new(scope, promise),
                site,
            });
        }
        v8::PromiseRejectEvent::PromiseHandlerAddedAfterReject => {
            let Some(reported) = scope
                .get_slot_mut::<AgentPromiseRejections>()
                .map(|agent| &mut agent.reported)
            else {
                return;
            };
            let Some(index) = reported.iter().position(|entry| entry.promise == promise) else {
                return;
            };
            let entry = reported.swap_remove(index);
            let Some(context) = entry.context.to_global(scope) else {
                return;
            };
            let local_context = v8::Local::new(scope, &context);
            let Some(slot) = local_context.get_slot::<PromiseRejectDispatchSlot>() else {
                return;
            };
            let Some(host) = slot.host_weak.upgrade() else {
                return;
            };
            let host = unsafe { &*host.as_ptr() };
            let identity = entry.execution_context;
            let realm = WindowExecutionContextBinding::new(
                identity.owner(),
                identity.dispatch_scope(),
                identity.realm_token(),
                context,
            );
            let notification = PromiseRejectionNotification::Handled {
                realm,
                promise: v8::Global::new(scope, promise),
                inspector_exception_id: entry.inspector_exception_id,
            };
            slot.rejections
                .borrow_mut()
                .queue(host, identity, notification);
        }
        _ => {}
    }
}

pub(super) unsafe extern "C" fn failed_access_check_callback(
    target: v8::Local<'_, v8::Object>,
    _access_type: v8::AccessType,
    _data: v8::Local<'_, v8::Value>,
) {
    let scope = pin!(unsafe { v8::CallbackScope::new(target) });
    let scope = &mut scope.init();
    let accessing_context = scope.get_current_context();
    let target_context = target.get_creation_context(scope);
    if moli_trace::window_message_trace_enabled() {
        tracing::info!(
            target: "moli_window_message_trace",
            accessing_is_target = target_context == Some(accessing_context),
            stage = "window_cross_origin_failed_access",
        );
    }
    crate::native_bridge::throw_cross_origin_location_security_error(scope);
}
