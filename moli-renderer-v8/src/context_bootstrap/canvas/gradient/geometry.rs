use kurbo::Point;
#[derive(Clone, Copy)]
pub(in super::super) enum Geometry {
    Linear(Point, Point),
    Radial {
        start: Point,
        end: Point,
        r0: f64,
        r1: f64,
    },
    Conic {
        center: Point,
        angle: f64,
    },
}

impl Geometry {
    pub(in super::super) fn linear(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self::Linear(Point::new(x0, y0), Point::new(x1, y1))
    }
    pub(in super::super) fn radial(x0: f64, y0: f64, r0: f64, x1: f64, y1: f64, r1: f64) -> Self {
        Self::Radial {
            start: Point::new(x0, y0),
            end: Point::new(x1, y1),
            r0,
            r1,
        }
    }
    pub(in super::super) fn conic(angle: f64, x: f64, y: f64) -> Self {
        Self::Conic {
            center: Point::new(x, y),
            angle: angle.rem_euclid(std::f64::consts::TAU),
        }
    }

    pub(in super::super) fn parameter(self, point: Point) -> Option<f64> {
        if !point.is_finite() {
            return None;
        }
        match self {
            Self::Linear(start, end) => {
                let [start, end, point] = scaled([start, end, point], 0.0).0;
                let axis = end - start;
                let length = axis.dot(axis);
                (length > 0.0).then(|| (point - start).dot(axis) / length)
            }
            Self::Conic { center, angle } => {
                let v = point - center;
                Some(
                    (v.y.atan2(v.x) - angle).rem_euclid(std::f64::consts::TAU)
                        / std::f64::consts::TAU,
                )
            }
            Self::Radial { start, end, r0, r1 } => {
                let ([start, end, point], scale) = scaled([start, end, point], r0.max(r1));
                radial(point, start, end, r0 / scale, r1 / scale)
            }
        }
    }
}

// Normalize before squaring to avoid overflow and underflow at large and small scales.
fn scaled(points: [Point; 3], radius: f64) -> ([Point; 3], f64) {
    let scale = points
        .iter()
        .fold(radius, |s, p| s.max(p.x.abs()).max(p.y.abs()));
    if scale == 0.0 {
        return (points, 1.0);
    }
    (points.map(|p| Point::new(p.x / scale, p.y / scale)), scale)
}

// Solve the two-circle cone equation. The last non-negative radius wins.
fn radial(point: Point, start: Point, end: Point, r0: f64, r1: f64) -> Option<f64> {
    if start == end && r0 == r1 {
        return None;
    }
    let dc = end - start;
    let p = point - start;
    let dr = r1 - r0;
    let a = dc.dot(dc) - dr * dr;
    let b = -2.0 * (p.dot(dc) + r0 * dr);
    let c = p.dot(p) - r0 * r0;
    if a == 0.0 {
        if b == 0.0 {
            return (c == 0.0).then(|| if dr > 0.0 { f64::INFINITY } else { -r0 / dr });
        }
        let t = -c / b;
        return (r0 + dr * t >= 0.0).then_some(t);
    }
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return None;
    }
    let q = -0.5 * (b + disc.sqrt().copysign(b));
    let candidates = if q == 0.0 { [0.0; 2] } else { [q / a, c / q] };
    candidates
        .into_iter()
        .filter(|t| r0 + dr * *t >= 0.0)
        .max_by(f64::total_cmp)
}
