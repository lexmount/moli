//! Deferred Canvas 2D paths. The context owns one surface and lends its
//! destination bytes only during playback. No script objects reach workers.
use crate::layer::{CanvasLayer, covered};
use crate::{Rgba8Rect, pixel::composite_pixel_over};
use moli_layout::{PaintBrush, PaintFragment, PaintShape};
use moli_paint::coverage::{Coverage, Draw, Path};
use rayon::prelude::*;
use std::sync::{Arc, LazyLock};

const COMMAND_BYTES: usize = 256 * 1024;
const COVERAGE_BYTES: usize = 1024 * 1024;
const MAX_DRAWS: usize = 512;

static WORKERS: LazyLock<Option<rayon::ThreadPool>> = LazyLock::new(|| {
    let n = std::thread::available_parallelism().ok()?.get().min(4);
    if n < 2 {
        return None;
    }
    rayon::ThreadPoolBuilder::new()
        .num_threads(n)
        .thread_name(|i| format!("canvas-coverage-{i}"))
        .build()
        .ok()
});

#[derive(Default)]
struct CommandBuffer {
    draws: Vec<Draw>,
    commands: usize,
    coverage: usize,
}

impl CommandBuffer {
    fn rasterize(&self) -> Vec<Coverage> {
        let n = self.draws.len();
        if (n >= 128 || (n >= 16 && self.coverage >= 128 * 1024))
            && let Some(pool) = WORKERS.as_ref()
        {
            let group = n.div_ceil(2 * pool.current_num_threads());
            // Indexed collection preserves submission order across workers.
            pool.install(|| {
                self.draws
                    .par_chunks(group)
                    .map(Coverage::rasterize)
                    .collect()
            })
        } else {
            vec![Coverage::rasterize(&self.draws)]
        }
    }
}

pub struct CanvasSurface {
    width: u32,
    height: u32,
    pending: CommandBuffer,
    defer_composite: bool,
    layer: Option<Arc<CanvasLayer>>,
}

impl CanvasSurface {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pending: CommandBuffer::default(),
            defer_composite: false,
            layer: None,
        }
    }

    /// Defer source-over work for canvases likely to feed a GPU texture.
    /// Limit the full-size index to 4 MiB and both texture axes to 2048.
    pub fn for_texture(width: u32, height: u32) -> Self {
        let mut surface = Self::new(width, height);
        surface.defer_composite =
            width <= 2048 && height <= 2048 && (65536..=1024 * 1024).contains(&(width * height));
        surface
    }

    pub fn is_empty(&self) -> bool {
        self.pending.draws.is_empty() && self.layer.is_none()
    }

    /// Return the unmodified operation when the caller needs the general
    /// snapshot path. The input transform already includes the crop offset.
    pub fn record(
        &mut self,
        pixels: &mut [u8],
        bounds: Rgba8Rect,
        fragment: PaintFragment,
    ) -> Option<PaintFragment> {
        let (path, dashes) = match &fragment {
            PaintFragment::Stroke(s) if s.dash_pattern.is_empty() => {
                (&s.path, s.dash_pattern.capacity())
            }
            PaintFragment::Fill {
                shape: PaintShape::Path(p),
                brush: PaintBrush::Solid(_),
                ..
            } => (p, 0),
            _ => return Some(fragment),
        };
        let commands = size_of::<Draw>()
            + path.elements.capacity() * size_of::<moli_layout::PaintPathElement>()
            + dashes * size_of::<f32>();
        if bounds.width > 1024
            || bounds.height > 1024
            || bounds.width * bounds.height > 65536
            || commands > COMMAND_BYTES
            || path.elements.len() > 256
            || !bounds.fits_within(self.width, self.height)
        {
            return Some(fragment);
        }
        let path = match fragment {
            PaintFragment::Stroke(s) => Path::Stroke(s),
            PaintFragment::Fill {
                shape: PaintShape::Path(path),
                brush: PaintBrush::Solid(color),
                transform,
                fill_rule,
            } => Path::Fill {
                path,
                transform,
                rule: fill_rule,
                color,
            },
            _ => unreachable!(),
        };
        // Charge a full tile-aligned A8 rectangle even for sparse paths.
        let coverage =
            bounds.width.next_multiple_of(4) as usize * bounds.height.next_multiple_of(4) as usize;
        if self.pending.draws.len() == MAX_DRAWS
            || self.pending.commands + commands > COMMAND_BYTES
            || self.pending.coverage + coverage > COVERAGE_BYTES
        {
            self.submit(pixels);
        }
        self.pending.commands += commands;
        self.pending.coverage += coverage;
        self.pending.draws.push(Draw {
            origin: [bounds.x, bounds.y],
            size: [bounds.width as u16, bounds.height as u16],
            path,
        });
        if pixels.len() < 256 * 1024 {
            self.flush(pixels);
        }
        None
    }

    /// A snapshot borrows no Canvas bytes. The caller must also capture the
    /// underlying bitmap after this call, since submission can drain a layer.
    pub fn texture_layer(&mut self, pixels: &mut [u8]) -> Option<Arc<CanvasLayer>> {
        if !self.defer_composite {
            return None;
        }
        self.submit(pixels);
        self.layer.clone()
    }

    fn resolve(&mut self, pixels: &mut [u8]) {
        if let Some(layer) = self.layer.take() {
            layer.composite(pixels);
        }
    }

    pub fn flush(&mut self, pixels: &mut [u8]) {
        self.resolve(pixels);
        self.play(pixels, None);
    }

    fn submit(&mut self, pixels: &mut [u8]) {
        if self.pending.draws.is_empty() {
            return;
        }
        // A previously submitted upload may still own the frozen image.
        let layer = match self.layer.take().map(Arc::try_unwrap) {
            Some(Ok(layer)) => Some(layer),
            shared if self.defer_composite => {
                if let Some(Err(image)) = shared {
                    image.composite(pixels);
                }
                CanvasLayer::try_new(pixels.len() / 4)
            }
            _ => None,
        };
        self.play(pixels, layer);
    }

    fn play(&mut self, pixels: &mut [u8], mut layer: Option<CanvasLayer>) {
        if self.pending.draws.is_empty() {
            return;
        }
        assert_eq!(crate::byte_len(self.width, self.height), Some(pixels.len()));
        let buffer = std::mem::take(&mut self.pending);
        let stride = self.width as usize;
        let target = pixels.as_chunks_mut::<4>().0;
        for group in buffer.rasterize() {
            if layer.is_some() {
                // Once the layer is full, drain it in order and finish this
                // batch on the CPU. The current sample has not been appended.
                visit(&group, stride, |i, color, a| {
                    if let Some(image) = &mut layer {
                        if image.push(i, color, a) {
                            return;
                        }
                        image.composite(target.as_flattened_mut());
                        layer = None;
                    }
                    composite_pixel_over(&mut target[i], &covered(color, a));
                });
            } else {
                visit(&group, stride, |i, color, a| {
                    composite_pixel_over(&mut target[i], &covered(color, a));
                });
            }
        }
        self.layer = layer.map(Arc::new);
    }
}

