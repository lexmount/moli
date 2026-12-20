use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

use parking_lot::Mutex;
use tokio::sync::OwnedSemaphorePermit;

use super::{
    ImageDecodeMetadata, ImageResourceRequestIdentity, ImageResponseDescriptor,
    css::{CssImageResourceRequestIdentity, CssImageResourceStore},
};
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
            IMAGE_DECODE_SLOTS, ImageDecodedBytesPermit, ImageEncodedBytesPermit,
            ImageResourceBudgetError, SharedImageResourceBudget,
        },
        raster_cache::{
            AcquisitionError, IMAGE_DECODE_CONCURRENCY, PixelBatch, RasterCache, RasterSource,
        },
    },
};

#[derive(Clone)]
pub(super) struct ImageDecodeCoordinator {
    inner: Arc<ImageDecodeCoordinatorInner>,
}

struct ImageDecodeCoordinatorInner {
    cache: Arc<RasterCache>,
    budget: SharedImageResourceBudget,
    concurrency: Arc<tokio::sync::Semaphore>,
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
        let budget = SharedImageResourceBudget::default();
        Self {
            inner: Arc::new(ImageDecodeCoordinatorInner {
                cache: RasterCache::new(budget.clone()),
                budget,
                concurrency: Arc::new(tokio::sync::Semaphore::new(IMAGE_DECODE_CONCURRENCY)),
                inputs: Mutex::default(),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ImageDecodeQueueError {
    MissingTaskRunner,
    EncodedByteLimit,
}

pub(super) enum ImageDecodeResult {
    Ready(Arc<ImageSource>),
    Failed(String),
}

impl ImageDecodeCoordinator {
    pub(super) fn budget(&self) -> &SharedImageResourceBudget {
        &self.inner.budget
    }

    pub(super) fn cache(&self) -> &Arc<RasterCache> {
        &self.inner.cache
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
                route.post(DecodeMessage::Complete {
                    result,
                    _permit: permit,
                });
            },
        )
    }

    pub(super) fn submit_css(
        &self,
        runner: RendererResourceTaskRunner,
        store: CssImageResourceStore,
        identity: CssImageResourceRequestIdentity,
        descriptor: ImageResponseDescriptor,
        encoded: EncodedImage,
    ) -> Result<(), ImageDecodeQueueError> {
        self.submit_job(
            runner,
            descriptor,
            encoded,
            None,
            move |result, _job_permit| match result {
                ImageDecodeResult::Ready(ready) => {
                    if !store.complete_decode(&identity, ready) {
                        tracing::debug!(
                            document = identity.document_handle.index(),
                            request_id = identity.request_id,
                            "discarded stale CSS image decode completion"
                        );
                    }
                }
                ImageDecodeResult::Failed(error) => {
                    tracing::debug!(
                        document = identity.document_handle.index(),
                        request_id = identity.request_id,
                        %error,
                        "CSS image resource decode failed"
                    );
                    let _ = store.fail(&identity);
                }
            },
        )
    }

    pub(super) fn submit_pixels(
        &self,
        runner: RendererResourceTaskRunner,
        source: Arc<RasterSource>,
        complete: impl FnOnce(bool) + Send + 'static,
    ) -> bool {
        // A batch owns one admission, regardless of how many callers are
        // waiting for this source. Each caller still checks its own request
        // and realm on delivery. Never invoke a completion under the lock.
        let mut pending = source.pending_decode.lock();
        if let Some(batch) = pending.upgrade() {
            batch.lock().push(Box::new(complete));
            return true;
        }
        if let Some(ready) = source.cached_result() {
            drop(pending);
            complete(ready);
            return true;
        }
        let Ok(job) = self.budget().admit_job(size_of::<Arc<RasterSource>>()) else {
            return false;
        };
        let batch = Arc::new(PixelBatch::new(vec![Box::new(complete)]));
        *pending = Arc::downgrade(&batch);
        drop(pending);
        let coordinator = self.clone();
        let weak = Arc::downgrade(&source);
        runner.spawn(async move {
            let (_slot, reservation) = job.start().await;
            drop(reservation);
            let ready = if let Some(source) = weak.upgrade() {
                let ready = coordinator.warm_pixels(&source).await;
                // Close registration before draining. Dropping a cancelled
                // task also expires the weak registration automatically.
                *source.pending_decode.lock() = Weak::new();
                ready
            } else {
                false
            };
            let callbacks = std::mem::take(&mut *batch.lock());
            for complete in callbacks {
                complete(ready);
            }
        });
        true
    }

    async fn warm_pixels(&self, source: &Arc<RasterSource>) -> bool {
        loop {
            // Sleep outside the worker pool when a different producer is
            // using the pixels or their budget. Subscribe before checking.
            let progress = self.cache().progress();
            if let Some(ready) = source.cached_result() {
                return ready;
            }
            let worker = source.clone();
            match self.run_blocking(move || Ok(worker.warm())).await {
                Ok(Err(AcquisitionError::Busy)) => progress.await,
                Ok(Ok(ready)) => return ready,
                _ => return false,
            }
        }
    }

    pub(super) fn submit_preload(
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
        complete: impl FnOnce(ImageDecodeResult, OwnedSemaphorePermit) + Send + 'static,
    ) -> Result<(), ImageDecodeQueueError> {
        let waiting_bytes = encoded
            .payload
            .len()
            .saturating_add(size_of::<DecodeMessage>());
        let job = self
            .budget()
            .admit_job(waiting_bytes)
            .map_err(|_| ImageDecodeQueueError::EncodedByteLimit)?;
        let coordinator = self.clone();
        runner.spawn(async move {
            // Wait before locking a shared decode or taking a worker. A stale
            // HTML request has no inbox left to receive the result.
            let (slot, reservation) = job.start().await;
            if route
                .as_ref()
                .is_some_and(|route| route.inbox.strong_count() == 0)
            {
                return;
            }
            let decode = coordinator.decode(&descriptor, encoded.payload, route, reservation);
            let result = match encoded.image_decode {
                Some(shared) => {
                    shared
                        .get_or_decode(
                            &coordinator.inner.budget,
                            descriptor.decode_metadata,
                            descriptor.svg_base_url.as_deref(),
                            decode,
                        )
                        .await
                }
                None => decode.await,
            };
            let result = match result {
                Ok(ready) => ImageDecodeResult::Ready(ready),
                Err(error) => ImageDecodeResult::Failed(error),
            };
            complete(result, slot);
        });
        Ok(())
    }

    async fn decode(
        &self,
        descriptor: &ImageResponseDescriptor,
        encoded: moli_parkable_image::ParkableImage,
        route: Option<DecodeRoute>,
        reservation: Option<ImageEncodedBytesPermit>,
    ) -> Result<Arc<ImageSource>, String> {
        let cache = self.inner.cache.clone();
        if let ImageDecodeMetadata::Raster(metadata) = descriptor.decode_metadata {
            // The complete response and validated header make this request
            // available. Only parking under memory pressure needs a worker.
            if let Some(source) = RasterSource::try_resident(&cache, &encoded, metadata) {
                return Ok(Arc::new(ImageSource::Raster(source)));
            }
            return self
                .run_blocking(move || {
                    let source = RasterSource::new(cache, encoded, metadata)?;
                    Ok(Arc::new(ImageSource::Raster(source)))
                })
                .await;
        }
        // A queued input has already paid for its bytes. On the immediate
        // path only the producer of a cache miss reaches this point.
        let encoded_permit = match reservation {
            Some(permit) => permit,
            None => self
                .budget()
                .reserve_encoded(encoded.len())
                .map_err(|error| {
                    format!("encoded image budget rejected the resource: {error:?}")
                })?,
        };
        let input = self
            .run_blocking(move || {
                let snapshot = encoded.snapshot().map_err(|error| error.to_string())?;
                let digest = moli_crypto::sha256_digest(&snapshot);
                Ok(SvgSnapshot {
                    snapshot,
                    cache,
                    digest,
                })
            })
            .await?;
        let shared = self.shared_svg(input.digest, descriptor);
        let result = shared
            .get_or_decode(
                self.budget(),
                descriptor.decode_metadata,
                descriptor.svg_base_url.as_deref(),
                self.decode_svg(descriptor, input, route),
            )
            .await;
        drop(encoded_permit);
        result
    }

    async fn run_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let concurrency = self
            .inner
            .concurrency
            .clone()
            .acquire_owned()
            .await
            .expect("the image decoder never closes its semaphore");
        tokio::task::spawn_blocking(move || {
            let _concurrency = concurrency;
            work()
        })
        .await
        .map_err(|error| format!("image decode worker failed: {error}"))?
    }

    async fn decode_svg(
        &self,
        descriptor: &ImageResponseDescriptor,
        input: SvgSnapshot,
        route: Option<DecodeRoute>,
    ) -> Result<Arc<ImageSource>, String> {
        // Reserve conservatively until the SVG tree can be measured.
        let estimate = input
            .snapshot
            .len()
            .checked_mul(8)
            .ok_or_else(|| "decoded image byte estimate overflowed".to_owned())?;
        let route = route.as_ref();
        let reserve = |bytes| async move {
            // HTML replacements must recheck the request on the page
            // before reclaiming anything. CSS and preloads have no route.
            let result = match (
                self.cache().reserve_for_svg(bytes, route.is_none()).await,
                route,
            ) {
                (Err(ImageResourceBudgetError::DecodedByteLimit), Some(route)) => {
                    route.request(bytes).await
                }
                (result, _) => result,
            };
            result.map_err(|error| format!("decoded image budget rejected the resource: {error:?}"))
        };
        let permit = reserve(estimate).await?;
        let base = descriptor.svg_base_url.clone();
        let attempt = self
            .run_blocking(move || parse_svg(input, base, permit))
            .await?;
        let (input, bytes) = match attempt {
            SvgAttempt::Ready(image) => return Ok(image),
            SvgAttempt::NeedBudget(snapshot, bytes) => (snapshot, bytes),
        };
        // SVG retained size is known only after parsing. Release the tree and
        // the estimate before asking the owner. Retry once within the same job.
        let permit = reserve(bytes).await?;
        let base = descriptor.svg_base_url.clone();
        match self
            .run_blocking(move || parse_svg(input, base, permit))
            .await?
        {
            SvgAttempt::Ready(image) => Ok(image),
            SvgAttempt::NeedBudget(..) => Err("SVG decode exceeded its measured budget".into()),
        }
    }
}

struct SvgSnapshot {
    cache: Arc<RasterCache>,
    digest: [u8; 32],
    snapshot: moli_parkable_image::ParkableImageSnapshot,
}

enum SvgAttempt {
    Ready(Arc<ImageSource>),
    NeedBudget(SvgSnapshot, usize),
}

fn parse_svg(
    input: SvgSnapshot,
    base_url: Option<Arc<url::Url>>,
    mut permit: ImageDecodedBytesPermit,
) -> Result<SvgAttempt, String> {
    let base = base_url
        .as_deref()
        .cloned()
        .unwrap_or_else(|| url::Url::parse("about:blank").expect("valid inert SVG base URL"));
    let decoded = moli_svg_dom::SvgImageDocument::parse_with_rasters(
        &input.snapshot,
        base,
        &|bytes, metadata| {
            let encoded =
                moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes);
            RasterSource::new(input.cache.clone(), encoded, metadata)
                .ok()
                .map(|source| moli_layout::PaintImageResource::Source(source))
        },
    )
    .map_err(|error| error.to_string())?;
    let measured_bytes = decoded.retained_byte_estimate(input.snapshot.len());
    if permit.grow_to(measured_bytes).is_err() {
        return Ok(SvgAttempt::NeedBudget(input, measured_bytes));
    }
    permit.shrink_to(measured_bytes);
    Ok(SvgAttempt::Ready(Arc::new(ImageSource::Svg {
        document: Arc::new(crate::resource::Resident {
            data: decoded,
            permit,
        }),
        base_url,
    })))
}

