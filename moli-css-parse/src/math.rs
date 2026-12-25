pub use style::moli_numeric::{
    ContainerQueryLengthContext, CssNumericContext, CssNumericKind, CssNumericValue, UnitlessAngle,
    UnitlessLength, css_number_value_is_supported, css_numeric_value_is_supported,
    css_time_value_is_supported, parse_angle_degrees, parse_number, parse_px_length,
    resolve_css_number, resolve_css_numeric, resolve_length_percentage, resolve_time_seconds,
    starts_with_supported_math_function,
};

/// CSSOM's browser-compatible six-significant-digit numeric representation.
/// Rust's exponent formatter rounds ties to even, without first scaling the
/// double (which could overflow, underflow, or introduce another rounding).
pub fn format_css_numeric_literal(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    if !value.is_finite() {
        return value.to_string();
    }
    let rounded = format!("{value:.5e}");
    let (mantissa, exponent) = rounded.split_once('e').expect("exponent notation");
    let exponent: i32 = exponent.parse().expect("numeric exponent");
    if !(-4..6).contains(&exponent) {
        return format!(
            "{}e{exponent:+03}",
            mantissa.trim_end_matches('0').trim_end_matches('.')
        );
    }
    let negative = mantissa.starts_with('-');
    let digits = mantissa.trim_start_matches('-').replace('.', "");
    let point = exponent + 1;
    let mut output = if negative {
        "-".to_owned()
    } else {
        String::new()
    };
    if point <= 0 {
        output.push_str("0.");
        output.extend(std::iter::repeat_n('0', (-point) as usize));
        output.push_str(&digits);
    } else {
        let point = point as usize;
        output.push_str(&digits[..point]);
        if point < digits.len() {
            output.push('.');
            output.push_str(&digits[point..]);
        }
    }
    if output.contains('.') {
        output.truncate(output.trim_end_matches('0').trim_end_matches('.').len());
    }
    output
}

pub fn balanced_function_len(raw: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, ch) in raw.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index + ch.len_utf8());
                }
            }
            _ => {}
        }
    }
    None
}

pub fn number_len(value: &str) -> Option<usize> {
    let bytes = value.as_bytes();
    let mut index = 0;

    if matches!(bytes.get(index), Some(b'+' | b'-')) {
        index += 1;
    }

    let integer_start = index;
    while matches!(bytes.get(index), Some(b'0'..=b'9')) {
        index += 1;
    }
    let integer_digits = index - integer_start;

    let mut fraction_digits = 0;
    if matches!(bytes.get(index), Some(b'.')) {
        index += 1;
        let fraction_start = index;
        while matches!(bytes.get(index), Some(b'0'..=b'9')) {
            index += 1;
        }
        fraction_digits = index - fraction_start;
    }

    if integer_digits == 0 && fraction_digits == 0 {
        return None;
    }

    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let exponent_start = index;
        while matches!(bytes.get(index), Some(b'0'..=b'9')) {
            index += 1;
        }
        if index == exponent_start {
            return None;
        }
    }

    Some(index)
}

