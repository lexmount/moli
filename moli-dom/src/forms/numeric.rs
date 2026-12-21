use moli_html_input_temporal::{
    MS_PER_DAY, MS_PER_SECOND, MS_PER_WEEK, WEEK_INPUT_STEP_BASE, date_input_milliseconds,
    date_input_value_from_milliseconds, datetime_local_input_milliseconds,
    datetime_local_input_value_from_milliseconds, month_input_number,
    month_input_value_from_number, time_input_milliseconds, time_input_value_from_milliseconds,
    week_input_milliseconds, week_input_value_from_milliseconds,
};
use moli_html_input_type::InputType;

pub fn is_valid_number_input_value(value: &str) -> bool {
    value.is_empty() || parse_number_input_value(value).is_some()
}

pub(super) fn parse_number_input_value(value: &str) -> Option<f64> {
    if value.starts_with('+')
        || value.ends_with('.')
        || value.bytes().any(|byte| byte.is_ascii_whitespace())
    {
        return None;
    }
    value
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProgressElementValues {
    pub value: f64,
    pub max: f64,
    pub position: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MeterGaugeRegion {
    Optimum,
    Suboptimum,
    EvenLessGood,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterElementValues {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub low: f64,
    pub high: f64,
    pub optimum: f64,
    pub position: f64,
    pub gauge_region: MeterGaugeRegion,
}

pub fn meter_element_values(
    value_attribute: Option<&str>,
    min_attribute: Option<&str>,
    max_attribute: Option<&str>,
    low_attribute: Option<&str>,
    high_attribute: Option<&str>,
    optimum_attribute: Option<&str>,
) -> MeterElementValues {
    let parse_attribute = |attribute: Option<&str>| {
        attribute
            .and_then(parse_html_floating_point_prefix)
            .filter(|value| value.is_finite())
    };
    let min = parse_attribute(min_attribute).unwrap_or(0.0);
    let max = parse_attribute(max_attribute).unwrap_or(1.0).max(min);
    let value = parse_attribute(value_attribute)
        .unwrap_or(0.0)
        .clamp(min, max);
    let low = parse_attribute(low_attribute)
        .unwrap_or(min)
        .clamp(min, max);
    let high = parse_attribute(high_attribute)
        .unwrap_or(max)
        .clamp(low, max);
    let optimum = parse_attribute(optimum_attribute)
        .unwrap_or((min + max) / 2.0)
        .clamp(min, max);
    let position = if max > min {
        (value - min) / (max - min)
    } else {
        0.0
    };
    let gauge_region = if optimum < low {
        if value <= low {
            MeterGaugeRegion::Optimum
        } else if value <= high {
            MeterGaugeRegion::Suboptimum
        } else {
            MeterGaugeRegion::EvenLessGood
        }
    } else if optimum > high {
        if value >= high {
            MeterGaugeRegion::Optimum
        } else if value >= low {
            MeterGaugeRegion::Suboptimum
        } else {
            MeterGaugeRegion::EvenLessGood
        }
    } else if value >= low && value <= high {
        MeterGaugeRegion::Optimum
    } else {
        MeterGaugeRegion::Suboptimum
    };
    MeterElementValues {
        value,
        min,
        max,
        low,
        high,
        optimum,
        position,
        gauge_region,
    }
}

pub fn progress_element_values(
    value_attribute: Option<&str>,
    max_attribute: Option<&str>,
) -> ProgressElementValues {
    let max = max_attribute
        .and_then(parse_html_floating_point_prefix)
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(1.0);
    let value = value_attribute
        .and_then(parse_html_floating_point_prefix)
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, max);
    let position = if value_attribute.is_some() {
        value / max
    } else {
        -1.0
    };
    ProgressElementValues {
        value,
        max,
        position,
    }
}

pub fn parse_html_floating_point_prefix(value: &str) -> Option<f64> {
    let value = value.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
    let bytes = value.as_bytes();
    let mut end = 0usize;
    if matches!(bytes.get(end), Some(b'+') | Some(b'-')) {
        end += 1;
    }
    let mut saw_digit = false;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        saw_digit = true;
        end += 1;
    }
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            saw_digit = true;
            end += 1;
        }
    }
    if !saw_digit {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e') | Some(b'E')) {
        let exponent_start = end;
        end += 1;
        if matches!(bytes.get(end), Some(b'+') | Some(b'-')) {
            end += 1;
        }
        let digit_start = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end == digit_start {
            end = exponent_start;
        }
    }
    value[..end].parse::<f64>().ok()
}

