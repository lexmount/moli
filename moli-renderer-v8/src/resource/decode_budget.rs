use std::sync::{Arc, Weak};

use parking_lot::Mutex;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) const MAX_QUEUED_DECODE_JOBS: usize = 64;
pub(crate) const MAX_QUEUED_ENCODED_BYTES: usize = 256 * 1024 * 1024;
pub(crate) const MAX_RETAINED_DECODED_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct SharedDecodeBudget {
    inner: Arc<DecodeBudgetInner>,
}

struct DecodeBudgetInner {
    slots: Arc<Semaphore>,
    bytes: Mutex<DecodeByteBudget>,
}

#[derive(Default)]
struct DecodeByteBudget {
    encoded_bytes: usize,
    decoded_bytes: usize,
    // Layout snapshots and canvas reads can outlive the last request. Keep
    // accounting for their payload without keeping the payload itself alive.
    projected: Vec<(Weak<dyn Send + Sync>, usize)>,
}

impl DecodeByteBudget {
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

impl Default for SharedDecodeBudget {
    fn default() -> Self {
        Self {
            inner: Arc::new(DecodeBudgetInner {
                slots: Arc::new(Semaphore::new(MAX_QUEUED_DECODE_JOBS)),
                bytes: Mutex::new(DecodeByteBudget::default()),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DecodeBudgetError {
    JobLimit,
    EncodedByteLimit,
    DecodedByteLimit,
}

impl SharedDecodeBudget {
    pub(crate) fn admit_job(
        &self,
        encoded_bytes: usize,
    ) -> Result<DecodeJobPermit, DecodeBudgetError> {
        let slot = self
            .inner
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| DecodeBudgetError::JobLimit)?;
        let encoded = self.reserve_encoded_bytes(encoded_bytes)?;
        Ok(DecodeJobPermit {
            encoded: Some(encoded),
            _slot: slot,
        })
    }

    pub(crate) fn reserve_encoded_bytes(
        &self,
        encoded_bytes: usize,
    ) -> Result<EncodedBytesPermit, DecodeBudgetError> {
        let mut state = self.inner.bytes.lock();
        let next_encoded = state
            .encoded_bytes
            .checked_add(encoded_bytes)
            .ok_or(DecodeBudgetError::EncodedByteLimit)?;
        if next_encoded > MAX_QUEUED_ENCODED_BYTES {
            return Err(DecodeBudgetError::EncodedByteLimit);
        }
        state.encoded_bytes = next_encoded;
        Ok(EncodedBytesPermit {
            budget: self.clone(),
            encoded_bytes,
        })
    }

    pub(crate) async fn wait_for_slot(&self) -> Option<DecodeJobPermit> {
        let slot = self.inner.slots.clone().acquire_owned().await.ok()?;
        Some(DecodeJobPermit {
            encoded: None,
            _slot: slot,
        })
    }

    pub(crate) fn close_jobs(&self) {
        self.inner.slots.close();
    }

    pub(crate) fn reserve_decoded(
        &self,
        decoded_bytes: usize,
    ) -> Result<DecodedBytesPermit, DecodeBudgetError> {
        let mut state = self.inner.bytes.lock();
        if decoded_bytes > MAX_RETAINED_DECODED_BYTES - state.decoded_bytes {
            state.release_dead_projections();
        }
        let next_decoded = state
            .decoded_bytes
            .checked_add(decoded_bytes)
            .ok_or(DecodeBudgetError::DecodedByteLimit)?;
        if next_decoded > MAX_RETAINED_DECODED_BYTES {
            return Err(DecodeBudgetError::DecodedByteLimit);
        }
        state.decoded_bytes = next_decoded;
        Ok(DecodedBytesPermit {
            budget: self.clone(),
            decoded_bytes,
        })
    }

    #[cfg(test)]
    pub(crate) fn counters(&self) -> (usize, usize, usize) {
        let mut state = self.inner.bytes.lock();
        state.release_dead_projections();
        (
            MAX_QUEUED_DECODE_JOBS - self.inner.slots.available_permits(),
            state.encoded_bytes,
            state.decoded_bytes,
        )
    }
}

pub(crate) struct EncodedBytesPermit {
    budget: SharedDecodeBudget,
    encoded_bytes: usize,
}

impl Drop for EncodedBytesPermit {
    fn drop(&mut self) {
        let mut state = self.budget.inner.bytes.lock();
        state.encoded_bytes = state.encoded_bytes.saturating_sub(self.encoded_bytes);
    }
}

pub(crate) struct DecodeJobPermit {
    encoded: Option<EncodedBytesPermit>,
    _slot: OwnedSemaphorePermit,
}

impl DecodeJobPermit {
    pub(crate) fn release_encoded_bytes(&mut self) {
        self.encoded = None;
    }
}

pub(crate) struct DecodedBytesPermit {
    budget: SharedDecodeBudget,
    decoded_bytes: usize,
}

impl DecodedBytesPermit {
    pub(super) fn retire_with<T: Send + Sync + 'static>(&mut self, payload: &Arc<T>) {
        if Arc::strong_count(payload) > 1 {
            let weak = Arc::downgrade(payload);
            let mut state = self.budget.inner.bytes.lock();
            if state.projected.len() == state.projected.capacity() {
                state.release_dead_projections();
            }
            state
                .projected
                .push((weak, std::mem::take(&mut self.decoded_bytes)));
        }
    }

    pub(crate) fn belongs_to(&self, budget: &SharedDecodeBudget) -> bool {
        Arc::ptr_eq(&self.budget.inner, &budget.inner)
    }

    pub(crate) fn grow_to(&mut self, bytes: usize) -> Result<(), DecodeBudgetError> {
        if bytes <= self.decoded_bytes {
            return Ok(());
        }
        self.resize(bytes)
    }

    pub(crate) fn resize(&mut self, bytes: usize) -> Result<(), DecodeBudgetError> {
        let mut state = self.budget.inner.bytes.lock();
        if bytes.saturating_sub(self.decoded_bytes)
            > MAX_RETAINED_DECODED_BYTES - state.decoded_bytes
        {
            state.release_dead_projections();
        }
        let next = state
            .decoded_bytes
            .checked_sub(self.decoded_bytes)
            .and_then(|retained| retained.checked_add(bytes))
            .ok_or(DecodeBudgetError::DecodedByteLimit)?;
        if next > MAX_RETAINED_DECODED_BYTES {
            return Err(DecodeBudgetError::DecodedByteLimit);
        }
        state.decoded_bytes = next;
        self.decoded_bytes = bytes;
        Ok(())
    }
}

impl Drop for DecodedBytesPermit {
    fn drop(&mut self) {
        let mut state = self.budget.inner.bytes.lock();
        state.decoded_bytes = state.decoded_bytes.saturating_sub(self.decoded_bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_admission_is_bounded_and_drop_releases_every_charge() {
        let budget = SharedDecodeBudget::default();
        let permits = (0..MAX_QUEUED_DECODE_JOBS)
            .map(|_| budget.admit_job(0).expect("job within the bound"))
            .collect::<Vec<_>>();
        assert!(matches!(
            budget.admit_job(0),
            Err(DecodeBudgetError::JobLimit)
        ));
        assert_eq!(budget.counters(), (MAX_QUEUED_DECODE_JOBS, 0, 0));
        drop(permits);

        let encoded = budget
            .admit_job(MAX_QUEUED_ENCODED_BYTES)
            .expect("the exact encoded-byte bound is admitted");
        assert!(matches!(
            budget.admit_job(1),
            Err(DecodeBudgetError::EncodedByteLimit)
        ));
        drop(encoded);
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    #[test]
    fn decoded_resource_charge_lives_exactly_as_long_as_its_permit() {
        let budget = SharedDecodeBudget::default();
        let permit = budget
            .reserve_decoded(MAX_RETAINED_DECODED_BYTES)
            .expect("the exact decoded-byte bound is admitted");
        assert!(matches!(
            budget.reserve_decoded(1),
            Err(DecodeBudgetError::DecodedByteLimit)
        ));
        assert_eq!(budget.counters(), (0, 0, MAX_RETAINED_DECODED_BYTES));
        drop(permit);
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    #[test]
    fn growing_a_retained_resource_is_atomic_and_can_release_capacity() {
        let budget = SharedDecodeBudget::default();
        let mut first = budget.reserve_decoded(16).unwrap();
        let second = budget
            .reserve_decoded(MAX_RETAINED_DECODED_BYTES - 16)
            .unwrap();
        assert_eq!(first.resize(17), Err(DecodeBudgetError::DecodedByteLimit));
        assert_eq!(budget.counters().2, MAX_RETAINED_DECODED_BYTES);
        first.resize(8).unwrap();
        let third = budget.reserve_decoded(8).unwrap();
        drop((first, second, third));
        assert_eq!(budget.counters(), (0, 0, 0));
    }
}