#[cfg(test)]
mod tests {
    use super::{
        ContainerQueryLengthContext, CssNumericContext, CssNumericKind, CssNumericValue,
        UnitlessAngle, UnitlessLength, balanced_function_len, css_number_value_is_supported,
        css_time_value_is_supported, format_css_numeric_literal, number_len, parse_angle_degrees,
        parse_number, parse_px_length, resolve_css_number, resolve_css_numeric,
        resolve_length_percentage, resolve_time_seconds, starts_with_supported_math_function,
    };

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-5,
            "expected {actual} to be close to {expected}"
        );
    }

    #[test]
    fn css_numeric_literals_use_the_rounded_exponent_and_six_significant_digits() {
        for (value, expected) in [
            (-0.0, "0"),
            (12.5000, "12.5"),
            (-123.456789, "-123.457"),
            (123456.5, "123456"),
            (123457.5, "123458"),
            (999999.5, "1e+06"),
            (0.00009999999, "0.0001"),
            (-0.0000123456789, "-1.23457e-05"),
            (f64::from_bits(1), "4.94066e-324"),
            (f64::MAX, "1.79769e+308"),
        ] {
            assert_eq!(format_css_numeric_literal(value), expected, "{value}");
        }
    }

    #[test]
    fn css_numeric_literals_preserve_non_finite_dimension_diagnostics() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(format_css_numeric_literal(value), value.to_string());
        }
    }

    #[test]
    fn number_scanner_handles_svg_and_css_numeric_tokens() {
        assert_eq!(number_len("-1.25e+3px"), Some(8));
        assert_eq!(number_len(".5"), Some(2));
        assert_eq!(number_len("e10"), None);
        assert_eq!(parse_number(" 12.5 "), Some(12.5));
        assert_eq!(parse_number("Infinity"), None);
    }

    #[test]
    fn css_math_lengths_and_angles_parse_absolute_values() {
        assert_close(parse_px_length("10px", UnitlessLength::Any).unwrap(), 10.0);
        assert_close(parse_px_length("10", UnitlessLength::Any).unwrap(), 10.0);
        assert_eq!(parse_px_length("10", UnitlessLength::ZeroOnly), None);
        assert_close(
            parse_px_length("calc(10px + 2px)", UnitlessLength::Any).unwrap(),
            12.0,
        );
        assert_close(
            parse_px_length("calc(2px * 3)", UnitlessLength::Any).unwrap(),
            6.0,
        );
        assert_close(
            parse_px_length("clamp(1px, max(2px, 3px), 4px)", UnitlessLength::Any).unwrap(),
            3.0,
        );
        assert_close(
            parse_angle_degrees("0.5turn", UnitlessAngle::Degrees).unwrap(),
            180.0,
        );
        assert_close(
            parse_angle_degrees("calc(90deg + 1rad)", UnitlessAngle::Degrees).unwrap(),
            90.0 + 180.0 / std::f64::consts::PI,
        );
    }

    #[test]
    fn balanced_function_helpers_find_supported_css_math() {
        assert!(starts_with_supported_math_function("calc(1px + 2px)"));
        assert!(starts_with_supported_math_function("round(up, 2.2px, 1px)"));
        assert_eq!(balanced_function_len("calc(min(1px, 2px)) tail"), Some(19));
        assert_eq!(balanced_function_len("calc(1px"), None);
    }

    #[test]
    fn css_math_uses_stylo_parser_for_extended_functions_and_unit_algebra() {
        assert_close(
            parse_px_length("abs(-2px)", UnitlessLength::ZeroOnly).unwrap(),
            2.0,
        );
        assert_close(
            parse_px_length("round(up, 2.2px, 1px)", UnitlessLength::ZeroOnly).unwrap(),
            3.0,
        );
        assert_eq!(resolve_css_number("calc(5px / 1px)", None), None);
        assert_eq!(
            parse_px_length("calc(5px / 1px)", UnitlessLength::ZeroOnly),
            None
        );
    }

    #[test]
    fn css_math_resolves_length_percentages_against_basis() {
        assert_close(
            resolve_length_percentage("25%", 200.0, UnitlessLength::ZeroOnly).unwrap(),
            50.0,
        );
        assert_close(
            resolve_length_percentage("calc(25% - 2px)", 200.0, UnitlessLength::ZeroOnly).unwrap(),
            48.0,
        );
        assert_close(
            resolve_length_percentage("max(10%, 3px)", 20.0, UnitlessLength::ZeroOnly).unwrap(),
            3.0,
        );
        assert_close(
            resolve_length_percentage(
                "max(10px + (2 * (10px + min(10%, 30px))), 5% + 80px)",
                100.0,
                UnitlessLength::ZeroOnly,
            )
            .unwrap(),
            85.0,
        );
    }

    #[test]
    fn css_math_resolves_percentages_without_accepting_lengths() {
        assert_close(
            resolve_css_numeric(
                "calc(min(50%, 60%))",
                CssNumericKind::Percentage,
                CssNumericContext::supports_probe(),
            )
            .unwrap()
            .percentage()
            .unwrap(),
            50.0,
        );
        assert!(
            resolve_css_numeric(
                "calc(50px - 50%)",
                CssNumericKind::Percentage,
                CssNumericContext::supports_probe(),
            )
            .is_none()
        );
    }

    #[test]
    fn css_math_resolves_sign_with_container_units_for_animation_values() {
        let container = ContainerQueryLengthContext::from_inline_size(100.0);
        assert!(css_time_value_is_supported(
            "calc(10s + (sign(2cqw - 10px) * 5s))"
        ));
        assert!(css_number_value_is_supported(
            "calc(10 + (sign(2cqw - 10px) * 5))"
        ));
        assert_close(
            resolve_time_seconds("calc(10s + (sign(2cqw - 10px) * 5s))", Some(container)).unwrap(),
            5.0,
        );
        assert_close(
            resolve_css_number("calc(10 + (sign(2cqw - 10px) * 5))", Some(container)).unwrap(),
            5.0,
        );
    }

    #[test]
    fn css_math_resolves_shared_numeric_context_units() {
        let context = CssNumericContext {
            container_lengths: Some(ContainerQueryLengthContext::from_inline_size(200.0)),
            font_size_px: Some(16.0),
            root_font_size_px: Some(30.0),
            line_height_px: Some(20.0),
            viewport_width_px: Some(1920.0),
            viewport_height_px: Some(1080.0),
            ..CssNumericContext::default()
        };
        assert_close(
            resolve_css_numeric(
                "10%",
                CssNumericKind::LengthPercentage {
                    basis: 520.0,
                    unitless: UnitlessLength::ZeroOnly,
                },
                context,
            )
            .unwrap()
            .px_length()
            .unwrap(),
            52.0,
        );
        assert_close(
            resolve_css_numeric(
                "2em",
                CssNumericKind::LengthPercentage {
                    basis: 520.0,
                    unitless: UnitlessLength::ZeroOnly,
                },
                context,
            )
            .unwrap()
            .px_length()
            .unwrap(),
            32.0,
        );
        assert!(
            resolve_css_numeric(
                "calc(10% + 2px)",
                CssNumericKind::LengthPercentage {
                    basis: 520.0,
                    unitless: UnitlessLength::ZeroOnly,
                },
                context,
            )
            .is_some(),
            "percentage plus px should resolve"
        );
        assert!(
            resolve_css_numeric(
                "calc(10px + 2em)",
                CssNumericKind::LengthPercentage {
                    basis: 520.0,
                    unitless: UnitlessLength::ZeroOnly,
                },
                context,
            )
            .is_some(),
            "px plus em should resolve"
        );
        assert_close(
            resolve_css_numeric(
                "calc(10% + 2em)",
                CssNumericKind::LengthPercentage {
                    basis: 520.0,
                    unitless: UnitlessLength::ZeroOnly,
                },
                context,
            )
            .unwrap()
            .px_length()
            .unwrap(),
            84.0,
        );
        assert_close(
            resolve_css_numeric(
                "calc(8lh + 7px)",
                CssNumericKind::LengthPercentage {
                    basis: 100.0,
                    unitless: UnitlessLength::ZeroOnly,
                },
                context,
            )
            .unwrap()
            .px_length()
            .unwrap(),
            167.0,
        );
        let resolve_width = |value| {
            resolve_css_numeric(
                value,
                CssNumericKind::LengthPercentage {
                    basis: 520.0,
                    unitless: UnitlessLength::ZeroOnly,
                },
                context,
            )
            .and_then(CssNumericValue::px_length)
        };
        assert_close(resolve_width("calc(5px * 10)").unwrap(), 50.0);
        assert_close(resolve_width("calc(20% * 0.5)").unwrap(), 52.0);
        assert_close(resolve_width("calc(4px * 4)").unwrap(), 16.0);
        assert_close(resolve_width("calc(400px / 4)").unwrap(), 100.0);
        assert_close(resolve_width("calc((20% + 1em) * 0.5)").unwrap(), 60.0);
        assert_close(resolve_width("calc(100px / 1 / 1)").unwrap(), 100.0);
        assert_eq!(resolve_width("calc(5px * 10lh / 1px)"), None);
        assert_eq!(resolve_width("calc(20% * 0.5em / 1px)"), None);
        assert_eq!(resolve_width("calc(400px / 4lh * 1px)"), None);
        assert_eq!(resolve_width("calc(20% / 0.5em * 1px)"), None);
        assert_eq!(resolve_width("calc(52px * 1px / 10%)"), None);
        assert_eq!(resolve_width("calc(100px * 1px / 1px / 1)"), None);
        assert_close(
            resolve_css_numeric(
                "calc(10 + sign(1em - 1000px))",
                CssNumericKind::Number,
                context,
            )
            .unwrap()
            .number()
            .unwrap(),
            9.0,
        );
        assert_close(
            resolve_css_numeric("calc(10 + sign(1 - 2))", CssNumericKind::Number, context)
                .unwrap()
                .number()
                .unwrap(),
            9.0,
        );
        assert_close(
            resolve_css_numeric(
                "calc(10 + sign(30deg - 40deg))",
                CssNumericKind::Number,
                context,
            )
            .unwrap()
            .number()
            .unwrap(),
            9.0,
        );
        assert_close(
            resolve_css_numeric(
                "calc(2 * sibling-index())",
                CssNumericKind::Number,
                CssNumericContext {
                    sibling_index: Some(3.0),
                    ..context
                },
            )
            .unwrap()
            .number()
            .unwrap(),
            6.0,
        );
    }
}
