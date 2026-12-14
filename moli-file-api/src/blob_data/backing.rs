//! Blob allocations share one resident budget. Decide once per backing so
//! clones, slices, object URLs and storage writes all see the same location.
use super::*;
use crate::body_data::{BodyData, run_on_shared_body_worker};
use std::sync::atomic::{AtomicUsize, Ordering};

const MEMORY_LIMIT: usize = 16 * 1024 * 1024;
static RESIDENT: AtomicUsize = AtomicUsize::new(0);

pub(super) struct Reservation(usize);

impl Reservation {
    fn acquire(size: usize) -> Option<Self> {
        RESIDENT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(size)
                    .filter(|total| *total <= MEMORY_LIMIT)
            })
            .ok()
            .map(|_| Self(size))
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        RESIDENT.fetch_sub(self.0, Ordering::Relaxed);
    }
}

// Bytes exposed by as_bytes() must stay immutable for the lifetime of the
// borrowed slice. An overflow allocation is a source from the start. Only
// blocking workers touch its mutex, never a JS constructor or a clone.
#[derive(Debug)]
struct Overflow(Arc<Mutex<BodyData>>);

impl Overflow {
    fn new(bytes: Bytes) -> Self {
        let data = Arc::new(Mutex::new(BodyData::from(bytes)));
        let pending = Arc::downgrade(&data);
        run_on_shared_body_worker(move || {
            if let Some(data) = pending.upgrade() {
                // Infallible constructors keep a readable original on I/O
                // failure. A durable consumer can retry and report the error.
                let _ = Self(data).finish();
            }
        });
        Self(data)
    }

    fn finish(&self) -> io::Result<()> {
        let mut data = self.0.lock();
        if let Some(bytes) = data.bytes() {
            *data = BodyData::offload(bytes)?;
        }
        Ok(())
    }
}

impl BlobSource for Overflow {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        let data = self.0.clone();
        run_on_shared_body_worker(move || {
            let body = data.lock().clone();
            complete(body.read_range(range.start, range.len()));
        });
    }
}

impl BlobData {
    pub(crate) fn from_memory(bytes: Bytes, retained: usize) -> Self {
        let length = bytes.len();
        let Some(reservation) = Reservation::acquire(retained) else {
            return Self::from_source(Arc::new(Overflow::new(bytes)), length);
        };
        Self {
            backing: Arc::new(Backing::Memory(bytes, reservation)),
            offset: 0,
            length,
        }
    }

    pub(super) fn from_shared(bytes: Arc<[u8]>) -> Self {
        let length = bytes.len();
        let Some(reservation) = Reservation::acquire(length) else {
            return Self::from_source(Arc::new(Overflow::new(Bytes::from_owner(bytes))), length);
        };
        Self {
            backing: Arc::new(Backing::Shared(bytes, reservation)),
            offset: 0,
            length,
        }
    }

    /// Simulate a slow disk while the overflow backing is being updated.
    #[cfg(feature = "test-support")]
    pub fn hold_overflow_for_test(&self, hold: impl FnOnce()) {
        let (source, _) = self.source_range::<Overflow>().expect("overflow Blob");
        let _guard = source.0.lock();
        hold();
    }

    /// Take a long-lived reference on a blocking-capable worker. Apply
    /// backpressure to any pending offload without pulling an external source
    /// or depending on a second worker to start the write.
    pub fn retain(&self) -> io::Result<Self> {
        if let Some((source, _)) = self.source_range::<Overflow>() {
            source.finish()?;
        } else if let Backing::Parts(parts) = self.backing.as_ref() {
            for part in parts {
                if let Some((source, _)) = part.source_range::<Overflow>() {
                    source.finish()?;
                }
            }
        }
        Ok(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_allocation_shares_its_charge_and_overflow_across_consumers() {
        let first = BlobData::from(vec![1; MEMORY_LIMIT * 3 / 4]);
        assert!(first.as_bytes().is_some());
        let slice = first.slice(10..20);
        let held = first.retain().unwrap();
        assert_eq!(held.identity_hash(), first.identity_hash());
        drop((first, held));
        let mut allocation = Vec::with_capacity(MEMORY_LIMIT / 2);
        allocation.resize(1024, 3);
        let next = BlobData::from(allocation);
        let view = next.slice(5..10);
        let stored = next.retain().unwrap();
        let another = view.retain().unwrap();
        assert_eq!(next.identity_hash(), stored.identity_hash());
        let backing = next.source_range::<Overflow>().unwrap().0;
        let other = another.source_range::<Overflow>().unwrap().0;
        assert!(std::ptr::eq(backing, other));
        assert!(backing.0.lock().bytes().is_none());
        assert_eq!(another.read_blocking().unwrap(), [3; 5]);
        let upload = slice.memory_bytes().unwrap();
        assert_eq!(slice.as_bytes().unwrap().as_ptr(), upload.as_ptr());
        drop(slice);
        assert!(Reservation::acquire(MEMORY_LIMIT / 2).is_none());
        drop(upload);
        assert!(Reservation::acquire(MEMORY_LIMIT / 2).is_some());
        assert_eq!(stored.read_blocking().unwrap(), vec![3; 1024]);
    }
}
