use crate::context_bootstrap::{
    WebTransportErrorClonePayload, WebTransportErrorSource,
    build_web_transport_error_from_clone_payload, web_transport_error_clone_payload_from_object,
};
use moli_v8_util::js::{self, JsFailure, PendingResult};
use moli_webapi::audio_data::{self, AudioDataClonePayload, AudioDataInfo, AudioSampleFormat};
use moli_webapi::encoded_chunk::{self, ChunkClonePayload, ChunkType};
use moli_webapi::image_bitmap;
use moli_webapi::video_frame::{self, VideoFrameClonePayload};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fmt,
    rc::Rc,
    sync::Arc,
};

use crate::{
    context_bootstrap::{
        CryptoKeyAlgorithmClonePayload, CryptoKeyClonePayload, FileSystemFileSnapshotClonePayload,
        FileSystemHandleClonePayload, GeometryClonePayload, ImageDataClonePayload,
        ReadableStreamClonePayload, RuntimeMessageSourceSecurity, SharedMemoryAgentCluster,
        TransferredMessagePort, TransformStreamClonePayload, WritableStreamClonePayload,
        attach_file_system_file_snapshot_clone_payload, build_dom_exception_object,
        build_file_list_object,
        build_file_system_handle_from_clone_payload, build_geometry_object_from_clone_payload,
        build_geometry_quad_from_cloned_points, build_image_data_object_from_clone_payload,
        build_image_data_object_from_legacy_bytes, build_quota_exceeded_error_object, build_readable_stream_clone_shell,
        build_transform_stream_clone_shell, build_writable_stream_clone_shell,
        crypto_key_clone_payload_from_object, crypto_key_object_from_clone_payload,
        detach_message_port_owner_for_transfer, detach_transferred_message_port,
        discard_message_port_channel, dom_exception_clone_fields,
        ensure_message_port_wrapper_for_id, file_list_files_from_object,
        file_system_file_snapshot_clone_payload_from_object,
        file_system_handle_clone_payload_from_object, geometry_clone_payload_from_instance,
        geometry_quad_clone_points_from_instance, image_data_clone_payload_from_object,
        initialize_readable_stream_clone_shell, initialize_transform_stream_clone_shell,
        initialize_writable_stream_clone_shell, message_port_transfer_from_object,
        new_disconnected_message_port_object, new_dom_exception_value,
        prepare_readable_stream_transfer, prepare_transform_stream_transfer,
        prepare_writable_stream_transfer, quota_exceeded_error_clone_fields,
    },
    types::MessagePortId,
};
pub(crate) use moli_structured_clone::{
    StructuredCloneBytes as StructuredCloneWireBytes, TransferredArrayBuffer,
};
use v8::{ValueDeserializerHelper, ValueSerializerHelper};

const HOST_OBJECT_TAG_MESSAGE_PORT: u32 = 1;
pub(crate) const HOST_OBJECT_TAG_IMAGE_DATA: u32 = 2;
pub(crate) const HOST_OBJECT_TAG_IMAGE_BITMAP: u32 = 27;
pub(crate) const HOST_OBJECT_TAG_CRYPTO_KEY: u32 = 3;
const HOST_OBJECT_TAG_READABLE_STREAM: u32 = 4;
pub(crate) const HOST_OBJECT_TAG_BLOB: u32 = 5;
pub(crate) const HOST_OBJECT_TAG_DOM_EXCEPTION: u32 = 6;
pub(crate) const HOST_OBJECT_TAG_FILE_SYSTEM_HANDLE: u32 = 7;
pub(crate) const HOST_OBJECT_TAG_QUOTA_EXCEEDED_ERROR: u32 = 8;
const HOST_OBJECT_TAG_WRITABLE_STREAM: u32 = 9;
const HOST_OBJECT_TAG_TRANSFORM_STREAM: u32 = 10;
#[cfg(feature = "webgpu")]
const HOST_OBJECT_TAG_OFFSCREEN_CANVAS: u32 = 26;
const HOST_OBJECT_TAG_AUDIO_DATA: u32 = 24;
const HOST_OBJECT_TAG_ENCODED_AUDIO_CHUNK: u32 = 25;
pub(crate) const HOST_OBJECT_TAG_WEB_TRANSPORT_ERROR: u32 = 14;
pub(crate) const HOST_OBJECT_TAG_GEOMETRY: u32 = 11;
pub(crate) const HOST_OBJECT_TAG_FILE_LIST: u32 = 12;
const HOST_OBJECT_TAG_TRANSFERRED_MESSAGE_PORT: u32 = 22;
const HOST_OBJECT_TAG_TRANSFERRED_IMAGE_BITMAP: u32 = 28;
const HOST_OBJECT_TAG_RTC_ENCODED_AUDIO_FRAME: u32 = 16;
const HOST_OBJECT_TAG_RTC_ENCODED_VIDEO_FRAME: u32 = 17;
const HOST_OBJECT_TAG_VIDEO_FRAME: u32 = 15;
const HOST_OBJECT_TAG_ENCODED_VIDEO_CHUNK: u32 = 13;
const HOST_OBJECT_TAG_RTC_CERTIFICATE: u32 = 18;
pub(crate) const HOST_OBJECT_TAG_IMAGE_DATA_GRAPH: u32 = 19;

const GEOMETRY_KIND_DOM_POINT_READONLY: u32 = 0;
const GEOMETRY_KIND_DOM_POINT: u32 = 1;
const GEOMETRY_KIND_DOM_RECT_READONLY: u32 = 2;
const GEOMETRY_KIND_DOM_RECT: u32 = 3;
const GEOMETRY_KIND_DOM_QUAD: u32 = 4;
const GEOMETRY_KIND_DOM_MATRIX_READONLY: u32 = 5;
const GEOMETRY_KIND_DOM_MATRIX: u32 = 6;
// Kind 4 remains readable for existing numeric Quad payloads.
const GEOMETRY_KIND_DOM_QUAD_REFERENCES: u32 = 7;

#[derive(Clone, Debug, Default)]
pub(crate) struct V8StructuredClonePayload {
    pub(crate) base: StructuredCloneWireBytes<TransferredMessagePort>,
    shared_array_buffers: Option<ClonedSharedArrayBuffers>,
    image_bitmaps: Vec<TransferredImageBitmap>,
    wasm_modules: Vec<ClonedWasmModule>,
    #[cfg(feature = "webgpu")]
    canvases: Vec<crate::context_bootstrap::webgpu::canvas::Transfer>,
    readable_streams: Vec<ClonedReadableStream>,
    writable_streams: Vec<ClonedWritableStream>,
    transform_streams: Vec<ClonedTransformStream>,
    blobs: Vec<ClonedBlob>,
    file_system_handles: Vec<ClonedFileSystemHandle>,
    rtc_certificates: Vec<ClonedCertificate>,
    pub(crate) metadata: StructuredCloneMetadata,
}

impl V8StructuredClonePayload {
    pub(crate) fn requires_runtime_message_security(&self) -> bool {
        self.shared_array_buffers.is_some()
            || self.metadata.contains_wasm_module && self.metadata.origin_check_required
    }

    pub(crate) fn shared_memory_allowed_for_target(
        &self,
        target: &RuntimeMessageSourceSecurity,
    ) -> bool {
        self.shared_array_buffers.as_ref().is_none_or(|shared| {
            target.shared_memory_agent_cluster().as_ref() == Some(&shared.cluster)
        })
    }

    pub(crate) fn transferred_message_port_ids(&self) -> impl Iterator<Item = MessagePortId> + '_ {
        self.base
            .transferred_message_ports
            .iter()
            .filter_map(|port| match port {
                TransferredMessagePort::Endpoint(id) => Some(*id),
                TransferredMessagePort::Closed => None,
            })
    }

    pub(crate) fn transferred_stream_port_ids(&self) -> impl Iterator<Item = MessagePortId> + '_ {
        self.readable_streams
            .iter()
            .map(|stream| stream.payload.port_id())
            .chain(
                self.writable_streams
                    .iter()
                    .map(|stream| stream.payload.port_id()),
            )
            .chain(
                self.transform_streams
                    .iter()
                    .flat_map(|stream| stream.payload.port_ids()),
            )
    }
}

/// Only closed-port attachments need a per-deserialization identity cache.
/// Ordinary endpoints continue to use their existing native wrapper registry.
#[derive(Clone, Default)]
struct ClosedMessagePortObjects(Rc<RefCell<HashMap<u32, ClosedPortObject>>>);

struct ClosedPortObject {
    id: MessagePortId,
    object: v8::Global<v8::Object>,
}

impl ClosedMessagePortObjects {
    fn discard(&self, scope: &mut v8::PinScope<'_, '_>) {
        for (_, port) in self.0.borrow_mut().drain() {
            discard_message_port_channel(scope, port.id);
        }
    }

    fn for_payload(payload: &V8StructuredClonePayload) -> Option<Self> {
        payload
            .base
            .transferred_message_ports
            .iter()
            .any(|port| matches!(port, TransferredMessagePort::Closed))
            .then(Self::default)
    }

    fn get<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        index: u32,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if let Some(port) = self.0.borrow().get(&index) {
            return Some(v8::Local::new(scope, &port.object));
        }
        let (id, object) = new_disconnected_message_port_object(scope)?;
        self.0.borrow_mut().insert(
            index,
            ClosedPortObject {
                id,
                object: v8::Global::new(scope, object),
            },
        );
        Some(object)
    }
}

fn transferred_message_port_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    port: TransferredMessagePort,
    index: u32,
    closed: Option<&ClosedMessagePortObjects>,
) -> Option<v8::Local<'s, v8::Object>> {
    match port {
        TransferredMessagePort::Endpoint(id) => ensure_message_port_wrapper_for_id(scope, id),
        TransferredMessagePort::Closed => closed?.get(scope, index),
    }
}

#[derive(Clone)]
struct StoredCloneAttachments {
    blobs: Vec<ClonedBlob>,
    file_system_handles: Vec<ClonedFileSystemHandle>,
    rtc_certificates: Vec<ClonedCertificate>,
}

/// History retains serialized bytes and native capabilities, never a live JS
/// graph. Storage serialization rejects transferred objects and Wasm modules.
pub(crate) fn serialize_history_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<moli_history::SerializedScriptValue> {
    let payload = serialize_for_wire_for_storage(scope, value)?;
    Some(moli_history::SerializedScriptValue::new(
        payload.base.wire_bytes,
        StoredCloneAttachments {
            blobs: payload.blobs,
            file_system_handles: payload.file_system_handles,
            rtc_certificates: payload.rtc_certificates,
        },
    ))
}

pub(crate) fn deserialize_history_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &moli_history::SerializedScriptValue,
) -> Option<v8::Local<'s, v8::Value>> {
    let attachments = value.attachments::<StoredCloneAttachments>()?;
    let payload = V8StructuredClonePayload {
        base: StructuredCloneWireBytes {
            wire_bytes: value.bytes().to_vec(),
            ..Default::default()
        },
        blobs: attachments.blobs.clone(),
        file_system_handles: attachments.file_system_handles.clone(),
        rtc_certificates: attachments.rtc_certificates.clone(),
        ..Default::default()
    };
    deserialize_from_wire(scope, &payload).ok()
}

#[derive(Clone)]
struct ClonedWasmModule {
    clone_id: u32,
    compiled_module: Arc<v8::CompiledWasmModule>,
    instantiation_exceeds_v8_limit: bool,
}

#[derive(Clone, Debug)]
struct ClonedSharedArrayBuffers {
    cluster: SharedMemoryAgentCluster,
    backing_stores: Vec<SharedArrayBufferBackingStore>,
}

