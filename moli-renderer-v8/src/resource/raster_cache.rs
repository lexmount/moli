//! Page-independent raster acquisition for immutable paint sources. A cache
//! miss can be satisfied on the caller's thread, including after page teardown.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, OnceLock},
};

use event_listener::{Event, EventListener, Listener};
use hashlink::LinkedHashMap;
use moli_image::{PixelLease, RasterDecodePlan, RasterImageMetadata, RasterRegion};
use moli_layout::{ImageUnavailable, PaintImageSource};
use moli_parkable_image::{ImageResidencyBudget, ParkableImage, RetainedImage};
use parking_lot::Mutex;
use smallvec::SmallVec;

use super::{
    Resident,
    image_budget::{ImageDecodedBytesPermit, ImageResourceBudgetError, SharedImageResourceBudget},
};

const MAX_ENTRIES: usize = 4096;
const SOURCE_MEMORY_LIMIT: usize = 256 * 1024 * 1024;
const IMAGE_DECODE_CONCURRENCY: usize = 4;
const MAX_SHARED_LEVEL_BYTES: usize =
    super::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES / IMAGE_DECODE_CONCURRENCY;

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
    // Most content has just one resident level.
    variants: SmallVec<[Variant; 1]>,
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
    fn insert(&mut self, key: PixelKey, pixels: Pixels) {
        let usage = self.users.get_mut(&key.0).expect("live raster source");
        // Eviction does not change whether a border needs a fallback.
        usage.drawable = Some(matches!(pixels, Pixels::Ready(_)) || usage.drawable == Some(true));
        if self.entries.insert(key, pixels).is_none() {
            usage.variants.push(key.1);
        }
    }

    fn evict_one(&mut self) -> bool {
        let key = self.entries.iter().find_map(|(&key, entry)| match entry {
            Pixels::Ready(p) if Arc::strong_count(p) > 1 => None,
            _ => Some(key),
        });
        let Some(key) = key else { return false };
        self.evict(key);
        true
    }

    fn evict(&mut self, key: PixelKey) {
        self.entries.remove(&key);
        let usage = self.users.get_mut(&key.0).expect("live raster source");
        usage.variants.retain(|v| *v != key.1);
    }

    fn admit(
        &mut self,
        budget: &SharedImageResourceBudget,
        plan: RasterDecodePlan,
        level: Option<RasterDecodePlan>,
        full: PixelKey,
    ) -> Option<(
        RasterDecodePlan,
        ImageDecodedBytesPermit,
        Option<PixelLease>,
    )> {
        if self.producers.len() >= IMAGE_DECODE_CONCURRENCY {
            return None;
        }
        let original = if plan.can_reuse_original()
            && let Some(Pixels::Ready(p)) = self.entries.to_back(&full)
        {
            Some(p)
        } else {
            None
        };
        // Share an ordinary sprite sheet from the first draw. Never displace
        // another surface or exceed one worker's share just to expand a window.
        if let Some(level) = level {
            // Filtering a cached original needs no decoder scanline storage.
            let bytes = if original.is_some() {
                level.output_bytes()
            } else {
                level.peak_rgba_bytes()
            };
            if bytes <= MAX_SHARED_LEVEL_BYTES
                && let Ok(permit) = budget.reserve_decoded(bytes)
            {
                return Some((level, permit, original.cloned()));
            }
        }
        // Pin the original only if the reduced output fits alongside it.
        if let Some(original) = original
            && let Ok(permit) = budget.reserve_decoded(plan.output_bytes())
        {
            return Some((plan, permit, Some(original.clone())));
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
        if let Ok(permit) = budget.reserve_decoded(bytes) {
            return Ok(permit);
        }
        // All new decoded reservations hold the index lock. Concurrent drops
        // can only increase headroom. Don't discard idle surfaces for a
        // request that still couldn't fit alongside active leases.
        let needed = bytes.saturating_sub(budget.decoded_headroom());
        let (victims, missing) = self.idle_surfaces(needed);
        if missing != 0 {
            return Err(ImageResourceBudgetError::DecodedByteLimit);
        }
        for key in victims {
            self.evict(key);
        }
        budget.reserve_decoded(bytes)
    }

    fn idle_surfaces(&self, mut needed: usize) -> (SmallVec<[PixelKey; 1]>, usize) {
        let mut victims = SmallVec::<[PixelKey; 1]>::new();
        for (&key, entry) in &self.entries {
            if needed == 0 {
                break;
            }
            if let Pixels::Ready(pixels) = entry
                && Arc::strong_count(pixels) == 1
            {
                victims.push(key);
                needed = needed.saturating_sub(pixels.rgba.len());
            }
        }
        (victims, needed)
    }
}

