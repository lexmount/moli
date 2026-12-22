#[derive(Debug, PartialEq)]
pub(crate) struct ParsedRegion {
    pub(crate) id: String,
    pub(crate) width: f64,
    pub(crate) lines: u32,
    pub(crate) region_anchor: (f64, f64),
    pub(crate) viewport_anchor: (f64, f64),
    pub(crate) scroll: &'static str,
}

impl Default for ParsedRegion {
    fn default() -> Self {
        Self {
            id: String::new(),
            width: 100.0,
            lines: 3,
            region_anchor: (0.0, 100.0),
            viewport_anchor: (0.0, 100.0),
            scroll: "",
        }
    }
}

pub(crate) fn parse_vtt_region_settings(settings: &str) -> ParsedRegion {
    let mut region = ParsedRegion::default();
    for token in settings
        .split(is_vtt_whitespace)
        .filter(|token| !token.is_empty())
    {
        let Some((name, value)) = token.split_once(':') else {
            continue;
        };
        if name.is_empty() || value.is_empty() {
            continue;
        }
        match name {
            "id" => region.id = value.to_owned(),
            "width" => {
                if let Some(width) = parse_vtt_percentage_setting(value) {
                    region.width = width;
                }
            }
            "lines" => {
                if value.bytes().all(|byte| byte.is_ascii_digit()) {
                    // VTTRegion exposes an unsigned long. Preserve its low
                    // 32 bits without floating-point rounding for long input.
                    region.lines = value.bytes().fold(0u32, |number, digit| {
                        number
                            .wrapping_mul(10)
                            .wrapping_add(u32::from(digit - b'0'))
                    });
                }
            }
            "regionanchor" => {
                if let Some(anchor) = parse_vtt_anchor(value) {
                    region.region_anchor = anchor;
                }
            }
            "viewportanchor" => {
                if let Some(anchor) = parse_vtt_anchor(value) {
                    region.viewport_anchor = anchor;
                }
            }
            "scroll" if value == "up" => region.scroll = "up",
            _ => {}
        }
    }
    region
}

fn parse_vtt_anchor(value: &str) -> Option<(f64, f64)> {
    let (x, y) = value.split_once(',')?;
    Some((
        parse_vtt_percentage_setting(x)?,
        parse_vtt_percentage_setting(y)?,
    ))
}

fn is_vtt_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{0c}')
}

fn parse_vtt_percentage_setting(value: &str) -> Option<f64> {
    parse_vtt_percentage_number(value.strip_suffix('%')?)
}

fn parse_vtt_percentage_number(value: &str) -> Option<f64> {
    if value.starts_with('-') {
        return None;
    }
    let number = parse_vtt_decimal(value)?;
    (0.0..=100.0).contains(&number).then_some(number)
}

fn parse_vtt_decimal(value: &str) -> Option<f64> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    let valid_digits =
        |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let valid = match digits.split_once('.') {
        Some((whole, fraction)) => valid_digits(whole) && valid_digits(fraction),
        None => valid_digits(digits),
    };
    if !valid {
        return None;
    }
    let number = value.parse::<f64>().ok()?;
    // HTML floating-point parsing chooses from finite doubles excluding -0.
    number
        .is_finite()
        .then_some(if number == 0.0 { 0.0 } else { number })
}
