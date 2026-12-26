use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) const IMAGE_DECODE_SLOTS: usize = 64;
pub(super) const MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;
// A full backlog must leave room to read one maximum-size input, including
// the first digest lookup for an image whose pixels may already be cached.
const PROCESS_QUEUE_LIMIT: usize = MAX_INPUT_BYTES - moli_image::MAX_ENCODED_IMAGE_BYTES;
// One suspended page cannot monopolize the process backlog.
pub(crate) const MAX_QUEUED_IMAGE_BYTES: usize = PROCESS_QUEUE_LIMIT / 2;
pub(crate) const MAX_RETAINED_IMAGE_DECODED_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct SharedImageResourceBudget {
    slots: Arc<Semaphore>,
    waiting: Arc<Semaphore>,
    state: Arc<Mutex<ImageResourceBudgetState>>,
}

impl Default for SharedImageResourceBudget {
    fn default() -> Self {
        Self::with_state(Arc::default())
    }
}

#[derive(Default)]
struct ImageResourceBudgetState {
    input_bytes: usize,
    queued_bytes: usize,
    decoded_bytes: usize,
    peak_decoded_bytes: usize,
    raster_decodes: u64,
    raster_output_bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImageResourceBudgetError {
    QueueByteLimit,
    DecodedByteLimit,
}

impl SharedImageResourceBudget {
    pub(super) fn new_queue(&self) -> Self {
        Self::with_state(self.state.clone())
    }

    fn with_state(state: Arc<Mutex<ImageResourceBudgetState>>) -> Self {
        Self {
            state,
            slots: Arc::new(Semaphore::new(IMAGE_DECODE_SLOTS)),
            waiting: Arc::new(Semaphore::new(MAX_QUEUED_IMAGE_BYTES)),
        }
    }

    pub(super) fn same_queue(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.slots, &other.slots)
    }

    /// Never block the page thread: it needs to drain completions to free slots.
    /// The queue covers input bytes, per-request storage, and a measured
    /// SVG tree while it waits for the page to authorize a replacement.
    pub(crate) fn admit_job(
        &self,
        waiting_bytes: usize,
    ) -> Result<ImageDecodeJob, ImageResourceBudgetError> {
        match self.slots.clone().try_acquire_owned() {
            Ok(slot) => Ok(ImageDecodeJob::Active(slot)),
            Err(_) => self
                .reserve_queued(waiting_bytes)
                .map(ImageDecodeJob::Waiting),
        }
    }

    pub(crate) fn reserve_queued(
        &self,
        bytes: usize,
    ) -> Result<ImageInputPermit, ImageResourceBudgetError> {
        let page = self
            .waiting
            .clone()
            .try_acquire_many_owned(
                u32::try_from(bytes).map_err(|_| ImageResourceBudgetError::QueueByteLimit)?,
            )
            .map_err(|_| ImageResourceBudgetError::QueueByteLimit)?;
        self.reserve_input_bytes(bytes, Some(page))
    }

    pub(crate) fn reserve_input(
        &self,
        bytes: usize,
    ) -> Result<ImageInputPermit, ImageResourceBudgetError> {
        self.reserve_input_bytes(bytes, None)
    }

    fn reserve_input_bytes(
        &self,
        bytes: usize,
        queued: Option<OwnedSemaphorePermit>,
    ) -> Result<ImageInputPermit, ImageResourceBudgetError> {
        let mut state = self.state.lock();
        if bytes > MAX_INPUT_BYTES - state.input_bytes
            || (queued.is_some() && bytes > PROCESS_QUEUE_LIMIT - state.queued_bytes)
        {
            return Err(ImageResourceBudgetError::QueueByteLimit);
        }
        state.input_bytes += bytes;
        if queued.is_some() {
            state.queued_bytes += bytes;
        }
        Ok(ImageInputPermit {
            budget: self.clone(),
            bytes,
            queued,
        })
    }

    pub(super) fn decoded_headroom(&self) -> usize {
        MAX_RETAINED_IMAGE_DECODED_BYTES - self.state.lock().decoded_bytes
    }

