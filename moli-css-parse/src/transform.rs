use cssparser::Parser;
use euclid::default::Transform3D;
use style::{
    moli_declaration_block::with_detached_style_context,
    values::{
        generics::transform::{
            PerspectiveFunction, ToAbsoluteLength, ToMatrix, ToRadians, TransformOperation as Op,
        },
        specified::transform::Transform,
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
        let transform = Parser::new(text)
            .parse_entirely(|input| Transform::parse_for_dom_matrix(&context, input))
            .ok()?;
        let mut product = Transform3D::<f64>::identity();
        let mut is_2d = true;
        for op in transform.0.iter() {
            if let Op::Perspective(PerspectiveFunction::Length(length)) = op
                && length.to_pixel_length(None).ok()? <= 0.0
            {
                return None;
            }
            let mut matrix = op.to_3d_matrix(None).ok()?;
            if let Op::Rotate(angle) | Op::RotateZ(angle) = op {
                // Preserve the DOMMatrix Z rotation's direct sin/cos
                // rounding, including its observable near-zero entries.
                let (sin, cos) = angle.radians64().ok()?.sin_cos();
                matrix.m11 = cos;
                matrix.m22 = cos;
                matrix.m12 = sin;
                matrix.m21 = -sin;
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

#[cfg(test)]
mod tests {
    use super::parse_dom_transform_matrix;

    #[test]
    fn dom_matrix_accepts_comma_and_whitespace_arguments() {
        for text in [
            "translate(calc(10px + 2px) 20px) matrix(1 0 0 1 5 6)",
            "translate(calc(10px + 2px), 20px) matrix(1, 0, 0, 1, 5, 6)",
        ] {
            let (matrix, is_2d) = parse_dom_transform_matrix(text).unwrap();
            assert!(is_2d);
            assert_eq!(&matrix[12..14], &[17.0, 26.0]);
        }
    }

    #[test]
    fn dom_matrix_keeps_individual_double_literals_next_to_calculations() {
        for source in [
            "matrix(1.0000000001, 0, 0, calc(1 + 1), 2.0000000003, 0)",
            "matrix(1.0000000001 0 0 calc(1 + 1) 2.0000000003 0)",
        ] {
            let (matrix, is_2d) = parse_dom_transform_matrix(source).unwrap();
            assert!(is_2d);
            assert_eq!(matrix[0], 1.0000000001);
            assert_eq!(matrix[5], 2.0);
            assert_eq!(matrix[12], 2.0000000003);
        }
        let (matrix, is_2d) = parse_dom_transform_matrix("scale3d(1.0000000001 50% 2)").unwrap();
        assert!(!is_2d);
        assert_eq!([matrix[0], matrix[5], matrix[10]], [1.0000000001, 0.5, 2.0]);
    }

    #[test]
    fn dom_matrix_rejects_empty_or_mixed_argument_separators() {
        for text in [
            "",
            "/**/",
            "translate()",
            "translate(10px,)",
            "translate(10px 20px, 30px)",
        ] {
            assert!(parse_dom_transform_matrix(text).is_none(), "{text}");
        }
    }
}
