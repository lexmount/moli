mod completion;
mod destination;
mod stream_consumer;

use self::destination::BodyTaskDestination;
pub(crate) use self::stream_consumer::BodyChunkSink;
use self::stream_consumer::consume_readable_body_stream;
use super::headers::headers_entries;
use super::*;
use crate::context_bootstrap::{
    close_stream, enqueue_byte_chunk, error_stream, readable_stream_error,
    readable_stream_has_pipe_owner,
};
use crate::types::{NetworkBodySourceId, SubresourceResponseBody};
use crate::util::{PendingPromiseResolver, get_private_value, set_private_value};
use crate::web_api_interfaces;
use crate::worker::get_worker_state;
use std::io;
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

use crate::network::ResourceInterceptionBody;
use moli_file_api::BlobData;
use moli_web_mime::{is_form_urlencoded_mime, multipart_form_data_boundary};
use moli_webapi_declare::WebApiObject;
use parking_lot::Mutex;

const BODY_SOURCE_KIND_BYTES: &str = "bytes";
const BODY_SOURCE_KIND_BYTES_WITH_BLOB: &str = "bytes-with-blob";
const BODY_SOURCE_KIND_BLOB: &str = "blob";
const BODY_SOURCE_BLOB_SLOT: &str = "__lmNetworkBodySourceBlob";
const BODY_SOURCE_KIND_STREAM: &str = "stream";
const BODY_SOURCE_ORIGINAL_SLOT: &str = "__lmNetworkBodySourceOriginal";
const BODY_SOURCE_KIND_REGISTRY_BYTES: &str = "registry-bytes";
const BODY_SOURCE_KIND_PENDING_STREAM: &str = "pending-stream";
const FILTERED_RESPONSE_INTERNAL_BODY_SOURCE_SLOT: &str = "__lmFilteredResponseInternalBodySource";
const FILTERED_RESPONSE_INTERNAL_BODY_STREAM_SLOT: &str = "__lmFilteredResponseInternalBodyStream";
const NETWORK_BODY_SOURCE_ID_SLOT: &str = "__lmNetworkBodySourceId";
const NETWORK_BODY_SOURCE_OWNER_SLOT: &str = "__lmNetworkBodySourceOwner";
const NETWORK_BODY_SOURCE_CHUNK_SIZE: usize = 64 * 1024;
const NETWORK_BODY_SOURCE_MEMORY_LIMIT: usize = 1024 * 1024;
pub(in crate::network_host) const BODY_FORM_DATA_UNSUPPORTED_CONTENT_TYPE_ERROR_TEXT: &str =
    "Body.formData only supports application/x-www-form-urlencoded or multipart/form-data bodies";

static NEXT_NETWORK_BODY_SOURCE_ID: AtomicU64 = AtomicU64::new(1);
static NETWORK_BODY_SOURCES: OnceLock<Mutex<HashMap<NetworkBodySourceId, NetworkBodySourceState>>> =
    OnceLock::new();

#[derive(WebApiObject)]
#[webapi(plain)]
struct OwnedNetworkBodySourceDeclaration<'scope> {
    #[webapi(slot = NETWORK_BODY_SOURCE_KIND_SLOT)]
    kind: &'static str,
    #[webapi(slot = NETWORK_BODY_BYTES_SLOT)]
    bytes: v8::Local<'scope, v8::ArrayBuffer>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct BlobNetworkBodySourceDeclaration<'scope> {
    #[webapi(slot = NETWORK_BODY_SOURCE_KIND_SLOT)]
    kind: &'static str,
    #[webapi(slot = BODY_SOURCE_BLOB_SLOT)]
    blob: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct StreamNetworkBodySourceDeclaration<'scope> {
    #[webapi(slot = NETWORK_BODY_SOURCE_KIND_SLOT)]
    kind: &'static str,
    #[webapi(slot = BODY_SOURCE_ORIGINAL_SLOT)]
    original: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct RegisteredNetworkBodySourceDeclaration<'scope> {
    #[webapi(slot = NETWORK_BODY_SOURCE_KIND_SLOT)]
    kind: &'static str,
    #[webapi(slot = NETWORK_BODY_SOURCE_ID_SLOT)]
    id: v8::Local<'scope, v8::BigInt>,
    #[webapi(slot = NETWORK_BODY_SOURCE_OWNER_SLOT)]
    owner: Option<v8::Local<'scope, v8::Object>>,
    #[webapi(method, callback = registry_body_source_pull_callback, length = 1)]
    pull: (),
    #[webapi(method, callback = registry_body_source_cancel_callback, length = 1)]
    cancel: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct PendingNetworkBodySourceDeclaration<'scope> {
    #[webapi(slot = NETWORK_BODY_SOURCE_KIND_SLOT)]
    kind: &'static str,
    #[webapi(slot = NETWORK_BODY_SOURCE_ID_SLOT)]
    id: v8::Local<'scope, v8::BigInt>,
    #[webapi(slot = NETWORK_BODY_SOURCE_OWNER_SLOT)]
    owner: v8::Local<'scope, v8::Object>,
    #[webapi(method, callback = pending_body_source_pull_callback, length = 1)]
    pull: (),
    #[webapi(method, callback = pending_body_source_cancel_callback, length = 1)]
    cancel: (),
}

#[derive(Debug)]
struct NetworkBodySourceState {
    body: moli_file_api::body_data::BodyData,
    offset: usize,
}

impl NetworkBodySourceState {
    fn new(scope: &mut v8::PinScope<'_, '_>, bytes: Vec<u8>) -> Self {
        use moli_file_api::body_data::BodyDataWriter;
        let body = if bytes.len() <= NETWORK_BODY_SOURCE_MEMORY_LIMIT {
            bytes.into()
        } else {
            let pool = if let Some(worker) = get_worker_state(scope) {
                worker.borrow().disk_pool()
            } else {
                context_host_mut(scope)
                    .and_then(|host| host.current_main_document_resource_loader())
                    .and_then(|loader| loader.request_client().disk_pool())
            };
            let Some(pool) = pool else {
                return Self {
                    body: bytes.into(),
                    offset: 0,
                };
            };
            let mut writer = BodyDataWriter::new(NETWORK_BODY_SOURCE_MEMORY_LIMIT, Some(pool));
            // The input is already materialized. Keep it as-is if the
            // partition pool cannot accept the complete body.
            match writer.try_append(&bytes) {
                Ok(()) => writer.finish(),
                Err(_) => bytes.into(),
            }
        };
        Self { body, offset: 0 }
    }

    fn clone_remaining(&self) -> io::Result<Vec<u8>> {
        self.body.read_range(self.offset, usize::MAX)
    }

    fn into_remaining(self) -> io::Result<Vec<u8>> {
        self.body.into_range(self.offset)
    }

    fn take_next_chunk(&mut self, chunk_size: usize) -> io::Result<Option<Vec<u8>>> {
        if self.is_done() {
            return Ok(None);
        }
        let chunk = self.body.read_range(self.offset, chunk_size)?;
        self.offset += chunk.len();
        Ok(Some(chunk))
    }

    fn is_done(&self) -> bool {
        self.offset >= self.body.len()
    }
}

enum PendingBodyMaterializationKind {
    Text,
    Json,
    ArrayBuffer(v8::Global<v8::Context>),
    Bytes(v8::Global<v8::Context>),
    Blob {
        headers: Option<v8::Global<v8::Object>>,
    },
    FormData {
        headers: Option<v8::Global<v8::Object>>,
    },
}

pub(crate) struct PendingBodyMaterialization {
    resolver: PendingPromiseResolver,
    /// An admitted body method can outlive its Response and stream wrapper.
    _capture: Option<Rc<ResourceInterceptionBody>>,
}

const MATERIALIZATION_METADATA: &str = "__moliPendingBodyMetadata";
const MATERIALIZATION_KIND: &str = "__moliPendingBodyKind";
const MATERIALIZATION_REALM: &str = "__moliPendingBodyRealm";
const MATERIALIZATION_HEADERS: &str = "__moliPendingBodyHeaders";
const MATERIALIZATION_DESTINATION: &str = "__moliPendingBodyDestination";

#[derive(WebApiObject)]
#[webapi(plain)]
struct BodyMaterializationMetadataDeclaration<'s> {
    #[webapi(slot = MATERIALIZATION_KIND)]
    kind: u32,
    #[webapi(slot = MATERIALIZATION_REALM)]
    realm: Option<v8::Local<'s, v8::Object>>,
    #[webapi(slot = MATERIALIZATION_HEADERS)]
    headers: Option<v8::Local<'s, v8::Object>>,
    #[webapi(slot = MATERIALIZATION_DESTINATION)]
    destination: Option<v8::Local<'s, v8::Object>>,
}

fn store_pending_body_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    kind: PendingBodyMaterializationKind,
    destination: Option<BodyTaskDestination>,
) {
    let (kind, realm, headers) = match kind {
        PendingBodyMaterializationKind::Text => (0, None, None),
        PendingBodyMaterializationKind::Json => (1, None, None),
        PendingBodyMaterializationKind::ArrayBuffer(realm) => {
            let realm = v8::Local::new(scope, realm);
            (2, Some(realm.get_extras_binding_object(scope)), None)
        }
        PendingBodyMaterializationKind::Bytes(realm) => {
            let realm = v8::Local::new(scope, realm);
            (3, Some(realm.get_extras_binding_object(scope)), None)
        }
        PendingBodyMaterializationKind::Blob { headers } => (
            4,
            None,
            headers.map(|headers| v8::Local::new(scope, headers)),
        ),
        PendingBodyMaterializationKind::FormData { headers } => (
            5,
            None,
            headers.map(|headers| v8::Local::new(scope, headers)),
        ),
    };
    let destination = destination.map(|destination| destination.to_value(scope));
    // The resolver's V8 graph owns all metadata, including cross-realm edges.
    // Retiring its native handle therefore releases every native context root.
    let metadata = BodyMaterializationMetadataDeclaration::new(kind, realm, headers, destination)
        .bind(scope)
        .expect("native body metadata should bind");
    set_private_value(
        scope,
        resolver.into(),
        MATERIALIZATION_METADATA,
        metadata.into(),
    );
}

fn take_pending_body_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> (PendingBodyMaterializationKind, Option<BodyTaskDestination>) {
    let metadata = v8::Local::<v8::Object>::try_from(
        get_private_value(scope, resolver.into(), MATERIALIZATION_METADATA)
            .expect("pending body metadata"),
    )
    .expect("native body metadata object");
    let object = |scope: &mut v8::PinScope<'s, '_>, slot| {
        get_private_value(scope, metadata, slot)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    };
    let kind = get_private_value(scope, metadata, MATERIALIZATION_KIND)
        .and_then(|kind| kind.uint32_value(scope))
        .expect("native body kind");
    let kind = match kind {
        0 => PendingBodyMaterializationKind::Text,
        1 => PendingBodyMaterializationKind::Json,
        2 | 3 => {
            let realm = object(scope, MATERIALIZATION_REALM)
                .and_then(|anchor| anchor.get_creation_context(scope))
                .expect("native binary body realm");
            let realm = v8::Global::new(scope, realm);
            if kind == 2 {
                PendingBodyMaterializationKind::ArrayBuffer(realm)
            } else {
                PendingBodyMaterializationKind::Bytes(realm)
            }
        }
        4 => PendingBodyMaterializationKind::Blob {
            headers: object(scope, MATERIALIZATION_HEADERS)
                .map(|headers| v8::Global::new(scope, headers)),
        },
        5 => PendingBodyMaterializationKind::FormData {
            headers: object(scope, MATERIALIZATION_HEADERS)
                .map(|headers| v8::Global::new(scope, headers)),
        },
        _ => unreachable!("native body metadata kind"),
    };
    let destination = object(scope, MATERIALIZATION_DESTINATION)
        .map(|value| BodyTaskDestination::from_value(scope, value));
    let undefined = v8::undefined(scope);
    set_private_value(
        scope,
        resolver.into(),
        MATERIALIZATION_METADATA,
        undefined.into(),
    );
    (kind, destination)
}

