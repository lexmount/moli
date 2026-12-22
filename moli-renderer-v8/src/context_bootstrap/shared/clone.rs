use crate::{
    agent_cluster::AgentClusterIdentity,
    resource_owner::ResourceOwnerId,
    runtime::RendererBrowsingContextGroup,
    structured_clone::{
        PreparedStructuredClone, RuntimeMessageAgentCluster, RuntimeMessageOpaqueOrigin,
        StructuredCloneMetadata, V8StructuredClonePayload, WireTransfer, WireTransfers,
        deserialize_from_wire, deserialize_message_event_from_wire,
        prepare_for_window_post_message, serialize_for_wire_for_runtime,
        serialize_for_wire_for_runtime_message, serialize_for_wire_for_runtime_with_transfers,
        serialize_for_wire_for_storage,
    },
    util::{context_host_ptr_from_global_bridge, v8_string, v8str},
    webidl,
};

pub(in crate::context_bootstrap) struct PostMessageTransferList<'s> {
    entries: Vec<WireTransfer<'s>>,
}

impl<'s> PostMessageTransferList<'s> {
    fn wire_transfers(&self) -> WireTransfers<'_, 's> {
        WireTransfers {
            entries: &self.entries,
        }
    }

    pub(in crate::context_bootstrap) fn serialize(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
    ) -> Option<V8StructuredClonePayload> {
        let mut payload =
            serialize_for_wire_for_runtime_message(scope, value, &self.wire_transfers())?;
        if payload.metadata.contains_wasm_module && payload.metadata.origin_check_required {
            attach_runtime_message_source(
                &mut payload.metadata,
                RuntimeMessageSourceSecurity::current(scope),
            );
        }
        Some(payload)
    }
}

#[derive(Clone, Copy)]
enum TransferListOperation<'a> {
    PostMessage(&'a str),
    Constructor(&'static str),
    StructuredClone,
}

impl TransferListOperation<'_> {
    fn conversion_context(self) -> webidl::Context {
        match self {
            Self::PostMessage(_) => webidl::Context::member("postMessage", "transfer"),
            Self::Constructor(name) => webidl::Context::member(name, "transfer"),
            Self::StructuredClone => {
                webidl::Context::member("StructuredSerializeOptions", "transfer")
            }
        }
    }

    fn throw_type_error(self, scope: &mut v8::PinScope<'_, '_>, message: &str) {
        match self {
            Self::PostMessage(interface_name) => {
                throw_post_message_type_error(scope, interface_name, message)
            }
            Self::Constructor(name) => crate::util::throw_type_error(
                scope,
                &format!("Failed to construct '{name}': {message}"),
            ),
            Self::StructuredClone => {
                let formatted = format!("Failed to execute 'structuredClone': {message}");
                let message =
                    v8_string(scope, &formatted).unwrap_or_else(|| v8::String::empty(scope));
                scope.throw_exception(v8::Exception::type_error(scope, message));
            }
        }
    }

    fn throw_data_clone_error(self, scope: &mut v8::PinScope<'_, '_>, message: &str) {
        match self {
            Self::PostMessage(interface_name) => {
                throw_post_message_data_clone_error(scope, interface_name, message)
            }
            Self::Constructor(name) => {
                throw_data_clone_error(scope, &format!("Failed to construct '{name}': {message}"));
            }
            Self::StructuredClone => throw_data_clone_error(scope, message),
        }
    }
}

