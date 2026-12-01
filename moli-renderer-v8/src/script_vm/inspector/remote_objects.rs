pub(in crate::script_vm) fn wrap_remote_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    session: &v8::inspector::V8InspectorSession,
    context: v8::Local<'s, v8::Context>,
    value: v8::Local<'s, v8::Value>,
    object_group: &str,
) -> Option<serde_json::Value> {
    let remote = session.wrap_object(
        scope,
        context,
        value,
        v8::inspector::StringView::from(object_group.as_bytes()),
        false,
    )?;
    let json = v8::crdtp::cbor_to_json(&remote.to_bytes())?;
    serde_json::from_slice(&json).ok()
}

/// Returns the embedder-owned CDP subtype for a value while V8 Inspector is
/// constructing its `Runtime.RemoteObject`.
///
/// Collections and Nodes can share native internal field layouts. Consult
/// the explicit Node brand in the object's own execution context.
pub(super) fn subtype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::UniquePtr<v8::inspector::StringBuffer>> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let creation_context = object.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, creation_context);
    if !crate::web_api_interfaces::Node::is_instance(scope, object) {
        return None;
    }
    Some(inspector_string_buffer("node"))
}

/// The Inspector binds the original value before requesting this recursive
/// serialization. Only the protocol representation needs to identify a Window.
pub(super) fn deep_serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    contexts: &super::context_registry::DocumentInspectorContextRegistry,
    max_depth: i32,
    parameters: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::inspector::DeepSerializationResult<'s>> {
    use super::context_registry::{DocumentInspectorContextGroupId, InspectorRootFrameId};
    use crate::util::{v8_string, v8str};

    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    v8::tc_scope!(let scope, scope);
    let brand = moli_webapi_declare::web_api_object_type(scope, object);
    if let Some(brand) = brand
        && let Some((kind, value)) = crate::native_bridge::serialize_collection(
            scope,
            object,
            brand.name(),
            max_depth,
            parameters,
        )
        .or_else(|| {
            crate::native_bridge::inspector_nodes::serialize_node(scope, object, parameters)
                .map(|payload| ("node", Some(payload.into())))
        })
    {
        return Some(v8::inspector::DeepSerializationResult::Value {
            kind: inspector_string_buffer(kind).take()?,
            value,
        });
    }
    let context_id =
        crate::native_bridge::inspector_window_context_id(scope, object, |scope, context| {
            let group = context.get_slot::<DocumentInspectorContextGroupId>()?;
            let id = contexts.with_default_context(*group, |context| {
                v8::Local::new(scope, context).get_slot::<InspectorRootFrameId>()
            })??;
            v8_string(scope, &id.0)
        });
    let Some(context_id) = context_id else {
        brand?;
        return crate::common_runtime::opaque_platform_object();
    };
    let payload = v8::Object::with_prototype_and_properties(
        scope,
        v8::null(scope).into(),
        &[v8str(scope, "context").into()],
        &[context_id.into()],
    );
    Some(v8::inspector::DeepSerializationResult::Value {
        kind: inspector_string_buffer("window").take()?,
        value: Some(payload.into()),
    })
}

/// Preserves the RemoteObject description V8 produced before Moli supplied a
/// custom subtype. V8 requires a description callback for custom subtypes and
/// otherwise discards the subtype; the wrapper constructor name is the same
/// description used by the former output-boundary completion path.
pub(super) fn description<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::UniquePtr<v8::inspector::StringBuffer>> {
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let description = object.get_constructor_name().to_rust_string_lossy(scope);
    Some(inspector_string_buffer(&description))
}

fn inspector_string_buffer(value: &str) -> v8::UniquePtr<v8::inspector::StringBuffer> {
    v8::inspector::StringBuffer::create(v8::inspector::StringView::from(value.as_bytes()))
}