static PROCESS_POOL: OnceLock<Arc<RasterPool>> = OnceLock::new();

/// A periodic moderate notification should stop at the low-water mark even
/// if several isolates report it together. Critical pressure asks for zero.
pub(crate) fn trim_idle_pixels(target: usize) {
    if let Some(pool) = PROCESS_POOL.get() {
        pool.trim_to(target);
    }
}

/// Keep response identity, pending jobs and completions local to each page.
pub(crate) struct RasterCache {
    pub(crate) budget: SharedImageResourceBudget,
    pool: Arc<RasterPool>,
}

/// Only immutable content and resource limits are shared across pages.
struct RasterPool {
    budget: SharedImageResourceBudget,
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
        let mut index = self.cache.pool.index.lock();
        let done = index.producers.remove(&self.key).expect("live producer");
        if let Some(result) = self.result.take() {
            index.insert(self.key, result);
        }
        drop(index);
        done.notify(usize::MAX);
        self.cache.pool.progress.notify(usize::MAX);
    }
}

impl RasterPool {
    fn new(budget: SharedImageResourceBudget) -> Arc<Self> {
        Arc::new(Self {
            budget,
            index: Mutex::default(),
            sources: ImageResidencyBudget::new(SOURCE_MEMORY_LIMIT),
            progress: Event::new(),
            workers: Arc::new(tokio::sync::Semaphore::new(IMAGE_DECODE_CONCURRENCY)),
        })
    }

    fn trim_to(&self, target: usize) {
        let mut index = self.index.lock();
        let used =
            super::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES - self.budget.decoded_headroom();
        let (victims, _) = index.idle_surfaces(used.saturating_sub(target));
        for key in victims {
            index.evict(key);
        }
    }

    fn page(self: &Arc<Self>) -> Arc<RasterCache> {
        Arc::new(RasterCache {
            budget: self.budget.new_queue(),
            pool: self.clone(),
        })
    }
}

impl RasterCache {
    pub(crate) fn for_page() -> Arc<Self> {
        PROCESS_POOL
            .get_or_init(|| RasterPool::new(Default::default()))
            .page()
    }

    #[cfg(test)]
    pub(crate) fn new(budget: SharedImageResourceBudget) -> Arc<Self> {
        // Allow an isolated pool to use the caller's exact queue in tests.
        Arc::new(Self {
            pool: RasterPool::new(budget.clone()),
            budget,
        })
    }

    pub(crate) fn reserve(
        &self,
        bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        self.pool.index.lock().reserve(&self.budget, bytes)
    }

    pub(crate) fn reserve_without_eviction(
        &self,
        bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        let _index = self.pool.index.lock();
        self.budget.reserve_decoded(bytes)
    }

    pub(crate) async fn reserve_for_svg(
        &self,
        bytes: usize,
        evict_idle: bool,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        loop {
            let progress = {
                let mut index = self.pool.index.lock();
                let result = if evict_idle {
                    index.reserve(&self.budget, bytes)
                } else {
                    self.budget.reserve_decoded(bytes)
                };
                if result.is_ok() || index.producers.is_empty() {
                    return result;
                }
                self.pool.progress.listen()
            };
            progress.await;
        }
    }

    pub(crate) async fn run_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let concurrency = self
            .pool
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
        self.pool
            .workers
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
    _permit: super::image_budget::ImageInputPermit,
}

type PixelCallback = Box<dyn FnOnce(bool) + Send>;
type PixelBatch = Mutex<Vec<PixelCallback>>;

