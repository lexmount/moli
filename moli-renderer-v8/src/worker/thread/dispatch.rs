use crate::web_api_interfaces;
use moli_webapi::events::dispatch_init::ServiceWorkerExtendableMessageEventInitDeclaration;
use moli_webapi::events::fallback::PlainPromiseRejectionEventDeclaration;
use moli_webapi::events::state::EventState;
use moli_webapi::events::subclasses::construct_native_promise_rejection_event;
use std::{
    cell::{Cell, RefCell},
    pin::pin,
    rc::Rc,
};

use tokio::sync::mpsc;

use moli_webapi_declare::WebApiObject;

use crate::context_bootstrap::{
    MessagePortDeliveryRunResult, current_message_port_registry,
    dispatch_one_message_port_event_for_port, dispatch_worker_service_worker_controller_change,
    ensure_message_port_wrapper_for_id, mark_event_trusted,
    runtime_message_allowed_for_current_target, structured_deserialize_value_for_message_event,
};
use crate::diagnostics::ErrorReportOutcome;
use crate::exception_reporting::{V8ExceptionReport, log_unhandled_promise_rejection};
use crate::html_timer::{HtmlTimerTask, with_html_timer_task};
use crate::network::ResourceInterceptionBody;
use crate::network_host::{
    BodyChunkSink, MaterializedResponseBody, MaterializedResponseHead,
    build_navigation_preload_response_object_from_stream_with_metadata,
    build_service_worker_request_object, close_pending_network_body_stream,
    enqueue_pending_network_body_chunk, error_pending_network_body_stream_with_reason,
    materialize_response_object_body_with_chunk_sink,
    materialize_response_object_head_for_service_worker_respond_with,
    materialized_body_bytes_from_value, new_network_body_source_id,
};
use crate::network_host::{ServiceWorkerNativeBody, take_service_worker_native_body};
use crate::runtime::{
    ServiceWorkerEventId, ServiceWorkerFetchCompletion, ServiceWorkerFetchEvent,
    ServiceWorkerFetchResult, ServiceWorkerFetchStreamStarted, ServiceWorkerLifecycleCompletion,
    ServiceWorkerLifecycleEvent, ServiceWorkerLifecycleEventKind, ServiceWorkerMessageCompletion,
    ServiceWorkerMessageEvent, ServiceWorkerNavigationPreloadFailure,
    ServiceWorkerNavigationPreloadResponseStarted, ServiceWorkerNavigationPreloadStreamChunk,
    ServiceWorkerNavigationPreloadStreamFinished, ServiceWorkerNotificationCompletion,
    ServiceWorkerNotificationEvent, ServiceWorkerPeriodicSyncCompletion,
    ServiceWorkerPeriodicSyncEvent, ServiceWorkerPushCompletion, ServiceWorkerPushEvent,
    ServiceWorkerSyncCompletion, ServiceWorkerSyncEvent,
};
use crate::service_worker_runtime::ServiceWorkerFetchLifetimeUpdate;
use crate::structured_clone::V8StructuredClonePayload;
use crate::types::{BroadcastChannelId, MessagePortId, NetworkBodySourceId};
use crate::util::{get_private_value, serialize_v8_array, throw_type_error, v8str};
use crate::webidl::v8_string;
use crate::worker::abort::{
    abort_worker_signal_by_id, worker_abort_error_value, worker_abort_signal_id,
};
use crate::worker::global_scope::{ServiceWorkerResponsePipe, ServiceWorkerResponseStream};
use tracing::trace;

use super::super::global_scope::{
    PendingServiceWorkerFetchEvent, PendingServiceWorkerLifecycleEvent,
    PendingServiceWorkerMessageEvent, PendingServiceWorkerNavigationPreload,
    PendingServiceWorkerNotificationEvent, PendingServiceWorkerPeriodicSyncEvent,
    PendingServiceWorkerPushEvent, PendingServiceWorkerSyncEvent,
    ServiceWorkerFetchResponseDelivery, WORKER_EXCEPTION_COLUMN_SLOT, WORKER_EXCEPTION_LINE_SLOT,
    WORKER_EXCEPTION_SOURCE_SLOT, WorkerTimerTask, get_worker_state,
    register_shared_worker_connection_port, worker_exception_report_target,
};
use super::super::handle::{
    ServiceWorkerResponseBodyProgress, WorkerErrorPhase, WorkerErrorReport, WorkerErrorSource,
    WorkerMessage, WorkerParentErrorEventKind, WorkerToParentMessage,
};
use super::super::timer_callback::WorkerTimerCallbackOutcome;
use super::WorkerGlobalKind;

const SERVICE_WORKER_LIFECYCLE_EVENT_ID_SLOT: &str = "__lmServiceWorkerLifecycleEventId";
const SERVICE_WORKER_FETCH_EVENT_ID_SLOT: &str = "__lmServiceWorkerFetchEventId";
const SERVICE_WORKER_MESSAGE_EVENT_ID_SLOT: &str = "__lmServiceWorkerMessageEventId";
const SERVICE_WORKER_NOTIFICATION_EVENT_ID_SLOT: &str = "__lmServiceWorkerNotificationEventId";
const SERVICE_WORKER_PUSH_EVENT_ID_SLOT: &str = "__lmServiceWorkerPushEventId";
const SERVICE_WORKER_SYNC_EVENT_ID_SLOT: &str = "__lmServiceWorkerSyncEventId";
const SERVICE_WORKER_PERIODIC_SYNC_EVENT_ID_SLOT: &str = "__lmServiceWorkerPeriodicSyncEventId";
// Retain enough reported rejections to populate `rejectionhandled.reason`
// without letting long-lived workers accumulate unbounded promise state.
const MAX_REPORTED_WORKER_PROMISE_REJECTIONS: usize = 1024;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Event, prototype = "Object")]
struct WorkerBasicEventDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    r#type: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable, constructor_default = false)]
    default_prevented: bool,
    #[webapi(method, enumerable, callback = worker_event_prevent_default_callback)]
    prevent_default: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ExtendableEvent, prototype = "Object",)]
struct ServiceWorkerLifecycleEventDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    r#type: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    default_prevented: bool,
    #[webapi(method, enumerable, callback = worker_event_prevent_default_callback)]
    prevent_default: (),
    #[webapi(method, enumerable, callback = service_worker_wait_until_callback, length = 1)]
    wait_until: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::FetchEvent)]
struct ServiceWorkerFetchEventDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    r#type: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    default_prevented: bool,
    #[webapi(data_property, enumerable)]
    is_reload: bool,
    #[webapi(method, enumerable, callback = worker_event_prevent_default_callback)]
    prevent_default: (),
    #[webapi(method, enumerable, callback = service_worker_wait_until_callback, length = 1)]
    wait_until: (),
    #[webapi(method, enumerable, callback = service_worker_respond_with_callback)]
    respond_with: (),
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::ExtendableMessageEvent,
    prototype = "Object",)]
struct ServiceWorkerMessageEventDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    r#type: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    data: v8::Local<'scope, v8::Value>,
    #[webapi(data_property, enumerable)]
    source: v8::Local<'scope, v8::Value>,
    #[webapi(data_property, enumerable)]
    origin: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    ports: v8::Local<'scope, v8::Array>,
    #[webapi(data_property, enumerable)]
    default_prevented: bool,
    #[webapi(method, enumerable, callback = worker_event_prevent_default_callback)]
    prevent_default: (),
    #[webapi(method, enumerable, callback = service_worker_wait_until_callback, length = 1)]
    wait_until: (),
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct ServiceWorkerMessageDispatchMethodsDeclaration {
    #[webapi(
        method = "preventDefault",
        callback = worker_event_prevent_default_callback,
        length = 1
    )]
    prevent_default: (),
    #[webapi(
        method = "waitUntil",
        callback = service_worker_wait_until_callback,
        length = 1
    )]
    wait_until: (),
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::NotificationEvent,
    prototype = "Object",)]
struct ServiceWorkerNotificationEventDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    r#type: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    notification: v8::Local<'scope, v8::Object>,
    #[webapi(data_property, enumerable)]
    action: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    default_prevented: bool,
    #[webapi(method, enumerable, callback = worker_event_prevent_default_callback)]
    prevent_default: (),
    #[webapi(method, enumerable, callback = service_worker_wait_until_callback, length = 1)]
    wait_until: (),
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::PushEvent,
    prototype = "Object",)]
struct ServiceWorkerPushEventDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    r#type: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    data: v8::Local<'scope, v8::Value>,
    #[webapi(data_property, enumerable)]
    default_prevented: bool,
    #[webapi(method, enumerable, callback = worker_event_prevent_default_callback)]
    prevent_default: (),
    #[webapi(method, enumerable, callback = service_worker_wait_until_callback, length = 1)]
    wait_until: (),
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::SyncEvent,
    prototype = "Object",)]
struct ServiceWorkerSyncEventDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    r#type: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    tag: v8::Local<'scope, v8::String>,
    #[webapi(data_property = "lastChance", enumerable)]
    last_chance: bool,
    #[webapi(data_property, enumerable)]
    default_prevented: bool,
    #[webapi(method, enumerable, callback = worker_event_prevent_default_callback)]
    prevent_default: (),
    #[webapi(method, enumerable, callback = service_worker_wait_until_callback, length = 1)]
    wait_until: (),
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::PeriodicSyncEvent,
    prototype = "Object",)]
struct ServiceWorkerPeriodicSyncEventDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    r#type: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    tag: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    default_prevented: bool,
    #[webapi(method, enumerable, callback = worker_event_prevent_default_callback)]
    prevent_default: (),
    #[webapi(method, enumerable, callback = service_worker_wait_until_callback, length = 1)]
    wait_until: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ServiceWorkerRespondWithCallbackDataDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    event_id: v8::Local<'scope, v8::BigInt>,
    #[webapi(data_property, enumerable)]
    fulfilled: bool,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ServiceWorkerRespondWithLifetimeCallbackDataDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    event_id: v8::Local<'scope, v8::BigInt>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ServiceWorkerRespondWithBodyCallbackDataDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    event_id: v8::Local<'scope, v8::BigInt>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ServiceWorkerWaitUntilEventKind {
    Lifecycle,
    Fetch,
    Message,
    Notification,
    Push,
    Sync,
    PeriodicSync,
}

#[derive(Clone)]
struct PendingWorkerPromiseRejection {
    promise: v8::Global<v8::Promise>,
    reason: Option<v8::Global<v8::Value>>,
}

struct WorkerPromiseRejectDispatchSlot {
    worker_wake_tx: mpsc::UnboundedSender<WorkerMessage>,
    pending_unhandled_rejections: Rc<RefCell<Vec<PendingWorkerPromiseRejection>>>,
    reported_unhandled_rejections: Rc<RefCell<Vec<PendingWorkerPromiseRejection>>>,
    unhandled_rejection_task_queued: Rc<Cell<bool>>,
}

pub(super) fn install_worker_promise_rejection_dispatch(
    isolate: &mut v8::OwnedIsolate,
    worker_wake_tx: mpsc::UnboundedSender<WorkerMessage>,
) {
    isolate.set_slot(WorkerPromiseRejectDispatchSlot {
        worker_wake_tx,
        pending_unhandled_rejections: Rc::new(RefCell::new(Vec::new())),
        reported_unhandled_rejections: Rc::new(RefCell::new(Vec::new())),
        unhandled_rejection_task_queued: Rc::new(Cell::new(false)),
    });
    isolate.set_promise_reject_callback(worker_promise_reject_callback);
}

fn worker_promise_reject_dispatch_state(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<(
    Rc<RefCell<Vec<PendingWorkerPromiseRejection>>>,
    Rc<RefCell<Vec<PendingWorkerPromiseRejection>>>,
    Rc<Cell<bool>>,
)> {
    scope
        .get_slot::<WorkerPromiseRejectDispatchSlot>()
        .map(|slot| {
            (
                slot.pending_unhandled_rejections.clone(),
                slot.reported_unhandled_rejections.clone(),
                slot.unhandled_rejection_task_queued.clone(),
            )
        })
}

fn worker_promise_reject_task_state(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<(
    mpsc::UnboundedSender<WorkerMessage>,
    Rc<RefCell<Vec<PendingWorkerPromiseRejection>>>,
    Rc<Cell<bool>>,
)> {
    scope
        .get_slot::<WorkerPromiseRejectDispatchSlot>()
        .map(|slot| {
            (
                slot.worker_wake_tx.clone(),
                slot.pending_unhandled_rejections.clone(),
                slot.unhandled_rejection_task_queued.clone(),
            )
        })
}

fn pending_worker_promise_rejection_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rejection: &PendingWorkerPromiseRejection,
    promise: v8::Local<'s, v8::Promise>,
) -> bool {
    v8::Local::new(scope, &rejection.promise).strict_equals(promise.into())
}

pub(super) fn perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(
    scope: &mut v8::PinScope<'_, '_>,
) {
    let Some(_checkpoint_scope) = crate::script_cleanup::MicrotaskCheckpointScope::enter(scope)
    else {
        return;
    };
    if moli_v8_util::js::pending::checkpoint(scope).is_err() {
        return;
    }
    crate::worker::module_runtime::finish_worker_import_turn(scope);
    queue_pending_worker_promise_rejection_task(scope);
    crate::context_bootstrap::run_end_of_microtask_checkpoint_tasks(scope);
}

/// Run one selected Worker task. Return true from the task body when it
/// consumed a task. A stale delivery can return false without a checkpoint.
pub(super) fn run_worker_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    task: impl FnOnce(&mut v8::PinScope<'s, '_>) -> bool,
) -> bool {
    run_worker_task_with_admission(scope, false, task)
}

/// Complete a bootstrap evaluation already produced by the closing task.
/// Other callers use the ordinary admission rule.
pub(super) fn run_worker_task_with_admission<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    allow_closing: bool,
    task: impl FnOnce(&mut v8::PinScope<'s, '_>) -> bool,
) -> bool {
    if moli_v8_util::js::is_stopping(scope)
        || !get_worker_state(scope).is_some_and(|state| {
            let state = state.borrow();
            (allow_closing || !state.closed) && state.callback_invocation_allowed()
        })
    {
        return false;
    }
    let _execution = moli_v8_util::js::ExecutionScope::enter(scope);
    if !task(scope) {
        return false;
    }
    // close() stops future tasks. The current task still completes its microtasks.
    if !moli_v8_util::js::is_stopping(scope) && !crate::worker::worker_termination_requested(scope)
    {
        perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
    }
    true
}

fn run_worker_task_in_context(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    task: impl for<'s> FnOnce(&mut v8::PinScope<'s, '_>, v8::Local<'s, v8::Context>) -> bool,
) -> bool {
    let scope = pin!(v8::HandleScope::new(isolate));
    let scope = &mut scope.init();
    let ctx = v8::Local::new(scope, context);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    run_worker_task(scope, |scope| task(scope, ctx))
}

pub(crate) fn perform_callback_cleanup_checkpoint_if_worker(
    scope: &mut v8::PinScope<'_, '_>,
) -> bool {
    if scope
        .get_slot::<WorkerPromiseRejectDispatchSlot>()
        .is_none()
    {
        return false;
    }
    perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
    true
}

fn queue_pending_worker_promise_rejection_task(scope: &mut v8::PinScope<'_, '_>) {
    let Some((worker_wake_tx, pending_unhandled_rejections, task_queued)) =
        worker_promise_reject_task_state(scope)
    else {
        return;
    };
    if pending_unhandled_rejections.borrow().is_empty() || task_queued.get() {
        return;
    }
    task_queued.set(true);
    let _ = worker_wake_tx.send(WorkerMessage::DispatchPendingPromiseRejections);
}

