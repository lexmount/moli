/// CSSOM's browser-compatible six-significant-digit numeric representation.
/// Rust's exponent formatter rounds ties to even, without first scaling the
/// double (which could overflow, underflow, or introduce another rounding).
pub fn serialize_css_number(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if value == 0.0 {
        return "0".to_owned();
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

#[cfg(test)]
mod tests {
    use super::serialize_css_number;
    #[test]
    fn css_number_serialization_rounds_once_and_preserves_the_full_double_range() {
        for (number, expected) in [
            (-0.0, "0"),
            (0.031400000000000004, "0.0314"),
            (1.234565, "1.23456"),
            (-1.234565, "-1.23456"),
            (999999.4, "999999"),
            (999999.5, "1e+06"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (f64::MAX, "1.79769e+308"),
            (f64::from_bits(1), "4.94066e-324"),
        ] {
            assert_eq!(serialize_css_number(number), expected, "{number:?}");
        }
    }
}
