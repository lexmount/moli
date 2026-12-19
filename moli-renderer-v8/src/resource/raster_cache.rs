//! Page-independent raster acquisition for immutable paint sources. A cache
//! miss can be satisfied on the caller's thread, including after page teardown.

use std::{
    fmt,
    sync::{Arc, LazyLock},
};

use hashlink::LinkedHashMap;
use moli_image::{RasterDecodePlan, RasterImageMetadata, RgbaImage};
use moli_layout::{ImageUnavailable, PaintImageSource};
use moli_parkable_image::{ImageResidencyBudget, ParkableImage, RetainedImage};
use parking_lot::{Condvar, Mutex};

use super::{
    DecodedPixels,
    image_budget::{
        ImageDecodedBytesPermit, ImageResourceBudgetError, MAX_RETAINED_IMAGE_DECODED_BYTES,
        SharedImageResourceBudget,
    },
};

const MAX_ENTRIES: usize = 4096;
const SOURCE_MEMORY_LIMIT: usize = 256 * 1024 * 1024;
pub(crate) const IMAGE_DECODE_CONCURRENCY: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Content {
    digest: [u8; 32],
    metadata: RasterImageMetadata,
}

// These are whole, first-frame straight-alpha RGBA8 images. Translation,
// clip and tile count do not affect the pixels produced for a given size.
type PixelKey = (Content, (u32, u32));

fn levels(dimensions: (u32, u32)) -> impl Iterator<Item = (u32, u32)> {
    std::iter::successors(Some(dimensions), |&(w, h)| {
        (w > 1 || h > 1).then(|| (w.div_ceil(2), h.div_ceil(2)))
    })
}

enum Pixels {
    Decoding,
    Ready(DecodedPixels),
    Invalid,
}

#[derive(Default)]
struct Index {
    // Hits move to the back. A producer always runs independently of the page.
    entries: LinkedHashMap<PixelKey, Pixels>,
    producers: usize,
}

impl Index {
    fn evict_one(&mut self) -> bool {
        let key = self.entries.iter().find_map(|(&key, entry)| match entry {
            Pixels::Decoding => None,
            Pixels::Ready(p) if Arc::strong_count(&p.image) > 1 => None,
            _ => Some(key),
        });
        key.is_some_and(|key| self.entries.remove(&key).is_some())
    }

    fn reserve(
        &mut self,
        budget: &SharedImageResourceBudget,
        bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        // An impossible request must not flush other pages' cached pixels.
        if bytes > MAX_RETAINED_IMAGE_DECODED_BYTES {
            return Err(ImageResourceBudgetError::DecodedByteLimit);
        }
        loop {
            match budget.reserve_decoded(bytes) {
                Ok(permit) => return Ok(permit),
                Err(error) if !self.evict_one() => return Err(error),
                Err(_) => {}
            }
        }
    }
}

/// Page-local admission to a shared raster pool. The queue also identifies
/// the page for response-version reuse, including document-specific SVGs.
pub(crate) struct RasterCache {
    pub(crate) budget: SharedImageResourceBudget,
    pool: Arc<RasterPool>,
}

/// A single LRU and producer limit for the process. Idle pixels survive
/// navigation until pressure evicts them. No page, URL or encoded response
/// is kept alive by the index.
struct RasterPool {
    // Charge cached pixels to the pool so permits never retain a page's queue.
    budget: SharedImageResourceBudget,
    index: Mutex<Index>,
    sources: Arc<ImageResidencyBudget>,
    available: Condvar,
    progress: tokio::sync::Notify,
}

/// Holds a slot only for work that has started on a thread. Waiting for
/// this guard can never depend on an event loop or a queued blocking job.
struct Producer<'a> {
    cache: &'a RasterPool,
    key: PixelKey,
    result: Option<Pixels>,
}

