use std::sync::{Arc, Weak};

use parking_lot::Mutex;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) const IMAGE_DECODE_SLOTS: usize = 64;
pub(crate) const MAX_QUEUED_IMAGE_ENCODED_BYTES: usize = 256 * 1024 * 1024;
pub(crate) const MAX_RETAINED_IMAGE_DECODED_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct SharedImageResourceBudget {
    slots: Arc<Semaphore>,
    state: Arc<Mutex<ImageResourceBudgetState>>,
}

impl Default for SharedImageResourceBudget {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(IMAGE_DECODE_SLOTS)),
            state: Arc::default(),
        }
    }
}

#[derive(Default)]
struct ImageResourceBudgetState {
    encoded_bytes: usize,
    decoded_bytes: usize,
    peak_decoded_bytes: usize,
    raster_decodes: u64,
    raster_output_bytes: u64,
    // Layout snapshots and canvas reads can outlive the last request. Keep
    // accounting for their payload without keeping the payload itself alive.
    projected: Vec<(Weak<dyn Send + Sync>, usize)>,
}

impl ImageResourceBudgetState {
    fn release_dead_projections(&mut self) {
        self.projected.retain(|(payload, bytes)| {
            if payload.strong_count() == 0 {
                self.decoded_bytes -= bytes;
                false
            } else {
                true
            }
        });
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImageResourceBudgetError {
    EncodedByteLimit,
    DecodedByteLimit,
}

impl SharedImageResourceBudget {
    /// Only memory accounting crosses page boundaries. A paused page may hold
    /// all its completion slots until it resumes draining its own inbox.
    pub(crate) fn new_queue(&self) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(IMAGE_DECODE_SLOTS)),
            state: self.state.clone(),
        }
    }

    pub(crate) fn same_queue(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.slots, &other.slots)
    }

    /// Never block the page thread: it needs to drain completions to free slots.
    /// Bound the backlog by the inputs it retains, including per-request storage.
    pub(crate) fn admit_job(
        &self,
        waiting_bytes: usize,
    ) -> Result<ImageDecodeJob, ImageResourceBudgetError> {
        match self.slots.clone().try_acquire_owned() {
            Ok(slot) => Ok(ImageDecodeJob::Active(slot)),
            Err(_) => self
                .reserve_encoded(waiting_bytes)
                .map(ImageDecodeJob::Waiting),
        }
    }

    pub(crate) fn reserve_encoded(
        &self,
        encoded_bytes: usize,
    ) -> Result<ImageEncodedBytesPermit, ImageResourceBudgetError> {
        let mut state = self.state.lock();
        let next_encoded = state
            .encoded_bytes
            .checked_add(encoded_bytes)
            .ok_or(ImageResourceBudgetError::EncodedByteLimit)?;
        if next_encoded > MAX_QUEUED_IMAGE_ENCODED_BYTES {
            return Err(ImageResourceBudgetError::EncodedByteLimit);
        }
        state.encoded_bytes = next_encoded;
        Ok(ImageEncodedBytesPermit {
            budget: self.clone(),
            encoded_bytes,
        })
    }

    pub(crate) fn reserve_decoded(
        &self,
        decoded_bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        let mut permit = ImageDecodedBytesPermit {
            budget: self.clone(),
            decoded_bytes: 0,
        };
        permit.grow_to(decoded_bytes)?;
        Ok(permit)
    }

    #[cfg(test)]
    pub(crate) fn raster_stats(&self) -> (u64, u64, usize) {
        let state = self.state.lock();
        (
            state.raster_decodes,
            state.raster_output_bytes,
            state.peak_decoded_bytes,
        )
    }

    #[cfg(test)]
    pub(crate) fn counters(&self) -> (usize, usize, usize) {
        let mut state = self.state.lock();
        state.release_dead_projections();
        let jobs = IMAGE_DECODE_SLOTS - self.slots.available_permits();
        (jobs, state.encoded_bytes, state.decoded_bytes)
    }
}

pub(crate) enum ImageDecodeJob {
    Active(OwnedSemaphorePermit),
    Waiting(ImageEncodedBytesPermit),
}

impl ImageDecodeJob {
    pub(crate) async fn start(self) -> (OwnedSemaphorePermit, Option<ImageEncodedBytesPermit>) {
        match self {
            Self::Active(slot) => (slot, None),
            Self::Waiting(reservation) => {
                let slot = reservation
                    .budget
                    .slots
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("the image decoder never closes its semaphore");
                (slot, Some(reservation))
            }
        }
    }
}

pub(crate) struct ImageEncodedBytesPermit {
    budget: SharedImageResourceBudget,
    encoded_bytes: usize,
}

impl Drop for ImageEncodedBytesPermit {
    fn drop(&mut self) {
        self.budget.state.lock().encoded_bytes -= self.encoded_bytes;
    }
}

pub(crate) struct ImageDecodedBytesPermit {
    pub(super) budget: SharedImageResourceBudget,
    decoded_bytes: usize,
}

