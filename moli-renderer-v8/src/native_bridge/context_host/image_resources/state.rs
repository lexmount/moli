use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, OnceLock, Weak},
};

use moli_layout::{LayoutImageContent, LayoutImageResource, ReplacedMetrics};
use parking_lot::Mutex;

use super::{
    ImageResourceRequestIdentity, ImageResponseDescriptor,
    css::CssImageResourceStore,
    decode::{DecodeInbox, DecodeMessage, ImageDecodeCoordinator},
    preload::{ScannedImagePreloadStore, SharedScannedImagePreloadLoad},
};
use crate::native_bridge::context_host::visual_resource_generation::VisualResourceGeneration;
use crate::types::{ImageFetchKey, ImageRequestKey};
use crate::{
    document_runtime::DomHandle,
    resource::{DecodedImageContent, ImageSource},
};

pub(in crate::native_bridge::context_host) struct ImageResourceStore {
    slots: HashMap<DomHandle, ImageResourceSlot>,
    // Only accepted screen layout attaches an image. Detaching it leaves
    // the request and its consumers (decode(), canvas, etc.) untouched.
    bindings: RefCell<HashMap<DomHandle, ImageLayoutBinding>>,
    // Removal ends a presentation immediately. A remove + reinsert before
    // layout can still reuse the very same principal box.
    removed_bindings: RefCell<HashMap<DomHandle, Vec<DomHandle>>>,
    ready_by_request: ReadyImageResourceIndex,
    pub(super) css: CssImageResourceStore,
    pub(super) scanned: ScannedImagePreloadStore,
    pub(super) decode: ImageDecodeCoordinator,
    visual_generation: VisualResourceGeneration,
}

struct ImageResourceSlot {
    identity: ImageResourceRequestIdentity,
    // Changing sizes=auto can change the presentation of the same bytes.
    // Keep the fetch/decode identity and the available-image index immutable.
    density: f64,
    // A new load event can still describe the same current image request.
    request_sequence: super::super::ImageLoadEventId,
    state: ImageResourceState,
    retained_current: Option<RetainedImageRequest>,
    scanned_preload: Option<SharedScannedImagePreloadLoad>,
}

// A replacement keeps currentSrc until it settles. A metadata response has
// its own encoded source. For a decoded response only the existing display
// owns the old pixels, so removing that display or reclaiming its budget can
// release them without changing the pending request.
#[derive(Clone)]
enum RetainedImageRequest {
    Encoded(Arc<ReadyImageResource>, f64),
    Decoded {
        image: Weak<ImageSource>,
        source_size: [f64; 2],
        origin_clean: bool,
    },
}

impl ImageResourceSlot {
    fn retain_current(&self) -> Option<RetainedImageRequest> {
        let ImageResourceState::Ready(resource) = &self.state else {
            return self.retained_current.clone();
        };
        let density = self.density;
        Some(if let ReadySource::Renderable(image) = &resource.source {
            let (width, height) = intrinsic_dimensions_at_density(&resource.descriptor, density);
            RetainedImageRequest::Decoded {
                image: Arc::downgrade(image),
                source_size: [width, height],
                origin_clean: resource.descriptor.origin_clean,
            }
        } else {
            RetainedImageRequest::Encoded(Arc::clone(resource), density)
        })
    }

    fn current_ready(&self) -> Option<(&ReadyImageResource, f64)> {
        if let ImageResourceState::Ready(resource) = &self.state {
            return Some((resource, self.density));
        }
        match self.retained_current.as_ref()? {
            RetainedImageRequest::Encoded(resource, density) => Some((resource, *density)),
            RetainedImageRequest::Decoded { .. } => None,
        }
    }
}

enum ImageResourceState {
    Pending,
    DecodeQueued {
        descriptor: ImageResponseDescriptor,
        inbox: Arc<DecodeInbox>,
        layout_size_ready: bool,
        renderable: bool,
    },
    Ready(Arc<ReadyImageResource>),
    Failed,
}

struct ImageLayoutBinding {
    document: DomHandle,
    // Embedded CSS is laid out separately from the outer SVG viewport.
    svg_root: Option<DomHandle>,
    // Temporary mark consumed by the same layout pass's retain call.
    seen: bool,
    // A binding owns display content, never the request (which would keep
    // its URL in the Document's list of available images).
    displayed: Option<LayoutImage>,
}

#[derive(Clone)]
struct LayoutImage {
    source: Option<Arc<ImageSource>>,
    size: LayoutImageSize,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct LayoutImageSize {
    // Painting needs a concrete object size even when auto layout only has
    // a ratio. Keep both with the displayed image across pending requests.
    concrete: (f32, f32),
    ratio_only: Option<f32>,
}

impl LayoutImageSize {
    fn from_descriptor(descriptor: &ImageResponseDescriptor, density: f64) -> Self {
        let ratio_only = match descriptor.decode_metadata {
            super::ImageDecodeMetadata::Svg(metadata)
                if metadata.intrinsic_width.is_none() && metadata.intrinsic_height.is_none() =>
            {
                metadata.intrinsic_ratio
            }
            _ => None,
        };
        Self {
            concrete: intrinsic_dimensions(descriptor, density),
            ratio_only,
        }
    }

    pub(super) fn replaced_metrics(self) -> ReplacedMetrics {
        if let Some(ratio) = self.ratio_only {
            return ReplacedMetrics {
                intrinsic_ratio: Some(ratio),
                ..ReplacedMetrics::default()
            };
        }
        ReplacedMetrics {
            intrinsic_width: Some(self.concrete.0),
            intrinsic_height: Some(self.concrete.1),
            ..ReplacedMetrics::default()
        }
    }
}

impl ImageResourceSlot {
    fn layout_image(&self) -> Option<LayoutImage> {
        let ImageResourceState::Ready(resource) = &self.state else {
            return None;
        };
        Some(LayoutImage {
            source: resource.render_source().cloned(),
            size: LayoutImageSize::from_descriptor(&resource.descriptor, self.density),
        })
    }
}

pub(super) struct ReadyImageResource {
    pub(super) descriptor: ImageResponseDescriptor,
    source: ReadySource,
}

enum ReadySource {
    #[cfg(test)]
    MetadataOnly,
    DecodeOnly {
        source: Arc<ImageSource>,
        drawable: OnceLock<()>,
    },
    DeferredSvg {
        encoded: moli_parkable_image::ParkableImage,
        source: OnceLock<Arc<ImageSource>>,
        drawable: OnceLock<()>,
    },
    Renderable(Arc<ImageSource>),
}

impl ReadySource {
    fn decode_only(source: Arc<ImageSource>) -> Self {
        if let ImageSource::Raster(raster) = source.as_ref() {
            raster.encoded.request_parking();
        }
        Self::DecodeOnly {
            source,
            drawable: OnceLock::new(),
        }
    }
}

impl ReadyImageResource {
    pub(super) fn renderable(
        descriptor: ImageResponseDescriptor,
        source: Arc<ImageSource>,
    ) -> Self {
        Self {
            descriptor,
            source: ReadySource::Renderable(source),
        }
    }

    // Pixel jobs hold weak references. Keep the source with this response so
    // concurrent decode() calls share a job and retirement can still cancel it.
    pub(super) fn pixel_source(
        &self,
        decode: &ImageDecodeCoordinator,
    ) -> Result<Option<&Arc<ImageSource>>, String> {
        match &self.source {
            ReadySource::DecodeOnly { source, .. } => Ok(Some(source)),
            ReadySource::DeferredSvg {
                encoded, source, ..
            } => {
                if let Some(image) = source.get() {
                    return Ok(Some(image));
                }
                let image = decode.svg_source_for_pixels(&self.descriptor, encoded)?;
                Ok(Some(source.get_or_init(|| image)))
            }
            _ => Ok(self.render_source()),
        }
    }