pub(crate) struct RasterSource {
    pub(crate) encoded: RetainedImage,
    metadata: RasterImageMetadata,
    // The digest belongs to the immutable backing. Serialize just this
    // source's first read and registration, including after a failed read.
    registered: Mutex<bool>,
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
            .pool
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
        let retained = cache.pool.sources.try_retain(encoded)?;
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
            registered: Mutex::default(),
            pending_decode: Mutex::default(),
            cache,
        })
    }

    fn read_input(&self) -> Result<DecodeInput, ImageUnavailable> {
        let permit = self
            .cache
            .budget
            .reserve_input(self.encoded.len())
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
        let mut registered = self.registered.lock();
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
        if !*registered {
            self.cache
                .pool
                .index
                .lock()
                .users
                .entry(content)
                .or_default()
                .sources += 1;
            *registered = true;
        }
        // A parked response must only be read once on a cold miss.
        Ok((content, input))
    }

    fn cached_content(&self) -> Option<Content> {
        Some(Content {
            digest: self.encoded.cached_digest()?,
            metadata: self.metadata,
        })
    }

    pub(crate) fn matches(
        &self,
        budget: &SharedImageResourceBudget,
        metadata: RasterImageMetadata,
    ) -> bool {
        self.cache.budget.same_queue(budget) && self.metadata == metadata
    }

    pub(crate) fn cached_result(&self) -> Option<bool> {
        // Script probes never contend with a worker, even during pressure
        // cleanup. A busy lookup is handled by the normal asynchronous job.
        if !*self.registered.try_lock()? {
            return None;
        }
        let key = self.cached_content()?;
        match self
            .cache
            .pool
            .index
            .try_lock()?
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
        self.cache.pool.index.lock().insert(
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
        let mut index = cache.pool.index.lock();
        let full = (content, Variant::Level(self.dimensions()));
        let level = plan
            .region()
            .map(|r| RasterDecodePlan::new(self.metadata, r.scale()));
        for candidate in std::iter::once(plan).chain(level) {
            let key = (content, Variant::from(candidate));
            match index.entries.to_back(&key) {
                Some(Pixels::Ready(p)) => return Ok(Some(consume(p))),
                Some(Pixels::Invalid) => return Ok(None),
                None => {}
            }
            if let Some(done) = index.producers.get(&key) {
                return Err(AcquisitionError::Busy(done.listen()));
            }
        }
        let admission = index.admit(&cache.pool.budget, plan, level, full);
        // Only take a slot after the byte reservation succeeds. Evicting to
        // make room for the pixels may already have freed one.
        let Some((plan, permit, original)) = admission.filter(|_| {
            index.entries.len() + index.producers.len() < MAX_ENTRIES || index.evict_one()
        }) else {
            // Pins held by this very scene cannot be waited on. Only other
            // producers can finish independently and free a reservation.
            if index.producers.is_empty() {
                return Err(ImageUnavailable::PixelBudget.into());
            }
            return Err(AcquisitionError::Busy(cache.pool.progress.listen()));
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
        if let Some(key) = self.cached_content()
            && let Some(valid) = self
                .cache
                .pool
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
        let plan = RasterDecodePlan::for_region(self.metadata, region)
            .unwrap_or_else(|| RasterDecodePlan::new(self.metadata, region.scale()));
        self.paint_pixels(plan)
    }
}

impl Drop for RasterSource {
    fn drop(&mut self) {
        if !*self.registered.get_mut() {
            return;
        }
        let key = self.cached_content().expect("registered input");
        let mut index = self.cache.pool.index.lock();
        let Index { users, entries, .. } = &mut *index;
        let usage = users.get_mut(&key).expect("live raster source");
        usage.sources -= 1;
        if usage.sources == 0 {
            for &variant in &usage.variants {
                entries.remove(&(key, variant));
            }
            users.remove(&key);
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
        assert_eq!(cache.pool.sources.resident_bytes(), charge);
        drop(a);
        assert_eq!(cache.pool.sources.resident_bytes(), charge);
        drop(b);
        assert_eq!(cache.pool.sources.resident_bytes(), 0);

        let mut cache = cache;
        Arc::get_mut(&mut Arc::get_mut(&mut cache).unwrap().pool)
            .unwrap()
            .sources = ImageResidencyBudget::new(0);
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
    fn an_impossible_reservation_preserves_every_idle_surface() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let _pressure = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 12)
            .unwrap();
        let [a, b, c] = [1, 2, 3].map(|red| source(&cache, red));
        let pinned = a.pixels().unwrap().unwrap();
        drop(b.pixels().unwrap());
        drop(c.pixels().unwrap());

        assert!(cache.reserve(12).is_err());
        assert_eq!(cache.pool.index.lock().entries.len(), 3);
        drop(b.pixels().unwrap());
        drop(c.pixels().unwrap());
        assert_eq!(cache.budget.raster_stats().0, 3);

        drop(pinned);
        let _reservation = cache.reserve(12).unwrap();
        assert!(cache.pool.index.lock().entries.is_empty());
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
        assert!(cache.pool.index.lock().entries.is_empty());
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
        assert_eq!(cache.pool.index.lock().entries.len(), 3);
        drop(alias);
        assert!(cache.pool.index.lock().entries.is_empty());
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
        let _pressure = cache
            .budget
            .reserve_input(crate::resource::image_budget::MAX_INPUT_BYTES)
            .unwrap();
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
        let reduced = RasterRegion {
            divisor: 4,
            x: 1,
            y: 1,
            width: 3,
            height: 4,
        };
        // Exactly enough room for the reduced level and no scanline scratch.
        let tight = cache
            .budget
            .reserve_decoded(free - expected.rgba.len())
            .unwrap();
        let thumb = source.pixels_for_region(reduced).unwrap().unwrap();
        assert_eq!(thumb.image(), &expected);
        assert!(Arc::ptr_eq(
            &thumb,
            &alias.pixels_at_scale(0.25).unwrap().unwrap()
        ));
        drop(tight);
        assert_eq!(
            cache.budget.counters().2,
            full.rgba.len() + thumb.rgba.len()
        );
        assert_eq!(cache.budget.raster_stats().0, 1);
        drop(thumb);
        drop(full);
        while cache.pool.index.lock().evict_one() {}
        assert!(source.is_drawable().unwrap());
        assert_eq!(cache.budget.counters().2, 0);
    }

    #[test]
    fn clipped_png_matches_its_level_with_full_and_window_only_budgets() {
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
            for tight in [false, true] {
                while cache.pool.index.lock().evict_one() {}
                let _pressure = tight.then(|| {
                    cache
                        .budget
                        .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - WINDOW - scratch)
                        .unwrap()
                });
                let before = cache.budget.raster_stats().1;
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
                    let retained = if tight {
                        MAX_RETAINED_IMAGE_DECODED_BYTES - scratch
                    } else {
                        reference.rgba.len()
                    };
                    assert_eq!(cache.budget.counters().2, retained);
                    assert_eq!(
                        cache
                            .pool
                            .index
                            .lock()
                            .users
                            .values()
                            .next()
                            .unwrap()
                            .variants
                            .len(),
                        1
                    );
                }
                let bytes = if tight {
                    2 * WINDOW
                } else {
                    reference.rgba.len()
                };
                assert_eq!(cache.budget.raster_stats().1 - before, bytes as u64);
            }
        }
        drop(source);
        assert!(cache.pool.index.lock().entries.is_empty());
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
            assert!(Arc::ptr_eq(&first, &read(0)));
            if tight {
                assert_eq!(first.width, 8);
                assert!(!Arc::ptr_eq(&first, &read(8)));
                assert_eq!(cache.budget.raster_stats().0, 2);
            } else {
                assert_eq!(first.width, 64);
                for x in 1..45 {
                    assert!(Arc::ptr_eq(&first, &read(x)));
                }
                assert_eq!(cache.budget.raster_stats().0, 1);
            }
            drop((first, source));
            assert!(cache.pool.index.lock().entries.is_empty());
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
        // A smaller viewport must not change capture output or decode count.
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
    fn pressure_reclaims_oldest_idle_pixels_but_keeps_live_leases_and_sources() {
        let page = RasterCache::new(Default::default());
        let other = page.pool.page();
        let a = source(&page, 1);
        let b = source(&other, 2);
        let c = source(&page, 3);
        let pinned = a.pixels().unwrap().unwrap();
        drop(b.pixels().unwrap());
        drop(c.pixels().unwrap());
        page.pool.trim_to(8);
        assert_eq!(page.budget.counters().2, 8);
        assert_eq!(b.cached_result(), None);
        assert_eq!(c.cached_result(), Some(true));
        page.pool.trim_to(8);
        assert_eq!(page.budget.counters().2, 8);
        page.pool.trim_to(0);
        assert_eq!(page.budget.counters().2, 4);
        assert!(Arc::ptr_eq(&pinned, &a.pixels().unwrap().unwrap()));
        drop(pinned);
        page.pool.trim_to(0);
        assert_eq!(page.budget.counters().2, 0);
        assert_eq!(b.pixels().unwrap().unwrap().rgba, [2, 0, 0, 255]);
        assert_eq!(page.budget.raster_stats().0, 4);
    }

    #[test]
    fn process_pages_share_live_pixels_but_not_queues_or_responses() {
        let first = RasterCache::for_page();
        let second = RasterCache::for_page();
        assert!(!first.budget.same_queue(&second.budget));
        let a = source(&first, 88);
        let b = source(&second, 88);
        let different = source(&second, 89);
        assert!(!a.matches(&second.budget, a.metadata));
        let pixels = a.pixels().unwrap().unwrap();
        let other = b.pixels().unwrap().unwrap();
        assert!(Arc::ptr_eq(&pixels, &other));
        assert!(!Arc::ptr_eq(&pixels, &different.pixels().unwrap().unwrap()));
        drop((a, first));
        assert!(Arc::ptr_eq(&pixels, &b.pixels().unwrap().unwrap()));
        let key = b.cached_content().unwrap();
        drop(b);
        assert!(!second.pool.index.lock().users.contains_key(&key));
    }

    #[test]
    fn concurrent_independent_sources_share_one_producer() {
        let cache = RasterCache::new(SharedImageResourceBudget::default());
        let sources = (0..8)
            .map(|_| source(&cache.pool.page(), 1))
            .collect::<Vec<_>>();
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