impl ImageDecodedBytesPermit {
    /// Release the temporary decode surface after the final output is ready.
    pub(crate) fn shrink_to(&mut self, bytes: usize) {
        assert!(bytes <= self.decoded_bytes);
        if self.decoded_bytes != bytes {
            self.budget.state.lock().decoded_bytes -= self.decoded_bytes - bytes;
            self.decoded_bytes = bytes;
        }
    }

    pub(crate) fn record_raster(
        &self,
        source: moli_image::RasterImageMetadata,
        encoded_bytes: usize,
        image: &moli_image::RgbaImage,
    ) {
        let (decodes, total_bytes, peak_bytes) = {
            let mut state = self.budget.state.lock();
            state.raster_decodes += 1;
            state.raster_output_bytes += u64::from(image.width) * u64::from(image.height) * 4;
            (
                state.raster_decodes,
                state.raster_output_bytes,
                state.peak_decoded_bytes,
            )
        };
        tracing::trace!(
            ?source,
            encoded_bytes,
            width = image.width,
            height = image.height,
            decodes,
            total_bytes,
            peak_bytes,
            "decoded raster"
        );
    }

    pub(super) fn retire_with<T: Send + Sync + 'static>(&mut self, payload: &Arc<T>) {
        if Arc::strong_count(payload) > 1 {
            let weak = Arc::downgrade(payload);
            let mut state = self.budget.state.lock();
            if state.projected.len() == state.projected.capacity() {
                state.release_dead_projections();
            }
            state
                .projected
                .push((weak, std::mem::take(&mut self.decoded_bytes)));
        }
    }

    pub(crate) fn belongs_to(&self, budget: &SharedImageResourceBudget) -> bool {
        self.budget.same_queue(budget)
    }

    pub(crate) fn grow_to(&mut self, decoded_bytes: usize) -> Result<(), ImageResourceBudgetError> {
        let extra = decoded_bytes.saturating_sub(self.decoded_bytes);
        if extra == 0 {
            return Ok(());
        }
        let mut state = self.budget.state.lock();
        if extra > MAX_RETAINED_IMAGE_DECODED_BYTES - state.decoded_bytes {
            state.release_dead_projections();
        }
        let next = state
            .decoded_bytes
            .checked_add(extra)
            .filter(|&bytes| bytes <= MAX_RETAINED_IMAGE_DECODED_BYTES)
            .ok_or(ImageResourceBudgetError::DecodedByteLimit)?;
        state.decoded_bytes = next;
        state.peak_decoded_bytes = state.peak_decoded_bytes.max(next);
        self.decoded_bytes += extra;
        Ok(())
    }
}

impl Drop for ImageDecodedBytesPermit {
    fn drop(&mut self) {
        if self.decoded_bytes != 0 {
            self.budget.state.lock().decoded_bytes -= self.decoded_bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_admission_is_bounded_and_drop_releases_every_charge() {
        let budget = SharedImageResourceBudget::default();
        let permits = (0..IMAGE_DECODE_SLOTS)
            .map(|_| budget.admit_job(1).expect("job within the bound"))
            .collect::<Vec<_>>();
        assert_eq!(budget.counters(), (IMAGE_DECODE_SLOTS, 0, 0));
        let waiting = budget.admit_job(MAX_QUEUED_IMAGE_ENCODED_BYTES).unwrap();
        assert!(matches!(
            budget.admit_job(1),
            Err(ImageResourceBudgetError::EncodedByteLimit)
        ));
        // Other pages can still submit active work, but cannot charge
        // another copy of the full encoded byte allowance.
        let other = budget.new_queue();
        assert!(!budget.same_queue(&other));
        assert!(matches!(other.admit_job(1), Ok(ImageDecodeJob::Active(_))));
        assert!(matches!(
            other.reserve_encoded(1),
            Err(ImageResourceBudgetError::EncodedByteLimit)
        ));
        drop(waiting);
        assert_eq!(budget.counters(), (IMAGE_DECODE_SLOTS, 0, 0));
        drop(permits);

        let encoded = budget
            .reserve_encoded(MAX_QUEUED_IMAGE_ENCODED_BYTES)
            .expect("the exact encoded-byte bound is admitted");
        assert!(matches!(
            budget.reserve_encoded(1),
            Err(ImageResourceBudgetError::EncodedByteLimit)
        ));
        drop(encoded);
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    #[test]
    fn decoded_resource_charge_lives_exactly_as_long_as_its_permit() {
        let budget = SharedImageResourceBudget::default();
        let permit = budget
            .reserve_decoded(MAX_RETAINED_IMAGE_DECODED_BYTES)
            .expect("the exact decoded-byte bound is admitted");
        assert!(matches!(
            budget.reserve_decoded(1),
            Err(ImageResourceBudgetError::DecodedByteLimit)
        ));
        assert_eq!(budget.counters(), (0, 0, MAX_RETAINED_IMAGE_DECODED_BYTES));
        drop(permit);
        assert_eq!(budget.counters(), (0, 0, 0));
    }
}