struct PendingBodyMaterializationBatch {
    id: NetworkBodySourceId,
    materializations: Vec<PendingBodyMaterialization>,
}

#[derive(Clone, Default)]
enum PendingBodyBytes {
    #[default]
    Empty,
    Memory(Vec<u8>),
    Captured(BlobData),
}

/// A native response clone uses two cursors over one capture. A cancellation
/// waits for both branches to cancel or for either branch to reach the end.
struct CaptureTee {
    parent: Option<Rc<RefCell<CaptureTee>>>,
    active: u8,
    settled: bool,
    waiting: Vec<PendingPromiseResolver>,
}

impl CaptureTee {
    fn cancel(
        tee: &Rc<RefCell<Self>>,
        scope: &mut v8::PinScope<'_, '_>,
        waiters: Vec<PendingPromiseResolver>,
    ) {
        let mut state = tee.borrow_mut();
        if state.settled {
            Self::resolve(scope, waiters);
            return;
        }
        state.waiting.extend(waiters);
        state.active -= 1;
        if state.active != 0 {
            return;
        }
        state.settled = true;
        let waiting = std::mem::take(&mut state.waiting);
        if let Some(parent) = state.parent.take() {
            Self::cancel(&parent, scope, waiting);
        } else {
            Self::resolve(scope, waiting);
        }
    }

    fn finish(tee: &Rc<RefCell<Self>>, scope: &mut v8::PinScope<'_, '_>) {
        let mut state = tee.borrow_mut();
        state.settled = true;
        Self::resolve(scope, std::mem::take(&mut state.waiting));
        if let Some(parent) = state.parent.take() {
            Self::finish(&parent, scope);
        }
    }

    fn resolve(scope: &mut v8::PinScope<'_, '_>, waiting: Vec<PendingPromiseResolver>) {
        for resolver in waiting {
            if let Some(resolver) = resolver.into_local(scope) {
                let value = v8::undefined(scope);
                let _ = moli_v8_util::js::pending::resolve(scope, resolver, value.into());
            }
        }
    }
}

pub(crate) struct PendingNetworkBodySourceState {
    id: NetworkBodySourceId,
    capture: Option<Weak<ResourceInterceptionBody>>,
    captured_len: usize,
    tee: Option<Rc<RefCell<CaptureTee>>>,
    read_in_progress: bool,
    stream: v8::Weak<v8::Object>,
    bytes: Vec<u8>,
    stream_offset: usize,
    streaming: bool,
    pull_requested: bool,
    closed: bool,
    error: Option<PendingNetworkBodyError>,
    materializations: Vec<PendingBodyMaterialization>,
}

#[derive(Clone)]
enum PendingNetworkBodyError {
    Network(String),
    Aborted,
}

impl PendingNetworkBodyError {
    fn message(&self) -> &str {
        match self {
            Self::Network(message) => message,
            Self::Aborted => "The operation was aborted.",
        }
    }
}

impl PendingNetworkBodySourceState {
    fn capture(&self) -> Option<Rc<ResourceInterceptionBody>> {
        self.capture.as_ref()?.upgrade()
    }

    fn buffered_len(&self) -> usize {
        let available = self
            .capture
            .as_ref()
            .map_or(self.bytes.len(), |_| self.captured_len);
        available.saturating_sub(self.stream_offset)
    }

    fn finish_tee(&mut self, scope: &mut v8::PinScope<'_, '_>) {
        if let Some(tee) = self.tee.take() {
            CaptureTee::finish(&tee, scope);
        }
    }

    fn take_body(&mut self, scope: &mut v8::PinScope<'_, '_>) -> PendingBodyBytes {
        self.finish_tee(scope);
        match self.capture() {
            Some(capture) => PendingBodyBytes::Captured(capture.captured_blob(self.captured_len)),
            None => PendingBodyBytes::Memory(std::mem::take(&mut self.bytes)),
        }
    }

    fn abort_reason<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        if !matches!(self.error, Some(PendingNetworkBodyError::Aborted)) {
            return None;
        }
        self.error_reason(scope)
    }

    fn error_reason<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        self.error.as_ref()?;
        // The stream owns the original rejection value, including undefined.
        // This native lookup must not keep that value or its realm alive.
        let stream = self.stream.to_local(scope)?;
        readable_stream_error(scope, stream)
    }
}

pub(crate) fn retain_pending_network_body_state_in_retired_realm(
    scope: &mut v8::PinScope<'_, '_>,
    include_shared_default_world: bool,
) {
    let context = scope.get_current_context();
    let Some(host) = context_host_mut(scope) else {
        return;
    };
    // Retained Responses keep their buffered bytes. Pending body-method
    // resolvers must not in turn root the retired realm through native state.
    for state in host.pending_network_body_sources.values_mut() {
        for materialization in &mut state.materializations {
            if include_shared_default_world
                || materialization
                    .resolver
                    .to_local(scope)
                    .and_then(|resolver| resolver.get_creation_context(scope))
                    == Some(context)
            {
                materialization.resolver.retain_in_realm(scope);
            }
        }
    }
}

enum PendingBodyRejection {
    Reason(v8::Global<v8::Value>),
    Message(String),
}

pub(in crate::network_host) enum NetworkBodyConsumption<'s> {
    Ready(v8::Local<'s, v8::Value>),
    Rejected(v8::Local<'s, v8::Value>),
    Pending(v8::Local<'s, v8::Promise>),
    Failed,
}

pub(in crate::network_host) enum NetworkBodyConsumptionKind {
    Text,
    Json,
    ArrayBuffer,
    Bytes,
    Blob,
    FormData,
}

impl PendingBodyMaterializationKind {
    fn new<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        kind: NetworkBodyConsumptionKind,
    ) -> Self {
        match kind {
            NetworkBodyConsumptionKind::Text => Self::Text,
            NetworkBodyConsumptionKind::Json => Self::Json,
            NetworkBodyConsumptionKind::ArrayBuffer | NetworkBodyConsumptionKind::Bytes => {
                // Fetch explicitly allocates binary results in the Body
                // receiver's relevant realm, even for a borrowed method or a
                // stream created in another realm. Retain it until completion.
                let realm = object
                    .get_creation_context(scope)
                    .expect("body owner must have a creation context");
                let realm = v8::Global::new(scope, realm);
                if matches!(kind, NetworkBodyConsumptionKind::ArrayBuffer) {
                    Self::ArrayBuffer(realm)
                } else {
                    Self::Bytes(realm)
                }
            }
            NetworkBodyConsumptionKind::Blob | NetworkBodyConsumptionKind::FormData => {
                // Retain the native header list, not a MIME string snapshot.
                // Fetch gets the MIME type when converting the consumed bytes.
                // Keeping only Headers also avoids retaining the body's source
                // through a pending materialization owned by that source.
                let headers = response_slot_object(scope, object, RESPONSE_HEADERS_SLOT)
                    .or_else(|| request_slot_object(scope, object, REQUEST_HEADERS_SLOT))
                    .map(|headers| v8::Global::new(scope, headers));
                if matches!(kind, NetworkBodyConsumptionKind::Blob) {
                    Self::Blob { headers }
                } else {
                    Self::FormData { headers }
                }
            }
        }
    }
    fn clone_for_ready(&self) -> Self {
        match self {
            Self::Text => Self::Text,
            Self::Json => Self::Json,
            Self::ArrayBuffer(realm) => Self::ArrayBuffer(realm.clone()),
            Self::Bytes(realm) => Self::Bytes(realm.clone()),
            Self::Blob { headers } => Self::Blob {
                headers: headers.clone(),
            },
            Self::FormData { headers } => Self::FormData {
                headers: headers.clone(),
            },
        }
    }
}

pub(crate) fn new_network_body_source_id() -> NetworkBodySourceId {
    NEXT_NETWORK_BODY_SOURCE_ID
        .fetch_add(1, Ordering::Relaxed)
        .max(1)
}

fn context_host_mut<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<&'s mut crate::native_bridge::PageScriptHost> {
    context_host_ptr_from_global_bridge(scope).map(|ptr| unsafe { &mut *ptr })
}

pub(in crate::network_host) fn set_network_body_owned_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    bytes: impl Into<Vec<u8>>,
    has_blob_upload: bool,
) -> Option<v8::Local<'s, v8::ArrayBuffer>> {
    // JS can mutate this backing store, so it must own its bytes exclusively.
    let buffer = blob::array_buffer_from_bytes(scope, bytes.into())?;
    // Keep body storage behind a dedicated source object. Today this source is
    // still ArrayBuffer-backed; stream/spool-backed variants should extend this
    // module instead of teaching Fetch/XHR call sites about more hidden slots.
    let kind = if has_blob_upload {
        BODY_SOURCE_KIND_BYTES_WITH_BLOB
    } else {
        BODY_SOURCE_KIND_BYTES
    };
    let source = OwnedNetworkBodySourceDeclaration::new(kind, buffer)
        .bind(scope)
        .expect("owned network body source declaration should bind");
    set_network_body_source_object(scope, object, source);
    Some(buffer)
}

pub(in crate::network_host) fn set_network_body_blob_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    blob: v8::Local<'s, v8::Object>,
) {
    let source = BlobNetworkBodySourceDeclaration::new(BODY_SOURCE_KIND_BLOB, blob)
        .bind(scope)
        .expect("Blob body source declaration should bind");
    set_network_body_source_object(scope, object, source);
}

/// Keep immutable replay data when a body starts using a transferred stream.
/// Reading this body must follow that stream, including its cancellation and
/// errors, even when the original source bytes are already available.
pub(in crate::network_host) fn set_network_body_stream_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    original: v8::Local<'s, v8::Object>,
) {
    // Each wrapper points directly to the replay source. Repeated Request
    // transfers must not grow a recursive chain of metadata carriers.
    let original = if network_body_source_kind(scope, original).as_deref()
        == Some(BODY_SOURCE_KIND_STREAM)
    {
        stream_body_original_source(scope, original).expect("stream body replay source must exist")
    } else {
        original
    };
    let source = StreamNetworkBodySourceDeclaration::new(BODY_SOURCE_KIND_STREAM, original)
        .bind(scope)
        .expect("stream body source declaration should bind");
    set_network_body_source_object(scope, object, source);
}

fn stream_body_original_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    network_body_source_slot_value(scope, source, BODY_SOURCE_ORIGINAL_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

pub(in crate::network_host) fn network_body_has_blob_upload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(source) = network_body_source_from_object(scope, owner) else {
        return false;
    };
    // A transferred or cloned Request can wrap the original replay source.
    let source = stream_body_original_source(scope, source).unwrap_or(source);
    matches!(
        network_body_source_kind(scope, source).as_deref(),
        Some(BODY_SOURCE_KIND_BLOB | BODY_SOURCE_KIND_BYTES_WITH_BLOB)
    )
}

