mod css;
mod decode;
mod preload;
mod state;

pub(crate) struct CssImageDecodeCompletion {
    identity: CssImageResourceRequestIdentity,
    result: decode::ImageDecodeResult,
}

impl CssImageDecodeCompletion {
    pub(crate) fn owner(&self) -> FrameDocumentTaskOwner {
        self.identity.document_owner
    }
}

impl std::fmt::Debug for CssImageDecodeCompletion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CssImageDecodeCompletion")
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    frame_owner_model::FrameDocumentTaskOwner,
    page_task_queue::{RendererPageImageLoadEventKind, RendererPageImageLoadEventTaskId},
    resource::{EncodedImage, ImageDecodeMetadata},
    types::ImageRequestKey,
};

pub(crate) use css::{
    CssImagePaintSnapshot, CssImageResourceAdmission, CssImageResourceRequestIdentity,
};
pub(crate) use preload::{ScannedImagePreloadAdmission, SharedScannedImagePreloadLoad};
pub(super) use state::ImageResourceStore;

pub(super) enum ImageDecodeTarget {
    Vector,
    Raster(
        super::ImageLoadEventId,
        std::sync::Arc<crate::resource::raster_cache::RasterSource>,
    ),
}

#[derive(Clone, Copy)]
pub(crate) enum CanvasImageSize {
    Draw {
        default_size: (u32, u32),
    },
    NaturalPixels,
    Bitmap {
        resize_width: Option<u32>,
        resize_height: Option<u32>,
    },
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ImageResourceRequestIdentity {
    pub(super) element: DomHandle,
    pub(super) sequence: super::ImageLoadEventId,
    pub(super) document_handle: DomHandle,
    pub(super) document_owner: FrameDocumentTaskOwner,
    pub(super) request_key: ImageRequestKey,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ImageResponseDescriptor {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(super) decode_metadata: ImageDecodeMetadata,
    pub(crate) readback: CanvasReadback,
    pub(super) svg_base_url: Option<std::sync::Arc<url::Url>>,
    #[cfg(feature = "molio")]
    pub(crate) download: Option<std::sync::Arc<crate::runtime::RendererPendingDownloadResponse>>,
}

impl ImageResponseDescriptor {
    pub(crate) const fn raster(metadata: moli_image::RasterImageMetadata) -> Self {
        Self {
            width: metadata.width,
            height: metadata.height,
            decode_metadata: ImageDecodeMetadata::Raster(metadata),
            readback: CanvasReadback::Tainted,
            svg_base_url: None,
            #[cfg(feature = "molio")]
            download: None,
        }
    }

    pub(crate) fn svg(metadata: moli_image::SvgImageMetadata) -> Option<Self> {
        let (width, height) = metadata.concrete_dimensions()?;
        Some(Self {
            width,
            height,
            decode_metadata: ImageDecodeMetadata::Svg(metadata),
            readback: CanvasReadback::Tainted,
            svg_base_url: None,
            #[cfg(feature = "molio")]
            download: None,
        })
    }

    pub(crate) fn with_response_url(mut self, url: &url::Url) -> Self {
        if matches!(self.decode_metadata, ImageDecodeMetadata::Svg(_)) && !url.cannot_be_a_base() {
            self.svg_base_url = Some(std::sync::Arc::new(url.clone()));
        }
        self
    }
}

/// Pixel readback is independent of whether an image is drawable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CanvasReadback {
    Tainted,
    SameOrigin,
    Clean,
}

impl CanvasReadback {
    pub(crate) fn for_fetch(
        request: &url::Url,
        response: &crate::protocol_types::NavigationResponse,
        origin: &moli_url::WebOrigin,
        response_type: crate::types::FetchResponseType,
        web_security_disabled: bool,
    ) -> Self {
        if response_type == crate::types::FetchResponseType::Cors {
            return Self::Clean;
        }
        if response_type.is_readable()
            && (origin.same_origin_url(request)
                || (request.scheme() == "file" && web_security_disabled))
        {
            return Self::for_direct_response(request, response);
        }
        Self::Tainted
    }

    // Scanned preloads also use this path, before the drawing realm is known.
    fn for_direct_response(
        request: &url::Url,
        response: &crate::protocol_types::NavigationResponse,
    ) -> Self {
        if request.scheme() == "file"
            && response.final_url == *request
            && response.redirect_chain.is_empty()
        {
            return Self::Clean;
        }
        let urls = moli_fetch::FetchUrlList::new(&response.final_url, &response.redirect_chain);
        if matches!(request.scheme(), "http" | "https")
            && !urls.has_cross_origin_url(&moli_url::WebOrigin::from_url(request))
        {
            Self::SameOrigin
        } else {
            Self::Tainted
        }
    }