pub fn parse_input_numeric_value(input_type: InputType, value: &str) -> Option<f64> {
    match input_type {
        InputType::Number | InputType::Range => parse_finite_number(value),
        InputType::Date => date_input_milliseconds(value),
        InputType::Time => time_input_milliseconds(value),
        InputType::DatetimeLocal => datetime_local_input_milliseconds(value),
        InputType::Month => month_input_number(value),
        InputType::Week => week_input_milliseconds(value),
        _ => None,
    }
}

pub fn input_number_to_value_string(input_type: InputType, value: f64) -> Option<String> {
    match input_type {
        InputType::Number | InputType::Range => Some(value.to_string()),
        InputType::Date => date_input_value_from_milliseconds(value),
        InputType::Time => time_input_value_from_milliseconds(value),
        InputType::DatetimeLocal => datetime_local_input_value_from_milliseconds(value),
        InputType::Month => month_input_value_from_number(value),
        InputType::Week => week_input_value_from_milliseconds(value),
        _ => None,
    }
}

pub fn input_step(input_type: InputType, step: Option<&str>) -> Option<f64> {
    let Some(step) = step else {
        return Some(default_input_step(input_type));
    };
    if step.eq_ignore_ascii_case("any") {
        return None;
    }
    Some(
        parse_finite_number(step)
            .filter(|value| *value > 0.0)
            .map(|value| value * input_step_scale(input_type))
            .unwrap_or_else(|| default_input_step(input_type)),
    )
}

fn default_input_step(input_type: InputType) -> f64 {
    match input_type {
        InputType::Date => MS_PER_DAY,
        InputType::Time | InputType::DatetimeLocal => 60.0 * MS_PER_SECOND,
        InputType::Week => MS_PER_WEEK,
        _ => 1.0,
    }
}

fn input_step_scale(input_type: InputType) -> f64 {
    match input_type {
        InputType::Date => MS_PER_DAY,
        InputType::Time | InputType::DatetimeLocal => MS_PER_SECOND,
        InputType::Week => MS_PER_WEEK,
        _ => 1.0,
    }
}

pub fn input_step_base(input_type: InputType, min: Option<&str>, value: Option<&str>) -> f64 {
    min.and_then(|value| parse_input_numeric_value(input_type, value))
        .or_else(|| value.and_then(|value| parse_input_numeric_value(input_type, value)))
        .unwrap_or_else(|| default_input_step_base(input_type))
}

fn default_input_step_base(input_type: InputType) -> f64 {
    match input_type {
        InputType::Week => WEEK_INPUT_STEP_BASE,
        _ => 0.0,
    }
}

pub fn number_aligns_to_step(value: f64, base: f64, step: f64) -> bool {
    let quotient = (value - base) / step;
    let distance = (quotient - quotient.round()).abs();
    distance <= 1e-7
}

pub fn input_range_underflow(
    input_type: InputType,
    value: f64,
    min: Option<&str>,
    max: Option<&str>,
) -> bool {
    if let Some((min, max)) = reversed_time_range(input_type, min, max) {
        return value > max && value < min;
    }
    min.and_then(|min| parse_input_numeric_value(input_type, min))
        .is_some_and(|min| value < min)
}

// Range value sanitization and validity checks must use the same upper
// bound, including when the declared maximum is below the minimum.
pub(super) fn range_maximum(minimum: f64, max: Option<&str>) -> f64 {
    max.and_then(parse_number_input_value)
        .unwrap_or(100.0)
        .max(minimum)
}

pub fn input_range_overflow(
    input_type: InputType,
    value: f64,
    min: Option<&str>,
    max: Option<&str>,
) -> bool {
    if let Some((min, max)) = reversed_time_range(input_type, min, max) {
        return value > max && value < min;
    }
    if input_type == InputType::Range {
        let minimum = min.and_then(parse_number_input_value).unwrap_or(0.0);
        return value > range_maximum(minimum, max);
    }
    max.and_then(|max| parse_input_numeric_value(input_type, max))
        .is_some_and(|max| value > max)
}

