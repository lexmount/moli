use super::super::timer_callback::WorkerTimerCallback;
use super::*;
use crate::scheduling::ScheduledTask;
use crate::timer_nesting::{TimerNestingLevel, TimerNestingOwner};
use moli_time::TimerId;
use std::collections::HashSet;

/// Browser-owned delayed networking work has a private id namespace, separate
/// from author setTimeout/clearTimeout ids and author timer nesting.
pub(in crate::worker) struct WorkerBrowserTimeout {
    callback: WorkerTimerCallback,
    load: ResourceLoadLease,
}

pub(crate) fn queue_worker_browser_timeout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: v8::Local<'s, v8::Function>,
    delay_ms: u64,
) -> Option<u32> {
    let state = get_worker_state(scope)?;
    let mut state = state.borrow_mut();
    if !state.callback_task_delivery_allowed() {
        return None;
    }
    state.next_browser_timeout_id = state.next_browser_timeout_id.checked_add(1)?;
    let id = state.next_browser_timeout_id;
    let cancel = FetchCancelHandle::new();
    let load = state.loader.register_load(
        crate::network::loads::ResourceLoadKind::EventSource,
        ResourceLoadDisposition::Ordinary,
        Some(cancel.clone()),
    )?;
    state.browser_timeouts.insert(
        id,
        WorkerBrowserTimeout {
            callback: WorkerTimerCallback::browser_function(scope, callback),
            load: load.clone(),
        },
    );
    let completion = state.fetch_completion_tx.clone();
    load.task_runner().spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => {
                load.finish();
                let _ = completion.send(WorkerFetchEvent::BrowserTimeout { timer_id: id });
            }
            _ = cancel.cancelled() => {}
        }
    });
    Some(id)
}

pub(crate) fn cancel_worker_browser_timeout(scope: &mut v8::PinScope<'_, '_>, id: u32) {
    if let Some(state) = get_worker_state(scope)
        && let Some(timer) = state.borrow_mut().browser_timeouts.remove(&id)
    {
        timer.load.cancel();
    }
}

pub(super) fn run_worker_browser_timeout(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    id: u32,
) {
    let timer = state.borrow_mut().browser_timeouts.remove(&id);
    let allowed = state.borrow().callback_task_delivery_allowed();
    if let Some(timer) = timer
        && allowed
        && !timer.load.is_cancelled()
    {
        let context = timer.callback.target_context(scope);
        let scope = &mut v8::ContextScope::new(scope, context);
        if let super::super::timer_callback::WorkerTimerCallbackOutcome::Threw(report) =
            timer.callback.invoke(scope, &[])
        {
            crate::worker::dispatch_current_worker_callback_exception(scope, *report);
        }
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DedicatedWorkerGlobalScope.requestAnimationFrame")]
struct WorkerRequestAnimationFrameArgs {
    #[webidl(
        required,
        converter = "callback_function",
        missing_message = "Failed to execute 'requestAnimationFrame' on 'DedicatedWorkerGlobalScope': parameter 1 is not a function."
    )]
    callback: webidl::WebIdlCallbackFunction,
}

pub(super) fn worker_set_timeout_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    let timer_id = {
        let mut s = state.borrow_mut();
        s.next_timer_id += 1;
        s.next_timer_id
    };

    if args.length() > 0 {
        let Some((handler, delay_ms)) = prepare_worker_timer_arguments(scope, &args, "setTimeout")
        else {
            return;
        };
        let callback = match worker_timer_callback_from_arg(scope, handler, "setTimeout") {
            Ok(Some(callback)) => callback,
            Ok(None) => {
                rv.set_uint32(0);
                return;
            }
            Err(()) => return,
        };

        // Collect extra arguments to pass to the callback
        let extra_args: Vec<v8::Global<v8::Value>> = (2..args.length())
            .map(|i| v8::Global::new(scope, args.get(i)))
            .collect();

        let nesting_level = TimerNestingLevel::for_new_timer(scope, TimerNestingOwner::Worker);
        let timer_info = TimerInfo {
            id: WorkerTimerId::Timer(timer_id),
            callback,
            delay_ms: nesting_level.clamp_delay_ms(delay_ms),
            first_deadline: None,
            is_interval: false,
            nesting_level: Some(nesting_level),
            extra_args,
        };
        if let Some(timers) = worker_isolate_timer_queues(scope) {
            timers.push_pending(timer_info);
        }
    }

    rv.set(v8::Integer::new(scope, timer_id as i32).into());
}

