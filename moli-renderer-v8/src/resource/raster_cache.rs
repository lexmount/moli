//! Page-independent raster acquisition for immutable paint sources. A cache
//! miss can be satisfied on the caller's thread, including after page teardown.

use std::{collections::HashMap, fmt, sync::Arc};

use event_listener::{Event, EventListener, Listener};
use hashlink::LinkedHashMap;
use moli_image::{PixelLease, RasterDecodePlan, RasterImageMetadata, RasterRegion};
use moli_layout::{ImageUnavailable, PaintImageSource};
use moli_parkable_image::{ImageResidencyBudget, ParkableImage, RetainedImage};
use parking_lot::Mutex;

use super::{
    Resident,
    image_budget::{ImageDecodedBytesPermit, ImageResourceBudgetError, SharedImageResourceBudget},
};

const MAX_ENTRIES: usize = 4096;
const SOURCE_MEMORY_LIMIT: usize = 256 * 1024 * 1024;
const IMAGE_DECODE_CONCURRENCY: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Content {
    digest: [u8; 32],
    metadata: RasterImageMetadata,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Variant {
    Level((u32, u32)),
    Region(RasterRegion),
}

impl From<RasterDecodePlan> for Variant {
    fn from(plan: RasterDecodePlan) -> Self {
        plan.region()
            .map_or_else(|| Self::Level(plan.dimensions()), Self::Region)
    }
}

type PixelKey = (Content, Variant);

#[derive(Default)]
struct Usage {
    sources: usize,
    drawable: Option<bool>,
    last_region: Option<RasterRegion>,
}

fn levels(dimensions: (u32, u32)) -> impl Iterator<Item = (u32, u32)> {
    std::iter::successors(Some(dimensions), |&(w, h)| {
        (w > 1 || h > 1).then(|| (w.div_ceil(2), h.div_ceil(2)))
    })
}

enum Pixels {
    Ready(PixelLease),
    Invalid,
}

#[derive(Default)]
struct Index {
    users: HashMap<Content, Usage>,
    // Hits move to the back. A producer always runs independently of the page.
    entries: LinkedHashMap<PixelKey, Pixels>,
    // Keep in-flight keys out of the LRU. A duplicate waits on its own
    // producer, while unrelated jobs wait only on actual resource pressure.
    producers: HashMap<PixelKey, Event>,
}

impl Index {
    fn evict_one(&mut self) -> bool {
        let key = self.entries.iter().find_map(|(&key, entry)| match entry {
            Pixels::Ready(p) if Arc::strong_count(p) > 1 => None,
            _ => Some(key),
        });
        key.is_some_and(|key| self.entries.remove(&key).is_some())
    }

    fn admit(
        &mut self,
        budget: &SharedImageResourceBudget,
        plan: RasterDecodePlan,
        full: PixelKey,
    ) -> Option<(
        RasterDecodePlan,
        ImageDecodedBytesPermit,
        Option<PixelLease>,
    )> {
        if self.producers.len() >= IMAGE_DECODE_CONCURRENCY
            || (self.entries.len() + self.producers.len() >= MAX_ENTRIES && !self.evict_one())
        {
            return None;
        }
        // A cached original already pays for its storage. Pin it only if the
        // new output fits without eviction.
        if plan.can_reuse_original()
            && let Some(Pixels::Ready(original)) = self.entries.to_back(&full)
            && let Ok(permit) = budget.reserve_decoded(plan.output_bytes())
        {
            return Some((plan, permit, Some(original.clone())));
        }
        // An immediate renderer releases each brush before the next sprite.
        // Use the previous window's cache residency, not its reference count.
        // Only share the level if it fits without evicting another surface.
        let content = full.0;
        if let Some(region) = plan.region()
            && let Some(previous) = self.users.get(&content)?.last_region
            && previous.divisor == region.divisor
            && let Some(Pixels::Ready(_)) = self.entries.get(&(content, Variant::Region(previous)))
        {
            let level = RasterDecodePlan::new(content.metadata, region.scale());
            if let Ok(permit) = budget.reserve_decoded(level.peak_rgba_bytes()) {
                return Some((level, permit, None));
            }
        }
        self.reserve(budget, plan.peak_rgba_bytes())
            .ok()
            .map(|permit| (plan, permit, None))
    }

    fn reserve(
        &mut self,
        budget: &SharedImageResourceBudget,
        bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        loop {
            match budget.reserve_decoded(bytes) {
                Ok(permit) => return Ok(permit),
                Err(error) if !self.evict_one() => return Err(error),
                Err(_) => {}
            }
        }
    }
}

pub(crate) struct RasterCache {
    pub(crate) budget: SharedImageResourceBudget,
    index: Mutex<Index>,
    sources: Arc<ImageResidencyBudget>,
    progress: Event,
    // Limit submissions to Tokio's blocking pool, including disk reads and
    // SVG parsing. Synchronous readers never wait for queued work.
    workers: Arc<tokio::sync::Semaphore>,
}

/// Holds a slot only for work that has started on a thread. Waiting for
/// this guard can never depend on an event loop or a queued blocking job.
struct Producer<'a> {
    cache: &'a RasterCache,
    key: PixelKey,
    result: Option<Pixels>,
}

