use super::numeric::{
    is_valid_number_input_value, number_aligns_to_step,
    parse_number_input_value as parse_valid_range_number,
};
use crate::native::DomStringValue;
use moli_css_parse::{ColorWellSpace, serialize_color_well_value};
use moli_html_input_temporal::{
    datetime_local_input_milliseconds, datetime_local_input_value_from_milliseconds,
    is_valid_date_input_value, is_valid_month_input_value, is_valid_time_input_value,
    is_valid_week_input_value,
};
use moli_html_input_type::InputType;

pub fn form_control_type_supports_intrinsic_validation(
    local_name: &str,
    input_type: Option<InputType>,
    button_is_submit: bool,
) -> bool {
    match local_name {
        "input" => !matches!(
            input_type.unwrap_or_default(),
            InputType::Hidden | InputType::Button | InputType::Reset
        ),
        "select" | "textarea" => true,
        "button" => button_is_submit,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InputValueSanitizationContext<'a> {
    pub multiple: bool,
    pub color_alpha: bool,
    pub color_space: ColorWellSpace,
    pub min: Option<&'a str>,
    pub max: Option<&'a str>,
    pub step: Option<&'a str>,
    pub value_attribute: Option<&'a DomStringValue>,
}

pub fn sanitize_input_value_for_type(input_type: InputType, value: &str) -> String {
    sanitize_input_value_for_type_with_context(
        input_type,
        value,
        InputValueSanitizationContext::default(),
    )
}

pub fn sanitize_input_value_for_type_with_multiple(
    input_type: InputType,
    value: &str,
    multiple: bool,
) -> String {
    sanitize_input_value_for_type_with_context(
        input_type,
        value,
        InputValueSanitizationContext {
            multiple,
            ..Default::default()
        },
    )
}

pub(crate) fn sanitize_input_value_for_type_with_context(
    input_type: InputType,
    value: &str,
    context: InputValueSanitizationContext<'_>,
) -> String {
    sanitize_input_dom_string_for_type_with_context(input_type, &value.into(), context)
        .as_str_lossy()
        .to_owned()
}

pub(crate) fn sanitize_input_dom_string_for_type_with_context(
    input_type: InputType,
    value: &DomStringValue,
    context: InputValueSanitizationContext<'_>,
) -> DomStringValue {
    match input_type {
        // Text-family — strip newlines / CR but leave whitespace runs alone.
        InputType::Text | InputType::Search | InputType::Tel | InputType::Password => {
            DomStringValue::from_utf16(&strip_input_value_line_breaks(value))
        }
        // URL — strip newlines AND trim leading/trailing ASCII whitespace.
        InputType::Url => {
            let stripped = strip_input_value_line_breaks(value);
            DomStringValue::from_utf16(trim_ascii_whitespace(&stripped))
        }
        InputType::Email => sanitize_email_input_value(value, context.multiple),
        InputType::Number if !is_valid_number_input_value(value.as_str_lossy()) => {
            DomStringValue::default()
        }
        InputType::Date if !is_valid_date_input_value(value.as_str_lossy()) => {
            DomStringValue::default()
        }
        InputType::Time if !is_valid_time_input_value(value.as_str_lossy()) => {
            DomStringValue::default()
        }
        InputType::DatetimeLocal => datetime_local_input_milliseconds(value.as_str_lossy())
            .and_then(datetime_local_input_value_from_milliseconds)
            .unwrap_or_default()
            .into(),
        InputType::Month if !is_valid_month_input_value(value.as_str_lossy()) => {
            DomStringValue::default()
        }
        InputType::Week if !is_valid_week_input_value(value.as_str_lossy()) => {
            DomStringValue::default()
        }
        InputType::Range => sanitize_range_value(value.as_str_lossy(), context).into(),
        InputType::Color => serialize_color_well_value(
            value.as_str_lossy(),
            context.color_space,
            context.color_alpha,
        )
        .into(),
        // File — IDL value is always the empty string when set
        // programmatically; the user-selected files are the only path to a
        // non-empty file list.
        InputType::File => DomStringValue::default(),
        _ => value.clone(),
    }
}

fn sanitize_email_input_value(value: &DomStringValue, multiple: bool) -> DomStringValue {
    let stripped = strip_input_value_line_breaks(value);
    let mut units = Vec::with_capacity(stripped.len());
    if multiple {
        for (index, address) in stripped.split(|unit| *unit == u16::from(b',')).enumerate() {
            if index != 0 {
                units.push(u16::from(b','));
            }
            append_email_address(&mut units, trim_ascii_whitespace(address));
        }
    } else {
        append_email_address(&mut units, trim_ascii_whitespace(&stripped));
    }
    DomStringValue::from_utf16(&units)
}

fn append_email_address(output: &mut Vec<u16>, address: &[u16]) {
    // Parse only internationalized domains. Leave the local part and any
    // domain containing invalid UTF-16 or percent escapes untouched.
    if let Some(index) = address.iter().rposition(|unit| *unit == u16::from(b'@'))
        && let domain = &address[index + 1..]
        && domain.iter().any(|unit| *unit > 0x7f)
        && !domain.contains(&u16::from(b'%'))
        && let Ok(domain) = String::from_utf16(domain)
        && let Ok(url::Host::Domain(ascii)) = url::Host::parse(&domain)
    {
        output.extend_from_slice(&address[..=index]);
        output.extend(ascii.encode_utf16());
    } else {
        output.extend_from_slice(address);
    }
}

fn strip_input_value_line_breaks(value: &DomStringValue) -> Vec<u16> {
    value
        .utf16_units()
        .iter()
        .copied()
        .filter(|unit| !matches!(unit, 0x0a | 0x0d))
        .collect()
}

fn trim_ascii_whitespace(units: &[u16]) -> &[u16] {
    let start = units
        .iter()
        .position(|unit| !matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|unit| !matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20))
        .map_or(start, |index| index + 1);
    &units[start..end]
}

