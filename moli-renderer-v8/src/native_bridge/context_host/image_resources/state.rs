use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

use moli_layout::{LayoutImageContent, LayoutImageResource};
use parking_lot::Mutex;

use super::{
    ImageResourceRequestIdentity, ImageResponseDescriptor,
    css::CssImageResourceStore,
    decode::ImageDecodeCoordinator,
    preload::{ScannedImagePreloadStore, SharedScannedImagePreloadLoad},
};
use crate::native_bridge::context_host::visual_resource_generation::VisualResourceGeneration;
use crate::types::ImageRequestKey;
use crate::{
    document_runtime::DomHandle,
    resource::{DecodedImage, DecodedImageContent, PreviousImagePixels},
};

pub(in crate::native_bridge::context_host) struct ImageResourceStore {
    slots: HashMap<DomHandle, ImageResourceSlot>,
    // Layout can discard a transition without cancelling the new request.
    previous: RefCell<HashMap<DomHandle, PreviousImage>>,
    ready_by_request: ReadyImageResourceIndex,
    pub(super) css: CssImageResourceStore,
    pub(super) scanned: ScannedImagePreloadStore,
    pub(super) decode: ImageDecodeCoordinator,
    visual_generation: VisualResourceGeneration,
}

struct ImageResourceSlot {
    identity: ImageResourceRequestIdentity,
    state: ImageResourceState,
    scanned_preload: Option<SharedScannedImagePreloadLoad>,
}

enum ImageResourceState {
    AwaitingReplacement,
    Pending,
    DecodeQueued(ImageResponseDescriptor),
    Ready(Arc<ReadyImageResource>),
    Failed,
}

// Keep the decode and its byte permit together while the old image is painted.
// Retaining ReadyImageResource would also keep the old request reusable.
struct PreviousImage {
    decoded: Arc<PreviousImagePixels>,
    intrinsic_size: (f32, f32),
    release: Option<Arc<PreviousImageRelease>>,
}

impl PreviousImage {
    fn revoke_release(&mut self) {
        if let Some(release) = self.release.take() {
            *release.decoded.lock() = Weak::new();
        }
    }
}

impl Drop for PreviousImage {
    fn drop(&mut self) {
        self.revoke_release();
    }
}

/// A queued decoder may reclaim pixels only while it owns the replacement.
/// Serialize revocation with reclamation even if the worker has already
/// upgraded its weak handle. Never hold this lock while decoding.
pub(super) struct PreviousImageRelease {
    decoded: Mutex<Weak<PreviousImagePixels>>,
    visual_generation: VisualResourceGeneration,
}

impl PreviousImageRelease {
    pub(super) fn shared_replacement(&self) -> Option<Arc<crate::resource::SharedReplacement>> {
        self.decoded.lock().upgrade()?.replacement.get().cloned()
    }

    pub(super) fn release_if_unused(&self) {
        let current = self.decoded.lock();
        if let Some(decoded) = current.upgrade()
            && decoded.release_if_unused()
        {
            self.visual_generation.bump();
        }
    }
}

pub(super) struct ReadyImageResource {
    pub(super) descriptor: ImageResponseDescriptor,
    pub(super) decoded: Option<Arc<DecodedImage>>,
}

impl ReadyImageResource {
    pub(super) fn for_layout(&self, density: f64) -> Option<LayoutImageResource> {
        Some(layout_image(
            self.decoded.as_deref()?,
            intrinsic_dimensions(self, density),
        ))
    }
}

fn layout_image(
    decoded: &DecodedImage,
    (intrinsic_width, intrinsic_height): (f32, f32),
) -> LayoutImageResource {
    let content = match &decoded.content {
        DecodedImageContent::Raster(pixels) => LayoutImageContent::Raster(pixels.clone()),
        DecodedImageContent::Svg { document, .. } => {
            LayoutImageContent::SvgSource(document.clone())
        }
    };
    LayoutImageResource {
        intrinsic_width,
        intrinsic_height,
        content,
    }
}