/// The constructor's WebIDL sequence conversion has already run. Reuse the
/// transfer validator without evaluating the author's iterable a second time.
pub(in crate::context_bootstrap) fn structured_serialize_with_transfer_objects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    objects: Vec<v8::Local<'s, v8::Object>>,
    constructor: &'static str,
) -> Option<V8StructuredClonePayload> {
    let values = objects.into_iter().map(Into::into).collect();
    parse_transfer_values(
        scope,
        values,
        TransferListOperation::Constructor(constructor),
        None,
    )?
    .serialize(scope, value)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RuntimeMessageSourceSecurity {
    origin: Option<String>,
    opaque_origin: Option<std::sync::Arc<RuntimeMessageOpaqueOrigin>>,
    agent_cluster: RuntimeMessageAgentCluster,
    shared_memory_group: Option<SharedMemoryGroup>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SharedMemoryGroup {
    Window {
        group: RendererBrowsingContextGroup,
        cluster: AgentClusterIdentity,
    },
    Worker(ResourceOwnerId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SharedMemoryAgentCluster {
    group: SharedMemoryGroup,
    origin: String,
}

impl RuntimeMessageSourceSecurity {
    pub(crate) fn window(
        origin: String,
        opaque_origin: Option<std::sync::Arc<RuntimeMessageOpaqueOrigin>>,
    ) -> Self {
        Self {
            origin: Some(origin),
            opaque_origin,
            agent_cluster: RuntimeMessageAgentCluster::WindowOrDedicatedWorker,
            shared_memory_group: None,
        }
    }

    pub(crate) fn with_shared_memory_agent_cluster(
        mut self,
        group: RendererBrowsingContextGroup,
        cluster: Option<AgentClusterIdentity>,
    ) -> Self {
        self.shared_memory_group =
            cluster.map(|cluster| SharedMemoryGroup::Window { group, cluster });
        self
    }

    pub(crate) fn shared_memory_agent_cluster(&self) -> Option<SharedMemoryAgentCluster> {
        Some(SharedMemoryAgentCluster {
            group: self.shared_memory_group.clone()?,
            origin: self
                .origin
                .as_ref()
                .filter(|origin| *origin != "null")?
                .clone(),
        })
    }

    pub(crate) fn serialized_origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }

    pub(crate) fn opaque_origin(&self) -> Option<std::sync::Arc<RuntimeMessageOpaqueOrigin>> {
        self.opaque_origin.clone()
    }

    pub(crate) fn worker(
        script_url: Option<&url::Url>,
        creator: Option<Self>,
        owner: ResourceOwnerId,
        agent_cluster: RuntimeMessageAgentCluster,
    ) -> Self {
        if script_url.is_some_and(|url| url.scheme() != "data")
            && let Some(mut creator) = creator
        {
            creator.agent_cluster = agent_cluster;
            if agent_cluster != RuntimeMessageAgentCluster::WindowOrDedicatedWorker {
                creator.shared_memory_group = Some(SharedMemoryGroup::Worker(owner));
            }
            return creator;
        }
        let origin = script_url.map(moli_url::origin_ascii_serialization);
        let opaque_origin =
            (origin.as_deref() == Some("null")).then(|| RuntimeMessageOpaqueOrigin::worker(owner));
        Self {
            origin,
            opaque_origin,
            agent_cluster,
            shared_memory_group: Some(SharedMemoryGroup::Worker(owner)),
        }
    }

    pub(crate) fn current(scope: &mut v8::PinScope<'_, '_>) -> Self {
        if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
            let host = unsafe { &*host_ptr };
            let context = scope.get_current_context();
            if let Some(identity) =
                host.window_execution_context_identity_for_v8_context(scope, context)
                && host.window_execution_context_identity_is_current(identity)
                && let Some(security) =
                    host.window_message_source_security(identity.dispatch_scope())
            {
                return security;
            }
        } else if let Some(state) = crate::worker::get_worker_state(scope) {
            let state = state.borrow();
            let mut security = state.message_source_security.clone();
            if !state.cross_origin_isolated() {
                security.shared_memory_group = None;
            }
            return security;
        }
        Self {
            origin: None,
            opaque_origin: None,
            agent_cluster: RuntimeMessageAgentCluster::WindowOrDedicatedWorker,
            shared_memory_group: None,
        }
    }
}

pub(crate) fn structured_serialize_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<V8StructuredClonePayload> {
    serialize_for_wire_for_runtime(scope, value)
}

/// Fetch serializes an abort reason synchronously, preserving native errors
/// and object graphs. A cloning failure is caught and uses AbortError in the
/// receiving realm; it must not replace the caller's own rejection reason.
pub(crate) fn structured_serialize_fetch_abort_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<V8StructuredClonePayload> {
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let mut scope = try_catch.init();
    structured_serialize_value(&mut scope, reason)
}

pub(crate) fn structured_serialize_value_for_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<V8StructuredClonePayload> {
    serialize_for_wire_for_storage(scope, value)
}

pub(crate) fn structured_serialize_value_for_post_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    transfer_arg: Option<v8::Local<'s, v8::Value>>,
    interface_name: &str,
) -> Option<V8StructuredClonePayload> {
    let transfers = parse_post_message_transfer_list(scope, transfer_arg, interface_name, None)?;
    transfers.serialize(scope, value)
}

pub(crate) fn prepare_value_for_window_post_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    objects: Vec<v8::Local<'s, v8::Object>>,
    source_security: RuntimeMessageSourceSecurity,
) -> Option<PreparedStructuredClone<'s>> {
    let values = objects.into_iter().map(Into::into).collect();
    let transfers = parse_transfer_values(
        scope,
        values,
        TransferListOperation::PostMessage("Window"),
        None,
    )?;
    let mut prepared = prepare_for_window_post_message(
        scope,
        value,
        &transfers.wire_transfers(),
        source_security.shared_memory_agent_cluster(),
    )?;
    attach_runtime_message_source(prepared.metadata_mut(), source_security);
    Some(prepared)
}