pub(super) fn dispatch_queued_worker_promise_rejections(scope: &mut v8::PinScope<'_, '_>) {
    if let Some((_, _, task_queued)) = worker_promise_reject_task_state(scope) {
        task_queued.set(false);
    }
    flush_pending_worker_promise_rejections(scope);
}

fn flush_pending_worker_promise_rejections(scope: &mut v8::PinScope<'_, '_>) {
    let Some((pending_unhandled_rejections, reported_unhandled_rejections, _task_queued)) =
        worker_promise_reject_dispatch_state(scope)
    else {
        return;
    };
    let pending = std::mem::take(&mut *pending_unhandled_rejections.borrow_mut());

    for rejection in pending {
        let promise = v8::Local::new(scope, &rejection.promise);
        if promise.has_handler() {
            continue;
        }
        let reason = rejection
            .reason
            .as_ref()
            .map(|reason| v8::Local::new(scope, reason));
        let allows_default =
            dispatch_worker_promise_rejection_event(scope, "unhandledrejection", promise, reason);
        // Do not expose a `rejectionhandled` transition when the handler was
        // attached by the `unhandledrejection` listener itself.
        if !promise.has_handler() {
            remember_reported_worker_promise_rejection(
                &reported_unhandled_rejections,
                rejection.clone(),
            );
        }
        with_worker_diagnostic(scope, |scope, source| {
            crate::exception_reporting::diagnostic_from_unhandled_rejection(
                scope,
                source,
                reason,
                !allows_default,
            )
        });
        if allows_default {
            log_unhandled_promise_rejection(scope, reason);
        }
    }
}

fn remember_reported_worker_promise_rejection(
    reported_unhandled_rejections: &Rc<RefCell<Vec<PendingWorkerPromiseRejection>>>,
    rejection: PendingWorkerPromiseRejection,
) {
    let mut reported = reported_unhandled_rejections.borrow_mut();
    if reported.len() >= MAX_REPORTED_WORKER_PROMISE_REJECTIONS {
        reported.remove(0);
    }
    reported.push(rejection);
}

unsafe extern "C" fn worker_promise_reject_callback(message: v8::PromiseRejectMessage<'_>) {
    let scope = pin!(unsafe { v8::CallbackScope::new(&message) });
    let scope = &mut scope.init();
    let context = scope.get_current_context();
    let scope = &mut v8::ContextScope::new(scope, context);

    let Some((pending_unhandled_rejections, reported_unhandled_rejections, _task_queued)) =
        worker_promise_reject_dispatch_state(scope)
    else {
        return;
    };

    match message.get_event() {
        v8::PromiseRejectEvent::PromiseRejectWithNoHandler => {
            if scope
                .get_current_host_defined_options()
                .is_some_and(|options| {
                    crate::util::script_muted_errors_from_host_defined_options(scope, options)
                        == Some(true)
                })
            {
                return;
            }
            let promise = message.get_promise();
            let mut pending = pending_unhandled_rejections.borrow_mut();
            if pending.iter().any(|rejection| {
                pending_worker_promise_rejection_matches(scope, rejection, promise)
            }) {
                return;
            }
            pending.push(PendingWorkerPromiseRejection {
                promise: v8::Global::new(scope, promise),
                reason: message
                    .get_value()
                    .map(|reason| v8::Global::new(scope, reason)),
            });
        }
        v8::PromiseRejectEvent::PromiseHandlerAddedAfterReject => {
            let promise = message.get_promise();
            let mut pending = pending_unhandled_rejections.borrow_mut();
            if let Some(index) = pending.iter().position(|rejection| {
                pending_worker_promise_rejection_matches(scope, rejection, promise)
            }) {
                // The notification task iterates this list in rejection order.
                pending.remove(index);
                return;
            }
            drop(pending);

            let reported = {
                let mut reported = reported_unhandled_rejections.borrow_mut();
                reported
                    .iter()
                    .position(|rejection| {
                        pending_worker_promise_rejection_matches(scope, rejection, promise)
                    })
                    .map(|index| reported.swap_remove(index))
            };
            let Some(rejection) = reported else {
                return;
            };
            let reason = rejection
                .reason
                .as_ref()
                .map(|reason| v8::Local::new(scope, reason))
                .or_else(|| message.get_value());
            let _ =
                dispatch_worker_promise_rejection_event(scope, "rejectionhandled", promise, reason);
        }
        _ => {}
    }
}

pub(super) fn event_bool_property(
    scope: &mut v8::PinScope<'_, '_>,
    event: v8::Local<'_, v8::Object>,
    key: &str,
) -> bool {
    let key = v8::String::new(scope, key).unwrap();
    crate::context_bootstrap::event_backing(scope, event)
        .get(scope, key.into())
        .is_some_and(|value| value.is_true())
}

fn worker_event_prevent_default_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let event = args.this();
    let _ = crate::context_bootstrap::event_backing(scope, event).set(
        scope,
        v8str(scope, "defaultPrevented").into(),
        v8::Boolean::new(scope, true).into(),
    );
}

fn new_worker_event_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
) -> v8::Local<'s, v8::Object> {
    WorkerBasicEventDeclaration::new(v8::String::new(scope, event_type).unwrap())
        .bind(scope)
        .expect("worker basic Event declaration should bind")
}

fn new_worker_message_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    data: v8::Local<'s, v8::Value>,
    source: Option<v8::Local<'s, v8::Value>>,
    ports: v8::Local<'s, v8::Array>,
) -> v8::Local<'s, v8::Object> {
    let source = source.unwrap_or_else(|| v8::null(scope).into());
    crate::context_bootstrap::construct_original_message_event(
        scope,
        event_type,
        data,
        "",
        &[],
        source,
        ports,
    )
    .expect("worker MessageEvent should initialize")
}

fn new_worker_promise_rejection_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    promise: v8::Local<'s, v8::Promise>,
    reason: Option<v8::Local<'s, v8::Value>>,
) -> v8::Local<'s, v8::Object> {
    if let Some(event) =
        construct_native_promise_rejection_event(scope, event_type, promise, reason)
    {
        return event;
    }

    let event = new_worker_event_object(scope, event_type);
    let _ = PlainPromiseRejectionEventDeclaration::new(
        promise,
        reason.unwrap_or_else(|| v8::null(scope).into()),
    )
    .initialize(scope, event);
    event
}

fn dispatch_worker_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    event: v8::Local<'s, v8::Object>,
    event_type: &str,
    checkpoint: bool,
) {
    mark_event_trusted(scope, event);
    if checkpoint {
        crate::context_bootstrap::dispatch_simple_event_target_event_with_checkpoint(
            scope,
            target,
            event_type,
            event,
            perform_worker_microtask_checkpoint_and_report_pending_promise_rejections,
        );
    } else {
        crate::context_bootstrap::dispatch_simple_event_target_event(
            scope, target, event_type, event,
        );
    }
}

fn dispatch_worker_promise_rejection_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    promise: v8::Local<'s, v8::Promise>,
    reason: Option<v8::Local<'s, v8::Value>>,
) -> bool {
    let global = scope.get_current_context().global(scope);
    let event = new_worker_promise_rejection_event(scope, event_type, promise, reason);

    dispatch_worker_event(scope, global, event, event_type, false);

    !event_bool_property(scope, event, "defaultPrevented")
}

fn worker_exception_source_override<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    exception: v8::Local<'s, v8::Value>,
) -> Option<String> {
    let object = v8::Local::<v8::Object>::try_from(exception).ok()?;
    get_private_value(scope, object, WORKER_EXCEPTION_SOURCE_SLOT)?
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
        .filter(|value| !value.is_empty())
}

fn worker_exception_number_override<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    exception: v8::Local<'s, v8::Value>,
    slot: &str,
) -> Option<usize> {
    let object = v8::Local::<v8::Object>::try_from(exception).ok()?;
    let value = get_private_value(scope, object, slot)?;
    let number = value.number_value(scope)?;
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    Some(number as usize)
}

fn apply_worker_exception_location_overrides<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    report: &mut V8ExceptionReport,
    exception: Option<v8::Local<'s, v8::Value>>,
) {
    let Some(exception) = exception else {
        return;
    };
    if let Some(source) = worker_exception_source_override(scope, exception) {
        report.source = Some(source);
    }
    if let Some(line) =
        worker_exception_number_override(scope, exception, WORKER_EXCEPTION_LINE_SLOT)
    {
        report.line = Some(line);
    }
    if let Some(column) =
        worker_exception_number_override(scope, exception, WORKER_EXCEPTION_COLUMN_SLOT)
    {
        report.column = Some(column);
    }
}

struct WorkerErrorReportingScope(Rc<RefCell<super::WorkerGlobalState>>);

impl Drop for WorkerErrorReportingScope {
    fn drop(&mut self) {
        self.0.borrow_mut().in_error_reporting_mode = false;
    }
}

pub(super) fn dispatch_worker_error_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    report: &WorkerErrorReport,
    exception: Option<v8::Local<'s, v8::Value>>,
) -> bool {
    let _reporting_scope = if let Some(state) = get_worker_state(scope) {
        if state.borrow().in_error_reporting_mode {
            // A nested exception remains unhandled and propagates to the
            // parent, without recursively firing another local error event.
            return false;
        }
        state.borrow_mut().in_error_reporting_mode = true;
        Some(WorkerErrorReportingScope(state))
    } else {
        None
    };
    let error = exception.unwrap_or_else(|| v8::undefined(scope).into());
    let event = crate::context_bootstrap::construct_original_error_event(
        scope,
        &report.message,
        &report.filename,
        report.lineno,
        report.colno,
        error,
    )
    .expect("native Worker ErrorEvent should initialize");
    mark_event_trusted(scope, event);
    !crate::context_bootstrap::dispatch_simple_event_target_event(scope, global, "error", event)
}

pub(super) fn dispatch_service_worker_lifecycle_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerLifecycleEvent,
) {
    run_worker_task_in_context(isolate, context, |scope, ctx| {
        let global = ctx.global(scope);
        dispatch_service_worker_lifecycle_event_in_context(scope, global, state, event);
        true
    });
}

pub(super) fn dispatch_service_worker_fetch_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerFetchEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    run_worker_task_in_context(isolate, context, |scope, ctx| {
        let global = ctx.global(scope);
        dispatch_service_worker_fetch_event_in_context(scope, global, state, event, parent_tx);
        true
    });
}

pub(super) fn cancel_service_worker_fetch_stream(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
    body_source_id: NetworkBodySourceId,
) {
    run_worker_task_in_context(isolate, context, |scope, _| {
        cancel_service_worker_fetch_stream_in_context(scope, state, event_id, body_source_id);
        true
    });
}

pub(super) fn abort_service_worker_fetch_request_signal(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
    reason: Option<V8StructuredClonePayload>,
) {
    run_worker_task_in_context(isolate, context, |scope, _| {
        abort_service_worker_fetch_request_signal_in_context(scope, state, event_id, reason);
        true
    });
}

pub(super) fn dispatch_service_worker_message_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerMessageEvent,
) {
    run_worker_task_in_context(isolate, context, |scope, ctx| {
        let global = ctx.global(scope);
        dispatch_service_worker_message_event_in_context(scope, global, state, event);
        true
    });
}

pub(super) fn dispatch_service_worker_controller_change_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
) {
    run_worker_task_in_context(isolate, context, |scope, _| {
        dispatch_worker_service_worker_controller_change(scope);
        true
    });
}

pub(super) fn dispatch_service_worker_notification_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerNotificationEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    run_worker_task_in_context(isolate, context, |scope, ctx| {
        let global = ctx.global(scope);
        dispatch_service_worker_notification_event_in_context(
            scope, global, state, event, parent_tx,
        );
        true
    });
}

pub(super) fn dispatch_service_worker_push_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerPushEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    run_worker_task_in_context(isolate, context, |scope, ctx| {
        let global = ctx.global(scope);
        dispatch_service_worker_push_event_in_context(scope, global, state, event, parent_tx);
        true
    });
}

pub(super) fn dispatch_service_worker_sync_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerSyncEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    run_worker_task_in_context(isolate, context, |scope, ctx| {
        let global = ctx.global(scope);
        dispatch_service_worker_sync_event_in_context(scope, global, state, event, parent_tx);
        true
    });
}

pub(super) fn dispatch_service_worker_periodic_sync_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerPeriodicSyncEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    run_worker_task_in_context(isolate, context, |scope, ctx| {
        let global = ctx.global(scope);
        dispatch_service_worker_periodic_sync_event_in_context(
            scope, global, state, event, parent_tx,
        );
        true
    });
}

fn dispatch_service_worker_lifecycle_event_in_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerLifecycleEvent,
) {
    let event_object = new_service_worker_lifecycle_event(scope, event.kind);
    set_service_worker_event_id(scope, event_object, event.event_id);
    {
        let mut state = state.borrow_mut();
        state.pending_service_worker_lifecycle_events.insert(
            event.event_id,
            PendingServiceWorkerLifecycleEvent {
                completion: ServiceWorkerLifecycleCompletion {
                    event_id: event.event_id,
                    owner: event.owner.clone(),
                    kind: event.kind,
                    result: Ok(()),
                },
                pending_wait_until_count: 0,
                dispatch_finished: false,
            },
        );
    }

    let event_type = event.kind.as_str();
    dispatch_worker_event(scope, global, event_object, event_type, true);
    mark_service_worker_lifecycle_dispatch_finished(state, event.event_id);
    maybe_send_service_worker_lifecycle_completion(state, event.event_id);
}

fn dispatch_service_worker_fetch_event_in_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerFetchEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    let Some((request, request_signal)) =
        build_service_worker_request_object(scope, &event.request)
    else {
        let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerFetchCompleted(
            ServiceWorkerFetchCompletion {
                event_id: event.event_id,
                owner: event.owner.clone(),
                result: ServiceWorkerFetchResult::Failure(
                    "failed to construct service worker FetchEvent request".to_owned(),
                ),
            },
        ));
        return;
    };
    let request_signal_id = worker_abort_signal_id(scope, request_signal);
    if state
        .borrow()
        .service_worker_runtime
        .as_ref()
        .is_some_and(|runtime| runtime.has_router_race(event.event_id, &event.owner))
    {
        crate::network_host::set_request_static_router_race_id(scope, request, event.event_id);
    }
    let Some(handled_resolver) = v8::PromiseResolver::new(scope) else {
        let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerFetchCompleted(
            ServiceWorkerFetchCompletion {
                event_id: event.event_id,
                owner: event.owner.clone(),
                result: ServiceWorkerFetchResult::Failure(
                    "failed to construct service worker FetchEvent.handled promise".to_owned(),
                ),
            },
        ));
        return;
    };
    let handled = handled_resolver.get_promise(scope);
    let Some((preload_response, preload_response_resolver)) =
        new_service_worker_preload_response_promise(scope, event.navigation_preload_sent)
    else {
        let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerFetchCompleted(
            ServiceWorkerFetchCompletion {
                event_id: event.event_id,
                owner: event.owner.clone(),
                result: ServiceWorkerFetchResult::Failure(
                    "failed to construct service worker FetchEvent.preloadResponse promise"
                        .to_owned(),
                ),
            },
        ));
        return;
    };
    let event_object =
        new_service_worker_fetch_event(scope, &event, request, handled, preload_response);
    set_service_worker_fetch_event_id(scope, event_object, event.event_id);
    {
        let mut state = state.borrow_mut();
        let mut pending = PendingServiceWorkerFetchEvent::fallback(
            ServiceWorkerFetchCompletion {
                event_id: event.event_id,
                owner: event.owner.clone(),
                result: ServiceWorkerFetchResult::Fallback,
            },
            event.request.request_mode,
            event.request.destination,
        );
        pending.handled_resolver = Some(v8::Global::new(scope, handled_resolver));
        if event.request.body_stream.is_some() {
            pending.request_for_body = Some(v8::Global::new(scope, request));
        }
        if event.navigation_preload_sent {
            state.pending_service_worker_navigation_preloads.insert(
                event.event_id,
                PendingServiceWorkerNavigationPreload {
                    owner: event.owner.clone(),
                    _promise: v8::Global::new(scope, preload_response),
                    resolver: Some(v8::Global::new(scope, preload_response_resolver)),
                    body_source_id: None,
                },
            );
        }
        pending.request_signal_id = request_signal_id;
        state
            .pending_service_worker_fetch_events
            .insert(event.event_id, pending);
    }

    dispatch_worker_event(scope, global, event_object, "fetch", true);
    let default_prevented_without_response =
        event_bool_property(scope, event_object, "defaultPrevented");
    if default_prevented_without_response {
        mark_service_worker_fetch_default_prevented(state, event.event_id);
    }
    reject_consumed_streaming_fallback(scope, state, event.event_id);
    mark_service_worker_fetch_dispatch_finished(state, event.event_id);
    settle_service_worker_fetch_handled_after_dispatch(scope, state, event.event_id);
    maybe_send_service_worker_fetch_completion(state, event.event_id, scope);
}