impl Drop for Producer<'_> {
    fn drop(&mut self) {
        let mut index = self.cache.index.lock();
        let done = index.producers.remove(&self.key).expect("live producer");
        if let Some(result) = self.result.take() {
            let usage = index.users.get_mut(&self.key.0).expect("live producer");
            if let Variant::Region(region) = self.key.1 {
                usage.last_region = Some(region);
            }
            // An evicted surface need not be decoded again to resolve a
            // border fallback. Temporary errors never reach this branch.
            usage.drawable =
                Some(matches!(result, Pixels::Ready(_)) || usage.drawable == Some(true));
            index.entries.insert(self.key, result);
        }
        drop(index);
        done.notify(usize::MAX);
        self.cache.progress.notify(usize::MAX);
    }
}

impl RasterCache {
    pub(crate) fn new(budget: SharedImageResourceBudget) -> Arc<Self> {
        Arc::new(Self {
            budget,
            index: Mutex::default(),
            sources: ImageResidencyBudget::new(SOURCE_MEMORY_LIMIT),
            progress: Event::new(),
            workers: Arc::new(tokio::sync::Semaphore::new(IMAGE_DECODE_CONCURRENCY)),
        })
    }

    pub(crate) fn reserve(
        &self,
        bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        self.index.lock().reserve(&self.budget, bytes)
    }

    pub(crate) async fn reserve_for_svg(
        &self,
        bytes: usize,
        evict_idle: bool,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        loop {
            let progress = {
                let mut index = self.index.lock();
                let result = if evict_idle {
                    index.reserve(&self.budget, bytes)
                } else {
                    self.budget.reserve_decoded(bytes)
                };
                if result.is_ok() || index.producers.is_empty() {
                    return result;
                }
                self.progress.listen()
            };
            progress.await;
        }
    }

    pub(crate) async fn run_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let concurrency = self
            .workers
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

    #[cfg(test)]
    pub(crate) async fn hold_workers(&self) -> tokio::sync::SemaphorePermit<'_> {
        self.workers
            .acquire_many(IMAGE_DECODE_CONCURRENCY as u32)
            .await
            .unwrap()
    }
}

#[derive(Debug)]
enum AcquisitionError {
    Busy(EventListener),
    Unavailable(ImageUnavailable),
}

impl From<ImageUnavailable> for AcquisitionError {
    fn from(error: ImageUnavailable) -> Self {
        Self::Unavailable(error)
    }
}

struct DecodeInput {
    digest: [u8; 32],
    snapshot: moli_parkable_image::ParkableImageSnapshot,
    _permit: super::image_budget::ImageQueuedBytesPermit,
}

type PixelCallback = Box<dyn FnOnce(bool) + Send>;
type PixelBatch = Mutex<Vec<PixelCallback>>;

pub(crate) struct RasterSource {
    pub(crate) encoded: RetainedImage,
    metadata: RasterImageMetadata,
    key: Mutex<Option<Content>>,
    pending_decode: Mutex<std::sync::Weak<PixelBatch>>,
    cache: Arc<RasterCache>,
}

impl fmt::Debug for RasterSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RasterSource")
            .field("metadata", &self.metadata)
            .finish_non_exhaustive()
    }
}

impl RasterSource {
    pub(crate) fn new(
        cache: Arc<RasterCache>,
        encoded: ParkableImage,
        metadata: RasterImageMetadata,
    ) -> Result<Arc<Self>, String> {
        let encoded = cache
            .sources
            .retain(encoded)
            .map_err(|error| error.to_string())?;
        Ok(Self::from_retained(cache, encoded, metadata))
    }

    pub(crate) fn try_resident(
        cache: &Arc<RasterCache>,
        encoded: &ParkableImage,
        metadata: RasterImageMetadata,
    ) -> Option<Arc<Self>> {
        let retained = cache.sources.try_retain(encoded)?;
        Some(Self::from_retained(cache.clone(), retained, metadata))
    }

    fn from_retained(
        cache: Arc<RasterCache>,
        encoded: RetainedImage,
        metadata: RasterImageMetadata,
    ) -> Arc<Self> {
        Arc::new(Self {
            encoded,
            metadata,
            key: Mutex::default(),
            pending_decode: Mutex::default(),
            cache,
        })
    }

    fn read_input(&self) -> Result<DecodeInput, ImageUnavailable> {
        let permit = self
            .cache
            .budget
            .reserve_queued(self.encoded.len())
            .map_err(|_| ImageUnavailable::Input)?;
        let (snapshot, digest) = self
            .encoded
            .decode_input()
            .map_err(|_| ImageUnavailable::Input)?;
        Ok(DecodeInput {
            digest,
            snapshot,
            _permit: permit,
        })
    }

    fn content(&self) -> Result<(Content, Option<DecodeInput>), ImageUnavailable> {
        let mut key = self.key.lock();
        if let Some(key) = *key {
            return Ok((key, None));
        }
        let (digest, input) = match self.encoded.cached_digest() {
            Some(digest) => (digest, None),
            None => {
                let input = self.read_input()?;
                (input.digest, Some(input))
            }
        };
        let content = Content {
            digest,
            metadata: self.metadata,
        };
        self.cache
            .index
            .lock()
            .users
            .entry(content)
            .or_default()
            .sources += 1;
        *key = Some(content);
        // A parked response must only be read once on a cold miss.
        Ok((content, input))
    }