fn sanitize_range_value(value: &str, context: InputValueSanitizationContext<'_>) -> String {
    normalized_range_value(
        context.min,
        context.max,
        context.step,
        context.value_attribute.map(DomStringValue::as_str_lossy),
        |min, max| parse_valid_range_number(value).unwrap_or(min / 2.0 + max / 2.0),
    )
}

/// Map the position along the slider's inline axis onto its allowed values.
pub fn range_value_from_user_input(
    state: super::InputStepState<'_>,
    fraction: f64,
) -> Option<String> {
    if state.input_type != InputType::Range || !fraction.is_finite() {
        return None;
    }
    let fraction = fraction.clamp(0.0, 1.0);
    Some(normalized_range_value(
        state.min,
        state.max,
        state.step,
        state.value_attribute,
        |min, max| min * (1.0 - fraction) + max * fraction,
    ))
}

fn normalized_range_value(
    min: Option<&str>,
    max: Option<&str>,
    step: Option<&str>,
    value_attribute: Option<&str>,
    candidate: impl FnOnce(f64, f64) -> f64,
) -> String {
    let parsed_min = min.and_then(parse_valid_range_number);
    let minimum = parsed_min.unwrap_or(0.0);
    let maximum = super::numeric::range_maximum(minimum, max);
    let step_base = parsed_min
        .or_else(|| value_attribute.and_then(parse_valid_range_number))
        .unwrap_or(0.0);
    let step = match step {
        Some(step) if step.eq_ignore_ascii_case("any") => None,
        Some(step) => Some(
            parse_valid_range_number(step)
                .filter(|step| *step > 0.0)
                .unwrap_or(1.0),
        ),
        None => Some(1.0),
    };

    let value = candidate(minimum, maximum);
    serialize_range_number(clamp_range_value(value, minimum, maximum, step_base, step))
}

fn clamp_range_value(
    value: f64,
    minimum: f64,
    maximum: f64,
    step_base: f64,
    step: Option<f64>,
) -> f64 {
    let in_range = value.clamp(minimum, maximum);
    let Some(step) = step else {
        return in_range;
    };
    if number_aligns_to_step(in_range, step_base, step) {
        return in_range;
    }

    let quotient = (in_range - step_base) / step;
    if !quotient.is_finite() {
        return in_range;
    }
    let lower = quotient.floor();
    let rounded = if quotient - lower < 0.5 {
        lower
    } else {
        lower + 1.0
    };
    let mut candidate = step_base + rounded * step;
    if candidate > maximum {
        candidate -= step;
    } else if candidate < minimum {
        candidate += step;
    }
    if candidate < minimum || candidate > maximum || !candidate.is_finite() {
        in_range
    } else {
        candidate
    }
}

