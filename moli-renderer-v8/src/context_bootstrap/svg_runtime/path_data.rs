use moli_svg::{SvgPath, SvgPathCommand, svg_path_from_commands};
use style::values::specified::svg_path::{CoordPair, PathCommand, SVGPathData};

/// Promote computed binary32 coordinates directly into the geometry engine.
pub(super) fn geometry_path(path: &SVGPathData) -> SvgPath {
    let path = path.normalize(false);
    svg_path_from_commands(path.commands().iter().map(|command| match *command {
        PathCommand::Move { point } => SvgPathCommand::MoveTo(coordinates(point)),
        PathCommand::Line { point } => SvgPathCommand::LineTo(coordinates(point)),
        PathCommand::HLine { x } => SvgPathCommand::HorizontalTo(f64::from(f32::from(x))),
        PathCommand::VLine { y } => SvgPathCommand::VerticalTo(f64::from(f32::from(y))),
        PathCommand::CubicCurve {
            point,
            control1,
            control2,
        } => SvgPathCommand::CubicTo {
            control1: coordinates(control1),
            control2: coordinates(control2),
            to: coordinates(point),
        },
        PathCommand::QuadCurve { point, control1 } => SvgPathCommand::QuadTo {
            control: coordinates(control1),
            to: coordinates(point),
        },
        PathCommand::SmoothCubic { point, control2 } => SvgPathCommand::SmoothCubicTo {
            control2: coordinates(control2),
            to: coordinates(point),
        },
        PathCommand::SmoothQuad { point } => SvgPathCommand::SmoothQuadTo(coordinates(point)),
        PathCommand::Arc {
            point,
            radii,
            arc_sweep,
            arc_size,
            rotate,
        } => SvgPathCommand::ArcTo {
            radii: (
                f64::from(radii.rx),
                f64::from(radii.ry.as_ref().copied().unwrap_or(radii.rx)),
            ),
            rotation_degrees: f64::from(rotate),
            large_arc: arc_size as u8 != 0,
            sweep: arc_sweep as u8 != 0,
            to: coordinates(point),
        },
        PathCommand::Close => SvgPathCommand::Close,
    }))
}

fn coordinates(point: impl Into<CoordPair>) -> (f64, f64) {
    let point = point.into();
    (f64::from(point.x), f64::from(point.y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_svg::parse_path_data;

    #[test]
    fn computed_path_coordinates_retain_precision_across_svg_commands() {
        for raw in [
            "M0 0L134217728 0",
            "M0 0h134217728v1",
            "M1 2c0 1 1 1 2 0s1 -1 2 0",
            "M1 2q1 1 2 0t2 0",
            "M0 0a3 2 45 1 1 5 2",
            "M1 2L4 2L4 6zzl3 2",
            "M0 0A134217728 134217728 0 1 1 134217728 134217728",
        ] {
            let (computed, valid) = SVGPathData::parse_bytes(raw.as_bytes());
            assert!(valid, "{raw}");
            let typed_path = geometry_path(&computed);
            let authored_path = parse_path_data(raw);
            assert_eq!(typed_path.elements(), authored_path.elements(), "{raw}");
        }
    }
}
