use super::super::timer_callback::WorkerTimerCallback;
use super::*;
use crate::html_timer::{HtmlTimerTask, schedule_html_timer};
use crate::scheduling::ScheduledTask;
use moli_time::{TimerId, TimerScheduler};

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
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    queue_worker_html_timer(scope, args, rv, false);
}

pub(super) fn worker_set_interval_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    queue_worker_html_timer(scope, args, rv, true);
}

fn queue_worker_html_timer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
    repeating: bool,
) {
    let Some(timers) = worker_timer_scheduler(scope) else {
        return;
    };
    if args.length() == 0 {
        let id = timers.borrow_mut().allocate_id();
        rv.set_int32(id.get() as i32);
        return;
    }
    let timer_name = if repeating {
        "setInterval"
    } else {
        "setTimeout"
    };
    let Some((handler, delay_ms)) = prepare_worker_timer_arguments(scope, &args, timer_name) else {
        return;
    };
    let callback = match worker_timer_callback_from_arg(scope, handler, timer_name) {
        Ok(Some(callback)) => callback,
        Ok(None) => {
            rv.set_uint32(0);
            return;
        }
        Err(()) => return,
    };
    let extra_args = (2..args.length())
        .map(|i| v8::Global::new(scope, args.get(i)))
        .collect();
    let (html_timer, delay_ms) = schedule_html_timer(scope, delay_ms, repeating);
    let id = schedule_worker_timer(
        &timers,
        WorkerTimerTask {
            callback,
            html_timer: Some(html_timer),
            explicit_deadline: false,
            extra_args,
        },
        delay_ms,
    );
    rv.set_int32(id.get() as i32);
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
    let delay_ms = u64::from(webidl::timer_milliseconds_arg(&mut scope, args, 1, prefix));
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

    let requirements =
        super::content_security_policy::worker_trusted_types_for_script_requirements(scope)
            .unwrap_or_default();
    let requires_trusted_types = requirements.is_enforced();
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
        requires_trusted_types && worker_allows_trusted_types_eval(scope).unwrap_or(false);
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
        .and_then(|script| crate::script_execution::execute_compiled_script(scope, script).ok())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        .map(|callback| WorkerTimerCallback::string_timer(scope, callback)))
}

pub(super) fn worker_clear_timeout_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(id) = args.get(0).uint32_value(scope).and_then(TimerId::new) else {
        return;
    };
    let Some(timers) = worker_timer_scheduler(scope) else {
        return;
    };
    let mut timers = timers.borrow_mut();
    // A running timer owns its payload until the callback returns.
    if timers
        .active_payload(id)
        .is_none_or(|task| !task.callback.is_scheduler_task())
    {
        timers.cancel(id);
    }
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
    let Some(timers) = worker_timer_scheduler(scope) else {
        rv.set_uint32(0);
        return;
    };
    let Some(parsed) = webidl::parse_args::<WorkerRequestAnimationFrameArgs>(scope, &args) else {
        return;
    };

    let Some(clock) = moli_webapi::performance::clock::current(scope) else {
        rv.set_uint32(0);
        return;
    };
    let target_timestamp = clock.relative_millis(moli_time::monotonic_epoch_millis() + 16.0);
    let callback =
        WorkerTimerCallback::webidl_animation_frame(scope, parsed.callback, target_timestamp);
    let id = schedule_worker_timer(&timers, WorkerTimerTask::once(callback), 16);
    rv.set_uint32(id.get());
}

/// Timer and microtask operations of the WindowOrWorkerGlobalScope mixin,
/// installed on `WorkerGlobalScope.prototype` (WebIDL [Global]).
#[derive(Default, WebApiObject)]
#[webapi(
    fragment,
    enumerable,
    receiver = crate::context_bootstrap::is_current_realm_global_receiver
)]
pub(super) struct WorkerGlobalTimerOperationsDeclaration {
    #[webapi(method = "setTimeout", callback = worker_set_timeout_callback, length = 1)]
    set_timeout: (),
    #[webapi(method = "clearTimeout", callback = worker_clear_timeout_callback, length = 0)]
    clear_timeout: (),
    #[webapi(method = "setInterval", callback = worker_set_interval_callback, length = 1)]
    set_interval: (),
    #[webapi(method = "clearInterval", callback = worker_clear_interval_callback, length = 0)]
    clear_interval: (),
    #[webapi(
        method = "queueMicrotask",
        callback = worker_queue_microtask_callback,
        length = 1
    )]
    queue_microtask: (),
}

/// `DedicatedWorkerGlobalScope includes AnimationFrameProvider`: these are own
/// members of the dedicated worker's [Global] object. Shared and service
/// workers do not have them.
#[derive(Default, WebApiObject)]
#[webapi(plain, enumerable)]
pub(super) struct DedicatedWorkerAnimationFrameOperationsDeclaration {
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
}

pub(in crate::worker) type WorkerTimerScheduler = Rc<RefCell<TimerScheduler<WorkerTimerTask>>>;

pub(in crate::worker) fn worker_timer_scheduler(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<WorkerTimerScheduler> {
    scope.get_slot::<WorkerTimerScheduler>().cloned()
}

pub(in crate::worker) struct WorkerTimerTask {
    pub(in crate::worker) callback: WorkerTimerCallback,
    pub(in crate::worker) html_timer: Option<HtmlTimerTask>,
    pub(in crate::worker) extra_args: Vec<v8::Global<v8::Value>>,
    pub(in crate::worker) explicit_deadline: bool,
}

impl WorkerTimerTask {
    pub(in crate::worker) fn once(callback: WorkerTimerCallback) -> Self {
        Self {
            callback,
            html_timer: None,
            extra_args: Vec::new(),
            explicit_deadline: false,
        }
    }
}

pub(in crate::worker) fn schedule_worker_timer(
    timers: &WorkerTimerScheduler,
    task: WorkerTimerTask,
    delay_ms: u64,
) -> TimerId {
    timers
        .borrow_mut()
        .schedule_after(task, delay_ms, tokio::time::Instant::now().into_std())
}

pub(crate) fn queue_worker_scheduler_task(
    scope: &mut v8::PinScope<'_, '_>,
    task: ScheduledTask,
    delay_ms: u64,
) -> Option<TimerId> {
    let timers = worker_timer_scheduler(scope)?;
    Some(schedule_worker_timer(
        &timers,
        WorkerTimerTask::once(WorkerTimerCallback::scheduler_task(task)),
        delay_ms,
    ))
}

pub(crate) fn cancel_worker_scheduler_task(scope: &mut v8::PinScope<'_, '_>, id: TimerId) -> bool {
    let Some(timers) = worker_timer_scheduler(scope) else {
        return false;
    };
    let mut timers = timers.borrow_mut();
    timers
        .active_payload(id)
        .is_some_and(|task| task.callback.is_scheduler_task())
        && timers.cancel(id)
}
