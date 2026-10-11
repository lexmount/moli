use std::rc::Rc;

use anyhow::{Result, anyhow};
use moli_v8_util::{WebApiIntrinsicKind, WebApiIntrinsicLookup};

use super::finalize::finalize_materialized_interface;
use super::metadata::{
    ExposedInterfaceMetadata, GlobalInstallation, InterfaceId, ResolvedPrototypeProperty,
};
use super::realm_registry::{IntrinsicInterfaceRegistry, RealmInterfaceEntry};
use super::template_registry::ExposedInterfaceTemplateRegistry;
use crate::context_bootstrap::constructors::html_element_constructor_with_early_sanity_trap;
use crate::context_bootstrap::runtime_state::set_interface_prototype_constructor;
use crate::context_bootstrap::shared::throw_error;
use crate::context_bootstrap::specs::ConstructorKind;
use crate::util::{constructor_prototype_object, v8str};

fn named_interface<C>(
    scope: &mut v8::PinScope<'_, '_, C>,
    name: &str,
) -> Option<(Rc<ExposedInterfaceTemplateRegistry>, InterfaceId)> {
    let registry = ExposedInterfaceTemplateRegistry::current(scope)?;
    let id = registry.id_by_name(name)?;
    Some((registry, id))
}

/// During worker bootstrap only template-backed allocations are ready. Keep
/// constructor and prototype lookups unchanged until eager capture completes.
pub(super) fn resolve_worker_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    kind: WebApiIntrinsicKind,
) -> WebApiIntrinsicLookup<'s> {
    if !matches!(kind, WebApiIntrinsicKind::Instance) {
        return WebApiIntrinsicLookup::Unmanaged;
    }
    let Some((registry, id)) =
        named_interface(scope, name).filter(|(registry, id)| registry.supports_interface(*id))
    else {
        return WebApiIntrinsicLookup::Unmanaged;
    };
    WebApiIntrinsicLookup::Managed(allocate_instance(scope, &registry, id))
}

/// Adapter for shared declaration helpers. Recognized Web APIs always resolve
/// through the realm entry, even when a public binding was deleted or replaced.
pub(super) fn resolve_web_api_intrinsic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    kind: WebApiIntrinsicKind,
) -> WebApiIntrinsicLookup<'s> {
    let Some((registry, id)) = named_interface(scope, name) else {
        return WebApiIntrinsicLookup::Unmanaged;
    };
    WebApiIntrinsicLookup::Managed(match kind {
        WebApiIntrinsicKind::Constructor => intrinsic_constructor(scope, &registry, id)
            .ok()
            .map(Into::into),
        WebApiIntrinsicKind::Prototype => intrinsic_prototype(scope, &registry, id).ok(),
        WebApiIntrinsicKind::Instance => allocate_instance(scope, &registry, id),
    })
}

pub(super) fn exposed_interface_lazy_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((context, id)) = exposed_interface_property_target(scope, args) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let kind = ExposedInterfaceTemplateRegistry::current(scope)
        .and_then(|registry| registry.metadata(id).map(|metadata| metadata.kind));
    match materialize_interface(scope, id) {
        Ok(interface_object) => {
            if matches!(
                kind,
                Some(ConstructorKind::TrustedTypePolicy | ConstructorKind::TrustedTypePolicyFactory)
            ) && let Err(error) =
                crate::context_bootstrap::trusted_types::ensure_trusted_types_state(scope)
            {
                throw_error(scope, &format!("Failed to materialize Trusted Types: {error}"));
                return;
            }
            rv.set(interface_object);
        }
        Err(error) => throw_error(scope, &format!("Failed to materialize Web API: {error}")),
    }
}

pub(super) fn exposed_interface_eager_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((context, id)) = exposed_interface_property_target(scope, args) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let constructor = ExposedInterfaceTemplateRegistry::current(scope)
        .ok_or_else(|| anyhow!("exposed interface template registry is unavailable"))
        .and_then(|registry| registry.get_or_build_template(scope, id))
        .and_then(|template| {
            template
                .get_function(scope)
                .ok_or_else(|| anyhow!("V8 failed to create an eager constructor"))
        });
    match constructor {
        Ok(constructor) => rv.set(constructor.into()),
        Err(error) => throw_error(scope, &format!("Failed to instantiate Web API: {error}")),
    }
}

