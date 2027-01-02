//! Global initialization and constructors for dedicated, shared and service workers.

use super::*;

// WebIDL [Global]: only the members of DedicatedWorkerGlobalScope,
// SharedWorkerGlobalScope or ServiceWorkerGlobalScope themselves live on the
// global object. WorkerGlobalScope and its WindowOrWorkerGlobalScope mixin
// put theirs on WorkerGlobalScope.prototype, where every member checks that
// its receiver is this realm's global.

#[derive(WebApiObject)]
#[webapi(plain)]
struct WorkerGlobalBootstrapPropertiesDeclaration<'scope> {
    #[webapi(data_property = "globalThis")]
    global_this: v8::Local<'scope, v8::Object>,
}

const WORKER_GLOBAL_NAME_SLOT: &str = "__moliWorkerGlobalName";

#[derive(WebApiObject)]
#[webapi(plain)]
struct WorkerGlobalNameStateDeclaration {
    #[webapi(slot = WORKER_GLOBAL_NAME_SLOT)]
    name: String,
}

/// `[Replaceable] readonly attribute DOMString name` of
/// DedicatedWorkerGlobalScope and SharedWorkerGlobalScope: an own accessor of
/// the global whose setter defines an own data property.
#[derive(Default, WebApiObject)]
#[webapi(
    fragment,
    enumerable,
    receiver = crate::context_bootstrap::is_current_realm_global_receiver
)]
struct WorkerGlobalNameAccessorDeclaration {
    #[webapi(
        accessor_property,
        getter = worker_global_name_getter,
        setter = worker_global_name_setter
    )]
    name: (),
}

#[derive(Default, WebApiObject)]
#[webapi(fragment, enumerable)]
struct WorkerGlobalCloseDeclaration {
    #[webapi(method, callback = worker_close_callback, length = 0)]
    close: (),
}

