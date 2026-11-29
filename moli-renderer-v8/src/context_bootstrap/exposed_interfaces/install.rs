use std::rc::Rc;

use anyhow::{Result, anyhow};
use moli_v8_util::install_web_api_intrinsic_resolver;

use super::materialize::{
    exposed_interface_eager_getter, exposed_interface_lazy_getter, resolve_web_api_intrinsic,
};
#[cfg(test)]
use super::metadata::STORAGE_INTERFACE_NAMES;
use super::metadata::{GlobalInstallation, RealmKind, TemplateBuildProfile};
use super::realm_registry::{IntrinsicInterfaceRegistry, RealmInterfaceEntry};
use super::template_registry::ExposedInterfaceTemplateRegistry;
use crate::context_bootstrap::specs::{ConstructorKind, constructor_specs};
use crate::util::{
    constructor_object, constructor_prototype_object, initialize_ecmascript_intrinsic_registry,
    register_ecmascript_intrinsic, registered_ecmascript_constructor,
    registered_ecmascript_prototype, v8str,
};

const LEGACY_WINDOW_INTERFACE_ALIASES: &[(&str, &str)] = &[
    ("SVGMatrix", "DOMMatrix"),
    ("SVGPoint", "DOMPoint"),
    ("webkitAudioContext", "AudioContext"),
    ("WebKitCSSMatrix", "DOMMatrix"),
    ("WebKitMutationObserver", "MutationObserver"),
    ("webkitRTCPeerConnection", "RTCPeerConnection"),
    ("webkitMediaStream", "MediaStream"),
    ("webkitURL", "URL"),
];

pub(in crate::context_bootstrap) fn install_window_exposed_interfaces<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    global_template: v8::Local<'s, v8::ObjectTemplate>,
    registry: &Rc<ExposedInterfaceTemplateRegistry>,
) {
    let mut interfaces = registry
        .metadata_entries()
        .iter()
        .filter(|entry| {
            entry.exposure.contains(RealmKind::Window) && entry.kind != ConstructorKind::WebGpu
        })
        .collect::<Vec<_>>();
    // V8 installs global-template members in reverse order. Submit interface
    // names in ascending order so Window exposes the descending name order
    // independently of how the native constructor tables are assembled.
    interfaces.sort_unstable_by_key(|entry| entry.name);
    for metadata in interfaces {
        // Keep eager and lazy interface names in the same V8 template tier.
        // Bootstrap captures the eager constructor directly from its template.
        let getter = match metadata.installation {
            GlobalInstallation::Eager => {
                v8::LazyDataPropertyConfiguration::new(exposed_interface_eager_getter)
            }
            GlobalInstallation::Lazy => {
                v8::LazyDataPropertyConfiguration::new(exposed_interface_lazy_getter)
            }
            GlobalInstallation::NotExposed | GlobalInstallation::LegacyNoInterfaceObject => {
                continue;
            }
        };
        let data = v8::Integer::new_from_unsigned(scope, metadata.id.callback_data());
        global_template.set_lazy_data_property_with_configuration(
            v8str(scope, metadata.name).into(),
            getter
                .data(data.into())
                .property_attribute(v8::PropertyAttribute::DONT_ENUM)
                .getter_side_effect_type(v8::SideEffectType::HasNoSideEffect),
        );
    }
    for &(alias, interface) in LEGACY_WINDOW_INTERFACE_ALIASES {
        let Some(interface_id) = registry.id_by_name(interface) else {
            continue;
        };
        let data = v8::Integer::new_from_unsigned(scope, interface_id.callback_data());
        global_template.set_lazy_data_property_with_configuration(
            v8str(scope, alias).into(),
            v8::LazyDataPropertyConfiguration::new(exposed_interface_lazy_getter)
                .data(data.into())
                .property_attribute(v8::PropertyAttribute::DONT_ENUM)
                .getter_side_effect_type(v8::SideEffectType::HasNoSideEffect),
        );
    }
}

