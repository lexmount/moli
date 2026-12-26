pub use style::moli_transform::{CssTransformFunction, parse_transform_function_list};

use cssparser::{ParseError, Parser};
use euclid::default::Transform3D;
use style::{
    moli_declaration_block::with_detached_style_context,
    parser::Parse,
    values::{
        generics::transform::{PerspectiveFunction, ToAbsoluteLength, ToMatrix, ToRadians},
        specified::transform::{Transform, TransformOperation as Op},
    },
};

/// The specified transform rejects percentages and relative lengths without
/// a reference box. Dimension comes from syntax, even for an identity product.
pub fn parse_dom_transform_matrix(text: &str) -> Option<([f64; 16], bool)> {
    with_detached_style_context(|context| {
        // Reject context-dependent units during parsing, before functions such
        // as sign() can fold the reference to a plain number.
        let mut context = context.clone();
        context
            .parsing_mode
            .insert(style_traits::ParsingMode::DISALLOW_COMPUTATIONALLY_DEPENDENT);
        let parse = |source: &str| {
            Parser::new(source)
                .parse_entirely(|p| Transform::parse(&context, p))
                .ok()
        };
        let compat;
        let (transform, source) = if let Some(value) = parse(text) {
            (value, text)
        } else {
            // Some existing DOMMatrix callers use space-separated arguments.
            // Only try this non-CSS input grammar after the native parse fails.
            let functions = parse_transform_function_list(text)?;
            compat = functions
                .into_iter()
                .map(|f| format!("{}({})", f.name, f.arguments.join(",")))
                .collect::<String>();
            (parse(&compat)?, compat.as_str())
        };
        let mut product = Transform3D::<f64>::identity();
        let mut is_2d = true;
        let mut tokens = Parser::new(source);
        for op in transform.0.iter() {
            tokens.expect_function().ok()?;
            if let Op::Perspective(PerspectiveFunction::Length(length)) = op
                && length.to_pixel_length(None).ok()? <= 0.0
            {
                return None;
            }
            let mut matrix = op.to_3d_matrix(None).ok()?;
            match op {
                Op::Rotate(angle) | Op::RotateZ(angle) => {
                    // Preserve the DOMMatrix Z rotation's direct sin/cos
                    // rounding, including its observable near-zero entries.
                    let (sin, cos) = angle.radians64().ok()?.sin_cos();
                    matrix.m11 = cos;
                    matrix.m22 = cos;
                    matrix.m12 = sin;
                    matrix.m21 = -sin;
                }
                Op::Matrix(_)
                | Op::Matrix3D(_)
                | Op::Scale(..)
                | Op::Scale3D(..)
                | Op::ScaleX(_)
                | Op::ScaleY(_)
                | Op::ScaleZ(_) => {
                    if let Ok(numbers) = tokens.parse_nested_block(literal_numbers) {
                        match (op, numbers.as_slice()) {
                            (Op::Matrix(_), &[a, b, c, d, e, f]) => {
                                [
                                    matrix.m11, matrix.m12, matrix.m21, matrix.m22, matrix.m41,
                                    matrix.m42,
                                ] = [a, b, c, d, e, f];
                            }
                            (Op::Matrix3D(_), values) => {
                                matrix = Transform3D::from_array(values.try_into().ok()?)
                            }
                            (Op::Scale(..), &[x]) => matrix = Transform3D::scale(x, x, 1.),
                            (Op::Scale(..), &[x, y]) => matrix = Transform3D::scale(x, y, 1.),
                            (Op::Scale3D(..), &[x, y, z]) => matrix = Transform3D::scale(x, y, z),
                            (Op::ScaleX(_), &[x]) => matrix.m11 = x,
                            (Op::ScaleY(_), &[y]) => matrix.m22 = y,
                            (Op::ScaleZ(_), &[z]) => matrix.m33 = z,
                            _ => return None,
                        }
                    }
                }
                _ => {}
            }
            is_2d &= !op.is_3d() || matches!(op, Op::RotateZ(_));
            product = matrix.then(&product);
        }
        let values = product.to_array();
        values
            .iter()
            .all(|value| value.is_finite())
            .then_some((values, is_2d))
    })
}

// Stylo stores CSS numbers as f32. DOMMatrix preserves doubles for literal
// matrix and scale entries. Leave calculations and percentages to Stylo.
fn literal_numbers(input: &mut Parser<'_>) -> Result<Vec<f64>, ParseError<()>> {
    input.parse_comma_separated(|input| {
        input.skip_whitespace();
        let start = input.position();
        input.expect_number()?;
        crate::parse_number(input.slice_from(start)).ok_or_else(|| ParseError::custom(()))
    })
}

#[cfg(test)]
mod tests {
    use super::parse_transform_function_list;

    #[test]
    fn transform_functions_split_comma_and_whitespace_arguments() {
        let functions =
            parse_transform_function_list("translate(calc(10px + 2px) 20px) matrix(1 0 0 1 5 6)")
                .unwrap();

        assert_eq!(functions[0].name, "translate");
        assert_eq!(functions[0].arguments, ["calc(10px + 2px)", "20px"]);
        assert_eq!(functions[1].name, "matrix");
        assert_eq!(functions[1].arguments, ["1", "0", "0", "1", "5", "6"]);

        let comma = parse_transform_function_list("translate(10px, 20px)").unwrap();
        assert_eq!(comma[0].arguments, ["10px", "20px"]);
    }

    #[test]
    fn transform_functions_reject_empty_or_mixed_argument_separators() {
        assert!(parse_transform_function_list("").is_none());
        assert!(parse_transform_function_list("/**/").is_none());
        assert!(parse_transform_function_list("translate()").is_none());
        assert!(parse_transform_function_list("translate(10px,)").is_none());
        assert!(parse_transform_function_list("translate(10px 20px, 30px)").is_none());
    }
}