fn serialize_range_number(value: f64) -> String {
    if value == 0.0 {
        "0".to_owned()
    } else {
        value.to_string()
    }
}

pub fn input_type_has_value_sanitization(input_type: InputType) -> bool {
    matches!(
        input_type,
        InputType::Number
            | InputType::Date
            | InputType::Time
            | InputType::DatetimeLocal
            | InputType::Month
            | InputType::Week
    )
}

pub fn input_type_value_mismatch(input_type: InputType, value: &str, multiple: bool) -> bool {
    if value.is_empty() {
        return false;
    }
    match input_type {
        InputType::Email => email_value_type_mismatch(value, multiple),
        InputType::Url => url_value_type_mismatch(value),
        _ => false,
    }
}

pub fn email_value_type_mismatch(value: &str, multiple: bool) -> bool {
    if multiple {
        return value
            .split(',')
            .map(str::trim_ascii)
            .any(|address| address.is_empty() || !is_valid_email_address(address));
    }
    !is_valid_email_address(value.trim_ascii())
}

pub fn is_valid_email_address(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    if !local.chars().all(is_email_atext_or_dot) {
        return false;
    }
    domain.split('.').all(is_valid_email_domain_label)
}

fn is_email_atext_or_dot(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(
            ch,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '-'
                | '/'
                | '='
                | '?'
                | '^'
                | '_'
                | '`'
                | '{'
                | '|'
                | '}'
                | '~'
                | '.'
        )
}