    pub(super) fn render_source(&self) -> Option<&Arc<ImageSource>> {
        match &self.source {
            ReadySource::Renderable(source) => Some(source),
            ReadySource::DecodeOnly { source, drawable } => drawable.get().map(|_| source),
            ReadySource::DeferredSvg {
                source, drawable, ..
            } => {
                // Explicit decode alone must not opt a metadata-only page into paint.
                drawable.get()?;
                source.get()
            }
            #[cfg(test)]
            ReadySource::MetadataOnly => None,
        }
    }

    #[cfg(test)]
    pub(super) fn metadata_only(descriptor: ImageResponseDescriptor) -> Self {
        Self {
            descriptor,
            source: ReadySource::MetadataOnly,
        }
    }

    pub(super) fn for_layout(&self, density: f64) -> Option<LayoutImageResource> {
        Some(layout_image(
            self.render_source()?,
            intrinsic_dimensions(&self.descriptor, density),
        ))
    }
}

fn layout_image(
    decoded: &ImageSource,
    (intrinsic_width, intrinsic_height): (f32, f32),
) -> LayoutImageResource {
    let content = match decoded {
        ImageSource::Raster(source) => {
            LayoutImageContent::Raster(moli_layout::PaintImageResource::Source(source.clone()))
        }
        ImageSource::Svg { document, .. } => LayoutImageContent::SvgSource(document.clone()),
    };
    LayoutImageResource {
        intrinsic_width,
        intrinsic_height,
        content,
    }
}

/// Weak per-Document fetch index shared by HTML image slots and CSS
/// image slots: each Document's HTML "list of available images".
///
/// The index owns no drawable source. It only lets independent consumers of
/// the same fetch in one Document reuse an immutable resource
/// while at least one slot of that Document still retains it.
/// Each element applies its selected density when presenting the response.
///
/// It is keyed by Document because a hit skips the network request. The spec
/// lets a user agent copy entries between Documents only with "ignore
/// higher-layer caching" unset, so a copy must still honour HTTP caching
/// (`Cache-Control: no-store`, revalidation). This index does not track
/// cacheability, so it never crosses a Document boundary. Another Document,
/// for example a frame asking for the same URL, issues its own request.
/// A renderer cache hit can still share decoded content after that request
/// has passed its own policy checks.
#[derive(Clone, Default)]
pub(super) struct ReadyImageResourceIndex {
    inner: Arc<Mutex<ReadyImageResourceSnapshot>>,
}

type ReadyImageResourcesByDocument =
    HashMap<DomHandle, HashMap<ImageFetchKey, Weak<ReadyImageResource>>>;

/// Freezes the exact requests available to a paint without keeping their
/// decoded content alive after the owning slots are retired.
#[derive(Clone, Default)]
pub(super) struct ReadyImageResourceSnapshot(Arc<ReadyImageResourcesByDocument>);

impl ReadyImageResourceSnapshot {
    fn get(
        &self,
        document: DomHandle,
        request: &ImageRequestKey,
    ) -> Option<Arc<ReadyImageResource>> {
        self.0
            .get(&document)
            .and_then(|requests| requests.get(request.fetch_key()))
            .and_then(Weak::upgrade)
    }

    /// CSS paint needs a drawable source.
    /// An HTML image slot can be metadata-ready under `Mock` layout; treating
    /// that entry as paint-ready would suppress the CSS consumer's fetch while
    /// providing neither pixels nor a vector tree.
    pub(super) fn get_drawable(
        &self,
        document: DomHandle,
        request: &ImageRequestKey,
    ) -> Option<Arc<ReadyImageResource>> {
        self.get(document, request)
            .filter(|resource| resource.render_source().is_some())
    }
}

impl ReadyImageResourceIndex {
    pub(super) fn snapshot(&self) -> ReadyImageResourceSnapshot {
        self.inner.lock().clone()
    }

    pub(super) fn get(
        &self,
        document: DomHandle,
        request: &ImageRequestKey,
    ) -> Option<Arc<ReadyImageResource>> {
        self.inner.lock().get(document, request)
    }

    pub(super) fn get_drawable(
        &self,
        document: DomHandle,
        request: &ImageRequestKey,
    ) -> Option<Arc<ReadyImageResource>> {
        self.inner.lock().get_drawable(document, request)
    }

    pub(super) fn insert(
        &self,
        document: DomHandle,
        request: ImageRequestKey,
        resource: &Arc<ReadyImageResource>,
    ) {
        Arc::make_mut(&mut self.inner.lock().0)
            .entry(document)
            .or_default()
            .insert(request.fetch_key().clone(), Arc::downgrade(resource));
    }

    pub(super) fn contains_live(&self, document: DomHandle, request: &ImageRequestKey) -> bool {
        self.inner
            .lock()
            .0
            .get(&document)
            .and_then(|requests| requests.get(request.fetch_key()))
            .is_some_and(|resource| resource.strong_count() > 0)
    }

    pub(super) fn prune_dead(&self) {
        let mut inner = self.inner.lock();
        let documents = Arc::make_mut(&mut inner.0);
        documents.retain(|_, requests| {
            requests.retain(|_, resource| resource.strong_count() > 0);
            !requests.is_empty()
        });
    }
}

impl Default for ImageResourceStore {
    fn default() -> Self {
        Self::new(VisualResourceGeneration::default())
    }
}

impl Drop for ImageResourceStore {
    fn drop(&mut self) {
        self.decode.budget().close_jobs();
    }
}

impl ImageResourceStore {
    pub(in crate::native_bridge::context_host) fn new(
        visual_generation: VisualResourceGeneration,
    ) -> Self {
        let ready_by_request = ReadyImageResourceIndex::default();
        let decode = ImageDecodeCoordinator::default();
        Self {
            slots: HashMap::new(),
            bindings: RefCell::default(),
            removed_bindings: RefCell::default(),
            css: CssImageResourceStore::new(ready_by_request.clone(), visual_generation.clone()),
            scanned: ScannedImagePreloadStore::new(
                ready_by_request.clone(),
                decode.clone(),
                visual_generation.clone(),
            ),
            ready_by_request,
            decode,
            visual_generation,
        }
    }

    pub(super) fn begin(
        &mut self,
        identity: ImageResourceRequestIdentity,
        retain_current: bool,
    ) -> bool {
        let ready = self
            .ready_by_request
            .get(identity.document_handle, &identity.request_key)
            // A scanned response still needs an exact claim and the
            // element's own response and canvas checks.
            .filter(|_| !self.scanned.contains(&identity));
        // The latest admission owns transport and decode. An available HTML
        // image keeps its current response until the replacement settles.
        let retained_current = if retain_current && ready.is_none() {
            self.slots
                .get(&identity.element)
                .filter(|slot| {
                    slot.identity.document_handle == identity.document_handle
                        && slot.identity.document_owner == identity.document_owner
                })
                .and_then(ImageResourceSlot::retain_current)
        } else {
            None
        };
        let has_retained_current = retained_current.is_some();
        let element = identity.element;
        // Reselecting the same available image (e.g. on insertion into a
        // picture) must not invalidate decode() while its pixels are pending.
        // A replacement followed by a switch back starts a new request.
        let request_sequence = match (self.slots.get(&element), &ready) {
            (Some(slot), Some(resource))
                if slot.identity.document_owner == identity.document_owner
                    && slot.identity.document_handle == identity.document_handle
                    && slot.identity.request_key == identity.request_key
                    && matches!(&slot.state, ImageResourceState::Ready(current)
                        if Arc::ptr_eq(current, resource)) =>
            {
                slot.request_sequence
            }
            _ => identity.sequence,
        };
        self.slots.insert(
            element,
            ImageResourceSlot {
                density: identity.request_key.density(),
                identity,
                request_sequence,
                state: ready.map_or(ImageResourceState::Pending, ImageResourceState::Ready),
                retained_current,
                scanned_preload: None,
            },
        );
        self.update_binding(element);
        has_retained_current
    }

