//! Reporting observers share the native callback residence and browser task
//! scheduler. Reports in the global buffer are immutable serialized snapshots;
//! each observer receives separate application-visible records.

use crate::common_runtime::{
    CallbackRegistrationId, CallbackRegistrationKind, CallbackResidence, CommonRuntimeState,
};
use crate::util::{
    context_host_ptr_from_global_bridge, define_v8_array_data_property, get_private_value,
    set_private_value, throw_type_error, v8_string, v8_string_from_utf16_units,
};
use crate::web_api_interfaces;
use crate::webidl;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject, web_api_object_target};

pub(super) mod records;

const CALLBACK_ID: &str = "__moliReportingCallbackRegistrationId";
const CALLBACK: &str = "__moliReportingObserverCallback";
const CALLBACK_RELEVANT: &str = "__moliReportingObserverCallbackRelevant";
const CALLBACK_INCUMBENT: &str = "__moliReportingObserverCallbackIncumbent";
const TYPES: &str = "__moliReportingObserverTypes";
const BUFFERED: &str = "__moliReportingObserverBuffered";
const PENDING: &str = "__moliReportingObserverPending";
const REPORT_BUFFER: &str = "__moliReportingObserverReportBuffer";
const REPORTS_BY_TYPE: &str = "__moliReportingObserverReportsByType";
const OLDEST_REPORT_INDEX: &str = "__moliReportingObserverOldestReportIndex";
const MAX_REPORTS_PER_TYPE: u32 = 100;
const REPORT_TYPE: &str = "__moliReportingObserverReportType";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ReportingObserver)]
struct ReportingObserverDeclaration<'s> {
    #[webapi(slot = CALLBACK_ID)]
    callback_id: u32,
    #[webapi(slot = CALLBACK)]
    callback: v8::Local<'s, v8::Object>,
    #[webapi(slot = CALLBACK_RELEVANT)]
    relevant: v8::Local<'s, v8::Object>,
    #[webapi(slot = CALLBACK_INCUMBENT)]
    incumbent: v8::Local<'s, v8::Object>,
    #[webapi(slot = TYPES)]
    types: v8::Local<'s, v8::Array>,
    #[webapi(slot = BUFFERED)]
    buffered: bool,
    #[webapi(slot = PENDING, init = "array")]
    pending: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ReportingObserver, enumerable)]
pub(super) struct ReportingObserverPrototypeDeclaration {
    #[webapi(method, length = 0, callback = disconnect)]
    disconnect: (),
    #[webapi(method, length = 0, callback = observe)]
    observe: (),
    #[webapi(method, length = 0, callback = take_records)]
    take_records: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "ReportingObserver")]
struct ConstructorArgs {
    #[webidl(required, converter = "callback_function")]
    callback: webidl::WebIdlCallbackFunction,
    #[webidl(index = 1, dictionary)]
    options: ReportingObserverOptions,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "ReportingObserverOptions")]
struct ReportingObserverOptions {
    #[webidl(default = false)]
    buffered: bool,
    #[webidl(converter = "raw")]
    types: Option<webidl::Sequence<webidl::DomString16>>,
}

pub(super) fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "ReportingObserver requires the new operator.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    let Some(common) = CommonRuntimeState::from_scope(scope) else {
        return;
    };
    let Some(residence) = common.callbacks.register(
        scope,
        args.this(),
        parsed.callback,
        CallbackRegistrationKind::ReportingObserver,
    ) else {
        return;
    };
    let (id, callback, relevant, incumbent) = residence.into_parts();
    let id = id.as_u32();
    let types = v8::Array::new(scope, 0);
    for value in parsed.options.types.into_iter().flat_map(|types| types.0) {
        let value =
            v8_string_from_utf16_units(scope, &value.0).expect("report type should allocate");
        append(scope, types, value.into());
    }
    ReportingObserverDeclaration::new(
        id,
        callback,
        relevant,
        incumbent,
        types,
        parsed.options.buffered,
    )
    .initialize(scope, args.this())
    .expect("ReportingObserver state should initialize");
    rv.set(args.this().into());
}

fn observe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let observer = receiver(scope, args.this());
    let Some(context) = observer.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(common) = CommonRuntimeState::from_scope(scope) else {
        return;
    };
    let Some(id) = callback_id(scope, observer) else {
        return;
    };
    if !common.callbacks.activate_observer(
        scope,
        id,
        observer,
        CallbackRegistrationKind::ReportingObserver,
    ) {
        return;
    }
    if !get_private_value(scope, observer, BUFFERED).is_some_and(|value| value.is_true()) {
        return;
    }
    let buffered = v8::Boolean::new(scope, false);
    set_private_value(scope, observer, BUFFERED, buffered.into());
    let Some(buffer) = report_buffer(scope) else {
        return;
    };
    let reports = buffer.as_array(scope);
    for index in 0..reports.length() {
        let report = reports
            .get_index(scope, index)
            .expect("dense report buffer");
        let data = v8::Array::new_with_elements(scope, &[observer.into(), report]);
        queue_task(scope, add_buffered_report, data.into());
    }
}

