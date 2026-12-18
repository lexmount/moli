//! Page-independent raster acquisition for immutable paint sources. A cache
//! miss can be satisfied on the caller's thread, including after page teardown.

use std::{collections::HashMap, fmt, sync::Arc};

use hashlink::LinkedHashMap;
use moli_image::{RasterImageMetadata, RgbaImage};
use moli_layout::{ImageUnavailable, PaintImageSource};
use moli_parkable_image::ParkableImage;
use parking_lot::{Condvar, Mutex};

use super::{
    DecodedPixels,
    image_budget::{ImageDecodedBytesPermit, ImageResourceBudgetError, SharedImageResourceBudget},
};

const MAX_ENTRIES: usize = 4096;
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

pub(crate) struct RasterSource {
    pub(crate) encoded: ParkableImage,
    key: Content,
    cache: Arc<RasterCache>,
}

impl fmt::Debug for RasterSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RasterSource")
            .field("metadata", &self.key.metadata)
            .finish_non_exhaustive()
    }
}

impl RasterSource {
    pub(crate) fn new(
        cache: Arc<RasterCache>,
        encoded: ParkableImage,
        metadata: RasterImageMetadata,
        digest: [u8; 32],
    ) -> Arc<Self> {
        let key = Content { digest, metadata };
        *cache.index.lock().users.entry(key).or_default() += 1;
        Arc::new(Self {
            encoded,
            key,
            cache,
        })
    }

    pub(crate) fn matches(
        &self,
        budget: &SharedImageResourceBudget,
        metadata: RasterImageMetadata,
    ) -> bool {
        self.cache.budget.shares_domain(budget) && self.key.metadata == metadata
    }

    pub(crate) fn prime(&self, decoded: DecodedPixels) {
        let slot = self.cache.index.lock().lookup(self.key);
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
        (self.key.metadata.width, self.key.metadata.height)
    }

    fn pixels(&self) -> Result<Option<Arc<RgbaImage>>, ImageUnavailable> {
        let slot = self.cache.index.lock().lookup(self.key)?;
        let mut pixels = slot.lock();
        match &*pixels {
            Pixels::Ready(p) => return Ok(Some(p.image.clone())),
            Pixels::Invalid => return Ok(None),
            Pixels::Cold => {}
        }
        let _lane = self.cache.lane();
        let metadata = self.key.metadata;
        let permit = self
            .cache
            .reserve(metadata.decoded_byte_len())
            .map_err(|_| ImageUnavailable)?;
        let _input = self
            .cache
            .budget
            .reserve_encoded(self.encoded.len())
            .map_err(|_| ImageUnavailable)?;
        let snapshot = self.encoded.snapshot().map_err(|_| ImageUnavailable)?;
        let decoded = match moli_image::decode_raster_image_with_metadata(&snapshot, metadata) {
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
        let mut index = self.cache.index.lock();
        let users = index.users.get_mut(&self.key).expect("live raster source");
        *users -= 1;
        if *users == 0 {
            index.users.remove(&self.key);
            index.entries.remove(&self.key);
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
        let digest = moli_crypto::sha256_digest(&bytes);
        RasterSource::new(
            cache.clone(),
            moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes),
            metadata,
            digest,
        )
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