fn dispatch_service_worker_message_event_in_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerMessageEvent,
) {
    let Ok((event_type, event_object)) = new_service_worker_message_event(scope, &event) else {
        return;
    };
    set_service_worker_message_event_id(scope, event_object, event.event_id);
    {
        let mut state = state.borrow_mut();
        state.pending_service_worker_message_events.insert(
            event.event_id,
            PendingServiceWorkerMessageEvent {
                completion: ServiceWorkerMessageCompletion {
                    event_id: event.event_id,
                    owner: event.owner.clone(),
                    result: Ok(()),
                },
                pending_wait_until_count: 0,
                dispatch_finished: false,
                window_interaction_allowed: event.window_interaction_allowed,
            },
        );
        if event.window_interaction_allowed {
            state.service_worker_window_interaction_allowed_count = state
                .service_worker_window_interaction_allowed_count
                .saturating_add(1);
        }
    }

    dispatch_worker_event(scope, global, event_object, event_type, true);
    mark_service_worker_message_dispatch_finished(state, event.event_id);
    maybe_send_service_worker_message_completion(state, event.event_id);
}

fn dispatch_service_worker_notification_event_in_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerNotificationEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    let Some(event_object) = new_service_worker_notification_event(scope, global, &event) else {
        let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerNotificationCompleted(
            ServiceWorkerNotificationCompletion {
                event_id: event.event_id,
                owner: event.owner.clone(),
                result: Err("failed to construct service worker notification event".to_owned()),
            },
        ));
        return;
    };
    set_service_worker_notification_event_id(scope, event_object, event.event_id);
    {
        let mut state = state.borrow_mut();
        let window_interaction_allowed = event.kind.grants_window_interaction();
        state.pending_service_worker_notification_events.insert(
            event.event_id,
            PendingServiceWorkerNotificationEvent {
                completion: ServiceWorkerNotificationCompletion {
                    event_id: event.event_id,
                    owner: event.owner.clone(),
                    result: Ok(()),
                },
                pending_wait_until_count: 0,
                dispatch_finished: false,
                window_interaction_allowed,
            },
        );
        if window_interaction_allowed {
            state.service_worker_window_interaction_allowed_count = state
                .service_worker_window_interaction_allowed_count
                .saturating_add(1);
        }
    }

    let event_type = event.kind.as_str();
    dispatch_worker_event(scope, global, event_object, event_type, true);
    mark_service_worker_notification_dispatch_finished(state, event.event_id);
    maybe_send_service_worker_notification_completion(state, event.event_id);
}

fn dispatch_service_worker_push_event_in_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerPushEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    let Some(event_object) = new_service_worker_push_event(scope, &event) else {
        let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerPushCompleted(
            ServiceWorkerPushCompletion {
                event_id: event.event_id,
                owner: event.owner.clone(),
                result: Err("failed to construct service worker push event".to_owned()),
            },
        ));
        return;
    };
    set_service_worker_push_event_id(scope, event_object, event.event_id);
    {
        let mut state = state.borrow_mut();
        state.pending_service_worker_push_events.insert(
            event.event_id,
            PendingServiceWorkerPushEvent {
                completion: ServiceWorkerPushCompletion {
                    event_id: event.event_id,
                    owner: event.owner.clone(),
                    result: Ok(()),
                },
                pending_wait_until_count: 0,
                dispatch_finished: false,
            },
        );
    }

    dispatch_worker_event(scope, global, event_object, "push", true);
    mark_service_worker_push_dispatch_finished(state, event.event_id);
    maybe_send_service_worker_push_completion(state, event.event_id);
}

fn dispatch_service_worker_sync_event_in_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerSyncEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    let Some(event_object) = new_service_worker_sync_event(scope, &event) else {
        let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerSyncCompleted(
            ServiceWorkerSyncCompletion {
                event_id: event.event_id,
                registration_id: event.registration_id,
                owner: event.owner.clone(),
                tag: event.tag,
                result: Err("failed to construct service worker sync event".to_owned()),
            },
        ));
        return;
    };
    set_service_worker_sync_event_id(scope, event_object, event.event_id);
    {
        let mut state = state.borrow_mut();
        state.pending_service_worker_sync_events.insert(
            event.event_id,
            PendingServiceWorkerSyncEvent {
                completion: ServiceWorkerSyncCompletion {
                    event_id: event.event_id,
                    registration_id: event.registration_id,
                    owner: event.owner.clone(),
                    tag: event.tag.clone(),
                    result: Ok(()),
                },
                pending_wait_until_count: 0,
                dispatch_finished: false,
            },
        );
    }

    dispatch_worker_event(scope, global, event_object, "sync", true);
    mark_service_worker_sync_dispatch_finished(state, event.event_id);
    maybe_send_service_worker_sync_completion(state, event.event_id);
}

fn dispatch_service_worker_periodic_sync_event_in_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event: ServiceWorkerPeriodicSyncEvent,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
) {
    let Some(event_object) = new_service_worker_periodic_sync_event(scope, &event) else {
        let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerPeriodicSyncCompleted(
            ServiceWorkerPeriodicSyncCompletion {
                event_id: event.event_id,
                registration_id: event.registration_id,
                owner: event.owner.clone(),
                tag: event.tag,
                result: Err("failed to construct service worker periodic sync event".to_owned()),
            },
        ));
        return;
    };
    set_service_worker_periodic_sync_event_id(scope, event_object, event.event_id);
    {
        let mut state = state.borrow_mut();
        state.pending_service_worker_periodic_sync_events.insert(
            event.event_id,
            PendingServiceWorkerPeriodicSyncEvent {
                completion: ServiceWorkerPeriodicSyncCompletion {
                    event_id: event.event_id,
                    registration_id: event.registration_id,
                    owner: event.owner.clone(),
                    tag: event.tag.clone(),
                    result: Ok(()),
                },
                pending_wait_until_count: 0,
                dispatch_finished: false,
            },
        );
    }

    dispatch_worker_event(scope, global, event_object, "periodicsync", true);
    mark_service_worker_periodic_sync_dispatch_finished(state, event.event_id);
    maybe_send_service_worker_periodic_sync_completion(state, event.event_id);
}

fn new_service_worker_lifecycle_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: ServiceWorkerLifecycleEventKind,
) -> v8::Local<'s, v8::Object> {
    if kind == ServiceWorkerLifecycleEventKind::Install {
        return super::super::global_scope::new_native_install_event(scope);
    }
    ServiceWorkerLifecycleEventDeclaration {
        r#type: v8::String::new(scope, kind.as_str()).unwrap(),
        default_prevented: false,
        prevent_default: (),
        wait_until: (),
    }
    .bind(scope)
    .expect("service worker lifecycle event declaration should bind")
}

fn new_service_worker_fetch_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: &ServiceWorkerFetchEvent,
    request: v8::Local<'s, v8::Object>,
    handled: v8::Local<'s, v8::Promise>,
    preload_response: v8::Local<'s, v8::Promise>,
) -> v8::Local<'s, v8::Object> {
    let client_id = event.client_ids.client_id.as_str();
    let resulting_client_id = event.client_ids.resulting_client_id.as_str();
    let fields = ServiceWorkerFetchEventDeclaration {
        r#type: v8::String::new(scope, "fetch").unwrap(),
        default_prevented: false,
        is_reload: event.request.is_reload,
        prevent_default: (),
        wait_until: (),
        respond_with: (),
    };
    super::super::global_scope::new_native_fetch_event(
        scope,
        fields,
        request,
        handled,
        preload_response,
        client_id,
        resulting_client_id,
    )
}

fn new_service_worker_preload_response_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    navigation_preload_sent: bool,
) -> Option<(
    v8::Local<'s, v8::Promise>,
    v8::Local<'s, v8::PromiseResolver>,
)> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let promise = resolver.get_promise(scope);
    if !navigation_preload_sent {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
    }
    Some((promise, resolver))
}

fn new_service_worker_message_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: &ServiceWorkerMessageEvent,
) -> moli_v8_util::js::PendingResult<(&'static str, v8::Local<'s, v8::Object>)> {
    let parts = if runtime_message_allowed_for_current_target(scope, &event.payload) {
        structured_deserialize_value_for_message_event(scope, &event.payload)?
    } else {
        None
    };
    let Some((data, ports)) = parts else {
        return Ok((
            "messageerror",
            new_service_worker_messageerror_event(scope, event),
        ));
    };
    Ok((
        "message",
        new_service_worker_message_event_with_parts(scope, event, "message", data, ports),
    ))
}

fn new_service_worker_messageerror_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: &ServiceWorkerMessageEvent,
) -> v8::Local<'s, v8::Object> {
    let data = v8::null(scope).into();
    let ports = v8::Array::new(scope, 0);
    new_service_worker_message_event_with_parts(scope, event, "messageerror", data, ports)
}

fn new_service_worker_message_event_with_parts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: &ServiceWorkerMessageEvent,
    event_type: &'static str,
    data: v8::Local<'s, v8::Value>,
    ports: v8::Local<'s, v8::Array>,
) -> v8::Local<'s, v8::Object> {
    let source = if let Some(source_client) = event.source_client_snapshot.as_ref() {
        super::super::global_scope::build_service_worker_client_object_from_snapshot(
            scope,
            source_client,
        )
        .map(v8::Local::into)
        .unwrap_or_else(|| v8::null(scope).into())
    } else if let Some(source_worker) = event.source_worker.as_ref() {
        super::super::global_scope::build_service_worker_global_service_worker(scope, source_worker)
            .map(v8::Local::into)
            .unwrap_or_else(|_| v8::null(scope).into())
    } else {
        event
            .source_client_id
            .map(|client_id| {
                let url = event
                    .source_client_url
                    .as_ref()
                    .map(|url| url.as_str())
                    .unwrap_or_default();
                super::super::global_scope::build_service_worker_client_object(
                    scope,
                    client_id,
                    &crate::runtime::service_worker_exposed_client_id(client_id),
                    url,
                    "window",
                    "top-level",
                    "visible",
                    false,
                    &[],
                )
                .map(v8::Local::into)
            })
            .unwrap_or_else(|| Some(v8::null(scope).into()))
            .unwrap_or_else(|| v8::null(scope).into())
    };
    if let Some(event_object) = new_service_worker_extendable_message_event_with_parts(
        scope,
        event_type,
        data,
        source,
        ports,
        &event.source_origin,
    ) {
        install_service_worker_message_dispatch_methods(scope, event_object);
        return event_object;
    }
    ServiceWorkerMessageEventDeclaration {
        r#type: v8::String::new(scope, event_type).unwrap_or_else(|| v8::String::empty(scope)),
        data,
        source,
        origin: v8_string(scope, &event.source_origin).unwrap_or_else(|| v8::String::empty(scope)),
        ports,
        default_prevented: false,
        prevent_default: (),
        wait_until: (),
    }
    .bind(scope)
    .expect("service worker message event declaration should bind")
}

fn new_service_worker_extendable_message_event_with_parts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &'static str,
    data: v8::Local<'s, v8::Value>,
    source: v8::Local<'s, v8::Value>,
    ports: v8::Local<'s, v8::Array>,
    origin: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let constructor = global
        .get(scope, v8str(scope, "ExtendableMessageEvent").into())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())?;
    let event_type = v8::String::new(scope, event_type)?;
    let origin = v8_string(scope, origin)?;
    let last_event_id = v8::String::empty(scope);
    let init = ServiceWorkerExtendableMessageEventInitDeclaration::new(
        data,
        origin,
        last_event_id,
        source,
        ports,
    )
    .bind(scope)
    .ok()?;
    moli_v8_util::js::pending::construct(scope, constructor, &[event_type.into(), init.into()]).ok()
}

fn install_service_worker_message_dispatch_methods<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) {
    let _ = ServiceWorkerMessageDispatchMethodsDeclaration::default().initialize(scope, event);
}

fn new_service_worker_notification_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _global: v8::Local<'s, v8::Object>,
    event: &ServiceWorkerNotificationEvent,
) -> Option<v8::Local<'s, v8::Object>> {
    let snapshot = crate::runtime::ServiceWorkerNotificationSnapshot {
        id: event.notification_id,
        registration_id: event.registration_id,
        title: event.title.clone(),
        tag: event.tag.clone(),
        metadata: event.metadata.clone(),
        actions: event.actions.clone(),
        data: event.data.clone(),
    };
    let notification =
        crate::context_bootstrap::build_notification_object_from_snapshot(scope, &snapshot)?;
    ServiceWorkerNotificationEventDeclaration {
        r#type: v8str(scope, event.kind.as_str()),
        notification,
        action: v8_string(scope, &event.action).unwrap_or_else(|| v8::String::empty(scope)),
        default_prevented: false,
        prevent_default: (),
        wait_until: (),
    }
    .bind(scope)
    .ok()
}

fn new_service_worker_push_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: &ServiceWorkerPushEvent,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = event
        .data
        .as_deref()
        .map(|bytes| {
            moli_webapi::push_values::new_push_message_data(scope, bytes).map(v8::Local::into)
        })
        .unwrap_or_else(|| Some(v8::null(scope).into()))?;
    ServiceWorkerPushEventDeclaration {
        r#type: v8str(scope, "push"),
        data,
        default_prevented: false,
        prevent_default: (),
        wait_until: (),
    }
    .bind(scope)
    .ok()
}

fn new_service_worker_sync_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: &ServiceWorkerSyncEvent,
) -> Option<v8::Local<'s, v8::Object>> {
    ServiceWorkerSyncEventDeclaration {
        r#type: v8str(scope, "sync"),
        tag: v8_string(scope, &event.tag).unwrap_or_else(|| v8::String::empty(scope)),
        last_chance: event.last_chance,
        default_prevented: false,
        prevent_default: (),
        wait_until: (),
    }
    .bind(scope)
    .ok()
}

fn new_service_worker_periodic_sync_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: &ServiceWorkerPeriodicSyncEvent,
) -> Option<v8::Local<'s, v8::Object>> {
    ServiceWorkerPeriodicSyncEventDeclaration {
        r#type: v8str(scope, "periodicsync"),
        tag: v8_string(scope, &event.tag).unwrap_or_else(|| v8::String::empty(scope)),
        default_prevented: false,
        prevent_default: (),
        wait_until: (),
    }
    .bind(scope)
    .ok()
}

