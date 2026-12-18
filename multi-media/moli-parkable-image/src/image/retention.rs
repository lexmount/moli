//! A renderer can retain inputs from several managers. Track each physical
//! allocation once per budget, for just the periods when it is resident.

use super::{ParkOutcome, ParkableImage, WeakParkableImage};
use parking_lot::Mutex;
use std::{collections::HashMap, io, ops::Deref, sync::Arc};

pub struct ImageResidencyBudget {
    limit: usize,
    resident: Mutex<Resident>,
}

#[derive(Default)]
struct Resident {
    bytes: usize,
    candidates: HashMap<usize, WeakParkableImage>,
}

/// A recoverable image, including while its backing is on disk.
pub struct RetainedImage {
    image: ParkableImage,
    budget: Arc<ImageResidencyBudget>,
}

impl Deref for RetainedImage {
    type Target = ParkableImage;
    fn deref(&self) -> &Self::Target {
        &self.image
    }
}

impl ImageResidencyBudget {
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit,
            resident: Mutex::default(),
        })
    }

    pub fn resident_bytes(&self) -> usize {
        self.resident.lock().bytes
    }

    /// Attach without disk I/O, for callers on the page thread.
    pub fn try_retain(self: &Arc<Self>, image: &ParkableImage) -> Option<RetainedImage> {
        self.try_attach(image).then(|| RetainedImage {
            image: image.clone(),
            budget: self.clone(),
        })
    }

    /// May do disk I/O. Only take the budget lock under an image lock,
    /// never the reverse, including during pressure sweeps.
    pub fn retain(self: &Arc<Self>, image: ParkableImage) -> io::Result<RetainedImage> {
        if let Some(retained) = self.try_retain(&image) {
            return Ok(retained);
        }
        // Prefer parking the arriving image. If it is too small or
        // pinned, reclaim other eligible backings without the lock.
        image.force_park()?;
        if let Some(retained) = self.try_retain(&image) {
            return Ok(retained);
        }
        let candidates: Vec<_> = self
            .resident
            .lock()
            .candidates
            .values()
            .filter_map(WeakParkableImage::upgrade)
            .collect();
        for candidate in candidates {
            if matches!(candidate.force_park(), Ok(ParkOutcome::Parked))
                && let Some(retained) = self.try_retain(&image)
            {
                return Ok(retained);
            }
        }
        // A concurrent sweep may have freed space in the meantime.
        self.try_retain(&image)
            .ok_or_else(|| io::Error::other("encoded image cannot be retained in memory or parked"))
    }

    pub(super) fn charge(&self, image: &ParkableImage, len: usize, bytes: usize) -> bool {
        if bytes == 0 {
            return true;
        }
        let mut resident = self.resident.lock();
        if bytes > self.limit - resident.bytes {
            return false;
        }
        resident.bytes += bytes;
        if len >= image.manager().policy().min_size_to_park && image.manager().disk_pool().is_some()
        {
            resident
                .candidates
                .insert(Arc::as_ptr(&image.inner) as usize, image.downgrade());
        }
        true
    }

    pub(super) fn release(&self, image: &ParkableImage, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let mut resident = self.resident.lock();
        resident.bytes -= bytes;
        resident
            .candidates
            .remove(&(Arc::as_ptr(&image.inner) as usize));
    }

    fn try_attach(self: &Arc<Self>, image: &ParkableImage) -> bool {
        let mut frozen = image.inner.state.lock();
        if let Some((_, count)) = frozen
            .retained
            .iter_mut()
            .find(|(budget, _)| Arc::ptr_eq(budget, self))
        {
            *count += 1;
            return true;
        }
        if !self.charge(image, frozen.len, frozen.storage.resident_bytes()) {
            return false;
        }
        frozen.retained.push((self.clone(), 1));
        true
    }
}

impl Drop for RetainedImage {
    fn drop(&mut self) {
        let mut frozen = self.image.inner.state.lock();
        let index = frozen
            .retained
            .iter()
            .position(|(budget, _)| Arc::ptr_eq(budget, &self.budget))
            .expect("live image retention");
        frozen.retained[index].1 -= 1;
        if frozen.retained[index].1 == 0 {
            frozen.retained.swap_remove(index);
            self.budget
                .release(&self.image, frozen.storage.resident_bytes());
        }
    }
}
