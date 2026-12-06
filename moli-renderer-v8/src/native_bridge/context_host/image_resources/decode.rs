use super::super::decode_budget::*;
use std::{collections::HashMap, sync::Arc};

use moli_parkable_image::ParkableImage;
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
};

const IMAGE_DECODE_CONCURRENCY: usize = 4;

#[derive(Clone)]
pub(super) struct ImageDecodeCoordinator {
    inner: Arc<ImageDecodeCoordinatorInner>,
}

struct ImageDecodeCoordinatorInner {
    budget: SharedDecodeBudget,
    concurrency: Arc<tokio::sync::Semaphore>,
    completions: Mutex<HashMap<RendererPageImageLoadEventTaskId, ImageDecodeCompletion>>,
}

impl Default for ImageDecodeCoordinator {
    fn default() -> Self {
        Self {
            inner: Arc::new(ImageDecodeCoordinatorInner {
                budget: SharedDecodeBudget::default(),
                concurrency: Arc::new(tokio::sync::Semaphore::new(IMAGE_DECODE_CONCURRENCY)),
                completions: Mutex::new(HashMap::new()),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ImageDecodeQueueError {
    MissingRunner,
    EncodedByteLimit,
}

pub(super) struct ReadyDecodedImage {
    pub(super) content: DecodedImageContent,
    pub(super) decoded_bytes_permit: DecodedBytesPermit,
}

#[derive(Clone)]
pub(crate) enum DecodedImageContent {
    Raster(RasterImagePixels),
    Svg(Arc<moli_svg_dom::SvgImageDocument>),
}

#[derive(Clone)]
pub(crate) struct RasterImagePixels {
    pub(crate) srgb: Arc<moli_image::RgbaImage>,
    pub(crate) color_managed: Option<Arc<moli_image::ColorManagedRasterImage>>,
}

impl From<moli_image::DecodedRasterImage> for RasterImagePixels {
    fn from(decoded: moli_image::DecodedRasterImage) -> Self {
        Self {
            srgb: Arc::new(decoded.image),
            color_managed: decoded.color_managed.map(Arc::new),
        }
    }
}

pub(super) enum ImageDecodeResult {
    Ready(ReadyDecodedImage),
    Failed(String),
}

pub(super) struct ImageDecodeCompletion {
    pub(super) identity: ImageResourceRequestIdentity,
    pub(super) target: WindowDocumentTaskTarget,
    pub(super) result: ImageDecodeResult,
    _job_permit: DecodeJobPermit,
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
    pub(super) fn close(&self) {
        let mut completions = self.inner.completions.lock();
        self.inner.budget.close_jobs();
        self.inner.concurrency.close();
        completions.clear();
    }

    #[cfg(test)]
    pub(super) fn budget_for_test(&self) -> SharedDecodeBudget {
        self.inner.budget.clone()
    }

    /// Synchronous canvas reads demand pixels even when layout only needed
    /// metadata. Use the same admission and retained-byte budget as workers.
    pub(super) fn decode_for_canvas(
        &self,
        descriptor: &ImageResponseDescriptor,
        encoded: &ParkableImage,
    ) -> Result<ReadyDecodedImage, String> {
        let _job = self
            .inner
            .budget
            .admit_job(encoded.len())
            .map_err(|error| format!("canvas image decode admission failed: {error:?}"))?;
        let snapshot = encoded.snapshot().map_err(|error| error.to_string())?;
        decode_image(
            &self.inner.budget,
            descriptor.decode_metadata,
            &snapshot,
            descriptor.svg_base_url.as_deref().cloned(),
        )
    }

    pub(super) fn submit(
        &self,
        runner: RendererResourceTaskRunner,
        sender: RendererPageImageLoadEventSender,
        identity: ImageResourceRequestIdentity,
        target: WindowDocumentTaskTarget,
        descriptor: ImageResponseDescriptor,
        encoded: ParkableImage,
    ) -> Result<(), ImageDecodeQueueError> {
        let coordinator = self.clone();
        let task_id = RendererPageImageLoadEventTaskId::new(identity.element, identity.sequence);
        self.submit_job(runner, descriptor, encoded, move |result, job_permit| {
            let Some(job_permit) = job_permit else {
                return;
            };
            let completion = ImageDecodeCompletion {
                identity,
                target,
                result,
                _job_permit: job_permit,
            };
            let kind = completion.kind();
            {
                let mut completions = coordinator.inner.completions.lock();
                if coordinator.inner.concurrency.is_closed() {
                    return;
                }
                let previous = completions.insert(task_id, completion);
                debug_assert!(
                    previous.is_none(),
                    "one image sequence queued two decode completions"
                );
            }
            if sender.send(target, task_id, kind).is_err() {
                coordinator.inner.completions.lock().remove(&task_id);
            }
        })
    }

    pub(super) fn submit_css(
        &self,
        runner: RendererResourceTaskRunner,
        store: CssImageResourceStore,
        identity: CssImageResourceRequestIdentity,
        descriptor: ImageResponseDescriptor,
        encoded: ParkableImage,
    ) -> Result<(), ImageDecodeQueueError> {
        self.submit_job(
            runner,
            descriptor,
            encoded,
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
        encoded: ParkableImage,
        complete: impl FnOnce(ImageDecodeResult) + Send + 'static,
    ) -> Result<(), ImageDecodeQueueError> {
        self.submit_job(runner, descriptor, encoded, move |result, _job_permit| {
            complete(result);
        })
    }

    fn submit_job(
        &self,
        runner: RendererResourceTaskRunner,
        descriptor: ImageResponseDescriptor,
        encoded: ParkableImage,
        complete: impl FnOnce(ImageDecodeResult, Option<DecodeJobPermit>) + Send + 'static,
    ) -> Result<(), ImageDecodeQueueError> {
        let encoded_permit = self
            .inner
            .budget
            .reserve_encoded_bytes(encoded.len())
            .map_err(|_| ImageDecodeQueueError::EncodedByteLimit)?;
        let coordinator = self.clone();
        runner.spawn(async move {
            let owner_retired = || ImageDecodeResult::Failed("image decode owner retired".into());
            let Some(mut job_permit) = encoded_permit.wait_for_slot().await else {
                complete(owner_retired(), None);
                return;
            };
            let Ok(_concurrency) = coordinator.inner.concurrency.clone().acquire_owned().await
            else {
                drop(job_permit);
                complete(owner_retired(), None);
                return;
            };
            let budget = coordinator.inner.budget.clone();
            let decoded = tokio::task::spawn_blocking(move || {
                let snapshot = encoded.snapshot().map_err(|error| error.to_string())?;
                decode_image(
                    &budget,
                    descriptor.decode_metadata,
                    &snapshot,
                    descriptor.svg_base_url.as_deref().cloned(),
                )
            })
            .await;
            job_permit.release_encoded_bytes();
            let result = match decoded {
                Ok(Ok(ready)) => ImageDecodeResult::Ready(ready),
                Ok(Err(error)) => ImageDecodeResult::Failed(error),
                Err(error) => {
                    ImageDecodeResult::Failed(format!("image decode worker failed: {error}"))
                }
            };
            complete(result, Some(job_permit));
        });
        Ok(())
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

fn decode_image(
    budget: &SharedDecodeBudget,
    metadata: ImageDecodeMetadata,
    snapshot: &[u8],
    svg_base_url: Option<url::Url>,
) -> Result<ReadyDecodedImage, String> {
    let retained_bytes = metadata
        .retained_byte_len(snapshot.len())
        .ok_or_else(|| "decoded image byte estimate overflowed".to_owned())?;
    let mut decoded_bytes_permit = budget
        .reserve_decoded(retained_bytes)
        .map_err(|error| format!("decoded image budget rejected the resource: {error:?}"))?;
    let content = match metadata {
        ImageDecodeMetadata::Raster(metadata) => {
            let decoded = moli_image::decode_raster_image_with_metadata(snapshot, metadata)
                .map_err(|error| error.to_string())?;
            DecodedImageContent::Raster(decoded.into())
        }
        ImageDecodeMetadata::Svg(_) => {
            let base = svg_base_url.unwrap_or_else(|| {
                url::Url::parse("about:blank").expect("valid inert SVG base URL")
            });
            let decoded = moli_svg_dom::SvgImageDocument::parse(snapshot, base)
                .map_err(|error| error.to_string())?;
            decoded_bytes_permit
                .resize(retained_bytes.max(decoded.retained_byte_estimate(snapshot.len())))
                .map_err(|error| {
                    format!("decoded SVG image budget rejected the resource: {error:?}")
                })?;
            DecodedImageContent::Svg(Arc::new(decoded))
        }
    };
    Ok(ReadyDecodedImage {
        content,
        decoded_bytes_permit,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use moli_disk_pool::DiskPool;
    use moli_parkable_image::{ParkableImageManager, ParkableImagePolicy};

    use super::*;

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
                image.clone(),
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
            .submit_preload(runner, descriptor, image, move |decoded| {
                let _ = send_result.send(decoded);
            })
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
        let coordinator = ImageDecodeCoordinator::default();
        let runner = RendererResourceTaskRunner::from_current_tokio().unwrap();
        let (complete_tx, complete_rx) = tokio::sync::oneshot::channel();

        coordinator
            .submit_preload(
                runner,
                ImageResponseDescriptor::raster(metadata),
                encoded.clone(),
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
        assert_eq!(encoded.snapshot().unwrap().as_ref(), bytes);
    }
}