#[derive(Clone, Debug)]
struct SharedArrayBufferBackingStore(v8::SharedRef<v8::BackingStore>);

// Only SharedArrayBuffer backing stores enter this wrapper. The C++ shared
// pointer manages their lifetime across isolates. Rust never reads or writes
// the buffer bytes through this wrapper.
unsafe impl Send for SharedArrayBufferBackingStore {}
unsafe impl Sync for SharedArrayBufferBackingStore {}

#[derive(Clone, Debug)]
struct TransferredImageBitmap {
    width: u32,
    height: u32,
    pixels: v8::SharedRef<v8::BackingStore>,
}

// SAFETY: Only fixed-size, private ImageBitmap pixels enter this wrapper.
// Snapshots can share the allocation, but never write to it or expose its
// ArrayBuffer to script. close() drops a reference. The V8 shared pointer
// keeps the pixels alive across isolates, including after the sender exits.
unsafe impl Send for TransferredImageBitmap {}
unsafe impl Sync for TransferredImageBitmap {}

impl TransferredImageBitmap {
    fn capture<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<Self> {
        let (width, height, rgba) = image_bitmap_payload(scope, object)?;
        let pixels = rgba.get_backing_store();
        if pixels.is_shared()
            || pixels.is_resizable_by_user_javascript()
            || moli_canvas::byte_len(width, height) != Some(pixels.byte_length())
        {
            throw_data_clone_exception(scope, "Invalid ImageBitmap storage.");
            return None;
        }
        Some(Self {
            width,
            height,
            pixels,
        })
    }

    fn restore<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
        if !crate::context_bootstrap::exposed_interfaces::is_realm_interface_exposed(
            scope,
            "ImageBitmap",
        ) {
            return None;
        }
        let rgba = v8::ArrayBuffer::with_backing_store(scope, &self.pixels);
        image_bitmap::build_image_bitmap_from_rgba(scope, self.width, self.height, rgba, true)
    }
}

#[derive(Clone, Debug)]
struct ClonedReadableStream {
    clone_id: u32,
    payload: ReadableStreamClonePayload,
}

#[derive(Clone, Debug)]
struct ClonedWritableStream {
    clone_id: u32,
    payload: WritableStreamClonePayload,
}

#[derive(Clone, Debug)]
struct ClonedTransformStream {
    clone_id: u32,
    payload: TransformStreamClonePayload,
}

enum DeferredStreamMaterialization {
    Readable {
        shell: v8::Global<v8::Object>,
        payload: ReadableStreamClonePayload,
    },
    Writable {
        shell: v8::Global<v8::Object>,
        payload: WritableStreamClonePayload,
    },
    Transform {
        shell: v8::Global<v8::Object>,
        payload: TransformStreamClonePayload,
    },
}

impl DeferredStreamMaterialization {
    fn initialize<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> PendingResult<()> {
        match self {
            Self::Readable { shell, payload } => {
                let shell = v8::Local::new(scope, shell);
                initialize_readable_stream_clone_shell(scope, shell, payload)
            }
            Self::Writable { shell, payload } => {
                let shell = v8::Local::new(scope, shell);
                initialize_writable_stream_clone_shell(scope, shell, payload)
            }
            Self::Transform { shell, payload } => {
                let shell = v8::Local::new(scope, shell);
                initialize_transform_stream_clone_shell(scope, shell, payload)
            }
        }
    }

    fn record_port_ids(&self, port_ids: &mut HashSet<MessagePortId>) {
        match self {
            Self::Readable { payload, .. } => {
                port_ids.insert(payload.port_id());
            }
            Self::Writable { payload, .. } => {
                port_ids.insert(payload.port_id());
            }
            Self::Transform { payload, .. } => {
                port_ids.extend(payload.port_ids());
            }
        }
    }
}

fn discard_all_transferred_stream_channels(
    scope: &mut v8::PinScope<'_, '_>,
    payload: &V8StructuredClonePayload,
) {
    for stream in &payload.readable_streams {
        stream.payload.discard_port(scope);
    }
    for stream in &payload.writable_streams {
        stream.payload.discard_port(scope);
    }
    for stream in &payload.transform_streams {
        stream.payload.discard_ports(scope);
    }
}

fn discard_unclaimed_transferred_stream_channels(
    scope: &mut v8::PinScope<'_, '_>,
    payload: &V8StructuredClonePayload,
    materializations: &[DeferredStreamMaterialization],
) {
    let mut claimed_port_ids = HashSet::new();
    for materialization in materializations {
        materialization.record_port_ids(&mut claimed_port_ids);
    }
    for stream in &payload.readable_streams {
        if !claimed_port_ids.contains(&stream.payload.port_id()) {
            stream.payload.discard_port(scope);
        }
    }
    for stream in &payload.writable_streams {
        if !claimed_port_ids.contains(&stream.payload.port_id()) {
            stream.payload.discard_port(scope);
        }
    }
    for stream in &payload.transform_streams {
        let port_ids = stream.payload.port_ids();
        if port_ids
            .iter()
            .all(|port_id| !claimed_port_ids.contains(port_id))
        {
            stream.payload.discard_ports(scope);
        }
    }
}

#[derive(Clone, Debug)]
struct ClonedBlob {
    clone_id: u32,
    payload: BlobClonePayload,
}

#[derive(Clone, Debug)]
struct ClonedFileSystemHandle {
    clone_id: u32,
    payload: FileSystemHandleClonePayload,
}

#[derive(Clone, Debug)]
struct ClonedCertificate {
    clone_id: u32,
    payload: crate::context_bootstrap::rtc_certificate::CertificatePayload,
}

#[derive(Clone, Debug)]
pub(crate) enum BlobClonePayload {
    Blob {
        bytes: moli_file_api::BlobData,
        mime_type: String,
    },
    File {
        bytes: moli_file_api::BlobData,
        mime_type: String,
        name: String,
        relative_path: String,
        last_modified: f64,
        opfs_snapshot: Option<FileSystemFileSnapshotClonePayload>,
    },
}

impl fmt::Debug for ClonedWasmModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClonedWasmModule")
            .field("clone_id", &self.clone_id)
            .field(
                "instantiation_exceeds_v8_limit",
                &self.instantiation_exceeds_v8_limit,
            )
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default)]
struct ClonedWasmModuleStore {
    next_id: u32,
    modules: Vec<ClonedWasmModule>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StructuredClonePolicy {
    Runtime,
    RuntimeMessage,
    Storage,
}

impl StructuredClonePolicy {
    fn allows_wasm_module(self) -> bool {
        matches!(self, Self::Runtime | Self::RuntimeMessage)
    }