#[cfg(test)]
impl crate::native_bridge::PageScriptHost {
    pub(crate) fn image_decode_budget_for_test(&self) -> SharedImageResourceBudget {
        self.image_resources.decode.inner.budget.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use moli_disk_pool::DiskPool;
    use moli_parkable_image::{ParkableImageManager, ParkableImagePolicy};

    use super::*;

    async fn decoded(
        coordinator: &ImageDecodeCoordinator,
        descriptor: ImageResponseDescriptor,
        encoded: EncodedImage,
    ) -> Arc<ImageSource> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        coordinator
            .submit_preload(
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
        use crate::resource::image_budget::MAX_QUEUED_IMAGE_ENCODED_BYTES;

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
            .submit_preload(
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
            .reserve_encoded(MAX_QUEUED_IMAGE_ENCODED_BYTES - queued)
            .unwrap();
        // Publishing a resident raster must also progress when every
        // blocking worker is busy.
        let _workers = coordinator
            .inner
            .concurrency
            .acquire_many(IMAGE_DECODE_CONCURRENCY as u32)
            .await
            .unwrap();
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
            .inner
            .budget
            .reserve_encoded(crate::resource::image_budget::MAX_QUEUED_IMAGE_ENCODED_BYTES)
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
        assert_eq!(coordinator.inner.budget.counters().2, 0);
        warm(&a);
        warm(&b);
        assert_eq!(coordinator.inner.budget.counters().2, 4);
        assert_eq!(coordinator.budget().raster_stats(), (1, 4, 4));
        drop(a);
        assert_eq!(coordinator.inner.budget.counters().2, 4);
        let weak = Arc::downgrade(&b);
        drop(b);
        assert!(weak.upgrade().is_none());
        assert_eq!(coordinator.inner.budget.counters().2, 0);
        let fresh = decoded(&coordinator, descriptor.clone(), encoded.clone()).await;
        warm(&fresh);
        assert_eq!(coordinator.inner.budget.counters().2, 4);
        let other = ImageDecodeCoordinator::default();
        let separate = decoded(&other, descriptor, encoded).await;
        assert!(!Arc::ptr_eq(&fresh, &separate));
        warm(&separate);
        assert_eq!(other.inner.budget.counters().2, 4);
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
                assert!(
                    coordinator.submit_pixels(runner.clone(), source.clone(), move |ok| send
                        .send(ok)
                        .unwrap())
                );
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
            assert!(
                coordinator.submit_pixels(runner.clone(), source.clone(), move |ok| send
                    .send(ok)
                    .unwrap())
            );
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
        assert!(coordinator.submit_pixels(runner, hot.clone(), move |ok| send.send(ok).unwrap()));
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
                .retained_byte_estimate(bytes.len())
                .max(bytes.len() * 8);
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
            .submit_preload(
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