fn set_service_worker_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_id: ServiceWorkerEventId,
) {
    crate::context_bootstrap::set_event_private_value(
        scope,
        event,
        SERVICE_WORKER_LIFECYCLE_EVENT_ID_SLOT,
        v8::BigInt::new_from_u64(scope, event_id.as_u64()).into(),
    );
}

fn service_worker_lifecycle_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<ServiceWorkerEventId> {
    let value = crate::context_bootstrap::event_private_value(
        scope,
        event,
        SERVICE_WORKER_LIFECYCLE_EVENT_ID_SLOT,
    )?;
    let id = service_worker_event_id_value(scope, value)?;
    Some(ServiceWorkerEventId::from_u64_for_worker(id))
}

fn set_service_worker_fetch_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_id: ServiceWorkerEventId,
) {
    crate::context_bootstrap::set_event_private_value(
        scope,
        event,
        SERVICE_WORKER_FETCH_EVENT_ID_SLOT,
        v8::BigInt::new_from_u64(scope, event_id.as_u64()).into(),
    );
}

fn service_worker_fetch_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<ServiceWorkerEventId> {
    let value = crate::context_bootstrap::event_private_value(
        scope,
        event,
        SERVICE_WORKER_FETCH_EVENT_ID_SLOT,
    )?;
    let id = service_worker_event_id_value(scope, value)?;
    Some(ServiceWorkerEventId::from_u64_for_worker(id))
}

fn set_service_worker_message_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_id: ServiceWorkerEventId,
) {
    crate::context_bootstrap::set_event_private_value(
        scope,
        event,
        SERVICE_WORKER_MESSAGE_EVENT_ID_SLOT,
        v8::BigInt::new_from_u64(scope, event_id.as_u64()).into(),
    );
}

fn service_worker_message_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<ServiceWorkerEventId> {
    let value = crate::context_bootstrap::event_private_value(
        scope,
        event,
        SERVICE_WORKER_MESSAGE_EVENT_ID_SLOT,
    )?;
    let id = service_worker_event_id_value(scope, value)?;
    Some(ServiceWorkerEventId::from_u64_for_worker(id))
}

fn set_service_worker_notification_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_id: ServiceWorkerEventId,
) {
    crate::context_bootstrap::set_event_private_value(
        scope,
        event,
        SERVICE_WORKER_NOTIFICATION_EVENT_ID_SLOT,
        v8::BigInt::new_from_u64(scope, event_id.as_u64()).into(),
    );
}

fn service_worker_notification_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<ServiceWorkerEventId> {
    let value = crate::context_bootstrap::event_private_value(
        scope,
        event,
        SERVICE_WORKER_NOTIFICATION_EVENT_ID_SLOT,
    )?;
    let id = service_worker_event_id_value(scope, value)?;
    Some(ServiceWorkerEventId::from_u64_for_worker(id))
}

fn set_service_worker_push_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_id: ServiceWorkerEventId,
) {
    crate::context_bootstrap::set_event_private_value(
        scope,
        event,
        SERVICE_WORKER_PUSH_EVENT_ID_SLOT,
        v8::BigInt::new_from_u64(scope, event_id.as_u64()).into(),
    );
}

fn service_worker_push_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<ServiceWorkerEventId> {
    let value = crate::context_bootstrap::event_private_value(
        scope,
        event,
        SERVICE_WORKER_PUSH_EVENT_ID_SLOT,
    )?;
    let id = service_worker_event_id_value(scope, value)?;
    Some(ServiceWorkerEventId::from_u64_for_worker(id))
}

fn set_service_worker_sync_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_id: ServiceWorkerEventId,
) {
    crate::context_bootstrap::set_event_private_value(
        scope,
        event,
        SERVICE_WORKER_SYNC_EVENT_ID_SLOT,
        v8::BigInt::new_from_u64(scope, event_id.as_u64()).into(),
    );
}

fn service_worker_sync_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<ServiceWorkerEventId> {
    let value = crate::context_bootstrap::event_private_value(
        scope,
        event,
        SERVICE_WORKER_SYNC_EVENT_ID_SLOT,
    )?;
    let id = service_worker_event_id_value(scope, value)?;
    Some(ServiceWorkerEventId::from_u64_for_worker(id))
}

fn set_service_worker_periodic_sync_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    event_id: ServiceWorkerEventId,
) {
    crate::context_bootstrap::set_event_private_value(
        scope,
        event,
        SERVICE_WORKER_PERIODIC_SYNC_EVENT_ID_SLOT,
        v8::BigInt::new_from_u64(scope, event_id.as_u64()).into(),
    );
}

fn service_worker_periodic_sync_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
) -> Option<ServiceWorkerEventId> {
    let value = crate::context_bootstrap::event_private_value(
        scope,
        event,
        SERVICE_WORKER_PERIODIC_SYNC_EVENT_ID_SLOT,
    )?;
    let id = service_worker_event_id_value(scope, value)?;
    Some(ServiceWorkerEventId::from_u64_for_worker(id))
}

fn service_worker_event_id_value(
    _scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<u64> {
    let big = v8::Local::<v8::BigInt>::try_from(value).ok()?;
    let (id, lossless) = big.u64_value();
    lossless.then_some(id)
}

#[derive(crate::webidl::WebIdlArgs)]
#[webidl(prefix = "ExtendableEvent.waitUntil")]
struct ServiceWorkerWaitUntilArgs<'s> {
    #[webidl(required, converter = "raw")]
    promise: v8::Local<'s, v8::Value>,
}

pub(in crate::worker) fn service_worker_wait_until_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let event = args.this();
    if !web_api_interfaces::ExtendableEvent::is_instance(scope, event) {
        throw_type_error(
            scope,
            "ExtendableEvent.waitUntil called on an incompatible receiver.",
        );
        return;
    }
    // Match the binding's Promise conversion: adopt thenables, but observe a
    // native Promise directly so the lifetime closes on its settlement turn.
    let Some(parsed) = crate::webidl::parse_args::<ServiceWorkerWaitUntilArgs>(scope, &args) else {
        return;
    };
    let Some(promise) = promise_resolve_value(scope, parsed.promise) else {
        return;
    };
    let _ = add_service_worker_lifetime_promise(scope, event, promise);
}

pub(in crate::worker) fn add_service_worker_lifetime_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    promise: v8::Local<'s, v8::Promise>,
) -> bool {
    // Script redispatch clears trust even while the original native event
    // still has pending lifetime promises. Its private dispatch ID is not enough.
    if !crate::context_bootstrap::event_trusted(scope, event) {
        throw_service_worker_wait_until_invalid_state(scope);
        return false;
    }
    let lifecycle_event_id = service_worker_lifecycle_event_id(scope, event);
    let fetch_event_id = service_worker_fetch_event_id(scope, event);
    let message_event_id = service_worker_message_event_id(scope, event);
    let notification_event_id = service_worker_notification_event_id(scope, event);
    let push_event_id = service_worker_push_event_id(scope, event);
    let sync_event_id = service_worker_sync_event_id(scope, event);
    let periodic_sync_event_id = service_worker_periodic_sync_event_id(scope, event);
    let Some((event_id, event_kind)) = lifecycle_event_id
        .map(|event_id| (event_id, ServiceWorkerWaitUntilEventKind::Lifecycle))
        .or_else(|| {
            fetch_event_id.map(|event_id| (event_id, ServiceWorkerWaitUntilEventKind::Fetch))
        })
        .or_else(|| {
            message_event_id.map(|event_id| (event_id, ServiceWorkerWaitUntilEventKind::Message))
        })
        .or_else(|| {
            notification_event_id
                .map(|event_id| (event_id, ServiceWorkerWaitUntilEventKind::Notification))
        })
        .or_else(|| push_event_id.map(|event_id| (event_id, ServiceWorkerWaitUntilEventKind::Push)))
        .or_else(|| sync_event_id.map(|event_id| (event_id, ServiceWorkerWaitUntilEventKind::Sync)))
        .or_else(|| {
            periodic_sync_event_id
                .map(|event_id| (event_id, ServiceWorkerWaitUntilEventKind::PeriodicSync))
        })
    else {
        throw_service_worker_wait_until_invalid_state(scope);
        return false;
    };
    let is_event_active = get_worker_state(scope).is_some_and(|state| {
        let state = state.borrow();
        match event_kind {
            ServiceWorkerWaitUntilEventKind::Lifecycle => state
                .pending_service_worker_lifecycle_events
                .get(&event_id)
                .is_some_and(|pending| {
                    !pending.dispatch_finished || pending.pending_wait_until_count > 0
                }),
            ServiceWorkerWaitUntilEventKind::Fetch => state
                .pending_service_worker_fetch_events
                .get(&event_id)
                .is_some_and(|pending| {
                    !pending.dispatch_finished || pending.pending_wait_until_count > 0
                }),
            ServiceWorkerWaitUntilEventKind::Message => state
                .pending_service_worker_message_events
                .get(&event_id)
                .is_some_and(|pending| {
                    !pending.dispatch_finished || pending.pending_wait_until_count > 0
                }),
            ServiceWorkerWaitUntilEventKind::Notification => state
                .pending_service_worker_notification_events
                .get(&event_id)
                .is_some_and(|pending| {
                    !pending.dispatch_finished || pending.pending_wait_until_count > 0
                }),
            ServiceWorkerWaitUntilEventKind::Push => state
                .pending_service_worker_push_events
                .get(&event_id)
                .is_some_and(|pending| {
                    !pending.dispatch_finished || pending.pending_wait_until_count > 0
                }),
            ServiceWorkerWaitUntilEventKind::Sync => state
                .pending_service_worker_sync_events
                .get(&event_id)
                .is_some_and(|pending| {
                    !pending.dispatch_finished || pending.pending_wait_until_count > 0
                }),
            ServiceWorkerWaitUntilEventKind::PeriodicSync => state
                .pending_service_worker_periodic_sync_events
                .get(&event_id)
                .is_some_and(|pending| {
                    !pending.dispatch_finished || pending.pending_wait_until_count > 0
                }),
        }
    });
    if !is_event_active {
        throw_service_worker_wait_until_invalid_state(scope);
        return false;
    }
    let Some(on_fulfilled) = build_service_worker_wait_until_callback(
        scope,
        event_id,
        event_kind,
        true,
        service_worker_wait_until_fulfilled_callback,
    ) else {
        return false;
    };
    let Some(on_rejected) = build_service_worker_wait_until_callback(
        scope,
        event_id,
        event_kind,
        false,
        service_worker_wait_until_rejected_callback,
    ) else {
        return false;
    };
    let did_register = if let Some(state) = get_worker_state(scope) {
        let mut state = state.borrow_mut();
        match event_kind {
            ServiceWorkerWaitUntilEventKind::Lifecycle => {
                if let Some(pending) = state
                    .pending_service_worker_lifecycle_events
                    .get_mut(&event_id)
                {
                    pending.pending_wait_until_count += 1;
                    true
                } else {
                    false
                }
            }
            ServiceWorkerWaitUntilEventKind::Fetch => {
                if let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id)
                {
                    pending.pending_wait_until_count += 1;
                    true
                } else {
                    false
                }
            }
            ServiceWorkerWaitUntilEventKind::Message => {
                if let Some(pending) = state
                    .pending_service_worker_message_events
                    .get_mut(&event_id)
                {
                    pending.pending_wait_until_count += 1;
                    true
                } else {
                    false
                }
            }
            ServiceWorkerWaitUntilEventKind::Notification => {
                if let Some(pending) = state
                    .pending_service_worker_notification_events
                    .get_mut(&event_id)
                {
                    pending.pending_wait_until_count += 1;
                    true
                } else {
                    false
                }
            }
            ServiceWorkerWaitUntilEventKind::Push => {
                if let Some(pending) = state.pending_service_worker_push_events.get_mut(&event_id) {
                    pending.pending_wait_until_count += 1;
                    true
                } else {
                    false
                }
            }
            ServiceWorkerWaitUntilEventKind::Sync => {
                if let Some(pending) = state.pending_service_worker_sync_events.get_mut(&event_id) {
                    pending.pending_wait_until_count += 1;
                    true
                } else {
                    false
                }
            }
            ServiceWorkerWaitUntilEventKind::PeriodicSync => {
                if let Some(pending) = state
                    .pending_service_worker_periodic_sync_events
                    .get_mut(&event_id)
                {
                    pending.pending_wait_until_count += 1;
                    true
                } else {
                    false
                }
            }
        }
    } else {
        false
    };
    if !did_register {
        throw_service_worker_wait_until_invalid_state(scope);
        return false;
    }
    if !promise_then2_after_wait_until_microtask(scope, promise, on_fulfilled, on_rejected) {
        service_worker_wait_until_settled_for_event(scope, event_id, event_kind, false);
        return false;
    }
    true
}

fn throw_service_worker_wait_until_invalid_state(scope: &mut v8::PinScope<'_, '_>) {
    let exception = crate::context_bootstrap::new_dom_exception_value(
        scope,
        "The event handler is already finished and no extend lifetime promises are outstanding.",
        "InvalidStateError",
    );
    scope.throw_exception(exception);
}

fn promise_resolve_then2<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    on_fulfilled: v8::Local<'s, v8::Function>,
    on_rejected: v8::Local<'s, v8::Function>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let promise = promise_resolve_value(scope, value)?;
    moli_v8_util::js::pending::then2(scope, promise, on_fulfilled, on_rejected).ok()
}

fn promise_then2_after_wait_until_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    promise: v8::Local<'s, v8::Promise>,
    on_fulfilled: v8::Local<'s, v8::Function>,
    on_rejected: v8::Local<'s, v8::Function>,
) -> bool {
    let Some(extra_fulfilled) =
        v8::Function::builder(service_worker_wait_until_extra_fulfilled_callback).build(scope)
    else {
        return false;
    };
    let Some(extra_rejected) =
        v8::Function::builder(service_worker_wait_until_extra_rejected_callback).build(scope)
    else {
        return false;
    };
    let Ok(wait_until_promise) =
        moli_v8_util::js::pending::then2(scope, promise, extra_fulfilled, extra_rejected)
    else {
        return false;
    };
    moli_v8_util::js::pending::then2(scope, wait_until_promise, on_fulfilled, on_rejected).is_ok()
}

fn promise_resolve_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let promise = if let Ok(promise) = v8::Local::<v8::Promise>::try_from(value) {
        promise
    } else {
        let resolver = v8::PromiseResolver::new(scope)?;
        let promise = resolver.get_promise(scope);
        if moli_v8_util::js::pending::resolve(scope, resolver, value) != Ok(true) {
            return None;
        }
        promise
    };
    Some(promise)
}

fn service_worker_wait_until_extra_fulfilled_callback<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
}

fn service_worker_wait_until_extra_rejected_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    scope.throw_exception(args.get(0));
}

fn build_service_worker_wait_until_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_id: ServiceWorkerEventId,
    event_kind: ServiceWorkerWaitUntilEventKind,
    fulfilled: bool,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Option<v8::Local<'s, v8::Function>> {
    let data = ServiceWorkerWaitUntilCallbackDataDeclaration {
        event_id: v8::BigInt::new_from_u64(scope, event_id.as_u64()),
        event_kind: v8::String::new(scope, service_worker_wait_until_event_kind_name(event_kind))?,
        fulfilled,
    }
    .bind(scope)
    .ok()?;
    v8::Function::builder(callback)
        .data(data.into())
        .build(scope)
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ServiceWorkerWaitUntilCallbackDataDeclaration<'scope> {
    #[webapi(data_property, enumerable)]
    event_id: v8::Local<'scope, v8::BigInt>,
    #[webapi(data_property, enumerable)]
    event_kind: v8::Local<'scope, v8::String>,
    #[webapi(data_property, enumerable)]
    fulfilled: bool,
}

