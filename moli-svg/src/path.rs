use kurbo::{Arc, BezPath, PathEl, Point, SvgArc, Vec2};
use svgtypes::{PathParser, PathSegment, SimplePathSegment, SimplifyingPathParser};

/// A parsed SVG command retaining its relative form and original coordinates.
/// Consumers choose their own numeric boundary, such as SVG DOM binary32.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgPathSegment {
    pub command: char,
    pub values: Vec<f64>,
}

/// Read complete commands until the first grammar error, without CSS clamping.
pub fn parse_path_segments(raw: &str) -> impl Iterator<Item = SvgPathSegment> + '_ {
    PathParser::from(path_data_before_invalid_number(raw))
        .map_while(Result::ok)
        .map(|segment| {
            let command = segment.command() as char;
            let values = match segment {
                PathSegment::MoveTo { x, y, .. }
                | PathSegment::LineTo { x, y, .. }
                | PathSegment::SmoothQuadratic { x, y, .. } => vec![x, y],
                PathSegment::HorizontalLineTo { x, .. } => vec![x],
                PathSegment::VerticalLineTo { y, .. } => vec![y],
                PathSegment::CurveTo {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                    ..
                } => vec![x1, y1, x2, y2, x, y],
                PathSegment::SmoothCurveTo { x2, y2, x, y, .. } => vec![x2, y2, x, y],
                PathSegment::Quadratic { x1, y1, x, y, .. } => vec![x1, y1, x, y],
                PathSegment::EllipticalArc {
                    rx,
                    ry,
                    x_axis_rotation,
                    large_arc,
                    sweep,
                    x,
                    y,
                    ..
                } => vec![
                    rx,
                    ry,
                    x_axis_rotation,
                    f64::from(u8::from(large_arc)),
                    f64::from(u8::from(sweep)),
                    x,
                    y,
                ],
                PathSegment::ClosePath { .. } => vec![],
            };
            SvgPathSegment {
                command: if command.eq_ignore_ascii_case(&'z') {
                    'Z'
                } else {
                    command
                },
                values,
            }
        })
}

pub type SvgPath = BezPath;

/// Absolute SVG path commands. Smooth commands retain their SVG reflection
/// rules until geometry is constructed.
#[derive(Clone, Copy, Debug)]
pub enum SvgPathCommand {
    MoveTo((f64, f64)),
    LineTo((f64, f64)),
    HorizontalTo(f64),
    VerticalTo(f64),
    CubicTo {
        control1: (f64, f64),
        control2: (f64, f64),
        to: (f64, f64),
    },
    SmoothCubicTo {
        control2: (f64, f64),
        to: (f64, f64),
    },
    QuadTo {
        control: (f64, f64),
        to: (f64, f64),
    },
    SmoothQuadTo((f64, f64)),
    ArcTo {
        radii: (f64, f64),
        rotation_degrees: f64,
        large_arc: bool,
        sweep: bool,
        to: (f64, f64),
    },
    Close,
}

enum PreviousControl {
    Cubic(Point),
    Quadratic(Point),
    None,
}

pub fn svg_path_from_commands(commands: impl IntoIterator<Item = SvgPathCommand>) -> SvgPath {
    use SvgPathCommand::*;

    let mut path = BezPath::new();
    let mut current = Point::ORIGIN;
    let mut subpath_start = Point::ORIGIN;
    let mut previous_control = PreviousControl::None;
    let mut closed = false;
    for command in commands {
        if path.elements().is_empty() && !matches!(command, MoveTo(_)) {
            continue;
        }
        if closed && !matches!(command, MoveTo(_) | Close) {
            path.move_to(current);
            closed = false;
        }
        let (endpoint, control) = match command {
            MoveTo(to) => {
                subpath_start = to.into();
                closed = false;
                path.move_to(subpath_start);
                (subpath_start, PreviousControl::None)
            }
            LineTo(to) => {
                path.line_to(to);
                (to.into(), PreviousControl::None)
            }
            HorizontalTo(x) => {
                let to = Point::new(x, current.y);
                path.line_to(to);
                (to, PreviousControl::None)
            }
            VerticalTo(y) => {
                let to = Point::new(current.x, y);
                path.line_to(to);
                (to, PreviousControl::None)
            }
            CubicTo {
                control1,
                control2,
                to,
            } => {
                path.curve_to(control1, control2, to);
                (to.into(), PreviousControl::Cubic(control2.into()))
            }
            SmoothCubicTo { control2, to } => {
                let control1 = match previous_control {
                    PreviousControl::Cubic(point) => current + (current - point),
                    _ => current,
                };
                path.curve_to(control1, control2.into(), to.into());
                (to.into(), PreviousControl::Cubic(control2.into()))
            }
            QuadTo { control, to } => {
                path.quad_to(control, to);
                (to.into(), PreviousControl::Quadratic(control.into()))
            }
            SmoothQuadTo(to) => {
                let control = match previous_control {
                    PreviousControl::Quadratic(point) => current + (current - point),
                    _ => current,
                };
                path.quad_to(control, to.into());
                (to.into(), PreviousControl::Quadratic(control))
            }
            ArcTo {
                radii,
                rotation_degrees,
                large_arc,
                sweep,
                to,
            } => {
                let to = to.into();
                append_svg_arc(
                    &mut path,
                    SvgArc {
                        from: current,
                        to,
                        radii: Vec2::new(radii.0, radii.1),
                        x_rotation: rotation_degrees.to_radians(),
                        large_arc,
                        sweep,
                    },
                );
                (to, PreviousControl::None)
            }
            Close => {
                if !closed {
                    path.close_path();
                    closed = true;
                }
                (subpath_start, PreviousControl::None)
            }
        };
        current = endpoint;
        previous_control = control;
    }
    path
}

