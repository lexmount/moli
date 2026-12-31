//! Window-owned context data for the Crash Reporting API.

use super::throw_dom_exception_value;
use crate::{
    native_bridge::{
        PageScriptHost, WindowExecutionContextBinding, WindowExecutionContextIdentity,
    },
    util::{
        context_host_ptr_from_context_slot, get_private_object, set_private_value,
        v8_string_from_utf16_units,
    },
    web_api_interfaces, webidl,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, WebApiObject};

const CONTEXT: &str = "__moliCrashReportContext";
const ENTRIES: &str = "__moliCrashReportEntries";
const MAX_LENGTH: u64 = 5 * 1024 * 1024;

// The task queue carries only the Window identity. The resolver and the latest
// serialized snapshot stay with the host until it retires that exact realm.
pub(crate) struct CrashReportBuffer {
    pending: Option<PendingInitialization>,
    length: usize,
    pub(crate) bytes: Vec<u8>,
}

struct PendingInitialization {
    realm: WindowExecutionContextBinding,
    resolver: v8::Global<v8::PromiseResolver>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CrashReportContext)]
struct CrashReportContext {
    #[webapi(slot = ENTRIES, init = "null_object")]
    entries: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CrashReportContext, signature, enumerable)]
pub(super) struct CrashReportPrototype {
    #[webapi(method, length = 1, returns_promise, resolved_callback = initialize)]
    initialize: (),
    #[webapi(method, length = 2, resolved_callback = set)]
    set: (),
    #[webapi(method, length = 1, resolved_callback = delete)]
    delete: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CrashReportContext.initialize")]
struct InitializeArgs {
    #[webidl(required, converter = "unsigned_long_long")]
    length: u64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CrashReportContext.set")]
struct SetArgs {
    #[webidl(required, converter = "dom_string16")]
    key: Vec<u16>,
    #[webidl(required, converter = "dom_string16")]
    value: Vec<u16>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CrashReportContext.delete")]
struct DeleteArgs {
    #[webidl(required, converter = "dom_string16")]
    key: Vec<u16>,
}

fn active_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Context>> {
    let realm = object.get_creation_context(scope)?;
    let host = unsafe { &*context_host_ptr_from_context_slot(realm)? };
    let identity = host.window_execution_context_identity_for_v8_context(scope, realm)?;
    let document = host.window_document_handle_for_dispatch_scope(identity.dispatch_scope())?;
    host.document_is_fully_active(document).then_some(realm)
}

pub(super) fn window_crash_report_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(realm) = active_realm(scope, args.this()) else {
        rv.set_null();
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    let window = realm.global(scope);
    let report = get_private_object(scope, window, CONTEXT).unwrap_or_else(|| {
        let report = CrashReportContext::new()
            .bind(scope)
            .expect("bind CrashReportContext");
        set_private_value(scope, window, CONTEXT, report.into());
        report
    });
    rv.set(report.into());
}

struct ReportOwner<'s> {
    host: *mut PageScriptHost,
    identity: WindowExecutionContextIdentity,
    realm: v8::Local<'s, v8::Context>,
}

fn owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    report: v8::Local<'s, v8::Object>,
) -> Option<ReportOwner<'s>> {
    let realm = active_realm(scope, report)?;
    let host = context_host_ptr_from_context_slot(realm)?;
    let identity =
        unsafe { &*host }.window_execution_context_identity_for_v8_context(scope, realm)?;
    Some(ReportOwner {
        host,
        identity,
        realm,
    })
}

fn invalid_state(scope: &mut v8::PinScope<'_, '_>) {
    throw_dom_exception_value(
        scope,
        "The crash report context is not available.",
        "InvalidStateError",
    );
}

