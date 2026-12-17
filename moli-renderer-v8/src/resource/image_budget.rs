use std::sync::{Arc, Weak};

use parking_lot::Mutex;

pub(crate) const MAX_QUEUED_IMAGE_DECODE_JOBS: usize = 64;
pub(crate) const MAX_QUEUED_IMAGE_ENCODED_BYTES: usize = 256 * 1024 * 1024;
pub(crate) const MAX_RETAINED_IMAGE_DECODED_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Default)]
pub(crate) struct SharedImageResourceBudget {
    state: Arc<Mutex<ImageResourceBudgetState>>,
}

#[derive(Default)]
struct ImageResourceBudgetState {
    jobs: usize,
    encoded_bytes: usize,
    decoded_bytes: usize,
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
    JobLimit,
    EncodedByteLimit,
    DecodedByteLimit,
}

impl SharedImageResourceBudget {
    pub(crate) fn admit_job(&self) -> Result<ImageDecodeJobPermit, ImageResourceBudgetError> {
        let mut state = self.state.lock();
        if state.jobs >= MAX_QUEUED_IMAGE_DECODE_JOBS {
            return Err(ImageResourceBudgetError::JobLimit);
        }
        state.jobs += 1;
        Ok(ImageDecodeJobPermit(self.clone()))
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
    pub(crate) fn counters(&self) -> (usize, usize, usize) {
        let mut state = self.state.lock();
        state.release_dead_projections();
        (state.jobs, state.encoded_bytes, state.decoded_bytes)
    }
}

pub(crate) struct ImageDecodeJobPermit(SharedImageResourceBudget);

impl Drop for ImageDecodeJobPermit {
    fn drop(&mut self) {
        self.0.state.lock().jobs -= 1;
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
    budget: SharedImageResourceBudget,
    decoded_bytes: usize,
}

impl ImageDecodedBytesPermit {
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
        Arc::ptr_eq(&self.budget.state, &budget.state)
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
        let permits = (0..MAX_QUEUED_IMAGE_DECODE_JOBS)
            .map(|_| budget.admit_job().expect("job within the bound"))
            .collect::<Vec<_>>();
        assert!(matches!(
            budget.admit_job(),
            Err(ImageResourceBudgetError::JobLimit)
        ));
        assert_eq!(budget.counters(), (MAX_QUEUED_IMAGE_DECODE_JOBS, 0, 0));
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