    /// The request can progress while detached. A pending request leaves a
    /// continuous binding alone, including across multiple reselections.
    fn update_binding(&mut self, element: DomHandle) {
        let slot = &self.slots[&element];
        let bindings = self.bindings.get_mut();
        if let Some(binding) = bindings.get_mut(&element) {
            if binding.document != slot.identity.document_handle {
                bindings.remove(&element);
            } else if matches!(
                slot.state,
                ImageResourceState::Ready(_) | ImageResourceState::Failed
            ) {
                binding.displayed = slot.layout_image();
            }
        }
        self.visual_generation.bump();
    }

    pub(super) fn identity(&self, element: DomHandle) -> Option<&ImageResourceRequestIdentity> {
        Some(&self.slots.get(&element)?.identity)
    }

    pub(super) fn selection(
        &self,
        element: DomHandle,
    ) -> Option<(&ImageResourceRequestIdentity, f64)> {
        let slot = self.slots.get(&element)?;
        Some((&slot.identity, slot.density))
    }

    pub(super) fn set_density(&mut self, element: DomHandle, density: f64) {
        let Some(slot) = self.slots.get_mut(&element) else {
            return;
        };
        slot.density = density;
        if matches!(slot.state, ImageResourceState::Ready(_)) {
            self.update_binding(element);
        }
    }

    pub(super) fn claim_scanned_preload(
        &mut self,
        element: DomHandle,
    ) -> Option<SharedScannedImagePreloadLoad> {
        let identity = self.identity(element)?.clone();
        let load = self.scanned.claim(&identity)?;
        let slot = self
            .slots
            .get_mut(&element)
            .expect("a claimed image preload must retain its exact element slot");
        slot.scanned_preload = Some(load.clone());
        Some(load)
    }

    pub(super) fn mark_decode_queued(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        descriptor: ImageResponseDescriptor,
        renderable: bool,
    ) -> Option<Weak<DecodeInbox>> {
        let slot = self.slots.get_mut(&identity.element)?;
        if slot.identity != *identity || !matches!(slot.state, ImageResourceState::Pending) {
            return None;
        }
        slot.scanned_preload = None;
        // A replaced slot drops any outstanding reservation request. The
        // decoder can post a message, but never access a display binding.
        let inbox = Arc::default();
        let sender = Arc::downgrade(&inbox);
        slot.state = ImageResourceState::DecodeQueued {
            descriptor,
            inbox,
            layout_size_ready: false,
            renderable,
        };
        Some(sender)
    }

    pub(super) fn publish_layout_size(
        &mut self,
        element: DomHandle,
        sequence: super::super::ImageLoadEventId,
    ) {
        if let Some(slot) = self.slots.get_mut(&element)
            && slot.identity.sequence == sequence
            && let ImageResourceState::DecodeQueued {
                layout_size_ready, ..
            } = &mut slot.state
        {
            *layout_size_ready = true;
        }
    }

    pub(super) fn cancel_queued_decode(&mut self, element: DomHandle) {
        if let Some(slot) = self.slots.get_mut(&element)
            && matches!(slot.state, ImageResourceState::DecodeQueued { .. })
        {
            // Drop the cancelled response's size and inbox immediately. The
            // displayed image stays current until source selection runs.
            slot.state = ImageResourceState::Pending;
        }
    }

    pub(super) fn decode_inbox(
        &self,
        element: DomHandle,
        sequence: super::super::ImageLoadEventId,
    ) -> Option<&DecodeInbox> {
        let slot = self.slots.get(&element)?;
        match &slot.state {
            ImageResourceState::DecodeQueued { inbox, .. }
                if slot.identity.sequence == sequence =>
            {
                Some(inbox)
            }
            _ => None,
        }
    }

    pub(super) fn service_svg_budget_request(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        discard_paint: impl FnOnce(),
    ) -> bool {
        let Some(inbox) = self.decode_inbox(identity.element, identity.sequence) else {
            return false;
        };
        let Some(DecodeMessage::ReserveSvg(request)) = inbox.lock().take() else {
            return false;
        };
        request.fulfill(self.decode.cache(), || {
            // A raster binding retains recoverable input. Its idle pixels
            // have already been reclaimed by the cache. Only a replaced SVG
            // tree can release more decoded bytes by dropping the binding.
            discard_paint();
            let bindings = self.bindings.get_mut();
            let Some(decoded) = bindings
                .get(&identity.element)
                .and_then(|binding| binding.displayed.as_ref()?.source.as_ref())
            else {
                return;
            };
            if !matches!(decoded.as_ref(), ImageSource::Svg { .. }) {
                return;
            }
            let matching: Vec<_> = bindings
                .iter()
                .filter_map(|(&element, binding)| {
                    Arc::ptr_eq(binding.displayed.as_ref()?.source.as_ref()?, decoded)
                        .then_some(element)
                })
                .collect();
            if matching.len() == Arc::strong_count(decoded) {
                for element in matching {
                    if let Some(image) = bindings
                        .get_mut(&element)
                        .and_then(|binding| binding.displayed.as_mut())
                    {
                        image.source = None;
                    }
                }
                self.visual_generation.bump();
            }
        });
        true
    }

    /// Keep the response available for explicit decode() without enabling
    /// paint. If the resident budget is full, the caller queues the same
    /// input for admission on a worker before publishing a load event.
    pub(super) fn try_complete_metadata(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        descriptor: &ImageResponseDescriptor,
        encoded: &crate::resource::EncodedImage,
    ) -> bool {
        let source = match descriptor.decode_metadata {
            super::ImageDecodeMetadata::Raster(metadata) => {
                let Some(raster) = crate::resource::raster_cache::RasterSource::try_resident(
                    self.decode.cache(),
                    &encoded.payload,
                    metadata,
                ) else {
                    return false;
                };
                ReadySource::decode_only(Arc::new(ImageSource::Raster(raster)))
            }
            super::ImageDecodeMetadata::Svg(_) => ReadySource::DeferredSvg {
                encoded: encoded.payload.clone(),
                source: OnceLock::new(),
                drawable: OnceLock::new(),
            },
        };
        self.complete_ready(
            identity,
            ReadyImageResource {
                descriptor: descriptor.clone(),
                source,
            },
        )
    }

    pub(super) fn complete_decode(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        ready: Arc<ImageSource>,
    ) -> bool {
        let Some(ImageResourceSlot {
            identity: current,
            state:
                ImageResourceState::DecodeQueued {
                    descriptor,
                    renderable,
                    ..
                },
            ..
        }) = self.slots.get(&identity.element)
        else {
            return false;
        };
        if current != identity {
            return false;
        }
        let source = if *renderable {
            ReadySource::Renderable(ready)
        } else {
            ReadySource::decode_only(ready)
        };
        self.complete_ready(
            identity,
            ReadyImageResource {
                descriptor: descriptor.clone(),
                source,
            },
        )
    }

    /// Once Fetch has returned bytes, a URL hit may belong to a different
    /// response. Only the element's own claimed preload can bypass decoding.
    pub(super) fn complete_claimed_preload(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        descriptor: &ImageResponseDescriptor,
        encoded: &crate::resource::EncodedImage,
    ) -> bool {
        let Some(decoded) = self
            .slots
            .get(&identity.element)
            .filter(|slot| slot.identity == *identity)
            .and_then(|slot| slot.scanned_preload.as_ref())
            .and_then(|load| load.try_outcome())
            .and_then(|outcome| outcome.source_for(descriptor, encoded))
        else {
            return false;
        };
        self.complete_ready(
            identity,
            ReadyImageResource::renderable(descriptor.clone(), decoded),
        )
    }

    fn complete_ready(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        resource: ReadyImageResource,
    ) -> bool {
        let Some(slot) = self.slots.get_mut(&identity.element) else {
            return false;
        };
        if slot.identity != *identity {
            return false;
        }
        let resource = Arc::new(resource);
        self.ready_by_request.insert(
            identity.document_handle,
            identity.request_key.clone(),
            &resource,
        );
        slot.state = ImageResourceState::Ready(resource);
        slot.retained_current = None;
        slot.scanned_preload = None;
        self.update_binding(identity.element);
        true
    }