fn empty_post_message_transfer_list<'s>() -> PostMessageTransferList<'s> {
    PostMessageTransferList {
        entries: Vec::new(),
    }
}

pub(crate) fn structured_deserialize_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: &V8StructuredClonePayload,
) -> Option<v8::Local<'s, v8::Value>> {
    deserialize_from_wire(scope, payload).ok()
}

type MessageEventParts<'s> = (v8::Local<'s, v8::Value>, v8::Local<'s, v8::Array>);

/// A decoding exception belongs to the receiving message task. Consume it
/// here so that all targets can deliver messageerror with a clean handler.
/// Only termination stops delivery entirely.
pub(crate) fn structured_deserialize_value_for_message_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: &V8StructuredClonePayload,
) -> moli_v8_util::js::PendingResult<Option<MessageEventParts<'s>>> {
    use moli_v8_util::js::{self, JsFailure};
    v8::tc_scope!(let scope, scope);
    let result = deserialize_message_event_from_wire(scope, payload);
    if js::propagate_termination(scope) {
        return Err(JsFailure::Terminated);
    }
    match result {
        Ok(parts) => Ok(Some(parts)),
        Err(JsFailure::Exception(())) => Ok(None),
        Err(JsFailure::Terminated) => Err(JsFailure::Terminated),
    }
}

pub(crate) fn current_runtime_message_origin(scope: &mut v8::PinScope<'_, '_>) -> Option<String> {
    RuntimeMessageSourceSecurity::current(scope).origin
}

pub(crate) unsafe extern "C" fn shared_array_buffer_constructor_enabled_callback(
    context: v8::Local<'_, v8::Context>,
) -> bool {
    if crate::common_runtime::CommonRuntimeBinding::from_context(context).is_none() {
        return false;
    }
    v8::callback_scope!(unsafe scope, context);
    let scope = &mut v8::ContextScope::new(scope, context);
    RuntimeMessageSourceSecurity::current(scope)
        .shared_memory_agent_cluster()
        .is_some()
}

fn wasm_module_message_allowed_for_target(
    payload: &V8StructuredClonePayload,
    target: &RuntimeMessageSourceSecurity,
) -> bool {
    if !payload.metadata.contains_wasm_module || !payload.metadata.origin_check_required {
        return true;
    }
    if payload.metadata.locked_to_sender_agent_cluster
        && payload.metadata.sender_agent_cluster != Some(target.agent_cluster)
    {
        return false;
    }
    match (
        payload.metadata.sender_origin.as_deref(),
        target.origin.as_deref(),
    ) {
        (Some("null"), Some("null")) => matches!(
            (&payload.metadata.sender_opaque_origin, &target.opaque_origin),
            (Some(sender), Some(target)) if sender == target
        ),
        (Some(sender), Some(target)) => sender == target,
        _ => false,
    }
}

pub(crate) fn runtime_message_allowed_for_target(
    payload: &V8StructuredClonePayload,
    target: &RuntimeMessageSourceSecurity,
) -> bool {
    payload.shared_memory_allowed_for_target(target)
        && wasm_module_message_allowed_for_target(payload, target)
}

pub(crate) fn runtime_message_allowed_for_current_target(
    scope: &mut v8::PinScope<'_, '_>,
    payload: &V8StructuredClonePayload,
) -> bool {
    !payload.requires_runtime_message_security()
        || runtime_message_allowed_for_target(
            payload,
            &RuntimeMessageSourceSecurity::current(scope),
        )
}