    pub(crate) fn needs_worker(&self) -> bool {
        const INLINE_LIMIT: usize = 64 * 1024;
        self.metadata.decoded_byte_len() > INLINE_LIMIT
            || self.encoded.len() > INLINE_LIMIT
            || self.encoded.retained_memory_bytes() == 0
    }

    pub(crate) fn matches(
        &self,
        budget: &SharedImageResourceBudget,
        metadata: RasterImageMetadata,
    ) -> bool {
        self.cache.budget.shares_domain(budget) && self.metadata == metadata
    }

    pub(crate) fn cached_result(&self) -> Option<bool> {
        let key = (*self.key.try_lock()?)?;
        match self
            .cache
            .index
            .lock()
            .entries
            .to_back(&(key, Variant::Level(self.dimensions())))?
        {
            Pixels::Ready(_) => Some(true),
            Pixels::Invalid => Some(false),
        }
    }

    #[cfg(test)]
    pub(crate) fn prime(&self, decoded: PixelLease) {
        let (key, _) = self.content().unwrap();
        self.cache.index.lock().entries.insert(
            (key, Variant::Level(self.dimensions())),
            Pixels::Ready(decoded),
        );
    }

    pub(crate) fn request_pixels(
        self: &Arc<Self>,
        runner: crate::network::RendererResourceTaskRunner,
        complete: impl FnOnce(bool) + Send + 'static,
    ) -> bool {
        // A batch owns one admission, regardless of how many callers are
        // waiting for this source. Each caller still checks its own request
        // and realm on delivery. Never invoke a completion under the lock.
        let mut pending = self.pending_decode.lock();
        if let Some(batch) = pending.upgrade() {
            batch.lock().push(Box::new(complete));
            return true;
        }
        if let Some(ready) = self.cached_result() {
            drop(pending);
            complete(ready);
            return true;
        }
        let Ok(job) = self.cache.budget.admit_job(size_of::<Arc<RasterSource>>()) else {
            return false;
        };
        let batch = Arc::new(PixelBatch::new(vec![Box::new(complete)]));
        *pending = Arc::downgrade(&batch);
        drop(pending);
        let weak = Arc::downgrade(self);
        runner.spawn(async move {
            let (_slot, reservation) = job.start().await;
            drop(reservation);
            let ready = if let Some(source) = weak.upgrade() {
                let ready = source.warm_pixels().await;
                // Close registration before draining. Dropping a cancelled
                // task also expires the weak registration automatically.
                *source.pending_decode.lock() = std::sync::Weak::new();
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

    async fn warm_pixels(self: &Arc<Self>) -> bool {
        loop {
            if let Some(ready) = self.cached_result() {
                return ready;
            }
            let worker = self.clone();
            match self
                .cache
                .run_blocking(move || {
                    Ok(worker.try_pixels(RasterDecodePlan::new(worker.metadata, 1.), |_| ()))
                })
                .await
            {
                Ok(Err(AcquisitionError::Busy(progress))) => progress.await,
                Ok(Ok(ready)) => return ready.is_some(),
                _ => return false,
            }
        }
    }

    fn paint_pixels(&self, plan: RasterDecodePlan) -> Result<Option<PixelLease>, ImageUnavailable> {
        loop {
            match self.try_pixels(plan, Arc::clone) {
                Ok(pixels) => return Ok(pixels),
                Err(AcquisitionError::Busy(progress)) => progress.wait(),
                Err(AcquisitionError::Unavailable(reason)) => return Err(reason),
            }
        }
    }

    fn try_pixels<T>(
        &self,
        plan: RasterDecodePlan,
        consume: impl FnOnce(&PixelLease) -> T,
    ) -> Result<Option<T>, AcquisitionError> {
        let (content, input) = self.content()?;
        let cache = &self.cache;
        let mut index = cache.index.lock();
        let full = (content, Variant::Level(self.dimensions()));
        let level = plan.region().map(|region| {
            Variant::Level((
                self.metadata.width / region.divisor,
                self.metadata.height / region.divisor,
            ))
        });
        for variant in std::iter::once(Variant::from(plan)).chain(level) {
            let key = (content, variant);
            match index.entries.to_back(&key) {
                Some(Pixels::Ready(p)) => return Ok(Some(consume(p))),
                Some(Pixels::Invalid) => return Ok(None),
                None => {}
            }
            if let Some(done) = index.producers.get(&key) {
                return Err(AcquisitionError::Busy(done.listen()));
            }
        }
        let Some((plan, permit, original)) = index.admit(&cache.budget, plan, full) else {
            // Pins held by this very scene cannot be waited on. Only other
            // producers can finish independently and free a reservation.
            if index.producers.is_empty() {
                return Err(ImageUnavailable::PixelBudget.into());
            }
            return Err(AcquisitionError::Busy(cache.progress.listen()));
        };
        let key = (content, Variant::from(plan));
        index.producers.insert(key, Event::new());
        drop(index);
        let mut producer = Producer {
            cache,
            key,
            result: None,
        };
        let pixels = if let Some(original) = original {
            let data = plan
                .reduce_original(&original)
                .ok_or(ImageUnavailable::Input)?;
            Pixels::Ready(Arc::new(Resident { data, permit }))
        } else {
            self.decode(input, plan, permit)?
        };
        let result = match &pixels {
            Pixels::Ready(p) => Some(consume(p)),
            Pixels::Invalid => None,
        };
        producer.result = Some(pixels);
        Ok(result)
    }

    fn decode(
        &self,
        input: Option<DecodeInput>,
        plan: RasterDecodePlan,
        mut permit: ImageDecodedBytesPermit,
    ) -> Result<Pixels, ImageUnavailable> {
        let input = match input {
            Some(input) => input,
            None => self.read_input()?,
        };
        let snapshot = &input.snapshot;
        let result = match plan.decode_once(snapshot) {
            Ok(Some(image)) => Ok(image),
            Err(error) => Err(error),
            Ok(None) => {
                drop(permit);
                let fallback = plan.full_decode_fallback().expect("scaled decode");
                permit = self
                    .cache
                    .reserve(fallback.peak_rgba_bytes())
                    .map_err(|_| ImageUnavailable::PixelBudget)?;
                fallback.decode(snapshot)
            }
        };
        let image = match result {
            Ok(image) => image,
            Err(error) => {
                tracing::debug!(%error, "invalid image pixel stream");
                return Ok(Pixels::Invalid);
            }
        };
        permit.shrink_to(image.rgba.len());
        permit.record_raster(self.metadata, snapshot.len(), &image);
        Ok(Pixels::Ready(Arc::new(Resident {
            data: image,
            permit,
        })))
    }
}

impl PaintImageSource for RasterSource {
    fn dimensions(&self) -> (u32, u32) {
        (self.metadata.width, self.metadata.height)
    }

    fn is_drawable(&self) -> Result<bool, ImageUnavailable> {
        if let Some(key) = *self.key.lock()
            && let Some(valid) = self
                .cache
                .index
                .lock()
                .users
                .get(&key)
                .and_then(|u| u.drawable)
        {
            return Ok(valid);
        }
        // A border with no visible slices still needs a corrupt-image fallback.
        Ok(self.pixels()?.is_some())
    }

    fn pixels_at_scale(&self, scale: f64) -> Result<Option<PixelLease>, ImageUnavailable> {
        self.paint_pixels(RasterDecodePlan::new(self.metadata, scale))
    }

    fn pixels_for_region(
        &self,
        region: RasterRegion,
    ) -> Result<Option<PixelLease>, ImageUnavailable> {
        let Some(plan) = RasterDecodePlan::for_region(self.metadata, region) else {
            return self.pixels_at_scale(region.scale());
        };
        let Some(pixels) = self.paint_pixels(plan)? else {
            return Ok(None);
        };
        if (pixels.width, pixels.height) == plan.dimensions() {
            return Ok(Some(pixels));
        }
        // Vello converts the entire brush to premultiplied pixels at each
        // draw. Copy just the visible rows from the shared level when there
        // is room. This temporary brush never enters the cache.
        let Ok(permit) = self.cache.budget.reserve_decoded(plan.output_bytes()) else {
            return Ok(Some(pixels));
        };
        let mut rgba = Vec::with_capacity(plan.output_bytes());
        let stride = pixels.width as usize * 4;
        let x = region.x as usize * 4;
        let end = x + region.width as usize * 4;
        for row in pixels
            .rgba
            .chunks_exact(stride)
            .skip(region.y as usize)
            .take(region.height as usize)
        {
            rgba.extend_from_slice(&row[x..end]);
        }
        let data = moli_image::RgbaImage::try_new(region.width, region.height, rgba)
            .map_err(|_| ImageUnavailable::Input)?;
        Ok(Some(Arc::new(Resident { data, permit })))
    }
}

impl Drop for RasterSource {
    fn drop(&mut self) {
        let Some(key) = *self.key.get_mut() else {
            return;
        };
        let mut index = self.cache.index.lock();
        let users = index.users.get_mut(&key).expect("live raster source");
        users.sources -= 1;
        if users.sources == 0 {
            let regions = users.last_region.is_some();
            index.users.remove(&key);
            if regions {
                index.entries.retain(|(content, _), _| *content != key);
            } else {
                for size in levels(self.dimensions()) {
                    index.entries.remove(&(key, Variant::Level(size)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;
    use moli_image::RgbaImage;
    fn source(cache: &Arc<RasterCache>, red: u8) -> Arc<RasterSource> {
        let image = RgbaImage::try_new(1, 1, vec![red, 0, 0, 255]).unwrap();
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let metadata = moli_image::probe_raster_image(&bytes).unwrap();
        RasterSource::new(
            cache.clone(),
            moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes),
            metadata,
        )
        .unwrap()
    }

    #[test]
    fn retained_storage_is_charged_once_and_pressure_never_drops_a_live_input() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let a = source(&cache, 7);
        let b = RasterSource::new(cache.clone(), a.encoded.clone(), a.metadata).unwrap();
        let charge = a.encoded.retained_memory_bytes();
        assert_eq!(cache.sources.resident_bytes(), charge);
        drop(a);
        assert_eq!(cache.sources.resident_bytes(), charge);
        drop(b);
        assert_eq!(cache.sources.resident_bytes(), 0);

        let mut cache = cache;
        Arc::get_mut(&mut cache).unwrap().sources = ImageResidencyBudget::new(0);
        let image = RgbaImage::try_new(1, 1, vec![255; 4]).unwrap();
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let metadata = moli_image::probe_raster_image(&bytes).unwrap();
        let resident =
            moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes.clone());
        assert!(RasterSource::new(cache.clone(), resident, metadata).is_err());
        let manager = moli_parkable_image::ParkableImageManager::new(
            Some(moli_disk_pool::DiskPool::new(None).unwrap()),
            moli_parkable_image::ParkableImagePolicy {
                min_size_to_park: 1,
                ..Default::default()
            },
        );
        let source =
            RasterSource::new(cache.clone(), manager.from_frozen_bytes(bytes), metadata).unwrap();
        assert_eq!(manager.diagnostics().parked_count, 1);
        assert_eq!(source.pixels().unwrap().unwrap().image(), &image);
        assert_eq!(manager.diagnostics().parked_count, 1);
    }

    #[test]
    fn pressure_evicts_the_oldest_unpinned_entry_after_a_cache_hit() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let _pressure = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 12)
            .unwrap();
        let [a, b, c, d] = [1, 2, 3, 4].map(|red| source(&cache, red));
        let pinned = a.pixels().unwrap().unwrap();
        drop(b.pixels().unwrap());
        drop(c.pixels().unwrap());
        drop(b.pixels().unwrap());
        drop(d.pixels().unwrap());
        assert!(Arc::ptr_eq(&pinned, &a.pixels().unwrap().unwrap()));
        drop(b.pixels().unwrap());
        assert_eq!(cache.budget.raster_stats().0, 4);
        drop(c.pixels().unwrap());
        assert_eq!(cache.budget.raster_stats().0, 5);
    }

    #[test]
    fn duplicate_waits_only_for_its_own_surface_even_if_another_key_finishes() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let first = source(&cache, 7);
        let duplicate = source(&cache, 7);
        let unrelated = source(&cache, 8);
        let plan = RasterDecodePlan::new(first.metadata, 1.);
        let subscribe = || match duplicate.try_pixels(plan, |_| ()) {
            Err(AcquisitionError::Busy(done)) => done,
            _ => panic!("a duplicate must join the running producer"),
        };
        let done = first
            .try_pixels(plan, |_| {
                let before = subscribe();
                drop(unrelated.pixels().unwrap().unwrap());
                assert!(before.wait_timeout(std::time::Duration::ZERO).is_none());
                subscribe()
            })
            .unwrap()
            .unwrap();
        // Completion can race ahead of the actual wait on another thread.
        assert!(done.wait_timeout(std::time::Duration::ZERO).is_some());
        assert_eq!(duplicate.pixels().unwrap().unwrap().rgba, [7, 0, 0, 255]);
        assert_eq!(cache.budget.raster_stats().0, 2);
    }

    #[test]
    fn blocking_reads_wait_only_for_independent_producers_under_pressure() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let _pressure = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 4)
            .unwrap();
        let a = source(&cache, 7);
        let b = source(&cache, 8);
        let (started, waiting) = std::sync::mpsc::channel();
        let (resume, gate) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let producer = scope.spawn(move || {
                a.try_pixels(RasterDecodePlan::new(a.metadata, 1.), |_| {
                    started.send(()).unwrap();
                    gate.recv().unwrap();
                })
                .unwrap()
                .unwrap();
                a
            });
            waiting.recv().unwrap();
            assert!(matches!(
                b.try_pixels(RasterDecodePlan::new(b.metadata, 1.), |_| ()),
                Err(AcquisitionError::Busy(_))
            ));
            let consumer = scope.spawn(|| b.pixels().unwrap().unwrap());
            resume.send(()).unwrap();
            let a = producer.join().unwrap();
            let pixels = consumer.join().unwrap();
            assert_eq!(pixels.rgba, [8, 0, 0, 255]);
            // A live lease held by the caller is not an in-flight decode.
            assert!(a.pixels().is_err());
        });
        assert_eq!(cache.budget.raster_stats().0, 2);
    }