fn network_body_source_uses_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> bool {
    matches!(
        network_body_source_kind(scope, source).as_deref(),
        Some(BODY_SOURCE_KIND_BLOB | BODY_SOURCE_KIND_STREAM)
    )
}

fn set_network_body_response_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    body: moli_fetch::ResponseBody,
) -> Option<v8::Local<'s, v8::Object>> {
    let bytes = body
        .try_into_materialized_bytes()
        .expect("fetch Response body should remain materialized at the V8 boundary");
    set_network_body_registry_bytes(scope, object, bytes);
    let source = network_body_source_from_object(scope, object)?;
    Some(new_readable_stream_from_source(scope, source))
}

pub(in crate::network_host) fn network_body_source_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_value(scope, object, NETWORK_BODY_SOURCE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

pub(in crate::network_host) fn set_network_body_source_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    source: v8::Local<'s, v8::Object>,
) {
    set_private_value(scope, object, NETWORK_BODY_SOURCE_SLOT, source.into());
}

pub(in crate::network_host) fn filtered_response_internal_body_source_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_value(scope, object, FILTERED_RESPONSE_INTERNAL_BODY_SOURCE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn filtered_response_internal_body_stream_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private_value(scope, object, FILTERED_RESPONSE_INTERNAL_BODY_STREAM_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

fn set_filtered_response_internal_body_source_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    source: v8::Local<'s, v8::Object>,
) {
    set_private_value(
        scope,
        object,
        FILTERED_RESPONSE_INTERNAL_BODY_SOURCE_SLOT,
        source.into(),
    );
}

fn set_filtered_response_internal_body_stream_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    stream: v8::Local<'s, v8::Object>,
) {
    set_private_value(
        scope,
        object,
        FILTERED_RESPONSE_INTERNAL_BODY_STREAM_SLOT,
        stream.into(),
    );
}

fn set_filtered_response_internal_body_source_and_stream_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    source: v8::Local<'s, v8::Object>,
    stream: v8::Local<'s, v8::Object>,
) {
    set_filtered_response_internal_body_source_object(scope, object, source);
    set_filtered_response_internal_body_stream_object(scope, object, stream);
}

pub(in crate::network_host) fn set_filtered_response_internal_body_from_blob<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    response: v8::Local<'s, v8::Object>,
    blob: v8::Local<'s, v8::Object>,
    stream: v8::Local<'s, v8::Object>,
) {
    let source = BlobNetworkBodySourceDeclaration::new(BODY_SOURCE_KIND_BLOB, blob)
        .bind(scope)
        .expect("Blob body source declaration should bind");
    set_filtered_response_internal_body_source_and_stream_object(scope, response, source, stream);
}

pub(in crate::network_host) fn set_filtered_response_internal_body_from_response_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    body: moli_fetch::ResponseBody,
) {
    let bytes = body
        .try_into_materialized_bytes()
        .expect("fetch Response body should remain materialized at the V8 boundary");
    let source = network_body_source_object_from_bytes(scope, Some(object), bytes);
    set_filtered_response_internal_body_source_object(scope, object, source);
}

fn set_network_body_registry_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    bytes: Vec<u8>,
) {
    let source = network_body_source_object_from_bytes(scope, Some(object), bytes);
    set_network_body_source_object(scope, object, source);
}

pub(in crate::network_host) fn network_body_source_object_from_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: Option<v8::Local<'s, v8::Object>>,
    bytes: Vec<u8>,
) -> v8::Local<'s, v8::Object> {
    let id = register_network_body_bytes(NetworkBodySourceState::new(scope, bytes));
    let source = RegisteredNetworkBodySourceDeclaration::new(
        BODY_SOURCE_KIND_REGISTRY_BYTES,
        v8::BigInt::new_from_u64(scope, id),
        owner,
    )
    .bind(scope)
    .expect("registry network body source declaration should bind");
    track_registry_body_source_lifetime(scope, source, id);
    source
}

pub(in crate::network_host) fn network_body_stream_from_response_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    body: moli_fetch::ResponseBody,
) -> Option<v8::Local<'s, v8::Object>> {
    set_network_body_response_body(scope, object, body)
}

pub(crate) fn pending_network_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    id: NetworkBodySourceId,
) -> v8::Local<'s, v8::Object> {
    let (source, stream) = pending_network_body_source_and_stream(scope, object, id);
    set_network_body_source_object(scope, object, source);
    stream
}

pub(in crate::network_host) fn set_filtered_response_internal_body_from_pending_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    id: NetworkBodySourceId,
) {
    let (source, stream) = pending_network_body_source_and_stream(scope, object, id);
    set_filtered_response_internal_body_source_and_stream_object(scope, object, source, stream);
}

fn new_pending_network_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    id: NetworkBodySourceId,
) -> (v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>) {
    let source = PendingNetworkBodySourceDeclaration::new(
        BODY_SOURCE_KIND_PENDING_STREAM,
        v8::BigInt::new_from_u64(scope, id),
        object,
    )
    .bind(scope)
    .expect("pending network body source declaration should bind");
    let stream = new_readable_stream_from_source(scope, source);
    (source, stream)
}

fn pending_network_body_source_and_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    id: NetworkBodySourceId,
) -> (v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>) {
    let (source, stream) = new_pending_network_stream(scope, object, id);
    let state = PendingNetworkBodySourceState {
        id,
        capture: None,
        captured_len: 0,
        tee: None,
        read_in_progress: false,
        stream: v8::Weak::new(scope, stream),
        bytes: Vec::new(),
        stream_offset: 0,
        streaming: false,
        pull_requested: false,
        closed: false,
        error: None,
        materializations: Vec::new(),
    };
    if let Some(host) = context_host_mut(scope) {
        host.pending_network_body_sources.insert(id, state);
    } else if let Some(worker_state) = get_worker_state(scope) {
        worker_state
            .borrow_mut()
            .pending_network_body_sources
            .insert(id, state);
    }
    (source, stream)
}

pub(crate) fn bind_pending_network_body_capture(
    scope: &mut v8::PinScope<'_, '_>,
    id: NetworkBodySourceId,
    capture: ResourceInterceptionBody,
) {
    let capture = Rc::new(capture);
    let stream = with_pending_body_state(scope, id, |scope, state| {
        let stream = state.stream.to_local(scope)?;
        state.capture = Some(Rc::downgrade(&capture));
        Some(v8::Global::new(scope, stream))
    })
    .flatten();
    if let Some(stream) = stream {
        let stream = v8::Local::new(scope, stream);
        crate::v8_finalizer::track_context_owned_v8_finalizer(scope, stream, move || drop(capture));
    }
}

fn with_pending_body_maps<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    op: impl FnOnce(
        &mut v8::PinScope<'s, '_>,
        &mut HashMap<NetworkBodySourceId, PendingNetworkBodySourceState>,
        &mut HashMap<NetworkBodySourceId, Vec<NetworkBodySourceId>>,
    ) -> T,
) -> Option<T> {
    if let Some(host) = context_host_mut(scope) {
        return Some(op(
            scope,
            &mut host.pending_network_body_sources,
            &mut host.pending_network_body_clones,
        ));
    }
    let worker_state = get_worker_state(scope)?;
    let worker_state = &mut *worker_state.borrow_mut();
    Some(op(
        scope,
        &mut worker_state.pending_network_body_sources,
        &mut worker_state.pending_network_body_clones,
    ))
}

fn with_pending_body_state<T>(
    scope: &mut v8::PinScope<'_, '_>,
    id: NetworkBodySourceId,
    op: impl FnOnce(&mut v8::PinScope<'_, '_>, &mut PendingNetworkBodySourceState) -> T,
) -> Option<T> {
    with_pending_body_maps(scope, |scope, sources, _| {
        sources.get_mut(&id).map(|state| op(scope, state))
    })
    .flatten()
}

pub(crate) fn announce_pending_network_body_bytes(
    scope: &mut v8::PinScope<'_, '_>,
    id: NetworkBodySourceId,
    bytes: usize,
) {
    with_pending_body_maps(scope, |scope, sources, clones| {
        enqueue_pending_network_body_chunk_in_maps(scope, sources, clones, id, bytes, None);
    });
}

pub(crate) fn enqueue_pending_network_body_chunk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: NetworkBodySourceId,
    bytes: Vec<u8>,
) {
    with_pending_body_maps(scope, |scope, sources, clones| {
        enqueue_pending_network_body_chunk_in_maps(
            scope,
            sources,
            clones,
            id,
            bytes.len(),
            Some(bytes),
        );
    });
}

fn enqueue_pending_network_body_chunk_in_maps(
    scope: &mut v8::PinScope<'_, '_>,
    sources: &mut HashMap<NetworkBodySourceId, PendingNetworkBodySourceState>,
    clones: &HashMap<NetworkBodySourceId, Vec<NetworkBodySourceId>>,
    id: NetworkBodySourceId,
    len: usize,
    mut bytes: Option<Vec<u8>>,
) {
    let clone_ids = pending_body_clone_descendants(clones, id);
    if let Some(state) = sources.get_mut(&id)
        && !state.closed
        && state.error.is_none()
    {
        let chunk = if clone_ids.is_empty() {
            bytes.take().map(Cow::Owned)
        } else {
            bytes.as_deref().map(Cow::Borrowed)
        };
        append_pending_body_state_bytes(scope, state, len, chunk);
    }
    for clone_id in clone_ids {
        if let Some(clone) = sources.get_mut(&clone_id) {
            append_pending_body_state_bytes(scope, clone, len, bytes.as_deref().map(Cow::Borrowed));
        }
    }
}

pub(crate) fn release_pending_opaque_response_body(
    scope: &mut v8::PinScope<'_, '_>,
    body_source_id: NetworkBodySourceId,
    response_headers: &[(String, Vec<u8>)],
    body: &SubresourceResponseBody,
) -> Result<(), String> {
    match validated_opaque_response_body(response_headers, body) {
        Ok(bytes) => {
            enqueue_pending_network_body_chunk(scope, body_source_id, bytes.into_owned());
            Ok(())
        }
        Err(FetchResponseSecurityViolation::OpaqueResponseBlocked(message)) => {
            // An ORB-blocked Fetch still exposes an opaque response, with an
            // empty internal body. Its network record reports the block.
            close_pending_network_body_stream(scope, body_source_id);
            Err(message)
        }
        Err(FetchResponseSecurityViolation::Rejected(message)) => {
            error_pending_network_body_stream(scope, body_source_id, message.clone());
            Err(message)
        }
    }
}

pub(crate) fn close_pending_network_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: NetworkBodySourceId,
) {
    let batches = with_pending_body_maps(scope, |scope, sources, clones| {
        let clone_ids = take_pending_body_clone_descendants(clones, id);
        let mut batches = Vec::new();
        for id in std::iter::once(id).chain(clone_ids) {
            let Some(state) = sources.get_mut(&id) else {
                continue;
            };
            state.closed = true;
            let close_now = state.streaming || !state.materializations.is_empty();
            if state.streaming {
                emit_pending_body_state_chunk(scope, state);
            }
            if close_now
                && pending_body_state_has_no_buffered_bytes(state)
                && let Some(stream) = state.stream.to_local(scope)
            {
                close_stream(scope, stream);
                state.finish_tee(scope);
            }
            let materializations = std::mem::take(&mut state.materializations);
            if !materializations.is_empty() {
                batches.push(PendingBodyMaterializationBatch {
                    id,
                    materializations,
                });
            }
        }
        batches
    });
    for batch in batches.into_iter().flatten() {
        resolve_pending_body_materializations(scope, batch.id, batch.materializations);
    }
}