pub(super) fn worker_set_interval_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    let timer_id = {
        let mut s = state.borrow_mut();
        s.next_timer_id += 1;
        s.next_timer_id
    };

    if args.length() > 0 {
        let Some((handler, delay_ms)) = prepare_worker_timer_arguments(scope, &args, "setInterval")
        else {
            return;
        };
        let callback = match worker_timer_callback_from_arg(scope, handler, "setInterval") {
            Ok(Some(callback)) => callback,
            Ok(None) => {
                rv.set_uint32(0);
                return;
            }
            Err(()) => return,
        };

        let extra_args: Vec<v8::Global<v8::Value>> = (2..args.length())
            .map(|i| v8::Global::new(scope, args.get(i)))
            .collect();

        let nesting_level = TimerNestingLevel::for_new_timer(scope, TimerNestingOwner::Worker);
        let timer_info = TimerInfo {
            id: WorkerTimerId::Timer(timer_id),
            callback,
            delay_ms: nesting_level.clamp_delay_ms(delay_ms),
            first_deadline: None,
            is_interval: true,
            nesting_level: Some(nesting_level),
            extra_args,
        };
        if let Some(timers) = worker_isolate_timer_queues(scope) {
            timers.push_pending(timer_info);
        }
    }

    rv.set(v8::Integer::new(scope, timer_id as i32).into());
}

fn prepare_worker_timer_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    timer_name: &'static str,
) -> Option<(v8::Local<'s, v8::Value>, u64)> {
    let value = args.get(0);
    // Web IDL conversions precede both Trusted Types default-policy calls and
    // CSP checks. Preserve callable and TrustedScript union members as objects.
    let preserve_object = v8::Local::<v8::Object>::try_from(value).is_ok_and(|object| {
        object.is_callable() || crate::web_api_interfaces::TrustedScript::is_instance(scope, object)
    });
    let handler = if value.is_string() || preserve_object {
        value
    } else {
        value.to_string(scope)?.into()
    };
    let prefix = match timer_name {
        "setInterval" => "DedicatedWorkerGlobalScope.setInterval",
        _ => "DedicatedWorkerGlobalScope.setTimeout",
    };
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let mut scope = try_catch.init();
    let delay_ms = worker_timer_delay_ms(&mut scope, args, prefix);
    if scope.has_caught() {
        let _ = scope.rethrow();
        return None;
    }
    Some((handler, delay_ms))
}