    #[test]
    fn canvas_patterns_and_byte_views_release_the_charge_on_the_last_drop() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let image = source(&cache, 7);
        let pixels = image.pixels().unwrap().unwrap();
        let brush: Arc<dyn AsRef<[u8]> + Send + Sync> = pixels.clone();
        let pattern =
            moli_canvas::PatternTile::new(pixels, moli_canvas::PatternRepetition::Repeat).unwrap();
        drop(image);
        assert!(cache.index.lock().entries.is_empty());
        assert_eq!(brush.as_ref().as_ref(), &[7, 0, 0, 255]);
        drop(brush);
        assert_eq!(cache.budget.counters().2, 4);
        drop(pattern);
        assert_eq!(cache.budget.counters().2, 0);
    }

    #[test]
    fn pinned_pixels_survive_pressure_and_cold_reads_need_no_page() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let _pressure = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 4)
            .unwrap();
        let a = source(&cache, 7);
        let b = source(&cache, 8);
        let read = a.pixels().unwrap().unwrap();
        assert!(b.pixels().is_err());
        assert_eq!(read.rgba, [7, 0, 0, 255]);
        drop(read);
        for red in [8, 7, 8, 7] {
            let image = if red == 7 { &a } else { &b };
            assert_eq!(image.pixels().unwrap().unwrap().rgba, [red, 0, 0, 255]);
        }
        assert_eq!(
            cache.budget.raster_stats(),
            (5, 20, MAX_RETAINED_IMAGE_DECODED_BYTES)
        );
        drop((a, b));
        assert_eq!(
            cache.budget.counters().2,
            MAX_RETAINED_IMAGE_DECODED_BYTES - 4
        );
    }

    #[test]
    fn a_thumbnail_only_expands_its_reservation_for_a_full_frame_fallback() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let manager = moli_parkable_image::ParkableImageManager::default();
        let source = |bytes: Vec<u8>| {
            let metadata = moli_image::probe_raster_image(&bytes).unwrap();
            RasterSource::new(cache.clone(), manager.from_frozen_bytes(bytes), metadata).unwrap()
        };
        let rgba = RgbaImage::try_new(64, 64, vec![255; 64 * 64 * 4]).unwrap();
        let direct = source(moli_image::encode_png(&rgba).unwrap().bytes);
        let mut bytes = vec![];
        let mut encoder = png::Encoder::new(&mut bytes, 64, 64);
        encoder.set_color(png::ColorType::Grayscale);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[77; 64 * 64])
            .unwrap();
        let full = source(bytes);
        let thumb = 8 * 8 * 4;
        let pressure = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 2 * thumb - 8 * 16)
            .unwrap();
        let first = direct.pixels_at_scale(0.125).unwrap().unwrap();
        assert_eq!(first.rgba.len(), thumb);
        assert!(full.pixels_at_scale(0.125).is_err());
        assert_eq!(cache.budget.raster_stats().0, 1);
        drop(pressure);
        let gray = full.pixels_at_scale(0.125).unwrap().unwrap();
        assert_eq!(&gray.rgba[..4], &[77, 77, 77, 255]);
        assert_eq!(cache.budget.counters().2, 2 * thumb);
    }

    #[test]
    fn size_variants_charge_intermediate_and_retire_with_the_last_source() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let image = RgbaImage::try_new(5, 3, [67, 45, 80, 255].repeat(15)).unwrap();
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let metadata = moli_image::probe_raster_image(&bytes).unwrap();
        let encoded = moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes);
        let source = RasterSource::new(cache.clone(), encoded.clone(), metadata).unwrap();
        let alias = RasterSource::new(cache.clone(), encoded, metadata).unwrap();
        // 60 bytes for the original plus 24 for the 3x2 output.
        let pressure = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 83)
            .unwrap();
        assert!(source.pixels_at_scale(0.5).is_err());
        assert_eq!(cache.budget.raster_stats().0, 0);
        drop(pressure);
        let half = source.pixels_at_scale(0.5).unwrap().unwrap();
        assert_eq!((half.width, half.height), (3, 2));
        assert_eq!(cache.budget.counters().2, 24);
        assert!(Arc::ptr_eq(
            &half,
            &alias.pixels_at_scale(0.26).unwrap().unwrap()
        ));
        let occupied = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 24)
            .unwrap();
        assert!(source.is_drawable().unwrap());
        assert_eq!(cache.budget.raster_stats().0, 1);
        drop(occupied);
        assert_eq!(source.pixels().unwrap().unwrap().image(), &image);
        assert_eq!(alias.pixels_at_scale(0.125).unwrap().unwrap().width, 1);
        assert_eq!(cache.budget.counters().2, 24 + 60 + 4);
        drop(source);
        // The last level was derived from the cached original.
        assert_eq!(cache.budget.raster_stats().0, 2);
        assert_eq!(cache.index.lock().entries.len(), 3);
        drop(alias);
        assert!(cache.index.lock().entries.is_empty());
        assert_eq!(cache.budget.counters().2, 24);
        drop(half);
        assert_eq!(cache.budget.counters().2, 0);
    }

    #[test]
    fn border_fallback_reuses_the_drawability_of_the_painted_tile() {
        use moli_layout::{
            PaintBorderColors, PaintColor, PaintEdgeSizes, PaintFragment, PaintImageResource,
            PaintImageSampling, PaintRect, PaintSnapshot, PaintTileAxis, PaintTileGrid,
            PaintTileSource, PaintTiles, PaintTransform2D, PaintViewport,
        };

        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let image = RgbaImage::try_new(128, 128, [221, 21, 19, 255].repeat(128 * 128)).unwrap();
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let metadata = moli_image::probe_raster_image(&bytes).unwrap();
        let encoded = moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes);
        let source = RasterSource::new(cache.clone(), encoded, metadata).unwrap();
        let mut frame = PaintSnapshot::new(PaintViewport::new(16, 16, 1.), PaintColor::WHITE);
        let id = frame.add_image(PaintImageResource::Source(source));
        let axis = PaintTileAxis::new(0., 16., 16., 1);
        let rect = PaintRect::new(0., 0., 16., 16.);
        frame.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
            source: PaintTileSource::Image(id, PaintImageSampling::Linear),
            source_rect: PaintRect::new(0., 0., 128., 128.),
            grid: PaintTileGrid {
                x: axis,
                y: axis,
                coverage: rect,
                snap_tiles: true,
            },
            transform: PaintTransform2D::IDENTITY,
        })));
        frame.push_fragment(PaintFragment::Border {
            fallback_for: Some(id),
            rect,
            widths: PaintEdgeSizes::new(4., 4., 4., 4.),
            colors: PaintBorderColors::all(PaintColor::BLACK),
            styles: Default::default(),
            radii: Default::default(),
            transform: PaintTransform2D::IDENTITY,
        });
        let result = moli_paint::raster_snapshot(&frame).unwrap();
        assert_eq!(&result.rgba[..4], &[221, 21, 19, 255]);
        assert_eq!(cache.budget.raster_stats().0, 1);
        assert_eq!(cache.budget.counters().2, 16 * 16 * 4);
    }

    #[test]
    fn shared_backing_and_original_supply_levels_without_reading_encoded_bytes() {
        use crate::resource::image_budget::MAX_QUEUED_IMAGE_BYTES;
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let image = RgbaImage::try_new(32, 32, (0..4096).map(|i| (i * 13 + i / 7) as u8).collect())
            .unwrap();
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let metadata = moli_image::probe_raster_image(&bytes).unwrap();
        let expected = RasterDecodePlan::new(metadata, 0.25)
            .decode(&bytes)
            .unwrap();
        let manager = moli_parkable_image::ParkableImageManager::new(
            Some(moli_disk_pool::DiskPool::new(None).unwrap()),
            moli_parkable_image::ParkableImagePolicy {
                min_size_to_park: 1,
                ..Default::default()
            },
        );
        let encoded = manager.from_frozen_bytes(bytes);
        let source = RasterSource::new(cache.clone(), encoded.clone(), metadata).unwrap();
        let alias = RasterSource::new(cache.clone(), encoded.clone(), metadata).unwrap();
        assert_eq!(encoded.cached_digest(), None);
        let full = source.pixels().unwrap().unwrap();
        assert!(encoded.cached_digest().is_some());
        manager.force_park_images();
        assert_eq!(manager.diagnostics().parked_count, 1);
        let _pressure = cache.budget.reserve_queued(MAX_QUEUED_IMAGE_BYTES).unwrap();
        let window = RasterRegion {
            divisor: 1,
            x: 2,
            y: 1,
            width: 3,
            height: 7,
        };
        let free = MAX_RETAINED_IMAGE_DECODED_BYTES - cache.budget.counters().2;
        let tight = cache.budget.reserve_decoded(free).unwrap();
        assert!(Arc::ptr_eq(
            &full,
            &alias.pixels_for_region(window).unwrap().unwrap()
        ));
        drop(tight);
        assert!(Arc::ptr_eq(&full, &alias.pixels().unwrap().unwrap()));
        assert_eq!(
            alias.pixels_at_scale(0.25).unwrap().unwrap().image(),
            &expected
        );
        let thumb = alias.pixels_at_scale(0.25).unwrap().unwrap();
        let reduced = RasterRegion {
            divisor: 4,
            x: 1,
            y: 1,
            width: 3,
            height: 4,
        };
        let cropped = source.pixels_for_region(reduced).unwrap().unwrap();
        assert_eq!((cropped.width, cropped.height), (3, 4));
        for row in 0..4 {
            let start = (8 * (row + 1) + 1) * 4;
            assert_eq!(
                &cropped.rgba[row * 12..(row + 1) * 12],
                &expected.rgba[start..start + 12]
            );
        }
        drop(cropped);
        let free = MAX_RETAINED_IMAGE_DECODED_BYTES - cache.budget.counters().2;
        let tight = cache.budget.reserve_decoded(free).unwrap();
        assert!(Arc::ptr_eq(
            &thumb,
            &source.pixels_for_region(reduced).unwrap().unwrap()
        ));
        drop(tight);
        assert_eq!(cache.budget.raster_stats().0, 1);
        drop(thumb);
        drop(full);
        while cache.index.lock().evict_one() {}
        assert!(source.is_drawable().unwrap());
        assert_eq!(cache.budget.counters().2, 0);
    }

    #[test]
    fn clipped_png_matches_its_level_with_a_window_only_budget() {
        use moli_layout::{
            PaintColor, PaintFragment, PaintImage, PaintImageResource, PaintImageSampling,
            PaintRect, PaintSnapshot, PaintTransform2D, PaintViewport,
        };
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let image = RgbaImage::try_new(
            128,
            128,
            (0..65536).map(|i| (i * 37 + i / 71) as u8).collect(),
        )
        .unwrap();
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let metadata = moli_image::probe_raster_image(&bytes).unwrap();
        let half = RasterDecodePlan::new(metadata, 0.5).decode(&bytes).unwrap();
        let encoded = moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes);
        let source = RasterSource::new(cache.clone(), encoded, metadata).unwrap();
        const WINDOW: usize = 18 * 18 * 4;
        for (reference, sampling, scratch, y) in [
            (&image, PaintImageSampling::Linear, 0, 81.),
            (&image, PaintImageSampling::Nearest, 0, 81.),
            (&half, PaintImageSampling::Linear, 18 * 16, 25.),
        ] {
            while cache.index.lock().evict_one() {}
            let _pressure = cache
                .budget
                .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - WINDOW - scratch)
                .unwrap();
            let size = reference.width as f32;
            for x in [9., size - 37.] {
                let mut frame =
                    PaintSnapshot::new(PaintViewport::new(16, 16, 1.), PaintColor::WHITE);
                let id = frame.add_image(PaintImageResource::Source(source.clone()));
                frame.push_fragment(PaintFragment::Image(PaintImage {
                    image: id,
                    destination: PaintRect::new(-x, -y, size, size),
                    sampling,
                    transform: PaintTransform2D::IDENTITY,
                }));
                let cropped = moli_paint::raster_snapshot(&frame).unwrap();
                frame.images[0] = PaintImageResource::Pixels(Arc::new(reference.clone()));
                assert_eq!(
                    cropped.rgba,
                    moli_paint::raster_snapshot(&frame).unwrap().rgba
                );
                assert_eq!(
                    cache.budget.counters().2,
                    MAX_RETAINED_IMAGE_DECODED_BYTES - scratch
                );
            }
        }
        assert_eq!(cache.budget.raster_stats().1, 6 * WINDOW as u64);
        drop(source);
        assert!(cache.index.lock().entries.is_empty());
    }

    #[test]
    fn successive_sprite_windows_share_one_level_when_it_fits() {
        let image = RgbaImage::try_new(128, 128, vec![111; 128 * 128 * 4]).unwrap();
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let metadata = moli_image::probe_raster_image(&bytes).unwrap();
        let encoded = moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes);
        let window = |x| RasterRegion {
            divisor: 2,
            x,
            y: 1,
            width: 8,
            height: 8,
        };
        for tight in [false, true] {
            let cache = RasterCache::new(SharedImageResourceBudget::default());
            let _pressure = tight.then(|| {
                cache
                    .budget
                    .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - (2 * 8 * 8 * 4 + 8 * 16))
                    .unwrap()
            });
            let source = RasterSource::new(cache.clone(), encoded.clone(), metadata).unwrap();
            let read = |x| source.pixels_for_region(window(x)).unwrap().unwrap();
            let first = read(0);
            assert_eq!(first.width, 8);
            assert!(Arc::ptr_eq(&first, &read(0)));
            // The CPU renderer consumes the first brush before the next draw.
            drop(first);
            let second = read(8);
            assert_eq!(second.width, 8);
            if !tight {
                let retained = cache.budget.counters().2;
                for x in 9..45 {
                    assert_eq!(read(x).image(), second.image());
                }
                assert_eq!(cache.budget.counters().2, retained);
            }
            assert_eq!(cache.budget.raster_stats().0, 2);
            drop((second, source));
            assert!(cache.index.lock().entries.is_empty());
        }
    }

    #[test]
    fn captures_release_disjoint_rows_under_pressure_and_fail_on_unsplittable_overlap() {
        use moli_layout::{
            PaintColor, PaintFragment, PaintImage, PaintImageResource, PaintImageSampling,
            PaintRect, PaintSnapshot, PaintTransform2D, PaintViewport,
        };
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let _pressure = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 4)
            .unwrap();
        let mut frame = PaintSnapshot::new(PaintViewport::new(4, 8, 1.), PaintColor::WHITE);
        for (y, red) in [(0., 100), (4., 200)] {
            let image = frame.add_image(PaintImageResource::Source(source(&cache, red)));
            frame.push_fragment(PaintFragment::Image(PaintImage {
                image,
                destination: PaintRect::new(0., y, 4., 4.),
                sampling: PaintImageSampling::Nearest,
                transform: PaintTransform2D::IDENTITY,
            }));
        }
        let output = moli_paint::raster_snapshot(&frame).unwrap();
        assert_eq!(output.rgba[..64], [100, 0, 0, 255].repeat(16));
        assert_eq!(output.rgba[64..], [200, 0, 0, 255].repeat(16));
        // A taller-than-viewport capture can release brushes before the
        // next band, without first attempting an overcommitted full scene.
        frame.viewport = PaintViewport::new(4, 4, 1.);
        let before = cache.budget.raster_stats().0;
        assert_eq!(
            moli_paint::raster_snapshot(&frame).unwrap().rgba,
            output.rgba
        );
        assert_eq!(cache.budget.raster_stats().0 - before, 2);
        // A live external loan cannot be evicted to make room for the first row.
        let hold = frame.images[1].pixels().unwrap().unwrap();
        assert!(matches!(
            moli_paint::raster_snapshot(&frame),
            Err(moli_paint::PaintError::ImageBudget)
        ));
        drop(hold);
        assert_eq!(
            moli_paint::raster_snapshot(&frame).unwrap().rgba,
            output.rgba
        );
    }

    #[test]
    fn concurrent_independent_sources_share_one_producer() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let sources = (0..8).map(|_| source(&cache, 1)).collect::<Vec<_>>();
        let gate = std::sync::Barrier::new(sources.len());
        std::thread::scope(|scope| {
            let threads = sources
                .iter()
                .map(|source| {
                    scope.spawn(|| {
                        gate.wait();
                        source.pixels().unwrap().unwrap()
                    })
                })
                .collect::<Vec<_>>();
            let images = threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect::<Vec<_>>();
            assert!(images.iter().all(|image| Arc::ptr_eq(image, &images[0])));
        });
        assert_eq!(cache.budget.raster_stats(), (1, 4, 4));
    }
}