fn attach_runtime_message_source(
    metadata: &mut StructuredCloneMetadata,
    source_security: RuntimeMessageSourceSecurity,
) {
    if metadata.contains_wasm_module && metadata.origin_check_required {
        metadata.sender_origin = source_security.origin;
        metadata.sender_opaque_origin = source_security.opaque_origin;
        metadata.sender_agent_cluster = Some(source_security.agent_cluster);
    }
}

pub(crate) fn structured_clone_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let bytes = structured_serialize_value(scope, value)?;
    structured_deserialize_value(scope, &bytes)
}

pub(in crate::context_bootstrap) fn structured_clone_with_transfer_objects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    objects: Vec<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Value>> {
    if objects.is_empty() {
        return structured_clone_value(scope, value);
    }
    let transfers = parse_transfer_values(
        scope,
        objects.into_iter().map(Into::into).collect(),
        TransferListOperation::StructuredClone,
        None,
    )?;
    let payload =
        serialize_for_wire_for_runtime_with_transfers(scope, value, &transfers.wire_transfers())?;
    structured_deserialize_value(scope, &payload)
}

pub(crate) fn structured_clone_value_with_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    options: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let payload = structured_serialize_value_with_options(scope, value, options)?;
    structured_deserialize_value(scope, &payload)
}

pub(crate) fn structured_serialize_value_with_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    options: v8::Local<'s, v8::Value>,
) -> Option<V8StructuredClonePayload> {
    let transfers = parse_structured_clone_options_transfer_list(scope, options)?;
    serialize_for_wire_for_runtime_with_transfers(scope, value, &transfers.wire_transfers())
}

pub(crate) fn structured_clone_value_for_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let bytes = structured_serialize_value_for_storage(scope, value)?;
    structured_deserialize_value(scope, &bytes)
}

pub(in crate::context_bootstrap) fn parse_post_message_transfer_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transfer_arg: Option<v8::Local<'s, v8::Value>>,
    interface_name: &str,
    source_port: Option<v8::Local<'s, v8::Object>>,
) -> Option<PostMessageTransferList<'s>> {
    let Some(transfer_value) =
        resolve_post_message_transfer_value(scope, transfer_arg, interface_name)?
    else {
        return Some(empty_post_message_transfer_list());
    };
    let operation = TransferListOperation::PostMessage(interface_name);
    let sequence = transfer_sequence(scope, transfer_value, operation)?;

    parse_transfer_values(scope, sequence, operation, source_port)
}

fn parse_structured_clone_options_transfer_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options_arg: v8::Local<'s, v8::Value>,
) -> Option<PostMessageTransferList<'s>> {
    if options_arg.is_null_or_undefined() {
        return Some(empty_post_message_transfer_list());
    }
    let Ok(options) = v8::Local::<v8::Object>::try_from(options_arg) else {
        TransferListOperation::StructuredClone.throw_type_error(scope, "options is not an object.");
        return None;
    };
    let transfer_key = v8str(scope, "transfer").into();
    let transfer = options.get(scope, transfer_key)?;
    if transfer.is_undefined() {
        return Some(empty_post_message_transfer_list());
    }
    let operation = TransferListOperation::StructuredClone;
    let sequence = transfer_sequence(scope, transfer, operation)?;
    parse_transfer_values(scope, sequence, operation, None)
}