fn service_worker_wait_until_event_kind_name(
    event_kind: ServiceWorkerWaitUntilEventKind,
) -> &'static str {
    match event_kind {
        ServiceWorkerWaitUntilEventKind::Lifecycle => "lifecycle",
        ServiceWorkerWaitUntilEventKind::Fetch => "fetch",
        ServiceWorkerWaitUntilEventKind::Message => "message",
        ServiceWorkerWaitUntilEventKind::Notification => "notification",
        ServiceWorkerWaitUntilEventKind::Push => "push",
        ServiceWorkerWaitUntilEventKind::Sync => "sync",
        ServiceWorkerWaitUntilEventKind::PeriodicSync => "periodicsync",
    }
}

fn service_worker_wait_until_event_kind_from_value(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<ServiceWorkerWaitUntilEventKind> {
    match value.to_string(scope)?.to_rust_string_lossy(scope).as_str() {
        "lifecycle" => Some(ServiceWorkerWaitUntilEventKind::Lifecycle),
        "fetch" => Some(ServiceWorkerWaitUntilEventKind::Fetch),
        "message" => Some(ServiceWorkerWaitUntilEventKind::Message),
        "notification" => Some(ServiceWorkerWaitUntilEventKind::Notification),
        "push" => Some(ServiceWorkerWaitUntilEventKind::Push),
        "sync" => Some(ServiceWorkerWaitUntilEventKind::Sync),
        "periodicsync" => Some(ServiceWorkerWaitUntilEventKind::PeriodicSync),
        _ => None,
    }
}

fn service_worker_wait_until_fulfilled_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    service_worker_wait_until_settled(scope, &args, true);
}

fn service_worker_wait_until_rejected_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    service_worker_wait_until_settled(scope, &args, false);
}

fn service_worker_wait_until_settled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    fulfilled: bool,
) {
    let Some(data) = v8::Local::<v8::Object>::try_from(args.data()).ok() else {
        return;
    };
    let Some(event_id) = data
        .get(scope, v8str(scope, "eventId").into())
        .and_then(|value| service_worker_event_id_value(scope, value))
        .map(ServiceWorkerEventId::from_u64_for_worker)
    else {
        return;
    };
    let Some(event_kind) = data
        .get(scope, v8str(scope, "eventKind").into())
        .and_then(|value| service_worker_wait_until_event_kind_from_value(scope, value))
    else {
        return;
    };
    service_worker_wait_until_settled_for_event(scope, event_id, event_kind, fulfilled);
}

fn service_worker_wait_until_settled_for_event(
    scope: &mut v8::PinScope<'_, '_>,
    event_id: ServiceWorkerEventId,
    event_kind: ServiceWorkerWaitUntilEventKind,
    fulfilled: bool,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    {
        let mut state = state.borrow_mut();
        match event_kind {
            ServiceWorkerWaitUntilEventKind::Lifecycle => {
                let Some(pending) = state
                    .pending_service_worker_lifecycle_events
                    .get_mut(&event_id)
                else {
                    return;
                };
                pending.pending_wait_until_count =
                    pending.pending_wait_until_count.saturating_sub(1);
                if !fulfilled {
                    pending.completion.result =
                        Err("service worker waitUntil promise rejected".to_owned());
                }
            }
            ServiceWorkerWaitUntilEventKind::Fetch => {
                let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id)
                else {
                    return;
                };
                pending.pending_wait_until_count =
                    pending.pending_wait_until_count.saturating_sub(1);
            }
            ServiceWorkerWaitUntilEventKind::Message => {
                let Some(pending) = state
                    .pending_service_worker_message_events
                    .get_mut(&event_id)
                else {
                    return;
                };
                pending.pending_wait_until_count =
                    pending.pending_wait_until_count.saturating_sub(1);
                if !fulfilled {
                    pending.completion.result =
                        Err("service worker waitUntil promise rejected".to_owned());
                }
            }
            ServiceWorkerWaitUntilEventKind::Notification => {
                let Some(pending) = state
                    .pending_service_worker_notification_events
                    .get_mut(&event_id)
                else {
                    return;
                };
                pending.pending_wait_until_count =
                    pending.pending_wait_until_count.saturating_sub(1);
                if !fulfilled {
                    pending.completion.result =
                        Err("service worker waitUntil promise rejected".to_owned());
                }
            }
            ServiceWorkerWaitUntilEventKind::Push => {
                let Some(pending) = state.pending_service_worker_push_events.get_mut(&event_id)
                else {
                    return;
                };
                pending.pending_wait_until_count =
                    pending.pending_wait_until_count.saturating_sub(1);
                if !fulfilled {
                    pending.completion.result =
                        Err("service worker waitUntil promise rejected".to_owned());
                }
            }
            ServiceWorkerWaitUntilEventKind::Sync => {
                let Some(pending) = state.pending_service_worker_sync_events.get_mut(&event_id)
                else {
                    return;
                };
                pending.pending_wait_until_count =
                    pending.pending_wait_until_count.saturating_sub(1);
                if !fulfilled {
                    pending.completion.result =
                        Err("service worker waitUntil promise rejected".to_owned());
                }
            }
            ServiceWorkerWaitUntilEventKind::PeriodicSync => {
                let Some(pending) = state
                    .pending_service_worker_periodic_sync_events
                    .get_mut(&event_id)
                else {
                    return;
                };
                pending.pending_wait_until_count =
                    pending.pending_wait_until_count.saturating_sub(1);
                if !fulfilled {
                    pending.completion.result =
                        Err("service worker waitUntil promise rejected".to_owned());
                }
            }
        }
    }
    match event_kind {
        ServiceWorkerWaitUntilEventKind::Lifecycle => {
            maybe_send_service_worker_lifecycle_completion(&state, event_id);
        }
        ServiceWorkerWaitUntilEventKind::Fetch => {
            maybe_send_service_worker_fetch_completion(&state, event_id, scope);
        }
        ServiceWorkerWaitUntilEventKind::Message => {
            maybe_send_service_worker_message_completion(&state, event_id);
        }
        ServiceWorkerWaitUntilEventKind::Notification => {
            maybe_send_service_worker_notification_completion(&state, event_id);
        }
        ServiceWorkerWaitUntilEventKind::Push => {
            maybe_send_service_worker_push_completion(&state, event_id);
        }
        ServiceWorkerWaitUntilEventKind::Sync => {
            maybe_send_service_worker_sync_completion(&state, event_id);
        }
        ServiceWorkerWaitUntilEventKind::PeriodicSync => {
            maybe_send_service_worker_periodic_sync_completion(&state, event_id);
        }
    }
}

pub(in crate::worker) fn service_worker_respond_with_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let event = args.this();
    let Some(event_id) = service_worker_fetch_event_id(scope, event) else {
        throw_service_worker_wait_until_invalid_state(scope);
        return;
    };
    let is_event_active = get_worker_state(scope).is_some_and(|state| {
        let state = state.borrow();
        state
            .pending_service_worker_fetch_events
            .get(&event_id)
            .is_some_and(|pending| !pending.dispatch_finished && !pending.respond_with_called)
    });
    if !is_event_active {
        throw_service_worker_wait_until_invalid_state(scope);
        return;
    }
    let Some(on_fulfilled) = build_service_worker_respond_with_callback(
        scope,
        event_id,
        true,
        service_worker_respond_with_fulfilled_callback,
    ) else {
        return;
    };
    let Some(on_rejected) = build_service_worker_respond_with_callback(
        scope,
        event_id,
        false,
        service_worker_respond_with_rejected_callback,
    ) else {
        return;
    };
    let Some(on_lifetime_fulfilled) = build_service_worker_respond_with_lifetime_callback(
        scope,
        event_id,
        service_worker_respond_with_lifetime_fulfilled_callback,
    ) else {
        return;
    };
    let Some(on_lifetime_rejected) = build_service_worker_respond_with_lifetime_callback(
        scope,
        event_id,
        service_worker_respond_with_lifetime_rejected_callback,
    ) else {
        return;
    };
    let did_register = if let Some(state) = get_worker_state(scope) {
        let mut state = state.borrow_mut();
        if let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) {
            pending.respond_with_called = true;
            pending.pending_respond_with = true;
            pending.pending_wait_until_count += 1;
            true
        } else {
            false
        }
    } else {
        false
    };
    if !did_register {
        throw_service_worker_wait_until_invalid_state(scope);
        return;
    }
    EventState::new(scope, event).stop_immediate_propagation(scope);
    let Some(settlement_promise) =
        promise_resolve_then2(scope, args.get(0), on_fulfilled, on_rejected)
    else {
        service_worker_respond_with_settled_for_event(
            scope,
            event_id,
            ServiceWorkerFetchResult::Failure(
                "FetchEvent.respondWith failed to attach promise reactions".to_owned(),
            ),
        );
        service_worker_respond_with_lifetime_settled_for_event(scope, event_id);
        return;
    };
    if moli_v8_util::js::pending::then2(
        scope,
        settlement_promise,
        on_lifetime_fulfilled,
        on_lifetime_rejected,
    )
    .is_err()
    {
        service_worker_respond_with_lifetime_settled_for_event(scope, event_id);
    }
}

fn build_service_worker_respond_with_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_id: ServiceWorkerEventId,
    fulfilled: bool,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Option<v8::Local<'s, v8::Function>> {
    let data = ServiceWorkerRespondWithCallbackDataDeclaration {
        event_id: v8::BigInt::new_from_u64(scope, event_id.as_u64()),
        fulfilled,
    }
    .bind(scope)
    .ok()?;
    v8::Function::builder(callback)
        .data(data.into())
        .build(scope)
}

fn service_worker_respond_with_fulfilled_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    service_worker_respond_with_settled(scope, &args, true);
}

fn service_worker_respond_with_rejected_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    service_worker_respond_with_settled(scope, &args, false);
}

fn service_worker_respond_with_settled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    fulfilled: bool,
) {
    let Some(data) = v8::Local::<v8::Object>::try_from(args.data()).ok() else {
        return;
    };
    let Some(event_id) = data
        .get(scope, v8str(scope, "eventId").into())
        .and_then(|value| service_worker_event_id_value(scope, value))
        .map(ServiceWorkerEventId::from_u64_for_worker)
    else {
        return;
    };
    let result = if fulfilled {
        match materialize_response_object_head_for_service_worker_respond_with(
            scope,
            args.get(0),
            "FetchEvent.respondWith",
        ) {
            Ok((head, response)) => {
                if let Some(error) =
                    service_worker_respond_with_response_head_rejection(scope, event_id, &head)
                {
                    service_worker_respond_with_settled_for_event(
                        scope,
                        event_id,
                        ServiceWorkerFetchResult::Failure(error),
                    );
                    return;
                }
                if let Some(native) = take_service_worker_native_body(scope, response) {
                    if start_native_service_worker_response(scope, event_id, &head, native) {
                        return;
                    }
                    return service_worker_respond_with_settled_for_event(
                        scope,
                        event_id,
                        ServiceWorkerFetchResult::Failure(
                            "FetchEvent.respondWith could not forward the native body".to_owned(),
                        ),
                    );
                }

                let body_source_id = new_network_body_source_id();
                let sink = BodyChunkSink {
                    write: Rc::new(move |scope, _, bytes| {
                        write_service_worker_response_chunk(scope, event_id, body_source_id, bytes)
                    }),
                    admission: None,
                };
                let (body, reader) = materialize_response_object_body_with_chunk_sink(
                    scope,
                    response,
                    "FetchEvent.respondWith",
                    sink,
                );
                match body {
                    MaterializedResponseBody::Ready(body) => ServiceWorkerFetchResult::Response(
                        service_worker_fetch_response_from_materialized(head, body),
                    ),
                    MaterializedResponseBody::Pending(promise) => {
                        if service_worker_respond_with_pending_body(
                            scope,
                            event_id,
                            head.clone(),
                            promise,
                        ) {
                            if let Some(reader) = reader
                                && let Some(state) = get_worker_state(scope)
                            {
                                let disk_pool = state.borrow().loader.request_client().disk_pool();
                                let (body, pipe) = service_worker_response_pipe(disk_pool);
                                start_service_worker_response_body(
                                    scope,
                                    event_id,
                                    &head,
                                    body,
                                    ServiceWorkerResponseStream {
                                        body_source_id,
                                        reader: Some(reader),
                                        pipe: Some(pipe),
                                    },
                                    None,
                                );
                            }
                            return;
                        }
                        ServiceWorkerFetchResult::Failure(
                            "FetchEvent.respondWith failed to attach response body reactions"
                                .to_owned(),
                        )
                    }
                    MaterializedResponseBody::Failure(error) => {
                        ServiceWorkerFetchResult::Failure(error)
                    }
                }
            }
            Err(error) => ServiceWorkerFetchResult::Failure(error),
        }
    } else {
        ServiceWorkerFetchResult::Failure(format!(
            "FetchEvent.respondWith promise rejected: {}",
            js_value_error_string(scope, args.get(0))
        ))
    };
    service_worker_respond_with_settled_for_event(scope, event_id, result);
}

fn service_worker_respond_with_response_head_rejection(
    scope: &mut v8::PinScope<'_, '_>,
    event_id: ServiceWorkerEventId,
    head: &MaterializedResponseHead,
) -> Option<String> {
    if head.metadata.response_type != crate::types::FetchResponseType::Opaque {
        return None;
    }
    let state = get_worker_state(scope)?;
    let state = state.borrow();
    let pending = state.pending_service_worker_fetch_events.get(&event_id)?;
    crate::service_worker_runtime::service_worker_opaque_response_rejection(
        pending.request_mode,
        pending.request_destination,
    )
}

fn build_service_worker_respond_with_lifetime_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_id: ServiceWorkerEventId,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Option<v8::Local<'s, v8::Function>> {
    let data = ServiceWorkerRespondWithLifetimeCallbackDataDeclaration {
        event_id: v8::BigInt::new_from_u64(scope, event_id.as_u64()),
    }
    .bind(scope)
    .ok()?;
    v8::Function::builder(callback)
        .data(data.into())
        .build(scope)
}

fn service_worker_respond_with_lifetime_fulfilled_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    service_worker_respond_with_lifetime_settled(scope, &args);
}

fn service_worker_respond_with_lifetime_rejected_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    service_worker_respond_with_lifetime_settled(scope, &args);
}

fn service_worker_respond_with_lifetime_settled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    let Some(data) = v8::Local::<v8::Object>::try_from(args.data()).ok() else {
        return;
    };
    let Some(event_id) = data
        .get(scope, v8str(scope, "eventId").into())
        .and_then(|value| service_worker_event_id_value(scope, value))
        .map(ServiceWorkerEventId::from_u64_for_worker)
    else {
        return;
    };
    service_worker_respond_with_lifetime_settled_for_event(scope, event_id);
}

fn service_worker_respond_with_lifetime_settled_for_event(
    scope: &mut v8::PinScope<'_, '_>,
    event_id: ServiceWorkerEventId,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) else {
            return;
        };
        pending.pending_wait_until_count = pending.pending_wait_until_count.saturating_sub(1);
    }
    maybe_send_service_worker_fetch_completion(&state, event_id, scope);
}

const SERVICE_WORKER_RESPONSE_CHUNK_SIZE: usize = 64 * 1024;