    pub(super) fn fail(&mut self, identity: &ImageResourceRequestIdentity) -> bool {
        let Some(slot) = self.slots.get_mut(&identity.element) else {
            return false;
        };
        if slot.identity != *identity {
            return false;
        }
        slot.state = ImageResourceState::Failed;
        slot.retained_current = None;
        slot.scanned_preload = None;
        self.update_binding(identity.element);
        true
    }

    fn layout_image(&self, element: DomHandle) -> Option<LayoutImage> {
        if let Some(binding) = self.bindings.borrow().get(&element) {
            return binding.displayed.clone();
        }
        // A newly constructed box uses the current request on its first pass.
        self.slots.get(&element)?.layout_image()
    }

    /// SVG caches its own paint, including images from embedded CSS. Only
    /// compare identity here: a strong reference would pin the old decode
    /// across the owner's budget check.
    pub(super) fn svg_paint_source(
        &self,
        element: DomHandle,
        svg_image: bool,
    ) -> Weak<ImageSource> {
        if !svg_image
            && !self
                .bindings
                .borrow()
                .get(&element)
                .is_some_and(|binding| binding.svg_root.is_some())
        {
            return Weak::new();
        }
        self.layout_image(element)
            .and_then(|image| image.source)
            .as_ref()
            .map(Arc::downgrade)
            .unwrap_or_default()
    }

    pub(super) fn ready_for_layout(&self, element: DomHandle) -> Option<LayoutImageResource> {
        let image = self.layout_image(element)?;
        Some(layout_image(image.source.as_deref()?, image.size.concrete))
    }

    pub(super) fn content_for_canvas(
        &self,
        element: DomHandle,
    ) -> Result<Option<(DecodedImageContent, [f64; 2])>, CanvasImageReadError> {
        let Some(slot) = self.slots.get(&element) else {
            return Ok(None);
        };
        if matches!(slot.state, ImageResourceState::Failed) {
            return Err(CanvasImageReadError);
        }
        if let Some(RetainedImageRequest::Decoded {
            image, source_size, ..
        }) = &slot.retained_current
        {
            let Some(image) = image.upgrade() else {
                return Ok(None);
            };
            return canvas_content(&image, *source_size);
        }
        let Some((resource, density)) = slot.current_ready() else {
            return Ok(None);
        };
        // A zero-sized SVG is a loaded image with no drawable content. It must
        // not enter a vector parser that requires a positive viewport.
        if resource.descriptor.width == 0 || resource.descriptor.height == 0 {
            return Ok(None);
        }
        let (width, height) = intrinsic_dimensions_at_density(&resource.descriptor, density);
        let presentation_size = [width, height];
        let Some(image) = resource.pixel_source(&self.decode).map_err(|error| {
            tracing::debug!(%error, "canvas image resource decode failed");
            CanvasImageReadError
        })?
        else {
            return Ok(None);
        };
        let content = canvas_content(image, presentation_size)?;
        if content.is_some()
            && let ReadySource::DeferredSvg { drawable, .. }
            | ReadySource::DecodeOnly { drawable, .. } = &resource.source
            && drawable.set(()).is_ok()
        {
            self.visual_generation.bump();
        }
        Ok(content)
    }

    #[cfg(test)]
    fn raster_for_canvas(
        &self,
        element: DomHandle,
    ) -> Result<Option<crate::resource::RasterImagePixels>, CanvasImageReadError> {
        Ok(self
            .content_for_canvas(element)?
            .and_then(|(content, _)| match content {
                DecodedImageContent::Raster(pixels) => Some(pixels),
                DecodedImageContent::Svg { .. } => None,
            }))
    }

    pub(super) fn ready_request(
        &self,
        element: DomHandle,
    ) -> Option<(
        &ImageResourceRequestIdentity,
        super::super::ImageLoadEventId,
        &ReadyImageResource,
    )> {
        let slot = self.slots.get(&element)?;
        match &slot.state {
            ImageResourceState::Ready(resource) => {
                Some((&slot.identity, slot.request_sequence, resource))
            }
            _ => None,
        }
    }

    pub(super) fn ready(&self, element: DomHandle) -> Option<&ReadyImageResource> {
        self.ready_request(element).map(|(_, _, resource)| resource)
    }

    pub(super) fn is_ready(&self, element: DomHandle) -> bool {
        self.ready(element).is_some()
    }

    pub(super) fn potential_availability(&self, element: DomHandle) -> Option<bool> {
        self.slots
            .get(&element)
            .map(|slot| !matches!(slot.state, ImageResourceState::Failed))
    }

    pub(super) fn has_ready_request(
        &self,
        document: DomHandle,
        request_key: &ImageRequestKey,
    ) -> bool {
        self.ready_by_request.contains_live(document, request_key)
    }

    pub(super) fn layout_size(&self, element: DomHandle) -> Option<LayoutImageSize> {
        // Keep a displayed image's dimensions during reselection. For the
        // first image the response already supplies the intrinsic size, even
        // while decoding still owns the pixels and the load event.
        if let Some(image) = self.layout_image(element) {
            return Some(image.size);
        }
        let slot = self.slots.get(&element)?;
        let ImageResourceState::DecodeQueued {
            descriptor,
            layout_size_ready: true,
            ..
        } = &slot.state
        else {
            return None;
        };
        Some(LayoutImageSize::from_descriptor(descriptor, slot.density))
    }

    pub(super) fn origin_clean(&self, element: DomHandle) -> Option<bool> {
        let slot = self.slots.get(&element)?;
        if let Some(RetainedImageRequest::Decoded { origin_clean, .. }) = &slot.retained_current {
            return Some(*origin_clean);
        }
        let (resource, _) = slot.current_ready()?;
        Some(resource.descriptor.origin_clean)
    }

    pub(super) fn intrinsic_dimensions(&self, element: DomHandle) -> Option<(f32, f32)> {
        Some(self.layout_size(element)?.concrete)
    }

    pub(super) fn natural_dimensions(&self, element: DomHandle) -> Option<(u32, u32)> {
        let slot = self.slots.get(&element)?;
        // A retained display can still paint while a replacement is pending.
        // Its dimensions do not describe the new resource.
        let ImageResourceState::Ready(resource) = &slot.state else {
            return None;
        };
        let density = slot.density;
        let (width, height) = match resource.descriptor.decode_metadata {
            super::ImageDecodeMetadata::Raster(metadata) => {
                raster_intrinsic_dimensions(metadata, density)
            }
            // Keep SVG concrete object size rounding separate from the raster
            // density-corrected integer projection and floating layout size.
            super::ImageDecodeMetadata::Svg(metadata) => {
                let (width, height) = metadata.density_corrected_natural_size(density);
                (f64::from(width.round()), f64::from(height.round()))
            }
        };
        Some((width.max(0.0) as u32, height.max(0.0) as u32))
    }

    pub(super) fn retire_request(&mut self, element: DomHandle) -> bool {
        if self.slots.remove(&element).is_none() {
            return false;
        }
        self.prune_dead_ready_requests();
        self.visual_generation.bump();
        true
    }

    pub(super) fn retire_element(&mut self, element: DomHandle) -> bool {
        if let Some(binding) = self.bindings.get_mut().get_mut(&element)
            && binding.displayed.take().is_some()
        {
            self.visual_generation.bump();
        }
        self.retire_request(element)
    }

    pub(super) fn discard_removed_displays(
        &self,
        dom: &crate::dom::native::DomHost,
        effects: &crate::dom::native::DomMutationEffects,
    ) {
        let mut bindings = self.bindings.borrow_mut();
        if bindings.is_empty() {
            return;
        }
        let before = bindings.len();
        for node in effects
            .style()
            .child_list_mutations()
            .iter()
            .flat_map(|change| change.removed_nodes())
            .flat_map(|&root| dom.shadow_including_subtree(root))
        {
            if let Some(binding) = bindings.remove(&node)
                && binding.svg_root.is_none()
            {
                self.removed_bindings
                    .borrow_mut()
                    .entry(binding.document)
                    .or_default()
                    .push(node);
            }
            if bindings.is_empty() {
                break;
            }
        }
        if bindings.len() != before {
            self.visual_generation.bump();
        }
    }