fn disconnect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let observer = receiver(scope, args.this());
    let Some(context) = observer.get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some(common) = CommonRuntimeState::from_scope(scope)
        && let Some(id) = callback_id(scope, observer)
    {
        common.callbacks.deactivate_observer(
            scope,
            id,
            observer,
            CallbackRegistrationKind::ReportingObserver,
        );
    }
}

fn take_records<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let observer = receiver(scope, args.this());
    let records = pending(scope, observer);
    let result = expose_reports(scope, records);
    let next = v8::Array::new(scope, 0);
    set_private_value(scope, observer, PENDING, next.into());
    rv.set(result.into());
}

/// Called by native report producers in the protected Window/Worker realm.
/// There is no author-callable report injection surface.
pub(crate) fn notify_report(
    scope: &mut v8::PinScope<'_, '_>,
    report_type: &str,
    url: &str,
    body: serde_json::Value,
) {
    let report = crate::util::new_null_prototype_object(scope);
    records::initialize_snapshot(scope, report, url, &body);
    let kind = v8_string(scope, report_type).expect("report type should allocate");
    set_private_value(scope, report, REPORT_TYPE, kind.into());
    for observer in registered(scope) {
        add_report(scope, observer, report);
    }

    buffer_report(scope, kind, report);
}

fn add_buffered_report<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let data = v8::Local::<v8::Array>::try_from(args.data()).expect("buffered report task data");
    let observer = v8::Local::<v8::Object>::try_from(data.get_index(scope, 0).unwrap()).unwrap();
    let report = v8::Local::<v8::Object>::try_from(data.get_index(scope, 1).unwrap()).unwrap();
    if callback_current(scope, observer) {
        add_report(scope, observer, report);
    }
}

fn add_report<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observer: v8::Local<'s, v8::Object>,
    report: v8::Local<'s, v8::Object>,
) {
    if !callback_current(scope, observer) {
        return;
    }
    let kind = get_private_value(scope, report, REPORT_TYPE).expect("internal report type");
    let types = slot_array(scope, observer, TYPES);
    if types.length() > 0
        && !(0..types.length()).any(|index| {
            types
                .get_index(scope, index)
                .is_some_and(|value| value.strict_equals(kind))
        })
    {
        return;
    }
    let queue = pending(scope, observer);
    append(scope, queue, report.into());
    if queue.length() == 1 {
        let observers = registered(scope)
            .into_iter()
            .map(Into::into)
            .collect::<Vec<_>>();
        let notify_list = v8::Array::new_with_elements(scope, &observers);
        queue_task(scope, invoke_observers, notify_list.into());
    }
}

fn invoke_observers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let list = v8::Local::<v8::Array>::try_from(args.data()).expect("observer notify list");
    for index in 0..list.length() {
        let observer =
            v8::Local::<v8::Object>::try_from(list.get_index(scope, index).unwrap()).unwrap();
        if !callback_current(scope, observer) {
            continue;
        }
        let reports = pending(scope, observer);
        if reports.length() == 0 {
            continue;
        }
        let next = v8::Array::new(scope, 0);
        set_private_value(scope, observer, PENDING, next.into());
        let callback = slot_object(scope, observer, CALLBACK);
        let relevant = slot_object(scope, observer, CALLBACK_RELEVANT);
        let incumbent = slot_object(scope, observer, CALLBACK_INCUMBENT);
        let residence = CallbackResidence::from_parts(
            callback_id(scope, observer).expect("reporting callback identity"),
            callback,
            relevant,
            incumbent,
        );
        let Some(common) = CommonRuntimeState::from_scope(scope) else {
            continue;
        };
        let Some(callback) = common.callbacks.prepare(
            scope,
            observer,
            CallbackRegistrationKind::ReportingObserver,
            residence,
        ) else {
            continue;
        };
        let exposed = {
            let context = callback.relevant_context(scope);
            let scope = &mut v8::ContextScope::new(scope, context);
            expose_reports(scope, reports)
        };
        callback.invoke_and_report(
            scope,
            "reportingobserver",
            "ReportingObserver callback",
            observer.into(),
            &[exposed.into(), observer.into()],
        );
        if !crate::worker::perform_callback_cleanup_checkpoint_if_worker(scope)
            && let Err(error) =
                crate::script_vm::ScriptVm::perform_microtask_checkpoints(scope, None)
        {
            tracing::warn!(%error, "ReportingObserver callback cleanup failed");
            return;
        }
    }
}

