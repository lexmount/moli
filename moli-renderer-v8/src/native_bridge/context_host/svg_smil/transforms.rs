use moli_svg::{SvgTransform, SvgTransformKind, parse_number_list, parse_transform_attribute};

use super::{PageScriptHost, SvgAnimatableValue, value_sampling::sample_animation_effect};
use crate::document_runtime::DomHandle;

impl PageScriptHost {
    pub(crate) fn sampled_svg_transform_list(
        &self,
        target: DomHandle,
        attribute_name: &str,
        base: Option<&str>,
    ) -> Option<Vec<SvgTransform>> {
        let mut samples = self
            .svg_animation_samples_for(target, attribute_name, |name| name == "animateTransform")?;
        if samples.is_empty() {
            return None;
        }
        samples.sort_by(|(_, a), (_, b)| a.begin.total_cmp(&b.begin));
        let mut transforms = base.and_then(parse_transform_attribute).unwrap_or_default();
        let mut applied = false;
        for (animation, sample) in samples {
            let Some(element) = self
                .dom_host()
                .node(animation)
                .and_then(|node| node.data().as_element())
            else {
                continue;
            };
            let attribute = |name: &str| element.attribute_ns("", name);
            if attribute("attributeType") == Some("CSS") {
                continue;
            }
            let kind = match attribute("type").unwrap_or("translate") {
                "translate" => SvgTransformKind::Translate,
                "scale" => SvgTransformKind::Scale,
                "rotate" => SvgTransformKind::Rotate,
                "skewX" => SvgTransformKind::SkewX,
                "skewY" => SvgTransformKind::SkewY,
                _ => continue,
            };
            // A `to` animation uses the first underlying operation if its type matches.
            let underlying = transforms
                .first()
                .filter(|transform| transform.kind == kind)
                .and_then(TransformSample::from_transform)
                .unwrap_or(TransformSample {
                    kind,
                    parameters: [0.0; 3],
                });
            let Some((value, additive)) =
                sample_animation_effect(attribute, &underlying, sample, &|raw| {
                    TransformSample::parse(kind, raw)
                })
            else {
                continue;
            };
            let Some(transform) = value.into_transform() else {
                continue;
            };
            // Post-multiplication appends a transform to the underlying list.
            if !additive {
                transforms.clear();
            }
            transforms.push(transform);
            applied = true;
        }
        applied.then_some(transforms)
    }
}

#[derive(Clone, Copy)]
struct TransformSample {
    kind: SvgTransformKind,
    parameters: [f64; 3],
}

impl TransformSample {
    fn parse(kind: SvgTransformKind, raw: &str) -> Option<Self> {
        let numbers = parse_number_list(raw)?;
        let parameters = match (kind, numbers.as_slice()) {
            (SvgTransformKind::Translate, [x]) => [*x, 0.0, 0.0],
            (SvgTransformKind::Scale, [x]) => [*x, *x, 0.0],
            (SvgTransformKind::Translate | SvgTransformKind::Scale, [x, y]) => [*x, *y, 0.0],
            (SvgTransformKind::Rotate, [angle, x, y]) => [*angle, *x, *y],
            (
                SvgTransformKind::Rotate | SvgTransformKind::SkewX | SvgTransformKind::SkewY,
                [angle],
            ) => [*angle, 0.0, 0.0],
            _ => return None,
        };
        let parameters = parameters.map(|parameter| f64::from(parameter as f32));
        parameters
            .iter()
            .all(|v| v.is_finite())
            .then_some(Self { kind, parameters })
    }

    fn from_transform(transform: &SvgTransform) -> Option<Self> {
        let parameters = match transform.kind {
            SvgTransformKind::Translate => [transform.matrix.e, transform.matrix.f, 0.0],
            SvgTransformKind::Scale => [transform.matrix.a, transform.matrix.d, 0.0],
            SvgTransformKind::Rotate => [
                transform.angle,
                transform.rotation_center.0,
                transform.rotation_center.1,
            ],
            SvgTransformKind::SkewX | SvgTransformKind::SkewY => [transform.angle, 0.0, 0.0],
            SvgTransformKind::Matrix => return None,
        };
        Some(Self {
            kind: transform.kind,
            parameters,
        })
    }

    fn into_transform(self) -> Option<SvgTransform> {
        let parameters = self.parameters.map(|parameter| f64::from(parameter as f32));
        if !parameters.iter().all(|parameter| parameter.is_finite()) {
            return None;
        }
        let [x, y, z] = parameters;
        Some(match self.kind {
            SvgTransformKind::Translate => SvgTransform::translate(x, y),
            SvgTransformKind::Scale => SvgTransform::scale(x, y),
            SvgTransformKind::Rotate => SvgTransform::rotate(x, y, z),
            SvgTransformKind::SkewX => SvgTransform::skew_x(x),
            SvgTransformKind::SkewY => SvgTransform::skew_y(x),
            SvgTransformKind::Matrix => return None,
        })
    }
}

impl SvgAnimatableValue for TransformSample {
    fn zero_like(&self) -> Self {
        Self {
            parameters: [0.0; 3],
            ..*self
        }
    }

    fn add(&self, other: &Self) -> Option<Self> {
        (self.kind == other.kind).then(|| Self {
            parameters: std::array::from_fn(|i| self.parameters[i] + other.parameters[i]),
            ..*self
        })
    }

    fn scale(&self, factor: f64) -> Self {
        Self {
            parameters: self.parameters.map(|value| value * factor),
            ..*self
        }
    }

    fn interpolate(&self, other: &Self, progress: f64) -> Option<Self> {
        self.scale(1.0 - progress).add(&other.scale(progress))
    }

    fn distance(&self, other: &Self) -> Option<f64> {
        if self.kind != other.kind {
            return None;
        }
        let dx = other.parameters[0] - self.parameters[0];
        match self.kind {
            SvgTransformKind::Translate | SvgTransformKind::Scale => {
                Some(dx.hypot(other.parameters[1] - self.parameters[1]))
            }
            SvgTransformKind::Rotate | SvgTransformKind::SkewX | SvgTransformKind::SkewY => {
                Some(dx.abs())
            }
            SvgTransformKind::Matrix => None,
        }
    }
}