#[derive(Default, WebApiObject)]
#[webapi(
    fragment,
    enumerable,
    receiver = crate::context_bootstrap::is_current_realm_global_receiver
)]
struct WorkerGlobalScopePrototypeMembersDeclaration {
    #[webapi(accessor_property = "self", getter = worker_global_self_getter)]
    self_: (),
    #[webapi(method = "importScripts", callback = worker_import_scripts_callback, length = 0)]
    import_scripts: (),
    #[webapi(
        accessor_property = "isSecureContext",
        getter = worker_global_is_secure_context_getter
    )]
    is_secure_context: (),
    #[webapi(
        accessor_property = "crossOriginIsolated",
        getter = worker_global_cross_origin_isolated_getter
    )]
    cross_origin_isolated: (),
    #[webapi(
        accessor_property = "trustedTypes",
        getter = crate::context_bootstrap::trusted_types_factory_getter
    )]
    trusted_types: (),
    #[webapi(method = "reportError", callback = worker_report_error_callback, length = 1)]
    report_error: (),
    #[webapi(
        method = "structuredClone",
        callback = worker_structured_clone_callback,
        length = 1
    )]
    structured_clone: (),
    #[webapi(method, callback = worker_fetch_callback, length = 1, returns_promise)]
    fetch: (),
    #[webapi(
        method = "createImageBitmap",
        callback = worker_create_image_bitmap_callback,
        length = 1,
        returns_promise
    )]
    create_image_bitmap: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct WorkerGlobalScopeConstructorGlobalDeclaration<'scope> {
    #[webapi(data_property = "WorkerGlobalScope")]
    constructor: v8::Local<'scope, v8::Function>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct DedicatedWorkerGlobalScopeConstructorGlobalDeclaration<'scope> {
    #[webapi(data_property = "DedicatedWorkerGlobalScope")]
    constructor: v8::Local<'scope, v8::Function>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct SharedWorkerGlobalScopeConstructorGlobalDeclaration<'scope> {
    #[webapi(data_property = "SharedWorkerGlobalScope")]
    constructor: v8::Local<'scope, v8::Function>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ServiceWorkerGlobalScopeConstructorGlobalDeclaration<'scope> {
    #[webapi(data_property = "ServiceWorkerGlobalScope")]
    constructor: v8::Local<'scope, v8::Function>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct WorkerScopePrototypeConstructorDeclaration<'scope> {
    #[webapi(data_property = "constructor")]
    constructor: v8::Local<'scope, v8::Function>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct WorkerPrototypeTagDeclaration {
    #[webapi(to_string_tag, readonly)]
    tag: &'static str,
}

/// Install the `DedicatedWorkerGlobalScope` APIs on the given V8 global object.
///
/// Install the weak native owner binding before exposing callbacks. The Worker
/// runtime owns `state`; retaining its V8 Context must not extend that lifetime.
pub(in crate::worker) fn install_worker_global_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state: Rc<RefCell<WorkerGlobalState>>,
    worker_templates: Option<&PreparedWorkerGlobalScopeTemplates>,
) -> Result<()> {
    crate::common_runtime::CommonRuntimeBinding::install_worker(
        scope.get_current_context(),
        &state,
    );
    let global_kind = state.borrow().global_kind.clone();

    let (secure_context, cross_origin_isolated) = {
        let state = state.borrow();
        (state.secure_context, state.cross_origin_isolated())
    };
    WorkerGlobalBootstrapPropertiesDeclaration::new(global)
        .initialize(scope, global)
        .map_err(|error| {
            anyhow!("failed to initialize worker global bootstrap properties: {error}")
        })?;
    install_worker_global_scope_constructors(scope, global, &global_kind, worker_templates)?;
    let worker_prototype = global_constructor_prototype(scope, "WorkerGlobalScope")
        .ok_or_else(|| anyhow!("WorkerGlobalScope prototype missing"))?;
    let (_, realm_kind) = worker_global_scope_interface(&global_kind);
    crate::context_bootstrap::install_worker_lazy_exposed_interfaces(
        scope,
        global,
        realm_kind,
        secure_context,
    )?;
    if secure_context {
        crate::context_bootstrap::install_worker_caches_accessor(scope, worker_prototype)?;
    }
    crate::context_bootstrap::install_trusted_types_runtime_state(scope, global)?;
    // V8 bypasses the callback for primitive strings unless this fast path is disabled.
    let has_string_code_generation_policy = {
        let state = state.borrow();
        !state.script_csp.enforce.is_empty() || !state.script_csp.report_only.is_empty()
    };
    if has_string_code_generation_policy {
        scope
            .get_current_context()
            .set_allow_generation_from_strings(false);
    }
    crate::context_bootstrap::install_webassembly_runtime_state(scope, global)?;
    if matches!(
        global_kind,
        crate::worker::thread::WorkerGlobalKind::Service { .. }
    ) {
        install_service_worker_extendable_event_constructors(scope, global)?;
    }
    crate::context_bootstrap::initialize_worker_performance_realm_state(
        scope,
        global,
        cross_origin_isolated,
    )?;
    let subtle_crypto_available = secure_context;
    crate::context_bootstrap::initialize_worker_crypto_realm_state(
        scope,
        global,
        subtle_crypto_available,
    )?;
    let identity = state
        .borrow()
        .loader
        .request_client()
        .browser_identity()
        .clone();
    crate::context_bootstrap::install_worker_navigator_runtime_state(
        scope,
        global,
        worker_prototype,
        secure_context,
        &identity,
    )?;
    if secure_context {
        crate::webidl_iterator::install_webidl_collection_iterator_intrinsics(scope, global)?;
    }
    crate::context_bootstrap::install_worker_indexed_db_runtime_state(scope)?;
    crate::context_bootstrap::install_worker_base64_runtime_state(scope, worker_prototype)?;
    initialize_simple_event_target(scope, global);

    let script_url = state.borrow().current_script_url.clone();
    let origin = state
        .borrow()
        .request_origin()
        .ascii_serialization()
        .to_owned();
    WorkerGlobalOriginDeclaration::new(origin)
        .initialize(scope, global)
        .map_err(|error| anyhow!("failed to initialize worker global origin: {error}"))?;
    crate::scheduling::WorkerSchedulerProperty::default()
        .initialize(scope, worker_prototype)
        .map_err(|error| anyhow!("failed to initialize worker scheduler: {error}"))?;
    WorkerGlobalOriginPrototypeDeclaration::default()
        .initialize(scope, worker_prototype)
        .map_err(|error| anyhow!("failed to initialize WorkerGlobalScope origin: {error}"))?;
    if let Some(script_url) = script_url {
        crate::context_bootstrap::install_worker_location_runtime_state(
            scope,
            global,
            worker_prototype,
            &script_url,
        )?;
        crate::context_bootstrap::install_worker_script_url_runtime_state(
            scope,
            global,
            &script_url,
        )?;
    }

    match &global_kind {
        crate::worker::thread::WorkerGlobalKind::Dedicated { name } => {
            install_worker_global_name(scope, global, name)?;
            WorkerGlobalCloseDeclaration::default()
                .initialize(scope, global)
                .map_err(|error| anyhow!("failed to initialize worker close(): {error}"))?;
            DedicatedWorkerGlobalPostMessageDeclaration::default()
                .initialize(scope, global)
                .map_err(|error| anyhow!("failed to initialize worker postMessage: {error}"))?;
            DedicatedWorkerAnimationFrameOperationsDeclaration::default()
                .initialize(scope, global)
                .map_err(|error| {
                    anyhow!("failed to initialize worker animation frames: {error}")
                })?;
        }
        crate::worker::thread::WorkerGlobalKind::Shared { name, .. } => {
            install_worker_global_name(scope, global, name)?;
            WorkerGlobalCloseDeclaration::default()
                .initialize(scope, global)
                .map_err(|error| anyhow!("failed to initialize worker close(): {error}"))?;
        }
        crate::worker::thread::WorkerGlobalKind::Service {
            registration_id,
            version_id,
            scope_url,
        } => {
            install_service_worker_global_runtime(
                scope,
                global,
                *registration_id,
                *version_id,
                scope_url,
            )?;
        }
    }

    WorkerGlobalScopePrototypeMembersDeclaration::default()
        .initialize(scope, worker_prototype)
        .map_err(|error| anyhow!("failed to initialize WorkerGlobalScope members: {error}"))?;

    install_worker_global_event_handler_accessors(scope, global, worker_prototype, &global_kind)?;

    // console
    install_console(scope, global)?;

    WorkerGlobalTimerOperationsDeclaration::default()
        .initialize(scope, worker_prototype)
        .map_err(|error| anyhow!("failed to initialize worker timers: {error}"))?;

    crate::context_bootstrap::exposed_interfaces::capture_eager_intrinsic_interfaces(
        scope, global, realm_kind,
    )?;
    Ok(())
}

fn install_worker_global_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    name: &str,
) -> Result<()> {
    WorkerGlobalNameStateDeclaration::new(name.to_owned())
        .initialize(scope, global)
        .map_err(|error| anyhow!("failed to store the worker global `name`: {error}"))?;
    WorkerGlobalNameAccessorDeclaration::default()
        .initialize(scope, global)
        .map_err(|error| anyhow!("failed to initialize worker global `name`: {error}"))
}

fn worker_global_name_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let name = get_private_value(scope, args.this(), WORKER_GLOBAL_NAME_SLOT)
        .unwrap_or_else(|| v8::String::empty(scope).into());
    rv.set(name);
}

