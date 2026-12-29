//! Count coordinate lookups inside one outermost read. A batch, its nested
//! CSSOM queries and embedded hit tests share a timer. Benchmark builds only.
use std::{cell::Cell, time::Instant};

#[derive(Clone, Copy, Default)]
struct Visits {
    coordinates: usize,
    hit_runs: usize,
    hit_fragments: usize,
}

thread_local! {
    static ACTIVE: Cell<Option<Visits>> = const { Cell::new(None) };
}

pub(super) struct Read {
    measurement: u64,
    operation: &'static str,
    start: Instant,
}

impl Read {
    pub(super) fn start(measurement: u64, operation: &'static str) -> Option<Self> {
        if measurement == 0 || ACTIVE.get().is_some() {
            return None;
        }
        ACTIVE.set(Some(Visits::default()));
        Some(Self {
            measurement,
            operation,
            start: Instant::now(),
        })
    }

    pub(super) fn coordinate() {
        ACTIVE.update(|value| {
            value.map(|mut v| {
                v.coordinates += 1;
                v
            })
        });
    }

    pub(super) fn hit_run() {
        ACTIVE.update(|value| {
            value.map(|mut v| {
                v.hit_runs += 1;
                v
            })
        });
    }

    pub(super) fn hit_fragment() {
        ACTIVE.update(|value| {
            value.map(|mut v| {
                v.hit_fragments += 1;
                v
            })
        });
    }
}

impl Drop for Read {
    fn drop(&mut self) {
        let elapsed_ns = self.start.elapsed().as_nanos();
        if let Some(visits) = ACTIVE.take() {
            tracing::info!(target: "moli_cpu_profile", stage = "layout_read",
                measurement = self.measurement, operation = self.operation,
                coordinate_reads = visits.coordinates, hit_runs = visits.hit_runs,
                hit_fragments = visits.hit_fragments, elapsed_ns);
        }
    }
}