fn visit(coverage: &Coverage, stride: usize, mut emit: impl FnMut(usize, [u8; 4], u8)) {
    for run in coverage.runs() {
        let start = run.y as usize * stride + run.x as usize;
        let rows = usize::from(run.rows);
        if let Some(columns) = run.columns {
            for (x, column) in columns.iter().enumerate() {
                if *column == [0; 4] {
                    continue;
                }
                for (y, &a) in column[..rows].iter().enumerate() {
                    if a != 0 {
                        emit(start + y * stride + x, run.premultiplied, a);
                    }
                }
            }
        } else {
            for y in 0..rows {
                for x in 0..usize::from(run.width) {
                    emit(start + y * stride + x, run.premultiplied, 255);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_layout::{
        PaintColor, PaintFillRule, PaintLineCap, PaintLineJoin, PaintPath, PaintPathElement as El,
        PaintPoint, PaintRect, PaintSnapshot, PaintStroke, PaintTransform2D, PaintViewport,
    };

    fn fragment(i: usize) -> PaintFragment {
        let path = PaintPath {
            elements: vec![
                El::MoveTo(PaintPoint::new(1.25, 0.5)),
                El::QuadTo(PaintPoint::new(15., 9.25), PaintPoint::new(30., 1.75)),
                El::LineTo(PaintPoint::new(26.25, 21.)),
                El::LineTo(PaintPoint::new(3.5, 17.)),
                El::Close,
            ],
            bounds: PaintRect::new(1.25, 0.5, 28.75, 20.5),
        };
        let color = PaintColor::new((i % 19) as f32 / 18., 0.21, 0.88, (i % 256) as f32 / 255.);
        let transform = PaintTransform2D::translation((i % 5) as f32 * 0.25, -0.25);
        if i.is_multiple_of(3) {
            PaintFragment::Fill {
                shape: PaintShape::Path(path),
                brush: PaintBrush::Solid(color),
                transform,
                fill_rule: if i.is_multiple_of(2) {
                    PaintFillRule::EvenOdd
                } else {
                    PaintFillRule::NonZero
                },
            }
        } else {
            PaintFragment::Stroke(PaintStroke {
                path,
                color,
                transform,
                width: (i % 7 + 1) as f32 / 3.,
                join: PaintLineJoin::Round,
                start_cap: PaintLineCap::Round,
                end_cap: PaintLineCap::Round,
                miter_limit: 10.,
                dash_pattern: vec![],
                dash_offset: 0.,
            })
        }
    }

    #[test]
    fn coverage_matches_ordered_snapshot_playback_across_flushes() {
        let mut surface = CanvasSurface::new(256, 256);
        let mut pixels = vec![0; 256 * 256 * 4];
        let mut expected = pixels.clone();
        for i in 0..700 {
            let (x, y) = ((i * 13 % 226) as u32, (i * 7 % 236) as u32);
            let bounds = Rgba8Rect::new(x, y, 31, 21).unwrap();
            let op = fragment(i);
            let mut snapshot =
                PaintSnapshot::new(PaintViewport::new(31, 21, 1.), PaintColor::TRANSPARENT);
            snapshot.push_fragment(op.clone());
            let reference = moli_paint::raster_snapshot(&snapshot).unwrap();
            for (dy, row) in reference
                .rgba
                .as_chunks::<{ 31 * 4 }>()
                .0
                .iter()
                .enumerate()
            {
                let offset = ((y as usize + dy) * 256 + x as usize) * 4;
                crate::composite_rgba8_over(&mut expected[offset..offset + row.len()], row);
            }
            assert!(surface.record(&mut pixels, bounds, op).is_none());
            assert!(surface.pending.commands <= COMMAND_BYTES);
            assert!(surface.pending.coverage <= COVERAGE_BYTES);
            assert!(surface.pending.draws.len() <= MAX_DRAWS);
        }
        assert!(!surface.is_empty());
        surface.flush(&mut pixels);
        assert!(surface.is_empty());
        assert_eq!(surface.pending.draws.capacity(), 0);
        let differences = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(expected.as_chunks::<4>().0)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .take(4)
            .collect::<Vec<_>>();
        assert!(differences.is_empty(), "{differences:?}");
    }

    #[test]
    fn large_and_dashed_draws_leave_pending_commands_intact_for_the_write_barrier() {
        let mut surface = CanvasSurface::new(512, 512);
        let mut pixels = vec![0; 512 * 512 * 4];
        let small = Rgba8Rect::new(0, 0, 31, 21).unwrap();
        assert!(surface.record(&mut pixels, small, fragment(20)).is_none());
        let mut dashed = fragment(5);
        let PaintFragment::Stroke(stroke) = &mut dashed else {
            unreachable!()
        };
        stroke.dash_pattern = vec![2., 1.];
        assert!(surface.record(&mut pixels, small, dashed).is_some());
        assert!(
            surface
                .record(
                    &mut pixels,
                    Rgba8Rect::new(0, 0, 512, 512).unwrap(),
                    fragment(40)
                )
                .is_some()
        );
        assert_eq!(surface.pending.draws.len(), 1);
        assert!(pixels.iter().all(|&c| c == 0));
        surface.flush(&mut pixels);
        assert!(pixels.iter().any(|&c| c != 0));
    }
    #[test]
    fn texture_snapshot_is_immutable_and_resolves_on_cpu_access() {
        let mut gpu = CanvasSurface::for_texture(256, 256);
        let mut cpu = CanvasSurface::new(256, 256);
        let mut pixels = vec![47; 256 * 256 * 4];
        let mut expected = pixels.clone();
        for i in 0..700 {
            let bounds = Rgba8Rect::new((i % 223) as u32, (i % 231) as u32, 31, 21).unwrap();
            assert!(gpu.record(&mut pixels, bounds, fragment(i)).is_none());
            assert!(cpu.record(&mut expected, bounds, fragment(i)).is_none());
        }
        let first = gpu.texture_layer(&mut pixels).unwrap();
        let mut base = pixels.clone();
        cpu.flush(&mut expected);
        let old = expected.clone();
        // Exhaust the per-pixel depth during a second upload. The triggering
        // sample and all subsequent samples must be composited exactly once.
        for i in 0..360 {
            let bounds = Rgba8Rect::new(3, 5, 31, 21).unwrap();
            assert!(gpu.record(&mut pixels, bounds, fragment(i)).is_none());
            assert!(cpu.record(&mut expected, bounds, fragment(i)).is_none());
        }
        let _ = gpu.texture_layer(&mut pixels);
        gpu.flush(&mut pixels);
        cpu.flush(&mut expected);
        first.composite(&mut base);
        assert!(old == base);
        assert!(pixels == expected);
        assert!(gpu.is_empty());
    }
}