fn worker_global_name_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    // WebIDL [Replaceable]: CreateDataPropertyOrThrow(this, "name", V)
    // without converting V or changing the value the getter reports.
    match args.this().define_own_property(
        scope,
        v8str(scope, "name").into(),
        args.get(0),
        v8::PropertyAttribute::NONE,
    ) {
        Some(true) => {}
        Some(false) => throw_type_error(scope, "Cannot redefine the worker global `name`"),
        None => {}
    }
}

fn worker_global_self_getter<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set(args.this().into());
}

fn worker_global_is_secure_context_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let secure_context = get_worker_state(scope).is_some_and(|state| state.borrow().secure_context);
    rv.set_bool(secure_context);
}

fn worker_global_cross_origin_isolated_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let isolated =
        get_worker_state(scope).is_some_and(|state| state.borrow().cross_origin_isolated());
    rv.set_bool(isolated);
}

/// HTML `reportError(e)`: report the exception `e` for this global,
/// as an uncaught exception would be, without throwing.
fn worker_report_error_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    if args.length() < 1 {
        webidl::throw_error(
            scope,
            &webidl::WebIdlError::missing_required(webidl::Context::argument(
                "WorkerGlobalScope.reportError",
                1,
            )),
        );
        return;
    }
    let exception = args.get(0);
    let message = v8::Exception::create_message(scope, exception);
    let report = crate::exception_reporting::build_exception_report_without_stack(
        scope,
        Some(exception),
        Some(message),
    );
    let _ = crate::worker::dispatch_current_worker_callback_exception(scope, report);
}

fn worker_create_image_bitmap_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        rv.set_undefined();
        return;
    };
    let promise = resolver.get_promise(scope);
    let source = args.get(0).try_cast::<v8::Object>();
    if let Ok(source) = source
        && let Some(blob) = crate::blob::blob_data_from_object(scope, source)
    {
        crate::context_bootstrap::canvas::create_image_bitmap_from_blob(scope, resolver, blob);
    } else if let Ok(source) = source
        && moli_webapi::interfaces::ImageBitmap::is_instance(scope, source)
        && let Some(bitmap) = moli_webapi::image_bitmap::snapshot_image_bitmap(scope, source)
    {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, bitmap.into());
    } else {
        let reason = worker_dom_exception_value(
            scope,
            "The source image could not be decoded.",
            "InvalidStateError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
    }
    rv.set(promise.into());
}