fn exposed_interface_property_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
) -> Option<(v8::Local<'s, v8::Context>, InterfaceId)> {
    let Some(raw_id) = args.data().uint32_value(scope) else {
        throw_error(
            scope,
            "Exposed interface property has invalid callback data.",
        );
        return None;
    };
    let Some(relevant_context) = args.holder().get_creation_context(scope) else {
        // Falling back to the caller's current context would create the
        // constructor in the wrong realm for parent -> iframe property reads.
        throw_error(
            scope,
            "Exposed interface property holder has no creation context.",
        );
        return None;
    };
    Some((relevant_context, InterfaceId::from_callback_data(raw_id)))
}

pub(super) fn materialize_interface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
) -> Result<v8::Local<'s, v8::Value>> {
    let registry = ExposedInterfaceTemplateRegistry::current(scope)
        .ok_or_else(|| anyhow!("exposed interface template registry is unavailable"))?;
    let realm = IntrinsicInterfaceRegistry::for_current_context(scope, registry.len())?;
    materialize_in_realm(scope, &registry, &realm, id)
}

fn materialize_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registry: &ExposedInterfaceTemplateRegistry,
    realm: &IntrinsicInterfaceRegistry,
    id: InterfaceId,
) -> Result<v8::Local<'s, v8::Value>> {
    let metadata = registry
        .metadata(id)
        .ok_or_else(|| anyhow!("unknown exposed interface id {}", id.index()))?;
    match &*realm
        .entry(id)
        .ok_or_else(|| anyhow!("interface state is out of range"))?
    {
        RealmInterfaceEntry::Ready => {
            return realm
                .public_interface(scope, id)
                .map(Into::into)
                .ok_or_else(|| {
                    anyhow!(
                        "ready realm-owned public interface object `{}` is missing",
                        metadata.name
                    )
                });
        }
        RealmInterfaceEntry::Materializing => {
            return Err(anyhow!("materialization cycle reached `{}`", metadata.name));
        }
        RealmInterfaceEntry::Failed => {
            return Err(anyhow!(
                "a previous materialization of `{}` failed",
                metadata.name
            ));
        }
        RealmInterfaceEntry::Uninitialized => {}
    }

    realm.begin_materialization(id)?;
    match materialize_uninitialized_interface(scope, registry, realm, metadata) {
        Ok(interface) => Ok(interface),
        Err(error) => {
            realm.fail(id)?;
            Err(error)
        }
    }
}

pub(crate) fn ensure_intrinsic_interface_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> Result<v8::Local<'s, v8::Function>> {
    let (registry, id) = named_interface(scope, name)
        .ok_or_else(|| anyhow!("unknown exposed interface `{name}`"))?;
    intrinsic_constructor(scope, &registry, id)
}

fn intrinsic_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registry: &ExposedInterfaceTemplateRegistry,
    id: InterfaceId,
) -> Result<v8::Local<'s, v8::Function>> {
    let realm = IntrinsicInterfaceRegistry::for_current_context(scope, registry.len())?;
    let constructor = match realm.constructor(scope, id) {
        Some(constructor) => constructor,
        None => {
            materialize_in_realm(scope, registry, &realm, id)?;
            realm.constructor(scope, id).ok_or_else(|| {
                anyhow!("missing intrinsic constructor for interface {}", id.index())
            })?
        }
    };
    v8::Local::<v8::Function>::try_from(constructor)
        .map_err(|_| anyhow!("interface {} constructor is not a Function", id.index()))
}

fn allocate_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registry: &ExposedInterfaceTemplateRegistry,
    id: InterfaceId,
) -> Option<v8::Local<'s, v8::Object>> {
    let realm = IntrinsicInterfaceRegistry::for_current_context(scope, registry.len()).ok()?;
    if !realm.is_ready(id) {
        materialize_in_realm(scope, registry, &realm, id).ok()?;
    }
    registry
        .ready_template(scope, id)?
        .instance_template(scope)
        .new_instance(scope)
}

/// A template can be shared across contexts, but each realm must finish
/// linking its prototype and installing context-dependent members once.
#[derive(Clone, Copy)]
pub(crate) struct IntrinsicInterface(InterfaceId);