    fn metadata_for_wasm_modules(self, contains_wasm_module: bool) -> StructuredCloneMetadata {
        StructuredCloneMetadata {
            contains_wasm_module,
            origin_check_required: contains_wasm_module && self == Self::RuntimeMessage,
            locked_to_sender_agent_cluster: contains_wasm_module && self == Self::RuntimeMessage,
            sender_agent_cluster: None,
            sender_origin: None,
            sender_opaque_origin: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RuntimeMessageAgentCluster {
    WindowOrDedicatedWorker,
    SharedWorker,
    ServiceWorker,
}

/// Native opaque security-origin identity, independent of storage partitions
/// and their nonces. Window ids are owner-local, so include the host identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RuntimeMessageOpaqueOrigin {
    owner: RuntimeOpaqueOriginOwner,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RuntimeOpaqueOriginOwner {
    Window {
        host: crate::resource_owner::ResourceOwnerId,
        window: crate::native_bridge::WindowExecutionContextOwner,
    },
    Worker(crate::resource_owner::ResourceOwnerId),
}

impl RuntimeMessageOpaqueOrigin {
    pub(crate) fn window(
        host: crate::resource_owner::ResourceOwnerId,
        window: crate::native_bridge::WindowExecutionContextOwner,
    ) -> Arc<Self> {
        Arc::new(Self {
            owner: RuntimeOpaqueOriginOwner::Window { host, window },
        })
    }

    pub(crate) fn worker(owner: crate::resource_owner::ResourceOwnerId) -> Arc<Self> {
        Arc::new(Self {
            owner: RuntimeOpaqueOriginOwner::Worker(owner),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct StructuredCloneMetadata {
    pub(crate) contains_wasm_module: bool,
    pub(crate) origin_check_required: bool,
    pub(crate) locked_to_sender_agent_cluster: bool,
    pub(crate) sender_agent_cluster: Option<RuntimeMessageAgentCluster>,
    pub(crate) sender_origin: Option<String>,
    pub(crate) sender_opaque_origin: Option<Arc<RuntimeMessageOpaqueOrigin>>,
}

struct WireSerializer<'a> {
    image_bitmap_transfers: &'a [v8::Local<'a, v8::Object>],
    image_bitmaps: &'a RefCell<Vec<TransferredImageBitmap>>,
    transferred_message_ports: Vec<v8::Global<v8::Object>>,
    #[cfg(feature = "webgpu")]
    allowed_canvases: Vec<v8::Global<v8::Object>>,
    allowed_readable_streams: Vec<v8::Global<v8::Object>>,
    allowed_writable_streams: Vec<v8::Global<v8::Object>>,
    allowed_transform_streams: Vec<v8::Global<v8::Object>>,
    policy: StructuredClonePolicy,
    shared_memory_source: SharedMemorySource,
    shared_array_buffers: Rc<RefCell<Option<ClonedSharedArrayBuffers>>>,
    wasm_modules: Rc<RefCell<ClonedWasmModuleStore>>,
    blobs: Rc<RefCell<ClonedBlobStore>>,
    file_system_handles: Rc<RefCell<ClonedFileSystemHandleStore>>,
    rtc_certificates: Rc<RefCell<Vec<ClonedCertificate>>>,
}

enum SharedMemorySource {
    CurrentRealm,
    WindowSender(Option<SharedMemoryAgentCluster>),
}

#[derive(Clone, Debug, Default)]
struct ClonedBlobStore {
    next_id: u32,
    blobs: Vec<ClonedBlob>,
    sources: Vec<ClonedBlobSource>,
}

struct ClonedBlobSource {
    clone_id: u32,
    object: v8::Global<v8::Object>,
}

#[derive(Clone, Debug, Default)]
struct ClonedFileSystemHandleStore {
    next_id: u32,
    handles: Vec<ClonedFileSystemHandle>,
}

impl WireSerializer<'_> {
    fn store_blob_clone<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        payload: BlobClonePayload,
    ) -> Option<u32> {
        let mut store = self.blobs.borrow_mut();
        if let Some(source) = store
            .sources
            .iter()
            .find(|source| v8::Local::new(scope, &source.object).strict_equals(object.into()))
        {
            return Some(source.clone_id);
        }

        let clone_id = store.next_id;
        let Some(next_id) = store.next_id.checked_add(1) else {
            drop(store);
            throw_data_clone_exception(scope, "Too many Blob or File objects in structured clone.");
            return None;
        };
        store.next_id = next_id;
        store.blobs.push(ClonedBlob { clone_id, payload });
        store.sources.push(ClonedBlobSource {
            clone_id,
            object: v8::Global::new(scope, object),
        });
        Some(clone_id)
    }
}

impl v8::ValueSerializerImpl for WireSerializer<'_> {
    fn throw_data_clone_error<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        message: v8::Local<'s, v8::String>,
    ) {
        let message = message.to_rust_string_lossy(scope);
        let exception = new_dom_exception_value(scope, &message, "DataCloneError");
        scope.throw_exception(exception);
    }

    fn has_custom_host_object(&self, _isolate: &v8::Isolate) -> bool {
        true
    }

    fn is_host_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<bool> {
        Some(moli_webapi_declare::web_api_object_type(scope, object).is_some())
    }

    fn write_host_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        serializer: &dyn v8::ValueSerializerHelper,
    ) -> Option<bool> {
        let instance = moli_webapi_declare::WebApiInstance::from_object(scope, object);
        match instance.map(|instance| instance.ty().name()) {
            Some("WebTransportError") => {
                if let Some(payload) = web_transport_error_clone_payload_from_object(scope, object)
                {
                    write_web_transport_error_payload(serializer, &payload);
                    return Some(true);
                }
            }
            Some("MessagePort") => {
                let target = instance?.target();
                let Some(index) = self
                    .transferred_message_ports
                    .iter()
                    .position(|port| v8::Local::new(scope, port).strict_equals(target.into()))
                else {
                    throw_data_clone_exception(
                        scope,
                        "MessagePort must be listed in the postMessage transfer list.",
                    );
                    return None;
                };
                serializer.write_uint32(HOST_OBJECT_TAG_TRANSFERRED_MESSAGE_PORT);
                serializer.write_uint32(index as u32);
                return Some(true);
            }
            Some(
                "DOMPoint" | "DOMPointReadOnly" | "DOMRect" | "DOMRectReadOnly" | "DOMQuad"
                | "DOMMatrix" | "DOMMatrixReadOnly",
            ) => {
                return write_geometry_clone_object(scope, instance?, serializer);
            }
            Some("ImageBitmap") if self.image_bitmap_transfers.contains(&instance?.target()) => {
                let bitmap = TransferredImageBitmap::capture(scope, object)?;
                let mut bitmaps = self.image_bitmaps.borrow_mut();
                serializer.write_uint32(HOST_OBJECT_TAG_TRANSFERRED_IMAGE_BITMAP);
                serializer.write_uint32(bitmaps.len() as u32);
                bitmaps.push(bitmap);
                return Some(true);
            }
            Some("ImageData") => {
                if let Some(payload) = image_data_clone_payload_from_object(scope, object) {
                    return write_image_data_payload(scope, serializer, payload);
                }
            }
            Some("ImageBitmap") => {
                return write_image_bitmap_payload(scope, object, serializer);
            }
            Some("VideoFrame") => {
                if self.policy == StructuredClonePolicy::Storage {
                    throw_data_clone_exception(scope, "VideoFrame cannot be stored.");
                    return None;
                }
                let Some(payload) = video_frame::clone_payload_from_object(scope, object) else {
                    throw_data_clone_exception(scope, "A closed VideoFrame cannot be cloned.");
                    return None;
                };
                serializer.write_uint32(HOST_OBJECT_TAG_VIDEO_FRAME);
                write_raw_vec(
                    serializer,
                    &serde_json::to_vec(&payload.info).expect("native frame metadata"),
                );
                write_raw_vec(serializer, &payload.bytes);
                return Some(true);
            }
            Some("AudioData") => {
                if self.policy == StructuredClonePolicy::Storage {
                    throw_data_clone_exception(scope, "AudioData cannot be stored.");
                    return None;
                }
                let Some(payload) = audio_data::clone_payload_from_object(scope, object) else {
                    throw_data_clone_exception(scope, "A closed AudioData cannot be cloned.");
                    return None;
                };
                write_audio_data_payload(serializer, payload);
                return Some(true);
            }
            Some(name @ ("EncodedAudioChunk" | "EncodedVideoChunk")) => {
                if self.policy == StructuredClonePolicy::Storage {
                    throw_data_clone_exception(scope, &format!("{name} cannot be stored."));
                    return None;
                }
                let (tag, payload) = if name == "EncodedAudioChunk" {
                    (
                        HOST_OBJECT_TAG_ENCODED_AUDIO_CHUNK,
                        encoded_chunk::audio::clone_payload_from_object(scope, object),
                    )
                } else {
                    (
                        HOST_OBJECT_TAG_ENCODED_VIDEO_CHUNK,
                        encoded_chunk::video::clone_payload_from_object(scope, object),
                    )
                };
                if let Some(payload) = payload {
                    write_encoded_chunk_payload(serializer, tag, payload);
                    return Some(true);
                }
            }
            Some(name @ ("RTCEncodedAudioFrame" | "RTCEncodedVideoFrame")) => {
                if self.policy == StructuredClonePolicy::Storage {
                    throw_data_clone_exception(scope, "RTC encoded frames cannot be stored.");
                    return None;
                }
                use crate::context_bootstrap::encoded_frames::{FrameKind, write_clone};
                let (tag, kind) = if name == "RTCEncodedAudioFrame" {
                    (HOST_OBJECT_TAG_RTC_ENCODED_AUDIO_FRAME, FrameKind::Audio)
                } else {
                    (HOST_OBJECT_TAG_RTC_ENCODED_VIDEO_FRAME, FrameKind::Video)
                };
                serializer.write_uint32(tag);
                return write_clone(scope, object, serializer, kind);
            }
            Some("RTCCertificate") => {
                let payload =
                    crate::context_bootstrap::rtc_certificate::payload_from_object(scope, object)?;
                let mut certificates = self.rtc_certificates.borrow_mut();
                let Ok(clone_id) = u32::try_from(certificates.len()) else {
                    throw_data_clone_exception(
                        scope,
                        "Too many certificate handles in structured clone.",
                    );
                    return None;
                };
                certificates.push(ClonedCertificate { clone_id, payload });
                serializer.write_uint32(HOST_OBJECT_TAG_RTC_CERTIFICATE);
                serializer.write_uint32(clone_id);
                return Some(true);
            }
            Some("CryptoKey") => {
                if write_crypto_key_payload(scope, object, serializer).is_some() {
                    return Some(true);
                }
            }
            #[cfg(feature = "webgpu")]
            Some("OffscreenCanvas") => {
                let Some(index) = self
                    .allowed_canvases
                    .iter()
                    .position(|canvas| v8::Local::new(scope, canvas).strict_equals(object.into()))
                else {
                    throw_data_clone_exception(scope, "OffscreenCanvas requires transfer.");
                    return None;
                };
                serializer.write_uint32(HOST_OBJECT_TAG_OFFSCREEN_CANVAS);
                serializer.write_uint32(u32::try_from(index).ok()?);
                return Some(true);
            }
            Some("ReadableStream") => {
                let Some(index) = self.allowed_readable_streams.iter().position(|allowed| {
                    v8::Local::new(scope, allowed).strict_equals(object.into())
                }) else {
                    throw_data_clone_exception(
                        scope,
                        "ReadableStream must be listed in the postMessage transfer list.",
                    );
                    return None;
                };
                let Ok(clone_id) = u32::try_from(index) else {
                    throw_data_clone_exception(
                        scope,
                        "Too many ReadableStreams in structured clone.",
                    );
                    return None;
                };
                serializer.write_uint32(HOST_OBJECT_TAG_READABLE_STREAM);
                serializer.write_uint32(clone_id);
                return Some(true);
            }
            Some("WritableStream") => {
                let Some(index) = self.allowed_writable_streams.iter().position(|allowed| {
                    v8::Local::new(scope, allowed).strict_equals(object.into())
                }) else {
                    throw_data_clone_exception(
                        scope,
                        "WritableStream must be listed in the postMessage transfer list.",
                    );
                    return None;
                };
                let Ok(clone_id) = u32::try_from(index) else {
                    throw_data_clone_exception(
                        scope,
                        "Too many WritableStreams in structured clone.",
                    );
                    return None;
                };
                serializer.write_uint32(HOST_OBJECT_TAG_WRITABLE_STREAM);
                serializer.write_uint32(clone_id);
                return Some(true);
            }
            Some("TransformStream") => {
                let Some(index) = self.allowed_transform_streams.iter().position(|allowed| {
                    v8::Local::new(scope, allowed).strict_equals(object.into())
                }) else {
                    throw_data_clone_exception(
                        scope,
                        "TransformStream must be listed in the postMessage transfer list.",
                    );
                    return None;
                };
                let Ok(clone_id) = u32::try_from(index) else {
                    throw_data_clone_exception(
                        scope,
                        "Too many TransformStreams in structured clone.",
                    );
                    return None;
                };
                serializer.write_uint32(HOST_OBJECT_TAG_TRANSFORM_STREAM);
                serializer.write_uint32(clone_id);
                return Some(true);
            }
            Some("FileList") => {
                let Some(files) = file_list_files_from_object(scope, object) else {
                    throw_data_clone_exception(scope, "Invalid FileList during structured clone.");
                    return None;
                };
                let Ok(length) = u32::try_from(files.len()) else {
                    throw_data_clone_exception(
                        scope,
                        "Too many Files in structured clone FileList.",
                    );
                    return None;
                };
                let mut clone_ids = Vec::with_capacity(files.len());
                for file in files {
                    let Some(payload @ BlobClonePayload::File { .. }) =
                        blob_clone_payload_from_object(scope, file)
                    else {
                        throw_data_clone_exception(
                            scope,
                            "FileList contains an invalid File during structured clone.",
                        );
                        return None;
                    };
                    clone_ids.push(self.store_blob_clone(scope, file, payload)?);
                }
                serializer.write_uint32(HOST_OBJECT_TAG_FILE_LIST);
                serializer.write_uint32(length);
                for clone_id in clone_ids {
                    serializer.write_uint32(clone_id);
                }
                return Some(true);
            }
            Some("Blob" | "File") => {
                if let Some(payload) = blob_clone_payload_from_object(scope, object) {
                    let index = self.store_blob_clone(scope, object, payload)?;
                    serializer.write_uint32(HOST_OBJECT_TAG_BLOB);
                    serializer.write_uint32(index);
                    return Some(true);
                }
            }
            Some("FileSystemFileHandle" | "FileSystemDirectoryHandle") => {
                if let Some(payload) = file_system_handle_clone_payload_from_object(scope, object) {
                    let mut store = self.file_system_handles.borrow_mut();
                    let clone_id = store.next_id;
                    let Some(next_id) = store.next_id.checked_add(1) else {
                        drop(store);
                        throw_data_clone_exception(
                            scope,
                            "Too many FileSystemHandles in structured clone.",
                        );
                        return None;
                    };
                    store.next_id = next_id;
                    store
                        .handles
                        .push(ClonedFileSystemHandle { clone_id, payload });
                    serializer.write_uint32(HOST_OBJECT_TAG_FILE_SYSTEM_HANDLE);
                    serializer.write_uint32(clone_id);
                    return Some(true);
                }
            }
            Some("QuotaExceededError")
                if write_quota_exceeded_error_payload(scope, object, serializer).is_some() =>
            {
                return Some(true);
            }
            Some("DOMException")
                if write_dom_exception_payload(scope, object, serializer).is_some() =>
            {
                return Some(true);
            }
            _ => {}
        }
        throw_data_clone_exception(scope, "Unsupported host object during structured clone.");
        None
    }

    fn get_shared_array_buffer_id<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        buffer: v8::Local<'s, v8::SharedArrayBuffer>,
    ) -> Option<u32> {
        if self.policy == StructuredClonePolicy::Storage {
            throw_data_clone_exception(
                scope,
                "A SharedArrayBuffer cannot be serialized for storage.",
            );
            return None;
        }

        let mut shared = self.shared_array_buffers.borrow_mut();
        let stores = match &mut *shared {
            Some(shared) => &mut shared.backing_stores,
            slot => {
                let cluster = match &self.shared_memory_source {
                    SharedMemorySource::CurrentRealm => {
                        RuntimeMessageSourceSecurity::current(scope).shared_memory_agent_cluster()
                    }
                    SharedMemorySource::WindowSender(cluster) => cluster.clone(),
                };
                let Some(cluster) = cluster else {
                    throw_data_clone_exception(
                        scope,
                        "Cloning SharedArrayBuffer requires cross-origin isolation.",
                    );
                    return None;
                };
                &mut slot
                    .insert(ClonedSharedArrayBuffers {
                        cluster,
                        backing_stores: Vec::new(),
                    })
                    .backing_stores
            }
        };
        let Ok(clone_id) = u32::try_from(stores.len()) else {
            throw_data_clone_exception(scope, "Too many SharedArrayBuffers in structured clone.");
            return None;
        };
        stores.push(SharedArrayBufferBackingStore(buffer.get_backing_store()));
        Some(clone_id)
    }