fn append_svg_arc(path: &mut BezPath, source: SvgArc) {
    let Some(arc) = Arc::from_svg_arc(&source) else {
        path.line_to(source.to);
        return;
    };
    // Keep the subdivision and exact endpoint used by authored SVG path
    // parsing, including at magnitudes above the absolute tolerance.
    let tolerance = 0.1_f64.max(arc.radii.x.max(arc.radii.y) * (16.0 * f64::EPSILON));
    let start = path.elements().len();
    arc.to_cubic_beziers(tolerance, |control1, control2, to| {
        path.curve_to(control1, control2, to);
    });
    if let Some(PathEl::CurveTo(_, _, to)) = path.elements_mut()[start..].last_mut() {
        *to = source.to;
    }
}

/// Parse SVG path data, preserving the complete segments before any parse error.
pub fn parse_path_data(raw: &str) -> SvgPath {
    let mut path = BezPath::new();
    for segment in SimplifyingPathParser::from(path_data_before_invalid_number(raw)) {
        let Ok(segment) = segment else {
            break;
        };
        match segment {
            SimplePathSegment::MoveTo { x, y } => path.move_to((x, y)),
            SimplePathSegment::LineTo { x, y } => path.line_to((x, y)),
            SimplePathSegment::CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => path.curve_to((x1, y1), (x2, y2), (x, y)),
            SimplePathSegment::Quadratic { x1, y1, x, y } => {
                path.quad_to((x1, y1), (x, y));
            }
            SimplePathSegment::ClosePath => path.close_path(),
        }
    }
    path
}

fn path_data_before_invalid_number(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut position = 0;
    while let Some(&byte) = bytes.get(position) {
        match byte {
            b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b',' | b'A' | b'C' | b'H' | b'L' | b'M'
            | b'Q' | b'S' | b'T' | b'V' | b'Z' | b'a' | b'c' | b'h' | b'l' | b'm' | b'q' | b's'
            | b't' | b'v' | b'z' => position += 1,
            b'+' | b'-' | b'.' | b'0'..=b'9' => {
                let number_start = position;
                if matches!(bytes[position], b'+' | b'-') {
                    position += 1;
                }

                let integer_start = position;
                while bytes.get(position).is_some_and(u8::is_ascii_digit) {
                    position += 1;
                }
                let has_integer = position != integer_start;

                if bytes.get(position) == Some(&b'.') {
                    position += 1;
                    let fraction_start = position;
                    while bytes.get(position).is_some_and(u8::is_ascii_digit) {
                        position += 1;
                    }
                    if position == fraction_start {
                        return &raw[..number_start];
                    }
                } else if !has_integer {
                    return &raw[..number_start];
                }

                if matches!(bytes.get(position), Some(b'e' | b'E')) {
                    position += 1;
                    if matches!(bytes.get(position), Some(b'+' | b'-')) {
                        position += 1;
                    }
                    let exponent_start = position;
                    while bytes.get(position).is_some_and(u8::is_ascii_digit) {
                        position += 1;
                    }
                    if position == exponent_start {
                        return &raw[..number_start];
                    }
                }
            }
            _ => return raw,
        }
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_path_segments_preserve_commands_and_stop_at_invalid_suffixes() {
        let segments: Vec<_> =
            parse_path_segments("m1 2 3 4h5v6c1 2 3 4 5 6s7 8 9 10q1 2 3 4t5 6a2 3 45 1 0 7 8z")
                .collect();
        assert_eq!(
            segments.iter().map(|s| s.command).collect::<String>(),
            "mlhvcsqtaZ"
        );
        assert_eq!(segments[1].values, vec![3.0, 4.0]);
        assert_eq!(segments[8].values, vec![2.0, 3.0, 45.0, 1.0, 0.0, 7.0, 8.0]);
        assert!(segments[9].values.is_empty());
        for raw in ["M1 2L", "M1 2L1. 2L3 4", "M1 2L1e 2L3 4", "M1 2X3 4"] {
            let parsed: Vec<_> = parse_path_segments(raw).collect();
            assert_eq!(parsed.len(), 1, "{raw}");
            assert_eq!(parsed[0].command, 'M');
            assert_eq!(parsed[0].values, vec![1.0, 2.0]);
        }
        assert_eq!(parse_path_segments("Z").count(), 0);
        assert_eq!(parse_path_segments("L1 2").count(), 0);
        // Geometry users retain double coordinates; DOM users must reject,
        // rather than clamp, a value that overflows their binary32 boundary.
        let huge: Vec<_> = parse_path_segments("M0 0L1e40 2").collect();
        assert_eq!(huge[1].values[0], 1e40);
        assert!(!(huge[1].values[0] as f32).is_finite());
    }
}
