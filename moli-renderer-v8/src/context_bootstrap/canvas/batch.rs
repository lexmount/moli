//! Delay short source-over strokes until the next bitmap consumer. Rasterize
//! independent masks in parallel, but blend each one on the owner thread in
//! submission order. Combining paths in one scene changes edge rounding.
use moli_canvas::composite_rgba8_over;
use moli_layout::PaintStroke;
use moli_paint::CanvasStrokeRasterizer;
use rayon::prelude::*;
use std::{cell::RefCell, rc::Rc, sync::LazyLock};

const MAX_STROKES: usize = 512;
const MAX_BYTES: usize = 4 * 1024 * 1024;

// Keep the budget in uncompressed bytes, even if we end up storing less.
// A batch of larger masks can fill it before it reaches 128 strokes.
fn should_parallelize(count: usize, bytes: usize) -> bool {
    count >= 128 || (count >= 16 && bytes >= 512 * 1024)
}

// Keep 32 pixels at each end of wide, sparse strokes. Only pack a
// mask when at least half of every row can be omitted.
const EDGE_BYTES: usize = 32 * 4;

// Share the workers between isolates. Small draws and platforms without
// worker threads keep using the isolate's own scratch renderer.
static WORKERS: LazyLock<Option<rayon::ThreadPool>> = LazyLock::new(|| {
    let n = std::thread::available_parallelism().ok()?.get().min(4);
    if n < 2 {
        return None;
    }
    rayon::ThreadPoolBuilder::new()
        .num_threads(n)
        .thread_name(|i| format!("canvas-stroke-{i}"))
        .build()
        .ok()
});

// Moving or splitting a path before rasterization changes edge rounding.
// Check the actual pixels after rasterization, including the antialiased fringe.
fn can_pack_edges(row_bytes: usize, mask: &[u8]) -> bool {
    row_bytes >= 4 * EDGE_BYTES
        && mask.chunks_exact(row_bytes).all(|row| {
            let (blocks, tail) = row[EDGE_BYTES..row_bytes - EDGE_BYTES].as_chunks::<64>();
            blocks.iter().all(|block| *block == [0; 64]) && tail.iter().all(|&byte| byte == 0)
        })
}

struct Command {
    stroke: PaintStroke,
    x: usize,
    y: usize,
    width: u32,
    height: u32,
    edges_only: bool,
}

impl Command {
    fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    fn packed_row_bytes(&self) -> usize {
        if self.edges_only {
            2 * EDGE_BYTES
        } else {
            self.width as usize * 4
        }
    }

    fn pack(&mut self, group: &mut Vec<u8>, mask: &[u8]) {
        let width = self.width as usize * 4;
        self.edges_only = can_pack_edges(width, mask);
        if self.edges_only {
            for row in mask.chunks_exact(width) {
                group.extend_from_slice(&row[..EDGE_BYTES]);
                group.extend_from_slice(&row[width - EDGE_BYTES..]);
            }
        } else {
            group.extend_from_slice(mask);
        }
    }

    fn blend(&self, pixels: &mut [u8], stride: usize, mask: &[u8]) {
        let row_bytes = self.width as usize * 4;
        let start = self.y * stride + self.x * 4;
        for (dst, src) in pixels[start..]
            .chunks_mut(stride)
            .zip(mask.chunks_exact(self.packed_row_bytes()))
        {
            let dst = &mut dst[..row_bytes];
            if self.edges_only {
                let (left, right) = src.split_at(EDGE_BYTES);
                composite_rgba8_over(&mut dst[..EDGE_BYTES], left);
                composite_rgba8_over(&mut dst[row_bytes - EDGE_BYTES..], right);
            } else {
                composite_rgba8_over(dst, src);
            }
        }
    }
}

pub(super) type PendingStrokes = Rc<RefCell<StrokeBatch>>;

pub(super) struct StrokeBatch {
    jobs: Vec<Command>,
    bytes: usize,
    rasterizer: Rc<RefCell<CanvasStrokeRasterizer>>,
}