impl IntrinsicInterface {
    pub(crate) fn constructor_template<'s>(
        scope: &mut v8::PinScope<'s, '_, ()>,
        name: &str,
    ) -> Result<(v8::Local<'s, v8::FunctionTemplate>, Self)> {
        let (registry, id) = named_interface(scope, name)
            .ok_or_else(|| anyhow!("unknown exposed interface `{name}`"))?;
        Ok((registry.get_or_build_template(scope, id)?, Self(id)))
    }

    pub(crate) fn template<'s>(
        scope: &mut v8::PinScope<'s, '_, ()>,
        name: &str,
    ) -> Result<(v8::Local<'s, v8::ObjectTemplate>, Self)> {
        let (constructor, interface) = Self::constructor_template(scope, name)?;
        Ok((constructor.instance_template(scope), interface))
    }

    pub(crate) fn ensure_ready(self, scope: &mut v8::PinScope<'_, '_>) -> Result<()> {
        // Wrapper factories already hold the isolate template. Only a new realm
        // needs the template registry to link its prototype and members.
        let realm = scope
            .get_current_context()
            .get_slot::<IntrinsicInterfaceRegistry>()
            .ok_or_else(|| anyhow!("missing realm interface registry"))?;
        if !realm.is_ready(self.0) {
            let registry = ExposedInterfaceTemplateRegistry::current(scope)
                .ok_or_else(|| anyhow!("exposed interface template registry is unavailable"))?;
            realm.validate_size(registry.len())?;
            materialize_in_realm(scope, &registry, &realm, self.0)?;
        }
        Ok(())
    }
}

pub(crate) fn ensure_intrinsic_interface_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> Result<v8::Local<'s, v8::Object>> {
    let (registry, id) = named_interface(scope, name)
        .ok_or_else(|| anyhow!("unknown exposed interface `{name}`"))?;
    intrinsic_prototype(scope, &registry, id)
}

/// Reads an already registered prototype without materializing an interface.
/// This is useful while creating an exception for a bootstrap failure.
#[cfg(test)]
pub(super) fn materialized_intrinsic_interface_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let (registry, id) = named_interface(scope, name)?;
    IntrinsicInterfaceRegistry::for_current_context(scope, registry.len())
        .ok()?
        .prototype(scope, id)
}

fn materialize_uninitialized_interface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registry: &ExposedInterfaceTemplateRegistry,
    realm: &IntrinsicInterfaceRegistry,
    metadata: ExposedInterfaceMetadata,
) -> Result<v8::Local<'s, v8::Value>> {
    let id = metadata.id;
    let parent = metadata
        .parent
        .map(|parent_id| intrinsic_parent(scope, registry, realm, parent_id))
        .transpose()?;
    let runtime_installed_prototype = match metadata.prototype_property {
        ResolvedPrototypeProperty::TemplateReadOnly => None,
        ResolvedPrototypeProperty::RuntimeInstalled { prototype } => {
            Some(intrinsic_prototype(scope, registry, prototype)?)
        }
    };
    let template = registry.get_or_build_template(scope, id).map_err(|error| {
        anyhow!(
            "failed to build FunctionTemplate for `{}`: {error}",
            metadata.name
        )
    })?;
    let constructor = template
        .get_function(scope)
        .ok_or_else(|| anyhow!("V8 failed to create constructor `{}`", metadata.name))?;
    let constructor_prototype = if let Some(prototype) = runtime_installed_prototype {
        let mut descriptor =
            v8::PropertyDescriptor::new_from_value_writable(prototype.into(), false);
        descriptor.set_configurable(false);
        descriptor.set_enumerable(false);
        if !constructor
            .define_property(scope, v8str(scope, "prototype").into(), &descriptor)
            .unwrap_or(false)
        {
            return Err(anyhow!(
                "failed to install legacy factory `{}.prototype`",
                metadata.name
            ));
        }
        prototype
    } else {
        constructor_prototype_object(scope, constructor.into())
            .ok_or_else(|| anyhow!("constructor `{}` has no object prototype", metadata.name))?
    };

    if let Some((parent_interface, parent_prototype)) = parent {
        if !constructor
            .set_prototype(scope, parent_interface.into())
            .unwrap_or(false)
        {
            return Err(anyhow!(
                "failed to link `{}` constructor inheritance",
                metadata.name
            ));
        }
        // Window's immutable chain includes its named properties object between
        // Window.prototype and EventTarget.prototype, installed by the templates.
        if metadata.name != "Window"
            && !constructor_prototype
                .set_prototype(scope, parent_prototype.into())
                .unwrap_or(false)
        {
            return Err(anyhow!(
                "failed to link `{}.prototype` inheritance",
                metadata.name
            ));
        }
    }

    finish_materialized_interface(
        scope,
        registry,
        realm,
        metadata,
        constructor,
        constructor_prototype,
    )
}