fn service_worker_response_pipe(
    disk_pool: Option<moli_disk_pool::DiskPool>,
) -> (ResourceInterceptionBody, ServiceWorkerResponsePipe) {
    let (chunks, body_chunks) = tokio::sync::mpsc::channel(1);
    let (completion, finished) = tokio::sync::oneshot::channel();
    let cancel = moli_fetch::FetchCancelHandle::new();
    (
        ResourceInterceptionBody::from_pipe(body_chunks, finished, cancel.clone(), disk_pool),
        ServiceWorkerResponsePipe {
            chunks,
            completion,
            cancel,
            pending_write: None,
            written: 0,
        },
    )
}

fn service_worker_fetch_response_from_materialized(
    head: MaterializedResponseHead,
    body: Vec<u8>,
) -> moli_fetch_types::FetchResponse {
    head.with_body(body)
}

fn start_native_service_worker_response(
    scope: &mut v8::PinScope<'_, '_>,
    event_id: ServiceWorkerEventId,
    head: &MaterializedResponseHead,
    native: ServiceWorkerNativeBody,
) -> bool {
    let Some(state) = get_worker_state(scope) else {
        return false;
    };
    let (wake, disk_pool) = {
        let state = state.borrow();
        (
            state.worker_wake_tx.clone(),
            state.loader.request_client().disk_pool(),
        )
    };
    let body_source_id = new_network_body_source_id();
    let body = match native {
        ServiceWorkerNativeBody::Captured(body) => body,
        ServiceWorkerNativeBody::Blob(blob) => {
            let (body, pipe) = service_worker_response_pipe(disk_pool);
            tokio::task::spawn_local(async move {
                let result = forward_service_worker_blob(blob, &pipe.chunks, &pipe.cancel).await;
                let _ = pipe.completion.send(result);
            });
            body
        }
    };
    let (drained, received) = tokio::sync::oneshot::channel();
    tokio::task::spawn_local(async move {
        let result = received
            .await
            .unwrap_or_else(|_| Err("FetchEvent.respondWith body consumer closed".to_owned()));
        let _ = wake.send(WorkerMessage::ServiceWorkerResponseBodyProgress {
            event_id,
            body_source_id,
            progress: ServiceWorkerResponseBodyProgress::Drained(result),
        });
    });
    start_service_worker_response_body(
        scope,
        event_id,
        head,
        body,
        ServiceWorkerResponseStream {
            body_source_id,
            reader: None,
            pipe: None,
        },
        Some(drained),
    )
}

async fn forward_service_worker_blob(
    blob: moli_file_api::BlobData,
    chunks: &tokio::sync::mpsc::Sender<Vec<u8>>,
    cancel: &moli_fetch::FetchCancelHandle,
) -> anyhow::Result<()> {
    for offset in (0..blob.len()).step_by(SERVICE_WORKER_RESPONSE_CHUNK_SIZE) {
        let permit = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(moli_fetch::FetchCancelled.into()),
            permit = chunks.reserve() => permit?,
        };
        let (ready, bytes) = tokio::sync::oneshot::channel();
        let end = offset
            .saturating_add(SERVICE_WORKER_RESPONSE_CHUNK_SIZE)
            .min(blob.len());
        blob.read(
            offset..end,
            Box::new(move |result| {
                let _ = ready.send(result);
            }),
        );
        let bytes = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(moli_fetch::FetchCancelled.into()),
            bytes = bytes => bytes??,
        };
        permit.send(bytes);
    }
    Ok(())
}

fn start_service_worker_response_body(
    scope: &mut v8::PinScope<'_, '_>,
    event_id: ServiceWorkerEventId,
    head: &MaterializedResponseHead,
    body: ResourceInterceptionBody,
    stream: ServiceWorkerResponseStream,
    drained: Option<tokio::sync::oneshot::Sender<Result<usize, String>>>,
) -> bool {
    let Some(state) = get_worker_state(scope) else {
        return false;
    };
    let body_source_id = stream.body_source_id;
    let (parent, owner) = {
        let mut state = state.borrow_mut();
        let parent = state.parent_tx.clone();
        let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) else {
            return false;
        };
        pending.pending_respond_with_response = Some(head.clone());
        pending.pending_respond_with_stream = Some(stream);
        (parent, pending.completion.owner.clone())
    };
    if parent
        .send(WorkerToParentMessage::ServiceWorkerFetchStreamStarted(
            ServiceWorkerFetchStreamStarted {
                event_id,
                owner,
                body_source_id,
                response_head: head.clone(),
                body,
                drained,
            },
        ))
        .is_err()
    {
        service_worker_respond_with_body_settled_for_event(
            scope,
            event_id,
            Err("FetchEvent.respondWith body consumer closed".into()),
        );
        return true;
    }
    resolve_service_worker_fetch_handled_for_event(scope, event_id);
    true
}

fn service_worker_respond_with_pending_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_id: ServiceWorkerEventId,
    head: MaterializedResponseHead,
    promise: v8::Local<'s, v8::Promise>,
) -> bool {
    let Some(on_fulfilled) = build_service_worker_respond_with_body_callback(
        scope,
        event_id,
        service_worker_respond_with_body_fulfilled_callback,
    ) else {
        return false;
    };
    let Some(on_rejected) = build_service_worker_respond_with_body_callback(
        scope,
        event_id,
        service_worker_respond_with_body_rejected_callback,
    ) else {
        return false;
    };
    let Some(state) = get_worker_state(scope) else {
        return true;
    };
    {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) else {
            return true;
        };
        pending.pending_respond_with_response = Some(head);
    }
    if moli_v8_util::js::pending::then2(scope, promise, on_fulfilled, on_rejected).is_ok() {
        return true;
    }
    if let Some(state) = get_worker_state(scope)
        && let Some(pending) = state
            .borrow_mut()
            .pending_service_worker_fetch_events
            .get_mut(&event_id)
    {
        pending.pending_respond_with_response = None;
        pending.pending_respond_with_stream = None;
    }
    false
}

fn cancel_service_worker_fetch_stream_in_context(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
    body_source_id: NetworkBodySourceId,
) {
    let cancel_handle = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) else {
            return;
        };
        let Some(stream) = &mut pending.pending_respond_with_stream else {
            return;
        };
        if stream.body_source_id != body_source_id {
            return;
        }
        if let Some(pipe) = &stream.pipe {
            pipe.cancel.cancel();
        }
        stream.reader.take()
    };
    let reason = "The operation was aborted.";
    let reason_value: v8::Local<'_, v8::Value> = match v8_string(scope, reason) {
        Some(reason) => reason.into(),
        None => v8::undefined(scope).into(),
    };
    if let Some(cancel_handle) = cancel_handle {
        let stream = v8::Local::new(scope, &cancel_handle);
        if crate::context_bootstrap::cancel_readable_stream(scope, stream, reason_value).is_err() {
            return;
        }
    }
    service_worker_respond_with_body_settled_for_event(
        scope,
        event_id,
        Err(format!(
            "FetchEvent.respondWith stream body was canceled: {reason}"
        )),
    );
}

fn abort_service_worker_fetch_request_signal_in_context(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
    reason_payload: Option<V8StructuredClonePayload>,
) {
    let Some(signal_id) = state
        .borrow()
        .pending_service_worker_fetch_events
        .get(&event_id)
        .and_then(|pending| pending.request_signal_id)
    else {
        return;
    };
    let reason = match reason_payload
        .as_ref()
        .map(|payload| structured_deserialize_value_for_message_event(scope, payload))
    {
        Some(Ok(Some((value, _)))) => value,
        Some(Err(_)) => return,
        _ => worker_abort_error_value(scope),
    };
    abort_worker_signal_by_id(scope, signal_id, reason);
}

pub(super) fn start_service_worker_navigation_preload_response(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    started: ServiceWorkerNavigationPreloadResponseStarted,
) {
    run_worker_task_in_context(isolate, context, |scope, _| {
        start_service_worker_navigation_preload_response_in_context(scope, state, started)
    });
}

fn start_service_worker_navigation_preload_response_in_context(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    started: ServiceWorkerNavigationPreloadResponseStarted,
) -> bool {
    let Some(resolver) = ({
        let mut state = state.borrow_mut();
        let Some(preload) = state
            .pending_service_worker_navigation_preloads
            .get_mut(&started.event_id)
        else {
            return false;
        };
        if preload.owner != started.owner || preload.body_source_id.is_some() {
            return false;
        }
        preload.body_source_id = Some(started.body_source_id);
        preload.resolver.take()
    }) else {
        return false;
    };

    let head = moli_fetch::ResponseHead {
        status_text: Some(started.response_head.status_text.clone()),
        final_url: started
            .response_head
            .metadata
            .final_url()
            .cloned()
            .unwrap_or_else(|| started.request_url.clone()),
        status: started.response_head.status,
        headers: started.response_head.headers.clone(),
        request_cookie_report: None,
        request_include_credentials: started.response_head.metadata.request_include_credentials,
        cookie_set_reports: Vec::new(),
        redirected: started.response_head.metadata.redirected,
        redirect_chain: Vec::new(),
        from_cache: false,
        cache_state: Default::default(),
        preload_state: Default::default(),
        network_metadata: Default::default(),
    };
    let response_object = build_navigation_preload_response_object_from_stream_with_metadata(
        scope,
        &started.request_url,
        &started.request_method,
        head,
        started.body_source_id,
        &started.response_head.metadata,
    );
    let resolver = v8::Local::new(scope, resolver);
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, response_object.into());
    true
}

pub(super) fn enqueue_service_worker_navigation_preload_stream_chunk(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    chunk: ServiceWorkerNavigationPreloadStreamChunk,
) {
    run_worker_task_in_context(isolate, context, |scope, _| {
        if !service_worker_navigation_preload_chunk_matches_pending_event(state, &chunk) {
            return false;
        }
        enqueue_pending_network_body_chunk(scope, chunk.body_source_id, chunk.bytes);
        true
    });
}

fn service_worker_navigation_preload_chunk_matches_pending_event(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    chunk: &ServiceWorkerNavigationPreloadStreamChunk,
) -> bool {
    state
        .borrow()
        .pending_service_worker_navigation_preloads
        .get(&chunk.event_id)
        .is_some_and(|preload| preload.body_source_id == Some(chunk.body_source_id))
}

pub(super) fn finish_service_worker_navigation_preload_stream(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    finished: ServiceWorkerNavigationPreloadStreamFinished,
) {
    let event_id = finished.event_id;
    if run_worker_task_in_context(isolate, context, |scope, _| {
        if !service_worker_navigation_preload_finish_matches_pending_event(state, &finished) {
            return false;
        }
        match finished.result {
            Ok(()) => {
                close_pending_network_body_stream(scope, finished.body_source_id);
            }
            Err(message) => {
                let reason = v8_string(scope, &message)
                    .map(|message| v8::Exception::type_error(scope, message))
                    .unwrap_or_else(|| v8::undefined(scope).into());
                error_pending_network_body_stream_with_reason(
                    scope,
                    finished.body_source_id,
                    message,
                    reason,
                );
            }
        }
        true
    }) {
        state
            .borrow_mut()
            .pending_service_worker_navigation_preloads
            .remove(&event_id);
    }
}

fn service_worker_navigation_preload_finish_matches_pending_event(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    finished: &ServiceWorkerNavigationPreloadStreamFinished,
) -> bool {
    let state = state.borrow();
    let Some(preload) = state
        .pending_service_worker_navigation_preloads
        .get(&finished.event_id)
    else {
        return false;
    };
    !(preload.owner != finished.owner || preload.body_source_id != Some(finished.body_source_id))
}

pub(super) fn fail_service_worker_navigation_preload_response(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    failure: ServiceWorkerNavigationPreloadFailure,
) {
    let event_id = failure.event_id;
    if run_worker_task_in_context(isolate, context, |scope, _| {
        reject_service_worker_navigation_preload_response(scope, state, failure)
    }) {
        state
            .borrow_mut()
            .pending_service_worker_navigation_preloads
            .remove(&event_id);
    }
}

fn reject_service_worker_navigation_preload_response(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    failure: ServiceWorkerNavigationPreloadFailure,
) -> bool {
    let Some(resolver) = ({
        let mut state = state.borrow_mut();
        let Some(preload) = state
            .pending_service_worker_navigation_preloads
            .get_mut(&failure.event_id)
        else {
            return false;
        };
        if preload.owner != failure.owner {
            return false;
        }
        preload.resolver.take()
    }) else {
        return false;
    };
    let resolver = v8::Local::new(scope, resolver);
    let reason =
        crate::context_bootstrap::new_dom_exception_value(scope, &failure.message, "NetworkError");
    let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
    true
}

fn write_service_worker_response_chunk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_id: ServiceWorkerEventId,
    body_source_id: NetworkBodySourceId,
    bytes: Vec<u8>,
) -> Result<Option<v8::Local<'s, v8::Promise>>, v8::Local<'s, v8::Value>> {
    let Some(state) = get_worker_state(scope) else {
        return Ok(None);
    };
    let resolver = v8::PromiseResolver::new(scope).ok_or_else(|| {
        v8::Exception::type_error(
            scope,
            v8str(scope, "Could not write Service Worker response body"),
        )
    })?;
    let resolver_handle = v8::Global::new(scope, resolver);
    let (wake, chunks, cancel) = {
        let mut state = state.borrow_mut();
        let wake = state.worker_wake_tx.clone();
        let Some(stream) = state
            .pending_service_worker_fetch_events
            .get_mut(&event_id)
            .and_then(|pending| pending.pending_respond_with_stream.as_mut())
            .filter(|stream| stream.body_source_id == body_source_id)
        else {
            return Ok(None);
        };
        let Some(pipe) = &mut stream.pipe else {
            return Ok(None);
        };
        debug_assert!(pipe.pending_write.is_none());
        pipe.pending_write = Some(resolver_handle);
        (wake, pipe.chunks.clone(), pipe.cancel.clone())
    };
    tokio::task::spawn_local(async move {
        let count = bytes.len();
        let write = async {
            if count <= SERVICE_WORKER_RESPONSE_CHUNK_SIZE {
                chunks
                    .send(bytes)
                    .await
                    .map_err(|_| "response body consumer closed".to_owned())?;
            } else {
                for piece in bytes.chunks(SERVICE_WORKER_RESPONSE_CHUNK_SIZE) {
                    chunks
                        .send(piece.to_vec())
                        .await
                        .map_err(|_| "response body consumer closed".to_owned())?;
                }
            }
            Ok(count)
        };
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err("response body was canceled".to_owned()),
            written = write => written,
        };
        let _ = wake.send(WorkerMessage::ServiceWorkerResponseBodyProgress {
            event_id,
            body_source_id,
            progress: ServiceWorkerResponseBodyProgress::Written(result),
        });
    });
    Ok(Some(resolver.get_promise(scope)))
}

pub(super) fn service_worker_response_body_progress(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
    body_source_id: NetworkBodySourceId,
    progress: ServiceWorkerResponseBodyProgress,
) {
    run_worker_task_in_context(isolate, context, |scope, _| {
        let mut state = state.borrow_mut();
        let Some(stream) = state
            .pending_service_worker_fetch_events
            .get_mut(&event_id)
            .and_then(|pending| pending.pending_respond_with_stream.as_mut())
            .filter(|stream| stream.body_source_id == body_source_id)
        else {
            return false;
        };
        match progress {
            ServiceWorkerResponseBodyProgress::Written(result) => {
                let Some(pipe) = &mut stream.pipe else {
                    return false;
                };
                let Some(resolver) = pipe.pending_write.take() else {
                    return false;
                };
                if let Ok(count) = &result {
                    pipe.written += count;
                }
                drop(state);
                let resolver = v8::Local::new(scope, resolver);
                match result {
                    Ok(_) => {
                        let value = v8::undefined(scope);
                        let _ = moli_v8_util::js::pending::resolve(scope, resolver, value.into());
                    }
                    Err(error) => {
                        let error = crate::context_bootstrap::new_dom_exception_value(
                            scope,
                            &error,
                            "NetworkError",
                        );
                        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
                    }
                }
            }
            ServiceWorkerResponseBodyProgress::Drained(result) => {
                drop(state);
                service_worker_respond_with_body_settled_for_event(
                    scope,
                    event_id,
                    result.map(ServiceWorkerBodyCompletion::Streamed),
                );
            }
        }
        true
    });
}

