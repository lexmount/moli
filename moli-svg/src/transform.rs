use moli_css_parse::{UnitlessAngle, UnitlessLength};

use crate::length::number_prefix_len;
use crate::matrix::{SvgMatrixComponents, serialize_number};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgTransformKind {
    Matrix,
    Translate,
    Scale,
    Rotate,
    SkewX,
    SkewY,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgTransform {
    pub kind: SvgTransformKind,
    pub angle: f64,
    pub matrix: SvgMatrixComponents,
    pub rotation_center: (f64, f64),
}

impl SvgTransform {
    pub fn matrix(matrix: SvgMatrixComponents) -> Self {
        Self {
            kind: SvgTransformKind::Matrix,
            angle: 0.0,
            matrix,
            rotation_center: (0.0, 0.0),
        }
    }

    pub fn translate(tx: f64, ty: f64) -> Self {
        Self {
            kind: SvgTransformKind::Translate,
            angle: 0.0,
            matrix: SvgMatrixComponents::translate(tx, ty),
            rotation_center: (0.0, 0.0),
        }
    }

    pub fn scale(sx: f64, sy: f64) -> Self {
        Self {
            kind: SvgTransformKind::Scale,
            angle: 0.0,
            matrix: SvgMatrixComponents::scale(sx, sy),
            rotation_center: (0.0, 0.0),
        }
    }

    pub fn rotate(angle: f64, cx: f64, cy: f64) -> Self {
        Self {
            kind: SvgTransformKind::Rotate,
            angle,
            matrix: SvgMatrixComponents::rotate_around(angle, cx, cy),
            rotation_center: (cx, cy),
        }
    }

    pub fn skew_x(angle: f64) -> Self {
        Self {
            kind: SvgTransformKind::SkewX,
            angle,
            matrix: SvgMatrixComponents::skew_x(angle),
            rotation_center: (0.0, 0.0),
        }
    }

    pub fn skew_y(angle: f64) -> Self {
        Self {
            kind: SvgTransformKind::SkewY,
            angle,
            matrix: SvgMatrixComponents::skew_y(angle),
            rotation_center: (0.0, 0.0),
        }
    }

    pub fn serialize(self) -> String {
        match self.kind {
            SvgTransformKind::Matrix => self.matrix.serialize_transform_matrix(),
            SvgTransformKind::Translate => format!(
                "translate({} {})",
                serialize_number(self.matrix.e),
                serialize_number(self.matrix.f)
            ),
            SvgTransformKind::Scale => format!(
                "scale({} {})",
                serialize_number(self.matrix.a),
                serialize_number(self.matrix.d)
            ),
            SvgTransformKind::Rotate => format!(
                "rotate({} {} {})",
                serialize_number(self.angle),
                serialize_number(self.rotation_center.0),
                serialize_number(self.rotation_center.1)
            ),
            SvgTransformKind::SkewX => format!("skewX({})", serialize_number(self.angle)),
            SvgTransformKind::SkewY => format!("skewY({})", serialize_number(self.angle)),
        }
    }
}

pub fn parse_transform_attribute(raw: &str) -> Option<Vec<SvgTransform>> {
    let mut transforms = Vec::new();
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let (name, args) = rest.split_once('(')?;
        let mut args = Arguments(args.trim_start());
        transforms.push(args.transform(name.trim_end())?);
        rest = args.0.strip_prefix(')')?.trim_start();
        if let Some(after_comma) = rest.strip_prefix(',') {
            rest = after_comma.trim_start();
            if rest.is_empty() {
                return None;
            }
        }
    }
    Some(transforms)
}

pub fn consolidate_transform_matrices(
    matrices: impl IntoIterator<Item = SvgMatrixComponents>,
) -> Option<SvgMatrixComponents> {
    let mut matrices = matrices.into_iter();
    let first = matrices.next()?;
    Some(matrices.fold(first, SvgMatrixComponents::multiply))
}

