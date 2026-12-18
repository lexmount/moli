//! Page-independent raster acquisition for immutable paint sources. A cache
//! miss can be satisfied on the caller's thread, including after page teardown.

use std::{collections::HashMap, fmt, sync::Arc};

use hashlink::LinkedHashMap;
use moli_image::{RasterImageMetadata, RgbaImage};
use moli_layout::{ImageUnavailable, PaintImageSource};
use moli_parkable_image::{ImageResidencyBudget, ParkableImage, RetainedImage};
use parking_lot::{Condvar, Mutex};

use super::{
    DecodedPixels,
    image_budget::{ImageDecodedBytesPermit, ImageResourceBudgetError, SharedImageResourceBudget},
};

const MAX_ENTRIES: usize = 4096;
const SOURCE_MEMORY_LIMIT: usize = 256 * 1024 * 1024;
pub(crate) const IMAGE_DECODE_CONCURRENCY: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Content {
    digest: [u8; 32],
    metadata: RasterImageMetadata,
}

enum Pixels {
    Decoding,
    Ready(DecodedPixels),
    Invalid,
}

#[derive(Default)]
struct Index {
    users: HashMap<Content, usize>,
    // Hits move to the back. A producer always runs independently of the page.
    entries: LinkedHashMap<Content, Pixels>,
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
    budget: SharedImageResourceBudget,
    index: Mutex<Index>,
    sources: Arc<ImageResidencyBudget>,
    available: Condvar,
    progress: tokio::sync::Notify,
}

/// Holds a slot only for work that has started on a thread. Waiting for
/// this guard can never depend on an event loop or a queued blocking job.
struct Producer<'a> {
    cache: &'a RasterCache,
    key: Content,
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

impl RasterCache {
    pub(crate) fn new(budget: SharedImageResourceBudget) -> Arc<Self> {
        Arc::new(Self {
            budget,
            index: Mutex::default(),
            sources: ImageResidencyBudget::new(SOURCE_MEMORY_LIMIT),
            available: Condvar::new(),
            progress: tokio::sync::Notify::new(),
        })
    }

    pub(crate) fn reserve(
        &self,
        bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        self.index.lock().reserve(&self.budget, bytes)
    }

    pub(crate) async fn reserve_for_document(
        &self,
        bytes: usize,
        evict_idle: bool,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        loop {
            let progress = self.progress.notified();
            {
                let mut index = self.index.lock();
                let result = if evict_idle {
                    index.reserve(&self.budget, bytes)
                } else {
                    self.budget.reserve_decoded(bytes)
                };
                if result.is_ok() || index.producers == 0 {
                    return result;
                }
            }
            progress.await;
        }
    }

    pub(crate) fn progress(&self) -> impl Future<Output = ()> + '_ {
        self.progress.notified()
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
        *self.cache.index.lock().users.entry(content).or_default() += 1;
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
        self.cache.budget.shares_domain(budget) && self.metadata == metadata
    }

    pub(crate) fn cached_result(&self) -> Option<bool> {
        let key = (*self.key.try_lock()?)?;
        match self.cache.index.lock().entries.to_back(&key)? {
            Pixels::Ready(_) => Some(true),
            Pixels::Invalid => Some(false),
            Pixels::Decoding => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn prime(&self, decoded: DecodedPixels) {
        let (key, _) = self.content().unwrap();
        self.cache
            .index
            .lock()
            .entries
            .insert(key, Pixels::Ready(decoded));
    }

    pub(crate) fn warm(&self) -> Result<bool, AcquisitionError> {
        Ok(self.acquire(false, |_| ())?.is_some())
    }

    fn acquire<T>(
        &self,
        blocking: bool,
        consume: impl FnOnce(&Arc<RgbaImage>) -> T,
    ) -> Result<Option<T>, AcquisitionError> {
        let (key, mut input) = self.content()?;
        let cache = &self.cache;
        let mut index = cache.index.lock();
        let permit = loop {
            match index.entries.to_back(&key) {
                Some(Pixels::Ready(p)) => return Ok(Some(consume(&p.image))),
                Some(Pixels::Invalid) => return Ok(None),
                Some(Pixels::Decoding) => {}
                None => {
                    if index.producers < IMAGE_DECODE_CONCURRENCY
                        && (index.entries.len() < MAX_ENTRIES || index.evict_one())
                        && let Ok(permit) =
                            index.reserve(&cache.budget, self.metadata.decoded_byte_len())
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
        let pixels = self.decode(input, permit)?;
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
        permit: ImageDecodedBytesPermit,
    ) -> Result<Pixels, ImageUnavailable> {
        let input = match input {
            Some(input) => input,
            None => self.read_input()?,
        };
        let snapshot = &input.snapshot;
        let decoded = match moli_image::decode_raster_image_with_metadata(snapshot, self.metadata) {
            Ok(decoded) => decoded,
            Err(error) => {
                tracing::debug!(%error, "invalid image pixel stream");
                return Ok(Pixels::Invalid);
            }
        };
        let image = Arc::new(decoded.image);
        permit.record_raster(self.metadata, snapshot.len(), &image);
        Ok(Pixels::Ready(DecodedPixels { image, permit }))
    }
}

impl PaintImageSource for RasterSource {
    fn dimensions(&self) -> (u32, u32) {
        (self.metadata.width, self.metadata.height)
    }

    fn pixels(&self) -> Result<Option<Arc<RgbaImage>>, ImageUnavailable> {
        self.acquire(true, Arc::clone).map_err(|_| ImageUnavailable)
    }
}

impl Drop for RasterSource {
    fn drop(&mut self) {
        let Some(key) = *self.key.get_mut() else {
            return;
        };
        let mut index = self.cache.index.lock();
        let users = index.users.get_mut(&key).expect("live raster source");
        *users -= 1;
        if *users == 0 {
            index.users.remove(&key);
            index.entries.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::image_budget::MAX_RETAINED_IMAGE_DECODED_BYTES;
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
        assert_eq!(*source.pixels().unwrap().unwrap(), image);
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
                a.acquire(true, |_| {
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