    fn allows(self, request: &str, origin: &moli_url::WebOrigin) -> bool {
        match self {
            Self::Clean => true,
            Self::Tainted => false,
            Self::SameOrigin => url::Url::parse(request).is_ok_and(|url| {
                // Only the local loader can admit a blob, after checking its
                // creator's storage key and opaque origin identity.
                if url.scheme() == "blob" {
                    moli_url::WebOrigin::from_url(&url).ascii_serialization()
                        == origin.ascii_serialization()
                } else {
                    origin.same_origin_url(&url)
                }
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImageResponseCompletion {
    Ignored,
    AwaitingImageUpdate,
    Accepted {
        followup: Option<RendererPageImageLoadEventKind>,
    },
}

impl ImageResponseCompletion {
    pub(crate) const fn accepted(self) -> bool {
        !matches!(self, Self::Ignored)
    }

    pub(crate) const fn needs_image_update(self) -> bool {
        matches!(self, Self::AwaitingImageUpdate)
    }

    pub(crate) const fn followup(self) -> Option<RendererPageImageLoadEventKind> {
        match self {
            Self::Ignored | Self::AwaitingImageUpdate => None,
            Self::Accepted { followup } => followup,
        }
    }
}

impl super::PendingImageLoadEvent {
    fn document_task_owner(self) -> FrameDocumentTaskOwner {
        match self.owner() {
            super::PendingImageLoadEventOwner::Main(binding) => binding.owner(),
            super::PendingImageLoadEventOwner::Child(binding) => binding.owner(),
        }
    }
}

impl super::PageScriptHost {
    /// Intrinsic dimensions and availability can change at resource commit
    /// without a DOM mutation. Publish both to realtime layout before callbacks.
    fn with_image_layout_input_change<T>(
        &mut self,
        element: DomHandle,
        update: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let realtime = self.layout_policy().is_realtime();
        let svg_image = realtime
            && self
                .dom_host()
                .element(element)
                .is_some_and(|element| element.is_svg_element("image"));
        let inputs = |host: &Self| {
            (
                host.image_resources.layout_size(element),
                host.image_resource_is_potentially_available(element),
            )
        };
        let before = realtime.then(|| {
            (
                inputs(self),
                self.image_resources.svg_paint_source(element, svg_image),
            )
        });
        let result = update(self);
        if let Some((before, pixels)) = before
            && (before != inputs(self)
                || !pixels.ptr_eq(&self.image_resources.svg_paint_source(element, svg_image)))
            && let Some(document) = self.dom_host().owner_document_handle(element)
        {
            self.note_realtime_element_layout_input_change(document, element);
        }
        result
    }

    pub(in crate::native_bridge::context_host) fn visual_resource_generation(&self) -> u64 {
        self.image_resources.visual_generation()
    }

    #[cfg(feature = "molio")]
    pub(crate) fn set_viewport_resource_wake(&self, wake: &std::sync::Arc<tokio::sync::Notify>) {
        self.image_resources.set_viewport_resource_wake(wake);
    }

    #[cfg(all(test, feature = "devtools"))]
    pub(crate) fn visual_resource_generation_handle_for_test(
        &self,
    ) -> super::visual_resource_generation::VisualResourceGeneration {
        self.image_resources.visual_generation_handle_for_test()
    }

    pub(super) fn begin_pending_image_resource(
        &mut self,
        element: DomHandle,
        pending: super::PendingImageLoadEvent,
    ) {
        self.with_image_layout_input_change(element, |host| {
            let Some(request_key) =
                crate::native_bridge::element::image_selected_request_key(host, element)
            else {
                host.image_resources.retire_element(element);
                return;
            };
            host.image_resources.begin(ImageResourceRequestIdentity {
                element,
                sequence: pending.id(),
                document_handle: pending.owner_document_handle(),
                document_owner: pending.document_task_owner(),
                request_key,
            });
        });
    }

    pub(in crate::native_bridge) fn image_auto_source_size(
        &self,
        element: DomHandle,
    ) -> Option<f64> {
        // Layout also asks whether a candidate exists. It owns the style system
        // and layout state then, so neither source of width can be sampled.
        if self.layout_pass_active.get() {
            return None;
        }
        self.published_image_width(element).or_else(|| {
            crate::native_bridge::element::ComputedStyleRead::new(self, element)
                .image_auto_source_size()
        })
    }

    pub(in crate::native_bridge) fn published_image_width(
        &self,
        element: DomHandle,
    ) -> Option<f64> {
        let document = self.layout_document_for_source(element)?;
        self.with_latest_layout_tree_for_document(document, |tree| {
            let (_, image) = tree.principal_box_for_source(element)?;
            let width = image.content_box.width / image.effective_zoom;
            width.is_finite().then_some(f64::from(width))
        })?
    }

    pub(in crate::native_bridge) fn image_selection(
        &self,
        element: DomHandle,
    ) -> Option<(&ImageRequestKey, f64)> {
        let (identity, density) = self.image_resources.selection(element)?;
        (self.dom_host().owner_document_handle(element) == Some(identity.document_handle)
            && self.document_task_owner_is_current(identity.document_owner))
        .then_some((&identity.request_key, density))
    }

    pub(in crate::native_bridge) fn update_image_density(
        &mut self,
        element: DomHandle,
        density: f64,
    ) {
        self.with_image_layout_input_change(element, |host| {
            host.image_resources.set_density(element, density);
        });
    }

    pub(crate) fn pending_image_request_matches_selection(&self, element: DomHandle) -> bool {
        let Some(pending) = self.pending_image_load_event(element) else {
            return false;
        };
        if pending.terminal_source().is_some()
            || !self.pending_image_load_event_is_current(element, pending)
        {
            return false;
        }
        let Some((identity, density)) = self.image_resources.selection(element) else {
            return false;
        };
        identity.sequence == pending.id()
            && crate::native_bridge::element::image_selected_request_key(self, element)
                .is_some_and(|selected| identity.request_key.matches_at_density(&selected, density))
    }

    pub(in crate::native_bridge) fn reset_image_resource(&mut self, element: DomHandle) {
        self.with_image_layout_input_change(element, |host| {
            let has_candidate =
                crate::native_bridge::element::image_selected_request_key(host, element).is_some();
            if has_candidate && host.dom_host().is_html_element_named(element, "img") {
                host.image_resources.retire_request(element);
            } else {
                host.image_resources.retire_element(element);
            }
            if let Some(image) = host
                .dom_host_mut()
                .node_mut(element)
                .and_then(|node| node.data_mut().as_element_mut())
            {
                image.note_image_source_selection(has_candidate);
                let _ = image.set_image_load_dispatched(false);
            }
        });
    }

    pub(crate) fn retire_image_resource_for_element(&mut self, element: DomHandle) -> bool {
        self.with_image_layout_input_change(element, |host| {
            host.image_resources.retire_element(element)
        })
    }

    pub(super) fn accept_image_layout(
        &self,
        document: DomHandle,
        tree: &moli_layout::FrozenLayoutTree<DomHandle>,
    ) {
        self.image_resources
            .accept_layout(document, tree.image_box_sources(), |root| {
                tree.pending_svg_viewport(root).is_some() && tree.svg_layout_result(root).is_none()
            });
    }

    pub(crate) fn discard_removed_image_displays(
        &self,
        dom: &crate::dom::native::DomHost,
        effects: &crate::dom::native::DomMutationEffects,
    ) {
        self.image_resources.discard_removed_displays(dom, effects);
    }

    pub(crate) fn retire_image_resources_for_document(&mut self, document: DomHandle) -> usize {
        let removed = self.image_resources.retire_document(document);
        if removed > 0 {
            self.note_realtime_document_layout_input_change(document);
        }
        removed
            + self.image_resources.css.retire_document(document)
            + self.image_resources.scanned.retire_document(document)
    }

    pub(crate) fn admit_scanned_image_preload(
        &mut self,
        request_key: ImageRequestKey,
    ) -> ScannedImagePreloadAdmission {
        let Some(document_owner) = self.current_main_document_task_owner() else {
            return ScannedImagePreloadAdmission::Untracked;
        };
        self.image_resources
            .scanned
            .admit(self.document_handle(), document_owner, request_key)
    }

    pub(crate) fn claim_scanned_image_preload_for_element(
        &mut self,
        element: DomHandle,
    ) -> Option<SharedScannedImagePreloadLoad> {
        self.image_resources.claim_scanned_preload(element)
    }

    #[cfg(feature = "molio")]
    pub(crate) fn ready_image_download(
        &self,
        element: DomHandle,
        key: &ImageRequestKey,
    ) -> Option<std::sync::Arc<crate::runtime::RendererPendingDownloadResponse>> {
        let (request, density) = self.image_selection(element)?;
        if !request.matches_at_density(key, density) {
            return None;
        }
        let resource = self.image_resources.ready(element)?;
        resource.render_source()?;
        resource.descriptor.download.clone()
    }

    pub(crate) fn ready_image_for_layout(
        &self,
        element: DomHandle,
    ) -> Option<moli_layout::LayoutImageResource> {
        self.image_resources.ready_for_layout(element)
    }

    pub(crate) fn css_image_paint_snapshot(&self) -> CssImagePaintSnapshot {
        self.image_resources
            .css
            .paint_snapshot(DocumentRuntime::css_image_fetch_enabled(self))
    }

    /// Chromium updates the styles between `DOMContentLoaded` and its check for
    /// `load`. The images of the elements that are rendered by then hold `load`
    /// back. While a stylesheet that the parser found is pending, there are none
    /// yet. `request_css_images_at_turn_end` asks again when a script removes it.
    pub(crate) fn css_images_before_load(
        &self,
        document: DomHandle,
    ) -> Vec<moli_layout::LayoutCssImageReference<DomHandle>> {
        if !self.layout_policy().is_realtime()
            || !DocumentRuntime::css_image_fetch_enabled(self)
            || unsafe { &*self.document_runtime }.has_pending_render_blocking_stylesheet(document)
        {
            return Vec::new();
        }

        crate::layout_renderer::rendered_css_images(self, document).unwrap_or_else(|error| {
            tracing::debug!(%error, "no layout to select the CSS images before load");
            Vec::new()
        })
    }

    /// `load` of this document can come next, and its CSS images hold `load`
    /// back. The rest of the turn and its microtasks can still show or hide
    /// elements, or replace the document.
    pub(super) fn request_css_images_at_turn_end(&mut self, owner: FrameDocumentTaskOwner) {
        if !self.documents_before_load.contains(&owner) {
            self.documents_before_load.push(owner);
        }
    }

    pub(crate) fn take_documents_before_load(&mut self) -> Vec<DomHandle> {
        std::mem::take(&mut self.documents_before_load)
            .into_iter()
            .filter_map(|owner| self.document_handle_of_task_owner(owner))
            .collect()
    }

    /// Until when a capture can wait for CSS images whose data has arrived, but
    /// which no paint can use yet. Captures wait `longest_wait` for each image.
    /// The decode of a replaced Document never completes, so it does not count.
    pub(crate) fn css_image_decode_wait_end(
        &self,
        now: std::time::Instant,
        longest_wait: std::time::Duration,
    ) -> Option<std::time::Instant> {
        self.image_resources
            .css
            .decode_wait_end(now, longest_wait, |owner| {
                self.document_task_owner_is_current(owner)
            })
    }

    #[cfg(test)]
    pub(crate) fn css_image_resource_observability_for_test(
        &self,
    ) -> (usize, usize, usize, usize, Vec<String>) {
        self.image_resources.css.observability_for_test()
    }

    pub(crate) fn admit_stylesheet_css_image(
        &mut self,
        binding: crate::frame_owner_model::StylesheetSubresourceLoadDelayBinding,
        resolved_url: String,
    ) -> CssImageResourceAdmission {
        let document_handle = match binding.child_handle() {
            None if self.main_document_task_owner_is_current(binding.owner()) => {
                self.document_handle()
            }
            Some(child_handle) => {
                let Some(snapshot) = self.frame_owner_current_child_snapshot(child_handle) else {
                    return CssImageResourceAdmission::Untracked;
                };
                let owner = binding.owner();
                if snapshot.scheduler_lane_id != owner.scheduler_lane_id
                    || snapshot.local_window_id != owner.local_window_id
                    || snapshot.document_id != owner.document_id
                {
                    return CssImageResourceAdmission::Untracked;
                }
                snapshot.document_handle
            }
            None => return CssImageResourceAdmission::Untracked,
        };
        self.image_resources
            .css
            .admit(document_handle, binding.owner(), resolved_url)
    }

    pub(crate) fn stylesheet_css_image_is_current(
        &self,
        document_handle: DomHandle,
        resolved_url: &str,
    ) -> bool {
        let owner = if document_handle == self.document_handle() {
            self.current_main_document_task_owner()
        } else {
            self.child_browsing_context_host_for_document_handle(document_handle)
                .and_then(|child_handle| self.frame_owner_current_child_snapshot(child_handle))
                .filter(|snapshot| snapshot.document_handle == document_handle)
                .map(|snapshot| {
                    FrameDocumentTaskOwner::new(
                        snapshot.scheduler_lane_id,
                        snapshot.local_window_id,
                        snapshot.document_id,
                    )
                })
        };
        owner.is_some_and(|owner| {
            self.image_resources
                .css
                .contains_current(document_handle, owner, resolved_url)
        })
    }

    pub(crate) fn complete_stylesheet_css_image_response(
        &mut self,
        identity: &CssImageResourceRequestIdentity,
        descriptor: Option<ImageResponseDescriptor>,
        encoded: EncodedImage,
    ) -> bool {
        let Some(descriptor) = descriptor else {
            return self.image_resources.css.fail(identity);
        };
        if !self
            .image_resources
            .css
            .mark_decode_queued(identity, descriptor.clone())
        {
            return false;
        }
        let encoded_len = encoded.payload.len();
        let submission = self
            .document_resource_loader_for_owner(identity.document_owner)
            .map(|loader| loader.task_runner())
            .ok_or(decode::ImageDecodeQueueError::MissingTaskRunner)
            .and_then(|runner| {
                let sender = self.resource_completion_sender();
                let identity = identity.clone();
                self.image_resources.decode.submit_resource(
                    runner,
                    descriptor,
                    encoded,
                    move |result| {
                        let _ = sender
                            .send_css_image_decode(CssImageDecodeCompletion { identity, result });
                    },
                )
            });
        if submission.is_ok() {
            tracing::debug!(
                document = identity.document_handle.index(),
                request_id = identity.request_id,
                encoded_bytes = encoded_len,
                "queued bounded CSS image resource decode"
            );
            return true;
        }
        tracing::debug!(
            document = identity.document_handle.index(),
            request_id = identity.request_id,
            error = ?submission.expect_err("checked failed CSS image decode submission"),
            "CSS image decode queue rejected the resource"
        );
        self.image_resources.css.fail(identity)
    }

    pub(crate) fn apply_css_image_decode(&mut self, completion: CssImageDecodeCompletion) -> bool {
        let CssImageDecodeCompletion { identity, result } = completion;
        match result {
            decode::ImageDecodeResult::Ready(ready) => {
                self.image_resources.css.complete_decode(&identity, ready)
            }
            decode::ImageDecodeResult::Failed(error) => {
                tracing::debug!(
                    document = identity.document_handle.index(),
                    request_id = identity.request_id,
                    %error,
                    "CSS image resource decode failed"
                );
                self.image_resources.css.fail(&identity)
            }
        }
    }

    pub(crate) fn fail_stylesheet_css_image(
        &mut self,
        identity: &CssImageResourceRequestIdentity,
    ) -> bool {
        self.image_resources.css.fail(identity)
    }

    pub(crate) fn image_resource_is_ready(&self, element: DomHandle) -> bool {
        self.image_resources.is_ready(element)
    }

    pub(super) fn image_decode_target(&self, element: DomHandle) -> Option<ImageDecodeTarget> {
        let (identity, resource) = self.image_resources.ready_request(element)?;
        if matches!(
            resource.descriptor.decode_metadata,
            ImageDecodeMetadata::Svg(_)
        ) {
            return Some(ImageDecodeTarget::Vector);
        }
        let crate::resource::ImageSource::Raster(source) = resource.decode_source()?.as_ref()
        else {
            return None;
        };
        Some(ImageDecodeTarget::Raster(identity.sequence, source.clone()))
    }

    pub(super) fn submit_decode_promise(
        &self,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
        id: super::ImageDecodeRequestId,
        source: std::sync::Arc<crate::resource::raster_cache::RasterSource>,
    ) -> bool {
        let Some(sender) = self.page_dom_manipulation_sender().cloned() else {
            return false;
        };
        let Some(loader) = self.document_resource_loader_for_owner(owner) else {
            return false;
        };
        source.request_pixels(loader.task_runner(), move |ready| {
            let _ = sender.send_image_decode_ready(id, ready);
        })
    }

    pub(in crate::native_bridge) fn image_resource_failed(&self, element: DomHandle) -> bool {
        // A policy-skipped load has no resource slot, even after its load event.
        self.image_resources.potential_availability(element) == Some(false)
    }

    pub(crate) fn canvas_image_source(
        &self,
        element: DomHandle,
        origin: &moli_url::WebOrigin,
    ) -> Option<state::CanvasImageSource> {
        self.image_resources.canvas_image_source(element, origin)
    }

    /// Parser-created images can reach layout before the loader runs. A later
    /// reselection still counts even if it removed the last source entirely.
    pub(crate) fn image_source_selection_started(&self, handle: DomHandle) -> bool {
        let host = self.dom_host();
        host.element(handle).is_some_and(|image| {
            image.image_source_selection_started() || self.image_has_source_inputs(handle, image)
        })
    }

    fn image_has_source_inputs(
        &self,
        handle: DomHandle,
        image: &crate::dom::native::Element,
    ) -> bool {
        image.has_attribute_ns("", "src")
            || image.has_attribute_ns("", "srcset")
            || image.has_attribute_ns("", "sizes")
            || self
                .dom_host()
                .parent_node(handle)
                .is_some_and(|parent| self.dom_host().is_html_element_named(parent, "picture"))
    }

    /// Only consulted for an unavailable image. A failed request and a
    /// selection with no candidates both replace the initial placeholder.
    pub(crate) fn image_uses_fallback(&self, handle: DomHandle) -> bool {
        self.image_resources
            .potential_availability(handle)
            .map_or_else(
                || {
                    self.dom_host().element(handle).is_some_and(|image| {
                        image.image_fallback() || self.image_has_source_inputs(handle, image)
                    })
                },
                |available| !available,
            )
    }

    pub(crate) fn image_resource_is_potentially_available(&self, element: DomHandle) -> bool {
        self.image_resources
            .potential_availability(element)
            .unwrap_or_else(|| {
                // The parser and deferred image loader may have selected a
                // source before installing its resource slot.
                crate::native_bridge::element::image_selected_request_key(self, element).is_some()
            })
    }

    pub(crate) fn has_ready_image_request(
        &self,
        document: DomHandle,
        request_key: &ImageRequestKey,
    ) -> bool {
        self.image_resources
            .has_ready_request(document, request_key)
    }

    pub(crate) fn image_resource_intrinsic_dimensions(
        &self,
        element: DomHandle,
    ) -> Option<(u32, u32)> {
        self.image_resources.natural_dimensions(element)
    }

    pub(crate) fn image_resource_intrinsic_size(&self, element: DomHandle) -> Option<(f32, f32)> {
        self.image_resources.intrinsic_dimensions(element)
    }

    pub(crate) fn image_replaced_metrics(
        &self,
        element: DomHandle,
    ) -> moli_layout::ReplacedMetrics {
        self.image_resources
            .layout_size(element)
            .map(state::LayoutImageSize::replaced_metrics)
            .unwrap_or_default()
    }

    pub(in crate::native_bridge) fn publish_pending_image_layout_size(
        &mut self,
        element: DomHandle,
        sequence: super::ImageLoadEventId,
    ) {
        if let Some(pending) = self.pending_image_load_event(element)
            && pending.id() == sequence
            && self.pending_image_load_event_is_current(element, pending)
        {
            self.with_image_layout_input_change(element, |host| {
                host.image_resources.publish_layout_size(element, sequence);
            });
        }
    }

    pub(crate) fn complete_pending_image_load_local_result_if_matches(
        &mut self,
        element: DomHandle,
        sequence: super::ImageLoadEventId,
        response: Option<(ImageResponseDescriptor, EncodedImage)>,
    ) -> ImageResponseCompletion {
        self.complete_pending_image_result_if_matches(
            element,
            sequence,
            None,
            super::PendingImageLoadTerminalSource::Local,
            response,
        )
    }

    pub(crate) fn complete_pending_image_load_network_result_if_matches(
        &mut self,
        element: DomHandle,
        sequence: super::ImageLoadEventId,
        internal_id: u64,
        response: Option<(ImageResponseDescriptor, EncodedImage)>,
    ) -> ImageResponseCompletion {
        self.complete_pending_image_result_if_matches(
            element,
            sequence,
            Some(internal_id),
            super::PendingImageLoadTerminalSource::Network,
            response,
        )
    }

    fn complete_pending_image_result_if_matches(
        &mut self,
        element: DomHandle,
        sequence: super::ImageLoadEventId,
        internal_id: Option<u64>,
        source: super::PendingImageLoadTerminalSource,
        response: Option<(ImageResponseDescriptor, EncodedImage)>,
    ) -> ImageResponseCompletion {
        self.with_image_layout_input_change(element, |host| {
            host.apply_pending_image_result_if_matches(
                element,
                sequence,
                internal_id,
                source,
                response,
            )
        })
    }

    fn apply_pending_image_result_if_matches(
        &mut self,
        element: DomHandle,
        sequence: super::ImageLoadEventId,
        internal_id: Option<u64>,
        source: super::PendingImageLoadTerminalSource,
        response: Option<(ImageResponseDescriptor, EncodedImage)>,
    ) -> ImageResponseCompletion {
        let Some(pending) = self.pending_image_load_event(element) else {
            return ImageResponseCompletion::Ignored;
        };
        let expected_state = internal_id.map_or(
            super::PendingImageLoadNetworkState::Unbound,
            super::PendingImageLoadNetworkState::Pending,
        );
        if pending.id() != sequence
            || pending.network_state != expected_state
            || !self.pending_image_load_event_is_current(element, pending)
        {
            tracing::debug!(
                image = element.index(),
                sequence = sequence.get(),
                ?internal_id,
                "ignored stale image load result before decode admission"
            );
            return ImageResponseCompletion::Ignored;
        }
        let identity = self.image_resources.identity(element).cloned();
        if identity.as_ref().is_some_and(|identity| {
            identity.sequence != sequence
                || identity.document_handle != pending.owner_document_handle()
                || identity.document_owner != pending.document_task_owner()
        }) {
            return ImageResponseCompletion::Ignored;
        }
        let Some((identity, (descriptor, encoded))) = identity.as_ref().zip(response) else {
            if let Some(identity) = &identity {
                let _ = self.image_resources.fail(identity);
            }
            let Some(pending) = self.pending_image_load_event_mut(element) else {
                return ImageResponseCompletion::Ignored;
            };
            pending.network_state = super::PendingImageLoadNetworkState::Failed(source);
            return ImageResponseCompletion::Accepted {
                followup: super::image_loads::pending_image_load_terminal_followup(pending),
            };
        };
        let loader =
            self.document_resource_loader_for_dispatch_scope(pending.target().dispatch_scope());
        let renderable = self.layout_policy().uses_real_layout()
            && loader.as_ref().is_some_and(|loader| {
                loader
                    .request_client()
                    .optional_resource_fetch_enabled(crate::types::SubresourceResourceType::Image)
            });
        let ready = if renderable {
            self.image_resources
                .complete_claimed_preload(identity, &descriptor, &encoded)
        } else {
            self.image_resources
                .try_complete_metadata(identity, &descriptor, &encoded)
        };
        if ready {
            let Some(pending) = self.pending_image_load_event_mut(element) else {
                return ImageResponseCompletion::Ignored;
            };
            pending.network_state = super::PendingImageLoadNetworkState::Ready(source);
            return ImageResponseCompletion::Accepted {
                followup: super::image_loads::pending_image_load_terminal_followup(pending),
            };
        }
        let Some(inbox) =
            self.image_resources
                .mark_decode_queued(identity, descriptor.clone(), renderable)
        else {
            return ImageResponseCompletion::Ignored;
        };
        let encoded_len = encoded.payload.len();
        let submission = loader
            .map(|loader| loader.task_runner())
            .ok_or(decode::ImageDecodeQueueError::MissingTaskRunner)
            .and_then(|runner| {
                self.image_resources.decode.submit(
                    runner,
                    self.page_image_load_event_sender(),
                    identity.clone(),
                    pending.target(),
                    (descriptor, encoded),
                    inbox,
                )
            });
        if submission.is_ok() {
            let Some(pending) = self.pending_image_load_event_mut(element) else {
                return ImageResponseCompletion::Ignored;
            };
            pending.network_state = super::PendingImageLoadNetworkState::DecodeQueued(source);
            tracing::debug!(
                image = element.index(),
                sequence = sequence.get(),
                encoded_bytes = encoded_len,
                "queued bounded image resource decode"
            );
            // A local response can arrive inside the src setter. Wait for
            // the image update microtask before exposing those dimensions
            // to script. Parser and network responses can use them now.
            if source == super::PendingImageLoadTerminalSource::Local
                && pending.request_initiator_type()
                    == crate::types::SubresourceRequestInitiatorType::Script
            {
                return ImageResponseCompletion::AwaitingImageUpdate;
            }
            self.image_resources.publish_layout_size(element, sequence);
            return ImageResponseCompletion::Accepted { followup: None };
        }
        tracing::debug!(
            image = element.index(),
            sequence = sequence.get(),
            error = ?submission.expect_err("checked failed image decode submission"),
            "image decode queue rejected the resource"
        );
        let _ = self.image_resources.fail(identity);
        let Some(pending) = self.pending_image_load_event_mut(element) else {
            return ImageResponseCompletion::Ignored;
        };
        pending.network_state = super::PendingImageLoadNetworkState::Failed(source);
        ImageResponseCompletion::Accepted {
            followup: super::image_loads::pending_image_load_terminal_followup(pending),
        }
    }

    pub(crate) fn image_decode_completion_kind(
        &self,
        task_id: RendererPageImageLoadEventTaskId,
        target: super::WindowDocumentTaskTarget,
    ) -> Option<RendererPageImageLoadEventKind> {
        let pending = self.pending_image_load_event_task(task_id)?;
        if !matches!(
            pending.network_state,
            super::PendingImageLoadNetworkState::DecodeQueued(_)
        ) {
            return None;
        }
        if pending.target() != target {
            return None;
        }
        self.image_resources
            .decode_inbox(task_id.element(), task_id.sequence())?
            .lock()
            .as_ref()
            .map(decode::DecodeMessage::kind)
    }

    pub(crate) fn discard_image_decode_completion(
        &mut self,
        task_id: RendererPageImageLoadEventTaskId,
    ) {
        if let Some(inbox) = self
            .image_resources
            .decode_inbox(task_id.element(), task_id.sequence())
        {
            inbox.lock().take();
        }
    }

    pub(crate) fn commit_image_decode_completion_if_current(
        &mut self,
        task_id: RendererPageImageLoadEventTaskId,
        target: super::WindowDocumentTaskTarget,
        kind: RendererPageImageLoadEventKind,
    ) -> bool {
        self.with_image_layout_input_change(task_id.element(), |host| {
            host.apply_image_decode_completion_if_current(task_id, target, kind)
        })
    }

    fn apply_image_decode_completion_if_current(
        &mut self,
        task_id: RendererPageImageLoadEventTaskId,
        target: super::WindowDocumentTaskTarget,
        kind: RendererPageImageLoadEventKind,
    ) -> bool {
        let Some(pending) = self.pending_image_load_event_task(task_id) else {
            return false;
        };
        let super::PendingImageLoadNetworkState::DecodeQueued(source) = pending.network_state
        else {
            return false;
        };
        if pending.target() != target {
            return false;
        }
        let Some(identity) = self.image_resources.identity(task_id.element()).cloned() else {
            return false;
        };
        if identity.sequence != task_id.sequence()
            || identity.document_handle != pending.owner_document_handle()
            || identity.document_owner != pending.document_task_owner()
        {
            return false;
        }
        if kind == RendererPageImageLoadEventKind::SvgDecodeBudget {
            return self
                .image_resources
                .service_svg_budget_request(&identity, || {
                    self.document_layout_state
                        .borrow_mut()
                        .latest_layout
                        .discard_image_paint();
                });
        }
        let Some(inbox) = self
            .image_resources
            .decode_inbox(identity.element, identity.sequence)
        else {
            return false;
        };
        let Some(decode::DecodeMessage::Complete { result, .. }) =
            inbox.lock().take_if(|message| message.kind() == kind)
        else {
            return false;
        };
        let successful = match result {
            decode::ImageDecodeResult::Ready(ready) => {
                self.image_resources.complete_decode(&identity, ready)
            }
            decode::ImageDecodeResult::Failed(error) => {
                tracing::debug!(
                    image = identity.element.index(),
                    sequence = identity.sequence.get(),
                    %error,
                    "image resource decode failed"
                );
                let _ = self.image_resources.fail(&identity);
                false
            }
        };
        let Some(pending) = self.pending_image_load_event_mut(task_id.element()) else {
            return false;
        };
        if pending.id != task_id.sequence() {
            return false;
        }
        pending.network_state = if successful {
            super::PendingImageLoadNetworkState::Ready(source)
        } else {
            super::PendingImageLoadNetworkState::Failed(source)
        };
        pending.terminal_followup_queued = true;
        true
    }
}