pub(in crate::context_bootstrap) fn install_worker_exposed_interfaces<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    realm_kind: RealmKind,
    secure_context: bool,
) -> Result<()> {
    let registry = worker_interface_template_registry(scope, realm_kind)?;
    IntrinsicInterfaceRegistry::initialize_for_current_context(scope, registry.len(), realm_kind)?;
    // Factories can run before eager capture, or without it in an embedder.
    // Enable signatures only once they allocate from the registered templates.
    install_web_api_intrinsic_resolver(scope, super::materialize::resolve_worker_instance);
    moli_webapi_declare::enable_web_api_signatures(scope);
    let event = crate::web_api_interfaces::Event::DESCRIPTOR;
    if registry.id_by_name(event.name()).is_some() {
        moli_webapi_declare::register_plain_receiver(
            scope,
            event,
            Some(|scope| {
                super::materialize::IntrinsicInterface::constructor_template(scope, "Event")
                    .map(|_| ())
                    .map_err(|err| moli_webapi_declare::BindError::new(err.to_string()))
            }),
        );
    }
    install_event_runtime(scope);

    for metadata in registry.metadata_entries() {
        if metadata.installation != GlobalInstallation::Lazy
            || metadata.kind == ConstructorKind::WebGpu
            || !metadata.is_exposed(realm_kind, secure_context)
            || !registry.supports_interface(metadata.id)
        {
            continue;
        }
        install_lazy_global(
            scope,
            global,
            metadata.name,
            metadata.id.callback_data(),
            v8::LazyDataPropertyConfiguration::new(exposed_interface_lazy_getter),
        )?;
    }
    install_lazy_global(
        scope,
        global,
        "CSS",
        0,
        v8::LazyDataPropertyConfiguration::new(
            moli_webapi::css_values::worker_css_namespace_getter,
        ),
    )?;
    if secure_context {
        install_webgpu_globals(scope, global, &registry)?;
    }
    Ok(())
}

fn install_lazy_global<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    name: &'static str,
    data: u32,
    getter: v8::LazyDataPropertyConfiguration<'s>,
) -> Result<()> {
    let data = v8::Integer::new_from_unsigned(scope, data);
    global
        .set_lazy_data_property_with_configuration(
            scope,
            v8str(scope, name).into(),
            getter
                .data(data.into())
                .property_attribute(v8::PropertyAttribute::DONT_ENUM)
                .getter_side_effect_type(v8::SideEffectType::HasNoSideEffect),
        )
        .unwrap_or(false)
        .then_some(())
        .ok_or_else(|| anyhow!("failed to install lazy global `{name}`"))
}

/// Blink installs secure WebGPU globals together, in IDL name order. Defer
/// both constructors and constant objects until a page actually reads one.
fn install_webgpu_globals<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    registry: &ExposedInterfaceTemplateRegistry,
) -> Result<()> {
    use moli_webapi::webgpu::{INTERFACES, NAMESPACES};
    static GLOBALS: std::sync::LazyLock<Vec<(&str, Option<u32>)>> =
        std::sync::LazyLock::new(|| {
            let mut names = INTERFACES
                .iter()
                .map(|d| (d.name(), None))
                .chain(
                    NAMESPACES
                        .iter()
                        .enumerate()
                        .map(|(i, &(name, _))| (name, Some(i as u32))),
                )
                .collect::<Vec<_>>();
            names.sort_unstable_by_key(|&(name, _)| name);
            names
        });
    for &(name, namespace) in GLOBALS.iter() {
        if let Some(index) = namespace {
            install_lazy_global(
                scope,
                global,
                name,
                index,
                v8::LazyDataPropertyConfiguration::new(super::super::webgpu::namespace_getter),
            )?;
        } else if let Some(id) = registry.id_by_name(name) {
            install_lazy_global(
                scope,
                global,
                name,
                id.callback_data(),
                v8::LazyDataPropertyConfiguration::new(exposed_interface_lazy_getter),
            )?;
        }
    }
    Ok(())
}

