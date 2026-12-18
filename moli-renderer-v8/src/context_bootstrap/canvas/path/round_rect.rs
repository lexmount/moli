//! Rounded rectangles use the same path segments and arc tolerance as ellipse().

use super::{Canvas2dPathState, Point, Scalar};
use kurbo::Vec2;
use std::f64::consts::FRAC_PI_2;

// Each side constrains the same scale. Add radii in path precision so two
// finite, very large radii can still produce a visible arc in a small box.
fn corner_scale(width: f64, height: f64, [tl, tr, br, bl]: [Vec2; 4]) -> Scalar {
    let mut scale = Scalar::new(1.0);
    for (length, a, b) in [
        (width, tl.x, tr.x),
        (height, tr.y, br.y),
        (width, br.x, bl.x),
        (height, bl.y, tl.y),
    ] {
        let length = Scalar::new(length.abs());
        let sum = Scalar::new(a) + Scalar::new(b);
        if sum * scale > length {
            scale = length / sum;
        }
    }
    scale
}

impl Canvas2dPathState {
    pub(in crate::context_bootstrap::canvas) fn round_rect(
        &mut self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        radii: [Vec2; 4],
    ) {
        if width == 0.0 || height == 0.0 || radii.iter().all(|r| r.x == 0.0 || r.y == 0.0) {
            self.rect(x, y, width, height);
            return;
        }
        let Some([a, b, c, d]) = self.local_rect_points(x, y, width, height) else {
            return;
        };
        let transform = kurbo::Affine::new(self.transform.coefficients);
        let scale = corner_scale(width, height, radii);
        // Reflect offsets along each signed side to preserve both corner order and winding.
        let [tl, tr, br, bl] = radii.map(|r| Point {
            x: Scalar::new(r.x.copysign(width)) * scale,
            y: Scalar::new(r.y.copysign(height)) * scale,
        });
        self.move_to_canvas(
            Point {
                x: a.x + tl.x,
                y: a.y,
            }
            .transform(transform),
        );
        self.round_corner(b, -tr.x, tr.y, true);
        self.round_corner(c, -br.x, -br.y, false);
        self.round_corner(d, bl.x, -bl.y, true);
        self.round_corner(a, tl.x, tl.y, false);
        self.close_path();
        // The next command starts at the rectangle origin, not the first tangent.
        self.move_to_canvas(a.transform(transform));
    }

    fn round_corner(&mut self, vertex: Point, dx: Scalar, dy: Scalar, horizontal_first: bool) {
        let transform = kurbo::Affine::new(self.transform.coefficients);
        if dx.is_zero() || dy.is_zero() {
            self.line_to_canvas(vertex.transform(transform));
            return;
        }
        let radius = dx.lossy().abs().max(dy.lossy().abs());
        self.append_unit_arc(0.0, FRAC_PI_2, radius, |p| {
            // The unit arc runs from (1, 0) to (0, 1). Measure offsets from
            // the vertex and keep the final tangent exact at large scales.
            let u = if p.x.abs() < f64::EPSILON { 0.0 } else { p.x };
            let (x, y) = if horizontal_first { (p.y, u) } else { (u, p.y) };
            Point {
                x: vertex.x + dx * Scalar::new(1.0 - x),
                y: vertex.y + dy * Scalar::new(1.0 - y),
            }
            .transform(transform)
        });
    }
}
