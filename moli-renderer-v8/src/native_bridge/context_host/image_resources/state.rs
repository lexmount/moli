use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use moli_layout::{LayoutImageContent, LayoutImageResource};
use parking_lot::Mutex;

use super::{
    ImageResourceRequestIdentity, ImageResponseDescriptor,
    budget::ImageDecodedBytesPermit,
    css::CssImageResourceStore,
    decode::{DecodedImageContent, ImageDecodeCoordinator, ReadyDecodedImage},
    preload::{ScannedImagePreloadStore, SharedScannedImagePreloadLoad},
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::context_host::visual_resource_generation::VisualResourceGeneration;
use crate::types::ImageRequestKey;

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
    pub(super) pixels: Option<Arc<moli_image::RgbaImage>>,
    pub(super) svg: Option<Arc<moli_svg_dom::SvgImageDocument>>,
    pub(super) _decoded_bytes_permit: Option<ImageDecodedBytesPermit>,
}

impl ReadyImageResource {
    pub(super) fn for_layout(&self, density: f64) -> Option<LayoutImageResource> {
        let content = match (&self.pixels, &self.svg) {
            (Some(pixels), _) => LayoutImageContent::Raster(pixels.clone()),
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

/// Weak exact-request index shared by HTML image slots and CSS image slots.
///
/// The index owns no decoded resource. It only lets independent consumers of
/// the same URL/CORS/density tuple reuse an immutable resource while at least
/// one document-owned slot still retains it.
#[derive(Clone, Default)]
pub(super) struct ReadyImageResourceIndex {
    inner: Arc<Mutex<ReadyImageResourceSnapshot>>,
}

/// Freezes the exact requests available to a paint without keeping their
/// decoded content alive after the owning slots are retired.
#[derive(Clone, Default)]
pub(super) struct ReadyImageResourceSnapshot(
    Arc<HashMap<ImageRequestKey, Weak<ReadyImageResource>>>,
);

impl ReadyImageResourceSnapshot {
    fn get(&self, request: &ImageRequestKey) -> Option<Arc<ReadyImageResource>> {
        self.0.get(request).and_then(Weak::upgrade)
    }

    /// CSS paint may only reuse content that has actually been decoded.
    /// An HTML image slot can be metadata-ready under `Mock` layout; treating
    /// that entry as paint-ready would suppress the CSS consumer's fetch while
    /// providing neither pixels nor a vector tree.
    pub(super) fn get_decoded(&self, request: &ImageRequestKey) -> Option<Arc<ReadyImageResource>> {
        self.get(request)
            .filter(|resource| resource.pixels.is_some() || resource.svg.is_some())
    }
}

impl ReadyImageResourceIndex {
    pub(super) fn snapshot(&self) -> ReadyImageResourceSnapshot {
        self.inner.lock().clone()
    }

    pub(super) fn get(&self, request: &ImageRequestKey) -> Option<Arc<ReadyImageResource>> {
        self.inner.lock().get(request)
    }

    pub(super) fn get_decoded(&self, request: &ImageRequestKey) -> Option<Arc<ReadyImageResource>> {
        self.inner.lock().get_decoded(request)
    }

    pub(super) fn insert(&self, request: ImageRequestKey, resource: &Arc<ReadyImageResource>) {
        Arc::make_mut(&mut self.inner.lock().0).insert(request, Arc::downgrade(resource));
    }

    pub(super) fn contains_live(&self, request: &ImageRequestKey) -> bool {
        self.inner
            .lock()
            .0
            .get(request)
            .is_some_and(|resource| resource.strong_count() > 0)
    }

    pub(super) fn prune_dead(&self) {
        Arc::make_mut(&mut self.inner.lock().0).retain(|_, resource| resource.strong_count() > 0);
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
        let ready = self.ready_by_request.get(&identity.request_key);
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
    ) -> bool {
        self.complete_ready(identity, descriptor, None, None, None)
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
            descriptor,
            pixels,
            svg,
            Some(ready.decoded_bytes_permit),
        )
    }

    pub(super) fn complete_shared_ready(
        &mut self,
        identity: &ImageResourceRequestIdentity,
    ) -> bool {
        let Some(resource) = self.ready_by_request.get(&identity.request_key) else {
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
        descriptor: ImageResponseDescriptor,
        pixels: Option<Arc<moli_image::RgbaImage>>,
        svg: Option<Arc<moli_svg_dom::SvgImageDocument>>,
        decoded_bytes_permit: Option<ImageDecodedBytesPermit>,
    ) -> bool {
        let Some(slot) = self.slots.get_mut(&identity.element) else {
            return false;
        };
        if slot.identity != *identity {
            return false;
        }
        let resource = Arc::new(ReadyImageResource {
            descriptor,
            pixels,
            svg,
            _decoded_bytes_permit: decoded_bytes_permit,
        });
        self.ready_by_request
            .insert(identity.request_key.clone(), &resource);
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
        let (pixels, presentation_size) = match resource.descriptor.decode_metadata {
            super::ImageDecodeMetadata::Raster(metadata) => {
                let (width, height) = metadata.presentation_dimensions();
                (
                    resource.pixels.clone()?,
                    (f64::from(width) / density, f64::from(height) / density),
                )
            }
            super::ImageDecodeMetadata::Svg(metadata) => {
                let (viewport, bitmap) = svg_canvas_sizes(metadata, size)?;
                let raster =
                    moli_paint::raster_buffer_layout(bitmap.0.round(), bitmap.1.round(), 1.0)
                        .ok()?;
                let scene = resource
                    .svg
                    .as_ref()?
                    .layout(moli_layout::LayoutSize::new(viewport.0, viewport.1))?;
                let image =
                    moli_paint::raster_svg_scene(&scene, raster.width, raster.height).ok()?;
                let pixels = Arc::new(
                    moli_image::RgbaImage::try_new(image.width, image.height, image.rgba).ok()?,
                );
                (pixels, (f64::from(bitmap.0), f64::from(bitmap.1)))
            }
        };
        Some((pixels, presentation_size, readable))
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

    pub(super) fn has_ready_request(&self, request_key: &ImageRequestKey) -> bool {
        self.ready_by_request.contains_live(request_key)
    }

    pub(super) fn intrinsic_dimensions(&self, element: DomHandle) -> Option<(f32, f32)> {
        let (resource, density) = self.slots.get(&element)?.current_ready()?;
        Some(intrinsic_dimensions(resource, density))
    }

    pub(super) fn natural_dimensions(&self, element: DomHandle) -> Option<(u32, u32)> {
        let (resource, density) = self.slots.get(&element)?.current_ready()?;
        let (width, height) = match resource.descriptor.decode_metadata {
            super::ImageDecodeMetadata::Raster(_) => intrinsic_dimensions(resource, density),
            super::ImageDecodeMetadata::Svg(metadata) => {
                let (width, height) = metadata.density_corrected_natural_size(density);
                (width.round(), height.round())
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
            pixels: None,
            svg: None,
            _decoded_bytes_permit: None,
        };
        assert_eq!(intrinsic_dimensions(&resource, 1.0), (300.0, 37.5));
        assert_eq!(intrinsic_dimensions(&resource, 2.0), (150.0, 18.75));
        assert_eq!(intrinsic_dimensions(&resource, f64::INFINITY), (0.0, 0.0));
    }
}