pub(in crate::worker) struct PreparedWorkerGlobalScopeTemplates {
    event_target: v8::Global<v8::FunctionTemplate>,
    worker: v8::Global<v8::FunctionTemplate>,
    specific_worker: v8::Global<v8::FunctionTemplate>,
}

impl PreparedWorkerGlobalScopeTemplates {
    pub(in crate::worker) fn global_template<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_, ()>,
    ) -> v8::Local<'s, v8::ObjectTemplate> {
        v8::Local::new(scope, &self.specific_worker).instance_template(scope)
    }
}

fn worker_global_scope_interface(
    global_kind: &crate::worker::thread::WorkerGlobalKind,
) -> (
    &'static str,
    crate::context_bootstrap::exposed_interfaces::RealmKind,
) {
    use crate::context_bootstrap::exposed_interfaces::RealmKind;
    match global_kind {
        crate::worker::thread::WorkerGlobalKind::Dedicated { .. } => {
            ("DedicatedWorkerGlobalScope", RealmKind::DedicatedWorker)
        }
        crate::worker::thread::WorkerGlobalKind::Shared { .. } => {
            ("SharedWorkerGlobalScope", RealmKind::SharedWorker)
        }
        crate::worker::thread::WorkerGlobalKind::Service { .. } => {
            ("ServiceWorkerGlobalScope", RealmKind::ServiceWorker)
        }
    }
}

pub(in crate::worker) fn prepare_worker_global_scope_templates<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    global_kind: &crate::worker::thread::WorkerGlobalKind,
) -> Result<PreparedWorkerGlobalScopeTemplates> {
    let (interface, realm_kind) = worker_global_scope_interface(global_kind);
    let event_target =
        crate::context_bootstrap::prepare_worker_event_target_template(scope, realm_kind)?;
    // Every object in a [Global] object's prototype chain has an immutable
    // prototype. Install the inherited templates before creating the context.
    event_target.prototype_template(scope).set_immutable_proto();

    let worker = worker_global_scope_template(scope, "WorkerGlobalScope");
    worker.inherit(event_target);
    moli_webapi_declare::register_web_api_constructor(
        scope,
        web_api_interfaces::WorkerGlobalScope::DESCRIPTOR,
        moli_webapi_declare::WebApiConstructor::Canonical(worker),
    )?;
    font_loading::install_worker_font_source_template(scope, worker);
    let specific_worker = worker_global_scope_template(scope, interface);
    specific_worker.inherit(worker);
    let descriptor = web_api_interfaces::descriptor(interface)
        .expect("worker globals must have a declared Web IDL interface");
    moli_webapi_declare::register_web_api_constructor(
        scope,
        descriptor,
        moli_webapi_declare::WebApiConstructor::Canonical(specific_worker),
    )?;
    specific_worker
        .instance_template(scope)
        .set_immutable_proto();

    Ok(PreparedWorkerGlobalScopeTemplates {
        event_target: v8::Global::new(scope, event_target),
        worker: v8::Global::new(scope, worker),
        specific_worker: v8::Global::new(scope, specific_worker),
    })
}

fn worker_global_scope_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    name: &'static str,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let template =
        v8::FunctionTemplate::builder(worker_global_scope_constructor_callback).build(scope);
    template.set_class_name(v8str(scope, name));
    template.prototype_template(scope).set_immutable_proto();
    template
}