fn initialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(InitializeArgs { length }) = webidl::parse_args(scope, &args) else {
        return;
    };
    let Some(ReportOwner {
        host: host_ptr,
        identity,
        realm,
    }) = owner(scope, instance.target())
    else {
        return invalid_state(scope);
    };
    let host = unsafe { &*host_ptr };
    if host.crash_reports.contains_key(&identity.realm_token()) {
        return invalid_state(scope);
    }
    if length > MAX_LENGTH {
        throw_dom_exception_value(
            scope,
            "Crash report buffers cannot exceed 5 MiB.",
            "NotAllowedError",
        );
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let Some(sender) = host.page_dom_manipulation_sender() else {
        return invalid_state(scope);
    };
    if sender.send_crash_report_initialization(identity).is_err() {
        return invalid_state(scope);
    }
    let pending = PendingInitialization {
        realm: WindowExecutionContextBinding::new(
            identity.owner(),
            identity.dispatch_scope(),
            identity.realm_token(),
            v8::Global::new(scope, realm),
        ),
        resolver: v8::Global::new(scope, resolver),
    };
    unsafe { &mut *host_ptr }.crash_reports.insert(
        identity.realm_token(),
        CrashReportBuffer {
            pending: Some(pending),
            length: length as usize,
            bytes: Vec::new(),
        },
    );
    rv.set(resolver.get_promise(scope).into());
}

pub(crate) fn finish_initialization(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    identity: WindowExecutionContextIdentity,
) -> bool {
    let host = unsafe { &mut *host_ptr };
    if !host.window_execution_context_identity_is_current(identity) {
        return false;
    }
    let Some(buffer) = host.crash_reports.get_mut(&identity.realm_token()) else {
        return false;
    };
    let Some(pending) = buffer.pending.take() else {
        return false;
    };
    buffer.bytes = Vec::with_capacity(buffer.length);
    pending
        .realm
        .with_current_scope(scope, host_ptr, |scope, _| {
            let resolver = v8::Local::new(scope, &pending.resolver);
            let undefined = v8::undefined(scope);
            moli_v8_util::js::pending::resolve(scope, resolver, undefined.into()) == Ok(true)
        })
        .unwrap_or(false)
}

fn set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(SetArgs { key, value }) = webidl::parse_args(scope, &args) {
        update(scope, instance.target(), &key, Some(&value));
    }
}

fn delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(DeleteArgs { key }) = webidl::parse_args(scope, &args) {
        update(scope, instance.target(), &key, None);
    }
}

fn too_large(scope: &mut v8::PinScope<'_, '_>) {
    throw_dom_exception_value(
        scope,
        "The crash report buffer is too small.",
        "NotAllowedError",
    );
}

fn update<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    report: v8::Local<'s, v8::Object>,
    key: &[u16],
    value: Option<&[u16]>,
) {
    let Some(owner) = owner(scope, report) else {
        return invalid_state(scope);
    };
    let Some(buffer) = unsafe { &mut *owner.host }
        .crash_reports
        .get_mut(&owner.identity.realm_token())
        .filter(|buffer| buffer.pending.is_none())
    else {
        return invalid_state(scope);
    };
    // This private, null-prototype dictionary contains only string data
    // properties. JSON serialization never consults author prototypes or hooks.
    let entries = get_private_object(scope, report, ENTRIES).expect("crash report entries");
    // Each UTF-16 unit requires at least one byte in well-formed JSON.
    // A key that cannot fit even with an empty value cannot be present.
    const OVERHEAD: usize = br#"{"":""}"#.len();
    if value.is_some() && key.len() + OVERHEAD > buffer.length {
        return too_large(scope);
    }
    let key = v8_string_from_utf16_units(scope, key).expect("crash report key");
    if let Some(value) = value {
        if key.length() + value.len() + OVERHEAD > buffer.length {
            entries.delete(scope, key.into());
            return too_large(scope);
        }
        let value = v8_string_from_utf16_units(scope, value).expect("crash report value");
        entries.create_data_property(scope, key.into(), value.into());
    } else {
        entries.delete(scope, key.into());
    }
    let Some(json) = v8::json::stringify(scope, entries.into()) else {
        entries.delete(scope, key.into());
        return;
    };
    let size = json.utf8_length(scope);
    if size > buffer.length {
        // The set() algorithm removes the key even on an oversized replacement.
        // Leave the last successfully serialized snapshot untouched.
        if value.is_some() {
            entries.delete(scope, key.into());
            too_large(scope);
        }
        return;
    }
    buffer.bytes.resize(size, 0);
    json.write_utf8_v2(scope, &mut buffer.bytes, v8::WriteFlags::empty(), None);
}
