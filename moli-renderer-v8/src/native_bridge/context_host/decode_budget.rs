use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(in crate::native_bridge::context_host) const MAX_QUEUED_DECODE_JOBS: usize = 64;
pub(in crate::native_bridge::context_host) const MAX_QUEUED_ENCODED_BYTES: usize =
    256 * 1024 * 1024;
pub(in crate::native_bridge::context_host) const MAX_RETAINED_DECODED_BYTES: usize =
    256 * 1024 * 1024;

#[derive(Clone)]
pub(in crate::native_bridge::context_host) struct SharedDecodeBudget {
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
pub(in crate::native_bridge::context_host) enum DecodeBudgetError {
    JobLimit,
    EncodedByteLimit,
    DecodedByteLimit,
}

impl SharedDecodeBudget {
    pub(in crate::native_bridge::context_host) fn admit_job(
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

    pub(in crate::native_bridge::context_host) fn reserve_encoded_bytes(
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

    pub(in crate::native_bridge::context_host) fn close_jobs(&self) {
        self.inner.slots.close();
    }

    pub(in crate::native_bridge::context_host) fn reserve_decoded(
        &self,
        decoded_bytes: usize,
    ) -> Result<DecodedBytesPermit, DecodeBudgetError> {
        let mut state = self.inner.bytes.lock();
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
    pub(in crate::native_bridge::context_host) fn counters(&self) -> (usize, usize, usize) {
        let state = self.inner.bytes.lock();
        (
            MAX_QUEUED_DECODE_JOBS - self.inner.slots.available_permits(),
            state.encoded_bytes,
            state.decoded_bytes,
        )
    }
}

pub(in crate::native_bridge::context_host) struct EncodedBytesPermit {
    budget: SharedDecodeBudget,
    encoded_bytes: usize,
}

impl EncodedBytesPermit {
    pub(in crate::native_bridge::context_host) async fn wait_for_slot(
        self,
    ) -> Option<DecodeJobPermit> {
        let slot = self.budget.inner.slots.clone().acquire_owned().await.ok()?;
        Some(DecodeJobPermit {
            encoded: Some(self),
            _slot: slot,
        })
    }
}

impl Drop for EncodedBytesPermit {
    fn drop(&mut self) {
        let mut state = self.budget.inner.bytes.lock();
        state.encoded_bytes = state.encoded_bytes.saturating_sub(self.encoded_bytes);
    }
}

pub(in crate::native_bridge::context_host) struct DecodeJobPermit {
    encoded: Option<EncodedBytesPermit>,
    _slot: OwnedSemaphorePermit,
}

impl DecodeJobPermit {
    pub(in crate::native_bridge::context_host) fn release_encoded_bytes(&mut self) {
        self.encoded = None;
    }
}

pub(in crate::native_bridge::context_host) struct DecodedBytesPermit {
    budget: SharedDecodeBudget,
    decoded_bytes: usize,
}

impl DecodedBytesPermit {
    pub(in crate::native_bridge::context_host) fn resize(
        &mut self,
        bytes: usize,
    ) -> Result<(), DecodeBudgetError> {
        let mut state = self.budget.inner.bytes.lock();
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
