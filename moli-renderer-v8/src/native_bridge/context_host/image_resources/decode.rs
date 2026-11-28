use super::super::decode_budget::*;
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

use parking_lot::Mutex;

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
    resource::{DecodedImage, DecodedImageContent, EncodedImage, SharedImageDecode},
};

const IMAGE_DECODE_CONCURRENCY: usize = 4;

#[derive(Clone)]
pub(super) struct ImageDecodeCoordinator {
    inner: Arc<ImageDecodeCoordinatorInner>,
}

struct ImageDecodeCoordinatorInner {
    budget: SharedDecodeBudget,
    concurrency: Arc<tokio::sync::Semaphore>,
    inputs: Mutex<VecDeque<DecodeInput>>,
}

// Independent responses still go through Fetch and retain independent
// permissions and density. Only the immutable decode is shared.
struct DecodeInput {
    digest: [u8; 32],
    metadata: ImageDecodeMetadata,
    svg_base_url: Option<Arc<url::Url>>,
    shared: SharedImageDecode,
}

/// One outstanding message per HTML request. The slot is the only owner.
/// Replacing the request drops a queued result or cancels an outstanding
/// reservation, even when the worker is still running.
pub(super) type DecodeInbox = Mutex<Option<DecodeMessage>>;

pub(super) enum DecodeMessage {
    Reserve(DecodeBudgetRequest),
    Complete {
        result: ImageDecodeResult,
        _permit: DecodeJobPermit,
    },
}