enum ServiceWorkerBodyCompletion {
    Bytes(Vec<u8>),
    Streamed(usize),
}

fn build_service_worker_respond_with_body_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_id: ServiceWorkerEventId,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Option<v8::Local<'s, v8::Function>> {
    let data = ServiceWorkerRespondWithBodyCallbackDataDeclaration {
        event_id: v8::BigInt::new_from_u64(scope, event_id.as_u64()),
    }
    .bind(scope)
    .ok()?;
    v8::Function::builder(callback)
        .data(data.into())
        .build(scope)
}

fn service_worker_respond_with_body_fulfilled_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(event_id) = service_worker_respond_with_body_callback_event_id(scope, &args) else {
        return;
    };
    let written = get_worker_state(scope).and_then(|state| {
        state
            .borrow()
            .pending_service_worker_fetch_events
            .get(&event_id)
            .and_then(|pending| pending.pending_respond_with_stream.as_ref())
            .and_then(|stream| stream.pipe.as_ref())
            .map(|pipe| pipe.written)
    });
    let body = if let Some(written) = written {
        Ok(ServiceWorkerBodyCompletion::Streamed(written))
    } else {
        materialized_body_bytes_from_value(scope, args.get(0))
            .map(ServiceWorkerBodyCompletion::Bytes)
            .map_err(|error| format!("FetchEvent.respondWith {error}"))
    };
    service_worker_respond_with_body_settled_for_event(scope, event_id, body);
}

fn service_worker_respond_with_body_rejected_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(event_id) = service_worker_respond_with_body_callback_event_id(scope, &args) else {
        return;
    };
    let reason = js_value_error_string(scope, args.get(0));
    service_worker_respond_with_body_settled_for_event(
        scope,
        event_id,
        Err(format!(
            "FetchEvent.respondWith failed to materialize Response body: {reason}"
        )),
    );
}

fn service_worker_respond_with_body_callback_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<ServiceWorkerEventId> {
    v8::Local::<v8::Object>::try_from(args.data())
        .ok()
        .and_then(|data| {
            data.get(scope, v8str(scope, "eventId").into())
                .and_then(|value| service_worker_event_id_value(scope, value))
        })
        .map(ServiceWorkerEventId::from_u64_for_worker)
}

fn service_worker_respond_with_body_settled_for_event(
    scope: &mut v8::PinScope<'_, '_>,
    event_id: ServiceWorkerEventId,
    body: Result<ServiceWorkerBodyCompletion, String>,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    let handled_settled = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) else {
            return;
        };
        let Some(head) = pending.pending_respond_with_response.take() else {
            return;
        };
        if let Some(pipe) = pending
            .pending_respond_with_stream
            .take()
            .and_then(|stream| stream.pipe)
        {
            let result = body
                .as_ref()
                .map(|_| ())
                .map_err(|error| anyhow::anyhow!(error.clone()));
            let _ = pipe.completion.send(result);
        }
        let result = match body {
            Ok(ServiceWorkerBodyCompletion::Bytes(body)) => ServiceWorkerFetchResult::Response(
                service_worker_fetch_response_from_materialized(head, body),
            ),
            Ok(ServiceWorkerBodyCompletion::Streamed(body_len)) => {
                ServiceWorkerFetchResult::Streamed { head, body_len }
            }
            Err(error) => ServiceWorkerFetchResult::Failure(error),
        };
        pending.pending_respond_with = false;
        pending.completion.result = result;
        settle_service_worker_fetch_handled_for_pending(scope, pending)
    };
    if handled_settled {
        perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
    }
    maybe_send_service_worker_fetch_completion(&state, event_id, scope);
}

fn service_worker_respond_with_settled_for_event(
    scope: &mut v8::PinScope<'_, '_>,
    event_id: ServiceWorkerEventId,
    result: ServiceWorkerFetchResult,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    let handled_settled = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) else {
            return;
        };
        pending.pending_respond_with_response = None;
        pending.pending_respond_with_stream = None;
        pending.pending_respond_with = false;
        pending.completion.result = result;
        settle_service_worker_fetch_handled_for_pending(scope, pending)
    };
    if handled_settled {
        perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
    }
    maybe_send_service_worker_fetch_completion(&state, event_id, scope);
}

fn settle_service_worker_fetch_handled_for_pending(
    scope: &mut v8::PinScope<'_, '_>,
    pending: &mut PendingServiceWorkerFetchEvent,
) -> bool {
    let Some(resolver) = pending.handled_resolver.take() else {
        return false;
    };
    let resolver = v8::Local::new(scope, resolver);
    match &pending.completion.result {
        ServiceWorkerFetchResult::Response(_)
        | ServiceWorkerFetchResult::Streamed { .. }
        | ServiceWorkerFetchResult::Fallback
        | ServiceWorkerFetchResult::FallbackStream(_) => {
            let value = v8::undefined(scope);
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, value.into());
        }
        ServiceWorkerFetchResult::Failure(message) => {
            let reason =
                crate::context_bootstrap::new_dom_exception_value(scope, message, "NetworkError");
            let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        }
    }
    true
}

fn resolve_service_worker_fetch_handled_for_event(
    scope: &mut v8::PinScope<'_, '_>,
    event_id: ServiceWorkerEventId,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    let handled_settled = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) else {
            return;
        };
        let Some(resolver) = pending.handled_resolver.take() else {
            return;
        };
        let resolver = v8::Local::new(scope, resolver);
        let value = v8::undefined(scope);
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, value.into());
        true
    };
    if handled_settled {
        perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
    }
}

fn settle_service_worker_fetch_handled_after_dispatch(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let handled_settled = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) else {
            return;
        };
        if !pending.dispatch_finished || pending.pending_respond_with {
            return;
        }
        settle_service_worker_fetch_handled_for_pending(scope, pending)
    };
    if handled_settled {
        perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
    }
}

fn js_value_error_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> String {
    value
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown rejection".to_owned())
}

fn mark_service_worker_lifecycle_dispatch_finished(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let mut state = state.borrow_mut();
    if let Some(pending) = state
        .pending_service_worker_lifecycle_events
        .get_mut(&event_id)
    {
        pending.dispatch_finished = true;
    }
}

fn mark_service_worker_fetch_dispatch_finished(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let mut state = state.borrow_mut();
    if let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) {
        pending.dispatch_finished = true;
    }
}

fn mark_service_worker_fetch_default_prevented(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let mut state = state.borrow_mut();
    if let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id)
        && !pending.respond_with_called
    {
        pending.completion.result = ServiceWorkerFetchResult::Failure(
            "FetchEvent was canceled without respondWith().".to_owned(),
        );
    }
}

fn mark_service_worker_message_dispatch_finished(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let mut state = state.borrow_mut();
    if let Some(pending) = state
        .pending_service_worker_message_events
        .get_mut(&event_id)
    {
        pending.dispatch_finished = true;
    }
}

fn mark_service_worker_notification_dispatch_finished(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let mut state = state.borrow_mut();
    if let Some(pending) = state
        .pending_service_worker_notification_events
        .get_mut(&event_id)
    {
        pending.dispatch_finished = true;
    }
}

fn mark_service_worker_push_dispatch_finished(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let mut state = state.borrow_mut();
    if let Some(pending) = state.pending_service_worker_push_events.get_mut(&event_id) {
        pending.dispatch_finished = true;
    }
}

fn mark_service_worker_sync_dispatch_finished(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let mut state = state.borrow_mut();
    if let Some(pending) = state.pending_service_worker_sync_events.get_mut(&event_id) {
        pending.dispatch_finished = true;
    }
}

fn mark_service_worker_periodic_sync_dispatch_finished(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let mut state = state.borrow_mut();
    if let Some(pending) = state
        .pending_service_worker_periodic_sync_events
        .get_mut(&event_id)
    {
        pending.dispatch_finished = true;
    }
}

fn maybe_send_service_worker_lifecycle_completion(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let (parent_tx, completion) = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_lifecycle_events.get(&event_id) else {
            return;
        };
        if !pending.dispatch_finished || pending.pending_wait_until_count > 0 {
            return;
        }
        let completion = pending.completion.clone();
        if completion.kind == ServiceWorkerLifecycleEventKind::Install {
            state.service_worker_can_import_new_scripts = false;
            state.service_worker_updated_script_resources.clear();
        }
        state
            .pending_service_worker_lifecycle_events
            .remove(&event_id);
        (state.parent_tx.clone(), completion)
    };
    let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerLifecycleCompleted(
        completion,
    ));
}

fn reject_consumed_streaming_fallback(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let request = {
        let state = state.borrow();
        let Some(pending) = state.pending_service_worker_fetch_events.get(&event_id) else {
            return;
        };
        if !matches!(
            pending.completion.result,
            ServiceWorkerFetchResult::Fallback
        ) {
            return;
        }
        pending.request_for_body.clone()
    };
    if let Some(request) = request {
        let request = v8::Local::new(scope, request);
        if let Some(body) = crate::network_host::body_stream_object(scope, request)
            && (crate::context_bootstrap::readable_stream_locked(scope, body)
                || crate::context_bootstrap::readable_stream_disturbed(scope, body))
        {
            state
                .borrow_mut()
                .pending_service_worker_fetch_events
                .get_mut(&event_id)
                .expect("current FetchEvent")
                .completion
                .result = ServiceWorkerFetchResult::Failure(
                "Cannot use a consumed streaming body for network fallback".to_owned(),
            );
        }
    }
}

fn maybe_send_service_worker_fetch_completion(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
    scope: &mut v8::PinScope<'_, '_>,
) {
    let (parent_tx, mut completion, handled_settled, request_body, wait_until_pending) = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) else {
            return;
        };
        if !pending.dispatch_finished || pending.pending_respond_with {
            return;
        }
        match pending.response_delivery {
            ServiceWorkerFetchResponseDelivery::Pending => {}
            ServiceWorkerFetchResponseDelivery::Delivering => return,
            ServiceWorkerFetchResponseDelivery::Delivered => {
                maybe_finish_service_worker_fetch_wait_until(&mut state, event_id);
                return;
            }
        }
        let handled_settled = settle_service_worker_fetch_handled_for_pending(scope, pending);
        let completion = ServiceWorkerFetchCompletion {
            event_id,
            owner: pending.completion.owner.clone(),
            result: std::mem::replace(
                &mut pending.completion.result,
                ServiceWorkerFetchResult::Fallback,
            ),
        };
        let request_body = pending.request_for_body.take();
        let wait_until_pending = pending.pending_wait_until_count > 0;
        if wait_until_pending {
            pending.response_delivery = ServiceWorkerFetchResponseDelivery::Delivering;
        } else {
            state.pending_service_worker_fetch_events.remove(&event_id);
        }
        (
            state.parent_tx.clone(),
            completion,
            handled_settled,
            request_body,
            wait_until_pending,
        )
    };
    if matches!(completion.result, ServiceWorkerFetchResult::Fallback)
        && let Some(body) = request_body
    {
        let request = v8::Local::new(scope, body);
        let body = crate::network_host::body_stream_object(scope, request)
            .expect("streaming FetchEvent body");
        completion.result = if crate::context_bootstrap::readable_stream_locked(scope, body)
            || crate::context_bootstrap::readable_stream_disturbed(scope, body)
        {
            ServiceWorkerFetchResult::Failure(
                "Cannot use a consumed streaming body for network fallback".to_owned(),
            )
        } else {
            let (runner, events) = {
                let state = state.borrow();
                (
                    state.loader.task_runner(),
                    state.fetch_completion_tx.clone(),
                )
            };
            let resolver = v8::PromiseResolver::new(scope).expect("fallback upload resolver");
            resolver.get_promise(scope).mark_as_handled();
            let ready = events.clone();
            match crate::network_host::RequestUpload::new(
                scope,
                body,
                resolver,
                false,
                runner.clone(),
                moli_fetch::FetchCancelHandle::new(),
                move |result| {
                    let _ = ready.send(
                        super::super::global_scope::WorkerFetchEvent::ServiceWorkerUploadReady {
                            event_id,
                            result,
                        },
                    );
                },
            ) {
                Ok((upload, body)) => {
                    state
                        .borrow_mut()
                        .pending_service_worker_request_uploads
                        .insert(event_id, upload.clone());
                    upload.start(scope);
                    let transmission = body.transmission();
                    runner.spawn(async move {
                        let result = transmission.await;
                        let _ = events.send(super::super::global_scope::WorkerFetchEvent::ServiceWorkerUploadFinished { event_id, result });
                    });
                    ServiceWorkerFetchResult::FallbackStream(body)
                }
                Err(_) => ServiceWorkerFetchResult::Failure(
                    "Failed to acquire fallback request body".to_owned(),
                ),
            }
        };
    }
    if wait_until_pending {
        let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerFetchLifetimeUpdated(
            ServiceWorkerFetchLifetimeUpdate::ResponseReady(completion),
        ));
        let mut state = state.borrow_mut();
        if let Some(pending) = state.pending_service_worker_fetch_events.get_mut(&event_id) {
            pending.response_delivery = ServiceWorkerFetchResponseDelivery::Delivered;
            maybe_finish_service_worker_fetch_wait_until(&mut state, event_id);
        }
        drop(state);
        if handled_settled {
            perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
        }
    } else {
        if handled_settled {
            perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
        }
        let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerFetchCompleted(
            completion,
        ));
    }
}

fn maybe_finish_service_worker_fetch_wait_until(
    state: &mut super::WorkerGlobalState,
    event_id: ServiceWorkerEventId,
) {
    let Some(pending) = state.pending_service_worker_fetch_events.get(&event_id) else {
        return;
    };
    if pending.pending_wait_until_count != 0 {
        return;
    }
    let owner = pending.completion.owner.clone();
    state.pending_service_worker_fetch_events.remove(&event_id);
    let _ = state
        .parent_tx
        .send(WorkerToParentMessage::ServiceWorkerFetchLifetimeUpdated(
            ServiceWorkerFetchLifetimeUpdate::WaitUntilSettled { event_id, owner },
        ));
}

fn maybe_send_service_worker_message_completion(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let (parent_tx, completion) = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_message_events.get(&event_id) else {
            return;
        };
        if !pending.dispatch_finished || pending.pending_wait_until_count > 0 {
            return;
        }
        let completion = pending.completion.clone();
        let window_interaction_allowed = pending.window_interaction_allowed;
        state
            .pending_service_worker_message_events
            .remove(&event_id);
        if window_interaction_allowed {
            state.service_worker_window_interaction_allowed_count = state
                .service_worker_window_interaction_allowed_count
                .saturating_sub(1);
        }
        (state.parent_tx.clone(), completion)
    };
    let message = WorkerToParentMessage::ServiceWorkerMessageCompleted(completion);
    let _ = parent_tx.send(message);
}

