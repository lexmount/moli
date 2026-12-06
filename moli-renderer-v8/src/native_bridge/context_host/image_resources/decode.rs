use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

use parking_lot::Mutex;
use tokio::sync::OwnedSemaphorePermit;

use super::{ImageDecodeMetadata, ImageResourceRequestIdentity, ImageResponseDescriptor};
use crate::{
    native_bridge::WindowDocumentTaskTarget,
    network::RendererResourceTaskRunner,
    page_task_queue::{
        RendererPageImageLoadEventKind, RendererPageImageLoadEventSender,
        RendererPageImageLoadEventTaskId,
    },
    resource::{
        EncodedImage, ImageSource, SharedImageDecode,
        image_budget::{
            IMAGE_DECODE_SLOTS, ImageDecodedBytesPermit, ImageQueuedBytesPermit,
            ImageResourceBudgetError, SharedImageResourceBudget,
        },
        raster_cache::{RasterCache, RasterSource},
    },
};

#[derive(Clone)]
pub(super) struct ImageDecodeCoordinator {
    inner: Arc<ImageDecodeCoordinatorInner>,
}

struct ImageDecodeCoordinatorInner {
    cache: Arc<RasterCache>,
    inputs: Mutex<VecDeque<SvgInput>>,
}

// Independent responses still go through Fetch and retain independent
// permissions and density. Only the immutable decode is shared.
struct SvgInput {
    digest: [u8; 32],
    svg_base_url: Option<Arc<url::Url>>,
    shared: SharedImageDecode,
}

/// One outstanding message per HTML request. The slot is the only owner.
/// Replacing the request drops a queued result or cancels an outstanding
/// reservation, even when the worker is still running.
pub(super) type DecodeInbox = Mutex<Option<DecodeMessage>>;

pub(super) enum DecodeMessage {
    ReserveSvg(SvgDecodeBudgetRequest),
    Complete {
        result: ImageDecodeResult,
        _permit: OwnedSemaphorePermit,
    },
}

impl DecodeMessage {
    pub(super) fn kind(&self) -> RendererPageImageLoadEventKind {
        match self {
            Self::ReserveSvg(_) => RendererPageImageLoadEventKind::SvgDecodeBudget,
            Self::Complete {
                result: ImageDecodeResult::Ready(_),
                ..
            } => RendererPageImageLoadEventKind::Load,
            Self::Complete {
                result: ImageDecodeResult::Failed(_),
                ..
            } => RendererPageImageLoadEventKind::Error,
        }
    }
}

pub(super) struct SvgDecodeBudgetRequest {
    pub(super) bytes: usize,
    pub(super) reply:
        tokio::sync::oneshot::Sender<Result<ImageDecodedBytesPermit, ImageResourceBudgetError>>,
}

impl SvgDecodeBudgetRequest {
    pub(super) fn fulfill(self, budget: &RasterCache, reclaim: impl FnOnce()) {
        if self.reply.is_closed() {
            return;
        }
        // Another consumer may have released its permit on the way here.
        let result = budget.reserve(self.bytes).or_else(|_| {
            reclaim();
            budget.reserve(self.bytes)
        });
        let _ = self.reply.send(result);
    }
}

#[derive(Clone)]
struct DecodeRoute {
    require_pixels: bool,
    inbox: Weak<DecodeInbox>,
    sender: RendererPageImageLoadEventSender,
    target: WindowDocumentTaskTarget,
    task_id: RendererPageImageLoadEventTaskId,
}

impl DecodeRoute {
    fn post(&self, message: DecodeMessage) {
        let Some(inbox) = self.inbox.upgrade() else {
            return;
        };
        let kind = message.kind();
        let previous = inbox.lock().replace(message);
        debug_assert!(previous.is_none());
        if self.sender.send(self.target, self.task_id, kind).is_err() {
            inbox.lock().take();
        }
    }

    async fn request(
        &self,
        bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        let (reply, result) = tokio::sync::oneshot::channel();
        self.post(DecodeMessage::ReserveSvg(SvgDecodeBudgetRequest {
            bytes,
            reply,
        }));
        result
            .await
            .unwrap_or(Err(ImageResourceBudgetError::DecodedByteLimit))
    }
}

impl Default for ImageDecodeCoordinator {
    fn default() -> Self {
        Self::with_cache(RasterCache::new(SharedImageResourceBudget::default()))
    }
}