fn reversed_time_range(
    input_type: InputType,
    min: Option<&str>,
    max: Option<&str>,
) -> Option<(f64, f64)> {
    if input_type != InputType::Time {
        return None;
    }
    let min = min.and_then(|min| parse_input_numeric_value(input_type, min))?;
    let max = max.and_then(|max| parse_input_numeric_value(input_type, max))?;
    (min > max).then_some((min, max))
}

pub fn number_step_mismatch(
    value: &str,
    step: Option<&str>,
    min: Option<&str>,
    value_attribute: Option<&str>,
) -> Option<bool> {
    let value_number = parse_finite_number(value)?;
    let step = normalized_number_step_decimal(step)?;
    let base = normalized_number_step_base_decimal(min, value_attribute).unwrap_or_default();
    let value = parse_decimal_number(value).or_else(|| decimal_number_from_f64(value_number))?;
    let scale = common_decimal_scale([value, base, step]);
    let value = scale_decimal_number(value, scale)?;
    let base = scale_decimal_number(base, scale)?;
    let step = scale_decimal_number(step, scale)?;
    Some(step_remainder(value, base, step) != 0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputStepDirection {
    Up,
    Down,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InputStepOutcome {
    Set(String),
    NoChange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputStepError {
    Unsupported,
    NoAllowedStep,
}

#[derive(Clone, Copy, Debug)]
pub struct InputStepState<'a> {
    pub input_type: InputType,
    pub value: &'a str,
    pub min: Option<&'a str>,
    pub max: Option<&'a str>,
    pub step: Option<&'a str>,
    pub value_attribute: Option<&'a str>,
}

pub fn step_number_from_user_input(
    state: InputStepState<'_>,
    direction: InputStepDirection,
) -> Option<String> {
    if state.input_type != InputType::Number {
        return None;
    }
    // "any" disallows the IDL methods, but the spinner can still move by
    // one unit. Anchor that step at the current value to retain its fraction,
    // and clamp afterwards since neither bound needs to be on that grid.
    let any = state.step.is_some_and(|s| s.eq_ignore_ascii_case("any"));
    let step_state = if any {
        InputStepState {
            min: None,
            max: None,
            step: None,
            value_attribute: Some(state.value),
            ..state
        }
    } else {
        state
    };
    let InputStepOutcome::Set(value) = step_input_value(step_state, direction, 1.0).ok()? else {
        return None;
    };
    let mut next = parse_finite_number(&value)?;
    if any {
        let min = state
            .min
            .and_then(parse_finite_number)
            .unwrap_or(f64::NEG_INFINITY);
        let max = state
            .max
            .and_then(parse_finite_number)
            .unwrap_or(f64::INFINITY);
        if min > max {
            return None;
        }
        next = next.clamp(min, max);
    }
    // A key at a limit must not change the spelling of an equivalent number
    // (e.g. "2.00") or fire an edit event.
    if let Some(current) = parse_finite_number(state.value)
        && match direction {
            InputStepDirection::Up => next <= current,
            InputStepDirection::Down => next >= current,
        }
    {
        return None;
    }
    Some(next.to_string())
}

pub fn step_input_value(
    state: InputStepState<'_>,
    direction: InputStepDirection,
    n: f64,
) -> Result<InputStepOutcome, InputStepError> {
    if !state.input_type.supports_value_as_number() {
        return Err(InputStepError::Unsupported);
    }
    let Some(step) = input_step(state.input_type, state.step) else {
        return Err(InputStepError::NoAllowedStep);
    };
    if matches!(state.input_type, InputType::Number | InputType::Range)
        && let Some(outcome) = step_decimal_input_value(state, direction, n)
    {
        return Ok(outcome);
    }
    let minimum = state
        .min
        .and_then(|value| parse_input_numeric_value(state.input_type, value));
    let maximum = state
        .max
        .and_then(|value| parse_input_numeric_value(state.input_type, value));
    if minimum.zip(maximum).is_some_and(|(min, max)| min > max) {
        return Ok(InputStepOutcome::NoChange);
    }

    let base = input_step_base(state.input_type, state.min, state.value_attribute);
    if let (Some(min), Some(max)) = (minimum, maximum) {
        let first = smallest_aligned_value_at_or_above(min, base, step);
        if first > max {
            return Ok(InputStepOutcome::NoChange);
        }
    }

    let parsed_value = parse_input_numeric_value(state.input_type, state.value);
    let had_value = parsed_value.is_some();
    let mut value = parsed_value.unwrap_or(0.0);
    let value_before_stepping = value;
    if number_aligns_to_step(value, base, step) {
        let delta = match direction {
            InputStepDirection::Up => step * n,
            InputStepDirection::Down => -(step * n),
        };
        value += delta;
    } else {
        value = nearest_aligned_value_in_direction(value, base, step, direction);
    }

    if let Some(minimum) = minimum.filter(|minimum| value < *minimum) {
        value = smallest_aligned_value_at_or_above(minimum, base, step);
    }
    if let Some(maximum) = maximum.filter(|maximum| value > *maximum) {
        value = largest_aligned_value_at_or_below(maximum, base, step);
    }
    if had_value
        && (matches!(direction, InputStepDirection::Down) && value > value_before_stepping
            || matches!(direction, InputStepDirection::Up) && value < value_before_stepping)
    {
        return Ok(InputStepOutcome::NoChange);
    }

    input_number_to_value_string(state.input_type, value)
        .map(InputStepOutcome::Set)
        .ok_or(InputStepError::Unsupported)
}

fn step_decimal_input_value(
    state: InputStepState<'_>,
    direction: InputStepDirection,
    n: f64,
) -> Option<InputStepOutcome> {
    let count = n as i32;
    if f64::from(count) != n {
        return None;
    }
    let count = i128::from(count);
    let step = normalized_number_step_decimal(state.step)?;
    let parse_optional_decimal = |attribute: Option<&str>| {
        attribute
            .filter(|value| parse_finite_number(value).is_some())
            .map(|value| parse_decimal_number(value).ok_or(()))
            .transpose()
    };
    let minimum = parse_optional_decimal(state.min).ok()?;
    let maximum = parse_optional_decimal(state.max).ok()?;
    let base = match minimum {
        Some(minimum) => minimum,
        None => parse_optional_decimal(state.value_attribute)
            .ok()?
            .unwrap_or_default(),
    };
    let current = parse_optional_decimal(Some(state.value)).ok()?;
    let original = current.unwrap_or_default();
    // Work in the same decimal units used to check stepMismatch. If the
    // coefficients exceed the integer representation, use the numeric path.
    let scale = common_decimal_scale([base, original, step]);
    let base = scale_decimal_number(base, scale)?;
    let original = scale_decimal_number(original, scale)?;
    let step = scale_decimal_number(step, scale)?;
    let maximum = if let Some(maximum) = maximum {
        let maximum = floor_decimal_bound_at_scale(maximum, scale)?;
        let maximum = maximum.checked_sub(step_remainder(maximum, base, step))?;
        if minimum.is_some() && maximum < base {
            return Some(InputStepOutcome::NoChange);
        }
        Some(maximum)
    } else {
        None
    };

    let remainder = step_remainder(original, base, step);
    let delta = match (direction, remainder) {
        (InputStepDirection::Up, 0) => step.checked_mul(count)?,
        (InputStepDirection::Down, 0) => step.checked_mul(-count)?,
        (InputStepDirection::Up, remainder) => step - remainder,
        (InputStepDirection::Down, remainder) => -remainder,
    };
    let mut value = original.checked_add(delta)?;
    if minimum.is_some() {
        value = value.max(base);
    }
    if let Some(maximum) = maximum {
        value = value.min(maximum);
    }
    if current.is_some()
        && match direction {
            InputStepDirection::Up => value < original,
            InputStepDirection::Down => value > original,
        }
    {
        return Some(InputStepOutcome::NoChange);
    }

    let exponent = -i64::from(scale);
    let value = format!("{value}e{exponent}").parse().ok()?;
    input_number_to_value_string(state.input_type, value).map(InputStepOutcome::Set)
}

fn nearest_aligned_value_in_direction(
    value: f64,
    base: f64,
    step: f64,
    direction: InputStepDirection,
) -> f64 {
    let quotient = (value - base) / step;
    match direction {
        InputStepDirection::Up => {
            let candidate = base + quotient.ceil() * step;
            if candidate <= value {
                candidate + step
            } else {
                candidate
            }
        }
        InputStepDirection::Down => {
            let candidate = base + quotient.floor() * step;
            if candidate >= value {
                candidate - step
            } else {
                candidate
            }
        }
    }
}

fn smallest_aligned_value_at_or_above(value: f64, base: f64, step: f64) -> f64 {
    let candidate = base + ((value - base) / step).ceil() * step;
    if candidate < value {
        candidate + step
    } else {
        candidate
    }
}

fn largest_aligned_value_at_or_below(value: f64, base: f64, step: f64) -> f64 {
    let candidate = base + ((value - base) / step).floor() * step;
    if candidate > value {
        candidate - step
    } else {
        candidate
    }
}

fn normalized_number_step_decimal(step: Option<&str>) -> Option<DecimalNumber> {
    match step {
        Some(step) if step.eq_ignore_ascii_case("any") => None,
        Some(step) if parse_finite_number(step).is_some_and(|step| step > 0.0) => {
            parse_decimal_number(step)
        }
        _ => Some(DecimalNumber {
            coefficient: 1,
            scale: 0,
        }),
    }
}

fn normalized_number_step_base_decimal(
    min: Option<&str>,
    value_attribute: Option<&str>,
) -> Option<DecimalNumber> {
    min.filter(|value| parse_finite_number(value).is_some())
        .and_then(parse_decimal_number)
        .or_else(|| {
            value_attribute
                .filter(|value| parse_finite_number(value).is_some())
                .and_then(parse_decimal_number)
        })
}

fn parse_finite_number(value: &str) -> Option<f64> {
    let number = value.trim().parse::<f64>().ok()?;
    number.is_finite().then_some(number)
}

#[derive(Clone, Copy, Default)]
struct DecimalNumber {
    coefficient: i128,
    scale: i32,
}

fn parse_decimal_number(value: &str) -> Option<DecimalNumber> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let (mantissa, exponent) = value
        .split_once(['e', 'E'])
        .map(|(mantissa, exponent)| Some((mantissa, exponent.parse::<i32>().ok()?)))
        .unwrap_or_else(|| Some((value, 0)))?;
    let (negative, mantissa) = match mantissa.as_bytes().first() {
        Some(b'+') => (false, &mantissa[1..]),
        Some(b'-') => (true, &mantissa[1..]),
        _ => (false, mantissa),
    };
    let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if integer.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut coefficient = 0_i128;
    for digit in integer.bytes().chain(fraction.bytes()) {
        if !digit.is_ascii_digit() {
            return None;
        }
        coefficient = coefficient
            .checked_mul(10)?
            .checked_add(i128::from(digit - b'0'))?;
    }
    if negative {
        coefficient = -coefficient;
    }
    let scale = i32::try_from(fraction.len()).ok()?.checked_sub(exponent)?;
    Some(DecimalNumber { coefficient, scale })
}

fn decimal_number_from_f64(value: f64) -> Option<DecimalNumber> {
    parse_decimal_number(&value.to_string())
}

fn step_remainder(value: i128, base: i128, step: i128) -> i128 {
    (value.rem_euclid(step) - base.rem_euclid(step)).rem_euclid(step)
}

fn common_decimal_scale(values: impl IntoIterator<Item = DecimalNumber>) -> i32 {
    values
        .into_iter()
        .filter(|value| value.coefficient != 0)
        .map(|value| value.scale)
        .max()
        .unwrap_or_default()
}

fn scale_decimal_number(value: DecimalNumber, scale: i32) -> Option<i128> {
    if value.coefficient == 0 {
        return Some(0);
    }
    let power = u32::try_from(scale.checked_sub(value.scale)?).ok()?;
    let multiplier = 10_i128.checked_pow(power)?;
    value.coefficient.checked_mul(multiplier)
}

fn floor_decimal_bound_at_scale(bound: DecimalNumber, scale: i32) -> Option<i128> {
    let excess_places = i64::from(bound.scale) - i64::from(scale);
    if excess_places <= 0 {
        // A larger positive bound cannot exclude any value on this grid.
        return scale_decimal_number(bound, scale)
            .or_else(|| (bound.coefficient > 0).then_some(i128::MAX));
    }
    let power = u32::try_from(excess_places).ok()?;
    Some(match 10_i128.checked_pow(power) {
        Some(divisor) => bound.coefficient.div_euclid(divisor),
        None if bound.coefficient < 0 => -1,
        None => 0,
    })
}