pub(in crate::context_bootstrap) fn prepare_worker_event_target_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    realm_kind: RealmKind,
) -> Result<v8::Local<'s, v8::FunctionTemplate>> {
    let registry = worker_interface_template_registry(scope, realm_kind)?;
    // EventTarget and the global templates are installed before the context
    // exists. The worker's instance resolver is in place before any JS runs.
    moli_webapi_declare::enable_web_api_signatures(scope);
    let event_target_id = registry
        .id_by_name("EventTarget")
        .ok_or_else(|| anyhow!("worker interface registry is missing EventTarget"))?;
    registry.get_or_build_template(scope, event_target_id)
}

fn worker_interface_template_registry<C>(
    scope: &mut v8::PinScope<'_, '_, C>,
    realm_kind: RealmKind,
) -> Result<Rc<ExposedInterfaceTemplateRegistry>> {
    let expected_profile = TemplateBuildProfile::for_realm(realm_kind);
    if let Some(registry) = ExposedInterfaceTemplateRegistry::current(scope) {
        if registry.profile() != expected_profile {
            return Err(anyhow!(
                "worker interface registry profile mismatch: expected {expected_profile:?}, got {:?}",
                registry.profile()
            ));
        }
        return Ok(registry);
    }
    ExposedInterfaceTemplateRegistry::install(scope, constructor_specs(), expected_profile)
}

pub(crate) fn filter_window_exposed_interfaces<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    secure_context: bool,
) -> Result<()> {
    if !secure_context {
        super::super::window_events::remove_secure_window_event_handlers(scope, global)?;
    }
    let registry = ExposedInterfaceTemplateRegistry::current(scope)
        .ok_or_else(|| anyhow!("exposed interface template registry is unavailable"))?;
    if secure_context {
        install_webgpu_globals(scope, global, &registry)?;
    }
    for metadata in registry.metadata_entries() {
        if metadata.installation == GlobalInstallation::Lazy
            && metadata.kind != ConstructorKind::WebGpu
            && !metadata.is_exposed(RealmKind::Window, secure_context)
        {
            global
                .delete(scope, v8str(scope, metadata.name).into())
                .unwrap_or(false)
                .then_some(())
                .ok_or_else(|| {
                    anyhow!(
                        "failed to remove unexposed window interface `{}`",
                        metadata.name
                    )
                })?;
        }
    }
    crate::context_bootstrap::web_mcp::filter_exposure(scope, secure_context)?;
    Ok(())
}

/// Exposure is determined by the realm's native metadata, independently of
/// author changes to the corresponding global property.
pub(crate) fn is_realm_interface_exposed(scope: &mut v8::PinScope<'_, '_>, name: &str) -> bool {
    let Some(registry) = ExposedInterfaceTemplateRegistry::current(scope) else {
        return false;
    };
    let Ok(realm) = IntrinsicInterfaceRegistry::for_current_context(scope, registry.len()) else {
        return false;
    };
    let realm_kind = realm.realm_kind();
    let secure = match realm_kind {
        RealmKind::Window => {
            let global = scope.get_current_context().global(scope);
            crate::context_bootstrap::runtime_state::window_realm_secure_context_available(
                scope, global,
            )
        }
        RealmKind::DedicatedWorker | RealmKind::SharedWorker | RealmKind::ServiceWorker => {
            crate::worker::worker_realm_secure_context_available(scope)
        }
    };
    registry
        .id_by_name(name)
        .and_then(|id| registry.metadata(id))
        .is_some_and(|metadata| metadata.is_exposed(realm_kind, secure))
}