pub(crate) fn error_pending_network_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: NetworkBodySourceId,
    error_text: String,
) {
    let reason = v8_string(scope, &error_text)
        .map(|message| v8::Exception::type_error(scope, message))
        .unwrap_or_else(|| v8::undefined(scope).into());
    error_pending_network_body_stream_with_reason(scope, id, error_text, reason);
}

pub(crate) fn error_pending_network_body_stream_with_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: NetworkBodySourceId,
    error_text: String,
    reason: v8::Local<'s, v8::Value>,
) {
    fail_pending_network_body_stream(scope, id, PendingNetworkBodyError::Network(error_text), reason);
}

pub(crate) fn abort_pending_network_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: NetworkBodySourceId,
    reason: v8::Local<'s, v8::Value>,
) {
    fail_pending_network_body_stream(scope, id, PendingNetworkBodyError::Aborted, reason);
}

fn fail_pending_network_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: NetworkBodySourceId,
    error: PendingNetworkBodyError,
    reason: v8::Local<'s, v8::Value>,
) {
    let materializations = with_pending_body_maps(scope, |scope, sources, clones| {
        let clone_ids = take_pending_body_clone_descendants(clones, id);
        let mut materializations = Vec::new();
        for branch in std::iter::once(id).chain(clone_ids) {
            let Some(state) = sources.get_mut(&branch) else {
                continue;
            };
            if state.closed {
                debug_assert!(
                    state.error.is_some(),
                    "pending network body branch must not be errored after a clean close"
                );
                if branch == id {
                    break;
                }
                continue;
            }
            state.closed = true;
            state.error = Some(error.clone());
            if let Some(stream) = state.stream.to_local(scope) {
                error_stream(scope, stream, reason);
            }
            state.finish_tee(scope);
            materializations.extend(std::mem::take(&mut state.materializations));
        }
        materializations
    });
    if let Some(materializations) = materializations {
        reject_pending_body_materializations_with_reason(scope, materializations, reason);
    }
}

fn pending_body_clone_descendants(
    clones: &HashMap<NetworkBodySourceId, Vec<NetworkBodySourceId>>,
    id: NetworkBodySourceId,
) -> Vec<NetworkBodySourceId> {
    let mut descendants = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = clones.get(&id).cloned().unwrap_or_default();
    while let Some(clone_id) = stack.pop() {
        if !seen.insert(clone_id) {
            continue;
        }
        descendants.push(clone_id);
        if let Some(children) = clones.get(&clone_id) {
            stack.extend(children.iter().copied());
        }
    }
    descendants
}

fn take_pending_body_clone_descendants(
    clones: &mut HashMap<NetworkBodySourceId, Vec<NetworkBodySourceId>>,
    id: NetworkBodySourceId,
) -> Vec<NetworkBodySourceId> {
    let mut descendants = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = clones.remove(&id).unwrap_or_default();
    while let Some(clone_id) = stack.pop() {
        if !seen.insert(clone_id) {
            continue;
        }
        descendants.push(clone_id);
        if let Some(children) = clones.remove(&clone_id) {
            stack.extend(children);
        }
    }
    descendants
}

fn pending_body_clone_root(
    clones: &HashMap<NetworkBodySourceId, Vec<NetworkBodySourceId>>,
    id: NetworkBodySourceId,
) -> NetworkBodySourceId {
    let mut root = id;
    let mut seen = HashSet::new();
    while seen.insert(root) {
        let Some(parent) = clones
            .iter()
            .find_map(|(parent, children)| children.contains(&root).then_some(*parent))
        else {
            break;
        };
        root = parent;
    }
    root
}

fn remove_pending_body_clone_link(
    clones: &mut HashMap<NetworkBodySourceId, Vec<NetworkBodySourceId>>,
    id: NetworkBodySourceId,
) {
    let mut empty_parents = Vec::new();
    for (parent, children) in clones.iter_mut() {
        children.retain(|child| *child != id);
        if children.is_empty() {
            empty_parents.push(*parent);
        }
    }
    for parent in empty_parents {
        clones.remove(&parent);
    }
}

fn pending_body_active_branch_count(
    sources: &HashMap<NetworkBodySourceId, PendingNetworkBodySourceState>,
    clones: &HashMap<NetworkBodySourceId, Vec<NetworkBodySourceId>>,
    root_id: NetworkBodySourceId,
) -> usize {
    usize::from(sources.contains_key(&root_id))
        + pending_body_clone_descendants(clones, root_id)
            .into_iter()
            .filter(|id| sources.contains_key(id))
            .count()
}

fn cancel_pending_network_body_source_in_maps(
    scope: &mut v8::PinScope<'_, '_>,
    sources: &mut HashMap<NetworkBodySourceId, PendingNetworkBodySourceState>,
    clones: &mut HashMap<NetworkBodySourceId, Vec<NetworkBodySourceId>>,
    id: NetworkBodySourceId,
) -> Option<NetworkBodySourceId> {
    let root_id = pending_body_clone_root(clones, id);
    let has_descendants = !pending_body_clone_descendants(clones, id).is_empty();
    if let Some(state) = sources.remove(&id) {
        for materialization in state.materializations {
            let _ = materialization.resolver.into_local(scope);
        }
    }
    if !has_descendants {
        clones.remove(&id);
        remove_pending_body_clone_link(clones, id);
    }
    if pending_body_active_branch_count(sources, clones, root_id) == 0 {
        let _ = take_pending_body_clone_descendants(clones, root_id);
        clones.remove(&root_id);
        Some(root_id)
    } else {
        None
    }
}

fn network_body_source_slot_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    get_private_value(scope, object, slot)
}

fn network_body_source_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    network_body_source_slot_value(scope, object, NETWORK_BODY_SOURCE_KIND_SLOT)
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
}

fn network_body_source_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Vec<u8>> {
    network_body_source_slot_value(scope, object, NETWORK_BODY_BYTES_SLOT)
        .and_then(|value| blob::buffer_source_bytes_from_value(scope, value))
}

fn try_network_body_bytes_from_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    consume_registry_body: bool,
) -> Result<Option<Vec<u8>>, String> {
    let source_kind = network_body_source_kind(scope, object);
    match source_kind.as_deref() {
        Some(BODY_SOURCE_KIND_STREAM) => {
            let Some(original) = stream_body_original_source(scope, object) else {
                return Ok(None);
            };
            return try_network_body_bytes_from_storage(scope, original, consume_registry_body);
        }
        Some(BODY_SOURCE_KIND_BLOB) => {
            let blob = network_body_source_slot_value(scope, object, BODY_SOURCE_BLOB_SLOT)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                .ok_or_else(|| "Missing Blob body source".to_owned())?;
            let data = blob::blob_data_from_object(scope, blob)
                .ok_or_else(|| "Failed to read Blob body".to_owned())?;
            return data
                .read_blocking()
                .map(Some)
                .map_err(|error| format!("Failed to read Blob body: {error}"));
        }
        Some(BODY_SOURCE_KIND_REGISTRY_BYTES) => {
            let Some(id) = registry_body_source_id(scope, object) else {
                return Ok(None);
            };
            return if consume_registry_body {
                try_take_remaining_network_body_bytes(id)
            } else {
                try_clone_remaining_network_body_bytes(id)
            };
        }

        Some(BODY_SOURCE_KIND_BYTES | BODY_SOURCE_KIND_BYTES_WITH_BLOB) | None => {}
        Some(_) => return Ok(None),
    }
    if let Some(bytes) = network_body_source_bytes(scope, object) {
        return Ok(Some(bytes));
    }
    Ok(object
        .get(scope, v8str(scope, NETWORK_BODY_SLOT).into())
        .and_then(|value| {
            (!value.is_null_or_undefined()).then(|| {
                value
                    .to_string(scope)
                    .map(|value| value.to_rust_string_lossy(scope).into_bytes())
                    .unwrap_or_default()
            })
        }))
}

pub(crate) fn try_network_body_bytes_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Result<Option<Vec<u8>>, String> {
    if let Some(source) = network_body_source_from_object(scope, object) {
        return try_network_body_bytes_from_storage(scope, source, false);
    }
    try_network_body_bytes_from_storage(scope, object, false)
}

pub(crate) enum ServiceWorkerNativeBody {
    Captured(ResourceInterceptionBody),
    Blob(BlobData),
}

/// Transfer an untouched native source when its reader owns cancellation.
/// Shared captures must still be read through the selected stream branch.
pub(crate) fn take_service_worker_native_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    response: v8::Local<'s, v8::Object>,
) -> Option<ServiceWorkerNativeBody> {
    let internal = filtered_response_internal_body_source_from_object(scope, response);
    let source = internal.or_else(|| network_body_source_from_object(scope, response))?;
    let body = match network_body_source_kind(scope, source).as_deref()? {
        BODY_SOURCE_KIND_BLOB => {
            let blob = v8::Local::<v8::Object>::try_from(network_body_source_slot_value(
                scope,
                source,
                BODY_SOURCE_BLOB_SLOT,
            )?)
            .ok()?;
            ServiceWorkerNativeBody::Blob(blob::blob_data_from_object(scope, blob)?)
        }
        BODY_SOURCE_KIND_PENDING_STREAM => {
            let id = registry_body_source_id(scope, source)?;
            let capture = with_pending_body_maps(scope, |_, sources, clones| {
                let pending = sources.get(&id)?;
                if pending.tee.is_some() || pending.stream_offset != 0 || pending.error.is_some() {
                    return None;
                }
                // Filtered Response clones share a capture without a CaptureTee.
                if !clones.is_empty() {
                    let root = pending_body_clone_root(clones, id);
                    if pending_body_active_branch_count(sources, clones, root) > 1 {
                        return None;
                    }
                }
                pending.capture()
            })??;
            ServiceWorkerNativeBody::Captured((*capture).clone())
        }
        _ => return None,
    };
    let stream = if internal.is_some() {
        filtered_response_internal_body_stream_from_object(scope, response)
    } else {
        body_stream_object(scope, response)
    };
    if let Some(stream) = stream
        && !crate::context_bootstrap::begin_readable_stream_body_consumption(scope, stream)
    {
        return None;
    }
    set_response_slot_bool(
        scope,
        response,
        super::fetch_surface::RESPONSE_BODY_USED_SLOT,
        true,
    );
    Some(body)
}

pub(in crate::network_host) fn take_network_body_bytes_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Vec<u8>> {
    try_take_network_body_bytes_from_object(scope, object)
        .ok()
        .flatten()
}

pub(in crate::network_host) fn try_take_network_body_bytes_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Result<Option<Vec<u8>>, String> {
    if let Some(source) = network_body_source_from_object(scope, object) {
        return try_network_body_bytes_from_storage(scope, source, true);
    }
    try_network_body_bytes_from_storage(scope, object, true)
}