    fn get_wasm_module_transfer_id(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        module: v8::Local<v8::WasmModuleObject>,
    ) -> Option<u32> {
        if !self.policy.allows_wasm_module() {
            throw_data_clone_exception(
                scope,
                "A WebAssembly.Module can not be serialized for storage.",
            );
            return None;
        }

        let mut store = self.wasm_modules.borrow_mut();
        let clone_id = store.next_id;
        let Some(next_id) = store.next_id.checked_add(1) else {
            drop(store);
            throw_data_clone_exception(scope, "Too many WebAssembly modules in structured clone.");
            return None;
        };
        store.next_id = next_id;
        store.modules.push(ClonedWasmModule {
            clone_id,
            compiled_module: Arc::new(module.get_compiled_module()),
            instantiation_exceeds_v8_limit:
                crate::context_bootstrap::module_instantiation_exceeds_v8_limit(
                    scope,
                    module.into(),
                ),
        });
        Some(clone_id)
    }
}

struct WireDeserializer<'a> {
    image_bitmaps: &'a [TransferredImageBitmap],
    transferred_message_ports: Vec<TransferredMessagePort>,
    closed_message_ports: Option<ClosedMessagePortObjects>,
    shared_array_buffers: Vec<SharedArrayBufferBackingStore>,
    wasm_modules: HashMap<u32, ClonedWasmModule>,
    #[cfg(feature = "webgpu")]
    canvases: Vec<crate::context_bootstrap::webgpu::canvas::Transfer>,
    readable_streams: HashMap<u32, ReadableStreamClonePayload>,
    writable_streams: HashMap<u32, WritableStreamClonePayload>,
    transform_streams: HashMap<u32, TransformStreamClonePayload>,
    deferred_streams: Rc<RefCell<Vec<DeferredStreamMaterialization>>>,
    blobs: HashMap<u32, BlobClonePayload>,
    blob_objects: RefCell<HashMap<u32, v8::Global<v8::Object>>>,
    file_system_handles: HashMap<u32, FileSystemHandleClonePayload>,
    rtc_certificates: HashMap<u32, crate::context_bootstrap::rtc_certificate::CertificatePayload>,
}

impl WireDeserializer<'_> {
    fn blob_object_for_clone_id<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        clone_id: u32,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if let Some(object) = self.blob_objects.borrow().get(&clone_id) {
            return Some(v8::Local::new(scope, object));
        }
        let payload = self.blobs.get(&clone_id)?;
        let object = build_blob_object_from_clone_payload(scope, payload)?;
        self.blob_objects
            .borrow_mut()
            .insert(clone_id, v8::Global::new(scope, object));
        Some(object)
    }
}

impl v8::ValueDeserializerImpl for WireDeserializer<'_> {
    fn read_host_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        deserializer: &dyn v8::ValueDeserializerHelper,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let mut tag = 0;
        if !deserializer.read_uint32(&mut tag) {
            throw_data_clone_exception(
                scope,
                "Failed to deserialize structured clone host object.",
            );
            return None;
        }
        match tag {
            HOST_OBJECT_TAG_WEB_TRANSPORT_ERROR => {
                let payload = read_web_transport_error_payload(deserializer)?;
                build_web_transport_error_from_clone_payload(scope, &payload)
            }
            HOST_OBJECT_TAG_TRANSFERRED_MESSAGE_PORT => {
                let index = read_u32(deserializer);
                index
                    .and_then(|index| {
                        let port = *self.transferred_message_ports.get(index as usize)?;
                        transferred_message_port_object(
                            scope,
                            port,
                            index,
                            self.closed_message_ports.as_ref(),
                        )
                    })
                    .or_else(|| {
                        throw_data_clone_exception(
                            scope,
                            "Failed to deserialize transferred MessagePort.",
                        );
                        None
                    })
            }
            HOST_OBJECT_TAG_TRANSFERRED_IMAGE_BITMAP => read_u32(deserializer)
                .and_then(|index| self.image_bitmaps.get(index as usize))
                .and_then(|bitmap| bitmap.restore(scope))
                .or_else(|| {
                    throw_data_clone_exception(
                        scope,
                        "Failed to deserialize transferred ImageBitmap.",
                    );
                    None
                }),
            HOST_OBJECT_TAG_MESSAGE_PORT => {
                let mut port_id = 0;
                if !deserializer.read_uint64(&mut port_id) {
                    throw_data_clone_exception(
                        scope,
                        "Failed to deserialize transferred MessagePort.",
                    );
                    return None;
                }
                ensure_message_port_wrapper_for_id(scope, port_id)
            }
            HOST_OBJECT_TAG_IMAGE_DATA => read_image_data_payload(scope, deserializer),
            HOST_OBJECT_TAG_IMAGE_BITMAP => read_image_bitmap_payload(scope, deserializer),
            HOST_OBJECT_TAG_IMAGE_DATA_GRAPH => read_image_data_graph_payload(scope, deserializer),
            HOST_OBJECT_TAG_VIDEO_FRAME => {
                let object =
                    if crate::context_bootstrap::exposed_interfaces::is_realm_interface_exposed(
                        scope,
                        "VideoFrame",
                    ) {
                        let info = read_raw_vec(deserializer)
                            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
                        let bytes = read_raw_vec(deserializer);
                        info.zip(bytes).and_then(|(info, bytes)| {
                            video_frame::build_from_clone_payload(
                                scope,
                                VideoFrameClonePayload { info, bytes },
                            )
                        })
                    } else {
                        None
                    };
                object.or_else(|| {
                    throw_data_clone_exception(scope, "Failed to deserialize VideoFrame.");
                    None
                })
            }
            HOST_OBJECT_TAG_AUDIO_DATA => {
                let object =
                    if crate::context_bootstrap::exposed_interfaces::is_realm_interface_exposed(
                        scope,
                        "AudioData",
                    ) {
                        read_audio_data_payload(deserializer).and_then(|payload| {
                            audio_data::build_from_clone_payload(scope, payload)
                        })
                    } else {
                        None
                    };
                object.or_else(|| {
                    throw_data_clone_exception(scope, "Failed to deserialize AudioData.");
                    None
                })
            }
            HOST_OBJECT_TAG_ENCODED_AUDIO_CHUNK | HOST_OBJECT_TAG_ENCODED_VIDEO_CHUNK => {
                let audio = tag == HOST_OBJECT_TAG_ENCODED_AUDIO_CHUNK;
                let name = if audio {
                    "EncodedAudioChunk"
                } else {
                    "EncodedVideoChunk"
                };
                read_encoded_chunk_payload(deserializer)
                    .and_then(|payload| {
                        crate::context_bootstrap::build_encoded_chunk_from_clone_payload(
                            scope, name, payload,
                        )
                    })
                    .or_else(|| {
                        throw_data_clone_exception(
                            scope,
                            &format!("Failed to deserialize {name}."),
                        );
                        None
                    })
            }
            HOST_OBJECT_TAG_RTC_ENCODED_AUDIO_FRAME | HOST_OBJECT_TAG_RTC_ENCODED_VIDEO_FRAME => {
                use crate::context_bootstrap::encoded_frames::{FrameKind, read_clone};
                let kind = if tag == HOST_OBJECT_TAG_RTC_ENCODED_AUDIO_FRAME {
                    FrameKind::Audio
                } else {
                    FrameKind::Video
                };
                read_clone(scope, deserializer, kind).or_else(|| {
                    throw_data_clone_exception(scope, "Failed to deserialize RTC encoded frame.");
                    None
                })
            }
            HOST_OBJECT_TAG_RTC_CERTIFICATE => {
                let mut clone_id = 0;
                let result = deserializer
                    .read_uint32(&mut clone_id)
                    .then(|| self.rtc_certificates.get(&clone_id).cloned())
                    .flatten()
                    .and_then(|payload| {
                        crate::context_bootstrap::rtc_certificate::from_payload(scope, payload)
                    });
                result.or_else(|| {
                    throw_data_clone_exception(scope, "Failed to deserialize RTCCertificate.");
                    None
                })
            }
            HOST_OBJECT_TAG_CRYPTO_KEY => {
                read_crypto_key_payload(scope, deserializer).or_else(|| {
                    throw_data_clone_exception(
                        scope,
                        "Failed to deserialize structured clone CryptoKey.",
                    );
                    None
                })
            }
            HOST_OBJECT_TAG_GEOMETRY => {
                read_geometry_clone_object(scope, deserializer).or_else(|| {
                    throw_data_clone_exception(
                        scope,
                        "Failed to deserialize structured clone Geometry object.",
                    );
                    None
                })
            }
            #[cfg(feature = "webgpu")]
            HOST_OBJECT_TAG_OFFSCREEN_CANVAS => self
                .canvases
                .get(read_u32(deserializer)? as usize)?
                .receive(scope),
            HOST_OBJECT_TAG_READABLE_STREAM => {
                let clone_id = read_u32(deserializer)?;
                let Some(payload) = self.readable_streams.get(&clone_id).cloned() else {
                    throw_data_clone_exception(
                        scope,
                        "Missing ReadableStream payload during structured clone.",
                    );
                    return None;
                };
                // V8 invokes host-object decoding inside a
                // DisallowJavascriptExecutionScope. Return the final stream
                // identity now, but defer controller/Promise/MessagePort
                // initialization until ReadValue has left that scope.
                let shell = build_readable_stream_clone_shell(scope);
                self.deferred_streams
                    .borrow_mut()
                    .push(DeferredStreamMaterialization::Readable {
                        shell: v8::Global::new(scope, shell),
                        payload,
                    });
                Some(shell)
            }
            HOST_OBJECT_TAG_WRITABLE_STREAM => {
                let clone_id = read_u32(deserializer)?;
                let Some(payload) = self.writable_streams.get(&clone_id).cloned() else {
                    throw_data_clone_exception(
                        scope,
                        "Missing WritableStream payload during structured clone.",
                    );
                    return None;
                };
                let shell = build_writable_stream_clone_shell(scope);
                self.deferred_streams
                    .borrow_mut()
                    .push(DeferredStreamMaterialization::Writable {
                        shell: v8::Global::new(scope, shell),
                        payload,
                    });
                Some(shell)
            }
            HOST_OBJECT_TAG_TRANSFORM_STREAM => {
                let clone_id = read_u32(deserializer)?;
                let Some(payload) = self.transform_streams.get(&clone_id).cloned() else {
                    throw_data_clone_exception(
                        scope,
                        "Missing TransformStream payload during structured clone.",
                    );
                    return None;
                };
                let shell = build_transform_stream_clone_shell(scope);
                self.deferred_streams
                    .borrow_mut()
                    .push(DeferredStreamMaterialization::Transform {
                        shell: v8::Global::new(scope, shell),
                        payload,
                    });
                Some(shell)
            }
            HOST_OBJECT_TAG_BLOB => {
                let clone_id = read_u32(deserializer)?;
                let Some(object) = self.blob_object_for_clone_id(scope, clone_id) else {
                    throw_data_clone_exception(
                        scope,
                        "Missing Blob payload during structured clone.",
                    );
                    return None;
                };
                Some(object)
            }
            HOST_OBJECT_TAG_FILE_LIST => {
                let length = read_u32(deserializer)?;
                let mut files = Vec::new();
                if files.try_reserve_exact(length as usize).is_err() {
                    throw_data_clone_exception(
                        scope,
                        "FileList is too large to deserialize from structured clone.",
                    );
                    return None;
                }
                for _ in 0..length {
                    let clone_id = read_u32(deserializer)?;
                    if !matches!(
                        self.blobs.get(&clone_id),
                        Some(BlobClonePayload::File { .. })
                    ) {
                        throw_data_clone_exception(
                            scope,
                            "Missing File payload during FileList structured clone.",
                        );
                        return None;
                    }
                    let Some(file) = self.blob_object_for_clone_id(scope, clone_id) else {
                        throw_data_clone_exception(
                            scope,
                            "Failed to deserialize File in structured clone FileList.",
                        );
                        return None;
                    };
                    files.push(file);
                }
                build_file_list_object(scope, &files).or_else(|| {
                    throw_data_clone_exception(scope, "Failed to deserialize FileList.");
                    None
                })
            }
            HOST_OBJECT_TAG_FILE_SYSTEM_HANDLE => {
                let clone_id = read_u32(deserializer)?;
                let Some(payload) = self.file_system_handles.get(&clone_id) else {
                    throw_data_clone_exception(
                        scope,
                        "Missing FileSystemHandle payload during structured clone.",
                    );
                    return None;
                };
                build_file_system_handle_from_clone_payload(scope, payload).or_else(|| {
                    throw_data_clone_exception(
                        scope,
                        "FileSystemHandle is not authorized for this storage context.",
                    );
                    None
                })
            }
            HOST_OBJECT_TAG_DOM_EXCEPTION => read_dom_exception_payload(scope, deserializer),
            HOST_OBJECT_TAG_QUOTA_EXCEEDED_ERROR => {
                read_quota_exceeded_error_payload(scope, deserializer)
            }
            _ => {
                throw_data_clone_exception(scope, "Unsupported structured clone host object.");
                None
            }
        }
    }

    fn get_shared_array_buffer_from_id<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        clone_id: u32,
    ) -> Option<v8::Local<'s, v8::SharedArrayBuffer>> {
        let store = self.shared_array_buffers.get(clone_id as usize)?;
        Some(v8::SharedArrayBuffer::with_backing_store(scope, &store.0))
    }

    fn get_wasm_module_from_id<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        clone_id: u32,
    ) -> Option<v8::Local<'s, v8::WasmModuleObject>> {
        let Some(cloned_module) = self.wasm_modules.get(&clone_id) else {
            throw_data_clone_exception(
                scope,
                "Missing WebAssembly.Module payload during structured clone.",
            );
            return None;
        };
        let module = v8::WasmModuleObject::from_compiled_module(
            scope,
            cloned_module.compiled_module.as_ref(),
        )?;
        if cloned_module.instantiation_exceeds_v8_limit {
            crate::context_bootstrap::mark_module_instantiation_exceeds_v8_limit(
                scope,
                module.into(),
            );
        }
        rehome_deserialized_wasm_module_for_active_child_window(scope, module);
        Some(module)
    }
}