impl StrokeBatch {
    pub(super) fn new(rasterizer: Rc<RefCell<CanvasStrokeRasterizer>>) -> Self {
        Self {
            jobs: Vec::new(),
            bytes: 0,
            rasterizer,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    pub(super) fn push(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        bounds: kurbo::Rect,
        stroke: PaintStroke,
    ) {
        let job = Command {
            stroke,
            x: bounds.x0 as usize,
            y: bounds.y0 as usize,
            width: bounds.width() as u32,
            height: bounds.height() as u32,
            edges_only: false,
        };
        if self.jobs.len() == MAX_STROKES || self.bytes + job.bytes() > MAX_BYTES {
            self.flush(pixels, width);
        }
        self.bytes += job.bytes();
        self.jobs.push(job);
    }

    pub(super) fn flush(&mut self, pixels: &mut [u8], width: u32) {
        if self.jobs.is_empty() {
            return;
        }
        let stride = width as usize * 4;
        if should_parallelize(self.jobs.len(), self.bytes)
            && let Some(pool) = WORKERS.as_ref()
        {
            let jobs = &mut self.jobs;
            // Give workers additional groups to steal when a few large
            // strokes are concentrated in one part of the batch.
            let chunk_size = jobs.len().div_ceil(4 * pool.current_num_threads());
            // Only owned geometry and ordinary Rust bytes cross threads.
            // Indexed collection preserves the original order of the groups.
            let groups: Vec<_> = pool.install(|| {
                jobs.par_chunks_mut(chunk_size)
                    .map(rasterize_group)
                    .collect()
            });
            for (chunk, group) in jobs.chunks(chunk_size).zip(groups) {
                let mut remaining = group.as_slice();
                for job in chunk {
                    let (mask, rest) =
                        remaining.split_at(job.packed_row_bytes() * job.height as usize);
                    job.blend(pixels, stride, mask);
                    remaining = rest;
                }
            }
        } else {
            let mut rasterizer = self.rasterizer.borrow_mut();
            for job in &self.jobs {
                if let Ok(mask) = rasterizer.rasterize(job.width, job.height, &job.stroke) {
                    job.blend(pixels, stride, &mask);
                }
            }
        }
        self.jobs.clear();
        self.bytes = 0;
    }
}

fn rasterize_group(jobs: &mut [Command]) -> Vec<u8> {
    // The dedicated pool has at most four threads. Reuse its bounded
    // scratch buffers across groups, never the isolate's renderer.
    thread_local! {
        static RASTERIZER: RefCell<CanvasStrokeRasterizer> = RefCell::default();
    }
    RASTERIZER.with_borrow_mut(|rasterizer| {
        let mut group = Vec::with_capacity(jobs.iter().map(Command::bytes).sum());
        for job in jobs {
            match rasterizer.rasterize(job.width, job.height, &job.stroke) {
                Ok(mask) => job.pack(&mut group, &mask),
                Err(_) => group.resize(group.len() + job.bytes(), 0),
            }
        }
        group
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_filling_the_byte_budget_still_run_in_parallel() {
        for side in [90, 91, 182, 256] {
            let bytes = side * side * 4;
            let count = MAX_BYTES / bytes;
            assert!(should_parallelize(count, count * bytes));
        }
        assert!(!should_parallelize(4, 1024 * 1024));
        assert!(!should_parallelize(32, 32 * 1024));
        assert!(should_parallelize(128, 128 * 1024));
    }

    #[test]
    fn edge_packing_checks_every_row_including_partial_blocks() {
        let stride = 4 * EDGE_BYTES + 4;
        let mut mask = vec![0; 3 * stride];
        for row in mask.chunks_exact_mut(stride) {
            row[EDGE_BYTES - 1] = 255;
            row[stride - EDGE_BYTES] = 1;
        }
        assert!(can_pack_edges(stride, &mask));
        for x in [EDGE_BYTES, stride - EDGE_BYTES - 1] {
            mask[2 * stride + x] = 1;
            assert!(!can_pack_edges(stride, &mask));
            mask[2 * stride + x] = 0;
        }
        assert!(!can_pack_edges(32, &[0; 32]));
    }
}