pub(crate) fn initialize_realm_interface_registry(
    scope: &mut v8::PinScope<'_, '_>,
    realm_kind: RealmKind,
) -> Result<()> {
    let registry = ExposedInterfaceTemplateRegistry::current(scope)
        .ok_or_else(|| anyhow!("exposed interface template registry is unavailable"))?;
    IntrinsicInterfaceRegistry::initialize_for_current_context(scope, registry.len(), realm_kind)?;
    // Native values can be built during Window bootstrap, before eager
    // capture. Resolve through the realm cache from the start so an exception
    // never re-enters the Window's public lazy property or access checks.
    install_web_api_intrinsic_resolver(scope, resolve_web_api_intrinsic);
    install_event_runtime(scope);
    Ok(())
}

fn install_event_runtime(scope: &mut v8::PinScope<'_, '_>) {
    moli_webapi::event_target::install_runtime_with_constructor(
        scope,
        moli_webapi::event_target::EventTargetRuntime {
            initialize: crate::context_bootstrap::media_queries::initialize_simple_event_target,
            set_handler: crate::context_bootstrap::media_queries::simple_object_event_set_handler,
        },
        crate::context_bootstrap::media_queries::initialize_fresh_event_target,
    );
    crate::context_bootstrap::web_audio_runtime::install_audio_runtime(scope);
    crate::context_bootstrap::rtc_certificate::install_runtime(scope);
    crate::context_bootstrap::rtc_rtp::install_runtime(scope);
    moli_webapi::events::install_runtime(
        scope,
        moli_webapi::events::EventRuntime {
            timestamp: moli_webapi::performance::clock::now_millis,
            is_window_receiver: crate::context_bootstrap::is_window_receiver,
            window_scroll_offset: crate::window_host::mouse_event_view_scroll_offset,
            initialize_wrapper: crate::context_bootstrap::events::initialize_event_wrapper,
        },
    );
}

/// Restricted WindowProxy contexts also create native platform objects. Their
/// intrinsic identities belong to that Context, independently of LocalWindow
/// execution authority or the cross-origin surface exposed to script.
pub(crate) fn initialize_window_proxy_intrinsics(scope: &mut v8::PinScope<'_, '_>) -> Result<()> {
    initialize_realm_interface_registry(scope, RealmKind::Window)?;
    let global = scope.get_current_context().global(scope);
    crate::web_api_interfaces::Window::DESCRIPTOR.initialize(scope, global)?;
    initialize_ecmascript_intrinsic_registry(scope, global);
    capture_ecmascript_intrinsic(scope, global, "Error")?;
    capture_ecmascript_intrinsic(scope, global, "Promise")?;
    moli_webapi_declare::capture_web_api_reflect_methods(scope).ok_or_else(|| {
        anyhow!("native Reflect methods are unavailable during WindowProxy bootstrap")
    })?;
    install_web_api_intrinsic_resolver(scope, resolve_web_api_intrinsic);
    Ok(())
}