fn registered<'s>(scope: &mut v8::PinScope<'s, '_>) -> Vec<v8::Local<'s, v8::Object>> {
    let context = scope.get_current_context();
    CommonRuntimeState::from_scope(scope)
        .map(|common| {
            common.callbacks.active_observers(
                scope,
                context,
                CallbackRegistrationKind::ReportingObserver,
            )
        })
        .unwrap_or_default()
}

fn callback_current<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observer: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(common) = CommonRuntimeState::from_scope(scope) else {
        return false;
    };
    callback_id(scope, observer).is_some_and(|id| {
        common.callbacks.is_current(
            scope,
            id,
            observer,
            CallbackRegistrationKind::ReportingObserver,
        )
    })
}

fn queue_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    data: v8::Local<'s, v8::Value>,
) {
    let callback = v8::Function::builder(callback)
        .data(data)
        .build(scope)
        .expect("reporting task should allocate");
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        unsafe { &mut *host_ptr }.queue_networking_task(scope, callback);
    } else {
        let _ = crate::worker::queue_worker_networking_task(scope, callback);
    }
}

fn receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    web_api_object_target(scope, receiver).expect("generated receiver validation precedes callback")
}

fn callback_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observer: v8::Local<'s, v8::Object>,
) -> Option<CallbackRegistrationId> {
    let value = get_private_value(scope, observer, CALLBACK_ID)?;
    CallbackRegistrationId::from_number(value.number_value(scope)?)
}

fn slot_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> v8::Local<'s, v8::Object> {
    v8::Local::<v8::Object>::try_from(
        get_private_value(scope, object, slot).expect("observer object slot"),
    )
    .expect("observer slot is an object")
}

fn slot_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> v8::Local<'s, v8::Array> {
    v8::Local::<v8::Array>::try_from(
        get_private_value(scope, object, slot).expect("observer array slot"),
    )
    .expect("observer slot is an array")
}

fn pending<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observer: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Array> {
    slot_array(scope, observer, PENDING)
}

fn expose_reports<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    records: v8::Local<'s, v8::Array>,
) -> v8::Local<'s, v8::Array> {
    let reports = v8::Array::new(scope, 0);
    for index in 0..records.length() {
        let report = v8::Local::<v8::Object>::try_from(
            records.get_index(scope, index).expect("dense report queue"),
        )
        .expect("internal report is an object");
        let exposed = records::expose(scope, report);
        append(scope, reports, exposed.into());
    }
    reports
}

fn report_buffer<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Set>> {
    let global = scope.get_current_context().global(scope);
    get_private_value(scope, global, REPORT_BUFFER)
        .map(|value| v8::Local::<v8::Set>::try_from(value).expect("ordered report buffer"))
}

fn buffer_report<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: v8::Local<'s, v8::String>,
    report: v8::Local<'s, v8::Object>,
) {
    let buffer = report_buffer(scope).unwrap_or_else(|| {
        let buffer = v8::Set::new(scope);
        let by_type = v8::Map::new(scope);
        set_private_value(scope, buffer.into(), REPORTS_BY_TYPE, by_type.into());
        let global = scope.get_current_context().global(scope);
        set_private_value(scope, global, REPORT_BUFFER, buffer.into());
        buffer
    });
    let by_type = get_private_value(scope, buffer.into(), REPORTS_BY_TYPE)
        .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
        .expect("report queues by type");
    let queue = by_type
        .get(scope, kind.into())
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .unwrap_or_else(|| {
            let queue = v8::Array::new(scope, 0);
            by_type
                .set(scope, kind.into(), queue.into())
                .expect("report queue should initialize");
            queue
        });

    // The per-type ring identifies the oldest report to evict. The ordered
    // set keeps generation order across types and owns the same snapshots.
    if queue.length() < MAX_REPORTS_PER_TYPE {
        append(scope, queue, report.into());
    } else {
        let index = get_private_value(scope, queue.into(), OLDEST_REPORT_INDEX)
            .and_then(|value| value.uint32_value(scope))
            .unwrap_or_default();
        let oldest = queue.get_index(scope, index).expect("dense report queue");
        assert_eq!(buffer.delete(scope, oldest), Some(true));
        assert_eq!(
            define_v8_array_data_property(scope, queue, index, report.into()),
            Some(())
        );
        let next = v8::Integer::new_from_unsigned(scope, (index + 1) % MAX_REPORTS_PER_TYPE);
        set_private_value(scope, queue.into(), OLDEST_REPORT_INDEX, next.into());
    }
    buffer
        .add(scope, report.into())
        .expect("report should be buffered");
}

fn append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    value: v8::Local<'s, v8::Value>,
) {
    assert_eq!(
        define_v8_array_data_property(scope, array, array.length(), value),
        Some(())
    );
}
