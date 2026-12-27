pub use crate::{
    SharedWebStorageStore, WebStorageAreaKind, WebStorageMutation, WebStorageMutationRecord,
    WebStorageMutationSubscription, WebStorageString, web_storage_partitioned_area_key,
};
use moli_fetch::RequestResourceType;

use crate::types::SubresourceResourceType;

mod backend;
pub mod context;
mod devtools_resource_load;
pub(crate) mod loads;
pub mod navigation;
mod pending_bodies;
pub(crate) use pending_bodies::PendingBody;
mod policy;
pub(crate) mod preloads;
mod request_client;
mod resource_loader;
mod resource_output;
pub(crate) use resource_loader::{
    ResourceLoadOutcome, ResourceResponseSource, ResourceServiceWorkerContext, ResourceTextRequest,
};
pub(crate) use resource_output::ResourceNetworkOutput;
mod task_runner;

pub use backend::{
    BrowserParkableImageDiagnostics, BrowserResourceDiskPoolDiagnostics, BrowserResourceRuntime,
    BrowserResourceRuntimeDiagnostics, BrowserResourceRuntimeOwner,
    BrowserResourceRuntimeOwnerError, BrowserResourceRuntimeOwnerRegistrar,
    BrowserResourceRuntimeOwnerRegistration, SharedMemoryResourceCacheDiagnostics,
};
pub(crate) use backend::{
    BrowserResourceRuntimeBinding, BrowserResourceRuntimeOwnerRoot, CorsPreflightCacheKey,
    CorsPreflightResult,
};
pub use devtools_resource_load::{
    RendererNetworkResourceLoadOutcome, RendererNetworkResourceLoadPreparation,
    RendererNetworkResourceLoadResponse, RendererPreparedNetworkResourceLoad,
};
pub use policy::{
    NavigationNetworkError, NavigationNetworkErrorKind, NetworkEventSubscription,
    PageNetworkPolicy, PageNetworkPolicySnapshot,
};
pub(crate) use request_client::streaming_raw_response_from_local_response;
pub use request_client::{ResourceRequestClient, ResourceRequestClientOwner};
pub use task_runner::RendererResourceTaskRunner;

pub(crate) fn request_resource_type_for_subresource(
    resource_type: SubresourceResourceType,
) -> Option<RequestResourceType> {
    match resource_type {
        SubresourceResourceType::Script => Some(RequestResourceType::Script),
        SubresourceResourceType::Stylesheet => Some(RequestResourceType::CssStyleSheet),
        SubresourceResourceType::Image => Some(RequestResourceType::Image),
        SubresourceResourceType::Font => Some(RequestResourceType::Font),
        SubresourceResourceType::Audio
        | SubresourceResourceType::Video
        | SubresourceResourceType::Media => Some(RequestResourceType::Media),
        SubresourceResourceType::TextTrack => Some(RequestResourceType::TextTrack),
        SubresourceResourceType::Ping => Some(RequestResourceType::Ping),
        SubresourceResourceType::CspReport => Some(RequestResourceType::CspReport),
        SubresourceResourceType::Dictionary => Some(RequestResourceType::Dictionary),
        SubresourceResourceType::Manifest => Some(RequestResourceType::Manifest),
        SubresourceResourceType::Document
        | SubresourceResourceType::Fetch
        | SubresourceResourceType::EventSource
        | SubresourceResourceType::Xhr
        | SubresourceResourceType::WebSocket => None,
    }
}

mod interception_body;
pub(crate) mod interception_control;
pub use interception_body::ResourceInterceptionBody;
pub(crate) mod interception_output;
pub use interception_control::{ResourceInterceptionPause, ResourceInterceptionReply};
pub use interception_output::{ResourceInterceptionEvent, ResourceInterceptionPolicy};

pub(crate) mod synchronous_load;