fn rehome_deserialized_wasm_module_for_active_child_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    module: v8::Local<'s, v8::WasmModuleObject>,
) {
    let Some(_handle) = crate::native_bridge::active_child_window_handle(scope) else {
        return;
    };
    let context = scope.get_current_context();
    let Some(prototype) = crate::context_bootstrap::webassembly_default_prototype_for_context(
        scope, context, "Module",
    ) else {
        return;
    };

    // Keep this scoped to WebAssembly.Module structured clone. Message
    // delivery enters the target realm before deserialization, so use that
    // context's stable intrinsic prototype rather than a mutable global.
    let object = v8::Local::<v8::Object>::from(module);
    let _ = object.set_prototype(scope, prototype.into());
}

pub(crate) fn blob_clone_payload_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<BlobClonePayload> {
    let bytes = crate::blob::blob_data_from_object(scope, object)?;
    let mime_type = crate::blob::blob_mime_type_from_object(scope, object).unwrap_or_default();
    if let Some((name, last_modified, relative_path)) =
        crate::context_bootstrap::file_clone_metadata(scope, object)
    {
        return Some(BlobClonePayload::File {
            bytes,
            mime_type,
            name,
            relative_path,
            last_modified,
            opfs_snapshot: file_system_file_snapshot_clone_payload_from_object(scope, object),
        });
    }
    Some(BlobClonePayload::Blob { bytes, mime_type })
}

pub(crate) fn build_blob_object_from_clone_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: &BlobClonePayload,
) -> Option<v8::Local<'s, v8::Object>> {
    match payload {
        BlobClonePayload::Blob { bytes, mime_type } => {
            crate::blob::build_blob_object_from_data(scope, bytes.clone(), mime_type.clone())
        }
        BlobClonePayload::File {
            bytes,
            mime_type,
            name,
            relative_path,
            last_modified,
            opfs_snapshot,
        } => {
            let (object, _) = crate::context_bootstrap::build_file_object_unpublished(
                scope,
                bytes.clone(),
                mime_type.clone(),
                name,
                *last_modified,
            )?;
            crate::context_bootstrap::set_file_relative_path(scope, object, relative_path);
            if let Some(snapshot) = opfs_snapshot {
                attach_file_system_file_snapshot_clone_payload(scope, object, snapshot)?;
            }
            Some(object)
        }
    }
}

fn image_bitmap_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bitmap: v8::Local<'s, v8::Object>,
) -> Option<(u32, u32, v8::Local<'s, v8::ArrayBuffer>)> {
    image_bitmap::clone_payload_from_object(scope, bitmap).or_else(|| {
        throw_data_clone_exception(scope, "A closed or tainted ImageBitmap cannot be cloned.");
        None
    })
}

pub(crate) fn write_image_bitmap_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bitmap: v8::Local<'s, v8::Object>,
    serializer: &dyn v8::ValueSerializerHelper,
) -> Option<bool> {
    let (width, height, rgba) = image_bitmap_payload(scope, bitmap)?;
    serializer.write_uint32(HOST_OBJECT_TAG_IMAGE_BITMAP);
    serializer.write_uint32(width);
    serializer.write_uint32(height);
    serializer.write_value(scope.get_current_context(), rgba.into())
}

pub(crate) fn read_image_bitmap_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    read_image_bitmap(scope, deserializer).or_else(|| {
        throw_data_clone_exception(scope, "Failed to deserialize ImageBitmap.");
        None
    })
}

fn read_image_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    if !crate::context_bootstrap::exposed_interfaces::is_realm_interface_exposed(
        scope,
        "ImageBitmap",
    ) {
        return None;
    }
    let width = read_u32(deserializer)?;
    let height = read_u32(deserializer)?;
    let rgba = deserializer
        .read_value(scope.get_current_context())?
        .try_cast::<v8::ArrayBuffer>()
        .ok()?;
    if rgba.byte_length() != moli_canvas::byte_len(width, height)? {
        return None;
    }
    image_bitmap::build_image_bitmap_from_rgba(scope, width, height, rgba, true)
}

pub(crate) fn write_image_data_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    serializer: &dyn v8::ValueSerializerHelper,
    payload: ImageDataClonePayload<'s>,
) -> Option<bool> {
    serializer.write_uint32(HOST_OBJECT_TAG_IMAGE_DATA_GRAPH);
    serializer.write_uint32(payload.width);
    serializer.write_uint32(payload.height);
    write_string(serializer, &payload.color_space);
    write_string(serializer, payload.pixel_format.label());
    serializer.write_value(scope.get_current_context(), payload.data.into())
}

pub(crate) fn read_image_data_graph_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    let width = read_u32(deserializer)?;
    let height = read_u32(deserializer)?;
    let color_space = read_string(deserializer)?;
    let pixel_format = read_string(deserializer)?.parse().ok()?;
    let data = deserializer.read_value(scope.get_current_context())?;
    let data = v8::Local::<v8::ArrayBufferView>::try_from(data).ok()?;
    build_image_data_object_from_clone_payload(
        scope,
        ImageDataClonePayload {
            width,
            height,
            color_space,
            pixel_format,
            data,
        },
    )
}

// Keep the original byte-only record readable for existing IndexedDB/history data.
pub(crate) fn read_image_data_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut width = 0;
    let mut height = 0;
    if !deserializer.read_uint32(&mut width) || !deserializer.read_uint32(&mut height) {
        throw_data_clone_exception(scope, "Failed to deserialize ImageData dimensions.");
        return None;
    }
    let color_space = read_raw_vec(deserializer)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| "srgb".to_owned());
    let Some(bytes) = read_raw_vec(deserializer) else {
        throw_data_clone_exception(scope, "Failed to deserialize ImageData pixel data.");
        return None;
    };
    build_image_data_object_from_legacy_bytes(scope, width, height, color_space, bytes)
}

fn write_geometry_clone_payload(
    serializer: &dyn v8::ValueSerializerHelper,
    payload: GeometryClonePayload,
) {
    serializer.write_uint32(HOST_OBJECT_TAG_GEOMETRY);
    match payload {
        GeometryClonePayload::Point { mutable, values } => {
            serializer.write_uint32(if mutable {
                GEOMETRY_KIND_DOM_POINT
            } else {
                GEOMETRY_KIND_DOM_POINT_READONLY
            });
            write_doubles(serializer, &values);
        }
        GeometryClonePayload::Rect { mutable, values } => {
            serializer.write_uint32(if mutable {
                GEOMETRY_KIND_DOM_RECT
            } else {
                GEOMETRY_KIND_DOM_RECT_READONLY
            });
            write_doubles(serializer, &values);
        }
        GeometryClonePayload::Quad { points } => {
            serializer.write_uint32(GEOMETRY_KIND_DOM_QUAD);
            for point in points {
                write_doubles(serializer, &point);
            }
        }
        GeometryClonePayload::Matrix {
            mutable,
            is_2d,
            values,
        } => {
            serializer.write_uint32(if mutable {
                GEOMETRY_KIND_DOM_MATRIX
            } else {
                GEOMETRY_KIND_DOM_MATRIX_READONLY
            });
            serializer.write_uint32(u32::from(is_2d));
            if is_2d {
                write_doubles(
                    serializer,
                    &[
                        values[0], values[1], values[4], values[5], values[12], values[13],
                    ],
                );
            } else {
                write_doubles(serializer, &values);
            }
        }
    }
}

