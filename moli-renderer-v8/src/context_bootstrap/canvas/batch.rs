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
const MIN_PARALLEL: usize = 128;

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

struct Command {
    stroke: PaintStroke,
    x: usize,
    y: usize,
    width: u32,
    height: u32,
}

impl Command {
    fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    fn blend(&self, pixels: &mut [u8], stride: usize, mask: &[u8]) {
        let row_bytes = self.width as usize * 4;
        let start = self.y * stride + self.x * 4;
        for (dst, src) in pixels[start..]
            .chunks_mut(stride)
            .zip(mask.chunks_exact(row_bytes))
        {
            composite_rgba8_over(&mut dst[..row_bytes], src);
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
        if self.jobs.len() >= MIN_PARALLEL
            && let Some(pool) = WORKERS.as_ref()
        {
            let jobs = &self.jobs;
            let chunk_size = jobs.len().div_ceil(pool.current_num_threads());
            // Only owned geometry and ordinary Rust bytes cross threads.
            // Indexed collection preserves the original order of the groups.
            let groups: Vec<_> =
                pool.install(|| jobs.par_chunks(chunk_size).map(rasterize_group).collect());
            for (chunk, group) in jobs.chunks(chunk_size).zip(groups) {
                let mut remaining = group.as_slice();
                for job in chunk {
                    let (mask, rest) = remaining.split_at(job.bytes());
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

fn rasterize_group(jobs: &[Command]) -> Vec<u8> {
    let mut rasterizer = CanvasStrokeRasterizer::default();
    let mut group = Vec::with_capacity(jobs.iter().map(Command::bytes).sum());
    for job in jobs {
        match rasterizer.rasterize(job.width, job.height, &job.stroke) {
            Ok(mask) => group.extend_from_slice(&mask),
            Err(_) => group.resize(group.len() + job.bytes(), 0),
        }
    }
    group
}
