use moli_svg::SvgAnimationSample;
use style::bezier::Bezier;

use super::{PageScriptHost, animation_key_times, animation_value_segment, parse_key_splines};
use crate::document_runtime::DomHandle;

impl PageScriptHost {
    pub(crate) fn sampled_svg_numbers<const N: usize>(
        &self,
        target: DomHandle,
        attribute_name: &str,
        base: impl FnOnce() -> [f64; N],
        parse: impl Fn(&str) -> Option<[f64; N]>,
        normalize: impl Fn(f64) -> f64,
    ) -> Option<[f64; N]> {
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
                sample_numeric_animation(attribute, result.unwrap_or(base), sample, &parse)
            };
            if let Some(value) = value.map(|value| value.map(&normalize))
                && value.iter().all(|component| component.is_finite())
            {
                result = Some(value);
            }
        }
        result
    }
}

fn sample_numeric_animation<'a, const N: usize>(
    attribute: impl Fn(&str) -> Option<&'a str>,
    underlying: [f64; N],
    sample: SvgAnimationSample,
    parse: &impl Fn(&str) -> Option<[f64; N]>,
) -> Option<[f64; N]> {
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
            underlying
        };
        vec![from, parse(to)?]
    } else {
        let by = parse(attribute("by")?)?;
        let from = if let Some(from) = attribute("from") {
            parse(from)?
        } else {
            additive = true;
            [0.0; N]
        };
        vec![from, std::array::from_fn(|i| from[i] + by[i])]
    };
    let end = *values.last()?;
    let mut value = if values.len() == 1 {
        end
    } else {
        let mode = attribute("calcMode").unwrap_or("linear");
        let discrete = mode == "discrete";
        let times = match mode {
            "linear" | "discrete" | "spline" => {
                animation_key_times(attribute("keyTimes"), values.len(), discrete)?
            }
            "paced" if N == 1 => paced_numeric_key_times(&values)?,
            // Optional pairs have no defined distance function. Their values
            // use uniform timing while paced mode still ignores keyTimes.
            "paced" => animation_key_times(None, values.len(), false)?,
            _ => return None,
        };
        let (index, mut progress) = animation_value_segment(&times, sample.progress);
        if mode == "spline" {
            let splines = parse_key_splines(attribute("keySplines")?, values.len() - 1)?;
            if let Some(&[x1, y1, x2, y2]) = splines.get(index) {
                progress = Bezier::calculate_bezier_output(progress, 1e-7, x1, y1, x2, y2);
            }
        }
        let from = values[index];
        if let Some(to) = values.get(index + 1).filter(|_| !discrete) {
            std::array::from_fn(|i| from[i] * (1.0 - progress) + to[i] * progress)
        } else {
            from
        }
    };
    if accumulate && sample.iteration > 0.0 {
        for (value, end) in value.iter_mut().zip(end) {
            *value += end * sample.iteration;
        }
    }
    if additive {
        for (value, underlying) in value.iter_mut().zip(underlying) {
            *value += underlying;
        }
    }
    Some(value)
}

fn paced_numeric_key_times<const N: usize>(values: &[[f64; N]]) -> Option<Vec<f64>> {
    let mut distance = 0.0;
    let mut times = vec![0.0];
    for pair in values.windows(2) {
        distance += (pair[1][0] - pair[0][0]).abs();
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