fn read_geometry_clone_payload(
    kind: u32,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<GeometryClonePayload> {
    match kind {
        GEOMETRY_KIND_DOM_POINT_READONLY | GEOMETRY_KIND_DOM_POINT => {
            Some(GeometryClonePayload::Point {
                mutable: kind == GEOMETRY_KIND_DOM_POINT,
                values: read_doubles(deserializer)?,
            })
        }
        GEOMETRY_KIND_DOM_RECT_READONLY | GEOMETRY_KIND_DOM_RECT => {
            Some(GeometryClonePayload::Rect {
                mutable: kind == GEOMETRY_KIND_DOM_RECT,
                values: read_doubles(deserializer)?,
            })
        }
        GEOMETRY_KIND_DOM_QUAD => {
            let mut points = [[0.0; 4]; 4];
            for point in &mut points {
                *point = read_doubles(deserializer)?;
            }
            Some(GeometryClonePayload::Quad { points })
        }
        GEOMETRY_KIND_DOM_MATRIX_READONLY | GEOMETRY_KIND_DOM_MATRIX => {
            let is_2d = match read_u32(deserializer)? {
                0 => false,
                1 => true,
                _ => return None,
            };
            let values = if is_2d {
                let [m11, m12, m21, m22, m41, m42] = read_doubles(deserializer)?;
                [
                    m11, m12, 0.0, 0.0, m21, m22, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, m41, m42, 0.0, 1.0,
                ]
            } else {
                read_doubles(deserializer)?
            };
            Some(GeometryClonePayload::Matrix {
                mutable: kind == GEOMETRY_KIND_DOM_MATRIX,
                is_2d,
                values,
            })
        }
        _ => None,
    }
}

fn write_doubles(serializer: &dyn v8::ValueSerializerHelper, values: &[f64]) {
    for value in values {
        serializer.write_double(*value);
    }
}

fn read_doubles<const N: usize>(
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<[f64; N]> {
    let mut values = [0.0; N];
    for value in &mut values {
        if !deserializer.read_double(value) {
            return None;
        }
    }
    Some(values)
}

pub(crate) fn write_crypto_key_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    serializer: &dyn v8::ValueSerializerHelper,
) -> Option<()> {
    let payload = crypto_key_clone_payload_from_object(scope, object)?;
    serializer.write_uint32(HOST_OBJECT_TAG_CRYPTO_KEY);
    write_string(serializer, &payload.key_type);
    write_string(serializer, &payload.algorithm.name);
    write_optional_string(serializer, payload.algorithm.hash_name.as_deref());
    write_optional_usize(serializer, payload.algorithm.length_bits)?;
    write_optional_string(serializer, payload.algorithm.named_curve.as_deref());
    write_optional_usize(serializer, payload.algorithm.modulus_length_bits)?;
    write_optional_raw_vec(serializer, payload.algorithm.public_exponent.as_deref())?;
    serializer.write_uint32(u32::from(payload.extractable));
    serializer.write_uint32(payload.usages.len().try_into().ok()?);
    for usage in &payload.usages {
        write_string(serializer, usage);
    }
    write_raw_vec(serializer, &payload.key_bytes);
    Some(())
}

pub(crate) fn read_crypto_key_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    let key_type = read_string(deserializer)?;
    let algorithm_name = read_string(deserializer)?;
    let hash_name = read_optional_string(deserializer)?;
    let length_bits = read_optional_usize(deserializer)?;
    let named_curve = read_optional_string(deserializer)?;
    let modulus_length_bits = read_optional_usize(deserializer)?;
    let public_exponent = read_optional_raw_vec(deserializer)?;
    let extractable = read_u32(deserializer)? != 0;
    let usage_count = read_u32(deserializer)?;
    if usage_count > 8 {
        return None;
    }
    let mut usages = Vec::with_capacity(usage_count as usize);
    for _ in 0..usage_count {
        usages.push(read_string(deserializer)?);
    }
    let key_bytes = read_raw_vec(deserializer)?;
    crypto_key_object_from_clone_payload(
        scope,
        CryptoKeyClonePayload {
            key_type,
            algorithm: CryptoKeyAlgorithmClonePayload {
                name: algorithm_name,
                hash_name,
                length_bits,
                named_curve,
                modulus_length_bits,
                public_exponent,
            },
            extractable,
            usages,
            key_bytes,
        },
    )
}

pub(crate) fn write_dom_exception_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    serializer: &dyn v8::ValueSerializerHelper,
) -> Option<()> {
    let (message, name) = dom_exception_clone_fields(scope, object)?;
    serializer.write_uint32(HOST_OBJECT_TAG_DOM_EXCEPTION);
    write_string(serializer, &message);
    write_string(serializer, &name);
    Some(())
}

pub(crate) fn read_dom_exception_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    let message = read_string(deserializer)?;
    let name = read_string(deserializer)?;
    Some(build_dom_exception_object(scope, &message, &name))
}

pub(crate) fn write_quota_exceeded_error_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    serializer: &dyn v8::ValueSerializerHelper,
) -> Option<()> {
    let (message, quota, requested) = quota_exceeded_error_clone_fields(scope, object)?;
    serializer.write_uint32(HOST_OBJECT_TAG_QUOTA_EXCEEDED_ERROR);
    write_string(serializer, &message);
    write_optional_double(serializer, quota);
    write_optional_double(serializer, requested);
    Some(())
}

pub(crate) fn read_quota_exceeded_error_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    let message = read_string(deserializer)?;
    let quota = read_optional_double(deserializer)?;
    let requested = read_optional_double(deserializer)?;
    Some(build_quota_exceeded_error_object(
        scope, &message, quota, requested,
    ))
}

fn write_string(serializer: &dyn v8::ValueSerializerHelper, value: &str) {
    write_raw_vec(serializer, value.as_bytes());
}

fn write_optional_string(serializer: &dyn v8::ValueSerializerHelper, value: Option<&str>) {
    match value {
        Some(value) => {
            serializer.write_uint32(1);
            write_string(serializer, value);
        }
        None => serializer.write_uint32(0),
    }
}

fn write_optional_double(serializer: &dyn v8::ValueSerializerHelper, value: Option<f64>) {
    match value {
        Some(value) => {
            serializer.write_uint32(1);
            serializer.write_double(value);
        }
        None => serializer.write_uint32(0),
    }
}

fn write_optional_usize(
    serializer: &dyn v8::ValueSerializerHelper,
    value: Option<usize>,
) -> Option<()> {
    match value {
        Some(value) => {
            serializer.write_uint32(1);
            serializer.write_uint32(value.try_into().ok()?);
        }
        None => serializer.write_uint32(0),
    }
    Some(())
}

fn write_optional_raw_vec(
    serializer: &dyn v8::ValueSerializerHelper,
    value: Option<&[u8]>,
) -> Option<()> {
    match value {
        Some(value) => {
            serializer.write_uint32(1);
            write_raw_vec(serializer, value);
        }
        None => serializer.write_uint32(0),
    }
    Some(())
}

fn read_u32(deserializer: &dyn v8::ValueDeserializerHelper) -> Option<u32> {
    let mut value = 0;
    deserializer.read_uint32(&mut value).then_some(value)
}

fn read_string(deserializer: &dyn v8::ValueDeserializerHelper) -> Option<String> {
    String::from_utf8(read_raw_vec(deserializer)?).ok()
}

fn read_optional_string(deserializer: &dyn v8::ValueDeserializerHelper) -> Option<Option<String>> {
    match read_u32(deserializer)? {
        0 => Some(None),
        1 => Some(Some(read_string(deserializer)?)),
        _ => None,
    }
}

fn read_optional_double(deserializer: &dyn v8::ValueDeserializerHelper) -> Option<Option<f64>> {
    match read_u32(deserializer)? {
        0 => Some(None),
        1 => {
            let mut value = 0.0;
            deserializer.read_double(&mut value).then_some(Some(value))
        }
        _ => None,
    }
}

fn read_optional_usize(deserializer: &dyn v8::ValueDeserializerHelper) -> Option<Option<usize>> {
    match read_u32(deserializer)? {
        0 => Some(None),
        1 => Some(Some(read_u32(deserializer)? as usize)),
        _ => None,
    }
}