fn parse_transfer_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sequence: Vec<v8::Local<'s, v8::Value>>,
    operation: TransferListOperation<'_>,
    source_port: Option<v8::Local<'s, v8::Object>>,
) -> Option<PostMessageTransferList<'s>> {
    let mut entries = Vec::with_capacity(sequence.len());
    let mut seen: Vec<v8::Local<'s, v8::Value>> = Vec::new();
    for candidate in sequence {
        if candidate.is_null_or_undefined() {
            operation.throw_type_error(scope, "transfer list contains a null or undefined entry.");
            return None;
        }
        if seen
            .iter()
            .any(|existing| existing.strict_equals(candidate))
        {
            operation.throw_data_clone_error(
                scope,
                "transfer list contains duplicate transferable entries.",
            );
            return None;
        }
        if let Ok(buffer) = v8::Local::<v8::ArrayBuffer>::try_from(candidate) {
            #[cfg(feature = "webgpu")]
            if !buffer.was_detached()
                && crate::util::get_private_value(
                    scope,
                    buffer.into(),
                    crate::context_bootstrap::webgpu::DETACH_KEY,
                )
                .is_some()
            {
                operation.throw_type_error(scope, "Mapped GPU buffers cannot be transferred.");
                return None;
            }
            if !buffer.was_detached() && !buffer.is_detachable() {
                operation.throw_type_error(
                    scope,
                    "transfer list contains a non-transferable ArrayBuffer.",
                );
                return None;
            }
            seen.push(buffer.into());
            entries.push(WireTransfer::ArrayBuffer(buffer));
            continue;
        }
        if let Ok(object) = v8::Local::<v8::Object>::try_from(candidate) {
            match moli_webapi_declare::web_api_object_type(scope, object).map(|kind| kind.name()) {
                Some(kind @ ("ImageBitmap" | "OffscreenCanvas")) => {
                    let target = moli_webapi_declare::web_api_object_target(scope, object)?;
                    if seen
                        .iter()
                        .any(|existing| existing.strict_equals(target.into()))
                    {
                        operation.throw_data_clone_error(
                            scope,
                            "transfer list contains duplicate transferable entries.",
                        );
                        return None;
                    }
                    // Usability and detached state are checked by the transfer
                    // steps, after the message's observable getters have run.
                    seen.push(target.into());
                    entries.push(if kind == "OffscreenCanvas" {
                        WireTransfer::OffscreenCanvas(target)
                    } else {
                        WireTransfer::ImageBitmap(target)
                    });
                    continue;
                }
                Some("VideoFrame") => {
                    if moli_webapi::video_frame::is_closed(scope, object) {
                        operation.throw_data_clone_error(
                            scope,
                            "transfer list contains a closed VideoFrame.",
                        );
                        return None;
                    }
                    seen.push(object.into());
                    entries.push(WireTransfer::VideoFrame(object));
                    continue;
                }
                Some("AudioData") => {
                    let target = moli_webapi_declare::web_api_object_target(scope, object)?;
                    if seen
                        .iter()
                        .any(|existing| existing.strict_equals(target.into()))
                    {
                        operation.throw_data_clone_error(
                            scope,
                            "transfer list contains duplicate transferable entries.",
                        );
                        return None;
                    }
                    seen.push(target.into());
                    entries.push(WireTransfer::AudioData(target));
                    continue;
                }
                Some("MessagePort") => {
                    let target = moli_webapi_declare::web_api_object_target(scope, object)?;
                    if seen
                        .iter()
                        .any(|existing| existing.strict_equals(target.into()))
                    {
                        operation.throw_data_clone_error(
                            scope,
                            "transfer list contains duplicate transferable entries.",
                        );
                        return None;
                    }
                    // The sender still has identity after close, and a transfer
                    // during options conversion can move its endpoint elsewhere.
                    if source_port.is_some_and(|source| source.strict_equals(target.into())) {
                        operation.throw_data_clone_error(
                            scope,
                            "transfer list contains the source MessagePort.",
                        );
                        return None;
                    }
                    // Transfer state is checked after the message's getters.
                    // A closed connection still has transferable identity.
                    seen.push(target.into());
                    entries.push(WireTransfer::MessagePort(target));
                    continue;
                }
                Some("ReadableStream") => {
                    seen.push(object.into());
                    entries.push(WireTransfer::ReadableStream(object));
                    continue;
                }
                Some("WritableStream") => {
                    seen.push(object.into());
                    entries.push(WireTransfer::WritableStream(object));
                    continue;
                }
                Some("TransformStream") => {
                    seen.push(object.into());
                    entries.push(WireTransfer::TransformStream(object));
                    continue;
                }
                _ => {}
            }
        }
        operation
            .throw_data_clone_error(scope, "transfer list contains a non-transferable object.");
        return None;
    }
    Some(PostMessageTransferList { entries })
}