fn clone_pending_network_body_source_and_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    if network_body_source_kind(scope, source).as_deref() != Some(BODY_SOURCE_KIND_PENDING_STREAM) {
        return None;
    }
    let original_id = registry_body_source_id(scope, source)?;
    let clone_id = new_network_body_source_id();
    let (clone_source, stream) = pending_network_body_source_and_stream(scope, owner, clone_id);
    let ClonePendingBodySourceOutcome {
        capture,
        close_now,
        error_now,
        error_reason_now,
    } = with_pending_body_maps(scope, |scope, sources, _| {
        let outcome =
            clone_pending_network_body_source_in_maps(scope, sources, original_id, clone_id);
        if outcome.is_none() {
            sources.remove(&clone_id);
        }
        outcome
    })??;
    if let Some(capture) = capture {
        bind_pending_network_body_capture(scope, clone_id, (*capture).clone());
    }
    if let Some(error) = error_now {
        let reason = if let Some(reason) = error_reason_now {
            v8::Local::new(scope, &reason)
        } else {
            v8_string(scope, error.message())
                .map(|message| v8::Exception::type_error(scope, message))
                .unwrap_or_else(|| v8::undefined(scope).into())
        };
        fail_pending_network_body_stream(scope, clone_id, error, reason);
    } else if close_now {
        close_pending_network_body_stream(scope, clone_id);
    } else {
        with_pending_body_maps(scope, |_, _, clones| {
            clones.entry(original_id).or_default().push(clone_id);
        });
    }
    Some((clone_source, stream))
}

pub(in crate::network_host) fn clone_captured_response_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    original: v8::Local<'s, v8::Object>,
    clone: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(source) = network_body_source_from_object(scope, original) else {
        return false;
    };
    if network_body_source_kind(scope, source).as_deref() != Some(BODY_SOURCE_KIND_PENDING_STREAM) {
        return false;
    }
    let Some(id) = registry_body_source_id(scope, source) else {
        return false;
    };
    let Some(old_stream) = body_stream_object(scope, original) else {
        return false;
    };
    let capture = with_pending_body_state(scope, id, |scope, state| {
        if state.error.is_none()
            && !state.streaming
            && state.stream.to_local(scope) == Some(old_stream)
        {
            state.capture()
        } else {
            None
        }
    })
    .flatten();
    let Some(capture) = capture else {
        return false;
    };
    let Some((clone_source, clone_stream)) =
        clone_pending_network_body_source_and_stream(scope, source, clone)
    else {
        return false;
    };
    let clone_id =
        registry_body_source_id(scope, clone_source).expect("native clone has a body id");
    let (replacement_source, replacement_stream) = new_pending_network_stream(scope, original, id);
    // Keep references to the original stream locked as Fetch's tee requires.
    assert!(crate::context_bootstrap::begin_readable_stream_body_consumption(scope, old_stream));
    let tee = with_pending_body_state(scope, id, |scope, state| {
        let tee = Rc::new(RefCell::new(CaptureTee {
            parent: state.tee.take(),
            active: 2,
            settled: false,
            waiting: Vec::new(),
        }));
        state.stream = v8::Weak::new(scope, replacement_stream);
        state.tee = Some(tee.clone());
        tee
    })
    .expect("original capture stays registered during clone");
    bind_pending_network_body_capture(scope, id, (*capture).clone());
    with_pending_body_state(scope, clone_id, |_, state| state.tee = Some(tee));
    set_network_body_source_object(scope, original, replacement_source);
    set_network_body_source_object(scope, clone, clone_source);
    set_response_slot_value(
        scope,
        original,
        RESPONSE_BODY_SLOT,
        replacement_stream.into(),
    );
    set_response_slot_value(scope, clone, RESPONSE_BODY_SLOT, clone_stream.into());
    true
}

pub(in crate::network_host) fn clone_filtered_response_internal_body_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    from: v8::Local<'s, v8::Object>,
    to: v8::Local<'s, v8::Object>,
) -> Result<(), ()> {
    let Some(source) = filtered_response_internal_body_source_from_object(scope, from) else {
        return Ok(());
    };
    let source_kind = network_body_source_kind(scope, source);
    let (clone_source, stream) = match source_kind.as_deref() {
        Some(BODY_SOURCE_KIND_BLOB) => {
            let blob = network_body_source_slot_value(scope, source, BODY_SOURCE_BLOB_SLOT)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                .ok_or(())?;
            (source, blob::stream_blob(scope, blob).ok_or(())?)
        }
        Some(BODY_SOURCE_KIND_PENDING_STREAM) => {
            clone_pending_network_body_source_and_stream(scope, source, to).ok_or(())?
        }
        _ => {
            if let Some(bytes) =
                try_network_body_bytes_from_storage(scope, source, false).map_err(|_| ())?
            {
                let clone_source = network_body_source_object_from_bytes(scope, Some(to), bytes);
                set_filtered_response_internal_body_source_object(scope, to, clone_source);
            }
            return Ok(());
        }
    };
    set_filtered_response_internal_body_source_and_stream_object(scope, to, clone_source, stream);
    Ok(())
}

struct ClonePendingBodySourceOutcome {
    capture: Option<Rc<ResourceInterceptionBody>>,
    close_now: bool,
    error_now: Option<PendingNetworkBodyError>,
    error_reason_now: Option<v8::Global<v8::Value>>,
}

fn clone_pending_network_body_source_in_maps(
    scope: &mut v8::PinScope<'_, '_>,
    sources: &mut HashMap<NetworkBodySourceId, PendingNetworkBodySourceState>,
    original_id: NetworkBodySourceId,
    clone_id: NetworkBodySourceId,
) -> Option<ClonePendingBodySourceOutcome> {
    let original = sources.get(&original_id)?;
    let bytes = original.bytes.clone();
    let captured_len = original.captured_len;
    let outcome = ClonePendingBodySourceOutcome {
        capture: original.capture(),
        close_now: original.closed,
        error_now: original.error.clone(),
        error_reason_now: original
            .error_reason(scope)
            .map(|reason| v8::Global::new(scope, reason)),
    };
    if let Some(clone) = sources.get_mut(&clone_id) {
        clone.bytes = bytes;
        clone.captured_len = captured_len;
    }
    Some(outcome)
}

pub(in crate::network_host) fn consume_network_body_value_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    kind: NetworkBodyConsumptionKind,
) -> NetworkBodyConsumption<'s> {
    consume_network_body_value_from_object_inner(scope, object, kind, None, None).0
}

#[cfg(test)]
pub(crate) fn consume_native_body_value_for_teardown_test<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    response: v8::Local<'s, v8::Object>,
    method: &str,
) -> v8::Local<'s, v8::Promise> {
    let kind = match method {
        "text" => NetworkBodyConsumptionKind::Text,
        "json" => NetworkBodyConsumptionKind::Json,
        "arrayBuffer" => NetworkBodyConsumptionKind::ArrayBuffer,
        _ => panic!("unsupported native teardown body method: {method}"),
    };
    let result = consume_network_body_value_from_object(scope, response, kind);
    if let NetworkBodyConsumption::Pending(promise) = result {
        return promise;
    }
    let resolver = v8::PromiseResolver::new(scope).unwrap();
    match result {
        NetworkBodyConsumption::Ready(value) => {
            assert_eq!(
                moli_v8_util::js::pending::resolve(scope, resolver, value),
                Ok(true)
            );
        }
        NetworkBodyConsumption::Rejected(reason) => {
            assert_eq!(
                moli_v8_util::js::pending::reject(scope, resolver, reason),
                Ok(true)
            );
        }
        NetworkBodyConsumption::Failed => panic!("retained native body could not be consumed"),
        NetworkBodyConsumption::Pending(_) => unreachable!(),
    }
    resolver.get_promise(scope)
}

pub(in crate::network_host) fn aborted_network_body_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let source = network_body_source_from_object(scope, object)?;
    // Fetch clones use tee branches while retaining their native replay source.
    let source =
        if network_body_source_kind(scope, source).as_deref() == Some(BODY_SOURCE_KIND_STREAM) {
            stream_body_original_source(scope, source)?
        } else {
            source
        };
    if network_body_source_kind(scope, source).as_deref() != Some(BODY_SOURCE_KIND_PENDING_STREAM) {
        return None;
    }
    let id = registry_body_source_id(scope, source)?;
    if let Some(host) = context_host_mut(scope) {
        let state = host.pending_network_body_sources.get(&id)?;
        return state.abort_reason(scope);
    }
    let worker_state = get_worker_state(scope)?;
    let worker_state = worker_state.borrow();
    let state = worker_state.pending_network_body_sources.get(&id)?;
    state.abort_reason(scope)
}

pub(in crate::network_host) fn consume_fetch_body_value_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    kind: NetworkBodyConsumptionKind,
) -> NetworkBodyConsumption<'s> {
    // A null body converts immediately. Every non-null body uses fully-read's
    // fetch task, even when its native byte storage is already complete.
    let task_destination = if object_has_null_body_slot(scope, object) {
        None
    } else {
        Some(BodyTaskDestination::capture(scope, object))
    };
    consume_network_body_value_from_object_inner(scope, object, kind, None, task_destination).0
}

pub(in crate::network_host) fn consume_network_body_value_from_object_with_chunk_sink<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    kind: NetworkBodyConsumptionKind,
    sink: BodyChunkSink<'s>,
) -> (NetworkBodyConsumption<'s>, Option<v8::Global<v8::Object>>) {
    consume_network_body_value_from_object_inner(scope, object, kind, Some(sink), None)
}

pub(in crate::network_host) fn consume_filtered_response_internal_body_value_from_object_with_chunk_sink<
    's,
>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    kind: NetworkBodyConsumptionKind,
    sink: BodyChunkSink<'s>,
) -> Option<(NetworkBodyConsumption<'s>, Option<v8::Global<v8::Object>>)> {
    let source = filtered_response_internal_body_source_from_object(scope, object)?;
    if network_body_source_kind(scope, source).as_deref() == Some(BODY_SOURCE_KIND_PENDING_STREAM)
        && let Some(stream) = filtered_response_internal_body_stream_from_object(scope, object)
    {
        return Some(consume_readable_body_stream(
            scope,
            object,
            stream,
            kind,
            Some(sink),
            None,
        ));
    }
    Some(consume_network_body_value_from_source_inner(
        scope,
        object,
        Some(source),
        kind,
        Some(sink),
        None,
    ))
}

fn consume_network_body_value_from_object_inner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    kind: NetworkBodyConsumptionKind,
    sink: Option<BodyChunkSink<'s>>,
    task_destination: Option<BodyTaskDestination>,
) -> (NetworkBodyConsumption<'s>, Option<v8::Global<v8::Object>>) {
    let explicit_source = network_body_source_from_object(scope, object);
    consume_network_body_value_from_source_inner(
        scope,
        object,
        explicit_source,
        kind,
        sink,
        task_destination,
    )
}

