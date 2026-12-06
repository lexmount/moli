use super::super::decode_budget::DecodedBytesPermit;
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, Weak},
};

use moli_layout::{LayoutImageContent, LayoutImageResource};
use moli_parkable_image::ParkableImage;
use parking_lot::Mutex;

use super::{
    ImageResourceRequestIdentity, ImageResponseDescriptor,
    css::CssImageResourceStore,
    decode::{DecodedImageContent, ImageDecodeCoordinator, RasterImagePixels, ReadyDecodedImage},
    preload::{ScannedImagePreloadStore, SharedScannedImagePreloadLoad},
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::context_host::visual_resource_generation::VisualResourceGeneration;
use crate::types::{ImageFetchKey, ImageRequestKey};

pub(in crate::native_bridge::context_host) struct ImageResourceStore {
    slots: HashMap<DomHandle, ImageResourceSlot>,
    ready_by_request: ReadyImageResourceIndex,
    pub(super) css: CssImageResourceStore,
    pub(super) scanned: ScannedImagePreloadStore,
    pub(super) decode: ImageDecodeCoordinator,
    visual_generation: VisualResourceGeneration,
}

struct ImageResourceSlot {
    identity: ImageResourceRequestIdentity,
    state: ImageResourceState,
    retained_current: Option<(Arc<ReadyImageResource>, f64)>,
    scanned_preload: Option<SharedScannedImagePreloadLoad>,
}

impl ImageResourceSlot {
    fn current_ready(&self) -> Option<(&Arc<ReadyImageResource>, f64)> {
        match &self.state {
            ImageResourceState::Ready(resource) => {
                Some((resource, self.identity.request_key.density()))
            }
            _ => self
                .retained_current
                .as_ref()
                .map(|(resource, density)| (resource, *density)),
        }
    }
}

enum ImageResourceState {
    Pending,
    DecodeQueued(ImageResponseDescriptor),
    Ready(Arc<ReadyImageResource>),
    Failed,
}

pub(super) struct ReadyImageResource {
    pub(super) descriptor: ImageResponseDescriptor,
    pub(super) pixels: Option<RasterImagePixels>,
    pub(super) svg: Option<Arc<moli_svg_dom::SvgImageDocument>>,
    pub(super) canvas_source: Option<CanvasImageSource>,
    pub(super) _decoded_bytes_permit: Option<DecodedBytesPermit>,
}

impl ReadyImageResource {
    pub(super) fn for_layout(&self, density: f64) -> Option<LayoutImageResource> {
        let content = match (self.raster_pixels(), &self.svg) {
            (Some(pixels), _) => LayoutImageContent::Raster(pixels),
            (None, Some(svg)) => LayoutImageContent::SvgSource(svg.clone()),
            (None, None) => return None,
        };
        let (intrinsic_width, intrinsic_height) = intrinsic_dimensions(self, density);
        Some(LayoutImageResource {
            intrinsic_width,
            intrinsic_height,
            content,
        })
    }
}

/// Metadata-only image loads retain their accepted response, not a URL lookup.
/// Canvas demand decodes it once; the resource owns the pixels and their permit.
pub(super) struct CanvasImageSource {
    encoded: ParkableImage,
    decoded: OnceLock<ReadyDecodedImage>,
}

#[derive(Debug)]
pub(crate) struct CanvasImageReadError;

impl ReadyImageResource {
    pub(super) fn svg_source(&self) -> Option<Arc<moli_svg_dom::SvgImageDocument>> {
        match self.content_source()? {
            DecodedImageContent::Svg(image) => Some(image),
            DecodedImageContent::Raster(_) => None,
        }
    }
    fn content_source(&self) -> Option<DecodedImageContent> {
        if let Some(pixels) = &self.pixels {
            return Some(DecodedImageContent::Raster(pixels.clone()));
        }
        if let Some(svg) = &self.svg {
            return Some(DecodedImageContent::Svg(Arc::clone(svg)));
        }
        self.canvas_source
            .as_ref()?
            .decoded
            .get()
            .map(|ready| ready.content.clone())
    }

    pub(super) fn raster_pixels(&self) -> Option<Arc<moli_image::RgbaImage>> {
        self.raster_source().map(|source| source.srgb)
    }

    fn raster_source(&self) -> Option<RasterImagePixels> {
        match self.content_source()? {
            DecodedImageContent::Raster(pixels) => Some(pixels),
            DecodedImageContent::Svg(_) => None,
        }
    }
}

/// Immutable pixel resources can be shared by CSS consumers. Accepted HTML
/// image responses are indexed separately by document: fetch acceptance and
/// origin-clean status cannot be inherited from another document's request.
/// The element's selected density applies when presenting an accepted response.
#[derive(Clone, Default)]
pub(super) struct ReadyImageResourceIndex {
    inner: Arc<Mutex<ReadyImageResources>>,
}

#[derive(Default)]
struct ReadyImageResources {
    shared: ReadyImageResourceSnapshot,
    accepted: HashMap<DomHandle, DocumentImageResources>,
}

type DocumentImageResources = HashMap<ImageFetchKey, Weak<ReadyImageResource>>;

/// Freezes the exact requests available to a paint without keeping their
/// decoded content alive after the owning slots are retired.
#[derive(Clone, Default)]
pub(super) struct ReadyImageResourceSnapshot(
    Arc<HashMap<ImageRequestKey, Weak<ReadyImageResource>>>,
);

impl ReadyImageResourceSnapshot {
    /// Layout can reuse decoded pixels independently of HTML request acceptance.
    pub(super) fn get_decoded(&self, request: &ImageRequestKey) -> Option<Arc<ReadyImageResource>> {
        self.0
            .get(request)
            .and_then(Weak::upgrade)
            .filter(|resource| {
                resource.raster_pixels().is_some() || resource.svg_source().is_some()
            })
    }
}

impl ReadyImageResourceIndex {
    pub(super) fn snapshot(&self) -> ReadyImageResourceSnapshot {
        self.inner.lock().shared.clone()
    }

    pub(super) fn get(
        &self,
        document: DomHandle,
        request: &ImageRequestKey,
    ) -> Option<Arc<ReadyImageResource>> {
        self.inner
            .lock()
            .accepted
            .get(&document)?
            .get(request.fetch_key())
            .and_then(Weak::upgrade)
    }

    /// Layout reuses immutable decoded content; this does not accept an HTML
    /// image request or grant its document origin-clean Canvas access.
    pub(super) fn get_decoded(&self, request: &ImageRequestKey) -> Option<Arc<ReadyImageResource>> {
        self.inner.lock().shared.get_decoded(request)
    }

    pub(super) fn insert(
        &self,
        document: DomHandle,
        request: ImageRequestKey,
        resource: &Arc<ReadyImageResource>,
    ) {
        let mut store = self.inner.lock();
        let weak = Arc::downgrade(resource);
        Arc::make_mut(&mut store.shared.0).insert(request.clone(), weak.clone());
        store
            .accepted
            .entry(document)
            .or_default()
            .insert(request.fetch_key().clone(), weak);
    }

    pub(super) fn contains_live(&self, document: DomHandle, request: &ImageRequestKey) -> bool {
        self.inner
            .lock()
            .accepted
            .get(&document)
            .and_then(|entries| entries.get(request.fetch_key()))
            .is_some_and(|resource| resource.strong_count() > 0)
    }

    pub(super) fn prune_dead(&self) {
        let mut store = self.inner.lock();
        Arc::make_mut(&mut store.shared.0).retain(|_, resource| resource.strong_count() > 0);
        store.accepted.retain(|_, entries| {
            entries.retain(|_, resource| resource.strong_count() > 0);
            !entries.is_empty()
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
        self.decode.close();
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
            .get(identity.document_handle, &identity.request_key);
        // The latest admission owns transport and decode. An available HTML
        // image keeps its current response until the replacement settles.
        let retained_current = if retain_current && ready.is_none() {
            self.slots
                .get(&identity.element)
                .filter(|slot| {
                    slot.identity.document_handle == identity.document_handle
                        && slot.identity.document_owner == identity.document_owner
                })
                .and_then(ImageResourceSlot::current_ready)
                .map(|(resource, density)| (Arc::clone(resource), density))
        } else {
            None
        };
        let has_retained_current = retained_current.is_some();
        self.slots.insert(
            identity.element,
            ImageResourceSlot {
                identity,
                state: ready.map_or(ImageResourceState::Pending, ImageResourceState::Ready),
                retained_current,
                scanned_preload: None,
            },
        );
        self.visual_generation.bump();
        has_retained_current
    }

    pub(super) fn identity(&self, element: DomHandle) -> Option<&ImageResourceRequestIdentity> {
        self.slots.get(&element).map(|slot| &slot.identity)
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
    ) -> bool {
        let Some(slot) = self.slots.get_mut(&identity.element) else {
            return false;
        };
        if slot.identity != *identity || !matches!(slot.state, ImageResourceState::Pending) {
            return false;
        }
        slot.scanned_preload = None;
        slot.state = ImageResourceState::DecodeQueued(descriptor);
        true
    }

    pub(super) fn complete_metadata(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        descriptor: ImageResponseDescriptor,
        encoded: ParkableImage,
    ) -> bool {
        let canvas_source = Some(CanvasImageSource {
            encoded,
            decoded: OnceLock::new(),
        });
        self.complete_ready(
            identity,
            ReadyImageResource {
                descriptor,
                pixels: None,
                svg: None,
                canvas_source,
                _decoded_bytes_permit: None,
            },
        )
    }

    pub(super) fn complete_decode(
        &mut self,
        identity: &ImageResourceRequestIdentity,
        ready: ReadyDecodedImage,
    ) -> bool {
        let descriptor = match self.slots.get(&identity.element) {
            Some(ImageResourceSlot {
                identity: current,
                state: ImageResourceState::DecodeQueued(descriptor),
                ..
            }) if current == identity => descriptor.clone(),
            _ => return false,
        };
        let (pixels, svg) = match ready.content {
            DecodedImageContent::Raster(image) => (Some(image), None),
            DecodedImageContent::Svg(image) => (None, Some(image)),
        };
        self.complete_ready(
            identity,
            ReadyImageResource {
                descriptor,
                pixels,
                svg,
                canvas_source: None,
                _decoded_bytes_permit: Some(ready.decoded_bytes_permit),
            },
        )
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
                slot.state = ImageResourceState::Ready(resource);
                slot.retained_current = None;
                slot.scanned_preload = None;
                self.visual_generation.bump();
                true
            }
            ImageResourceState::DecodeQueued(_) | ImageResourceState::Failed => false,
        }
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
        slot.state = ImageResourceState::Failed;
        slot.retained_current = None;
        slot.scanned_preload = None;
        self.visual_generation.bump();
        true
    }

    pub(super) fn ready_for_layout(&self, element: DomHandle) -> Option<LayoutImageResource> {
        let (resource, density) = self.slots.get(&element)?.current_ready()?;
        resource.for_layout(density)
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
        let Some((resource, density)) = slot.current_ready() else {
            return Ok(None);
        };
        // A zero-sized SVG is a loaded image with no drawable content. It must
        // not enter a vector parser that requires a positive viewport.
        if resource.descriptor.width == 0 || resource.descriptor.height == 0 {
            return Ok(None);
        }
        let (width, height) = intrinsic_dimensions_at_density(resource, density);
        let source_size = [width, height];
        if let Some(content) = resource.content_source() {
            return Ok(Some((content, source_size)));
        }
        let Some(source) = resource.canvas_source.as_ref() else {
            return Ok(None);
        };
        let decoded = self
            .decode
            .decode_for_canvas(&resource.descriptor, &source.encoded)
            .map_err(|error| {
                tracing::debug!(%error, "canvas image resource decode failed");
                CanvasImageReadError
            })?;
        let _ = source.decoded.set(decoded);
        self.visual_generation.bump();
        Ok(resource
            .content_source()
            .map(|content| (content, source_size)))
    }

    #[cfg(test)]
    fn raster_for_canvas(
        &self,
        element: DomHandle,
    ) -> Result<Option<RasterImagePixels>, CanvasImageReadError> {
        Ok(self
            .content_for_canvas(element)?
            .and_then(|(content, _)| match content {
                DecodedImageContent::Raster(pixels) => Some(pixels),
                DecodedImageContent::Svg(_) => None,
            }))
    }

    pub(super) fn is_ready(&self, element: DomHandle) -> bool {
        self.slots
            .get(&element)
            .is_some_and(|slot| matches!(slot.state, ImageResourceState::Ready(_)))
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

    pub(super) fn origin_clean(&self, element: DomHandle) -> Option<bool> {
        let (resource, _) = self.slots.get(&element)?.current_ready()?;
        Some(resource.descriptor.origin_clean)
    }

    pub(super) fn intrinsic_dimensions(&self, element: DomHandle) -> Option<(f32, f32)> {
        let (resource, density) = self.slots.get(&element)?.current_ready()?;
        Some(intrinsic_dimensions(resource, density))
    }

    pub(super) fn natural_dimensions(&self, element: DomHandle) -> Option<(u32, u32)> {
        let (resource, density) = self.slots.get(&element)?.current_ready()?;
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

    pub(super) fn retire_element(&mut self, element: DomHandle) -> bool {
        let removed = self.slots.remove(&element).is_some();
        if removed {
            self.visual_generation.bump();
        }
        self.prune_dead_ready_requests();
        removed
    }

    pub(super) fn retire_document(&mut self, document: DomHandle) -> usize {
        let before = self.slots.len();
        self.slots
            .retain(|_, slot| slot.identity.document_handle != document);
        self.prune_dead_ready_requests();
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

pub(super) fn intrinsic_dimensions(resource: &ReadyImageResource, density: f64) -> (f32, f32) {
    let (width, height) = intrinsic_dimensions_at_density(resource, density);
    (width as f32, height as f32)
}

fn intrinsic_dimensions_at_density(resource: &ReadyImageResource, density: f64) -> (f64, f64) {
    match resource.descriptor.decode_metadata {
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
        let estimate = descriptor
            .decode_metadata
            .retained_byte_len(bytes.len())
            .unwrap();
        let mut store = ImageResourceStore::default();
        let budget = store.decode.budget_for_test();
        let identity = image_identity(90, 1, "https://images.test/vector.svg");
        let manager = moli_parkable_image::ParkableImageManager::new(
            None,
            moli_parkable_image::ParkableImagePolicy::default(),
        );
        store.begin(identity.clone(), false);
        assert!(store.complete_metadata(
            &identity,
            descriptor,
            manager.from_frozen_bytes(bytes.to_vec())
        ));
        let blocked = budget
            .reserve_decoded(
                crate::native_bridge::context_host::decode_budget::MAX_RETAINED_DECODED_BYTES
                    - estimate
                    + 1,
            )
            .unwrap();
        assert!(store.content_for_canvas(identity.element).is_err());
        drop(blocked);
        let Some((DecodedImageContent::Svg(first), _)) =
            store.content_for_canvas(identity.element).unwrap()
        else {
            panic!("expected SVG content");
        };
        let Some((DecodedImageContent::Svg(again), _)) =
            store.content_for_canvas(identity.element).unwrap()
        else {
            panic!("expected cached SVG content");
        };
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(store.origin_clean(identity.element), Some(false));
        let retained = estimate.max(first.retained_byte_estimate(bytes.len()));
        assert_eq!(budget.counters(), (0, 0, retained));
        assert!(store.retire_element(identity.element));
        assert_eq!(budget.counters(), (0, 0, 0));
    }
    fn image_identity(element: usize, sequence: u64, url: &str) -> ImageResourceRequestIdentity {
        ImageResourceRequestIdentity {
            element: DomHandle::new(element),
            sequence: ImageLoadEventId::new(sequence),
            document_handle: DomHandle::new(1),
            document_owner: FrameDocumentTaskOwner::new(
                FrameSchedulerLaneId(1),
                LocalWindowId(2),
                DocumentId(3),
            ),
            request_key: ImageRequestKey::with_density(
                url.to_owned(),
                ImageRequestCorsMode::NoCors,
                1.0,
            ),
        }
    }

    fn png(color: Vec<u8>) -> (ImageResponseDescriptor, ParkableImage) {
        let pixels = moli_image::RgbaImage::try_new(1, 1, color).unwrap();
        let encoded = moli_image::encode_png(&pixels).unwrap().bytes;
        let descriptor =
            ImageResponseDescriptor::raster(moli_image::probe_raster_image(&encoded).unwrap());
        let manager = moli_parkable_image::ParkableImageManager::new(None, Default::default());
        (descriptor, manager.from_frozen_bytes(encoded))
    }

    #[test]
    fn image_resource_acceptance_and_taint_do_not_cross_document_boundaries() {
        let mut store = ImageResourceStore::default();
        let first = image_identity(10, 1, "https://images.test/image.png");
        let (descriptor, bytes) = png(vec![255, 0, 0, 255]);
        store.begin(first.clone(), false);
        assert!(store.complete_metadata(&first, descriptor.with_origin_clean(false), bytes));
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
        assert!(store.complete_metadata(&other_document, descriptor, bytes));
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
            "/../moli-image/tests/data/color_profiles/Display-P3-FF0000FF.png"
        ));
        let metadata = moli_image::probe_raster_image(bytes).unwrap();
        let retained = metadata.decoded_byte_len();
        let mut store = ImageResourceStore::default();
        let budget = store.decode.budget_for_test();
        let identity = image_identity(20, 1, "https://images.test/profile.png");
        let manager = moli_parkable_image::ParkableImageManager::new(
            None,
            moli_parkable_image::ParkableImagePolicy::default(),
        );
        store.begin(identity.clone(), false);
        assert!(store.complete_metadata(
            &identity,
            ImageResponseDescriptor::raster(metadata),
            manager.from_frozen_bytes(bytes.to_vec())
        ));
        let blocked = budget
            .reserve_decoded(
                crate::native_bridge::context_host::decode_budget::MAX_RETAINED_DECODED_BYTES
                    - retained
                    + 1,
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
        drop((first, again, shared));
        assert_eq!(store.retire_document(identity.document_handle), 2);
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    #[test]
    fn canvas_demand_shares_one_decode_and_releases_its_owner_budget() {
        let mut store = ImageResourceStore::default();
        let identity = image_identity(10, 1, "blob:https://example.test/accepted");
        let (descriptor, encoded) = png(vec![0, 255, 0, 255]);
        store.begin(identity.clone(), false);
        assert!(store.complete_metadata(&identity, descriptor, encoded));
        assert!(store.ready_for_layout(identity.element).is_none());
        let budget = store.decode.budget_for_test();
        assert_eq!(budget.counters(), (0, 0, 0));
        let before = store.visual_generation();
        let first = store.raster_for_canvas(identity.element).unwrap().unwrap();
        assert_eq!(first.srgb.rgba, [0, 255, 0, 255]);
        assert_eq!(budget.counters(), (0, 0, 4));
        assert_eq!(store.visual_generation(), before + 1);
        let again = store.raster_for_canvas(identity.element).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first.srgb, &again.srgb));
        assert_eq!(store.visual_generation(), before + 1);
        assert!(
            store
                .ready_by_request
                .get_decoded(&identity.request_key)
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
        assert!(store.complete_metadata(
            &first,
            descriptor.clone().with_origin_clean(false),
            encoded.clone()
        ));
        let budget = store.decode.budget_for_test();
        let held = budget
            .reserve_decoded(
                crate::native_bridge::context_host::decode_budget::MAX_RETAINED_DECODED_BYTES,
            )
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
        assert!(!store.complete_metadata(&first, descriptor, encoded));
        let (blue, encoded) = png(vec![0, 0, 255, 255]);
        assert!(store.complete_metadata(&replacement, blue, encoded));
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
    fn svg_layout_dimensions_preserve_fractional_concrete_size() {
        let metadata =
            moli_image::svg_image_metadata_from_root_attributes(None, None, Some("0 0 96 12"));
        let descriptor = ImageResponseDescriptor::svg(metadata).expect("valid SVG descriptor");
        assert_eq!((descriptor.width, descriptor.height), (300, 38));

        let resource = ReadyImageResource {
            descriptor,
            pixels: None,
            svg: None,
            canvas_source: None,
            _decoded_bytes_permit: None,
        };
        assert_eq!(intrinsic_dimensions(&resource, 1.0), (300.0, 37.5));
        assert_eq!(intrinsic_dimensions(&resource, 2.0), (150.0, 18.75));
        assert_eq!(intrinsic_dimensions(&resource, f64::INFINITY), (0.0, 0.0));
    }
}