impl DecodeMessage {
    pub(super) fn kind(&self) -> RendererPageImageLoadEventKind {
        match self {
            Self::Reserve(_) => RendererPageImageLoadEventKind::DecodeBudget,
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

pub(super) struct DecodeBudgetRequest {
    pub(super) bytes: usize,
    pub(super) reply: tokio::sync::oneshot::Sender<Result<DecodedBytesPermit, DecodeBudgetError>>,
}

impl DecodeBudgetRequest {
    pub(super) fn fulfill(self, budget: &SharedDecodeBudget, reclaim: impl FnOnce()) {
        if self.reply.is_closed() {
            return;
        }
        // Another consumer may have released its permit on the way here.
        let result = budget.reserve_decoded(self.bytes).or_else(|_| {
            reclaim();
            budget.reserve_decoded(self.bytes)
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

    async fn request(&self, bytes: usize) -> Result<DecodedBytesPermit, DecodeBudgetError> {
        let (reply, result) = tokio::sync::oneshot::channel();
        self.post(DecodeMessage::Reserve(DecodeBudgetRequest { bytes, reply }));
        result
            .await
            .unwrap_or(Err(DecodeBudgetError::DecodedByteLimit))
    }
}

impl Default for ImageDecodeCoordinator {
    fn default() -> Self {
        Self {
            inner: Arc::new(ImageDecodeCoordinatorInner {
                budget: SharedDecodeBudget::default(),
                concurrency: Arc::new(tokio::sync::Semaphore::new(IMAGE_DECODE_CONCURRENCY)),
                inputs: Mutex::default(),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ImageDecodeQueueError {
    MissingRunner,
    EncodedByteLimit,
}

pub(crate) use crate::resource::RasterImagePixels;

pub(super) enum ImageDecodeResult {
    Ready(Arc<DecodedImage>),
    Failed(String),
}

impl ImageDecodeCoordinator {
    pub(super) fn budget(&self) -> &SharedDecodeBudget {
        &self.inner.budget
    }

    fn shared_input(
        &self,
        digest: [u8; 32],
        descriptor: &ImageResponseDescriptor,
    ) -> SharedImageDecode {
        let mut inputs = self.inner.inputs.lock();
        if let Some(input) = inputs.iter().find(|input| {
            input.digest == digest
                && input.metadata == descriptor.decode_metadata
                && input.svg_base_url == descriptor.svg_base_url
        }) {
            return input.shared.clone();
        }
        if inputs.len() == MAX_QUEUED_DECODE_JOBS {
            // Each active input occupies an admitted job. Evict only idle
            // weak result slots, never an in-flight decode.
            if let Some(index) = inputs.iter().position(|input| !input.shared.in_use()) {
                inputs.remove(index);
            } else {
                return SharedImageDecode::default();
            }
        }
        let shared = SharedImageDecode::default();
        inputs.push_back(DecodeInput {
            digest,
            metadata: descriptor.decode_metadata,
            svg_base_url: descriptor.svg_base_url.clone(),
            shared: shared.clone(),
        });
        shared
    }

    pub(super) fn close(&self) {
        self.inner.budget.close_jobs();
        self.inner.concurrency.close();
    }

    #[cfg(test)]
    pub(super) fn budget_for_test(&self) -> SharedDecodeBudget {
        self.inner.budget.clone()
    }

    /// Synchronous canvas reads demand pixels even when layout only needed
    /// metadata. Use the same admission and retained-byte budget as workers.
    pub(super) fn decode_for_canvas(
        &self,
        metadata: ImageDecodeMetadata,
        encoded: &moli_parkable_image::ParkableImage,
    ) -> Result<Arc<DecodedImage>, String> {
        let _job = self
            .inner
            .budget
            .admit_job(encoded.len())
            .map_err(|error| format!("canvas image decode admission failed: {error:?}"))?;
        let snapshot = encoded.snapshot().map_err(|error| error.to_string())?;
        decode_image(&self.inner.budget, metadata, &snapshot, None)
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
                let Some(permit) = permit else { return };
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
        complete: impl FnOnce(ImageDecodeResult, Option<DecodeJobPermit>) + Send + 'static,
    ) -> Result<(), ImageDecodeQueueError> {
        // Uncached jobs retain the bytes while queued. For shared images only
        // the consumer selected by get_or_decode should reserve the bytes.
        let encoded_permit = if encoded.image_decode.is_none() {
            Some(
                self.inner
                    .budget
                    .reserve_encoded_bytes(encoded.payload.len())
                    .map_err(|_| ImageDecodeQueueError::EncodedByteLimit)?,
            )
        } else {
            None
        };
        let coordinator = self.clone();
        runner.spawn(async move {
            let owner_retired = || ImageDecodeResult::Failed("image decode owner retired".into());
            let Some(job_permit) = coordinator.inner.budget.wait_for_slot().await else {
                complete(owner_retired(), None);
                return;
            };
            let decode = coordinator.decode(&descriptor, encoded.payload, route, encoded_permit);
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
            complete(result, Some(job_permit));
        });
        Ok(())
    }

    async fn decode(
        &self,
        descriptor: &ImageResponseDescriptor,
        encoded: moli_parkable_image::ParkableImage,
        route: Option<DecodeRoute>,
        encoded_permit: Option<EncodedBytesPermit>,
    ) -> Result<Arc<DecodedImage>, String> {
        let encoded_permit = match encoded_permit {
            Some(permit) => permit,
            None => self
                .inner
                .budget
                .reserve_encoded_bytes(encoded.len())
                .map_err(|error| {
                    format!("encoded image budget rejected the resource: {error:?}")
                })?,
        };
        let (snapshot, digest) = self
            .run_blocking(move || {
                let snapshot = encoded.snapshot().map_err(|error| error.to_string())?;
                let digest = moli_crypto::sha256_digest(&snapshot);
                Ok((snapshot, digest))
            })
            .await?;
        let shared = self.shared_input(digest, descriptor);
        let result = shared
            .get_or_decode(
                self.budget(),
                descriptor.decode_metadata,
                descriptor.svg_base_url.as_deref(),
                self.decode_input(descriptor, snapshot, route),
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
            .map_err(|_| "image decode owner retired".to_owned())?;
        tokio::task::spawn_blocking(move || {
            let _concurrency = concurrency;
            work()
        })
        .await
        .map_err(|error| format!("image decode worker failed: {error}"))?
    }

    async fn decode_input(
        &self,
        descriptor: &ImageResponseDescriptor,
        snapshot: moli_parkable_image::ParkableImageSnapshot,
        route: Option<DecodeRoute>,
    ) -> Result<Arc<DecodedImage>, String> {
        let metadata = descriptor.decode_metadata;
        let estimate = metadata
            .retained_byte_len(snapshot.len())
            .ok_or_else(|| "decoded image byte estimate overflowed".to_owned())?;
        let route = route.as_ref();
        let reserve = |bytes| async move {
            let result = match (self.budget().reserve_decoded(bytes), route) {
                (Err(DecodeBudgetError::DecodedByteLimit), Some(route)) => {
                    route.request(bytes).await
                }
                (result, _) => result,
            };
            result.map_err(|error| format!("decoded image budget rejected the resource: {error:?}"))
        };
        let permit = reserve(estimate).await?;
        let base = descriptor.svg_base_url.clone();
        let attempt = self
            .run_blocking(move || decode_snapshot(snapshot, metadata, base, permit))
            .await?;
        let (snapshot, bytes) = match attempt {
            DecodeAttempt::Ready(image) => return Ok(image),
            DecodeAttempt::NeedBudget(snapshot, bytes) => (snapshot, bytes),
        };
        // SVG retained size is known only after parsing. Release the tree and
        // the estimate before asking the owner. Retry once within the same job.
        let permit = reserve(bytes).await?;
        let base = descriptor.svg_base_url.clone();
        match self
            .run_blocking(move || decode_snapshot(snapshot, metadata, base, permit))
            .await?
        {
            DecodeAttempt::Ready(image) => Ok(image),
            DecodeAttempt::NeedBudget(..) => Err("SVG decode exceeded its measured budget".into()),
        }
    }
}

enum DecodeAttempt {
    Ready(Arc<DecodedImage>),
    NeedBudget(moli_parkable_image::ParkableImageSnapshot, usize),
}

fn decode_snapshot(
    snapshot: moli_parkable_image::ParkableImageSnapshot,
    metadata: ImageDecodeMetadata,
    base_url: Option<Arc<url::Url>>,
    mut permit: DecodedBytesPermit,
) -> Result<DecodeAttempt, String> {
    let content = match metadata {
        ImageDecodeMetadata::Raster(metadata) => {
            let decoded = moli_image::decode_raster_image_with_metadata(&snapshot, metadata)
                .map_err(|error| error.to_string())?;
            DecodedImageContent::Raster(decoded.into())
        }
        ImageDecodeMetadata::Svg(_) => {
            let base = base_url.as_deref().cloned().unwrap_or_else(|| {
                url::Url::parse("about:blank").expect("valid inert SVG base URL")
            });
            let decoded = moli_svg_dom::SvgImageDocument::parse(&snapshot, base)
                .map_err(|error| error.to_string())?;
            let measured_bytes = decoded.retained_byte_estimate(snapshot.len());
            if permit.grow_to(measured_bytes).is_err() {
                return Ok(DecodeAttempt::NeedBudget(snapshot, measured_bytes));
            }
            DecodedImageContent::Svg {
                document: Arc::new(decoded),
                base_url,
            }
        }
    };
    Ok(DecodeAttempt::Ready(Arc::new(DecodedImage::new(
        content, permit,
    ))))
}

#[cfg(test)]
impl crate::native_bridge::PageScriptHost {
    pub(crate) fn image_decode_budget_for_test(&self) -> SharedDecodeBudget {
        self.image_resources.decode.inner.budget.clone()
    }
}

fn decode_image(
    budget: &SharedDecodeBudget,
    metadata: ImageDecodeMetadata,
    snapshot: &[u8],
    base_url: Option<Arc<url::Url>>,
) -> Result<Arc<DecodedImage>, String> {
    let retained_bytes = metadata
        .retained_byte_len(snapshot.len())
        .ok_or_else(|| "decoded image byte estimate overflowed".to_owned())?;
    let mut permit = budget
        .reserve_decoded(retained_bytes)
        .map_err(|error| format!("decoded image budget rejected the resource: {error:?}"))?;
    let content = match metadata {
        ImageDecodeMetadata::Raster(metadata) => {
            let decoded = moli_image::decode_raster_image_with_metadata(snapshot, metadata)
                .map_err(|error| error.to_string())?;
            DecodedImageContent::Raster(decoded.into())
        }
        ImageDecodeMetadata::Svg(_) => {
            let base = base_url.as_deref().cloned().unwrap_or_else(|| {
                url::Url::parse("about:blank").expect("valid inert SVG base URL")
            });
            let decoded = moli_svg_dom::SvgImageDocument::parse(snapshot, base)
                .map_err(|error| error.to_string())?;
            permit
                .resize(retained_bytes.max(decoded.retained_byte_estimate(snapshot.len())))
                .map_err(|error| {
                    format!("decoded SVG image budget rejected the resource: {error:?}")
                })?;
            DecodedImageContent::Svg {
                document: Arc::new(decoded),
                base_url,
            }
        }
    };
    Ok(Arc::new(DecodedImage::new(content, permit)))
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
    ) -> Arc<DecodedImage> {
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

    #[tokio::test]
    async fn identical_independent_responses_share_only_the_decode_and_charge_surviving_pixels() {
        use crate::resource::decode_budget::MAX_RETAINED_DECODED_BYTES;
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
        assert!(Arc::ptr_eq(&a, &b));
        let DecodedImageContent::Raster(pixels) = &a.content else {
            panic!("expected raster")
        };
        let projection = pixels.clone();
        drop((a, b));
        let budget = coordinator.budget();
        assert_eq!(budget.counters().2, 4);
        assert!(budget.reserve_decoded(MAX_RETAINED_DECODED_BYTES).is_err());
        drop(projection);
        let full = budget.reserve_decoded(MAX_RETAINED_DECODED_BYTES).unwrap();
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
            .reserve_encoded_bytes(crate::resource::decode_budget::MAX_QUEUED_ENCODED_BYTES)
            .unwrap();
        let reused = decoded(&coordinator, descriptor.clone(), encoded.clone()).await;
        assert!(Arc::ptr_eq(&a, &reused));
        drop((full, reused));
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(coordinator.inner.budget.counters().2, 4);
        drop(a);
        assert_eq!(coordinator.inner.budget.counters().2, 4);
        let weak = Arc::downgrade(&b);
        drop(b);
        assert!(weak.upgrade().is_none());
        assert_eq!(coordinator.inner.budget.counters().2, 0);
        let fresh = decoded(&coordinator, descriptor.clone(), encoded.clone()).await;
        assert_eq!(coordinator.inner.budget.counters().2, 4);
        let other = ImageDecodeCoordinator::default();
        let separate = decoded(&other, descriptor, encoded).await;
        assert!(!Arc::ptr_eq(&fresh, &separate));
        assert_eq!(other.inner.budget.counters().2, 4);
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

    #[tokio::test]
    async fn image_decodes_wait_for_capacity_and_release_waiters_on_teardown() {
        let store = super::super::state::ImageResourceStore::default();
        let coordinator = &store.decode;
        let budget = coordinator.budget_for_test();
        let runner = RendererResourceTaskRunner::from_current_tokio().unwrap();
        let pixels = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
        let bytes = moli_image::encode_png(&pixels).unwrap().bytes;
        let descriptor =
            ImageResponseDescriptor::raster(moli_image::probe_raster_image(&bytes).unwrap());
        let manager = ParkableImageManager::new(None, ParkableImagePolicy::default());
        let image = manager.from_frozen_bytes(bytes);
        let mut occupied = (0..MAX_QUEUED_DECODE_JOBS)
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
        assert_eq!(budget.counters(), (MAX_QUEUED_DECODE_JOBS, image.len(), 0));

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
            .submit_preload(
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
        assert_eq!(budget.counters(), (MAX_QUEUED_DECODE_JOBS, 0, 0));
        drop(occupied);
        assert_eq!(budget.counters(), (0, 0, 0));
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
        assert_eq!(encoded.snapshot().unwrap().as_ref(), bytes);
    }
}