fn worker_timer_callback_from_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    timer_name: &'static str,
) -> Result<Option<WorkerTimerCallback>, ()> {
    if let Ok(callback) = v8::Local::<v8::Object>::try_from(value)
        && callback.is_callable()
    {
        let current_context = scope.get_current_context();
        let relevant_context = callback
            .get_creation_context(scope)
            .unwrap_or(current_context);
        let incumbent_context = scope.get_incumbent_context().unwrap_or(current_context);
        let callback = webidl::WebIdlCallbackFunction::try_new(
            scope,
            callback,
            relevant_context,
            incumbent_context,
        )
        .expect("a callable worker timer handler must convert to a callback function");
        return Ok(Some(WorkerTimerCallback::webidl_timer(scope, callback)));
    }

    let requirements = worker_trusted_types_for_script_requirements(scope).unwrap_or_default();
    let sink = match timer_name {
        "setInterval" => "WorkerGlobalScope setInterval",
        _ => "WorkerGlobalScope setTimeout",
    };
    let Some(source) = crate::context_bootstrap::trusted_script_string_or_type_error(
        scope,
        value,
        requirements,
        sink,
        timer_name,
    ) else {
        return Err(());
    };
    let allow_trusted_types_eval =
        requirements.is_enforced() && worker_allows_trusted_types_eval(scope).unwrap_or(false);
    if !worker_allows_eval_code_generation_by_csp(scope, allow_trusted_types_eval, Some(&source))
        .unwrap_or(true)
    {
        return Ok(None);
    }
    let wrapper = format!("(function() {{\n{source}\n}})");
    let Some(source) = v8::String::new(scope, &wrapper) else {
        return Ok(None);
    };
    Ok(v8::Script::compile(scope, source, None)
        .and_then(|script| crate::script_execution::execute_compiled_script(scope, script))
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        .map(|callback| WorkerTimerCallback::string_timer(scope, callback)))
}

pub(super) fn worker_clear_timeout_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.length() > 0 {
        let id = args.get(0).uint32_value(scope).unwrap_or(0);
        if let Some(timers) = worker_isolate_timer_queues(scope) {
            timers.clear_pending_and_active(id);
        }
    }
}

pub(super) fn worker_timer_delay_ms<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    prefix: &'static str,
) -> u64 {
    u64::from(webidl::timer_milliseconds_arg(scope, args, 1, prefix))
}

pub(super) fn worker_clear_interval_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    // clearInterval is the same as clearTimeout in our implementation.
    worker_clear_timeout_callback(scope, args, rv);
}

pub(super) fn worker_request_animation_frame_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(state) = get_worker_state(scope) else {
        rv.set_uint32(0);
        return;
    };
    let Some(parsed) = webidl::parse_args::<WorkerRequestAnimationFrameArgs>(scope, &args) else {
        return;
    };

    let timer_id = {
        let mut s = state.borrow_mut();
        s.next_timer_id += 1;
        s.next_timer_id
    };
    let target_timestamp = monotonic_unix_epoch_millis() + 16.0;
    let timer_info = TimerInfo {
        id: WorkerTimerId::Timer(timer_id),
        callback: WorkerTimerCallback::webidl_animation_frame(
            scope,
            parsed.callback,
            target_timestamp,
        ),
        delay_ms: 16,
        first_deadline: None,
        is_interval: false,
        nesting_level: None,
        extra_args: Vec::new(),
    };
    if let Some(timers) = worker_isolate_timer_queues(scope) {
        timers.push_pending(timer_info);
    }
    rv.set_uint32(timer_id);
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
pub(super) struct WorkerGlobalTimerOperationsDeclaration {
    #[webapi(method = "setTimeout", callback = worker_set_timeout_callback, length = 1)]
    set_timeout: (),
    #[webapi(method = "clearTimeout", callback = worker_clear_timeout_callback, length = 1)]
    clear_timeout: (),
    #[webapi(method = "setInterval", callback = worker_set_interval_callback, length = 1)]
    set_interval: (),
    #[webapi(method = "clearInterval", callback = worker_clear_interval_callback, length = 1)]
    clear_interval: (),
    #[webapi(
        method = "requestAnimationFrame",
        callback = worker_request_animation_frame_callback,
        length = 1
    )]
    request_animation_frame: (),
    #[webapi(
        method = "cancelAnimationFrame",
        callback = worker_clear_timeout_callback,
        length = 1
    )]
    cancel_animation_frame: (),
    #[webapi(
        method = "queueMicrotask",
        callback = worker_queue_microtask_callback,
        length = 1
    )]
    queue_microtask: (),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::worker) enum WorkerTimerId {
    Timer(u32),
    SchedulerTask(u32),
}