fn is_valid_email_domain_label(label: &str) -> bool {
    if label.is_empty() || label.len() > 63 {
        return false;
    }
    let bytes = label.as_bytes();
    bytes[0].is_ascii_alphanumeric()
        && bytes[label.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
}

pub fn url_value_type_mismatch(value: &str) -> bool {
    url::Url::parse(value.trim()).is_err()
}

#[cfg(test)]
mod tests {
    use super::{
        InputValueSanitizationContext, sanitize_input_value_for_type,
        sanitize_input_value_for_type_with_context, sanitize_input_value_for_type_with_multiple,
    };
    use moli_html_input_type::InputType;

    const INITIAL: &str = "  foo\rbar  ";

    #[test]
    fn text_family_strips_cr_but_preserves_surrounding_whitespace() {
        for input_type in [
            InputType::Text,
            InputType::Search,
            InputType::Tel,
            InputType::Password,
        ] {
            assert_eq!(
                sanitize_input_value_for_type(input_type, INITIAL),
                "  foobar  ",
                "{input_type}: surrounding whitespace must survive"
            );
        }
    }

    #[test]
    fn form_trimming_distinguishes_html_spaces_from_other_unicode_whitespace() {
        for edge in [
            ' ', '\t', '\n', '\r', '\u{c}', '\u{b}', '\u{a0}', '\u{2002}',
        ] {
            let raw = format!("{edge}a@b.com{edge}");
            let trimmed = matches!(edge, ' ' | '\t' | '\n' | '\r' | '\u{c}');
            for ty in [InputType::Email, InputType::Url] {
                assert_eq!(
                    sanitize_input_value_for_type(ty, &raw),
                    if trimmed { "a@b.com" } else { &raw },
                );
            }
            assert_eq!(super::email_value_type_mismatch(&raw, false), !trimmed);
            assert_eq!(
                super::email_value_type_mismatch(&format!("x@y.org,{raw}"), true),
                !trimmed
            );
        }
    }

    #[test]
    fn url_email_strip_cr_then_trim_whitespace() {
        for input_type in [InputType::Url, InputType::Email] {
            assert_eq!(
                sanitize_input_value_for_type(input_type, INITIAL),
                "foobar",
                "{input_type}: must trim AND strip CR"
            );
            assert_eq!(sanitize_input_value_for_type(input_type, ""), "");
            // Already-trimmed values pass through unchanged.
            assert_eq!(
                sanitize_input_value_for_type(input_type, "foobar"),
                "foobar"
            );
        }
    }

    #[test]
    fn email_idn_sanitization_preserves_ascii_case_and_percent_sequences() {
        for value in [
            "User@EXAMPLE.TEST",
            "User@%65xample.test",
            "User@exämple%2e.test",
        ] {
            assert_eq!(
                sanitize_input_value_for_type(InputType::Email, value),
                value
            );
        }
    }

    #[test]
    fn email_lists_preserve_empty_positions_while_normalizing_each_domain() {
        let mixed = " , A@TEST.test,\r\n, X@bücher.test , a@é%20.test, ";
        assert_eq!(
            sanitize_input_value_for_type_with_multiple(InputType::Email, mixed, true),
            ",A@TEST.test,,X@xn--bcher-kva.test,a@é%20.test,"
        );
        assert_eq!(
            sanitize_input_value_for_type_with_multiple(
                InputType::Email,
                "  X@bücher.test  ",
                false
            ),
            "X@xn--bcher-kva.test"
        );
    }

    #[test]
    fn multiple_email_trims_each_comma_separated_address() {
        assert_eq!(
            sanitize_input_value_for_type_with_multiple(
                InputType::Email,
                "  first@example.com \r, second@example.test\n  ",
                true,
            ),
            "first@example.com,second@example.test"
        );
        assert_eq!(
            sanitize_input_value_for_type_with_multiple(
                InputType::Email,
                " first@example.com , , third@example.test ",
                true,
            ),
            "first@example.com,,third@example.test"
        );
        assert_eq!(
            sanitize_input_value_for_type(InputType::Email, " test@exämle.com "),
            "test@xn--exmle-hra.com"
        );
        assert_eq!(
            sanitize_input_value_for_type_with_multiple(
                InputType::Email,
                " test@exämle.com, user@お.com ",
                true,
            ),
            "test@xn--exmle-hra.com,user@xn--t8j.com"
        );
    }

    #[test]
    fn range_defaults_to_midpoint_for_invalid_input() {
        // "  foo\rbar  " parses as NaN -> default midpoint of 0..=100 = "50".
        assert_eq!(
            sanitize_input_value_for_type(InputType::Range, INITIAL),
            "50"
        );
        // Empty -> default.
        assert_eq!(sanitize_input_value_for_type(InputType::Range, ""), "50");
        // Valid float in-range round-trips and gets integer-serialised when
        // it lands exactly on an integer.
        assert_eq!(sanitize_input_value_for_type(InputType::Range, "42"), "42");
        // Out-of-range -> clamped.
        assert_eq!(
            sanitize_input_value_for_type(InputType::Range, "150"),
            "100"
        );
        assert_eq!(sanitize_input_value_for_type(InputType::Range, "-5"), "0");
    }

    #[test]
    fn range_alignment_distinguishes_an_invalid_minimum_from_an_explicit_zero() {
        let sanitize = |value, min, step| {
            sanitize_input_value_for_type_with_context(
                InputType::Range,
                value,
                InputValueSanitizationContext {
                    min: Some(min),
                    max: Some("10"),
                    step: Some(step),
                    value_attribute: Some(&"1".into()),
                    ..Default::default()
                },
            )
        };
        assert_eq!(sanitize("bad", "bad", "2"), "5");
        assert_eq!(sanitize("bad", "0", "2"), "6");
        assert_eq!(sanitize("3.25", "0", "any"), "3.25");
        assert_eq!(sanitize("17", "0", "4"), "8");
    }

    #[test]
    fn range_uses_element_limits_and_step_alignment() {
        let sanitize = |value, min, max, step, value_attribute: Option<&str>| {
            let default_value = value_attribute.map(crate::native::DomStringValue::from);
            sanitize_input_value_for_type_with_context(
                InputType::Range,
                value,
                InputValueSanitizationContext {
                    min,
                    max,
                    step,
                    value_attribute: default_value.as_ref(),
                    ..Default::default()
                },
            )
        };

        assert_eq!(
            sanitize("ppp", Some("0"), Some("5"), Some("xyz"), Some("ppp")),
            "3"
        );
        assert_eq!(sanitize("7", Some("0"), Some("5"), None, Some("7")), "5");
        assert_eq!(sanitize("", Some("2"), Some("6"), None, None), "4");
        assert_eq!(sanitize("", Some("0"), Some("7"), Some("2"), None), "4");
        assert_eq!(sanitize("", Some("2"), Some("-3"), None, None), "2");
        assert_eq!(
            sanitize("6.7", Some("5"), Some("12.6"), None, Some("6.7")),
            "7"
        );
        assert_eq!(
            sanitize("6.7", Some("5.3"), Some("12"), None, Some("6.7")),
            "6.3"
        );
        assert_eq!(
            sanitize("6.7", Some("5.3"), Some("12"), Some("0.5"), Some("6.7")),
            "6.8"
        );
        assert_eq!(sanitize(" 123", None, None, None, Some(" 123")), "50");
        assert_eq!(
            sanitize("", Some("0"), Some("100"), Some("20"), Some("40")),
            "60"
        );
        assert_eq!(
            sanitize("0.6", Some("0"), Some("1"), Some("0.1"), Some("0.2")),
            "0.6"
        );
        assert_eq!(sanitize("2.1", None, None, None, None), "2");
        assert_eq!(sanitize("2.1", None, None, Some("any"), None), "2.1");
        assert_eq!(
            sanitize("-2.5", Some("-10"), Some("10"), Some("1"), None),
            "-2"
        );
    }

    #[test]
    fn color_parses_css_colors_and_defaults_to_black_for_invalid_input() {
        assert_eq!(
            sanitize_input_value_for_type(InputType::Color, INITIAL),
            "#000000"
        );
        assert_eq!(
            sanitize_input_value_for_type(InputType::Color, ""),
            "#000000"
        );
        assert_eq!(
            sanitize_input_value_for_type(InputType::Color, "red"),
            "#ff0000"
        );
        assert_eq!(
            sanitize_input_value_for_type(InputType::Color, "#FFAA00"),
            "#ffaa00"
        );
        assert_eq!(
            sanitize_input_value_for_type(InputType::Color, "#abc"),
            "#aabbcc"
        );
        assert_eq!(
            sanitize_input_value_for_type(InputType::Color, "color(display-p3 .5 0 0)"),
            "#8c0000"
        );
        assert_eq!(
            sanitize_input_value_for_type(InputType::Color, "not-a-color"),
            "#000000"
        );
    }

    #[test]
    fn file_always_yields_empty_string() {
        assert_eq!(sanitize_input_value_for_type(InputType::File, INITIAL), "");
        assert_eq!(
            sanitize_input_value_for_type(InputType::File, "anything"),
            ""
        );
    }

    #[test]
    fn states_without_sanitization_pass_value_through_unchanged() {
        for input_type in [
            InputType::Hidden,
            InputType::Checkbox,
            InputType::Radio,
            InputType::Submit,
            InputType::Reset,
            InputType::Button,
            InputType::Image,
        ] {
            assert_eq!(sanitize_input_value_for_type(input_type, INITIAL), INITIAL);
        }
    }

    #[test]
    fn number_and_range_share_strict_parsing_but_keep_different_empty_defaults() {
        for token in ["", " +2", "+2", "2.", "3 ", "1e500", "NaN", "inf"] {
            assert_eq!(
                sanitize_input_value_for_type(InputType::Number, token),
                "",
                "{token}"
            );
            assert_eq!(
                sanitize_input_value_for_type(InputType::Range, token),
                "50",
                "{token}"
            );
        }
        assert_eq!(
            sanitize_input_value_for_type(InputType::Number, "2.5e1"),
            "2.5e1"
        );
        assert_eq!(
            sanitize_input_value_for_type(InputType::Range, "2.5e1"),
            "25"
        );
        assert!(super::is_valid_number_input_value(""));
    }

    #[test]
    fn invalid_temporal_values_collapse_to_empty_string() {
        for input_type in [
            InputType::Number,
            InputType::Date,
            InputType::Time,
            InputType::DatetimeLocal,
            InputType::Month,
            InputType::Week,
        ] {
            assert_eq!(sanitize_input_value_for_type(input_type, INITIAL), "");
        }
    }
}