/// Captures trusted eager constructor/prototype identities after realm
/// bootstrap and before author script can mutate the public global.
pub(crate) fn capture_eager_intrinsic_interfaces<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    realm_kind: RealmKind,
) -> Result<()> {
    install_event_runtime(scope);
    let registry = ExposedInterfaceTemplateRegistry::current(scope)
        .ok_or_else(|| anyhow!("exposed interface template registry is unavailable"))?;
    initialize_ecmascript_intrinsic_registry(scope, global);
    moli_webapi_declare::capture_web_api_reflect_methods(scope)
        .ok_or_else(|| anyhow!("native Reflect methods are unavailable during realm bootstrap"))?;
    capture_ecmascript_intrinsic(scope, global, "Error")?;
    capture_ecmascript_intrinsic(scope, global, "Promise")?;
    let realm = IntrinsicInterfaceRegistry::initialize_for_current_context(
        scope,
        registry.len(),
        realm_kind,
    )?;

    for metadata in registry.metadata_entries() {
        match &*realm
            .entry(metadata.id)
            .ok_or_else(|| anyhow!("interface id is out of range"))?
        {
            RealmInterfaceEntry::Ready => continue,
            RealmInterfaceEntry::Failed | RealmInterfaceEntry::Materializing => {
                return Err(anyhow!(
                    "eager intrinsic `{}` is not ready for capture",
                    metadata.name
                ));
            }
            RealmInterfaceEntry::Uninitialized => {}
        }
        // Reading a public lazy property here would defeat lazy
        // materialization. Lazy callbacks publish their completed realm entry.
        //
        // Worker bootstrap still constructs interfaces outside the shared
        // registry in a few cohorts. Those entries have metadata, but no
        // registry template in this isolate, so their already-created public
        // constructors must be captured before author script can replace
        // them.
        if metadata.installation == GlobalInstallation::Lazy
            && registry.supports_interface(metadata.id)
        {
            continue;
        }
        let Some(constructor) = constructor_object(scope, global, metadata.name) else {
            continue;
        };
        let Some(prototype) = constructor_prototype_object(scope, constructor) else {
            continue;
        };
        realm.publish_ready(scope, metadata.id, constructor, prototype, constructor)?;
    }
    install_web_api_intrinsic_resolver(scope, resolve_web_api_intrinsic);
    moli_webapi::install_realm_callbacks(
        scope,
        moli_webapi::RealmCallbacks {
            refresh_performance_entry: Some(
                crate::context_bootstrap::performance_runtime::refresh_navigation_timing,
            ),
            new_interface_instance: Some(|scope, name| {
                super::build_intrinsic_interface_instance(scope, name).ok()
            }),
            call_function: Some(crate::util::call_script_visible_function),
            is_window_named_properties_object: Some(
                crate::context_bootstrap::window_template::is_window_named_properties_object,
            ),
            point_accessed: crate::context_bootstrap::svg_runtime::sync_svg_point_from_owner,
            point_mutated: crate::context_bootstrap::svg_runtime::reflect_svg_point_mutation,
            media_query_matches: crate::context_bootstrap::media_queries::read_media_query_matches,
            runtime: Some(&moli_webapi::RealmRuntime {
                snapshot_canvas_image: super::super::canvas::image_source_pixels,
                video_source_timestamp: super::super::canvas::video_source_timestamp,
                abort_signal_owner: crate::abort_signal_route::resolve_abort_signal_owner,
                structured_clone_value: crate::context_bootstrap::structured_clone_value,
                trace_callback: |scope, callback| {
                    crate::v8_traced_webidl_callback::V8TracedWebIdlCallbackFunction::new(
                        scope, callback,
                    )
                    .into_object()
                },
                invoke_traced_callback: crate::webidl_callback_execution::invoke_traced_callback,
                blob: crate::blob::RUNTIME,
                form_data: super::super::form_data_runtime::RUNTIME,
            }),
        },
    );
    Ok(())
}

pub(super) fn capture_ecmascript_intrinsic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    name: &str,
) -> Result<()> {
    match (
        registered_ecmascript_constructor(scope, global, name),
        registered_ecmascript_prototype(scope, global, name),
    ) {
        (Some(_), Some(_)) => return Ok(()),
        (None, None) => {}
        _ => {
            return Err(anyhow!(
                "ECMAScript intrinsic `{name}` has partial registry state"
            ));
        }
    }
    let constructor = constructor_object(scope, global, name)
        .ok_or_else(|| anyhow!("missing ECMAScript intrinsic constructor `{name}`"))?;
    let prototype = constructor_prototype_object(scope, constructor)
        .ok_or_else(|| anyhow!("ECMAScript intrinsic `{name}` has no object prototype"))?;
    if !register_ecmascript_intrinsic(scope, global, name, constructor, prototype) {
        return Err(anyhow!("failed to capture ECMAScript intrinsic `{name}`"));
    }
    Ok(())
}

pub(in crate::context_bootstrap) fn is_lazy_exposed_interface(
    scope: &mut v8::PinScope<'_, '_>,
    name: &str,
) -> bool {
    ExposedInterfaceTemplateRegistry::current(scope)
        .is_some_and(|registry| registry.is_lazy_name(name))
}