fn consume_network_body_value_from_source_inner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    explicit_source: Option<v8::Local<'s, v8::Object>>,
    kind: NetworkBodyConsumptionKind,
    sink: Option<BodyChunkSink<'s>>,
    task_destination: Option<BodyTaskDestination>,
) -> (NetworkBodyConsumption<'s>, Option<v8::Global<v8::Object>>) {
    let source = explicit_source.unwrap_or(object);
    let pending_stream =
        network_body_source_kind(scope, source).as_deref() == Some(BODY_SOURCE_KIND_PENDING_STREAM);
    // Replay metadata survives cloning, but reads follow the selected stream.
    // Native storage consumers retain their lock without acquiring a reader.
    let uses_reader = explicit_source.is_none()
        || network_body_source_uses_stream(scope, source)
        || pending_stream && sink.is_some();
    if !uses_reader
        && let Some(stream) = body_stream_object(scope, object)
        && !crate::context_bootstrap::begin_readable_stream_body_consumption(scope, stream)
    {
        let error = v8::Exception::type_error(scope, v8str(scope, "Body stream is locked"));
        return (NetworkBodyConsumption::Rejected(error), None);
    }
    if pending_stream {
        if let Some(sink) = sink
            && let Some(stream) = readable_body_stream_from_object(scope, object)
        {
            return consume_readable_body_stream(
                scope,
                object,
                stream,
                kind,
                Some(sink),
                task_destination,
            );
        }
        let Some(id) = registry_body_source_id(scope, source) else {
            return (NetworkBodyConsumption::Failed, None);
        };
        let Some(resolver) = v8::PromiseResolver::new(scope) else {
            return (NetworkBodyConsumption::Failed, None);
        };
        let promise = resolver.get_promise(scope);
        let materialization_kind = PendingBodyMaterializationKind::new(scope, object, kind);
        let mut ready = None;
        let mut rejected = None;
        if let Some(host) = context_host_mut(scope) {
            inspect_pending_body_source_for_materialization(
                &mut host.pending_network_body_sources,
                id,
                scope,
                resolver,
                materialization_kind.clone_for_ready(),
                task_destination.clone(),
                &mut ready,
                &mut rejected,
            );
        } else if let Some(worker_state) = get_worker_state(scope) {
            inspect_pending_body_source_for_materialization(
                &mut worker_state.borrow_mut().pending_network_body_sources,
                id,
                scope,
                resolver,
                materialization_kind.clone_for_ready(),
                task_destination.clone(),
                &mut ready,
                &mut rejected,
            );
        } else {
            rejected = Some(PendingBodyRejection::Message(
                "Failed to materialize response body".to_owned(),
            ));
        }
        if let Some(rejection) = rejected {
            match rejection {
                PendingBodyRejection::Reason(reason) => {
                    let reason = v8::Local::new(scope, &reason);
                    reject_body_materialization_with_reason(
                        scope,
                        resolver,
                        reason,
                        materialization_kind,
                        task_destination,
                    );
                }
                PendingBodyRejection::Message(error_text) => {
                    reject_body_materialization(
                        scope,
                        resolver,
                        &error_text,
                        materialization_kind,
                        task_destination,
                    );
                }
            }
            return (NetworkBodyConsumption::Pending(promise), None);
        }
        if let Some(bytes) = ready {
            resolve_pending_body_bytes(
                scope,
                resolver,
                bytes,
                materialization_kind,
                task_destination,
            );
            return (NetworkBodyConsumption::Pending(promise), None);
        }
        return (NetworkBodyConsumption::Pending(promise), None);
    }

    if uses_reader && let Some(stream) = readable_body_stream_from_object(scope, object) {
        return consume_readable_body_stream(scope, object, stream, kind, sink, task_destination);
    }

    let bytes = match try_network_body_bytes_from_storage(scope, source, true) {
        Ok(Some(bytes)) => Some(bytes),
        Ok(None) if explicit_source.is_none() && object_has_null_body_slot(scope, object) => {
            Some(Vec::new())
        }
        Ok(None) | Err(_) => None,
    };
    let kind = PendingBodyMaterializationKind::new(scope, object, kind);
    if let Some(task_destination) = task_destination {
        let Some(resolver) = v8::PromiseResolver::new(scope) else {
            return (NetworkBodyConsumption::Failed, None);
        };
        let promise = resolver.get_promise(scope);
        let result = bytes.ok_or_else(|| {
            v8::Exception::type_error(scope, v8str(scope, "Failed to materialize response body"))
        });
        completion::queue_body_completion(scope, resolver, result, kind, task_destination);
        return (NetworkBodyConsumption::Pending(promise), None);
    }
    let Some(bytes) = bytes else {
        return (NetworkBodyConsumption::Failed, None);
    };
    match body_materialization_value(scope, Cow::Owned(bytes), kind) {
        Ok(value) => (NetworkBodyConsumption::Ready(value), None),
        Err(error) => (NetworkBodyConsumption::Rejected(error), None),
    }
}

fn readable_body_stream_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if is_branded_response_object(scope, object) {
        let value = response_slot_value(scope, object, RESPONSE_BODY_SLOT)?;
        return readable_body_stream_from_value(scope, value);
    }
    if is_branded_request_object(scope, object) {
        let value = request_slot_value(scope, object, REQUEST_BODY_SLOT)?;
        return readable_body_stream_from_value(scope, value);
    }
    let value = object.get(scope, v8str(scope, REQUEST_BODY_SLOT).into())?;
    readable_body_stream_from_value(scope, value)
}

pub(crate) fn consume_response_body_into_sink<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    response: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
    sink: BodyChunkSink<'s>,
) -> Result<Option<v8::Local<'s, v8::Promise>>, v8::Local<'s, v8::Value>> {
    set_response_slot_bool(scope, response, RESPONSE_BODY_USED_SLOT, true);
    let stream = readable_body_stream_from_object(scope, response)
        .or_else(|| filtered_response_internal_body_stream_from_object(scope, response))
        .or_else(|| {
            let source = filtered_response_internal_body_source_from_object(scope, response)?;
            registry_body_source_id(scope, source)?;
            Some(new_readable_stream_from_source(scope, source))
        });
    let Some(stream) = stream else {
        return Ok(None);
    };
    let (consumption, _) = consume_readable_body_stream(
        scope,
        owner,
        stream,
        NetworkBodyConsumptionKind::Bytes,
        Some(sink),
        None,
    );
    match consumption {
        NetworkBodyConsumption::Pending(promise) => Ok(Some(promise)),
        NetworkBodyConsumption::Ready(_) => Ok(None),
        NetworkBodyConsumption::Rejected(reason) => Err(reason),
        NetworkBodyConsumption::Failed => Err(v8::Exception::type_error(
            scope,
            v8str(scope, "Could not read the response body"),
        )),
    }
}

fn readable_body_stream_from_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    if value.is_null_or_undefined() {
        return None;
    }
    let Ok(stream) = v8::Local::<v8::Object>::try_from(value) else {
        return None;
    };
    if web_api_interfaces::ReadableStream::is_instance(scope, stream) {
        return Some(stream);
    }
    None
}

fn object_has_null_body_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    if is_branded_response_object(scope, object) {
        return response_slot_value(scope, object, RESPONSE_BODY_SLOT)
            .is_some_and(|value| value.is_null_or_undefined());
    }
    if is_branded_request_object(scope, object) {
        return request_slot_value(scope, object, REQUEST_BODY_SLOT)
            .is_some_and(|value| value.is_null_or_undefined());
    }
    object
        .get(scope, v8str(scope, REQUEST_BODY_SLOT).into())
        .is_some_and(|value| value.is_null_or_undefined())
}

fn inspect_pending_body_source_for_materialization<'s>(
    sources: &mut HashMap<NetworkBodySourceId, PendingNetworkBodySourceState>,
    id: NetworkBodySourceId,
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    kind: PendingBodyMaterializationKind,
    task_destination: Option<BodyTaskDestination>,
    ready: &mut Option<PendingBodyBytes>,
    rejected: &mut Option<PendingBodyRejection>,
) {
    if let Some(state) = sources.get_mut(&id) {
        if let Some(error) = state.error.as_ref() {
            *rejected = Some(
                state
                    .error_reason(scope)
                    .map(|reason| PendingBodyRejection::Reason(v8::Global::new(scope, reason)))
                    .unwrap_or_else(|| PendingBodyRejection::Message(error.message().to_owned())),
            );
            sources.remove(&id);
        } else if state.closed {
            *ready = Some(state.take_body(scope));
            sources.remove(&id);
        } else {
            store_pending_body_metadata(scope, resolver, kind, task_destination);
            state.materializations.push(PendingBodyMaterialization {
                resolver: PendingPromiseResolver::new(scope, resolver),
                _capture: state.capture(),
            });
        }
    } else {
        *rejected = Some(PendingBodyRejection::Message(
            "Failed to materialize response body".to_owned(),
        ));
    }
}

fn register_network_body_bytes(state: NetworkBodySourceState) -> NetworkBodySourceId {
    let id = new_network_body_source_id();
    NETWORK_BODY_SOURCES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .insert(id, state);
    id
}

fn try_clone_remaining_network_body_bytes(
    id: NetworkBodySourceId,
) -> Result<Option<Vec<u8>>, String> {
    NETWORK_BODY_SOURCES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .get(&id)
        .map(NetworkBodySourceState::clone_remaining)
        .transpose()
        .map_err(|error| error.to_string())
}

fn take_remaining_network_body_bytes(id: NetworkBodySourceId) -> Option<Vec<u8>> {
    try_take_remaining_network_body_bytes(id).ok().flatten()
}

fn try_take_remaining_network_body_bytes(
    id: NetworkBodySourceId,
) -> Result<Option<Vec<u8>>, String> {
    NETWORK_BODY_SOURCES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .remove(&id)
        .map(NetworkBodySourceState::into_remaining)
        .transpose()
        .map_err(|error| error.to_string())
}

fn try_take_next_network_body_chunk(id: NetworkBodySourceId) -> Result<Option<Vec<u8>>, String> {
    let mut sources = NETWORK_BODY_SOURCES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock();
    let Some(source) = sources.get_mut(&id) else {
        return Ok(None);
    };
    match source.take_next_chunk(NETWORK_BODY_SOURCE_CHUNK_SIZE) {
        Ok(chunk) => {
            if chunk.is_none() || source.is_done() {
                sources.remove(&id);
            }
            Ok(chunk)
        }
        Err(error) => {
            sources.remove(&id);
            Err(error.to_string())
        }
    }
}

fn append_pending_body_state_bytes(
    scope: &mut v8::PinScope<'_, '_>,
    state: &mut PendingNetworkBodySourceState,
    len: usize,
    bytes: Option<Cow<'_, [u8]>>,
) {
    if state.closed || state.error.is_some() {
        return;
    }
    let immediately_available = state.buffered_len() == 0;
    if state.capture.is_some() {
        if state.capture().is_none() {
            return;
        }
        state.captured_len += len;
    } else if let Some(bytes) = bytes.as_deref() {
        state.bytes.extend_from_slice(bytes);
    }
    if !state.pull_requested
        && state.streaming
        && let Some(stream) = state.stream.to_local(scope)
        && readable_stream_has_pipe_owner(scope, stream)
    {
        state.pull_requested = true;
    }
    if state.pull_requested
        && !state.read_in_progress
        && state.capture.is_some()
        && immediately_available
        && let Some(bytes) =
            bytes.filter(|bytes| !bytes.is_empty() && bytes.len() <= NETWORK_BODY_SOURCE_CHUNK_SIZE)
    {
        state.stream_offset += bytes.len();
        state.pull_requested = false;
        enqueue_pending_body_chunk(scope, state, bytes.into_owned());
    } else if state.pull_requested {
        emit_pending_body_state_chunk(scope, state);
    }
}