impl Drop for Producer<'_> {
    fn drop(&mut self) {
        let mut index = self.cache.index.lock();
        index.producers -= 1;
        if let Some(result) = self.result.take() {
            index.entries.insert(self.key, result);
        } else {
            index.entries.remove(&self.key);
        }
        drop(index);
        self.cache.available.notify_all();
        self.cache.progress.notify_waiters();
    }
}

impl RasterPool {
    fn new(budget: SharedImageResourceBudget, source_limit: usize) -> Arc<Self> {
        Arc::new(Self {
            budget,
            index: Mutex::default(),
            sources: ImageResidencyBudget::new(source_limit),
            available: Condvar::new(),
            progress: tokio::sync::Notify::new(),
        })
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
        static PROCESS: LazyLock<Arc<RasterPool>> =
            LazyLock::new(|| RasterPool::new(Default::default(), SOURCE_MEMORY_LIMIT));
        PROCESS.page()
    }

    #[cfg(test)]
    pub(crate) fn isolated(budget: SharedImageResourceBudget) -> Arc<Self> {
        RasterPool::new(budget, SOURCE_MEMORY_LIMIT).page()
    }

    #[cfg(test)]
    pub(crate) fn another_page(&self) -> Arc<Self> {
        self.pool.page()
    }

    #[cfg(test)]
    pub(crate) fn resident_source_bytes(&self) -> usize {
        self.pool.sources.resident_bytes()
    }

    pub(crate) fn reserve(
        &self,
        bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        self.pool.index.lock().reserve(&self.budget, bytes)
    }

    pub(crate) async fn reserve_for_document(
        &self,
        bytes: usize,
        evict_idle: bool,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        loop {
            let progress = self.pool.progress.notified();
            {
                let mut index = self.pool.index.lock();
                let result = if evict_idle {
                    index.reserve(&self.budget, bytes)
                } else {
                    self.budget.reserve_decoded(bytes)
                };
                if result.is_ok()
                    || index.producers == 0
                    || bytes > MAX_RETAINED_IMAGE_DECODED_BYTES
                {
                    return result;
                }
            }
            progress.await;
        }
    }

    pub(crate) fn progress(&self) -> impl Future<Output = ()> + '_ {
        self.pool.progress.notified()
    }
}

#[derive(Debug)]
pub(crate) enum AcquisitionError {
    Busy,
    Unavailable,
}

impl From<ImageUnavailable> for AcquisitionError {
    fn from(_: ImageUnavailable) -> Self {
        Self::Unavailable
    }
}

struct DecodeInput {
    snapshot: moli_parkable_image::ParkableImageSnapshot,
    _permit: super::image_budget::ImageEncodedBytesPermit,
}