    fn attach_binding(
        &self,
        bindings: &mut HashMap<DomHandle, ImageLayoutBinding>,
        document: DomHandle,
        element: DomHandle,
        svg_root: Option<DomHandle>,
        seen: bool,
    ) {
        let mut entry = bindings.entry(element);
        if let std::collections::hash_map::Entry::Occupied(existing) = &mut entry
            && existing.get().document == document
        {
            let binding = existing.get_mut();
            binding.svg_root = svg_root;
            binding.seen = seen;
            return;
        }
        let displayed = self
            .slots
            .get(&element)
            .filter(|slot| slot.identity.document_handle == document)
            .and_then(ImageResourceSlot::layout_image);
        entry.insert_entry(ImageLayoutBinding {
            document,
            svg_root,
            seen,
            displayed,
        });
    }

    pub(in crate::native_bridge::context_host) fn accept_numeric_layout(
        &self,
        document: DomHandle,
        measured: &moli_layout::MeasuredLayoutPass<DomHandle>,
    ) {
        let changes = measured.image_box_changes();
        if changes.complete {
            self.accept_layout(
                document,
                changes.attached.iter().map(|&element| (element, None)),
                |root| measured.has_principal_box(root),
            );
            return;
        }

        let mut bindings = self.bindings.borrow_mut();
        let mut removed_display = false;
        for element in &changes.detached {
            if bindings
                .get(element)
                .is_some_and(|binding| binding.document == document)
                && let Some(binding) = bindings.remove(element)
            {
                removed_display |= binding.displayed.is_some();
            }
        }
        let reinserted = self
            .removed_bindings
            .borrow_mut()
            .remove(&document)
            .into_iter()
            .flatten()
            .filter(|&element| measured.has_principal_box(element));
        for element in changes.attached.iter().copied().chain(reinserted) {
            self.attach_binding(&mut bindings, document, element, None, false);
        }
        if changes.removed_svg_viewport {
            bindings.retain(|_, binding| {
                if binding.document == document
                    && binding
                        .svg_root
                        .is_some_and(|root| !measured.has_principal_box(root))
                {
                    removed_display |= binding.displayed.is_some();
                    return false;
                }
                true
            });
        }
        if removed_display {
            self.visual_generation.bump();
        }
    }

    /// Reconcile only the trees covered by this accepted screen pass. A
    /// measured SVG viewport can still be waiting for its embedded CSS solve.
    pub(in crate::native_bridge::context_host) fn accept_layout(
        &self,
        document: DomHandle,
        sources: impl Iterator<Item = (DomHandle, Option<DomHandle>)>,
        deferred_svg: impl Fn(DomHandle) -> bool,
    ) {
        self.removed_bindings.borrow_mut().remove(&document);
        let mut bindings = self.bindings.borrow_mut();
        for (element, svg_root) in sources {
            self.attach_binding(&mut bindings, document, element, svg_root, true);
        }
        let mut removed_display = false;
        bindings.retain(|_, binding| {
            if binding.document != document
                || std::mem::take(&mut binding.seen)
                || binding.svg_root.is_some_and(&deferred_svg)
            {
                return true;
            }
            removed_display |= binding.displayed.is_some();
            false
        });
        if removed_display {
            self.visual_generation.bump();
        }
    }

    pub(super) fn retire_document(&mut self, document: DomHandle) -> usize {
        self.removed_bindings.get_mut().remove(&document);
        let before = self.slots.len();
        self.slots
            .retain(|_, slot| slot.identity.document_handle != document);
        self.prune_dead_ready_requests();
        self.bindings
            .get_mut()
            .retain(|_, binding| binding.document != document);
        let removed = before - self.slots.len();
        if removed != 0 {
            self.visual_generation.bump();
        }
        removed
    }

    fn prune_dead_ready_requests(&mut self) {
        self.ready_by_request.prune_dead();
    }

    pub(super) fn visual_generation(&self) -> u64 {
        self.visual_generation.current()
    }

    pub(in crate::native_bridge::context_host) fn bump_visual_generation(&self) {
        self.visual_generation.bump();
    }

    #[cfg(feature = "molio")]
    pub(super) fn set_viewport_resource_wake(&self, wake: &std::sync::Arc<tokio::sync::Notify>) {
        self.visual_generation.set_viewport_wake(wake);
    }