fn resolve_post_message_transfer_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transfer_arg: Option<v8::Local<'s, v8::Value>>,
    interface_name: &str,
) -> Option<Option<v8::Local<'s, v8::Value>>> {
    let Some(transfer_arg) = transfer_arg.filter(|value| !value.is_null_or_undefined()) else {
        return Some(None);
    };
    if transfer_arg.is_array() {
        return Some(Some(transfer_arg));
    }
    let Ok(object) = v8::Local::<v8::Object>::try_from(transfer_arg) else {
        throw_post_message_type_error(
            scope,
            interface_name,
            "parameter 2 is not an iterable object or options dictionary.",
        );
        return None;
    };
    let transfer_key = v8str(scope, "transfer").into();
    if object.has(scope, transfer_key).unwrap_or(false) {
        let transfer = object.get(scope, transfer_key)?;
        if transfer.is_null_or_undefined() {
            return Some(None);
        }
        return Some(Some(transfer));
    }
    if has_iterator(scope, object) {
        return Some(Some(transfer_arg));
    }
    Some(None)
}

fn transfer_sequence<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    operation: TransferListOperation<'_>,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    match webidl::convert::<webidl::Sequence<v8::Local<'s, v8::Value>>>(
        scope,
        value,
        operation.conversion_context(),
    ) {
        Ok(sequence) => Some(sequence.0),
        Err(error) => {
            if !error.is_pending_exception() {
                operation.throw_type_error(scope, "transfer list is not an iterable object.");
            }
            None
        }
    }
}

fn has_iterator<'s>(scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) -> bool {
    object
        .get(scope, v8::Symbol::get_iterator(scope).into())
        .is_some_and(|value| !value.is_null_or_undefined())
}

fn throw_post_message_type_error(
    scope: &mut v8::PinScope<'_, '_>,
    interface_name: &str,
    message: &str,
) {
    let formatted = format!("Failed to execute 'postMessage' on '{interface_name}': {message}");
    let message = v8_string(scope, &formatted).unwrap_or_else(|| v8::String::empty(scope));
    scope.throw_exception(v8::Exception::type_error(scope, message));
}

fn throw_data_clone_error(scope: &mut v8::PinScope<'_, '_>, message: &str) {
    let exception =
        crate::context_bootstrap::new_dom_exception_value(scope, message, "DataCloneError");
    scope.throw_exception(exception);
}