fn finish_materialized_interface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registry: &ExposedInterfaceTemplateRegistry,
    realm: &IntrinsicInterfaceRegistry,
    metadata: ExposedInterfaceMetadata,
    constructor: v8::Local<'s, v8::Function>,
    constructor_prototype: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Value>> {
    let id = metadata.id;
    let public_interface = match metadata.kind {
        ConstructorKind::HtmlElement => {
            let proxy = html_element_constructor_with_early_sanity_trap(scope, constructor)
                .ok_or_else(|| {
                    anyhow!(
                        "failed to create HTML constructor sanity proxy for `{}`",
                        metadata.name
                    )
                })?;
            set_interface_prototype_constructor(scope, constructor_prototype, proxy.into())?;
            v8::Local::<v8::Object>::from(proxy)
        }
        ConstructorKind::DomParser
        | ConstructorKind::VideoDecoder
        | ConstructorKind::VideoEncoder
        | ConstructorKind::VideoFrame
        | ConstructorKind::VideoColorSpace
        | ConstructorKind::MediaRecorder
        | ConstructorKind::RtcIceCandidate
        | ConstructorKind::RtcSessionDescription
        | ConstructorKind::RtcError
        | ConstructorKind::RtcErrorEvent
        | ConstructorKind::RtcDtmfToneChangeEvent
        | ConstructorKind::RtcTrackEvent
        | ConstructorKind::RtcDataChannelEvent
        | ConstructorKind::RtcPeerConnectionIceEvent
        | ConstructorKind::RtcPeerConnectionIceErrorEvent
        | ConstructorKind::RtcRtpScriptTransform
        | ConstructorKind::KeyFrameRequestEvent
        | ConstructorKind::Image
        | ConstructorKind::Audio
        | ConstructorKind::Option => {
            let proxy = moli_webapi_declare::web_api_constructor_with_deferred_prototype(
                scope,
                constructor,
            )
            .ok_or_else(|| {
                anyhow!(
                    "failed to create WebIDL constructor entry for `{}`",
                    metadata.name
                )
            })?;
            if metadata.prototype_property == ResolvedPrototypeProperty::TemplateReadOnly {
                set_interface_prototype_constructor(scope, constructor_prototype, proxy.into())?;
            }
            proxy.into()
        }
        _ => constructor.into(),
    };
    // Like Blink's ConstructorForTypeSlowCase, finish every fallible binding
    // installation before publishing the interface in the per-context cache.
    finalize_materialized_interface(
        scope,
        metadata.name,
        constructor,
        constructor_prototype,
        realm.realm_kind(),
    )?;
    // V8 supplies a constructor property on every FunctionTemplate prototype.
    // A LegacyNoInterfaceObject prototype must inherit Object's constructor.
    if metadata.installation == GlobalInstallation::LegacyNoInterfaceObject
        && constructor_prototype.delete(scope, v8str(scope, "constructor").into()) != Some(true)
    {
        return Err(anyhow!(
            "failed to hide {}.prototype.constructor",
            metadata.name
        ));
    }
    realm.publish_ready(
        scope,
        id,
        constructor.into(),
        constructor_prototype,
        public_interface,
    )?;
    registry.record_materialization(id);
    Ok(public_interface.into())
}

fn intrinsic_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registry: &ExposedInterfaceTemplateRegistry,
    id: InterfaceId,
) -> Result<v8::Local<'s, v8::Object>> {
    let realm = IntrinsicInterfaceRegistry::for_current_context(scope, registry.len())?;
    if let Some(prototype) = realm.prototype(scope, id) {
        return Ok(prototype);
    }
    materialize_in_realm(scope, registry, &realm, id)?;
    realm
        .prototype(scope, id)
        .ok_or_else(|| anyhow!("missing intrinsic prototype for interface {}", id.index()))
}

fn intrinsic_parent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registry: &ExposedInterfaceTemplateRegistry,
    realm: &IntrinsicInterfaceRegistry,
    parent_id: InterfaceId,
) -> Result<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let parent = registry
        .metadata(parent_id)
        .ok_or_else(|| anyhow!("unknown parent interface id {}", parent_id.index()))?;
    // Web IDL links the child constructor to this realm's parent interface
    // object. HTML exposes a proxy around the native allocation function.
    let interface = if let Some(interface) = realm.public_interface(scope, parent_id) {
        interface
    } else {
        if !registry.supports_interface(parent_id) {
            return Err(anyhow!(
                "eager parent intrinsic `{}` was not captured before lazy materialization",
                parent.name
            ));
        }
        v8::Local::<v8::Object>::try_from(materialize_in_realm(scope, registry, realm, parent_id)?)
            .map_err(|_| anyhow!("missing parent interface object `{}`", parent.name))?
    };

    let prototype = realm
        .prototype(scope, parent_id)
        .ok_or_else(|| anyhow!("missing intrinsic parent prototype `{}`", parent.name))?;
    Ok((interface, prototype))
}