fn maybe_send_service_worker_notification_completion(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let (parent_tx, completion) = {
        let mut state = state.borrow_mut();
        let Some(pending) = state
            .pending_service_worker_notification_events
            .get(&event_id)
        else {
            return;
        };
        if !pending.dispatch_finished || pending.pending_wait_until_count > 0 {
            return;
        }
        let completion = pending.completion.clone();
        let window_interaction_allowed = pending.window_interaction_allowed;
        state
            .pending_service_worker_notification_events
            .remove(&event_id);
        if window_interaction_allowed {
            state.service_worker_window_interaction_allowed_count = state
                .service_worker_window_interaction_allowed_count
                .saturating_sub(1);
        }
        (state.parent_tx.clone(), completion)
    };
    let message = WorkerToParentMessage::ServiceWorkerNotificationCompleted(completion);
    let _ = parent_tx.send(message);
}

fn maybe_send_service_worker_push_completion(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let (parent_tx, completion) = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_push_events.get(&event_id) else {
            return;
        };
        if !pending.dispatch_finished || pending.pending_wait_until_count > 0 {
            return;
        }
        let completion = pending.completion.clone();
        state.pending_service_worker_push_events.remove(&event_id);
        (state.parent_tx.clone(), completion)
    };
    let message = WorkerToParentMessage::ServiceWorkerPushCompleted(completion);
    let _ = parent_tx.send(message);
}

fn maybe_send_service_worker_sync_completion(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let (parent_tx, completion) = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.pending_service_worker_sync_events.get(&event_id) else {
            return;
        };
        if !pending.dispatch_finished || pending.pending_wait_until_count > 0 {
            return;
        }
        let completion = pending.completion.clone();
        state.pending_service_worker_sync_events.remove(&event_id);
        (state.parent_tx.clone(), completion)
    };
    let message = WorkerToParentMessage::ServiceWorkerSyncCompleted(completion);
    let _ = parent_tx.send(message);
}

fn maybe_send_service_worker_periodic_sync_completion(
    state: &Rc<RefCell<super::WorkerGlobalState>>,
    event_id: ServiceWorkerEventId,
) {
    let (parent_tx, completion) = {
        let mut state = state.borrow_mut();
        let Some(pending) = state
            .pending_service_worker_periodic_sync_events
            .get(&event_id)
        else {
            return;
        };
        if !pending.dispatch_finished || pending.pending_wait_until_count > 0 {
            return;
        }
        let completion = pending.completion.clone();
        state
            .pending_service_worker_periodic_sync_events
            .remove(&event_id);
        (state.parent_tx.clone(), completion)
    };
    let message = WorkerToParentMessage::ServiceWorkerPeriodicSyncCompleted(completion);
    let _ = parent_tx.send(message);
}

fn with_worker_diagnostic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    build: impl FnOnce(&mut v8::PinScope<'s, '_>, crate::DiagnosticSource) -> crate::DiagnosticEvent,
) {
    if let Some(state) = get_worker_state(scope) {
        state
            .borrow()
            .worker_context_runtime
            .emit_diagnostic(|source| build(scope, source));
    }
}

pub(super) fn dispatch_worker_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    report: V8ExceptionReport,
    exception: Option<v8::Local<'s, v8::Value>>,
    parent_event_kind: WorkerParentErrorEventKind,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
    script_url: &str,
) -> bool {
    dispatch_worker_reported_error(
        scope,
        global,
        report,
        exception,
        parent_event_kind,
        WorkerErrorPhase::Runtime,
        WorkerErrorSource::Runtime,
        parent_tx,
        script_url,
        None,
    )
}

pub(crate) fn dispatch_current_worker_callback_exception(
    scope: &mut v8::PinScope<'_, '_>,
    report: V8ExceptionReport,
) -> bool {
    let Some((parent_tx, script_url)) = worker_exception_report_target(scope) else {
        return false;
    };
    let global = scope.get_current_context().global(scope);
    let exception = report
        .exception
        .as_ref()
        .map(|exception| v8::Local::new(scope, exception));
    dispatch_worker_exception(
        scope,
        global,
        report,
        exception,
        WorkerParentErrorEventKind::ErrorEvent,
        &parent_tx,
        &script_url,
    )
}

pub(super) fn dispatch_worker_reported_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    mut report: V8ExceptionReport,
    exception: Option<v8::Local<'s, v8::Value>>,
    parent_event_kind: WorkerParentErrorEventKind,
    parent_phase: WorkerErrorPhase,
    source: WorkerErrorSource,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
    script_url: &str,
    failed_resource: Option<&url::Url>,
) -> bool {
    // Termination interrupts V8 before an author exception can be reported.
    if crate::worker::worker_termination_requested(scope) {
        return false;
    }
    // Initial module evaluation failures can arrive after V8 has unwound
    // the script or rejection job. Keep their error listeners in one checkpoint.
    let owns_error_checkpoint = matches!(parent_phase, WorkerErrorPhase::Bootstrap)
        || matches!(source, WorkerErrorSource::InitialScriptEvaluation);
    let execution_scope =
        owns_error_checkpoint.then(|| crate::script_cleanup::ScriptExecutionScope::enter(scope));
    let exception = if report.muted_errors {
        report.summary = "Script error.".to_owned();
        report.source = Some(String::new());
        report.line = Some(0);
        report.column = Some(0);
        report.source_line = None;
        report.stack = None;
        report.callback_context = None;
        report.exception = None;
        Some(v8::null(scope).into())
    } else {
        apply_worker_exception_location_overrides(scope, &mut report, exception);
        exception
    };
    let mut report = WorkerErrorReport::new(
        report.summary,
        report.source.unwrap_or_else(|| script_url.to_owned()),
        (
            report
                .line
                .and_then(|line| u32::try_from(line).ok())
                .unwrap_or(0),
            report
                .column
                .and_then(|column| u32::try_from(column).ok())
                .unwrap_or(0),
        ),
        parent_event_kind,
        parent_phase,
        source,
    );
    let handled = dispatch_worker_error_event(scope, global, &report, exception);
    if let Some(resource) = failed_resource {
        with_worker_diagnostic(scope, |_, source| {
            crate::DiagnosticEvent::script_load_failure(
                source,
                script_url,
                resource.as_str(),
                &report.message,
            )
        });
    } else if let Some(state) = get_worker_state(scope) {
        let state = state.borrow();
        report.diagnostic = state.worker_context_runtime.prepare_worker_exception(|| {
            if handled {
                None
            } else {
                exception.and_then(|value| {
                    crate::exception_reporting::captured_exception_stack(scope, value)
                })
            }
        });
        if handled || !matches!(state.global_kind, WorkerGlobalKind::Dedicated { .. }) {
            report.complete(|| ErrorReportOutcome::from_default_prevented(handled));
        }
    }
    if !handled {
        let _ = parent_tx.send(WorkerToParentMessage::Error(report));
    }
    drop(execution_scope);
    if owns_error_checkpoint {
        crate::script_cleanup::perform_callback_cleanup_checkpoint(scope);
    }
    handled
}

fn dispatch_worker_global_message_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    event_type: &str,
    data: v8::Local<'s, v8::Value>,
    ports: v8::Local<'s, v8::Array>,
) {
    let event = new_worker_message_event(scope, event_type, data, None, ports);

    dispatch_worker_event(scope, global, event, event_type, false);
}

pub(super) fn dispatch_rtp_transform_task(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    task: crate::worker::rtp_tasks::RtpTransformTask,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
    script_url: &str,
) {
    let scope = pin!(v8::HandleScope::new(isolate));
    let scope = &mut scope.init();
    let ctx = v8::Local::new(scope, context);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    {
        let try_catch = pin!(v8::TryCatch::new(scope));
        let mut scope = try_catch.init();
        let global = ctx.global(&scope);
        if let Some(event) =
            crate::context_bootstrap::run_rtp_transform_worker_task(&mut scope, task)
        {
            dispatch_worker_event(&mut scope, global, event, "rtctransform", false);
        }
        if scope.has_caught() {
            let exception = scope.exception();
            let message = scope.message();
            let stack = scope.stack_trace();
            let report = crate::exception_reporting::build_event_handler_exception_report(
                &mut scope, exception, message, stack,
            );
            scope.reset();
            dispatch_worker_exception(
                &mut scope,
                global,
                report,
                exception,
                WorkerParentErrorEventKind::ErrorEvent,
                parent_tx,
                script_url,
            );
        }
    }
    perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
}

/// Dispatch a parent `postMessage()` delivery into the worker global.
pub(super) fn dispatch_service_worker_client_message(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    message: crate::types::ServiceWorkerClientMessageData,
) {
    let scope = pin!(v8::HandleScope::new(isolate));
    let scope = &mut scope.init();
    let ctx = v8::Local::new(scope, context);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    {
        let try_catch = pin!(v8::TryCatch::new(scope));
        let scope = &mut try_catch.init();
        crate::context_bootstrap::dispatch_worker_service_worker_client_message_body(
            scope, message,
        );
    }
    perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
}

pub(super) fn dispatch_message_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    payload: &V8StructuredClonePayload,
) {
    run_worker_task_in_context(isolate, context, |scope, ctx| {
        let global = ctx.global(scope);

        let Ok(result) = structured_deserialize_value_for_message_event(scope, payload) else {
            return false;
        };
        if let Some((data, ports)) = result {
            dispatch_worker_global_message_event(scope, global, "message", data, ports);
        } else {
            // `postMessage` delivery failures are reported to the receiver as a
            // `messageerror` event. This matters for secure-context-only host
            // objects such as CryptoKey: an insecure worker cannot deserialize
            // the object, but the failure must not be hidden as a normal
            // message with `undefined` data.
            let data = v8::null(scope).into();
            let ports = v8::Array::new(scope, 0);
            dispatch_worker_global_message_event(scope, global, "messageerror", data, ports);
        }
        true
    });
}

pub(super) fn dispatch_audio_worklet_add_module(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    request: crate::worker::audio_worklet::ModuleLoad,
) {
    run_worker_task_in_context(isolate, context, |scope, _| {
        crate::worker::audio_worklet::load_module(scope, request);
        true
    });
}

pub(super) fn dispatch_audio_worklet_construct(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    request: crate::worker::audio_worklet::ProcessorConstruction,
) {
    run_worker_task_in_context(isolate, context, |scope, _| {
        crate::worker::audio_worklet::construct(scope, request);
        true
    });
}

pub(super) fn dispatch_audio_worklet_render(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    task: crate::worker::audio_worklet::RenderTask,
) {
    use crate::worker::audio_worklet::{self, RenderTask};
    match task {
        RenderTask::Process { id, quantum, reply } => {
            run_worker_task_in_context(isolate, context, |scope, _| {
                let _ = reply.send(audio_worklet::process(scope, id, quantum));
                // A quantum can invoke several processors before its checkpoint.
                false
            });
        }
        RenderTask::Checkpoint { clock, reply } => {
            run_worker_task_in_context(isolate, context, |scope, _| {
                audio_worklet::advance_clock(scope, clock);
                true
            });
            let _ = reply.send(());
        }
    }
}

pub(super) fn dispatch_shared_worker_connect_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    port_id: MessagePortId,
) {
    run_worker_task_in_context(isolate, context, |scope, ctx| {
        let global = ctx.global(scope);

        let mut source = None;
        let ports = if let Some(port) = ensure_message_port_wrapper_for_id(scope, port_id) {
            register_shared_worker_connection_port(scope, port_id);
            source = Some(port.into());
            serialize_v8_array(scope, [port]).unwrap_or_else(|| v8::Array::new(scope, 1))
        } else {
            v8::Array::new(scope, 1)
        };
        let _ = ports.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
        let data = v8str(scope, "").into();
        let event = new_worker_message_event(scope, "connect", data, source, ports);

        dispatch_worker_event(scope, global, event, "connect", false);
        true
    });
}

pub(super) fn dispatch_message_port_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    port_id: MessagePortId,
    task: crate::message_port_runtime::MessagePortTask,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
    script_url: &str,
) -> bool {
    let scope = pin!(v8::HandleScope::new(isolate));
    let scope = &mut scope.init();
    let ctx = v8::Local::new(scope, context);
    let scope = &mut v8::ContextScope::new(scope, ctx);
    let mut callback_errors = Vec::new();
    let consumed = run_worker_task(scope, |scope| {
        matches!(
            dispatch_one_message_port_event_for_port(
                scope,
                port_id,
                Some(task),
                Some(&mut callback_errors),
            ),
            MessagePortDeliveryRunResult::Consumed { .. }
        )
    });
    if moli_v8_util::js::is_stopping(scope) || crate::worker::worker_termination_requested(scope) {
        return true;
    }
    if !consumed {
        return false;
    }
    if !callback_errors.is_empty() {
        let global = ctx.global(scope);
        for mut report in callback_errors {
            let exception_global = report.exception.take();
            let exception = exception_global
                .as_ref()
                .map(|exception| v8::Local::new(scope, exception));
            dispatch_worker_exception(
                scope,
                global,
                report,
                exception,
                WorkerParentErrorEventKind::ErrorEvent,
                parent_tx,
                script_url,
            );
            if moli_v8_util::js::is_stopping(scope)
                || crate::worker::worker_termination_requested(scope)
            {
                return true;
            }
        }
        perform_worker_microtask_checkpoint_and_report_pending_promise_rejections(scope);
    }
    if moli_v8_util::js::is_stopping(scope) || crate::worker::worker_termination_requested(scope) {
        return true;
    }
    if let Some(registry) = current_message_port_registry(scope) {
        registry.continue_worker_message_port_task(port_id, task);
    }
    false
}

pub(super) fn dispatch_broadcast_channel_event(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    channel_id: BroadcastChannelId,
) {
    run_worker_task_in_context(isolate, context, |scope, _| {
        crate::context_bootstrap::dispatch_broadcast_channel_events_for_channel(scope, channel_id)
    });
}

/// Fire a timer callback.
pub(super) fn fire_timer_callback(
    isolate: &mut v8::OwnedIsolate,
    timer: &WorkerTimerTask,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
    script_url: &str,
) {
    fire_worker_callback(
        isolate,
        &timer.callback,
        &timer.extra_args,
        timer.html_timer,
        parent_tx,
        script_url,
    );
}

pub(super) fn fire_worker_callback(
    isolate: &mut v8::OwnedIsolate,
    callback: &super::super::timer_callback::WorkerTimerCallback,
    extra_args: &[v8::Global<v8::Value>],
    html_timer: Option<HtmlTimerTask>,
    parent_tx: &mpsc::UnboundedSender<WorkerToParentMessage>,
    script_url: &str,
) {
    let scope = pin!(v8::HandleScope::new(isolate));
    let scope = &mut scope.init();
    let ctx = callback.target_context(scope);
    let scope = &mut v8::ContextScope::new(scope, ctx);

    run_worker_task(scope, |scope| {
        with_html_timer_task(scope, html_timer, |scope| {
            if let WorkerTimerCallbackOutcome::Threw(report) = callback.invoke(scope, extra_args) {
                trace!(message = report.summary.as_str(), "worker callback error");
                let global = ctx.global(scope);
                let exception = report
                    .exception
                    .as_ref()
                    .map(|value| v8::Local::new(scope, value));
                dispatch_worker_exception(
                    scope,
                    global,
                    *report,
                    exception,
                    WorkerParentErrorEventKind::ErrorEvent,
                    parent_tx,
                    script_url,
                );
            }
            true
        })
    });
}

/// Create a V8 ScriptOrigin for error reporting.
pub(super) fn create_script_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    url: &str,
) -> v8::ScriptOrigin<'s> {
    create_script_origin_with_kind(scope, url, false)
}

pub(super) fn create_script_origin_with_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    url: &str,
    is_module: bool,
) -> v8::ScriptOrigin<'s> {
    let name = v8::String::new(scope, url).unwrap();
    v8::ScriptOrigin::new(
        scope,
        name.into(),
        0,
        0,
        false,
        -1,
        None,
        false,
        false,
        is_module,
        None,
    )
}