    pub(crate) fn reserve_decoded(
        &self,
        decoded_bytes: usize,
    ) -> Result<ImageDecodedBytesPermit, ImageResourceBudgetError> {
        let mut state = self.state.lock();
        let next = state
            .decoded_bytes
            .checked_add(decoded_bytes)
            .filter(|&bytes| bytes <= MAX_RETAINED_IMAGE_DECODED_BYTES)
            .ok_or(ImageResourceBudgetError::DecodedByteLimit)?;
        state.decoded_bytes = next;
        state.peak_decoded_bytes = state.peak_decoded_bytes.max(next);
        Ok(ImageDecodedBytesPermit {
            budget: self.clone(),
            decoded_bytes,
        })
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
        let state = self.state.lock();
        let jobs = IMAGE_DECODE_SLOTS - self.slots.available_permits();
        (
            jobs,
            MAX_QUEUED_IMAGE_BYTES - self.waiting.available_permits(),
            state.decoded_bytes,
        )
    }
}

pub(crate) enum ImageDecodeJob {
    Active(OwnedSemaphorePermit),
    Waiting(ImageInputPermit),
}

impl ImageDecodeJob {
    pub(crate) async fn start(self) -> (OwnedSemaphorePermit, Option<ImageInputPermit>) {
        match self {
            Self::Active(slot) => (slot, None),
            Self::Waiting(mut reservation) => {
                let slot = reservation
                    .budget
                    .slots
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("the image decoder never closes its semaphore");
                // Transfer the existing charge without racing a new admission.
                reservation.budget.state.lock().queued_bytes -= reservation.bytes;
                reservation.queued = None;
                (slot, Some(reservation))
            }
        }
    }
}

pub(crate) struct ImageInputPermit {
    budget: SharedImageResourceBudget,
    bytes: usize,
    queued: Option<OwnedSemaphorePermit>,
}

impl Drop for ImageInputPermit {
    fn drop(&mut self) {
        let mut state = self.budget.state.lock();
        state.input_bytes -= self.bytes;
        if self.queued.is_some() {
            state.queued_bytes -= self.bytes;
        }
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

    pub(crate) fn belongs_to(&self, budget: &SharedImageResourceBudget) -> bool {
        self.budget.same_queue(budget)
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
        let waiting = budget.admit_job(MAX_QUEUED_IMAGE_BYTES).unwrap();
        assert!(matches!(
            budget.admit_job(1),
            Err(ImageResourceBudgetError::QueueByteLimit)
        ));
        drop(waiting);
        assert_eq!(budget.counters(), (IMAGE_DECODE_SLOTS, 0, 0));
        drop(permits);

        let encoded = budget
            .reserve_queued(MAX_QUEUED_IMAGE_BYTES)
            .expect("the exact encoded-byte bound is admitted");
        assert!(matches!(
            budget.reserve_queued(1),
            Err(ImageResourceBudgetError::QueueByteLimit)
        ));
        drop(encoded);
        assert_eq!(budget.counters(), (0, 0, 0));
    }

    #[tokio::test]
    async fn waiting_and_active_inputs_share_a_hard_limit_with_reader_headroom() {
        let budget = SharedImageResourceBudget::default();
        let mut busy = (0..IMAGE_DECODE_SLOTS)
            .map(|_| budget.admit_job(0).unwrap())
            .collect::<Vec<_>>();
        let waiting = budget.admit_job(MAX_QUEUED_IMAGE_BYTES).unwrap();
        assert!(budget.admit_job(1).is_err());
        let other = budget.new_queue();
        assert!(matches!(other.admit_job(1), Ok(ImageDecodeJob::Active(_))));
        let other_waiting = other.reserve_queued(MAX_QUEUED_IMAGE_BYTES).unwrap();
        assert!(budget.new_queue().reserve_queued(1).is_err());
        let input = budget
            .reserve_input(moli_image::MAX_ENCODED_IMAGE_BYTES)
            .unwrap();
        assert!(budget.reserve_input(1).is_err());
        drop(busy.pop());
        let (slot, active) = waiting.start().await;
        assert_eq!(budget.counters().1, 0);
        assert!(budget.reserve_queued(1).is_err());
        drop((slot, active, input, busy, other_waiting));
        let _all = budget.reserve_input(MAX_INPUT_BYTES).unwrap();
        assert!(budget.reserve_queued(1).is_err());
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
