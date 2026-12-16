use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use parking_lot::Mutex;

use super::{
    ImageDecodeMetadata, ImageResourceRequestIdentity, ImageResponseDescriptor,
    css::{CssImageResourceRequestIdentity, CssImageResourceStore},
    state::PreviousImageRelease,
};
use crate::{
    native_bridge::WindowDocumentTaskTarget,
    network::RendererResourceTaskRunner,
    page_task_queue::{
        RendererPageImageLoadEventKind, RendererPageImageLoadEventSender,
        RendererPageImageLoadEventTaskId,
    },
    resource::{
        DecodedImage, DecodedImageContent, EncodedImage,
        image_budget::{ImageDecodeJobPermit, ImageResourceBudgetError, SharedImageResourceBudget},
    },
};

const IMAGE_DECODE_CONCURRENCY: usize = 4;

#[derive(Clone)]
pub(super) struct ImageDecodeCoordinator {
    inner: Arc<ImageDecodeCoordinatorInner>,
}

struct ImageDecodeCoordinatorInner {
    budget: SharedImageResourceBudget,
    concurrency: Arc<tokio::sync::Semaphore>,
    completions: Mutex<HashMap<RendererPageImageLoadEventTaskId, ImageDecodeCompletion>>,
}

impl Default for ImageDecodeCoordinator {
    fn default() -> Self {
        Self {
            inner: Arc::new(ImageDecodeCoordinatorInner {
                budget: SharedImageResourceBudget::default(),
                concurrency: Arc::new(tokio::sync::Semaphore::new(IMAGE_DECODE_CONCURRENCY)),
                completions: Mutex::new(HashMap::new()),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ImageDecodeQueueError {
    JobLimit,
}

pub(super) enum ImageDecodeResult {
    Ready(Arc<DecodedImage>),
    Failed(String),
}

pub(super) struct ImageDecodeCompletion {
    pub(super) identity: ImageResourceRequestIdentity,
    pub(super) target: WindowDocumentTaskTarget,
    pub(super) result: ImageDecodeResult,
    _job_permit: ImageDecodeJobPermit,
}

impl ImageDecodeCompletion {
    pub(super) fn kind(&self) -> RendererPageImageLoadEventKind {
        match self.result {
            ImageDecodeResult::Ready(_) => RendererPageImageLoadEventKind::Load,
            ImageDecodeResult::Failed(_) => RendererPageImageLoadEventKind::Error,
        }
    }
}

impl ImageDecodeCoordinator {
    pub(super) fn submit(
        &self,
        runner: RendererResourceTaskRunner,
        sender: RendererPageImageLoadEventSender,
        identity: ImageResourceRequestIdentity,
        target: WindowDocumentTaskTarget,
        (descriptor, encoded): (ImageResponseDescriptor, EncodedImage),
        previous: Weak<PreviousImageRelease>,
    ) -> Result<(), ImageDecodeQueueError> {
        let coordinator = self.clone();
        let task_id = RendererPageImageLoadEventTaskId::new(identity.element, identity.sequence);
        self.submit_job(
            runner,
            descriptor,
            encoded,
            previous,
            move |result, job_permit| {
                let completion = ImageDecodeCompletion {
                    identity,
                    target,
                    result,
                    _job_permit: job_permit,
                };
                let kind = completion.kind();
                let previous = coordinator
                    .inner
                    .completions
                    .lock()
                    .insert(task_id, completion);
                debug_assert!(
                    previous.is_none(),
                    "one image sequence queued two decode completions"
                );
                if sender.send(target, task_id, kind).is_err() {
                    coordinator.inner.completions.lock().remove(&task_id);
                }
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
            Weak::new(),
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
            Weak::new(),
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
        previous: Weak<PreviousImageRelease>,
        complete: impl FnOnce(ImageDecodeResult, ImageDecodeJobPermit) + Send + 'static,
    ) -> Result<(), ImageDecodeQueueError> {
        // A shared hit still occupies a completion slot. Only the consumer
        // selected by get_or_decode may reserve or restore encoded bytes.
        let job_permit = self
            .inner
            .budget
            .admit_job()
            .map_err(|_| ImageDecodeQueueError::JobLimit)?;
        let coordinator = self.clone();
        runner.spawn(async move {
            let decode = coordinator.decode(&descriptor, encoded.payload, previous);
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
            complete(result, job_permit);
        });
        Ok(())
    }

    async fn decode(
        &self,
        descriptor: &ImageResponseDescriptor,
        encoded: moli_parkable_image::ParkableImage,
        previous: Weak<PreviousImageRelease>,
    ) -> Result<Arc<DecodedImage>, String> {
        let encoded_permit = self
            .inner
            .budget
            .reserve_encoded(encoded.len())
            .map_err(|error| format!("encoded image budget rejected the resource: {error:?}"))?;
        let concurrency = self
            .inner
            .concurrency
            .clone()
            .acquire_owned()
            .await
            .expect("the image decoder never closes its semaphore");
        let budget = self.inner.budget.clone();
        let metadata = descriptor.decode_metadata;
        let base_url = descriptor.svg_base_url.clone();
        tokio::task::spawn_blocking(move || {
            let _concurrency = concurrency;
            let _encoded_permit = encoded_permit;
            let snapshot = encoded.snapshot().map_err(|error| error.to_string())?;
            let decode = || {
                let retained_bytes = metadata
                    .retained_byte_len(snapshot.len())
                    .ok_or_else(|| "decoded image byte estimate overflowed".to_owned())?;
                let mut permit =
                    reserve_for_decode(&previous, || budget.reserve_decoded(retained_bytes))
                        .map_err(|error| {
                            format!("decoded image budget rejected the resource: {error:?}")
                        })?;
                let content = match metadata {
                    ImageDecodeMetadata::Raster(metadata) => {
                        let decoded =
                            moli_image::decode_raster_image_with_metadata(&snapshot, metadata)
                                .map_err(|error| error.to_string())?;
                        DecodedImageContent::Raster(Arc::new(decoded.image))
                    }
                    ImageDecodeMetadata::Svg(_) => {
                        let base = base_url.as_deref().cloned().unwrap_or_else(|| {
                            url::Url::parse("about:blank").expect("valid inert SVG base URL")
                        });
                        let decoded = moli_svg_dom::SvgImageDocument::parse(&snapshot, base)
                            .map_err(|error| error.to_string())?;
                        let measured_bytes = decoded.retained_byte_estimate(snapshot.len());
                        reserve_for_decode(&previous, || permit.grow_to(measured_bytes)).map_err(
                            |error| {
                                format!("decoded SVG image budget rejected the resource: {error:?}")
                            },
                        )?;
                        DecodedImageContent::Svg {
                            document: Arc::new(decoded),
                            base_url: base_url.clone(),
                        }
                    }
                };
                Ok(Arc::new(DecodedImage::new(content, permit)))
            };
            let shared = previous
                .upgrade()
                .and_then(|image| image.shared_replacement());
            match shared {
                Some(shared) => shared.decode(&snapshot, metadata, base_url.as_deref(), decode),
                None => decode(),
            }
        })
        .await
        .map_err(|error| format!("image decode worker failed: {error}"))?
    }

    pub(super) fn completion_kind(
        &self,
        task_id: RendererPageImageLoadEventTaskId,
        identity: &ImageResourceRequestIdentity,
        target: WindowDocumentTaskTarget,
    ) -> Option<RendererPageImageLoadEventKind> {
        self.inner
            .completions
            .lock()
            .get(&task_id)
            .filter(|completion| completion.identity == *identity && completion.target == target)
            .map(ImageDecodeCompletion::kind)
    }

    pub(super) fn take_completion(
        &self,
        task_id: RendererPageImageLoadEventTaskId,
        identity: &ImageResourceRequestIdentity,
        target: WindowDocumentTaskTarget,
        kind: RendererPageImageLoadEventKind,
    ) -> Option<ImageDecodeCompletion> {
        let mut completions = self.inner.completions.lock();
        let completion = completions.get(&task_id)?;
        if completion.identity != *identity
            || completion.target != target
            || completion.kind() != kind
        {
            return None;
        }
        completions.remove(&task_id)
    }

    pub(super) fn discard_completion(&self, task_id: RendererPageImageLoadEventTaskId) -> bool {
        self.inner.completions.lock().remove(&task_id).is_some()
    }
}

// Shared hits never enter the decoder. On a miss, try the normal budget
// first so a replacement keeps painting until the new pixels are ready.
fn reserve_for_decode<T>(
    previous: &Weak<PreviousImageRelease>,
    mut reserve: impl FnMut() -> Result<T, ImageResourceBudgetError>,
) -> Result<T, ImageResourceBudgetError> {
    let result = reserve();
    if matches!(result, Err(ImageResourceBudgetError::DecodedByteLimit))
        && let Some(image) = previous.upgrade()
    {
        image.release_if_unused();
        // Another replacement may have just reclaimed this same decode.
        return reserve();
    }
    result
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