pub fn serialize_transform_list(matrices: &[SvgMatrixComponents]) -> String {
    matrices
        .iter()
        .map(|matrix| matrix.serialize_transform_matrix())
        .collect::<Vec<_>>()
        .join(" ")
}

// SVG permits comma-wsp, adjacent signed numbers and a rotation center.
// Consume the operands directly so the matrix and the DOM metadata always
// come from the same values, including for rotations about a negative Z axis.
struct Arguments<'a>(&'a str);

impl Arguments<'_> {
    fn transform(&mut self, name: &str) -> Option<SvgTransform> {
        use SvgTransform as T;

        Some(cssparser::match_ignore_ascii_case! { name,
            "matrix" => T::matrix(SvgMatrixComponents {
                a: self.number()?,
                b: self.number()?,
                c: self.number()?,
                d: self.number()?,
                e: self.number()?,
                f: self.number()?,
            }),
            "matrix3d" => {
                let mut values = [0.0; 16];
                for value in &mut values {
                    *value = self.number()?;
                }
                T::matrix(affine_matrix3d_components(&values)?)
            },
            "translate" => {
                let x = self.length()?;
                let y = if self.done() { 0.0 } else { self.length()? };
                T::translate(x, y)
            },
            "translatex" => T::translate(self.length()?, 0.0),
            "translatey" => T::translate(0.0, self.length()?),
            "translatez" if self.length()? == 0.0 => T::matrix(SvgMatrixComponents::identity()),
            "translate3d" => {
                let translation = T::translate(self.length()?, self.length()?);
                if self.length()? != 0.0 {
                    return None;
                }
                translation
            },
            "scale" => {
                let x = self.number()?;
                let y = if self.done() { x } else { self.number()? };
                T::scale(x, y)
            },
            "scalex" => T::scale(self.number()?, 1.0),
            "scaley" => T::scale(1.0, self.number()?),
            "scalez" if self.number()? == 1.0 => T::matrix(SvgMatrixComponents::identity()),
            "scale3d" => {
                let scale = T::scale(self.number()?, self.number()?);
                if self.number()? != 1.0 {
                    return None;
                }
                scale
            },
            "rotate" => {
                let angle = self.angle()?;
                let (cx, cy) = if self.done() { (0.0, 0.0) } else { (self.length()?, self.length()?) };
                T::rotate(angle, cx, cy)
            },
            "rotatez" => T::rotate(self.angle()?, 0.0, 0.0),
            "rotatex" | "rotatey" if self.angle()? == 0.0 => T::matrix(SvgMatrixComponents::identity()),
            "rotate3d" => {
                let (x, y, z) = (self.number()?, self.number()?, self.number()?);
                if x != 0.0 || y != 0.0 || z == 0.0 {
                    return None;
                }
                T::rotate(z.signum() * self.angle()?, 0.0, 0.0)
            },
            "skewx" => T::skew_x(self.angle()?),
            "skewy" => T::skew_y(self.angle()?),
            _ => return None,
        })
    }

    fn done(&self) -> bool {
        self.0.starts_with(')')
    }

    fn number(&mut self) -> Option<f64> {
        let end = number_prefix_len(self.0)?;
        let value = moli_css_parse::parse_number(&self.0[..end])?;
        self.advance(end)?;
        Some(value)
    }

    fn length(&mut self) -> Option<f64> {
        self.dimension(|text| moli_css_parse::parse_px_length(text, UnitlessLength::Any))
    }

    fn angle(&mut self) -> Option<f64> {
        self.dimension(|text| moli_css_parse::parse_angle_degrees(text, UnitlessAngle::Degrees))
    }

    fn dimension(&mut self, resolve: fn(&str) -> Option<f64>) -> Option<f64> {
        let end = if let Some(number) = number_prefix_len(self.0) {
            let tail = &self.0[number..];
            let rest = tail.trim_start_matches(|ch: char| ch.is_ascii_alphabetic());
            if tail.len() == rest.len() {
                let value = moli_css_parse::parse_number(&self.0[..number])?;
                self.advance(number)?;
                return Some(value);
            }
            self.0.len() - rest.len()
        } else {
            // Only the CSS math operand uses CSS tokenization. Keep SVG names,
            // separators and unitless doubles out of CSS error recovery.
            let mut input = cssparser::Parser::new(self.0);
            let name = input.expect_function().ok()?;
            if !self.0.starts_with(name.as_ref()) {
                return None;
            }
            let end = input
                .parse_nested_block(|args| {
                    while args.next_including_whitespace_and_comments().is_ok() {}
                    Ok::<_, cssparser::ParseError<()>>(args.position())
                })
                .ok()?;
            if input.slice_from(end) != ")" {
                return None;
            }
            input.position().byte_index()
        };
        let value = resolve(&self.0[..end])?;
        self.advance(end)?;
        Some(value)
    }

    fn advance(&mut self, end: usize) -> Option<()> {
        let tail = &self.0[end..];
        let next = tail.trim_start();
        self.0 = if let Some(rest) = next.strip_prefix(',') {
            let rest = rest.trim_start();
            if rest.starts_with(')') {
                return None;
            }
            rest
        } else if next.len() < tail.len() || next.starts_with([')', '+', '-']) {
            next
        } else {
            return None;
        };
        Some(())
    }
}