pub(in crate::context_bootstrap) fn install_interface_template_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface: moli_webapi_declare::WebApiInterfaceDescriptor,
) -> Result<()> {
    moli_webapi_declare::register_web_api_constructor(scope, interface, template)?;
    install_interface_template_tag(scope, template, interface);
    Ok(())
}

pub(in crate::context_bootstrap) fn install_interface_template_tag<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface: moli_webapi_declare::WebApiInterfaceDescriptor,
) {
    let name = interface.name();
    if name == "WebSocket" {
        // WebSocket exposes a legacy dynamic @@toStringTag accessor which
        // distinguishes the prototype object from ordinary instances.
        return;
    }
    let prototype = template.prototype_template(scope);
    prototype.set_with_attr(
        v8::Symbol::get_to_string_tag(scope).into(),
        v8str(scope, name).into(),
        v8::PropertyAttribute::DONT_ENUM | v8::PropertyAttribute::READ_ONLY,
    );
}

#[cfg(test)]
pub(crate) fn realm_interface_is_materialized(
    scope: &mut v8::PinScope<'_, '_>,
    name: &str,
) -> bool {
    let Some(templates) = ExposedInterfaceTemplateRegistry::current(scope) else {
        return false;
    };
    let Some(id) = templates.id_by_name(name) else {
        return false;
    };
    let Ok(realm) = IntrinsicInterfaceRegistry::for_current_context(scope, templates.len()) else {
        return false;
    };
    realm
        .entry(id)
        .is_some_and(|entry| matches!(*entry, RealmInterfaceEntry::Ready))
}

#[cfg(test)]
pub(crate) fn interface_materialization_count(
    scope: &mut v8::PinScope<'_, '_>,
    name: &str,
) -> usize {
    let Some(registry) = ExposedInterfaceTemplateRegistry::current(scope) else {
        return 0;
    };
    registry
        .id_by_name(name)
        .map_or(0, |id| registry.materialization_count(id))
}

#[cfg(test)]
pub(crate) fn interface_template_build_count(
    scope: &mut v8::PinScope<'_, '_>,
    name: &str,
) -> usize {
    let Some(registry) = ExposedInterfaceTemplateRegistry::current(scope) else {
        return 0;
    };
    registry
        .id_by_name(name)
        .map_or(0, |id| registry.build_count(id))
}

#[cfg(test)]
pub(crate) fn ready_interface_template_names(
    scope: &mut v8::PinScope<'_, '_>,
) -> Vec<&'static str> {
    ExposedInterfaceTemplateRegistry::current(scope)
        .map_or_else(Vec::new, |registry| registry.ready_template_names())
}

#[cfg(test)]
pub(crate) fn storage_interface_materialization_count(scope: &mut v8::PinScope<'_, '_>) -> usize {
    STORAGE_INTERFACE_NAMES
        .iter()
        .map(|name| interface_materialization_count(scope, name))
        .sum()
}

#[cfg(test)]
pub(crate) fn materialized_interface_names(
    scope: &mut v8::PinScope<'_, '_>,
) -> Vec<(&'static str, usize)> {
    let Some(registry) = ExposedInterfaceTemplateRegistry::current(scope) else {
        return Vec::new();
    };
    registry
        .metadata_entries()
        .iter()
        .filter_map(|metadata| {
            let count = registry.materialization_count(metadata.id);
            (count != 0).then_some((metadata.name, count))
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn lazy_window_interface_names(scope: &mut v8::PinScope<'_, '_>) -> Vec<&'static str> {
    let Some(registry) = ExposedInterfaceTemplateRegistry::current(scope) else {
        return Vec::new();
    };
    registry
        .metadata_entries()
        .iter()
        .filter(|metadata| {
            metadata.installation == GlobalInstallation::Lazy
                && metadata.is_exposed(RealmKind::Window, true)
                && !LEGACY_WINDOW_INTERFACE_ALIASES
                    .iter()
                    .any(|(alias, _)| *alias == metadata.name)
        })
        .map(|metadata| metadata.name)
        .collect()
}