impl WorkerTimerId {
    pub(in crate::worker) fn sequence(self) -> u32 {
        match self {
            Self::Timer(id) | Self::SchedulerTask(id) => id,
        }
    }
}

#[derive(Clone, Default)]
pub(in crate::worker) struct WorkerIsolateTimerQueues {
    pending: Rc<RefCell<Vec<TimerInfo>>>,
    cancelled: Rc<RefCell<HashSet<WorkerTimerId>>>,
}

impl WorkerIsolateTimerQueues {
    pub(in crate::worker) fn push_pending(&self, timer: TimerInfo) {
        self.pending.borrow_mut().push(timer);
    }

    pub(in crate::worker) fn clear_pending_and_active(&self, timer_id: u32) {
        self.cancel_timer(WorkerTimerId::Timer(timer_id));
    }

    pub(in crate::worker) fn cancel_active(&self, timer_id: u32) {
        self.cancelled
            .borrow_mut()
            .insert(WorkerTimerId::Timer(timer_id));
    }

    fn cancel_timer(&self, timer_id: WorkerTimerId) {
        self.pending
            .borrow_mut()
            .retain(|timer| timer.id != timer_id);
        self.cancelled.borrow_mut().insert(timer_id);
    }

    pub(in crate::worker) fn drain_pending(&self) -> Vec<TimerInfo> {
        self.pending.borrow_mut().drain(..).collect()
    }

    pub(in crate::worker) fn is_cancelled(&self, timer_id: WorkerTimerId) -> bool {
        self.cancelled.borrow().contains(&timer_id)
    }

    pub(in crate::worker) fn drain_cancelled(&self) -> HashSet<WorkerTimerId> {
        let cancelled = std::mem::take(&mut *self.cancelled.borrow_mut());
        if !cancelled.is_empty() {
            self.pending
                .borrow_mut()
                .retain(|timer| !cancelled.contains(&timer.id));
        }
        cancelled
    }
}

pub(in crate::worker) fn worker_isolate_timer_queues(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<WorkerIsolateTimerQueues> {
    scope.get_slot::<WorkerIsolateTimerQueues>().cloned()
}

pub(in crate::worker) struct TimerInfo {
    pub(in crate::worker) id: WorkerTimerId,
    pub(in crate::worker) callback: WorkerTimerCallback,
    pub(in crate::worker) delay_ms: u64,
    /// Browser algorithms such as XHR count from send(), including time spent
    /// in the registering script task. Ordinary JS timers retain their existing
    /// event-loop admission and interval scheduling.
    pub(in crate::worker) first_deadline: Option<tokio::time::Instant>,
    pub(in crate::worker) is_interval: bool,
    pub(in crate::worker) nesting_level: Option<TimerNestingLevel>,
    pub(in crate::worker) extra_args: Vec<v8::Global<v8::Value>>,
}

pub(crate) fn queue_worker_scheduler_task(
    scope: &mut v8::PinScope<'_, '_>,
    task: ScheduledTask,
    delay_ms: u64,
) -> Option<TimerId> {
    let timers = worker_isolate_timer_queues(scope)?;
    let state = get_worker_state(scope)?;
    let mut state = state.borrow_mut();
    state.next_timer_id = state.next_timer_id.checked_add(1)?;
    let id = TimerId::new(state.next_timer_id)?;
    timers.push_pending(TimerInfo {
        id: WorkerTimerId::SchedulerTask(id.get()),
        callback: WorkerTimerCallback::scheduler_task(task),
        delay_ms,
        first_deadline: None,
        is_interval: false,
        nesting_level: None,
        extra_args: Vec::new(),
    });
    Some(id)
}

pub(crate) fn cancel_worker_scheduler_task(scope: &mut v8::PinScope<'_, '_>, id: TimerId) -> bool {
    let Some(timers) = worker_isolate_timer_queues(scope) else {
        return false;
    };
    timers.cancel_timer(WorkerTimerId::SchedulerTask(id.get()));
    true
}