fn emit_pending_body_state_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    state: &mut PendingNetworkBodySourceState,
) {
    if state.read_in_progress || state.error.is_some() {
        return;
    }
    let remaining = state.buffered_len();
    if remaining == 0 {
        if state.closed
            && let Some(stream) = state.stream.to_local(scope)
        {
            close_stream(scope, stream);
            state.finish_tee(scope);
        }
        return;
    }
    if !state.pull_requested {
        return;
    }
    if state.capture.is_some() {
        state.read_in_progress = true;
        let id = v8::BigInt::new_from_u64(scope, state.id);
        // File-reading admission needs the Window or Worker state. Defer it
        // until the current body-source table borrow has ended.
        let callback = v8::Function::builder(read_captured_body_chunk)
            .data(id.into())
            .build(scope)
            .expect("captured body read callback must allocate");
        scope.enqueue_microtask(callback);
        return;
    }
    let end = state.stream_offset + remaining.min(NETWORK_BODY_SOURCE_CHUNK_SIZE);
    let chunk = state.bytes[state.stream_offset..end].to_vec();
    state.stream_offset = end;
    state.pull_requested = false;
    if state.streaming && state.materializations.is_empty() {
        state.bytes.drain(..end);
        state.stream_offset = 0;
    }
    enqueue_pending_body_chunk(scope, state, chunk);
}

fn enqueue_pending_body_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    state: &mut PendingNetworkBodySourceState,
    chunk: Vec<u8>,
) {
    let Some(stream) = state.stream.to_local(scope) else {
        return;
    };
    if let Some(buffer) = blob::array_buffer_from_bytes(scope, chunk) {
        let byte_length = buffer.byte_length();
        if let Some(array) = v8::Uint8Array::new(scope, buffer, 0, byte_length) {
            let _ = enqueue_byte_chunk(scope, stream, array.into());
        }
    }
    if state.closed && pending_body_state_has_no_buffered_bytes(state) {
        close_stream(scope, stream);
        state.finish_tee(scope);
    }
}

fn read_captured_body_chunk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let id = v8::Local::<v8::BigInt>::try_from(args.data())
        .expect("captured body source id")
        .u64_value()
        .0;
    let data = with_pending_body_state(scope, id, |_, state| {
        let capture = state.capture()?;
        if state.error.is_some() {
            return None;
        }
        let start = state.stream_offset;
        let end = state
            .captured_len
            .min(start + NETWORK_BODY_SOURCE_CHUNK_SIZE);
        Some(capture.captured_blob(end).slice(start..end))
    })
    .flatten();
    let Some(data) = data else { return };
    let admitted = crate::blob::read::read_with_callback(scope, data, move |scope, result| {
        finish_captured_body_chunk(scope, id, result);
    });
    if !admitted {
        finish_captured_body_chunk(
            scope,
            id,
            Err(io::Error::other("body read owner is closed")),
        );
    }
}

fn finish_captured_body_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    id: NetworkBodySourceId,
    result: io::Result<Vec<u8>>,
) {
    with_pending_body_state(scope, id, |scope, state| {
        state.read_in_progress = false;
        state.pull_requested = false;
        if state.error.is_some() {
            return;
        }
        match result {
            Ok(bytes) => {
                state.stream_offset += bytes.len();
                enqueue_pending_body_chunk(scope, state, bytes);
            }
            Err(error) => {
                if let Some(stream) = state.stream.to_local(scope) {
                    let reason = v8_string(scope, &error.to_string())
                        .map(|message| v8::Exception::type_error(scope, message))
                        .unwrap_or_else(|| v8::undefined(scope).into());
                    error_stream(scope, stream, reason);
                }
                state.error = Some(error.to_string());
                state.capture = None;
                state.finish_tee(scope);
            }
        }
    });
}

fn pending_body_state_has_no_buffered_bytes(state: &PendingNetworkBodySourceState) -> bool {
    !state.read_in_progress && state.buffered_len() == 0
}

#[cfg(test)]
pub(crate) fn pending_network_body_source_buffered_len_for_test(
    scope: &mut v8::PinScope<'_, '_>,
    id: NetworkBodySourceId,
) -> Option<usize> {
    if let Some(host) = context_host_mut(scope) {
        return host
            .pending_network_body_sources
            .get(&id)
            .map(PendingNetworkBodySourceState::buffered_len);
    }
    if let Some(worker_state) = get_worker_state(scope) {
        return worker_state
            .borrow()
            .pending_network_body_sources
            .get(&id)
            .map(PendingNetworkBodySourceState::buffered_len);
    }
    None
}

fn network_body_source_has_remaining(id: NetworkBodySourceId) -> bool {
    NETWORK_BODY_SOURCES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .get(&id)
        .map(|source| !source.is_done())
        .unwrap_or(false)
}

fn track_registry_body_source_lifetime<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    id: NetworkBodySourceId,
) {
    // The registry keeps bytes out of a V8 ArrayBuffer until a Web consumer
    // asks for them. Tie that registry entry to the JS source object as well
    // as to explicit pull/cancel/body-method consumption so unconsumed
    // responses do not leak Rust memory after V8 collects the source.
    crate::v8_finalizer::track_context_owned_v8_finalizer(scope, source, move || {
        let _ = take_remaining_network_body_bytes(id);
    });
}

fn resolve_pending_body_materializations(
    scope: &mut v8::PinScope<'_, '_>,
    id: NetworkBodySourceId,
    materializations: Vec<PendingBodyMaterialization>,
) {
    if materializations.is_empty() {
        return;
    }
    let mut bytes: PendingBodyBytes =
        take_pending_network_body_source_bytes(scope, id).unwrap_or_default();
    let materialization_count = materializations.len();
    for (index, materialization) in materializations.into_iter().enumerate() {
        let Some(resolver) = materialization.resolver.into_local(scope) else {
            continue;
        };
        // Most body sources have exactly one pending materialization. Move the
        // completed buffer into that consumer and clone only when fan-out is
        // actually needed.
        let bytes = if index + 1 == materialization_count {
            std::mem::take(&mut bytes)
        } else {
            bytes.clone()
        };
        let (kind, task_destination) = take_pending_body_metadata(scope, resolver);
        resolve_pending_body_bytes(scope, resolver, bytes, kind, task_destination);
    }
}

fn take_pending_network_body_source_bytes(
    scope: &mut v8::PinScope<'_, '_>,
    id: NetworkBodySourceId,
) -> Option<PendingBodyBytes> {
    if let Some(host) = context_host_mut(scope) {
        return host
            .pending_network_body_sources
            .remove(&id)
            .map(|mut state| state.take_body(scope));
    }
    get_worker_state(scope).and_then(|worker_state| {
        worker_state
            .borrow_mut()
            .pending_network_body_sources
            .remove(&id)
            .map(|mut state| state.take_body(scope))
    })
}

fn resolve_pending_body_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    body: PendingBodyBytes,
    kind: PendingBodyMaterializationKind,
    destination: Option<BodyTaskDestination>,
) {
    let data = match body {
        PendingBodyBytes::Empty => {
            resolve_body_materialization(scope, resolver, Vec::new(), kind, destination);
            return;
        }
        PendingBodyBytes::Memory(bytes) => {
            resolve_body_materialization(scope, resolver, bytes, kind, destination);
            return;
        }
        PendingBodyBytes::Captured(data) => data,
    };
    if let PendingBodyMaterializationKind::Blob { headers } = &kind {
        let mime = body_blob_type(scope, headers.clone());
        if let Some(blob) = blob::build_blob_object_from_data(scope, data, mime) {
            if let Some(destination) = destination {
                completion::queue_body_value(scope, resolver, blob.into(), destination);
            } else {
                let _ = moli_v8_util::js::pending::resolve(scope, resolver, blob.into());
            }
        } else {
            reject_body_materialization(
                scope,
                resolver,
                "Failed to create Blob body",
                kind,
                destination,
            );
        }
        return;
    }
    // A small native body already in memory follows the existing Networking
    // completion path without waiting for an unrelated FileReading task.
    if let Some(bytes) = data.as_bytes() {
        resolve_body_materialization(scope, resolver, bytes, kind, destination);
        return;
    }
    let pending = v8::Global::new(scope, resolver);
    let failure_kind = kind.clone_for_ready();
    let failure_destination = destination.clone();
    if !crate::blob::read::read_with_callback(scope, data, move |scope, result| {
        let resolver = v8::Local::new(scope, pending);
        match result {
            Ok(bytes) => resolve_body_materialization(scope, resolver, bytes, kind, destination),
            Err(error) => {
                reject_body_materialization(scope, resolver, &error.to_string(), kind, destination)
            }
        }
    }) {
        reject_body_materialization(
            scope,
            resolver,
            "Body read owner is closed",
            failure_kind,
            failure_destination,
        );
    }
}

fn reject_pending_body_materializations_with_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    materializations: Vec<PendingBodyMaterialization>,
    reason: v8::Local<'s, v8::Value>,
) {
    for materialization in materializations {
        let Some(resolver) = materialization.resolver.into_local(scope) else {
            continue;
        };
        let (kind, task_destination) = take_pending_body_metadata(scope, resolver);
        reject_body_materialization_with_reason(scope, resolver, reason, kind, task_destination);
    }
}

fn reject_body_materialization<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    error_text: &str,
    kind: PendingBodyMaterializationKind,
    task_destination: Option<BodyTaskDestination>,
) {
    let error = v8_string(scope, error_text)
        .map(|message| v8::Exception::type_error(scope, message))
        .unwrap_or_else(|| v8::undefined(scope).into());
    reject_body_materialization_with_reason(scope, resolver, error, kind, task_destination);
}

fn reject_body_materialization_with_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    error: v8::Local<'s, v8::Value>,
    kind: PendingBodyMaterializationKind,
    task_destination: Option<BodyTaskDestination>,
) {
    if let Some(destination) = task_destination {
        completion::queue_body_completion(scope, resolver, Err(error), kind, destination);
    } else {
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
    }
}

fn resolve_body_materialization<'s, 'bytes>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    bytes: impl Into<Cow<'bytes, [u8]>>,
    kind: PendingBodyMaterializationKind,
    task_destination: Option<BodyTaskDestination>,
) {
    let bytes = bytes.into();
    if let Some(destination) = task_destination {
        if matches!(
            kind,
            PendingBodyMaterializationKind::ArrayBuffer(_)
                | PendingBodyMaterializationKind::Bytes(_)
        ) {
            match body_materialization_value(scope, bytes, kind) {
                Ok(value) => completion::queue_body_value(scope, resolver, value, destination),
                Err(error) => {
                    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
                }
            }
        } else {
            completion::queue_body_completion(
                scope,
                resolver,
                Ok(bytes.into_owned()),
                kind,
                destination,
            );
        }
        return;
    }
    match body_materialization_value(scope, bytes, kind) {
        Ok(value) => {
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
        }
        Err(error) => {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        }
    }
}