fn read_optional_raw_vec(
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<Option<Vec<u8>>> {
    match read_u32(deserializer)? {
        0 => Some(None),
        1 => Some(Some(read_raw_vec(deserializer)?)),
        _ => None,
    }
}

fn write_audio_data_payload(
    serializer: &dyn v8::ValueSerializerHelper,
    payload: AudioDataClonePayload,
) {
    serializer.write_uint32(HOST_OBJECT_TAG_AUDIO_DATA);
    serializer.write_uint32(payload.info.format as u32);
    serializer.write_uint32(payload.info.sample_rate.to_bits());
    serializer.write_uint32(payload.info.number_of_frames);
    serializer.write_uint32(payload.info.number_of_channels);
    serializer.write_uint64(payload.info.timestamp as u64);
    serializer.write_uint64(payload.bytes.len() as u64);
    serializer.write_raw_bytes(&payload.bytes);
}

fn read_audio_data_payload(
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<AudioDataClonePayload> {
    let format = AudioSampleFormat::from_wire_code(read_u32(deserializer)?)?;
    let sample_rate = f32::from_bits(read_u32(deserializer)?);
    let number_of_frames = read_u32(deserializer)?;
    let number_of_channels = read_u32(deserializer)?;
    let mut timestamp = 0;
    let mut length = 0;
    if !deserializer.read_uint64(&mut timestamp) || !deserializer.read_uint64(&mut length) {
        return None;
    }
    let bytes = deserializer.read_raw_bytes(usize::try_from(length).ok()?)?;
    Some(AudioDataClonePayload {
        info: AudioDataInfo {
            format,
            sample_rate,
            number_of_frames,
            number_of_channels,
            timestamp: timestamp as i64,
        },
        bytes: bytes.to_vec(),
    })
}

fn write_encoded_chunk_payload(
    serializer: &dyn v8::ValueSerializerHelper,
    tag: u32,
    payload: ChunkClonePayload,
) {
    serializer.write_uint32(tag);
    serializer.write_uint32(match payload.kind {
        ChunkType::Key => 0,
        ChunkType::Delta => 1,
    });
    serializer.write_uint64(payload.timestamp as u64);
    serializer.write_uint32(u32::from(payload.duration.is_some()));
    if let Some(duration) = payload.duration {
        serializer.write_uint64(duration);
    }
    write_raw_vec(serializer, &payload.bytes);
}

fn read_encoded_chunk_payload(
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<ChunkClonePayload> {
    let kind = match read_u32(deserializer)? {
        0 => ChunkType::Key,
        1 => ChunkType::Delta,
        _ => return None,
    };
    let mut timestamp = 0;
    if !deserializer.read_uint64(&mut timestamp) {
        return None;
    }
    let duration = match read_u32(deserializer)? {
        0 => None,
        1 => {
            let mut duration = 0;
            if !deserializer.read_uint64(&mut duration) {
                return None;
            }
            Some(duration)
        }
        _ => return None,
    };
    Some(ChunkClonePayload {
        kind,
        timestamp: timestamp as i64,
        duration,
        bytes: read_raw_vec(deserializer)?,
    })
}

fn write_raw_vec(serializer: &dyn v8::ValueSerializerHelper, bytes: &[u8]) {
    serializer.write_uint32(bytes.len() as u32);
    serializer.write_raw_bytes(bytes);
}

fn read_raw_vec(deserializer: &dyn v8::ValueDeserializerHelper) -> Option<Vec<u8>> {
    let mut len = 0;
    if !deserializer.read_uint32(&mut len) {
        return None;
    }
    deserializer.read_raw_bytes(len as usize).map(Vec::from)
}

fn throw_data_clone_exception<'s>(scope: &mut v8::PinScope<'s, '_>, message: &str) {
    let exception = new_dom_exception_value(scope, message, "DataCloneError");
    scope.throw_exception(exception);
}

fn copy_array_buffer_bytes(buffer: v8::Local<'_, v8::ArrayBuffer>) -> Vec<u8> {
    let backing_store = buffer.get_backing_store();
    let length = backing_store.byte_length();
    if length == 0 {
        return Vec::new();
    }
    let Some(data) = backing_store.data() else {
        return Vec::new();
    };
    // SAFETY: `BackingStore::data()` is valid for the lifetime of the backing
    // store, which we keep alive for the duration of this copy.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), length) }.to_vec()
}

/// Transfer steps retain author order within each transfer phase. MessagePorts
/// move together after all other transfers and any Window target checks.
#[derive(Clone, Copy)]
pub(crate) enum WireTransfer<'s> {
    ArrayBuffer(v8::Local<'s, v8::ArrayBuffer>),
    ImageBitmap(v8::Local<'s, v8::Object>),
    MessagePort(v8::Local<'s, v8::Object>),
    #[cfg(feature = "webgpu")]
    OffscreenCanvas(v8::Local<'s, v8::Object>),
    ReadableStream(v8::Local<'s, v8::Object>),
    WritableStream(v8::Local<'s, v8::Object>),
    TransformStream(v8::Local<'s, v8::Object>),
    VideoFrame(v8::Local<'s, v8::Object>),
    AudioData(v8::Local<'s, v8::Object>),
}

#[derive(Default)]
pub(crate) struct WireTransfers<'a, 's> {
    pub entries: &'a [WireTransfer<'s>],
}

/// Serialized data whose MessagePorts have not yet been disentangled.
/// Rejecting a prepared message must release its private stream channels.
#[must_use]
pub(crate) struct PreparedStructuredClone<'s> {
    payload: V8StructuredClonePayload,
    message_ports: Vec<v8::Local<'s, v8::Object>>,
}

impl<'s> PreparedStructuredClone<'s> {
    pub(crate) fn metadata_mut(&mut self) -> &mut StructuredCloneMetadata {
        &mut self.payload.metadata
    }

    pub(crate) fn commit_message_ports(
        mut self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<V8StructuredClonePayload> {
        // Validate the entire list before moving any endpoint. A later invalid
        // port must not detach an earlier valid one.
        for port in self.message_ports.iter().copied() {
            let Some(transfer) = message_port_transfer_from_object(scope, port) else {
                self.discard(scope);
                throw_data_clone_exception(scope, "A transferred MessagePort is detached.");
                return None;
            };
            self.payload.base.transferred_message_ports.push(transfer);
        }
        for (port, transfer) in self
            .message_ports
            .iter()
            .copied()
            .zip(self.payload.base.transferred_message_ports.iter().copied())
        {
            if let TransferredMessagePort::Endpoint(port_id) = transfer {
                detach_message_port_owner_for_transfer(scope, port_id);
            }
            detach_transferred_message_port(scope, port);
        }
        Some(self.payload)
    }

    pub(crate) fn discard(self, scope: &mut v8::PinScope<'_, '_>) {
        // Port ids accumulated during validation still belong to the author.
        // Only private stream-transfer channels have been committed here.
        discard_all_transferred_stream_channels(scope, &self.payload);
    }

    fn apply_transfer_steps(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        transfers: &WireTransfers<'_, 's>,
    ) -> PendingResult<()> {
        let mut array_buffer_index = 0;
        for transfer in transfers.entries {
            js::check(scope)?;
            match *transfer {
                WireTransfer::ArrayBuffer(buffer) => {
                    array_buffer_index += 1;
                    if buffer.was_detached() {
                        throw_data_clone_exception(scope, "A transferred ArrayBuffer is detached.");
                        return Err(JsFailure::Exception(()));
                    }
                    // Payload getters may have changed the backing bytes.
                    if !buffer.get_backing_store().is_resizable_by_user_javascript() {
                        self.payload
                            .base
                            .transferred_array_buffers
                            .push(TransferredArrayBuffer {
                                transfer_id: array_buffer_index,
                                bytes: copy_array_buffer_bytes(buffer),
                            });
                    }
                    if buffer.detach(None) != Some(true) {
                        throw_data_clone_exception(scope, "Failed to transfer ArrayBuffer.");
                        return Err(JsFailure::Exception(()));
                    }
                }
                WireTransfer::MessagePort(_)
                | WireTransfer::ImageBitmap(_)
                | WireTransfer::VideoFrame(_)
                | WireTransfer::AudioData(_) => {}
                #[cfg(feature = "webgpu")]
                WireTransfer::OffscreenCanvas(canvas) => {
                    self.payload.canvases.push(
                        crate::context_bootstrap::webgpu::canvas::Transfer::take(scope, canvas)
                            .ok_or(JsFailure::Exception(()))?,
                    );
                }
                WireTransfer::ReadableStream(stream) => {
                    let prepared = prepare_readable_stream_transfer(scope, stream)?;
                    self.payload.readable_streams.push(ClonedReadableStream {
                        clone_id: self.payload.readable_streams.len() as u32,
                        payload: prepared.commit(scope)?,
                    });
                }
                WireTransfer::WritableStream(stream) => {
                    let prepared = prepare_writable_stream_transfer(scope, stream)?;
                    self.payload.writable_streams.push(ClonedWritableStream {
                        clone_id: self.payload.writable_streams.len() as u32,
                        payload: prepared.commit(scope)?,
                    });
                }
                WireTransfer::TransformStream(stream) => {
                    let prepared = prepare_transform_stream_transfer(scope, stream)?;
                    self.payload.transform_streams.push(ClonedTransformStream {
                        clone_id: self.payload.transform_streams.len() as u32,
                        payload: prepared.commit(scope)?,
                    });
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn serialize_for_wire_for_runtime<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<V8StructuredClonePayload> {
    serialize_for_wire_with_policy(
        scope,
        value,
        &WireTransfers::default(),
        StructuredClonePolicy::Runtime,
    )
}

pub(crate) fn serialize_for_wire_for_runtime_with_transfers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    transfers: &WireTransfers<'_, 's>,
) -> Option<V8StructuredClonePayload> {
    serialize_for_wire_with_policy(scope, value, transfers, StructuredClonePolicy::Runtime)
}

pub(crate) fn serialize_for_wire_for_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<V8StructuredClonePayload> {
    serialize_for_wire_with_policy(
        scope,
        value,
        &WireTransfers::default(),
        StructuredClonePolicy::Storage,
    )
}

pub(crate) fn serialize_for_wire_for_runtime_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    transfers: &WireTransfers<'_, 's>,
) -> Option<V8StructuredClonePayload> {
    serialize_for_wire_with_policy(
        scope,
        value,
        transfers,
        StructuredClonePolicy::RuntimeMessage,
    )
}

fn serialize_for_wire_with_policy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    transfers: &WireTransfers<'_, 's>,
    policy: StructuredClonePolicy,
) -> Option<V8StructuredClonePayload> {
    prepare_for_wire_with_policy(
        scope,
        value,
        transfers,
        policy,
        SharedMemorySource::CurrentRealm,
    )?
    .commit_message_ports(scope)
}

pub(crate) fn prepare_for_window_post_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    transfers: &WireTransfers<'_, 's>,
    sender_cluster: Option<SharedMemoryAgentCluster>,
) -> Option<PreparedStructuredClone<'s>> {
    prepare_for_wire_with_policy(
        scope,
        value,
        transfers,
        StructuredClonePolicy::RuntimeMessage,
        SharedMemorySource::WindowSender(sender_cluster),
    )
}

fn prepare_for_wire_with_policy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    transfers: &WireTransfers<'_, 's>,
    policy: StructuredClonePolicy,
    shared_memory_source: SharedMemorySource,
) -> Option<PreparedStructuredClone<'s>> {
    let mut array_buffer_transfers = Vec::new();
    let mut image_bitmap_transfers = Vec::new();
    let mut message_port_transfers = Vec::new();
    #[cfg(feature = "webgpu")]
    let mut canvas_transfers = Vec::new();
    let mut readable_stream_transfers = Vec::new();
    let mut writable_stream_transfers = Vec::new();
    let mut transform_stream_transfers = Vec::new();
    let mut video_frame_transfers = Vec::new();
    let mut audio_data_transfers = Vec::new();
    for transfer in transfers.entries {
        match *transfer {
            WireTransfer::ArrayBuffer(buffer) => array_buffer_transfers.push(buffer),
            WireTransfer::ImageBitmap(bitmap) => image_bitmap_transfers.push(bitmap),
            WireTransfer::MessagePort(port) => message_port_transfers.push(port),
            #[cfg(feature = "webgpu")]
            WireTransfer::OffscreenCanvas(canvas) => canvas_transfers.push(canvas),
            WireTransfer::ReadableStream(stream) => readable_stream_transfers.push(stream),
            WireTransfer::WritableStream(stream) => writable_stream_transfers.push(stream),
            WireTransfer::TransformStream(stream) => transform_stream_transfers.push(stream),
            WireTransfer::VideoFrame(frame) => video_frame_transfers.push(frame),
            WireTransfer::AudioData(data) => audio_data_transfers.push(data),
        }
    }
    for frame in &video_frame_transfers {
        if video_frame::is_closed(scope, *frame) {
            throw_data_clone_exception(scope, "A transferred VideoFrame is closed.");
            return None;
        }
    }
    for &data in &audio_data_transfers {
        if audio_data::is_closed(scope, data) {
            throw_data_clone_exception(scope, "A transferred AudioData is closed.");
            return None;
        }
    }
    let context = scope.get_current_context();
    let shared_array_buffers = Rc::new(RefCell::new(None));
    let wasm_modules = Rc::new(RefCell::new(ClonedWasmModuleStore::default()));
    let blobs = Rc::new(RefCell::new(ClonedBlobStore::default()));
    let file_system_handles = Rc::new(RefCell::new(ClonedFileSystemHandleStore::default()));
    let rtc_certificates = Rc::new(RefCell::new(Vec::new()));
    let image_bitmaps = RefCell::new(Vec::new());
    let serializer = v8::ValueSerializer::new(
        scope,
        Box::new(WireSerializer {
            image_bitmap_transfers: &image_bitmap_transfers,
            image_bitmaps: &image_bitmaps,
            transferred_message_ports: message_port_transfers
                .iter()
                .map(|port| v8::Global::new(scope, *port))
                .collect(),
            #[cfg(feature = "webgpu")]
            allowed_canvases: canvas_transfers
                .iter()
                .map(|canvas| v8::Global::new(scope, *canvas))
                .collect(),
            allowed_readable_streams: readable_stream_transfers
                .iter()
                .map(|stream| v8::Global::new(scope, *stream))
                .collect(),
            allowed_writable_streams: writable_stream_transfers
                .iter()
                .map(|stream| v8::Global::new(scope, *stream))
                .collect(),
            allowed_transform_streams: transform_stream_transfers
                .iter()
                .map(|stream| v8::Global::new(scope, *stream))
                .collect(),
            policy,
            shared_memory_source,
            shared_array_buffers: Rc::clone(&shared_array_buffers),
            wasm_modules: Rc::clone(&wasm_modules),
            blobs: Rc::clone(&blobs),
            file_system_handles: Rc::clone(&file_system_handles),
            rtc_certificates: Rc::clone(&rtc_certificates),
        }),
    );
    serializer.write_header();
    for (index, buffer) in array_buffer_transfers.iter().enumerate() {
        if buffer.get_backing_store().is_resizable_by_user_javascript() {
            // V8's inline wire representation preserves a resizable backing
            // store's maximum length and length-tracking views. The transfer
            // list still detaches the sender-side buffer after serialization.
            continue;
        }
        let transfer_id = index as u32 + 1;
        serializer.transfer_array_buffer(transfer_id, *buffer);
    }
    let Some(true) = serializer.write_value(context, value) else {
        return None;
    };
    // Serialization may run getters that close even an unreferenced transfer.
    // Validate every media frame before detaching ArrayBuffers or other senders.
    for &bitmap in &image_bitmap_transfers {
        image_bitmap_payload(scope, bitmap)?;
    }
    for frame in &video_frame_transfers {
        if video_frame::is_closed(scope, *frame) {
            throw_data_clone_exception(
                scope,
                "A transferred VideoFrame was closed during serialization.",
            );
            return None;
        }
    }
    for &data in &audio_data_transfers {
        if audio_data::is_closed(scope, data) {
            throw_data_clone_exception(
                scope,
                "A transferred AudioData was closed during serialization.",
            );
            return None;
        }
    }
    let wasm_modules = wasm_modules.borrow().modules.clone();
    let blobs = blobs.borrow().blobs.clone();
    let file_system_handles = file_system_handles.borrow().handles.clone();
    let rtc_certificates = rtc_certificates.borrow().clone();
    let metadata = policy.metadata_for_wasm_modules(!wasm_modules.is_empty());
    let mut prepared = PreparedStructuredClone {
        payload: V8StructuredClonePayload {
            base: StructuredCloneWireBytes {
                wire_bytes: serializer.release(),
                transferred_array_buffers: Vec::with_capacity(array_buffer_transfers.len()),
                transferred_message_ports: Vec::with_capacity(message_port_transfers.len()),
            },
            shared_array_buffers: shared_array_buffers.borrow_mut().take(),
            image_bitmaps: image_bitmaps.take(),
            wasm_modules,
            #[cfg(feature = "webgpu")]
            canvases: Vec::with_capacity(canvas_transfers.len()),
            readable_streams: Vec::with_capacity(readable_stream_transfers.len()),
            writable_streams: Vec::with_capacity(writable_stream_transfers.len()),
            transform_streams: Vec::with_capacity(transform_stream_transfers.len()),
            blobs,
            file_system_handles,
            rtc_certificates,
            metadata,
        },
        message_ports: message_port_transfers,
    };
    if prepared.apply_transfer_steps(scope, transfers).is_err() {
        prepared.discard(scope);
        return None;
    }
    // Finalize media-frame senders after the fallible buffer and stream steps.
    for &bitmap in &image_bitmap_transfers {
        image_bitmap::close_object(scope, bitmap);
    }
    for frame in video_frame_transfers {
        video_frame::close_object(scope, frame);
    }
    for data in audio_data_transfers {
        audio_data::close_object(scope, data);
    }
    Some(prepared)
}

pub(crate) fn deserialize_from_wire<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: &V8StructuredClonePayload,
) -> PendingResult<v8::Local<'s, v8::Value>> {
    let closed = ClosedMessagePortObjects::for_payload(payload);
    let value = deserialize_from_wire_impl(scope, payload, closed.clone());
    if value.is_err()
        && let Some(closed) = closed
    {
        closed.discard(scope);
    }
    value
}

pub(crate) fn deserialize_message_event_from_wire<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: &V8StructuredClonePayload,
) -> PendingResult<(v8::Local<'s, v8::Value>, v8::Local<'s, v8::Array>)> {
    if validate_message_event_metadata(scope, payload).is_none() {
        discard_all_transferred_stream_channels(scope, payload);
        return js::failed(scope);
    }
    let closed = ClosedMessagePortObjects::for_payload(payload);
    let value = deserialize_from_wire_impl(scope, payload, closed.clone()).inspect_err(|_| {
        if let Some(closed) = &closed {
            closed.discard(scope);
        }
    })?;
    let ports = v8::Array::new(scope, payload.base.transferred_message_ports.len() as i32);
    for (index, transfer) in payload.base.transferred_message_ports.iter().enumerate() {
        let Some(port) =
            transferred_message_port_object(scope, *transfer, index as u32, closed.as_ref())
        else {
            if let Some(closed) = closed {
                closed.discard(scope);
            }
            discard_all_transferred_stream_channels(scope, payload);
            return js::failed(scope);
        };
        if ports.set_index(scope, index as u32, v8::Local::<v8::Value>::from(port)) != Some(true) {
            if let Some(closed) = closed {
                closed.discard(scope);
            }
            discard_all_transferred_stream_channels(scope, payload);
            return js::failed(scope);
        }
    }
    if ports.set_integrity_level(scope, v8::IntegrityLevel::Frozen) != Some(true) {
        if let Some(closed) = closed {
            closed.discard(scope);
        }
        discard_all_transferred_stream_channels(scope, payload);
        return js::failed(scope);
    }
    Ok((value, ports))
}

fn validate_message_event_metadata(
    scope: &mut v8::PinScope<'_, '_>,
    payload: &V8StructuredClonePayload,
) -> Option<()> {
    let metadata = &payload.metadata;
    if metadata.contains_wasm_module
        && (!metadata.origin_check_required
            || !metadata.locked_to_sender_agent_cluster
            || metadata.sender_agent_cluster.is_none())
    {
        throw_data_clone_exception(scope, "Invalid WebAssembly.Module message clone metadata.");
        return None;
    }
    Some(())
}

fn deserialize_from_wire_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: &V8StructuredClonePayload,
    closed_message_ports: Option<ClosedMessagePortObjects>,
) -> PendingResult<v8::Local<'s, v8::Value>> {
    js::check(scope).inspect_err(|_| discard_all_transferred_stream_channels(scope, payload))?;
    let shared_array_buffers = if let Some(shared) = &payload.shared_array_buffers {
        if !payload.shared_memory_allowed_for_target(&RuntimeMessageSourceSecurity::current(scope))
        {
            if let Some(registry) = crate::context_bootstrap::current_message_port_registry(scope) {
                for id in payload.transferred_message_port_ids() {
                    registry.close_message_port(id);
                }
            }
            discard_all_transferred_stream_channels(scope, payload);
            throw_data_clone_exception(
                scope,
                "SharedArrayBuffer cannot be cloned into another agent cluster.",
            );
            return js::failed(scope);
        }
        shared.backing_stores.clone()
    } else {
        Vec::new()
    };
    let context = scope.get_current_context();
    let wasm_modules = payload
        .wasm_modules
        .iter()
        .map(|module| (module.clone_id, module.clone()))
        .collect();
    let readable_streams = payload
        .readable_streams
        .iter()
        .map(|stream| (stream.clone_id, stream.payload.clone()))
        .collect();
    let writable_streams = payload
        .writable_streams
        .iter()
        .map(|stream| (stream.clone_id, stream.payload.clone()))
        .collect();
    let transform_streams = payload
        .transform_streams
        .iter()
        .map(|stream| (stream.clone_id, stream.payload.clone()))
        .collect();
    let blobs = payload
        .blobs
        .iter()
        .map(|blob| (blob.clone_id, blob.payload.clone()))
        .collect();
    let file_system_handles = payload
        .file_system_handles
        .iter()
        .map(|handle| (handle.clone_id, handle.payload.clone()))
        .collect();
    let deferred_streams = Rc::new(RefCell::new(Vec::new()));
    let rtc_certificates = payload
        .rtc_certificates
        .iter()
        .map(|certificate| (certificate.clone_id, certificate.payload.clone()))
        .collect();
    let deserializer = v8::ValueDeserializer::new(
        scope,
        Box::new(WireDeserializer {
            image_bitmaps: &payload.image_bitmaps,
            transferred_message_ports: payload.base.transferred_message_ports.clone(),
            closed_message_ports,
            shared_array_buffers,
            wasm_modules,
            #[cfg(feature = "webgpu")]
            canvases: payload.canvases.clone(),
            readable_streams,
            writable_streams,
            transform_streams,
            deferred_streams: Rc::clone(&deferred_streams),
            blobs,
            blob_objects: RefCell::new(HashMap::new()),
            file_system_handles,
            rtc_certificates,
        }),
        &payload.base.wire_bytes,
    );
    let Some(true) = deserializer.read_header(context) else {
        discard_all_transferred_stream_channels(scope, payload);
        return js::failed(scope);
    };
    for transfer in &payload.base.transferred_array_buffers {
        let backing_store = v8::ArrayBuffer::new_backing_store_from_vec(transfer.bytes.clone());
        let backing_store = backing_store.make_shared();
        let buffer = v8::ArrayBuffer::with_backing_store(scope, &backing_store);
        deserializer.transfer_array_buffer(transfer.transfer_id, buffer);
    }
    let Some(value) = deserializer.read_value(context) else {
        drop(deserializer);
        discard_all_transferred_stream_channels(scope, payload);
        return js::failed(scope);
    };
    drop(deserializer);

    let deferred = std::mem::take(&mut *deferred_streams.borrow_mut());
    discard_unclaimed_transferred_stream_channels(scope, payload, &deferred);
    // The payload owns the entire batch until all endpoints are ready.
    // Preserve a stop through rollback, even if cleanup re-enters V8.
    deferred
        .iter()
        .try_for_each(|item| item.initialize(scope))
        .and_then(|()| js::check(scope))
        .inspect_err(|_| discard_all_transferred_stream_channels(scope, payload))?;
    Ok(value)
}

pub(crate) fn write_geometry_clone_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    serializer: &dyn v8::ValueSerializerHelper,
) -> Option<bool> {
    if instance.ty().name() == crate::web_api_interfaces::DOMQuad::NAME {
        let points = geometry_quad_clone_points_from_instance(scope, instance)?;
        serializer.write_uint32(HOST_OBJECT_TAG_GEOMETRY);
        serializer.write_uint32(GEOMETRY_KIND_DOM_QUAD_REFERENCES);
        let context = scope.get_current_context();
        for point in points {
            if !serializer.write_value(context, point.into())? {
                return Some(false);
            }
        }
        return Some(true);
    }
    let payload = geometry_clone_payload_from_instance(scope, instance)?;
    write_geometry_clone_payload(serializer, payload);
    Some(true)
}

pub(crate) fn read_geometry_clone_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    let kind = read_u32(deserializer)?;
    if kind == GEOMETRY_KIND_DOM_QUAD_REFERENCES {
        let points = [
            read_geometry_quad_point(scope, deserializer)?,
            read_geometry_quad_point(scope, deserializer)?,
            read_geometry_quad_point(scope, deserializer)?,
            read_geometry_quad_point(scope, deserializer)?,
        ];
        return Some(build_geometry_quad_from_cloned_points(scope, points));
    }
    let payload = read_geometry_clone_payload(kind, deserializer)?;
    Some(build_geometry_object_from_clone_payload(scope, payload))
}

