use kurbo::{Arc, BezPath, PathEl, Point, SvgArc, Vec2};
use svgtypes::{SimplePathSegment, SimplifyingPathParser};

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

// svgtypes accepts legacy trailing decimal points. SVG 2 aligns path numbers
// with CSS; bound its input before the first malformed number so complete
// preceding commands still contribute geometry.
// https://svgwg.org/svg2-draft/paths.html#PathDataBNF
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
mod number_grammar_tests {
    use super::*;

    #[test]
    fn malformed_numbers_preserve_only_complete_geometry_commands() {
        let prefix = path_geometry("M1 2L3 4").unwrap();
        for suffix in [
            "L1. 2L8 9",
            "L. 2L8 9",
            "L1e 2L8 9",
            "L1e+ 2L8 9",
            "L+ 2L8 9",
        ] {
            let raw = format!("M1 2L3 4{suffix}");
            assert_eq!(path_geometry(&raw).unwrap(), prefix, "{raw}");
        }
        assert!(path_geometry("M1. 2L3 4").unwrap().elements().is_empty());
    }

    #[test]
    fn valid_signed_fractional_and_exponent_numbers_retain_geometry() {
        let expected = path_geometry("M1 2L3 4L0.5 -0.25L10 20").unwrap();
        assert_eq!(
            path_geometry("M+1 +2L3e0 4E+0L.5-.25L1e1 2e1").unwrap(),
            expected
        );
        let raw = "M1 2L3 4L1é 2";
        assert_eq!(
            path_geometry(raw).unwrap(),
            path_geometry("M1 2L3 4").unwrap()
        );
    }
}
