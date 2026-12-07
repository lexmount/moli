//! Timing for reused and continuously changing four-layer box shadows.
//!
//! Run with `cargo run --release -p moli-paint --example box_shadow_workload`.

use std::{hint::black_box, time::Instant};

use moli_layout::{
    PaintBoxShadow, PaintBrush, PaintColor, PaintCornerRadii, PaintCornerRadius, PaintFillRule,
    PaintFragment, PaintPoint, PaintRect, PaintShape, PaintSnapshot, PaintTransform2D,
    PaintViewport,
};
use moli_paint::{RasterPixelFormat, raster_buffer_layout, raster_snapshot_into};

const WIDTH: u32 = 900;
const HEIGHT: u32 = 540;
const DPR: f32 = 2.0;
const CARDS: usize = 24;
const FRAMES: usize = 36;

#[derive(Clone, Copy)]
enum Workload {
    Scroll,
    Animate,
}

fn snapshot(workload: Workload, frame: usize) -> PaintSnapshot {
    let mut snapshot = PaintSnapshot::new(
        PaintViewport::new(WIDTH, HEIGHT, DPR),
        PaintColor::new(0.92, 0.94, 0.96, 1.0),
    );
    for card in 0..CARDS {
        let x = 16.0 + (card % 6) as f32 * 148.0;
        let y = 16.0 + (card / 6) as f32 * 130.0;
        let (phase, scroll, radius, blur_delta) = match workload {
            Workload::Scroll => (0.0, (frame % 8) as f32, 20.0, 0.0),
            Workload::Animate => {
                // Every card and frame gets a distinct device phase, even
                // when the discrete blur window repeats.
                let phase = (frame * CARDS + card + 1) as f32 / 2048.0;
                let radius = 15.0 + ((frame + card * 3) % 17) as f32 * 0.625;
                let blur_delta = ((frame * 3 + card) % 9) as f32 * 0.25;
                (phase, 0.0, radius, blur_delta)
            }
        };
        let rect = PaintRect::new(
            x,
            y - scroll,
            106.0 + (card % 5) as f32 * 6.0,
            88.0 + (card % 4) as f32 * 6.0,
        );
        let radii = PaintCornerRadii::all(PaintCornerRadius::new(radius, radius));
        for (offset, blur, opacity) in [
            (18.0, 7.0, 0.01),
            (10.0, 6.0, 0.02),
            (4.0, 4.0, 0.03),
            (1.0, 2.0, 0.04),
        ] {
            snapshot.push_fragment(PaintFragment::BoxShadow(PaintBoxShadow {
                rect,
                radii,
                color: PaintColor::new(0.0, 0.0, 0.0, opacity),
                offset: PaintPoint::new(phase, offset),
                blur_radius: blur + blur_delta,
                spread_radius: 0.0,
                inset: false,
                transform: PaintTransform2D::IDENTITY,
            }));
        }
        snapshot.push_fragment(PaintFragment::Fill {
            shape: PaintShape::RoundedRect { rect, radii },
            brush: PaintBrush::Solid(PaintColor::WHITE),
            transform: PaintTransform2D::IDENTITY,
            fill_rule: PaintFillRule::NonZero,
        });
    }
    snapshot
}

fn main() -> Result<(), moli_paint::PaintError> {
    let layout = raster_buffer_layout(WIDTH as f32, HEIGHT as f32, DPR)?;
    let mut pixels = vec![0; layout.byte_len];
    for (name, workload) in [
        ("scroll (warm masks)", Workload::Scroll),
        ("animation (cold masks)", Workload::Animate),
    ] {
        for frame in 0..4 {
            raster_snapshot_into(
                &snapshot(workload, frame),
                &mut pixels,
                RasterPixelFormat::Bgra8,
            )?;
        }
        let mut elapsed = Vec::with_capacity(FRAMES);
        for frame in 4..4 + FRAMES {
            let snapshot = snapshot(workload, frame);
            let start = Instant::now();
            raster_snapshot_into(&snapshot, &mut pixels, RasterPixelFormat::Bgra8)?;
            elapsed.push(start.elapsed().as_secs_f64() * 1000.0);
            black_box(&pixels);
        }
        elapsed.sort_by(f64::total_cmp);
        println!(
            "{name} | {CARDS} cards × 4 shadows | {FRAMES} frames | median {:.2} ms | p95 {:.2} ms",
            (elapsed[FRAMES / 2 - 1] + elapsed[FRAMES / 2]) * 0.5,
            elapsed[(FRAMES * 95).div_ceil(100) - 1]
        );
    }
    Ok(())
}