fn read_geometry_quad_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<v8::Local<'s, v8::Object>> {
    let value = deserializer.read_value(scope.get_current_context())?;
    let point = v8::Local::<v8::Object>::try_from(value).ok()?;
    crate::web_api_interfaces::DOMPoint::is_instance(scope, point).then_some(point)
}

pub(crate) fn write_web_transport_error_payload(
    serializer: &dyn v8::ValueSerializerHelper,
    payload: &WebTransportErrorClonePayload,
) {
    serializer.write_uint32(HOST_OBJECT_TAG_WEB_TRANSPORT_ERROR);
    // A new wire tag keeps lossless DOMString code units separate from the
    // existing UTF-8 DOMException encoding retained by older stored values.
    let bytes: Vec<_> = payload
        .message
        .iter()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    write_raw_vec(serializer, &bytes);
    serializer.write_uint32(match payload.source {
        WebTransportErrorSource::Stream => 0,
        WebTransportErrorSource::Session => 1,
    });
    serializer.write_uint32(u32::from(payload.stream_error_code.is_some()));
    if let Some(code) = payload.stream_error_code {
        serializer.write_uint32(code);
    }
}

pub(crate) fn read_web_transport_error_payload(
    deserializer: &dyn v8::ValueDeserializerHelper,
) -> Option<WebTransportErrorClonePayload> {
    let bytes = read_raw_vec(deserializer)?;
    let (code_units, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let message = code_units.iter().copied().map(u16::from_le_bytes).collect();
    let source = match read_u32(deserializer)? {
        0 => WebTransportErrorSource::Stream,
        1 => WebTransportErrorSource::Session,
        _ => return None,
    };
    let stream_error_code = match read_u32(deserializer)? {
        0 => None,
        1 => Some(read_u32(deserializer)?),
        _ => return None,
    };
    Some(WebTransportErrorClonePayload {
        message,
        source,
        stream_error_code,
    })
}