    #[cfg(all(test, feature = "devtools"))]
    pub(super) fn visual_generation_handle_for_test(&self) -> VisualResourceGeneration {
        self.visual_generation.clone()
    }
}

fn intrinsic_dimensions(descriptor: &ImageResponseDescriptor, density: f64) -> (f32, f32) {
    let (width, height) = intrinsic_dimensions_at_density(descriptor, density);
    (width as f32, height as f32)
}

fn intrinsic_dimensions_at_density(
    descriptor: &ImageResponseDescriptor,
    density: f64,
) -> (f64, f64) {
    match descriptor.decode_metadata {
        super::ImageDecodeMetadata::Raster(metadata) => {
            raster_intrinsic_dimensions(metadata, density)
        }
        super::ImageDecodeMetadata::Svg(metadata) => {
            let density = if density > 0.0 { density as f32 } else { 1.0 };
            // SVG keeps its fractional concrete size until the DOM getter.
            (
                f64::from(metadata.concrete_width / density),
                f64::from(metadata.concrete_height / density),
            )
        }
    }
}

fn raster_intrinsic_dimensions(
    metadata: moli_image::RasterImageMetadata,
    density: f64,
) -> (f64, f64) {
    let (width, height) = metadata.presentation_dimensions();
    let density = if density > 0.0 { density } else { 1.0 };
    (f64::from(width) / density, f64::from(height) / density)
}

#[derive(Debug)]
pub(crate) struct CanvasImageReadError;

fn canvas_content(
    source: &ImageSource,
    size: [f64; 2],
) -> Result<Option<(DecodedImageContent, [f64; 2])>, CanvasImageReadError> {
    let content = match source {
        ImageSource::Raster(source) => {
            let Some(pixels) = source.canvas_pixels().map_err(|_| CanvasImageReadError)? else {
                return Err(CanvasImageReadError);
            };
            DecodedImageContent::Raster(pixels)
        }
        ImageSource::Svg { document, .. } => DecodedImageContent::Svg {
            document: document.clone(),
        },
    };
    Ok(Some((content, size)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        frame_owner_model::{
            DocumentId, FrameDocumentTaskOwner, FrameSchedulerLaneId, LocalWindowId,
        },
        native_bridge::ImageLoadEventId,
        types::ImageRequestCorsMode,
    };

    #[test]
    fn svg_canvas_demand_decodes_once_and_releases_the_owner_budget_on_retirement() {
        let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2"><rect width="4" height="2" fill="lime"/></svg>"#;
        let metadata = moli_image::probe_svg_image(bytes).unwrap();
        let descriptor = ImageResponseDescriptor::svg(metadata)
            .unwrap()
            .with_origin_clean(false);
        let estimate =
            moli_svg_dom::SvgImageDocument::parse(bytes, url::Url::parse("about:blank").unwrap())
                .unwrap()
                .retained_byte_estimate(bytes.len());
        let mut store = ImageResourceStore::default();
        let budget = store.decode.budget().clone();
        let identity = image_identity(90, 1, "https://images.test/vector.svg");
        let manager = moli_parkable_image::ParkableImageManager::new(
            None,
            moli_parkable_image::ParkableImagePolicy::default(),
        );
        store.begin(identity.clone(), false);
        assert!(store.try_complete_metadata(
            &identity,
            &descriptor,
            &crate::resource::EncodedImage::uncached(manager.from_frozen_bytes(bytes.to_vec()))
        ));
        let blocked = budget
            .reserve_decoded(
                crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES - estimate + 1,
            )
            .unwrap();
        assert!(store.content_for_canvas(identity.element).is_err());
        drop(blocked);
        let Some((
            DecodedImageContent::Svg {
                document: first, ..
            },
            _,
        )) = store.content_for_canvas(identity.element).unwrap()
        else {
            panic!("expected SVG content");
        };
        let Some((
            DecodedImageContent::Svg {
                document: again, ..
            },
            _,
        )) = store.content_for_canvas(identity.element).unwrap()
        else {
            panic!("expected cached SVG content");
        };
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(store.origin_clean(identity.element), Some(false));
        let retained = first.data.retained_byte_estimate(bytes.len());
        assert_eq!(budget.counters(), (0, 0, retained));
        assert!(store.retire_element(identity.element));
        assert_eq!(budget.counters(), (0, 0, retained));
        drop((first, again));
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    /// `owner` numbers the Document's frame lane, window and Document ids.
    fn identity(
        element: usize,
        sequence: u64,
        document: usize,
        owner: u64,
        url: &str,
    ) -> ImageResourceRequestIdentity {
        ImageResourceRequestIdentity {
            element: DomHandle::new(element),
            sequence: ImageLoadEventId::new(sequence),
            document_handle: DomHandle::new(document),
            document_owner: FrameDocumentTaskOwner::new(
                FrameSchedulerLaneId(owner),
                LocalWindowId(owner),
                DocumentId(owner),
            ),
            request_key: ImageRequestKey::with_density(
                url.to_owned(),
                ImageRequestCorsMode::NoCors,
                1.0,
            ),
        }
    }

    fn image_identity(element: usize, sequence: u64, url: &str) -> ImageResourceRequestIdentity {
        identity(element, sequence, 1, 1, url)
    }

    fn png(color: Vec<u8>) -> (ImageResponseDescriptor, crate::resource::EncodedImage) {
        let pixels = moli_image::RgbaImage::try_new(1, 1, color).unwrap();
        let encoded = moli_image::encode_png(&pixels).unwrap().bytes;
        let descriptor =
            ImageResponseDescriptor::raster(moli_image::probe_raster_image(&encoded).unwrap());
        let manager = moli_parkable_image::ParkableImageManager::new(None, Default::default());
        (
            descriptor,
            crate::resource::EncodedImage::uncached(manager.from_frozen_bytes(encoded)),
        )
    }

    #[test]
    fn image_resource_acceptance_and_taint_do_not_cross_document_boundaries() {
        let mut store = ImageResourceStore::default();
        let first = image_identity(10, 1, "https://images.test/image.png");
        let (descriptor, bytes) = png(vec![255, 0, 0, 255]);
        store.begin(first.clone(), false);
        assert!(store.try_complete_metadata(&first, &descriptor.with_origin_clean(false), &bytes));
        let mut same_document = image_identity(11, 2, first.request_key.url());
        same_document.request_key = ImageRequestKey::with_density(
            first.request_key.url().to_owned(),
            ImageRequestCorsMode::NoCors,
            2.0,
        );
        store.begin(same_document.clone(), false);
        assert_eq!(store.origin_clean(same_document.element), Some(false));
        assert_eq!(store.intrinsic_dimensions(first.element), Some((1.0, 1.0)));
        assert_eq!(
            store.intrinsic_dimensions(same_document.element),
            Some((0.5, 0.5))
        );
        assert_eq!(
            store
                .content_for_canvas(same_document.element)
                .unwrap()
                .unwrap()
                .1,
            [0.5, 0.5]
        );
        assert_eq!(
            store
                .raster_for_canvas(same_document.element)
                .unwrap()
                .unwrap()
                .srgb
                .rgba,
            [255, 0, 0, 255]
        );

        let mut other_document = image_identity(12, 3, first.request_key.url());
        other_document.request_key = same_document.request_key.clone();
        other_document.document_handle = DomHandle::new(2);
        other_document.document_owner =
            FrameDocumentTaskOwner::new(FrameSchedulerLaneId(4), LocalWindowId(5), DocumentId(6));
        store.begin(other_document.clone(), false);
        assert!(!store.is_ready(other_document.element));
        assert!(
            store
                .raster_for_canvas(other_document.element)
                .unwrap()
                .is_none()
        );
        let (descriptor, bytes) = png(vec![0, 255, 0, 255]);
        assert!(store.try_complete_metadata(&other_document, &descriptor, &bytes));
        assert_eq!(store.origin_clean(other_document.element), Some(true));
        assert_eq!(
            store
                .raster_for_canvas(other_document.element)
                .unwrap()
                .unwrap()
                .srgb
                .rgba,
            [0, 255, 0, 255]
        );
        assert_eq!(store.origin_clean(first.element), Some(false));
        assert_eq!(
            store
                .raster_for_canvas(first.element)
                .unwrap()
                .unwrap()
                .srgb
                .rgba,
            [255, 0, 0, 255]
        );
    }

    #[test]
    fn profiled_image_budget_admission_cache_and_retirement_cover_all_color_planes() {
        let bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../multi-media/moli-image/tests/data/color_profiles/Display-P3-FF0000FF.png"
        ));
        let metadata = moli_image::probe_raster_image(bytes).unwrap();
        let retained = metadata.decoded_byte_len();
        let mut store = ImageResourceStore::default();
        let budget = store.decode.budget().clone();
        let identity = image_identity(20, 1, "https://images.test/profile.png");
        let manager = moli_parkable_image::ParkableImageManager::new(
            None,
            moli_parkable_image::ParkableImagePolicy::default(),
        );
        store.begin(identity.clone(), false);
        assert!(store.try_complete_metadata(
            &identity,
            &ImageResponseDescriptor::raster(metadata),
            &crate::resource::EncodedImage::uncached(manager.from_frozen_bytes(bytes.to_vec()))
        ));
        let blocked = budget
            .reserve_decoded(
                crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES - retained + 1,
            )
            .unwrap();
        assert!(store.raster_for_canvas(identity.element).is_err());
        drop(blocked);
        assert_eq!(budget.counters(), (0, 0, 0));

        let first = store.raster_for_canvas(identity.element).unwrap().unwrap();
        let again = store.raster_for_canvas(identity.element).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first.srgb, &again.srgb));
        assert!(Arc::ptr_eq(
            first.color_managed.as_ref().unwrap(),
            again.color_managed.as_ref().unwrap()
        ));
        assert_eq!(budget.counters(), (0, 0, retained));
        let same_document = image_identity(21, 2, identity.request_key.url());
        store.begin(same_document.clone(), false);
        let shared = store
            .raster_for_canvas(same_document.element)
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(
            first.color_managed.as_ref().unwrap(),
            shared.color_managed.as_ref().unwrap()
        ));
        assert_eq!(budget.counters(), (0, 0, retained));
        let colors = first.color_managed.clone().unwrap();
        let srgb = first.srgb.clone();
        drop((first, again, shared));
        assert_eq!(store.retire_document(identity.document_handle), 2);
        assert_eq!(budget.counters(), (0, 0, retained));
        drop(colors);
        assert_eq!(budget.counters(), (0, 0, srgb.rgba.len()));
        drop(srgb);
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    #[test]
    fn canvas_demand_shares_one_decode_and_releases_its_owner_budget() {
        let mut store = ImageResourceStore::default();
        let identity = image_identity(10, 1, "blob:https://example.test/accepted");
        let (descriptor, encoded) = png(vec![0, 255, 0, 255]);
        store.begin(identity.clone(), false);
        assert!(store.try_complete_metadata(&identity, &descriptor, &encoded));
        assert!(store.ready_for_layout(identity.element).is_none());
        let budget = store.decode.budget().clone();
        assert_eq!(budget.counters(), (0, 0, 0));
        let before = store.visual_generation();
        let resource = store.ready(identity.element).unwrap();
        let source = Arc::downgrade(resource.pixel_source(&store.decode).unwrap().unwrap());
        assert!(resource.render_source().is_none());
        assert_eq!(store.visual_generation(), before);
        let first = store.raster_for_canvas(identity.element).unwrap().unwrap();
        assert!(Arc::ptr_eq(
            &source.upgrade().unwrap(),
            resource.render_source().unwrap()
        ));
        assert_eq!(first.srgb.rgba, [0, 255, 0, 255]);
        assert_eq!(budget.counters(), (0, 0, 4));
        assert_eq!(store.visual_generation(), before + 1);
        let again = store.raster_for_canvas(identity.element).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first.srgb, &again.srgb));
        assert_eq!(store.visual_generation(), before + 1);
        assert!(
            store
                .ready_by_request
                .get_drawable(identity.document_handle, &identity.request_key)
                .is_some()
        );

        let other = image_identity(11, 2, identity.request_key.url());
        store.begin(other.clone(), false);
        let shared = store.raster_for_canvas(other.element).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first.srgb, &shared.srgb));
        assert_eq!(budget.counters(), (0, 0, 4));
        drop((first, again, shared));
        assert!(store.retire_element(identity.element));
        assert_eq!(budget.counters(), (0, 0, 4));
        assert_eq!(store.retire_document(identity.document_handle), 1);
        assert_eq!(budget.counters(), (0, 0, 0));
        assert!(!store.has_ready_request(identity.document_handle, &identity.request_key));
    }

    #[test]
    fn canvas_demand_retries_budget_failure_and_rejects_stale_replacements() {
        let mut store = ImageResourceStore::default();
        let first = image_identity(10, 1, "https://example.test/green.png");
        let (descriptor, encoded) = png(vec![0, 255, 0, 255]);
        store.begin(first.clone(), false);
        assert!(store.try_complete_metadata(
            &first,
            &descriptor.clone().with_origin_clean(false),
            &encoded
        ));
        let budget = store.decode.budget().clone();
        let held = budget
            .reserve_decoded(crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES)
            .unwrap();
        assert!(store.raster_for_canvas(first.element).is_err());
        drop(held);
        assert_eq!(
            store
                .raster_for_canvas(first.element)
                .unwrap()
                .unwrap()
                .srgb
                .rgba,
            [0, 255, 0, 255]
        );

        let replacement = image_identity(10, 2, "https://example.test/blue.png");
        assert!(store.begin(replacement.clone(), true));
        assert!(!store.is_ready(first.element));
        assert_eq!(store.origin_clean(first.element), Some(false));
        assert_eq!(
            store
                .raster_for_canvas(first.element)
                .unwrap()
                .unwrap()
                .srgb
                .rgba,
            [0, 255, 0, 255]
        );
        assert!(!store.try_complete_metadata(&first, &descriptor, &encoded));
        let (blue, encoded) = png(vec![0, 0, 255, 255]);
        assert!(store.try_complete_metadata(&replacement, &blue, &encoded));
        assert_eq!(store.origin_clean(first.element), Some(true));
        assert_eq!(
            store
                .raster_for_canvas(first.element)
                .unwrap()
                .unwrap()
                .srgb
                .rgba,
            [0, 0, 255, 255]
        );
        assert!(store.fail(&replacement));
        assert!(store.raster_for_canvas(first.element).is_err());
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    #[test]
    fn reselecting_a_ready_image_keeps_only_an_uninterrupted_decode_request() {
        let mut store = ImageResourceStore::default();
        let url = "https://example.test/a.png";
        let first = identity(11, 1, 10, 0, url);
        store.begin(first.clone(), true);
        assert!(store.complete_ready(
            &first,
            ReadyImageResource::metadata_only(one_pixel_descriptor())
        ));

        let reselected = identity(11, 2, 10, 0, url);
        store.begin(reselected.clone(), true);
        assert_eq!(store.identity(first.element), Some(&reselected));
        assert_eq!(
            store.ready_request(first.element).unwrap().1,
            first.sequence
        );

        // A second element keeps the first response available across A -> B -> A.
        store.begin(identity(12, 3, 10, 0, url), true);
        store.begin(identity(11, 4, 10, 0, "https://example.test/b.png"), true);
        let restored = identity(11, 5, 10, 0, url);
        store.begin(restored.clone(), true);
        assert_eq!(
            store.ready_request(first.element).unwrap().1,
            restored.sequence
        );
    }

    fn one_pixel_descriptor() -> ImageResponseDescriptor {
        ImageResponseDescriptor::raster(moli_image::RasterImageMetadata {
            format: moli_image::RasterImageFormat::Png,
            width: 1,
            height: 1,
            color_precision: moli_image::RasterColorPrecision::Unorm8,
            preferred_density_corrected_dimensions: None,
        })
    }

    #[test]
    fn metadata_completion_allows_immediate_parking_without_reading_pixels() {
        use moli_parkable_image::{ParkableImageManager, ParkableImagePolicy};
        let manager = ParkableImageManager::new(
            Some(moli_disk_pool::DiskPool::new(None).unwrap()),
            ParkableImagePolicy {
                min_size_to_park: 1,
                ..Default::default()
            },
        );
        let image = moli_image::RgbaImage::try_new(1, 1, vec![255; 4]).unwrap();
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let encoded =
            crate::resource::EncodedImage::uncached(manager.from_frozen_bytes(bytes.clone()));
        let request = identity(11, 1, 10, 0, "https://example.test/first.png");
        let mut store = ImageResourceStore::default();
        store.begin(request.clone(), false);
        assert!(store.try_complete_metadata(&request, &one_pixel_descriptor(), &encoded));
        // The page thread only schedules the write.
        assert_eq!(manager.diagnostics().parked_count, 0);
        manager.park_images();
        assert_eq!(manager.diagnostics().parked_count, 1);
        let resource = store.ready(request.element).unwrap();
        assert!(resource.render_source().is_none());
        let ImageSource::Raster(source) = resource
            .pixel_source(&store.decode)
            .unwrap()
            .unwrap()
            .as_ref()
        else {
            panic!("expected raster input");
        };
        assert_eq!(&*source.encoded.decode_snapshot().unwrap(), &bytes[..]);
        assert_eq!(manager.diagnostics().retained_memory_bytes, 0);
    }

    #[test]
    fn first_decode_exposes_layout_metrics_without_publishing_pixels() {
        let mut store = ImageResourceStore::default();
        let request = identity(11, 1, 10, 0, "https://example.test/first.png");
        let element = request.element;
        store.begin(request.clone(), false);
        store.accept_layout(
            request.document_handle,
            std::iter::once((element, None)),
            |_| false,
        );
        assert!(store.layout_size(element).is_none());
        store
            .mark_decode_queued(&request, one_pixel_descriptor(), true)
            .unwrap();

        let stale = identity(11, 2, 10, 0, "https://example.test/other.png");
        store.publish_layout_size(element, stale.sequence);
        assert!(store.layout_size(element).is_none());
        store.publish_layout_size(element, request.sequence);
        let metrics = store.layout_size(element).unwrap().replaced_metrics();
        assert_eq!(metrics.intrinsic_width, Some(1.0));
        assert_eq!(metrics.intrinsic_height, Some(1.0));
        assert!(store.ready_for_layout(element).is_none());
        assert!(!store.is_ready(element));
        assert!(store.fail(&request));
        assert!(store.layout_size(element).is_none());
    }

    #[test]
    fn cancelling_a_queued_decode_retires_its_size_and_inbox() {
        let mut store = ImageResourceStore::default();
        let request = identity(11, 1, 10, 0, "https://example.test/first.png");
        let element = request.element;
        store.begin(request.clone(), false);
        let inbox = store
            .mark_decode_queued(&request, one_pixel_descriptor(), true)
            .unwrap();
        store.publish_layout_size(element, request.sequence);
        assert!(store.layout_size(element).is_some());

        store.cancel_queued_decode(element);
        assert!(inbox.upgrade().is_none());
        assert!(store.layout_size(element).is_none());
    }

    #[test]
    fn replacement_keeps_the_displayed_decode_charged_until_it_is_discarded() {
        use super::super::decode::SvgDecodeBudgetRequest;
        use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;

        let mut store = ImageResourceStore::default();
        let budget = store.decode.budget().clone();
        let occupied = budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 4)
            .unwrap();
        let mut first = identity(11, 1, 10, 0, "https://example.test/first.png");
        first.request_key = ImageRequestKey::with_density(
            first.request_key.url().to_owned(),
            ImageRequestCorsMode::NoCors,
            2.0,
        );
        let next = identity(11, 2, 10, 0, "https://example.test/next.png");
        let pixels = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
        let (descriptor, _) = png(vec![255, 0, 0, 255]);
        store.begin(first.clone(), false);
        store
            .mark_decode_queued(&first, descriptor.clone(), true)
            .unwrap();
        assert!(store.complete_decode(
            &first,
            Arc::new(ImageSource::for_test(
                pixels,
                budget.reserve_decoded(4).unwrap(),
            ))
        ));
        let weak = {
            let ImageSource::Raster(source) = store
                .ready(first.element)
                .unwrap()
                .render_source()
                .unwrap()
                .as_ref()
            else {
                unreachable!()
            };
            Arc::downgrade(
                &moli_layout::PaintImageSource::pixels(source.as_ref())
                    .unwrap()
                    .unwrap(),
            )
        };
        let check_display = |store: &ImageResourceStore| {
            assert!(weak.upgrade().is_some());
            assert_eq!(store.intrinsic_dimensions(first.element), Some((0.5, 0.5)));
            assert_eq!(budget.counters().2, MAX_RETAINED_IMAGE_DECODED_BYTES);
        };
        store.accept_layout(
            first.document_handle,
            std::iter::once((first.element, None)),
            |_| false,
        );
        check_display(&store);
        let shared = store
            .ready_by_request
            .get(first.document_handle, &first.request_key)
            .unwrap()
            .render_source()
            .cloned()
            .unwrap();
        store.retire_request(first.element);
        assert!(!store.has_ready_request(first.document_handle, &first.request_key));
        check_display(&store);
        store.begin(next.clone(), false);
        check_display(&store);
        let route = store.mark_decode_queued(&next, descriptor, true).unwrap();
        store.publish_layout_size(next.element, next.sequence);
        check_display(&store);
        let post = || {
            let (reply, result) = tokio::sync::oneshot::channel();
            *route.upgrade().unwrap().lock() =
                Some(DecodeMessage::ReserveSvg(SvgDecodeBudgetRequest {
                    bytes: 4,
                    reply,
                }));
            result
        };
        let mut active = post();
        assert!(store.service_svg_budget_request(&next, || {}));
        assert!(
            active.try_recv().unwrap().is_err(),
            "a live consumer protects the decode"
        );
        assert!(store.ready_for_layout(next.element).is_some());
        drop(shared);
        check_display(&store);
        let mut raster = post();
        assert!(store.service_svg_budget_request(&next, || {}));
        assert!(raster.try_recv().unwrap().is_err());
        assert!(store.ready_for_layout(next.element).is_some());
        check_display(&store);
        let mut stale = post();
        store.retire_request(next.element);
        check_display(&store);
        let last = identity(11, 3, 10, 0, "https://example.test/last.png");
        store.begin(last.clone(), false);
        let generation = store.visual_generation();
        assert!(!store.service_svg_budget_request(&next, || {}));
        assert!(matches!(
            stale.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ));
        assert!(store.ready_for_layout(last.element).is_some());
        assert_eq!(store.visual_generation(), generation);
        check_display(&store);
        assert!(store.fail(&last));
        assert!(weak.upgrade().is_none());
        drop(occupied);
        assert_eq!(budget.counters().2, 0);
    }

    #[test]
    fn ready_resource_and_identity_follow_the_same_slot() {
        let mut store = ImageResourceStore::default();
        let first = identity(11, 1, 10, 0, "https://image.test/first.png");
        let next = identity(11, 2, 10, 0, "https://image.test/second.png");
        store.begin(first.clone(), false);
        assert!(store.ready_request(first.element).is_none());
        assert!(store.complete_ready(
            &first,
            ReadyImageResource::metadata_only(one_pixel_descriptor())
        ));
        assert_eq!(
            store.ready_request(first.element).unwrap().0.sequence,
            first.sequence
        );
        store.begin(next.clone(), false);
        assert!(store.ready_request(next.element).is_none());
        assert!(store.complete_ready(
            &next,
            ReadyImageResource::metadata_only(one_pixel_descriptor())
        ));
        let shared = identity(12, 3, 10, 0, "https://image.test/second.png");
        store.begin(shared.clone(), false);
        let (current_id, _, current) = store.ready_request(next.element).unwrap();
        let (shared_id, _, reused) = store.ready_request(shared.element).unwrap();
        assert_eq!(current_id.sequence, next.sequence);
        assert_eq!(shared_id.sequence, shared.sequence);
        assert!(std::ptr::eq(current, reused));
        assert!(store.retire_request(next.element));
        assert!(store.ready_request(next.element).is_none());
        assert!(store.ready_request(shared.element).is_some());
    }

    /// Regression: a frame asking for the URL its parent had already loaded
    /// got the parent's decoded image with no request at all
    /// (`Cache-Control: no-store` included). Each Document has its own list
    /// of available images.
    #[test]
    fn ready_image_is_reused_within_its_document_but_not_by_another_document() {
        let url = "http://localhost:8000/pixel?from=shared";
        let mut store = ImageResourceStore::default();
        let parent_image = identity(11, 1, 10, 0, url);
        store.begin(parent_image.clone(), false);
        assert!(!store.is_ready(parent_image.element));
        assert!(store.complete_ready(
            &parent_image,
            ReadyImageResource::metadata_only(one_pixel_descriptor())
        ));
        assert!(store.is_ready(parent_image.element));

        let frame_image = identity(21, 2, 20, 1, url);
        store.begin(frame_image.clone(), false);
        assert!(
            !store.is_ready(frame_image.element),
            "another Document must fetch the URL itself"
        );
        assert!(!store.has_ready_request(frame_image.document_handle, &frame_image.request_key));
        assert!(
            store.claim_scanned_preload(frame_image.element).is_none(),
            "a scanned-preload hand-off cannot bind another Document's resource"
        );

        let second_parent_image = identity(12, 3, 10, 0, url);
        store.begin(second_parent_image.clone(), false);
        assert!(
            store.is_ready(second_parent_image.element),
            "the same Document reuses its list of available images"
        );
        assert!(store.has_ready_request(parent_image.document_handle, &parent_image.request_key));

        assert!(store.complete_ready(
            &frame_image,
            ReadyImageResource::metadata_only(one_pixel_descriptor())
        ));
        assert!(store.is_ready(frame_image.element));
        assert_eq!(store.retire_document(parent_image.document_handle), 2);
        assert!(!store.has_ready_request(parent_image.document_handle, &parent_image.request_key));
        assert!(store.has_ready_request(frame_image.document_handle, &frame_image.request_key));
    }

    #[test]
    fn svg_layout_dimensions_preserve_fractional_concrete_size() {
        let metadata =
            moli_image::svg_image_metadata_from_root_attributes(None, None, Some("0 0 96 12"));
        let descriptor = ImageResponseDescriptor::svg(metadata).expect("valid SVG descriptor");
        assert_eq!((descriptor.width, descriptor.height), (300, 38));

        assert_eq!(intrinsic_dimensions(&descriptor, 1.0), (300.0, 37.5));
        assert_eq!(intrinsic_dimensions(&descriptor, 2.0), (150.0, 18.75));
        assert_eq!(intrinsic_dimensions(&descriptor, f64::INFINITY), (0.0, 0.0));
    }
}