fn body_materialization_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Cow<'_, [u8]>,
    kind: PendingBodyMaterializationKind,
) -> Result<v8::Local<'s, v8::Value>, v8::Local<'s, v8::Value>> {
    match kind {
        PendingBodyMaterializationKind::Text => {
            // Fetch decodes as UTF-8 while removing exactly one initial BOM,
            // independent of the body's MIME type or any UTF-16 byte marker.
            let text = encoding_rs::UTF_8.decode_with_bom_removal(&bytes).0;
            v8_string(scope, &text)
                .map(Into::into)
                .ok_or_else(|| v8::undefined(scope).into())
        }
        PendingBodyMaterializationKind::Json => {
            let text = encoding_rs::UTF_8.decode_with_bom_removal(&bytes).0;
            let Some(text) = v8_string(scope, &text) else {
                return Err(v8::undefined(scope).into());
            };
            let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
            let scope = try_catch.init();
            v8::json::parse(&scope, text).ok_or_else(|| {
                scope
                    .exception()
                    .unwrap_or_else(|| v8::undefined(&scope).into())
            })
        }
        PendingBodyMaterializationKind::ArrayBuffer(realm) => {
            binary_body_materialization_value(scope, bytes.into_owned(), realm, false)
        }
        PendingBodyMaterializationKind::Bytes(realm) => {
            binary_body_materialization_value(scope, bytes.into_owned(), realm, true)
        }
        PendingBodyMaterializationKind::Blob { headers } => {
            let mime_type = body_blob_type(scope, headers);
            blob::build_blob_object(scope, bytes.into_owned(), mime_type)
                .map(Into::into)
                .ok_or_else(|| v8::undefined(scope).into())
        }
        PendingBodyMaterializationKind::FormData { headers } => {
            let content_type = body_mime_type(scope, headers);
            let multipart_boundary = multipart_form_data_boundary(&content_type);
            if let Some(boundary) = multipart_boundary.as_deref() {
                crate::context_bootstrap::form_data_object_from_multipart_bytes(
                    scope, &bytes, boundary,
                )
                .ok_or_else(|| {
                    v8_string(scope, "Failed to materialize response body")
                        .map(|message| v8::Exception::type_error(scope, message))
                        .unwrap_or_else(|| v8::undefined(scope).into())
                })
            } else if is_form_urlencoded_mime(&content_type) {
                crate::context_bootstrap::form_data_object_from_urlencoded_bytes(scope, &bytes)
                    .ok_or_else(|| {
                        v8_string(scope, "Failed to materialize response body")
                            .map(|message| v8::Exception::type_error(scope, message))
                            .unwrap_or_else(|| v8::undefined(scope).into())
                    })
            } else {
                Err(
                    v8_string(scope, BODY_FORM_DATA_UNSUPPORTED_CONTENT_TYPE_ERROR_TEXT)
                        .map(|message| v8::Exception::type_error(scope, message))
                        .unwrap_or_else(|| v8::undefined(scope).into()),
                )
            }
        }
    }
}

fn body_blob_type(
    scope: &mut v8::PinScope<'_, '_>,
    headers: Option<v8::Global<v8::Object>>,
) -> String {
    let Some(headers) = headers else {
        return String::new();
    };
    let headers = v8::Local::new(scope, headers);
    let entries = headers_entries(scope, headers);
    moli_fetch::headers_from_byte_strings(&entries)
        .expect("Headers contain ByteStrings")
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| {
            moli_file_api::normalize_blob_mime_type(&moli_fetch::decode_header_value(&value))
        })
        .unwrap_or_default()
}

fn body_mime_type(
    scope: &mut v8::PinScope<'_, '_>,
    headers: Option<v8::Global<v8::Object>>,
) -> String {
    let Some(headers) = headers else {
        return String::new();
    };
    let headers = v8::Local::new(scope, headers);
    let entries = headers_entries(scope, headers);
    let headers =
        moli_fetch::headers_from_byte_strings(&entries).expect("Headers contain ByteStrings");
    // Preserve MIME parameter values (including charset and boundary case).
    // Blob constructor normalization and Resource Timing minimization are
    // different algorithms from Fetch's get-the-MIME-type operation.
    moli_web_mime::extract_response_mime_type(&headers)
        .map(|mime| mime.to_string())
        .unwrap_or_default()
}

fn binary_body_materialization_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
    realm: v8::Global<v8::Context>,
    as_uint8_array: bool,
) -> Result<v8::Local<'s, v8::Value>, v8::Local<'s, v8::Value>> {
    let realm = v8::Local::new(scope, realm);
    let value = {
        let scope = &mut v8::ContextScope::new(scope, realm);
        let len = bytes.len();
        blob::array_buffer_from_bytes(scope, bytes)
            .and_then(|buffer| {
                if as_uint8_array {
                    v8::Uint8Array::new(scope, buffer, 0, len).map(Into::into)
                } else {
                    Some(v8::Local::<v8::Value>::from(buffer))
                }
            })
            .map(|value| v8::Global::new(scope, value))
    };
    value
        .map(|value| v8::Local::new(scope, value))
        .ok_or_else(|| v8::undefined(scope).into())
}

fn registry_body_source_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> Option<NetworkBodySourceId> {
    let value = network_body_source_slot_value(scope, source, NETWORK_BODY_SOURCE_ID_SLOT)?;
    if let Ok(big) = v8::Local::<v8::BigInt>::try_from(value) {
        let (n, _lossless) = big.u64_value();
        return Some(n);
    }
    value.uint32_value(scope).map(NetworkBodySourceId::from)
}

fn registry_body_source_pull_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = args.this();
    mark_registry_body_source_used(scope, source);
    let controller = args.get(0);
    let chunk_result = registry_body_source_id(scope, source)
        .map(try_take_next_network_body_chunk)
        .transpose()
        .map(Option::flatten);
    if let Ok(controller) = v8::Local::<v8::Object>::try_from(controller) {
        let bytes = match chunk_result {
            Ok(bytes) => bytes.unwrap_or_default(),
            Err(error_text) => {
                let reason = v8_string(scope, &error_text)
                    .map(|message| v8::Exception::type_error(scope, message))
                    .unwrap_or_else(|| v8::undefined(scope).into());
                let _ = call_controller_method(scope, controller, "error", &[reason]);
                rv.set_undefined();
                return;
            }
        };
        if !bytes.is_empty()
            && let Some(buffer) = blob::array_buffer_from_bytes(scope, bytes)
        {
            let byte_length = buffer.byte_length();
            if let Some(chunk) = v8::Uint8Array::new(scope, buffer, 0, byte_length) {
                let _ = call_controller_method(scope, controller, "enqueue", &[chunk.into()]);
            }
        }
        if registry_body_source_id(scope, source)
            .is_none_or(|id| !network_body_source_has_remaining(id))
        {
            let _ = call_controller_method(scope, controller, "close", &[]);
        }
    }
    rv.set_undefined();
}

fn registry_body_source_cancel_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(id) = registry_body_source_id(scope, args.this()) {
        let _ = take_remaining_network_body_bytes(id);
    }
    mark_registry_body_source_used(scope, args.this());
    rv.set_undefined();
}

fn pending_body_source_pull_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = args.this();
    mark_registry_body_source_used(scope, source);
    // Internal read requests can ask for another chunk while network delivery
    // still borrows its pending-source state. Access that state after enqueue
    // has returned, while retaining the stream's synchronous read request.
    let callback = v8::Function::builder(pending_body_source_pull_microtask)
        .data(source.into())
        .build(scope)
        .expect("pending body pull callback must allocate");
    scope.enqueue_microtask(callback);
    rv.set_undefined();
}

fn pending_body_source_pull_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = v8::Local::<v8::Object>::try_from(args.data())
        .expect("pending body pull must retain its source");
    if let Some(id) = registry_body_source_id(scope, source) {
        pull_pending_network_body_source(scope, id);
    }
}

fn pull_pending_network_body_source(scope: &mut v8::PinScope<'_, '_>, id: NetworkBodySourceId) {
    with_pending_body_state(scope, id, |scope, state| {
        state.streaming = true;
        state.pull_requested = true;
        emit_pending_body_state_chunk(scope, state);
    });
}

fn pending_body_source_cancel_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let mut cancel_promise = None;
    if let Some(id) = registry_body_source_id(scope, args.this()) {
        if let Some(Some(tee)) = with_pending_body_state(scope, id, |_, state| state.tee.take())
            && let Some(resolver) = v8::PromiseResolver::new(scope)
        {
            cancel_promise = Some(resolver.get_promise(scope));
            let mut resolver = PendingPromiseResolver::new(scope, resolver);
            resolver.retain_in_realm(scope);
            CaptureTee::cancel(&tee, scope, vec![resolver]);
        }
        if let Some(host) = context_host_mut(scope) {
            if let Some(root_id) = cancel_pending_network_body_source_in_maps(
                scope,
                &mut host.pending_network_body_sources,
                &mut host.pending_network_body_clones,
                id,
            ) {
                let timing = host.cancel_streaming_subresource_body_source(root_id);
                if let Some((context, entry)) = timing {
                    let context = v8::Local::new(scope, &context);
                    let scope = &mut v8::ContextScope::new(scope, context);
                    crate::context_bootstrap::record_resource_performance_entry(scope, entry);
                }
            }
        } else if let Some(worker_state) = get_worker_state(scope) {
            let canceled_load = {
                let state = &mut *worker_state.borrow_mut();
                cancel_pending_network_body_source_in_maps(
                    scope,
                    &mut state.pending_network_body_sources,
                    &mut state.pending_network_body_clones,
                    id,
                )
                .and_then(|root_id| state.fetch_body_load(root_id))
            };
            if let Some(load) = canceled_load {
                load.cancel();
            }
        }
    }
    mark_registry_body_source_used(scope, args.this());
    if let Some(promise) = cancel_promise {
        rv.set(promise.into());
    } else {
        rv.set_undefined();
    }
}

fn mark_registry_body_source_used<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) {
    if let Some(owner) = get_private_value(scope, source, NETWORK_BODY_SOURCE_OWNER_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        // Tee and transfer replace the public body while retaining this producer.
        // Reading the old stream must not consume its former owner's new branch.
        if network_body_source_from_object(scope, owner) != Some(source) {
            return;
        }
        if is_branded_response_object(scope, owner) {
            set_response_slot_bool(scope, owner, RESPONSE_BODY_USED_SLOT, true);
        } else if is_branded_request_object(scope, owner) {
            set_request_slot_bool(scope, owner, REQUEST_BODY_USED_SLOT, true);
        }
    }
}

fn call_controller_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    controller: v8::Local<'s, v8::Object>,
    name: &'static str,
    argv: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Value>> {
    let method = controller.get(scope, v8str(scope, name).into())?;
    let method = v8::Local::<v8::Function>::try_from(method).ok()?;
    moli_v8_util::js::pending::call(scope, method, controller.into(), argv).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_body_source_file_read_errors_are_not_silent_empty_bodies() {
        let pool = moli_disk_pool::DiskPool::new(None).unwrap();
        let mut writer = moli_file_api::body_data::BodyDataWriter::new(1, Some(pool.clone()));
        writer.try_append(b"corrupt").unwrap();
        let body = writer.finish();
        pool.truncate_file_for_test(0).unwrap();
        let register = || {
            let id = new_network_body_source_id();
            NETWORK_BODY_SOURCES
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .insert(
                    id,
                    NetworkBodySourceState {
                        body: body.clone(),
                        offset: 0,
                    },
                );
            id
        };
        let id = register();
        assert!(try_clone_remaining_network_body_bytes(id).is_err());
        assert!(try_take_next_network_body_chunk(id).is_err());
        assert!(!network_body_source_has_remaining(id));

        let id = register();
        assert!(try_take_remaining_network_body_bytes(id).is_err());
        assert!(!network_body_source_has_remaining(id));
    }
}
