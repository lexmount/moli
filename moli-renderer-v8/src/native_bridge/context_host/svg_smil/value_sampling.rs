use moli_svg::SvgAnimationSample;
use style::bezier::Bezier;

use super::{PageScriptHost, animation_key_times, animation_value_segment, parse_key_splines};
use crate::document_runtime::DomHandle;

pub(crate) trait SvgAnimatableValue: Clone {
    fn zero_like(&self) -> Self;
    fn add(&self, other: &Self) -> Option<Self>;
    fn scale(&self, factor: f64) -> Self;
    fn interpolate(&self, other: &Self, progress: f64) -> Option<Self>;
    fn distance(&self, other: &Self) -> Option<f64>;
}

impl<const N: usize> SvgAnimatableValue for [f64; N] {
    fn zero_like(&self) -> Self {
        [0.0; N]
    }

    fn add(&self, other: &Self) -> Option<Self> {
        Some(std::array::from_fn(|i| self[i] + other[i]))
    }

    fn scale(&self, factor: f64) -> Self {
        self.map(|value| value * factor)
    }

    fn interpolate(&self, other: &Self, progress: f64) -> Option<Self> {
        Some(std::array::from_fn(|i| {
            self[i] * (1.0 - progress) + other[i] * progress
        }))
    }

    fn distance(&self, other: &Self) -> Option<f64> {
        // SVG defines a distance for scalar numbers. Optional pairs use uniform timing.
        (N == 1).then(|| (other[0] - self[0]).abs())
    }
}

impl SvgAnimatableValue for Vec<f64> {
    fn zero_like(&self) -> Self {
        vec![0.0; self.len()]
    }

    fn add(&self, other: &Self) -> Option<Self> {
        (self.len() == other.len()).then(|| self.iter().zip(other).map(|(a, b)| a + b).collect())
    }

    fn scale(&self, factor: f64) -> Self {
        self.iter().map(|value| value * factor).collect()
    }

    fn interpolate(&self, other: &Self, progress: f64) -> Option<Self> {
        if self.is_empty() {
            // An absent starting list supplies a zero for each destination component.
            return Some(other.scale(progress));
        }
        (self.len() == other.len()).then(|| {
            self.iter()
                .zip(other)
                .map(|(a, b)| a * (1.0 - progress) + b * progress)
                .collect()
        })
    }

    fn distance(&self, _other: &Self) -> Option<f64> {
        None
    }
}

impl PageScriptHost {
    pub(crate) fn sampled_svg_numbers<const N: usize>(
        &self,
        target: DomHandle,
        attribute_name: &str,
        base: impl FnOnce() -> [f64; N],
        parse: impl Fn(&str) -> Option<[f64; N]>,
        normalize: impl Fn(f64) -> f64,
    ) -> Option<[f64; N]> {
        self.sampled_svg_value(target, attribute_name, base, parse, |value: [f64; N]| {
            let value = value.map(&normalize);
            value
                .iter()
                .all(|component| component.is_finite())
                .then_some(value)
        })
    }

    pub(crate) fn sampled_svg_value<T: SvgAnimatableValue>(
        &self,
        target: DomHandle,
        attribute_name: &str,
        base: impl FnOnce() -> T,
        parse: impl Fn(&str) -> Option<T>,
        normalize: impl Fn(T) -> Option<T>,
    ) -> Option<T> {
        let mut samples = self.svg_animation_samples(target, attribute_name)?;
        if samples.is_empty() {
            return None;
        }
        // Later starts have higher priority. Equal starts keep document order.
        samples.sort_by(|(_, a), (_, b)| a.begin.total_cmp(&b.begin));
        let base = base();
        let mut result = None;
        for (animation, sample) in samples {
            let Some(node) = self.dom_host().node(animation) else {
                continue;
            };
            let Some(element) = node.data().as_element() else {
                continue;
            };
            let attribute = |name: &str| element.attribute_ns("", name);
            if attribute("attributeType") == Some("CSS") {
                continue;
            }
            let value = if node.local_name() == Some("set") {
                attribute("to").and_then(&parse)
            } else {
                let underlying = result.as_ref().unwrap_or(&base);
                sample_animation_effect(attribute, underlying, sample, &parse).map(
                    |(value, additive)| {
                        if additive && let Some(sum) = underlying.add(&value) {
                            sum
                        } else {
                            value
                        }
                    },
                )
            };
            if let Some(value) = value.and_then(&normalize) {
                result = Some(value);
            }
        }
        result
    }
}

pub(super) fn sample_animation_effect<'a, T: SvgAnimatableValue>(
    attribute: impl Fn(&str) -> Option<&'a str>,
    underlying: &T,
    sample: SvgAnimationSample,
    parse: &impl Fn(&str) -> Option<T>,
) -> Option<(T, bool)> {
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
    } else if let Some(to) = attribute("to") {
        let from = if let Some(from) = attribute("from") {
            parse(from)?
        } else {
            // To animations replace the value after interpolating from the lower-priority result.
            additive = false;
            accumulate = false;
            underlying.clone()
        };
        vec![from, parse(to)?]
    } else {
        let by = parse(attribute("by")?)?;
        let from = if let Some(from) = attribute("from") {
            parse(from)?
        } else {
            additive = true;
            by.zero_like()
        };
        let to = from.add(&by)?;
        vec![from, to]
    };
    let end = values.last()?;
    let mut value = if values.len() == 1 {
        end.clone()
    } else {
        let mode = attribute("calcMode").unwrap_or("linear");
        let discrete = mode == "discrete";
        let times = match mode {
            "linear" | "discrete" | "spline" => {
                animation_key_times(attribute("keyTimes"), values.len(), discrete)?
            }
            "paced" => paced_key_times(&values)?,
            _ => return None,
        };
        let (mut index, mut progress) = animation_value_segment(&times, sample.progress);
        if !discrete && index == values.len() - 1 {
            // The end of a frozen interval still samples its last pair. This
            // preserves the pair's interpolation rules at the endpoint.
            index -= 1;
            progress = 1.0;
        }
        if mode == "spline" {
            let splines = parse_key_splines(attribute("keySplines")?, values.len() - 1)?;
            if progress < 1.0
                && let Some(&[x1, y1, x2, y2]) = splines.get(index)
            {
                progress = Bezier::calculate_bezier_output(progress, 1e-7, x1, y1, x2, y2);
            }
        }
        let from = &values[index];
        if let Some(to) = values.get(index + 1).filter(|_| !discrete) {
            let Some(value) = from.interpolate(to, progress) else {
                // Mixed value types switch at the midpoint of the segment.
                let value = if progress < 0.5 { from } else { to };
                return Some((value.clone(), false));
            };
            value
        } else {
            from.clone()
        }
    };
    if accumulate
        && sample.iteration > 0.0
        && let Some(accumulated) = value.add(&end.scale(sample.iteration))
    {
        value = accumulated;
    }
    Some((value, additive))
}

fn paced_key_times<T: SvgAnimatableValue>(values: &[T]) -> Option<Vec<f64>> {
    let mut distance = 0.0;
    let mut times = vec![0.0];
    for pair in values.windows(2) {
        let Some(segment) = pair[0].distance(&pair[1]) else {
            return animation_key_times(None, values.len(), false);
        };
        distance += segment;
        times.push(distance);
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
