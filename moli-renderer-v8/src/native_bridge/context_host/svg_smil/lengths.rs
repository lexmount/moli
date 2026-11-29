use moli_svg::{
    SvgAnimationSample, SvgLength, SvgLengthUnit, parse_length_list, parse_number_list,
};
use style::bezier::Bezier;

use super::{PageScriptHost, SvgAnimatableValue, animation_key_times, animation_value_segment};
use crate::document_runtime::DomHandle;

impl PageScriptHost {
    pub(crate) fn sampled_svg_length(
        &self,
        target: DomHandle,
        attribute: &str,
        base: impl FnOnce() -> Option<SvgLength>,
        parse: impl Fn(&str) -> Option<SvgLength>,
        resolve: impl Fn(SvgLength) -> Option<f64>,
    ) -> Option<SvgLength> {
        let mut samples = self.svg_animation_samples(target, attribute)?;
        if samples.is_empty() {
            return None;
        }
        let base = base();
        // Later interval starts have higher priority. Equal starts keep document order.
        samples.sort_by(|(_, a), (_, b)| a.begin.total_cmp(&b.begin));
        let mut result = None;
        for (animation, sample) in samples {
            let Some(node) = self.dom_host().node(animation) else {
                continue;
            };
            let Some(element) = node.data().as_element() else {
                continue;
            };
            let attribute = |name: &str| element.attribute_ns("", name);
            let value = if node.local_name() == Some("set") {
                attribute("to").and_then(&parse)
            } else {
                sample_length_animation(attribute, result.or(base), sample, &parse, &resolve)
            };
            if let Some(value) = value.filter(|length| length.value.is_finite()) {
                result = Some(value);
            }
        }
        result
    }

    pub(crate) fn sampled_svg_length_list(
        &self,
        target: DomHandle,
        attribute: &str,
        base: impl FnOnce() -> Vec<SvgLength>,
        resolve: impl Fn(SvgLength) -> Option<f64>,
    ) -> Option<Vec<SvgLength>> {
        let wrap = |values| SvgLengthListSample {
            values,
            resolve: &resolve,
        };
        self.sampled_svg_value(
            target,
            attribute,
            || wrap(base()),
            |raw| parse_length_list(raw).map(wrap),
            |list| {
                list.values
                    .iter()
                    .all(|value| value.value.is_finite())
                    .then_some(list)
            },
        )
        .map(|list| list.values)
    }
}

#[derive(Clone)]
struct SvgLengthListSample<'a> {
    values: Vec<SvgLength>,
    resolve: &'a dyn Fn(SvgLength) -> Option<f64>,
}

impl SvgAnimatableValue for SvgLengthListSample<'_> {
    fn zero_like(&self) -> Self {
        Self {
            values: vec![SvgLength::new(0.0, SvgLengthUnit::Number); self.values.len()],
            resolve: self.resolve,
        }
    }

    fn add(&self, other: &Self) -> Option<Self> {
        if self.values.len() != other.values.len() {
            return None;
        }
        let values = self
            .values
            .iter()
            .zip(&other.values)
            .map(|(&base, &delta)| add_lengths(base, delta, self.resolve))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            values,
            resolve: self.resolve,
        })
    }

    fn scale(&self, factor: f64) -> Self {
        let values = self
            .values
            .iter()
            .map(|length| SvgLength::new(length.value * factor, length.unit))
            .collect();
        Self {
            values,
            resolve: self.resolve,
        }
    }

    fn interpolate(&self, other: &Self, progress: f64) -> Option<Self> {
        if self.values.is_empty() && !other.values.is_empty() {
            return other.zero_like().interpolate(other, progress);
        }
        if self.values.len() != other.values.len() {
            return None;
        }
        let values = self
            .values
            .iter()
            .zip(&other.values)
            .map(|(&from, &to)| {
                let unit = if progress <= 0.5 { from.unit } else { to.unit };
                interpolate_length(from, to, progress, unit, self.resolve)
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            values,
            resolve: self.resolve,
        })
    }

    fn distance(&self, _other: &Self) -> Option<f64> {
        None
    }
}