fn affine_matrix3d_components(values: &[f64; 16]) -> Option<SvgMatrixComponents> {
    if values[2] != 0.0
        || values[3] != 0.0
        || values[6] != 0.0
        || values[7] != 0.0
        || values[8] != 0.0
        || values[9] != 0.0
        || values[10] != 1.0
        || values[11] != 0.0
        || values[14] != 0.0
        || values[15] != 1.0
    {
        return None;
    }
    Some(SvgMatrixComponents {
        a: values[0],
        b: values[1],
        c: values[4],
        d: values[5],
        e: values[12],
        f: values[13],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn svg_arguments_keep_double_precision_and_css_math_boundaries() {
        let transforms = parse_transform_attribute(
            "translate (1.0000000000000002-.5), scale(-1.25e+3) \
             rotate(calc(0.25turn) max(1px, 3px) -2px)rotate3d(0,0,-1,45deg)",
        )
        .unwrap();
        assert_eq!(
            transforms,
            [
                SvgTransform::translate(1.0000000000000002, -0.5),
                SvgTransform::scale(-1250.0, -1250.0),
                SvgTransform::rotate(90.0, 3.0, -2.0),
                SvgTransform::rotate(-45.0, 0.0, 0.0),
            ]
        );
        assert_eq!(
            parse_transform_attribute("translate(calc(1px /* ) */ + 2px) 4)").unwrap(),
            [SvgTransform::translate(3.0, 4.0)]
        );
    }

    #[test]
    fn svg_arguments_require_balanced_functions_and_valid_separators() {
        for invalid in [
            "scale(e10)",
            "scale(1,)",
            "rotate(90 10)",
            "translate(1,,2)",
            "translate(1.2.3)",
            "translate(1/**/2)",
            "translate(/**/calc(2px))",
            "translate(calc(2px)",
            "translate(1px 2px) ,",
            "rotate(0)/*x*/scale(2)",
            r"tr\61nslate(2)",
            r"translate(2p\78)",
            "rotate3d(0 1 0 20)",
        ] {
            assert!(parse_transform_attribute(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn svg_transform_serialization_preserves_function_and_rotation_center() {
        for value in [
            SvgTransform::matrix(SvgMatrixComponents {
                a: 2.0,
                b: 3.0,
                c: 4.0,
                d: 5.0,
                e: 1024.0,
                f: -1024.0,
            }),
            SvgTransform::translate(0.1, 1024.0),
            SvgTransform::scale(2.5, 3.5),
            SvgTransform::rotate(0.0, 13.0, 17.0),
            SvgTransform::rotate(90.0, 13.0, 17.0),
            SvgTransform::skew_x(45.0),
            SvgTransform::skew_y(-45.0),
        ] {
            let parsed = parse_transform_attribute(&value.serialize()).unwrap();
            assert_eq!(parsed, vec![value]);
        }
    }
}
