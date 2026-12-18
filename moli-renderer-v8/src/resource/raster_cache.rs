//! Page-independent raster acquisition for immutable paint sources. A cache
//! miss can be satisfied on the caller's thread, including after page teardown.

use std::{collections::HashMap, fmt, sync::Arc};

use hashlink::LinkedHashMap;
use moli_image::{RasterImageMetadata, RgbaImage};
use moli_layout::{ImageUnavailable, PaintImageSource};
use moli_parkable_image::{ParkableImage, ParkableImageKey};
use parking_lot::{Condvar, Mutex};

use super::{
    DecodedPixels,
    image_budget::{ImageDecodedBytesPermit, ImageResourceBudgetError, SharedImageResourceBudget},
};

const MAX_ENTRIES: usize = 4096;
// Separate from queued inputs and RGBA. Charge each backing once for as
// long as it could be resident. Overflow inputs must be recoverable on disk.
const SOURCE_MEMORY_LIMIT: usize = 256 * 1024 * 1024;

#[derive(Default)]
struct Sources {
    bytes: usize,
    handles: HashMap<ParkableImageKey, (usize, usize)>,
}

impl Sources {
    fn retain(&mut self, encoded: &ParkableImage, bytes: usize) -> bool {
        if let Some((count, _)) = self.handles.get_mut(&encoded.storage_key()) {
            *count += 1;
            return true;
        }
        if bytes > SOURCE_MEMORY_LIMIT - self.bytes {
            return false;
        }
        self.bytes += bytes;
        self.handles.insert(encoded.storage_key(), (1, bytes));
        true
    }

    fn release(&mut self, encoded: &ParkableImage) {
        let key = encoded.storage_key();
        let (count, charge) = self.handles.get_mut(&key).expect("live encoded backing");
        *count -= 1;
        if *count == 0 {
            self.bytes -= *charge;
            self.handles.remove(&key);
        }
    }
}
pub(crate) const IMAGE_DECODE_CONCURRENCY: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Content {
    digest: [u8; 32],
    metadata: RasterImageMetadata,
}

enum Pixels {
    Cold,
    Ready(DecodedPixels),
    Invalid,
}

struct Entry {
    // Every lookup holds a reference until it has cloned the output pixels.
    // Only the producer for this one key holds the lock during decoding.
    pixels: Arc<Mutex<Pixels>>,
}

impl Entry {
    fn idle(&self) -> bool {
        Arc::strong_count(&self.pixels) == 1
            && !matches!(&*self.pixels.lock(), Pixels::Ready(p) if Arc::strong_count(&p.image) > 1)
    }
}

#[derive(Default)]
struct Index {
    users: HashMap<Content, usize>,
    // LinkedHashMap::entry().or_insert_with() promotes hits to the back.
    entries: LinkedHashMap<Content, Entry>,
}

impl Index {
    fn evict_one(&mut self) -> Result<(), ImageUnavailable> {
        let key = self
            .entries
            .iter()
            .find(|(_, entry)| entry.idle())
            .map(|(key, _)| *key)
            .ok_or(ImageUnavailable)?;
        self.entries.remove(&key);
        Ok(())
    }

    fn lookup(&mut self, key: Content) -> Result<Arc<Mutex<Pixels>>, ImageUnavailable> {
        if self.entries.len() >= MAX_ENTRIES && !self.entries.contains_key(&key) {
            self.evict_one()?;
        }
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            pixels: Arc::new(Mutex::new(Pixels::Cold)),
        });
        Ok(entry.pixels.clone())
    }
}

/// Blocking callers never wait for the page to drain a completion queue.
/// Take a lane only after joining any producer of the same pixels.
pub(crate) struct RasterCache {
    budget: SharedImageResourceBudget,
    index: Mutex<Index>,
    sources: Mutex<Sources>,
    active: Mutex<usize>,
    available: Condvar,
}

struct DecodeLane<'a>(&'a RasterCache);

impl Drop for DecodeLane<'_> {
    fn drop(&mut self) {
        *self.0.active.lock() -= 1;
        self.0.available.notify_one();
    }
}