fn sample_length_animation<'a>(
    attribute: impl Fn(&str) -> Option<&'a str>,
    underlying: Option<SvgLength>,
    sample: SvgAnimationSample,
    parse: &impl Fn(&str) -> Option<SvgLength>,
    resolve: &impl Fn(SvgLength) -> Option<f64>,
) -> Option<SvgLength> {
    let calc_mode = attribute("calcMode").unwrap_or("linear");
    let by = attribute("by");
    let from = attribute("from");
    let to = attribute("to");
    let mut additive = attribute("additive") == Some("sum");
    let mut accumulate = attribute("accumulate") == Some("sum");
    let values = if let Some(values) = attribute("values") {
        let values = values.trim();
        values
            .strip_suffix(';')
            .unwrap_or(values)
            .split(';')
            .map(parse)
            .collect::<Option<Vec<_>>>()?
    } else if let Some(to) = to {
        let from = if let Some(from) = from {
            parse(from)?
        } else {
            // A to-animation interpolates from the accumulated lower-priority value.
            additive = false;
            accumulate = false;
            underlying?
        };
        vec![from, parse(to)?]
    } else {
        let by = parse(by?)?;
        let from = if let Some(from) = from {
            parse(from)?
        } else {
            additive = true;
            SvgLength::new(0.0, SvgLengthUnit::Number)
        };
        vec![from, add_lengths(from, by, resolve)?]
    };
    if values.iter().any(|length| !length.value.is_finite()) {
        return None;
    }
    let end = *values.last()?;
    let mut value = if values.len() == 1 {
        end
    } else {
        let discrete = calc_mode == "discrete";
        let times = match calc_mode {
            "linear" | "discrete" | "spline" => {
                animation_key_times(attribute("keyTimes"), values.len(), discrete)?
            }
            "paced" => paced_length_key_times(&values, resolve)?,
            _ => return None,
        };
        let (index, mut progress) = animation_value_segment(&times, sample.progress);
        let from = values[index];
        if calc_mode == "spline" {
            let splines = parse_key_splines(attribute("keySplines")?, values.len() - 1)?;
            if let Some(&[x1, y1, x2, y2]) = splines.get(index) {
                progress = Bezier::calculate_bezier_output(progress, 1e-7, x1, y1, x2, y2);
            }
        }
        if let Some(&to) = values.get(index + 1).filter(|_| !discrete) {
            let unit = if progress < 0.5 { from.unit } else { to.unit };
            interpolate_length(from, to, progress, unit, resolve)?
        } else {
            from
        }
    };
    if accumulate && sample.iteration > 0.0 {
        let repeated = SvgLength::new(end.value * sample.iteration, end.unit);
        value = add_lengths(repeated, value, resolve)?;
    }
    if additive {
        value = add_lengths(underlying?, value, resolve)?;
    }
    Some(value)
}

fn interpolate_length(
    from: SvgLength,
    to: SvgLength,
    progress: f64,
    unit: SvgLengthUnit,
    resolve: &(impl Fn(SvgLength) -> Option<f64> + ?Sized),
) -> Option<SvgLength> {
    if progress == 0.0 {
        return Some(from);
    }
    if progress == 1.0 {
        return Some(to);
    }
    if from.unit == to.unit {
        let value = from.value * (1.0 - progress) + to.value * progress;
        return Some(SvgLength::new(value, from.unit));
    }
    let value = resolve(from)? * (1.0 - progress) + resolve(to)? * progress;
    Some(length_in_unit(value, unit, resolve))
}

fn add_lengths(
    base: SvgLength,
    delta: SvgLength,
    resolve: &(impl Fn(SvgLength) -> Option<f64> + ?Sized),
) -> Option<SvgLength> {
    if base.unit == delta.unit {
        return Some(SvgLength::new(base.value + delta.value, delta.unit));
    }
    let value = resolve(base)? + resolve(delta)?;
    Some(length_in_unit(value, delta.unit, resolve))
}

fn length_in_unit(
    user_value: f64,
    unit: SvgLengthUnit,
    resolve: &(impl Fn(SvgLength) -> Option<f64> + ?Sized),
) -> SvgLength {
    if let Some(scale) = resolve(SvgLength::new(1.0, unit)).filter(|scale| *scale > 0.0) {
        SvgLength::new(user_value / scale, unit)
    } else {
        // A relative unit with a zero basis cannot represent a nonzero sum.
        SvgLength::new(user_value, SvgLengthUnit::Number)
    }
}

fn paced_length_key_times(
    values: &[SvgLength],
    resolve: &impl Fn(SvgLength) -> Option<f64>,
) -> Option<Vec<f64>> {
    let mut previous = resolve(values[0])?;
    let mut distance = 0.0;
    let mut times = vec![0.0];
    for &value in &values[1..] {
        let current = resolve(value)?;
        distance += (current - previous).abs();
        times.push(distance);
        previous = current;
    }
    if !distance.is_finite() {
        return None;
    }
    if distance == 0.0 {
        return animation_key_times(None, values.len(), false);
    }
    for time in &mut times {
        *time /= distance;
    }
    Some(times)
}

pub(crate) fn parse_key_splines(raw: &str, count: usize) -> Option<Vec<[f32; 4]>> {
    let raw = raw.trim();
    let splines = raw
        .strip_suffix(';')
        .unwrap_or(raw)
        .split(';')
        .map(|value| {
            let coordinates: [f64; 4] = parse_number_list(value)?.try_into().ok()?;
            coordinates
                .iter()
                .all(|coordinate| (0.0..=1.0).contains(coordinate))
                .then(|| coordinates.map(|coordinate| coordinate as f32))
        })
        .collect::<Option<Vec<_>>>()?;
    (splines.len() == count).then_some(splines)
}