fn throw_post_message_data_clone_error(
    scope: &mut v8::PinScope<'_, '_>,
    interface_name: &str,
    message: &str,
) {
    let formatted = format!("Failed to execute 'postMessage' on '{interface_name}': {message}");
    let exception =
        crate::context_bootstrap::new_dom_exception_value(scope, &formatted, "DataCloneError");
    scope.throw_exception(exception);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structured_clone::{RuntimeMessageAgentCluster, StructuredCloneMetadata};
    use crate::{
        frame_owner_model::LocalWindowId, native_bridge::WindowExecutionContextOwner,
        resource_owner::ResourceOwnerId,
    };

    fn wasm_message(sender_origin: &str) -> V8StructuredClonePayload {
        let mut payload = V8StructuredClonePayload::default();
        payload.metadata = StructuredCloneMetadata {
            contains_wasm_module: true,
            origin_check_required: true,
            locked_to_sender_agent_cluster: true,
            sender_agent_cluster: Some(RuntimeMessageAgentCluster::WindowOrDedicatedWorker),
            sender_origin: Some(sender_origin.to_owned()),
            sender_opaque_origin: None,
        };
        payload
    }

    fn opaque_window(host: ResourceOwnerId, window: u64) -> RuntimeMessageSourceSecurity {
        RuntimeMessageSourceSecurity::window(
            "null".to_owned(),
            Some(RuntimeMessageOpaqueOrigin::window(
                host,
                WindowExecutionContextOwner::Frame(LocalWindowId(window)),
            )),
        )
    }

    #[test]
    fn wasm_module_message_opaque_windows_require_the_same_host_and_document() {
        let host = ResourceOwnerId::new();
        let sender = opaque_window(host, 1);
        let mut payload = wasm_message("null");
        attach_runtime_message_source(&mut payload.metadata, sender.clone());

        assert!(wasm_module_message_allowed_for_target(
            &payload,
            &opaque_window(host, 1),
        ));
        for target in [
            opaque_window(ResourceOwnerId::new(), 1),
            opaque_window(host, 2),
            RuntimeMessageSourceSecurity::window("null".to_owned(), None),
        ] {
            assert!(!wasm_module_message_allowed_for_target(&payload, &target));
        }
        payload.metadata.sender_opaque_origin = None;
        assert!(!wasm_module_message_allowed_for_target(&payload, &sender));
    }

    #[test]
    fn wasm_module_message_data_workers_require_the_same_resource_owner() {
        let creator = opaque_window(ResourceOwnerId::new(), 1);
        let script = url::Url::parse("data:text/javascript,onmessage=()=>{}").unwrap();
        let owner = ResourceOwnerId::new();
        let worker = |owner| {
            RuntimeMessageSourceSecurity::worker(
                Some(&script),
                Some(creator.clone()),
                owner,
                RuntimeMessageAgentCluster::WindowOrDedicatedWorker,
            )
        };
        let sender = worker(owner);
        assert!(sender.opaque_origin.is_some());
        let mut payload = wasm_message("null");
        attach_runtime_message_source(&mut payload.metadata, sender);

        assert!(wasm_module_message_allowed_for_target(
            &payload,
            &worker(owner),
        ));
        for target in [
            worker(ResourceOwnerId::new()),
            creator,
            opaque_window(owner, 1),
        ] {
            assert!(!wasm_module_message_allowed_for_target(&payload, &target));
        }
    }

    #[test]
    fn wasm_module_message_blob_workers_inherit_origin_but_check_agent_cluster_separately() {
        let creator = opaque_window(ResourceOwnerId::new(), 1);
        let script = url::Url::parse("blob:null/00000000-0000-0000-0000-000000000001").unwrap();
        let mut payload = wasm_message("null");
        attach_runtime_message_source(&mut payload.metadata, creator.clone());

        for agent_cluster in [
            RuntimeMessageAgentCluster::WindowOrDedicatedWorker,
            RuntimeMessageAgentCluster::SharedWorker,
            RuntimeMessageAgentCluster::ServiceWorker,
        ] {
            let child = RuntimeMessageSourceSecurity::worker(
                Some(&script),
                Some(creator.clone()),
                ResourceOwnerId::new(),
                agent_cluster,
            );
            let nested = RuntimeMessageSourceSecurity::worker(
                Some(&script),
                Some(child.clone()),
                ResourceOwnerId::new(),
                agent_cluster,
            );
            for target in [child, nested] {
                assert_eq!(target.opaque_origin, creator.opaque_origin);
                assert_eq!(target.agent_cluster, agent_cluster);
                assert_eq!(
                    wasm_module_message_allowed_for_target(&payload, &target),
                    agent_cluster == RuntimeMessageAgentCluster::WindowOrDedicatedWorker,
                );
            }
        }
    }

    #[test]
    fn wasm_module_message_origin_check_allows_exact_origin_only_by_default() {
        let payload = wasm_message("https://example.test");

        assert!(wasm_module_message_allowed_for_target(
            &payload,
            &RuntimeMessageSourceSecurity::window("https://example.test".to_owned(), None),
        ));
        assert!(!wasm_module_message_allowed_for_target(
            &payload,
            &RuntimeMessageSourceSecurity::window("https://www.example.test".to_owned(), None),
        ));
        assert!(!wasm_module_message_allowed_for_target(
            &payload,
            &RuntimeMessageSourceSecurity::window("null".to_owned(), None),
        ));
    }

    #[test]
    fn wasm_module_message_origin_check_rejects_cross_origin_in_same_agent_cluster() {
        let payload = wasm_message("https://www.example.test");
        assert!(!wasm_module_message_allowed_for_target(
            &payload,
            &RuntimeMessageSourceSecurity::window("https://child.example.test".to_owned(), None),
        ));
        assert!(!wasm_module_message_allowed_for_target(
            &payload,
            &RuntimeMessageSourceSecurity::window("https://www.example.test:8443".to_owned(), None),
        ));
    }

    #[test]
    fn wasm_module_message_origin_check_rejects_different_agent_cluster() {
        let payload = wasm_message("https://example.test");

        for target_agent_cluster in [
            RuntimeMessageAgentCluster::SharedWorker,
            RuntimeMessageAgentCluster::ServiceWorker,
        ] {
            assert!(!wasm_module_message_allowed_for_target(
                &payload,
                &RuntimeMessageSourceSecurity {
                    origin: Some("https://example.test".to_owned()),
                    opaque_origin: None,
                    agent_cluster: target_agent_cluster,
                    shared_memory_group: None,
                },
            ));
        }
    }
}