impl RasterCache {
    pub(crate) fn new(budget: SharedImageResourceBudget) -> Arc<Self> {
        Arc::new(Self {
            budget,
            index: Mutex::default(),
            sources: Mutex::default(),
            active: Mutex::default(),
            available: Condvar::new(),
        })
    }

    fn lane(&self) -> DecodeLane<'_> {
        let mut active = self.active.lock();
        while *active >= IMAGE_DECODE_CONCURRENCY {
            self.available.wait(&mut active);
        }
        *active += 1;
        DecodeLane(self)
    }

    pub(crate) fn reserve(
        &self,
        bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        let mut index = self.index.lock();
        loop {
            match self.budget.reserve_decoded(bytes) {
                Ok(permit) => return Ok(permit),
                Err(error) if index.evict_one().is_err() => return Err(error),
                Err(_) => {}
            }
        }
    }
}

struct DecodeInput {
    snapshot: moli_parkable_image::ParkableImageSnapshot,
    _permit: super::image_budget::ImageEncodedBytesPermit,
}

pub(crate) struct RasterSource {
    pub(crate) encoded: ParkableImage,
    metadata: RasterImageMetadata,
    key: Mutex<Option<Content>>,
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
        let bytes = encoded.retained_memory_bytes().max(encoded.len());
        let retained = cache.sources.lock().retain(&encoded, bytes);
        if !retained {
            // The caller runs on a worker. No registry lock is held for I/O.
            if !encoded
                .park_under_pressure()
                .map_err(|error| error.to_string())?
            {
                return Err("encoded image cannot be retained in memory or parked".into());
            }
            cache.sources.lock().retain(&encoded, 0);
        }
        Ok(Arc::new(Self {
            encoded,
            metadata,
            key: Mutex::default(),
            cache,
        }))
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
        let _lane = self.cache.lane();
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

    #[cfg(test)]
    pub(crate) fn prime(&self, decoded: DecodedPixels) {
        let (key, _) = self.content().unwrap();
        let slot = self.cache.index.lock().lookup(key);
        if let Ok(slot) = slot {
            let mut slot = slot.lock();
            if matches!(*slot, Pixels::Cold) {
                *slot = Pixels::Ready(decoded);
            }
        }
    }
}

impl PaintImageSource for RasterSource {
    fn dimensions(&self) -> (u32, u32) {
        (self.metadata.width, self.metadata.height)
    }

    fn pixels(&self) -> Result<Option<Arc<RgbaImage>>, ImageUnavailable> {
        let (key, input) = self.content()?;
        let slot = self.cache.index.lock().lookup(key)?;
        let mut pixels = slot.lock();
        match &*pixels {
            Pixels::Ready(p) => return Ok(Some(p.image.clone())),
            Pixels::Invalid => return Ok(None),
            Pixels::Cold => {}
        }
        let _lane = self.cache.lane();
        let metadata = self.metadata;
        let permit = self
            .cache
            .reserve(metadata.decoded_byte_len())
            .map_err(|_| ImageUnavailable)?;
        let input = match input {
            Some(input) => input,
            None => self.read_input()?,
        };
        let snapshot = &input.snapshot;
        let decoded = match moli_image::decode_raster_image_with_metadata(snapshot, metadata) {
            Ok(decoded) => decoded,
            Err(error) => {
                tracing::debug!(%error, "invalid image pixel stream");
                *pixels = Pixels::Invalid;
                return Ok(None);
            }
        };
        let image = Arc::new(decoded.image);
        permit.record_raster(metadata, snapshot.len(), &image);
        *pixels = Pixels::Ready(DecodedPixels {
            image: image.clone(),
            permit,
        });
        Ok(Some(image))
    }
}

impl Drop for RasterSource {
    fn drop(&mut self) {
        self.cache.sources.lock().release(&self.encoded);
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
        assert_eq!(cache.sources.lock().handles.len(), 1);
        drop(a);
        assert!(cache.sources.lock().bytes > 0);
        drop(b);
        assert_eq!(cache.sources.lock().bytes, 0);

        cache.sources.lock().bytes = SOURCE_MEMORY_LIMIT;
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