/// Weak per-Document exact-request index shared by HTML image slots and CSS
/// image slots: each Document's HTML "list of available images".
///
/// The index owns no decoded resource. It only lets independent consumers of
/// the same URL/CORS/density tuple in one Document reuse an immutable resource
/// while at least one slot of that Document still retains it.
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
    HashMap<DomHandle, HashMap<ImageRequestKey, Weak<ReadyImageResource>>>;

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
            .and_then(|requests| requests.get(request))
            .and_then(Weak::upgrade)
    }

    /// CSS paint may only reuse content that has actually been decoded.
    /// An HTML image slot can be metadata-ready under `Mock` layout; treating
    /// that entry as paint-ready would suppress the CSS consumer's fetch while
    /// providing neither pixels nor a vector tree.
    pub(super) fn get_decoded(
        &self,
        document: DomHandle,
        request: &ImageRequestKey,
    ) -> Option<Arc<ReadyImageResource>> {
        self.get(document, request)
            .filter(|resource| resource.decoded.is_some())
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

    pub(super) fn get_decoded(
        &self,
        document: DomHandle,
        request: &ImageRequestKey,
    ) -> Option<Arc<ReadyImageResource>> {
        self.inner.lock().get_decoded(document, request)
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
            .insert(request, Arc::downgrade(resource));
    }

    pub(super) fn contains_live(&self, document: DomHandle, request: &ImageRequestKey) -> bool {
        self.inner
            .lock()
            .0
            .get(&document)
            .and_then(|requests| requests.get(request))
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

impl ImageResourceStore {
    pub(in crate::native_bridge::context_host) fn new(
        visual_generation: VisualResourceGeneration,
    ) -> Self {
        let ready_by_request = ReadyImageResourceIndex::default();
        let decode = ImageDecodeCoordinator::default();
        Self {
            slots: HashMap::new(),
            previous: RefCell::default(),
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

    pub(super) fn begin(&mut self, identity: ImageResourceRequestIdentity) {
        let state = self
            .ready_by_request
            .get(identity.document_handle, &identity.request_key)
            .map(ImageResourceState::Ready)
            .unwrap_or(ImageResourceState::Pending);
        if matches!(state, ImageResourceState::Ready(_))
            || self
                .slots
                .get(&identity.element)
                .is_some_and(|slot| slot.identity.document_handle != identity.document_handle)
        {
            self.previous.get_mut().remove(&identity.element);
        } else if let Some(previous) = self.previous.get_mut().get_mut(&identity.element) {
            previous.revoke_release();
        }
        self.slots.insert(
            identity.element,
            ImageResourceSlot {
                identity,
                state,
                scanned_preload: None,
            },
        );
        self.visual_generation.bump();
    }

    pub(super) fn identity(&self, element: DomHandle) -> Option<&ImageResourceRequestIdentity> {
        let slot = self.slots.get(&element)?;
        (!matches!(slot.state, ImageResourceState::AwaitingReplacement)).then_some(&slot.identity)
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
    ) -> Option<Weak<PreviousImageRelease>> {
        let slot = self.slots.get_mut(&identity.element)?;
        if slot.identity != *identity || !matches!(slot.state, ImageResourceState::Pending) {
            return None;
        }
        slot.scanned_preload = None;
        slot.state = ImageResourceState::DecodeQueued(descriptor);
        let release = self
            .previous
            .get_mut()
            .get_mut(&identity.element)
            .map(|previous| {
                let release = Arc::new(PreviousImageRelease {
                    decoded: Mutex::new(Arc::downgrade(&previous.decoded)),
                    visual_generation: self.visual_generation.clone(),
                });
                let handle = Arc::downgrade(&release);
                previous.release = Some(release);
                handle
            })
            .unwrap_or_default();
        Some(release)
    }

    pub(super) fn complete_metadata(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        descriptor: ImageResponseDescriptor,
    ) -> bool {
        self.complete_ready(identity, descriptor, None)
    }

    pub(super) fn complete_decode(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        ready: Arc<DecodedImage>,
    ) -> bool {
        let descriptor = match self.slots.get(&identity.element) {
            Some(ImageResourceSlot {
                identity: current,
                state: ImageResourceState::DecodeQueued(descriptor),
                ..
            }) if current == identity => descriptor.clone(),
            _ => return false,
        };
        self.complete_ready(identity, descriptor, Some(ready))
    }

    pub(super) fn complete_shared_ready(
        &mut self,
        identity: &ImageResourceRequestIdentity,
    ) -> bool {
        let Some(resource) = self
            .ready_by_request
            .get(identity.document_handle, &identity.request_key)
        else {
            return false;
        };
        let Some(slot) = self.slots.get_mut(&identity.element) else {
            return false;
        };
        if slot.identity != *identity {
            return false;
        }
        match slot.state {
            ImageResourceState::Ready(_) => {
                slot.scanned_preload = None;
                true
            }
            ImageResourceState::Pending => {
                self.previous.get_mut().remove(&identity.element);
                slot.state = ImageResourceState::Ready(resource);
                slot.scanned_preload = None;
                self.visual_generation.bump();
                true
            }
            ImageResourceState::AwaitingReplacement
            | ImageResourceState::DecodeQueued(..)
            | ImageResourceState::Failed => false,
        }
    }

    fn complete_ready(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        descriptor: ImageResponseDescriptor,
        decoded: Option<Arc<DecodedImage>>,
    ) -> bool {
        let Some(slot) = self.slots.get_mut(&identity.element) else {
            return false;
        };
        if slot.identity != *identity {
            return false;
        }
        let resource = Arc::new(ReadyImageResource {
            descriptor,
            decoded,
        });
        self.ready_by_request.insert(
            identity.document_handle,
            identity.request_key.clone(),
            &resource,
        );
        self.previous.get_mut().remove(&identity.element);
        slot.state = ImageResourceState::Ready(resource);
        slot.scanned_preload = None;
        self.visual_generation.bump();
        true
    }

    pub(super) fn fail(&mut self, identity: &ImageResourceRequestIdentity) -> bool {
        let Some(slot) = self.slots.get_mut(&identity.element) else {
            return false;
        };
        if slot.identity != *identity {
            return false;
        }
        self.previous.get_mut().remove(&identity.element);
        slot.state = ImageResourceState::Failed;
        slot.scanned_preload = None;
        self.visual_generation.bump();
        true
    }

    pub(super) fn ready_for_layout(&self, element: DomHandle) -> Option<LayoutImageResource> {
        let slot = self.slots.get(&element)?;
        if let ImageResourceState::Ready(resource) = &slot.state {
            return resource.for_layout(slot.identity.request_key.density());
        }
        let previous = self.previous.borrow();
        let image = previous.get(&element)?;
        image
            .decoded
            .with_image(|decoded| layout_image(decoded, image.intrinsic_size))
    }

    pub(super) fn canvas_image_pixels(
        &self,
        element: DomHandle,
        origin: &moli_url::WebOrigin,
        size: super::CanvasImageSize,
    ) -> Option<(Arc<moli_image::RgbaImage>, (f64, f64), bool)> {
        let slot = self.slots.get(&element)?;
        let ImageResourceState::Ready(resource) = &slot.state else {
            return None;
        };
        let url = url::Url::parse(slot.identity.request_key.url()).ok()?;
        let local_data = url.scheme() == "data";
        let readable = local_data || resource.descriptor.readable_from_request_origin;
        if !local_data && url.scheme() != "file" && (!readable || !origin.same_origin_url(&url)) {
            return None;
        }
        let density = slot.identity.request_key.density();
        let density = if density > 0.0 { density } else { 1.0 };
        let (pixels, presentation_size) = match (
            &resource.decoded.as_ref()?.content,
            resource.descriptor.decode_metadata,
        ) {
            (DecodedImageContent::Raster(pixels), super::ImageDecodeMetadata::Raster(metadata)) => {
                let (width, height) = metadata.presentation_dimensions();
                (
                    pixels.clone(),
                    (f64::from(width) / density, f64::from(height) / density),
                )
            }
            (
                DecodedImageContent::Svg { document, .. },
                super::ImageDecodeMetadata::Svg(metadata),
            ) => {
                let (viewport, bitmap) = svg_canvas_sizes(metadata, size)?;
                let raster =
                    moli_paint::raster_buffer_layout(bitmap.0.round(), bitmap.1.round(), 1.0)
                        .ok()?;
                let scene =
                    document.layout(moli_layout::LayoutSize::new(viewport.0, viewport.1))?;
                let image =
                    moli_paint::raster_svg_scene(&scene, raster.width, raster.height).ok()?;
                let pixels = Arc::new(
                    moli_image::RgbaImage::try_new(image.width, image.height, image.rgba).ok()?,
                );
                (pixels, (f64::from(bitmap.0), f64::from(bitmap.1)))
            }
            _ => return None,
        };
        Some((pixels, presentation_size, readable))
    }

    pub(super) fn ready(&self, element: DomHandle) -> Option<&ReadyImageResource> {
        match &self.slots.get(&element)?.state {
            ImageResourceState::Ready(resource) => Some(resource),
            _ => None,
        }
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

    pub(super) fn intrinsic_dimensions(&self, element: DomHandle) -> Option<(f32, f32)> {
        let slot = self.slots.get(&element)?;
        let ImageResourceState::Ready(resource) = &slot.state else {
            return Some(self.previous.borrow().get(&element)?.intrinsic_size);
        };
        Some(intrinsic_dimensions(
            resource,
            slot.identity.request_key.density(),
        ))
    }

    pub(super) fn natural_dimensions(&self, element: DomHandle) -> Option<(u32, u32)> {
        let slot = self.slots.get(&element)?;
        let ImageResourceState::Ready(resource) = &slot.state else {
            return None;
        };
        let density = slot.identity.request_key.density();
        let (width, height) = match resource.descriptor.decode_metadata {
            super::ImageDecodeMetadata::Raster(_) => intrinsic_dimensions(resource, density),
            super::ImageDecodeMetadata::Svg(metadata) => {
                let (width, height) = metadata.density_corrected_natural_size(density);
                (width.round(), height.round())
            }
        };
        Some((width.max(0.0) as u32, height.max(0.0) as u32))
    }

    pub(super) fn prepare_replacement(&mut self, element: DomHandle, document: DomHandle) {
        let Some(slot) = self
            .slots
            .get_mut(&element)
            .filter(|slot| slot.identity.document_handle == document)
        else {
            self.retire_element(element);
            return;
        };
        let previous = self.previous.get_mut();
        if let ImageResourceState::Ready(resource) = &slot.state
            && let Some(decoded) = &resource.decoded
        {
            previous.insert(
                element,
                PreviousImage {
                    decoded: decoded.retain_for_display(),
                    intrinsic_size: intrinsic_dimensions(
                        resource,
                        slot.identity.request_key.density(),
                    ),
                    release: None,
                },
            );
        } else if let Some(image) = previous.get_mut(&element) {
            image.revoke_release();
        } else {
            self.retire_element(element);
            return;
        }
        slot.state = ImageResourceState::AwaitingReplacement;
        slot.scanned_preload = None;
        self.prune_dead_ready_requests();
    }

    pub(super) fn retire_element(&mut self, element: DomHandle) -> bool {
        self.previous.get_mut().remove(&element);
        let removed = self.slots.remove(&element).is_some();
        if removed {
            self.visual_generation.bump();
        }
        self.prune_dead_ready_requests();
        removed
    }

    pub(super) fn discard_removed_displays(
        &self,
        dom: &crate::dom::native::DomHost,
        effects: &crate::dom::native::DomMutationEffects,
    ) {
        let mut previous = self.previous.borrow_mut();
        if previous.is_empty() {
            return;
        }
        let before = previous.len();
        for root in effects
            .style()
            .child_list_mutations()
            .iter()
            .flat_map(|change| change.removed_nodes())
        {
            previous.retain(|&element, _| {
                !dom.dom()
                    .is_host_including_inclusive_ancestor(*root, element)
            });
        }
        if previous.len() != before {
            self.visual_generation.bump();
        }
    }

    pub(in crate::native_bridge::context_host) fn discard_boxless_displays(
        &self,
        layout: &super::super::layout_snapshot::LatestLayoutTreeCache,
    ) {
        let mut previous = self.previous.borrow_mut();
        if previous.is_empty() {
            return;
        }
        // Check only published documents. Scan each tree at most once even
        // when a whole gallery is switching sources together.
        let mut missing: HashSet<_> = previous
            .keys()
            .copied()
            .filter(|element| {
                layout
                    .member(self.slots[element].identity.document_handle)
                    .is_some()
            })
            .collect();
        for (_, member) in layout.members() {
            for source in member.tree.principal_box_sources() {
                missing.remove(&source);
                if missing.is_empty() {
                    return;
                }
            }
        }
        if !missing.is_empty() {
            for element in missing {
                previous.remove(&element);
            }
            self.visual_generation.bump();
        }
    }

    pub(super) fn retire_document(&mut self, document: DomHandle) -> usize {
        let before = self.slots.len();
        self.slots
            .retain(|_, slot| slot.identity.document_handle != document);
        self.prune_dead_ready_requests();
        self.previous
            .get_mut()
            .retain(|element, _| self.slots.contains_key(element));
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

fn svg_canvas_sizes(
    metadata: moli_image::SvgImageMetadata,
    size: super::CanvasImageSize,
) -> Option<((f32, f32), (f32, f32))> {
    let concrete = (metadata.concrete_width, metadata.concrete_height);
    match size {
        super::CanvasImageSize::Draw { default_size } => {
            let size = metadata.concrete_size_for((default_size.0 as f32, default_size.1 as f32));
            Some((size, size))
        }
        super::CanvasImageSize::NaturalPixels => Some((concrete, concrete)),
        super::CanvasImageSize::Bitmap {
            resize_width,
            resize_height,
        } => {
            if metadata.intrinsic_width == Some(0.0) || metadata.intrinsic_height == Some(0.0) {
                return None;
            }
            let width = resize_width.map(|width| width as f32);
            let height = resize_height.map(|height| height as f32);
            if let Some((natural_width, natural_height)) =
                metadata.intrinsic_width.zip(metadata.intrinsic_height)
            {
                let size = match (width, height) {
                    (Some(width), Some(height)) => (width, height),
                    (Some(width), None) => (width, (width * natural_height / natural_width).ceil()),
                    (None, Some(height)) => {
                        ((height * natural_width / natural_height).ceil(), height)
                    }
                    (None, None) => concrete,
                };
                Some((concrete, size))
            } else {
                // Without both natural axes, the resize dimensions supply
                // the SVG viewport as well as the bitmap size.
                let size = width.zip(height)?;
                Some((size, size))
            }
        }
    }
}

pub(super) fn intrinsic_dimensions(resource: &ReadyImageResource, density: f64) -> (f32, f32) {
    let density = if density > 0.0 { density as f32 } else { 1.0 };
    // `ImageResponseDescriptor::{width,height}` deliberately stores integer
    // dimensions for the HTMLImageElement naturalWidth/naturalHeight surface.
    // SVG layout cannot reuse those rounded values: a viewBox-only 96:12 SVG
    // has a 300x37.5 concrete object size even though the DOM reports 300x38.
    // Preserve the metadata's fractional concrete size until the DOM getter's
    // explicit integer conversion boundary.
    let (width, height) = match resource.descriptor.decode_metadata {
        super::ImageDecodeMetadata::Raster(metadata) => {
            let (width, height) = metadata.presentation_dimensions();
            (width as f32, height as f32)
        }

        super::ImageDecodeMetadata::Svg(metadata) => {
            (metadata.concrete_width, metadata.concrete_height)
        }
    };
    (width / density, height / density)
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

    fn one_pixel_descriptor() -> ImageResponseDescriptor {
        ImageResponseDescriptor::raster(moli_image::RasterImageMetadata {
            format: moli_image::RasterImageFormat::Png,
            width: 1,
            height: 1,
            preferred_density_corrected_dimensions: None,
        })
    }

    #[test]
    fn replacement_keeps_the_displayed_decode_charged_until_it_is_discarded() {
        use crate::resource::image_budget::SharedImageResourceBudget;

        let budget = SharedImageResourceBudget::default();
        let mut store = ImageResourceStore::default();
        let mut first = identity(11, 1, 10, 0, "https://example.test/first.png");
        first.request_key = ImageRequestKey::with_density(
            first.request_key.url().to_owned(),
            ImageRequestCorsMode::NoCors,
            2.0,
        );
        let next = identity(11, 2, 10, 0, "https://example.test/next.png");
        let pixels = Arc::new(moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap());
        let weak = Arc::downgrade(&pixels);
        store.begin(first.clone());
        store
            .mark_decode_queued(&first, one_pixel_descriptor())
            .unwrap();
        assert!(store.complete_decode(
            &first,
            Arc::new(DecodedImage::new(
                DecodedImageContent::Raster(pixels),
                budget.reserve_decoded(4).unwrap(),
            ))
        ));
        let check_display = |store: &ImageResourceStore| {
            assert!(weak.upgrade().is_some());
            assert_eq!(store.intrinsic_dimensions(first.element), Some((0.5, 0.5)));
            assert_eq!(budget.counters().2, 4);
        };
        check_display(&store);
        let shared = store
            .ready_by_request
            .get(first.document_handle, &first.request_key)
            .unwrap()
            .decoded
            .clone()
            .unwrap();
        store.prepare_replacement(first.element, first.document_handle);
        assert!(!store.has_ready_request(first.document_handle, &first.request_key));
        check_display(&store);
        store.begin(next.clone());
        check_display(&store);
        let release = store
            .mark_decode_queued(&next, one_pixel_descriptor())
            .unwrap();
        check_display(&store);
        release.upgrade().unwrap().release_if_unused();
        assert!(store.ready_for_layout(next.element).is_some());
        drop(shared);
        check_display(&store);
        // The worker has upgraded its handle but has yet to reclaim anything.
        let stale = release.upgrade().unwrap();
        store.prepare_replacement(next.element, next.document_handle);
        check_display(&store);
        let last = identity(11, 3, 10, 0, "https://example.test/last.png");
        store.begin(last.clone());
        let generation = store.visual_generation();
        stale.release_if_unused();
        assert!(store.ready_for_layout(last.element).is_some());
        assert_eq!(store.visual_generation(), generation);
        check_display(&store);
        drop(stale);
        assert!(release.upgrade().is_none());
        assert!(store.fail(&last));
        assert!(weak.upgrade().is_none());
        assert_eq!(budget.counters().2, 0);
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
        store.begin(parent_image.clone());
        assert!(!store.is_ready(parent_image.element));
        assert!(store.complete_metadata(&parent_image, one_pixel_descriptor()));
        assert!(store.is_ready(parent_image.element));

        let frame_image = identity(21, 2, 20, 1, url);
        store.begin(frame_image.clone());
        assert!(
            !store.is_ready(frame_image.element),
            "another Document must fetch the URL itself"
        );
        assert!(!store.has_ready_request(frame_image.document_handle, &frame_image.request_key));
        assert!(
            !store.complete_shared_ready(&frame_image),
            "a scanned-preload hand-off cannot bind another Document's resource"
        );

        let second_parent_image = identity(12, 3, 10, 0, url);
        store.begin(second_parent_image.clone());
        assert!(
            store.is_ready(second_parent_image.element),
            "the same Document reuses its list of available images"
        );
        assert!(store.has_ready_request(parent_image.document_handle, &parent_image.request_key));

        assert!(store.complete_metadata(&frame_image, one_pixel_descriptor()));
        assert!(store.is_ready(frame_image.element));
        assert_eq!(store.retire_document(parent_image.document_handle), 2);
        assert!(!store.has_ready_request(parent_image.document_handle, &parent_image.request_key));
        assert!(store.has_ready_request(frame_image.document_handle, &frame_image.request_key));
    }

    #[test]
    fn svg_bitmap_resize_distinguishes_zero_from_missing_natural_dimensions() {
        use super::super::CanvasImageSize;

        let resize = CanvasImageSize::Bitmap {
            resize_width: Some(20),
            resize_height: Some(30),
        };
        let sizes = |width, height| {
            let metadata = moli_image::svg_image_metadata_from_root_attributes(
                width,
                height,
                Some("0 0 16 16"),
            );
            svg_canvas_sizes(metadata, resize)
        };
        assert_eq!(sizes(None, None), Some(((20.0, 30.0), (20.0, 30.0))));
        assert_eq!(sizes(Some("0"), None), None);
        assert_eq!(sizes(None, Some("0")), None);
    }

    #[test]
    fn svg_layout_dimensions_preserve_fractional_concrete_size() {
        let metadata =
            moli_image::svg_image_metadata_from_root_attributes(None, None, Some("0 0 96 12"));
        let descriptor = ImageResponseDescriptor::svg(metadata).expect("valid SVG descriptor");
        assert_eq!((descriptor.width, descriptor.height), (300, 38));

        let resource = ReadyImageResource {
            descriptor,
            decoded: None,
        };
        assert_eq!(intrinsic_dimensions(&resource, 1.0), (300.0, 37.5));
        assert_eq!(intrinsic_dimensions(&resource, 2.0), (150.0, 18.75));
        assert_eq!(intrinsic_dimensions(&resource, f64::INFINITY), (0.0, 0.0));
    }
}