fn install_worker_global_scope_constructors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    global_kind: &crate::worker::thread::WorkerGlobalKind,
    worker_templates: Option<&PreparedWorkerGlobalScopeTemplates>,
) -> Result<()> {
    let (interface, _) = worker_global_scope_interface(global_kind);
    web_api_interfaces::initialize(scope, global, interface)?;
    let templates = worker_templates.ok_or_else(|| {
        anyhow!("worker global scope templates were not prepared before context creation")
    })?;
    let event_target_template = v8::Local::new(scope, &templates.event_target);
    let event_target_ctor = event_target_template
        .get_function(scope)
        .ok_or_else(|| anyhow!("failed to instantiate worker EventTarget constructor"))?;
    let worker_template = v8::Local::new(scope, &templates.worker);
    let worker_ctor = worker_template
        .get_function(scope)
        .ok_or_else(|| anyhow!("failed to instantiate WorkerGlobalScope constructor"))?;
    worker_ctor
        .set_prototype(scope, event_target_ctor.into())
        .unwrap_or(false)
        .then_some(())
        .ok_or_else(|| anyhow!("failed to inherit worker EventTarget constructor"))?;
    let worker_proto = constructor_prototype(scope, worker_ctor, "WorkerGlobalScope")?;
    set_worker_to_string_tag(scope, worker_proto, "WorkerGlobalScope");
    WorkerGlobalScopeConstructorGlobalDeclaration::new(worker_ctor)
        .initialize(scope, global)
        .map_err(|error| anyhow!("failed to initialize WorkerGlobalScope global: {error}"))?;

    let specific_template = v8::Local::new(scope, &templates.specific_worker);
    let specific_ctor = specific_template
        .get_function(scope)
        .ok_or_else(|| anyhow!("failed to instantiate {interface} constructor"))?;
    specific_ctor
        .set_prototype(scope, worker_ctor.into())
        .unwrap_or(false)
        .then_some(())
        .ok_or_else(|| anyhow!("failed to inherit {interface} constructor"))?;
    let specific_proto = constructor_prototype(scope, specific_ctor, interface)?;
    set_worker_to_string_tag(scope, specific_proto, interface);
    match global_kind {
        crate::worker::thread::WorkerGlobalKind::Dedicated { .. } => {
            DedicatedWorkerGlobalScopeConstructorGlobalDeclaration::new(specific_ctor)
                .initialize(scope, global)?;
        }
        crate::worker::thread::WorkerGlobalKind::Shared { .. } => {
            SharedWorkerGlobalScopeConstructorGlobalDeclaration::new(specific_ctor)
                .initialize(scope, global)?;
        }
        crate::worker::thread::WorkerGlobalKind::Service { .. } => {
            ServiceWorkerGlobalScopeConstructorGlobalDeclaration::new(specific_ctor)
                .initialize(scope, global)?;
            ensure_worker_interface_constructor(scope, "NavigationPreloadManager")?;
        }
    }
    if !global
        .get_prototype(scope)
        .is_some_and(|prototype| prototype.strict_equals(specific_proto.into()))
    {
        return Err(anyhow!(
            "worker global template did not install {interface}.prototype"
        ));
    }
    Ok(())
}

pub(super) fn ensure_worker_interface_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &'static str,
) -> Result<()> {
    let global = scope.get_current_context().global(scope);
    if global
        .get(scope, v8str(scope, name).into())
        .is_some_and(|value| !value.is_undefined())
    {
        return Ok(());
    }
    let constructor = worker_scope_constructor(scope, name)?;
    let prototype = constructor_prototype(scope, constructor, name)?;
    set_worker_to_string_tag(scope, prototype, name);
    set_prop(scope, global, name, constructor.into())
}

fn worker_scope_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &'static str,
) -> Result<v8::Local<'s, v8::Function>> {
    let constructor = v8::Function::builder(worker_global_scope_constructor_callback)
        .build(scope)
        .ok_or_else(|| anyhow!("failed to build {name} constructor"))?;
    constructor.set_name(v8str(scope, name));
    Ok(constructor)
}

pub(super) fn constructor_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'s, v8::Function>,
    name: &'static str,
) -> Result<v8::Local<'s, v8::Object>> {
    let prototype_key = v8str(scope, "prototype");
    let prototype = constructor
        .get(scope, prototype_key.into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .ok_or_else(|| anyhow!("{name} constructor prototype missing"))?;
    WorkerScopePrototypeConstructorDeclaration::new(constructor)
        .initialize(scope, prototype)
        .map_err(|error| anyhow!("failed to initialize {name}.prototype.constructor: {error}"))?;
    Ok(prototype)
}

pub(super) fn set_worker_to_string_tag<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::Object>,
    tag: &'static str,
) {
    let _ = WorkerPrototypeTagDeclaration::new(tag).initialize(scope, prototype);
}

fn worker_global_scope_constructor_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    throw_type_error(scope, "Illegal constructor.");
}

fn set_prop(
    scope: &mut v8::PinScope<'_, '_>,
    obj: v8::Local<'_, v8::Object>,
    name: &str,
    value: v8::Local<'_, v8::Value>,
) -> Result<()> {
    let key =
        v8_string(scope, name).ok_or_else(|| anyhow!("failed to allocate worker key `{name}`"))?;
    obj.define_own_property(scope, key.into(), value, v8::PropertyAttribute::DONT_ENUM)
        .unwrap_or(false)
        .then_some(())
        .ok_or_else(|| anyhow!("failed to set worker global `{name}`"))
}