pub(crate) struct RasterSource {
    pub(crate) encoded: RetainedImage,
    metadata: RasterImageMetadata,
    key: Mutex<Option<Content>>,
    pub(crate) warming: tokio::sync::Mutex<()>,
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
            key: Mutex::default(),
            warming: tokio::sync::Mutex::default(),
            cache,
        })
    }

    fn read_input(&self) -> Result<DecodeInput, ImageUnavailable> {
        let permit = self
            .cache
            .budget
            .reserve_encoded(self.encoded.len())
            .map_err(|_| ImageUnavailable)?;
        let snapshot = self
            .encoded
            .decode_snapshot()
            .map_err(|_| ImageUnavailable)?;
        Ok(DecodeInput {
            snapshot,
            _permit: permit,
        })
    }

    fn content(&self) -> Result<(Content, Option<DecodeInput>), ImageUnavailable> {
        let mut key = self.key.lock();
        if let Some(key) = *key {
            return Ok((key, None));
        }
        let input = self.read_input()?;
        let content = Content {
            digest: moli_crypto::sha256_digest(&input.snapshot),
            metadata: self.metadata,
        };
        *key = Some(content);
        // A parked response must only be read once on a cold miss.
        Ok((content, Some(input)))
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
        self.cache.budget.same_queue(budget) && self.metadata == metadata
    }

    pub(crate) fn cached_result(&self) -> Option<bool> {
        let key = (*self.key.try_lock()?)?;
        match self
            .cache
            .pool
            .index
            .lock()
            .entries
            .to_back(&(key, self.dimensions()))?
        {
            Pixels::Ready(_) => Some(true),
            Pixels::Invalid => Some(false),
            Pixels::Decoding => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn prime(&self, decoded: DecodedPixels) {
        let (key, _) = self.content().unwrap();
        self.cache
            .pool
            .index
            .lock()
            .entries
            .insert((key, self.dimensions()), Pixels::Ready(decoded));
    }

    pub(crate) fn warm(&self) -> Result<bool, AcquisitionError> {
        Ok(self.acquire(1., false, |_| ())?.is_some())
    }

    fn acquire<T>(
        &self,
        scale: f64,
        blocking: bool,
        consume: impl FnOnce(&Arc<RgbaImage>) -> T,
    ) -> Result<Option<T>, AcquisitionError> {
        let (content, mut input) = self.content()?;
        let plan = RasterDecodePlan::new(self.metadata, scale);
        let key = (content, plan.dimensions());
        let cache = &self.cache.pool;
        let mut index = cache.index.lock();
        let permit = loop {
            match index.entries.to_back(&key) {
                Some(Pixels::Ready(p)) => return Ok(Some(consume(&p.image))),
                Some(Pixels::Invalid) => return Ok(None),
                Some(Pixels::Decoding) => {}
                None if plan.peak_rgba_bytes() > MAX_RETAINED_IMAGE_DECODED_BYTES => {
                    return Err(AcquisitionError::Unavailable);
                }
                None => {
                    if index.producers < IMAGE_DECODE_CONCURRENCY
                        && (index.entries.len() < MAX_ENTRIES || index.evict_one())
                        && let Ok(permit) = index.reserve(&cache.budget, plan.peak_rgba_bytes())
                    {
                        break permit;
                    }
                }
            }
            // Pins held by this very scene cannot be waited on. Only other
            // producers can finish independently and free a reservation.
            if index.producers == 0 {
                return Err(AcquisitionError::Unavailable);
            }
            if !blocking {
                return Err(AcquisitionError::Busy);
            }
            drop(input.take());
            cache.available.wait(&mut index);
        };
        index.producers += 1;
        index.entries.insert(key, Pixels::Decoding);
        drop(index);
        let mut producer = Producer {
            cache,
            key,
            result: None,
        };
        let pixels = self.decode(input, plan, permit)?;
        let result = match &pixels {
            Pixels::Ready(p) => Some(consume(&p.image)),
            Pixels::Invalid => None,
            Pixels::Decoding => unreachable!(),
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
        let mut result = plan.decode(snapshot);
        if result.is_err()
            && let Some(fallback) = plan.full_decode_fallback()
        {
            drop(permit);
            let pool = &self.cache.pool;
            permit = pool
                .index
                .lock()
                .reserve(&pool.budget, fallback.peak_rgba_bytes())
                .map_err(|_| ImageUnavailable)?;
            result = fallback.decode(snapshot);
        }
        let image = match result {
            Ok(image) => Arc::new(image),
            Err(error) => {
                tracing::debug!(%error, "invalid image pixel stream");
                return Ok(Pixels::Invalid);
            }
        };
        permit.shrink_to(image.rgba.len());
        permit.record_raster(self.metadata, snapshot.len(), &image);
        Ok(Pixels::Ready(DecodedPixels { image, permit }))
    }
}

impl PaintImageSource for RasterSource {
    fn dimensions(&self) -> (u32, u32) {
        (self.metadata.width, self.metadata.height)
    }

    fn is_drawable(&self) -> Result<bool, ImageUnavailable> {
        // Border tiles have already tried the appropriate scale. A cached
        // thumbnail answers this question without another full-size decode.
        if let Some(key) = *self.key.lock() {
            let index = self.cache.pool.index.lock();
            for size in levels(self.dimensions()) {
                match index.entries.get(&(key, size)) {
                    Some(Pixels::Ready(_)) => return Ok(true),
                    Some(Pixels::Invalid) => return Ok(false),
                    _ => {}
                }
            }
        }
        // A border with no visible slices still needs a corrupt-image fallback.
        Ok(self.pixels()?.is_some())
    }

    fn pixels_at_scale(&self, scale: f64) -> Result<Option<Arc<RgbaImage>>, ImageUnavailable> {
        self.acquire(scale, true, Arc::clone)
            .map_err(|_| ImageUnavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(cache: &Arc<RasterCache>, color: u32) -> Arc<RasterSource> {
        let [red, green, blue, _] = color.to_le_bytes();
        let image = RgbaImage::try_new(1, 1, vec![red, green, blue, 255]).unwrap();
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
        let cache = RasterCache::isolated(Default::default());
        let a = source(&cache, 7);
        let b = RasterSource::new(cache.another_page(), a.encoded.clone(), a.metadata).unwrap();
        let charge = a.encoded.retained_memory_bytes();
        assert_eq!(cache.resident_source_bytes(), charge);
        drop(a);
        assert_eq!(cache.resident_source_bytes(), charge);
        drop(b);
        assert_eq!(cache.resident_source_bytes(), 0);

        let cache = RasterPool::new(Default::default(), 0).page();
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
        assert_eq!(*source.pixels().unwrap().unwrap(), image);
        assert_eq!(manager.diagnostics().parked_count, 1);
    }

    #[test]
    fn pressure_evicts_the_oldest_unpinned_entry_after_a_cache_hit() {
        let cache = RasterCache::isolated(Default::default());
        let _pressure = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 12)
            .unwrap();
        let [a, b, c, d] = [1, 2, 3, 4].map(|red| source(&cache.another_page(), red));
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
    fn blocking_reads_wait_only_for_independent_producers_under_pressure() {
        let cache = RasterCache::isolated(Default::default());
        let _pressure = cache
            .budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES - 4)
            .unwrap();
        let a = source(&cache, 7);
        let b = source(&cache.another_page(), 8);
        let (started, waiting) = std::sync::mpsc::channel();
        let (resume, gate) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let producer = scope.spawn(move || {
                a.acquire(1., true, |_| {
                    started.send(()).unwrap();
                    gate.recv().unwrap();
                })
                .unwrap()
                .unwrap();
                a
            });
            waiting.recv().unwrap();
            assert!(matches!(b.warm(), Err(AcquisitionError::Busy)));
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
    fn pinned_pixels_survive_pressure_and_cold_reads_need_no_page() {
        let cache = RasterCache::isolated(Default::default());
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
        assert_eq!(cache.resident_source_bytes(), 0);
        assert_eq!(cache.budget.counters().2, MAX_RETAINED_IMAGE_DECODED_BYTES);
        drop(cache.another_page().reserve(4).unwrap());
        assert_eq!(
            cache.budget.counters().2,
            MAX_RETAINED_IMAGE_DECODED_BYTES - 4
        );
    }

    #[test]
    fn size_variants_charge_intermediates_and_remain_evictable_after_teardown() {
        let cache = RasterCache::isolated(Default::default());
        let image = RgbaImage::try_new(5, 3, [67, 45, 80, 255].repeat(15)).unwrap();
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let metadata = moli_image::probe_raster_image(&bytes).unwrap();
        let encoded = moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes);
        let source = RasterSource::new(cache.clone(), encoded.clone(), metadata).unwrap();
        let alias = RasterSource::new(cache.another_page(), encoded, metadata).unwrap();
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
        assert_eq!(*source.pixels().unwrap().unwrap(), image);
        assert_eq!(alias.pixels_at_scale(0.125).unwrap().unwrap().width, 1);
        assert_eq!(cache.budget.counters().2, 24 + 60 + 4);
        drop(source);
        assert_eq!(cache.budget.raster_stats().0, 3);
        assert_eq!(cache.pool.index.lock().entries.len(), 3);
        drop(alias);
        assert_eq!(cache.resident_source_bytes(), 0);
        assert_eq!(cache.pool.index.lock().entries.len(), 3);
        let next_page = cache.another_page();
        drop(
            next_page
                .reserve(MAX_RETAINED_IMAGE_DECODED_BYTES - 24)
                .unwrap(),
        );
        assert_eq!(cache.budget.counters().2, 24);
        assert_eq!(cache.pool.index.lock().entries.len(), 1);
        drop(half);
        drop(next_page.reserve(MAX_RETAINED_IMAGE_DECODED_BYTES).unwrap());
        assert!(cache.pool.index.lock().entries.is_empty());
        assert_eq!(cache.budget.counters().2, 0);
    }

    #[test]
    fn border_fallback_reuses_the_drawability_of_the_painted_tile() {
        use moli_layout::{
            PaintBorderColors, PaintColor, PaintEdgeSizes, PaintFragment, PaintImageResource,
            PaintImageSampling, PaintRect, PaintSnapshot, PaintTileAxis, PaintTileGrid,
            PaintTileSource, PaintTiles, PaintTransform2D, PaintViewport,
        };

        let cache = RasterCache::isolated(Default::default());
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
    fn captures_release_disjoint_rows_under_pressure_and_fail_on_unsplittable_overlap() {
        use moli_layout::{
            PaintColor, PaintFragment, PaintImage, PaintImageResource, PaintImageSampling,
            PaintRect, PaintSnapshot, PaintTransform2D, PaintViewport,
        };
        let cache = RasterCache::isolated(Default::default());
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
        // A live external loan cannot be evicted to make room for the first row.
        let hold = frame.images[1].pixels().unwrap().unwrap();
        assert!(matches!(
            moli_paint::raster_snapshot(&frame),
            Err(moli_paint::PaintError::ImageUnavailable)
        ));
        drop(hold);
        assert_eq!(
            moli_paint::raster_snapshot(&frame).unwrap().rgba,
            output.rgba
        );
    }

    #[test]
    fn the_entry_limit_and_hit_order_span_page_lifetimes() {
        let cache = RasterCache::isolated(Default::default());
        let load = |id| source(&cache.another_page(), id).pixels().unwrap().unwrap();
        let hot = Arc::downgrade(&load(0));
        let cold = Arc::downgrade(&load(1));
        for id in 2..MAX_ENTRIES as u32 {
            drop(load(id));
        }
        assert!(Arc::ptr_eq(&load(0), &hot.upgrade().unwrap()));
        assert!(cold.upgrade().is_some());
        drop(load(MAX_ENTRIES as u32));
        assert!(cold.upgrade().is_none());
        assert!(hot.upgrade().is_some());
        assert_eq!(cache.resident_source_bytes(), 0);
        assert_eq!(cache.budget.counters().2, MAX_ENTRIES * 4);
        assert_eq!(cache.pool.index.lock().entries.len(), MAX_ENTRIES);
    }

    #[test]
    fn unsatisfiable_reservation_does_not_evict_another_pages_pixels() {
        let cache = RasterCache::isolated(Default::default());
        let image = source(&cache, 7);
        let pixels = Arc::downgrade(&image.pixels().unwrap().unwrap());
        drop(image);
        let next_page = cache.another_page();
        assert!(
            next_page
                .reserve(MAX_RETAINED_IMAGE_DECODED_BYTES + 1)
                .is_err()
        );
        let same = source(&next_page, 7).pixels().unwrap().unwrap();
        assert!(Arc::ptr_eq(&pixels.upgrade().unwrap(), &same));
        assert_eq!(cache.budget.raster_stats(), (1, 4, 4));
    }

    #[test]
    fn concurrent_pages_share_one_producer() {
        let cache = RasterCache::isolated(Default::default());
        let sources = (0..8)
            .map(|_| source(&cache.another_page(), 1))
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