impl ImageDecodeCoordinator {
    fn with_cache(cache: Arc<RasterCache>) -> Self {
        Self {
            inner: Arc::new(ImageDecodeCoordinatorInner {
                cache,
                inputs: Mutex::default(),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ImageDecodeQueueError {
    MissingTaskRunner,
    QueueByteLimit,
}

pub(super) enum ImageDecodeResult {
    Ready(Arc<ImageSource>),
    Failed(String),
}

impl ImageDecodeCoordinator {
    pub(super) fn budget(&self) -> &SharedImageResourceBudget {
        &self.cache().budget
    }

    pub(super) fn cache(&self) -> &Arc<RasterCache> {
        &self.inner.cache
    }

    // Metadata-only loads keep the accepted response. Canvas can demand
    // pixels synchronously, including after a Blob URL has been revoked.
    pub(super) fn svg_source_for_pixels(
        &self,
        descriptor: &ImageResponseDescriptor,
        encoded: &moli_parkable_image::ParkableImage,
    ) -> Result<Arc<ImageSource>, String> {
        let _queued = self.svg_input_permit(None, encoded.len())?;
        let snapshot = encoded
            .decode_snapshot()
            .map_err(|error| error.to_string())?;
        let base_url = descriptor.svg_base_url.clone();
        let base = base_url
            .as_deref()
            .cloned()
            .unwrap_or_else(|| url::Url::parse("about:blank").expect("valid inert SVG base URL"));
        let document = parse_svg(self.cache(), &snapshot, base)?;
        let bytes = document.retained_byte_estimate(snapshot.len());
        let permit = self
            .cache()
            .reserve(bytes)
            .map_err(|error| format!("decoded SVG budget rejected the resource: {error:?}"))?;
        Ok(Arc::new(ImageSource::Svg {
            document: Arc::new(crate::resource::Resident {
                data: document,
                permit,
            }),
            base_url,
        }))
    }

    fn shared_svg(
        &self,
        digest: [u8; 32],
        descriptor: &ImageResponseDescriptor,
    ) -> SharedImageDecode {
        let mut inputs = self.inner.inputs.lock();
        if let Some(input) = inputs
            .iter()
            .find(|input| input.digest == digest && input.svg_base_url == descriptor.svg_base_url)
        {
            return input.shared.clone();
        }
        if inputs.len() == IMAGE_DECODE_SLOTS {
            // Each active input occupies an admitted job. Evict only idle
            // weak result slots, never an in-flight decode.
            if let Some(index) = inputs.iter().position(|input| !input.shared.in_use()) {
                inputs.remove(index);
            } else {
                return SharedImageDecode::default();
            }
        }
        let shared = SharedImageDecode::default();
        inputs.push_back(SvgInput {
            digest,
            svg_base_url: descriptor.svg_base_url.clone(),
            shared: shared.clone(),
        });
        shared
    }

    pub(super) fn submit(
        &self,
        runner: RendererResourceTaskRunner,
        sender: RendererPageImageLoadEventSender,
        identity: ImageResourceRequestIdentity,
        target: WindowDocumentTaskTarget,
        (descriptor, encoded): (ImageResponseDescriptor, EncodedImage),
        inbox: Weak<DecodeInbox>,
    ) -> Result<(), ImageDecodeQueueError> {
        let route = DecodeRoute {
            require_pixels: identity.request_key.navigation_destination().is_some(),
            inbox,
            sender,
            target,
            task_id: RendererPageImageLoadEventTaskId::new(identity.element, identity.sequence),
        };
        self.submit_job(
            runner,
            descriptor,
            encoded,
            Some(route.clone()),
            move |result, permit| {
                let Some(permit) = permit else {
                    return;
                };
                route.post(DecodeMessage::Complete {
                    result,
                    _permit: permit,
                });
            },
        )
    }

    pub(super) fn submit_resource(
        &self,
        runner: RendererResourceTaskRunner,
        descriptor: ImageResponseDescriptor,
        encoded: EncodedImage,
        complete: impl FnOnce(ImageDecodeResult) + Send + 'static,
    ) -> Result<(), ImageDecodeQueueError> {
        self.submit_job(
            runner,
            descriptor,
            encoded,
            None,
            move |result, _job_permit| {
                complete(result);
            },
        )
    }

    fn submit_job(
        &self,
        runner: RendererResourceTaskRunner,
        descriptor: ImageResponseDescriptor,
        encoded: EncodedImage,
        route: Option<DecodeRoute>,
        complete: impl FnOnce(ImageDecodeResult, Option<OwnedSemaphorePermit>) + Send + 'static,
    ) -> Result<(), ImageDecodeQueueError> {
        let waiting_bytes = encoded
            .payload
            .len()
            .saturating_add(size_of::<DecodeMessage>());
        let job = self
            .budget()
            .admit_job(waiting_bytes)
            .map_err(|_| ImageDecodeQueueError::QueueByteLimit)?;
        let coordinator = self.clone();
        runner.spawn(async move {
            // Wait before locking a shared decode or taking a worker. A stale
            // HTML request has no inbox left to receive the result.
            let Some((slot, reservation)) = job.start().await else {
                complete(
                    ImageDecodeResult::Failed("image store dropped".into()),
                    None,
                );
                return;
            };
            if route
                .as_ref()
                .is_some_and(|route| route.inbox.strong_count() == 0)
            {
                return;
            }
            let require_pixels = route.as_ref().is_some_and(|route| route.require_pixels);
            let decode = coordinator.decode(&descriptor, encoded.payload, route, reservation);
            let result = match encoded.image_decode {
                Some(shared) => {
                    shared
                        .get_or_decode(
                            coordinator.budget(),
                            descriptor.decode_metadata,
                            descriptor.svg_base_url.as_deref(),
                            decode,
                        )
                        .await
                }
                None => decode.await,
            };
            let result = match result {
                Ok(ready) => {
                    // Object and embed must select fallback or dispatch error on
                    // corrupt pixel data, including on a shared response hit.
                    if require_pixels
                        && let ImageSource::Raster(source) = ready.as_ref()
                        && !source.warm_pixels().await
                    {
                        ImageDecodeResult::Failed("embedded image could not be decoded".into())
                    } else {
                        ImageDecodeResult::Ready(ready)
                    }
                }
                Err(error) => ImageDecodeResult::Failed(error),
            };
            complete(result, Some(slot));
        });
        Ok(())
    }

    async fn decode(
        &self,
        descriptor: &ImageResponseDescriptor,
        encoded: moli_parkable_image::ParkableImage,
        route: Option<DecodeRoute>,
        reservation: Option<ImageQueuedBytesPermit>,
    ) -> Result<Arc<ImageSource>, String> {
        let cache = self.inner.cache.clone();
        if let ImageDecodeMetadata::Raster(metadata) = descriptor.decode_metadata {
            // The complete response and validated header make this request
            // available. Only parking under memory pressure needs a worker.
            if let Some(source) = RasterSource::try_resident(&cache, &encoded, metadata) {
                return Ok(Arc::new(ImageSource::Raster(source)));
            }
            return self
                .cache()
                .run_blocking(move || {
                    let source = RasterSource::new(cache, encoded, metadata)?;
                    Ok(Arc::new(ImageSource::Raster(source)))
                })
                .await;
        }
        let mut snapshot = None;
        let mut reservation = reservation;
        let digest = match encoded.cached_digest() {
            Some(digest) => digest,
            None => {
                let permit = self.svg_input_permit(reservation.take(), encoded.len())?;
                let input = encoded.clone();
                let (bytes, digest) = cache
                    .run_blocking(move || input.decode_input().map_err(|error| error.to_string()))
                    .await?;
                snapshot = Some(bytes);
                reservation = Some(permit);
                digest
            }
        };
        let shared = self.shared_svg(digest, descriptor);
        let base_url = descriptor.svg_base_url.clone();
        let decode = async move {
            let permit = self.svg_input_permit(reservation, encoded.len())?;
            let base = base_url.as_deref().cloned().unwrap_or_else(|| {
                url::Url::parse("about:blank").expect("valid inert SVG base URL")
            });
            let worker = cache.clone();
            let (document, bytes, admission) = cache
                .run_blocking(move || {
                    let snapshot = match snapshot {
                        Some(snapshot) => snapshot,
                        None => encoded
                            .decode_snapshot()
                            .map_err(|error| error.to_string())?,
                    };
                    let document = parse_svg(&worker, &snapshot, base)?;
                    let bytes = document.retained_byte_estimate(snapshot.len());
                    drop((snapshot, permit));
                    // No parsed tree crosses a task boundary without a charge.
                    let admission = match worker.budget.reserve_decoded(bytes) {
                        Ok(permit) => SvgAdmission::Ready(permit),
                        Err(_) => SvgAdmission::Waiting(
                            worker.budget.reserve_queued(bytes).map_err(|error| {
                                format!("SVG queue budget rejected the resource: {error:?}")
                            })?,
                        ),
                    };
                    Ok((document, bytes, admission))
                })
                .await?;
            let permit = match admission {
                SvgAdmission::Ready(permit) => permit,
                SvgAdmission::Waiting(_queued) => {
                    // Only the page can decide that an HTML replacement is
                    // still current and can release its old display.
                    match (cache.reserve_for_svg(bytes, route.is_none()).await, route) {
                        (Err(ImageResourceBudgetError::DecodedByteLimit), Some(route)) => {
                            route.request(bytes).await
                        }
                        (result, _) => result,
                    }
                    .map_err(|error| {
                        format!("decoded image budget rejected the resource: {error:?}")
                    })?
                }
            };
            Ok(Arc::new(ImageSource::Svg {
                document: Arc::new(crate::resource::Resident {
                    data: document,
                    permit,
                }),
                base_url,
            }))
        };
        shared
            .get_or_decode(
                self.budget(),
                descriptor.decode_metadata,
                descriptor.svg_base_url.as_deref(),
                decode,
            )
            .await
    }

    fn svg_input_permit(
        &self,
        reservation: Option<ImageQueuedBytesPermit>,
        bytes: usize,
    ) -> Result<ImageQueuedBytesPermit, String> {
        match reservation {
            Some(permit) => Ok(permit),
            None => self
                .budget()
                .reserve_queued(bytes)
                .map_err(|error| format!("encoded image budget rejected the resource: {error:?}")),
        }
    }
}

enum SvgAdmission {
    Ready(ImageDecodedBytesPermit),
    Waiting(ImageQueuedBytesPermit),
}

fn parse_svg(
    cache: &Arc<RasterCache>,
    snapshot: &[u8],
    base: url::Url,
) -> Result<moli_svg_dom::SvgImageDocument, String> {
    moli_svg_dom::SvgImageDocument::parse_with_rasters(snapshot, base, &|bytes, metadata| {
        let encoded = moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes);
        RasterSource::new(cache.clone(), encoded, metadata)
            .ok()
            .map(|source| moli_layout::PaintImageResource::Source(source))
    })
    .map_err(|error| error.to_string())
}

#[cfg(test)]
impl crate::native_bridge::PageScriptHost {
    pub(crate) fn set_image_source_limit_for_test(&mut self, limit: usize) {
        let cache = RasterCache::with_source_limit(SharedImageResourceBudget::default(), limit);
        self.image_resources.decode = ImageDecodeCoordinator::with_cache(cache);
    }

    pub(crate) fn image_decode_budget_for_test(&self) -> SharedImageResourceBudget {
        self.image_resources.decode.budget().clone()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use moli_disk_pool::DiskPool;
    use moli_parkable_image::{ParkableImageManager, ParkableImagePolicy};

    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn image_decodes_wait_for_capacity_and_release_waiters_on_teardown() {
        let store = super::super::state::ImageResourceStore::default();
        let coordinator = &store.decode;
        let budget = coordinator.budget().clone();
        let runner = RendererResourceTaskRunner::from_current_tokio().unwrap();
        let pixels = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
        let bytes = moli_image::encode_png(&pixels).unwrap().bytes;
        let descriptor =
            ImageResponseDescriptor::raster(moli_image::probe_raster_image(&bytes).unwrap());
        let manager = ParkableImageManager::new(None, ParkableImagePolicy::default());
        let image = manager.from_frozen_bytes(bytes);
        let mut occupied = (0..IMAGE_DECODE_SLOTS)
            .map(|_| budget.admit_job(0).unwrap())
            .collect::<Vec<_>>();

        let (send_result, mut result) = tokio::sync::oneshot::channel();
        coordinator
            .submit_job(
                runner.clone(),
                descriptor.clone(),
                EncodedImage::uncached(image.clone()),
                None,
                move |decoded, slot| {
                    drop(slot);
                    let _ = send_result.send(decoded);
                },
            )
            .expect("the response can wait for a decode slot");
        assert!(matches!(
            result.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        assert_eq!(
            budget.counters(),
            (
                IMAGE_DECODE_SLOTS,
                image.len() + size_of::<DecodeMessage>(),
                0
            )
        );

        drop(occupied.pop().unwrap());
        let decoded = tokio::time::timeout(Duration::from_secs(5), result)
            .await
            .expect("the waiting decode should take the released slot")
            .unwrap();
        assert!(matches!(decoded, ImageDecodeResult::Ready(_)));
        drop(decoded);
        occupied.push(budget.admit_job(0).unwrap());

        let (send_result, result) = tokio::sync::oneshot::channel();
        coordinator
            .submit_resource(
                runner,
                descriptor,
                EncodedImage::uncached(image),
                move |decoded| {
                    let _ = send_result.send(decoded);
                },
            )
            .unwrap();
        drop(store);
        let cancelled = tokio::time::timeout(Duration::from_secs(5), result)
            .await
            .expect("teardown should settle the waiting preload")
            .unwrap();
        assert!(matches!(cancelled, ImageDecodeResult::Failed(_)));
        assert_eq!(budget.counters(), (IMAGE_DECODE_SLOTS, 0, 0));
        drop(occupied);
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    async fn decoded(
        coordinator: &ImageDecodeCoordinator,
        descriptor: ImageResponseDescriptor,
        encoded: EncodedImage,
    ) -> Arc<ImageSource> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        coordinator
            .submit_resource(
                RendererResourceTaskRunner::from_current_tokio().unwrap(),
                descriptor,
                encoded,
                move |result| {
                    let _ = tx.send(result);
                },
            )
            .unwrap();
        match rx.await.unwrap() {
            ImageDecodeResult::Ready(decoded) => decoded,
            ImageDecodeResult::Failed(message) => panic!("decode failed: {message}"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn image_decode_waits_for_a_slot_during_a_burst() {
        use crate::resource::image_budget::MAX_QUEUED_IMAGE_BYTES;

        let coordinator = ImageDecodeCoordinator::default();
        let budget = coordinator.budget();
        let mut occupied: Vec<_> = (0..IMAGE_DECODE_SLOTS)
            .map(|_| budget.admit_job(1).unwrap())
            .collect();
        let pixels = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
        let bytes = moli_image::encode_png(&pixels).unwrap().bytes;
        let descriptor =
            ImageResponseDescriptor::raster(moli_image::probe_raster_image(&bytes).unwrap());
        let encoded =
            EncodedImage::uncached(ParkableImageManager::default().from_frozen_bytes(bytes));
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        coordinator
            .submit_resource(
                RendererResourceTaskRunner::from_current_tokio().unwrap(),
                descriptor,
                encoded,
                move |result| {
                    let _ = tx.send(result);
                },
            )
            .expect("a full decode queue should still accept within the byte budget");
        tokio::task::yield_now().await;
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        let (active, queued, decoded) = budget.counters();
        assert_eq!((active, decoded), (IMAGE_DECODE_SLOTS, 0));
        assert!(queued > 0);

        // Leave no room for a second reservation of the same encoded input.
        let rest = budget
            .reserve_queued(MAX_QUEUED_IMAGE_BYTES - queued)
            .unwrap();
        // Publishing a resident raster must also progress when every
        // blocking worker is busy.
        let _workers = coordinator.cache().hold_workers().await;
        drop(occupied.pop());
        let result = tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("one free slot should let the queued request finish")
            .unwrap();
        assert!(matches!(result, ImageDecodeResult::Ready(_)));
        drop((occupied, rest, result));
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    #[tokio::test]
    async fn identical_independent_responses_share_only_the_decode_and_charge_surviving_pixels() {
        use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;
        let pixels = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
        let bytes = moli_image::encode_png(&pixels).unwrap().bytes;
        let descriptor =
            ImageResponseDescriptor::raster(moli_image::probe_raster_image(&bytes).unwrap());
        let manager = ParkableImageManager::default();
        let fresh = || EncodedImage::uncached(manager.from_frozen_bytes(bytes.clone()));
        let coordinator = ImageDecodeCoordinator::default();
        let (a, b) = tokio::join!(
            decoded(&coordinator, descriptor.clone(), fresh()),
            decoded(&coordinator, descriptor, fresh()),
        );
        assert!(!Arc::ptr_eq(&a, &b));
        assert_eq!(coordinator.budget().raster_stats(), (0, 0, 0));
        let ImageSource::Raster(second) = b.as_ref() else {
            panic!("expected raster")
        };
        let ImageSource::Raster(source) = a.as_ref() else {
            panic!("expected raster")
        };
        let projection = moli_layout::PaintImageSource::pixels(source.as_ref())
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(
            &projection,
            &moli_layout::PaintImageSource::pixels(second.as_ref())
                .unwrap()
                .unwrap()
        ));
        drop((a, b));
        let budget = coordinator.budget();
        assert_eq!(budget.counters().2, 4);
        assert!(
            budget
                .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES)
                .is_err()
        );
        drop(projection);
        let full = budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES)
            .unwrap();
        drop(full);
        assert_eq!(budget.counters().2, 0);
    }

    #[tokio::test]
    async fn concurrent_consumers_share_one_decode_and_release_the_charge_together() {
        let pixels = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
        let bytes = moli_image::encode_png(&pixels).unwrap().bytes;
        let descriptor =
            ImageResponseDescriptor::raster(moli_image::probe_raster_image(&bytes).unwrap());
        let manager = ParkableImageManager::default();
        let encoded = EncodedImage {
            payload: manager.from_frozen_bytes(bytes),
            image_decode: Some(Default::default()),
        };
        let coordinator = ImageDecodeCoordinator::default();
        let (a, b) = tokio::join!(
            decoded(&coordinator, descriptor.clone(), encoded.clone()),
            decoded(&coordinator, descriptor.clone(), encoded.clone())
        );
        let full = coordinator
            .budget()
            .reserve_queued(crate::resource::image_budget::MAX_QUEUED_IMAGE_BYTES)
            .unwrap();
        let reused = decoded(&coordinator, descriptor.clone(), encoded.clone()).await;
        assert!(Arc::ptr_eq(&a, &reused));
        drop((full, reused));
        assert!(Arc::ptr_eq(&a, &b));
        let warm = |response: &ImageSource| {
            let ImageSource::Raster(source) = response else {
                panic!("expected raster")
            };
            moli_layout::PaintImageSource::pixels(source.as_ref())
                .unwrap()
                .unwrap();
        };
        assert_eq!(coordinator.budget().counters().2, 0);
        warm(&a);
        warm(&b);
        assert_eq!(coordinator.budget().counters().2, 4);
        assert_eq!(coordinator.budget().raster_stats(), (1, 4, 4));
        drop(a);
        assert_eq!(coordinator.budget().counters().2, 4);
        let weak = Arc::downgrade(&b);
        drop(b);
        assert!(weak.upgrade().is_none());
        assert_eq!(coordinator.budget().counters().2, 0);
        let fresh = decoded(&coordinator, descriptor.clone(), encoded.clone()).await;
        warm(&fresh);
        assert_eq!(coordinator.budget().counters().2, 4);
        let other = ImageDecodeCoordinator::default();
        let separate = decoded(&other, descriptor, encoded).await;
        assert!(!Arc::ptr_eq(&fresh, &separate));
        warm(&separate);
        assert_eq!(other.budget().counters().2, 4);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn repeated_pixel_requests_share_one_job_even_when_the_source_retires() {
        let coordinator = ImageDecodeCoordinator::default();
        let runner = RendererResourceTaskRunner::from_current_tokio().unwrap();
        for retired in [false, true] {
            let pixel = moli_image::RgbaImage::try_new(1, 1, vec![127; 4]).unwrap();
            let bytes = moli_image::encode_png(&pixel).unwrap().bytes;
            let metadata = moli_image::probe_raster_image(&bytes).unwrap();
            let source = RasterSource::new(
                coordinator.cache().clone(),
                ParkableImageManager::default().from_frozen_bytes(bytes),
                metadata,
            )
            .unwrap();
            let mut replies = Vec::new();
            for _ in 0..IMAGE_DECODE_SLOTS * 2 {
                let (send, receive) = tokio::sync::oneshot::channel();
                assert!(source.request_pixels(runner.clone(), move |ok| send.send(ok).unwrap()));
                replies.push(receive);
            }
            assert_eq!(coordinator.budget().counters(), (1, 0, 0));
            let _live = (!retired).then_some(source);
            for reply in replies {
                assert_eq!(reply.await.unwrap(), !retired);
            }
        }
        assert_eq!(coordinator.budget().raster_stats().0, 1);
    }

    #[tokio::test]
    async fn concurrent_decode_promises_share_one_surface_budget_and_hits_skip_the_queue() {
        use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;
        let coordinator = ImageDecodeCoordinator::default();
        const SIZE: usize = 256 * 256 * 4;
        let _pressure = coordinator
            .budget()
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - SIZE)
            .unwrap();
        let manager = ParkableImageManager::default();
        let runner = RendererResourceTaskRunner::from_current_tokio().unwrap();
        let mut sources = Vec::new();
        let mut completions = Vec::new();
        for red in 1..=4 {
            let pixels = moli_image::RgbaImage::try_new(256, 256, vec![red; SIZE]).unwrap();
            let png = moli_image::encode_png(&pixels).unwrap().bytes;
            let metadata = moli_image::probe_raster_image(&png).unwrap();
            let source = RasterSource::new(
                coordinator.cache().clone(),
                manager.from_frozen_bytes(png),
                metadata,
            )
            .unwrap();
            let (send, recv) = tokio::sync::oneshot::channel();
            assert!(source.request_pixels(runner.clone(), move |ok| send.send(ok).unwrap()));
            sources.push(source);
            completions.push(recv);
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            for recv in completions {
                assert!(recv.await.unwrap());
            }
        })
        .await
        .unwrap();
        assert_eq!(
            coordinator.budget().raster_stats(),
            (4, 4 * SIZE as u64, MAX_RETAINED_IMAGE_DECODED_BYTES)
        );
        let hot = sources
            .iter()
            .find(|s| s.cached_result() == Some(true))
            .unwrap();
        let (send, mut recv) = tokio::sync::oneshot::channel();
        assert!(hot.request_pixels(runner, move |ok| send.send(ok).unwrap()));
        assert!(recv.try_recv().unwrap());
        assert_eq!(coordinator.budget().raster_stats().0, 4);
    }

    #[tokio::test]
    async fn embedded_svg_raster_pays_for_its_pixels_only_when_painted() {
        use base64::Engine;
        let coordinator = ImageDecodeCoordinator::default();
        let pixels = moli_image::RgbaImage::try_new(256, 256, vec![255; 256 * 256 * 4]).unwrap();
        let png = moli_image::encode_png(&pixels).unwrap().bytes;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><image width="32" height="32" href="data:image/png;base64,{data}"/></svg>"#).into_bytes();
        let eager =
            moli_svg_dom::SvgImageDocument::parse(&svg, url::Url::parse("about:blank").unwrap())
                .unwrap()
                .retained_byte_estimate(svg.len());
        let image = decoded(
            &coordinator,
            ImageResponseDescriptor::svg(moli_image::probe_svg_image(&svg).unwrap()).unwrap(),
            EncodedImage::uncached(ParkableImageManager::default().from_frozen_bytes(svg)),
        )
        .await;
        assert_eq!(coordinator.budget().counters().2, eager - pixels.rgba.len());
        assert_eq!(coordinator.budget().raster_stats().0, 0);
        let ImageSource::Svg { document, .. } = image.as_ref() else {
            unreachable!()
        };
        let scene = document
            .data
            .layout(moli_layout::LayoutSize::new(32., 32.))
            .unwrap();
        let bitmap = moli_paint::raster_svg_scene(&scene, 32, 32).unwrap();
        assert_eq!(&bitmap.rgba[..4], &[255; 4]);
        assert_eq!(coordinator.budget().raster_stats().0, 1);
        assert!(coordinator.budget().counters().2 <= eager);
        let projected: Arc<dyn moli_layout::svg::SvgImageSource> = document.clone();
        drop((scene, image));
        assert!(coordinator.budget().counters().2 > 0);
        drop(projected);
        assert_eq!(coordinator.budget().counters().2, 0);
    }

    #[tokio::test]
    async fn svg_without_a_page_route_can_reclaim_idle_raster_pixels() {
        use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;
        let coordinator = ImageDecodeCoordinator::default();
        let manager = ParkableImageManager::default();
        let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"/>"#;
        let need =
            moli_svg_dom::SvgImageDocument::parse(bytes, url::Url::parse("about:blank").unwrap())
                .unwrap()
                .retained_byte_estimate(bytes.len());
        let _pressure = coordinator
            .budget()
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - need)
            .unwrap();
        let pixel = moli_image::RgbaImage::try_new(1, 1, vec![0; 4]).unwrap();
        let png = moli_image::encode_png(&pixel).unwrap().bytes;
        let image = decoded(
            &coordinator,
            ImageResponseDescriptor::raster(moli_image::probe_raster_image(&png).unwrap()),
            EncodedImage::uncached(manager.from_frozen_bytes(png)),
        )
        .await;
        let ImageSource::Raster(source) = image.as_ref() else {
            unreachable!()
        };
        drop(
            moli_layout::PaintImageSource::pixels(source.as_ref())
                .unwrap()
                .unwrap(),
        );
        let svg = decoded(
            &coordinator,
            ImageResponseDescriptor::svg(moli_image::probe_svg_image(bytes).unwrap()).unwrap(),
            EncodedImage::uncached(manager.from_frozen_bytes(bytes.to_vec())),
        )
        .await;
        assert!(matches!(svg.as_ref(), ImageSource::Svg { .. }));
        assert_eq!(coordinator.budget().raster_stats().0, 1);
        drop(svg);
        assert!(
            moli_layout::PaintImageSource::pixels(source.as_ref())
                .unwrap()
                .is_some()
        );
        assert_eq!(coordinator.budget().raster_stats().0, 2);
    }

    #[tokio::test]
    async fn svg_backing_hit_needs_neither_an_input_permit_nor_a_worker() {
        use crate::resource::image_budget::MAX_QUEUED_IMAGE_BYTES;

        let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#;
        let descriptor =
            ImageResponseDescriptor::svg(moli_image::probe_svg_image(bytes).unwrap()).unwrap();
        let encoded = ParkableImageManager::default().from_frozen_bytes(bytes.to_vec());
        let coordinator = ImageDecodeCoordinator::default();
        let first = decoded(
            &coordinator,
            descriptor.clone(),
            EncodedImage::uncached(encoded.clone()),
        )
        .await;
        let _full = coordinator
            .budget()
            .reserve_queued(MAX_QUEUED_IMAGE_BYTES)
            .unwrap();
        let _workers = coordinator.cache().hold_workers().await;
        let same = tokio::time::timeout(
            Duration::from_secs(5),
            decoded(&coordinator, descriptor, EncodedImage::uncached(encoded)),
        )
        .await
        .unwrap();
        assert!(Arc::ptr_eq(&first, &same));
    }

    #[tokio::test]
    async fn svg_decode_reuse_requires_the_same_document_base() {
        let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#;
        let descriptor =
            ImageResponseDescriptor::svg(moli_image::probe_svg_image(bytes).unwrap()).unwrap();
        let encoded = EncodedImage {
            payload: ParkableImageManager::default().from_frozen_bytes(bytes.to_vec()),
            image_decode: Some(Default::default()),
        };
        let coordinator = ImageDecodeCoordinator::default();
        let first = descriptor
            .clone()
            .with_response_url(&url::Url::parse("https://image.test/img.svg#a").unwrap());
        let second =
            descriptor.with_response_url(&url::Url::parse("https://image.test/img.svg#b").unwrap());
        let a = decoded(&coordinator, first.clone(), encoded.clone()).await;
        let same = decoded(&coordinator, first, encoded.clone()).await;
        assert!(Arc::ptr_eq(&a, &same));
        let b = decoded(&coordinator, second, encoded).await;
        assert!(!Arc::ptr_eq(&a, &b));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn decode_releases_its_snapshot_for_manager_parking() {
        let pixels = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
        let bytes = moli_image::encode_png(&pixels).unwrap().bytes;
        let metadata = moli_image::probe_raster_image(&bytes).unwrap();
        let pool = DiskPool::new(None).unwrap();
        let manager = ParkableImageManager::new(
            Some(pool.clone()),
            ParkableImagePolicy {
                min_size_to_park: 1,
                parking_delay: Duration::ZERO,
                reader_release_delay: Duration::ZERO,
            },
        );
        let encoded = manager.from_frozen_bytes(bytes.clone());
        let resource = EncodedImage {
            payload: encoded.clone(),
            image_decode: Some(Default::default()),
        };
        let coordinator = ImageDecodeCoordinator::default();
        let runner = RendererResourceTaskRunner::from_current_tokio().unwrap();
        let (complete_tx, complete_rx) = tokio::sync::oneshot::channel();

        coordinator
            .submit_resource(
                runner,
                ImageResponseDescriptor::raster(metadata),
                resource.clone(),
                move |result| {
                    let _ = complete_tx.send(result);
                },
            )
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), complete_rx)
            .await
            .expect("image decode should complete")
            .expect("decode callback should send its result");
        assert!(matches!(result, ImageDecodeResult::Ready(_)));
        manager.force_park_images();
        assert_eq!(manager.diagnostics().parked_count, 1);
        assert_eq!(manager.diagnostics().retained_memory_bytes, 0);
        assert_eq!(pool.diagnostics().disk_footprint_bytes, bytes.len() as u64);
        let shared = decoded(
            &coordinator,
            ImageResponseDescriptor::raster(metadata),
            resource,
        )
        .await;
        assert!(
            matches!(result,ImageDecodeResult::Ready(original) if Arc::ptr_eq(&original,&shared))
        );
        assert_eq!(manager.diagnostics().parked_count, 1);
        assert_eq!(manager.diagnostics().retained_memory_bytes, 0);
        drop(encoded);
        let ImageSource::Raster(source) = shared.as_ref() else {
            panic!("expected raster source")
        };
        assert!(source.matches(coordinator.budget(), metadata));
        assert_eq!(source.encoded.snapshot().unwrap().as_ref(), bytes);
        drop(shared);
        assert_eq!(manager.diagnostics().image_count, 0);
        assert_eq!(pool.diagnostics().free_bytes, bytes.len());
    }
}
