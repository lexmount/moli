use std::sync::Arc;

use svgtypes::{Angle, AngleUnit, AspectRatio, PathParser};

use crate::{
    SvgLength, SvgTransform, parse_length, parse_length_list, parse_number, parse_number_list,
    parse_point_list, parse_transform_attribute, serialize_number,
};

pub const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
pub const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SvgAttributeName {
    pub namespace: &'static str,
    pub local_name: &'static str,
}

macro_rules! svg_properties {
    ($( $property:ident => ($namespace:expr, $name:literal) ),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum SvgPropertyId {
            $($property),+
        }

        impl SvgPropertyId {
            pub const fn name(self) -> SvgAttributeName {
                match self {
                    $(Self::$property => SvgAttributeName { namespace: $namespace, local_name: $name }),+
                }
            }
        }
    };
}

svg_properties! {
    X => ("", "x"),
    Y => ("", "y"),
    Width => ("", "width"),
    Height => ("", "height"),
    Cx => ("", "cx"),
    Cy => ("", "cy"),
    R => ("", "r"),
    Rx => ("", "rx"),
    Ry => ("", "ry"),
    X1 => ("", "x1"),
    Y1 => ("", "y1"),
    X2 => ("", "x2"),
    Y2 => ("", "y2"),
    Fx => ("", "fx"),
    Fy => ("", "fy"),
    Fr => ("", "fr"),
    RefX => ("", "refX"),
    RefY => ("", "refY"),
    MarkerWidth => ("", "markerWidth"),
    MarkerHeight => ("", "markerHeight"),
    Orient => ("", "orient"),
    PathLength => ("", "pathLength"),
    D => ("", "d"),
    Points => ("", "points"),
    ViewBox => ("", "viewBox"),
    PreserveAspectRatio => ("", "preserveAspectRatio"),
    Transform => ("", "transform"),
    GradientTransform => ("", "gradientTransform"),
    PatternTransform => ("", "patternTransform"),
    Href => ("", "href"),
    XlinkHref => (XLINK_NAMESPACE, "href"),
    Dx => ("", "dx"),
    Dy => ("", "dy"),
    Rotate => ("", "rotate"),
    TextLength => ("", "textLength"),
    StartOffset => ("", "startOffset"),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SvgAttributeGrammar {
    Length,
    LengthList,
    Orient,
    Number,
    NumberList,
    Points,
    Path,
    TransformList,
    ViewBox,
    PreserveAspectRatio,
    UriReference,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SvgAnimationKind {
    Interpolated,
    Discrete,
}

#[derive(Clone, Copy, Debug)]
pub struct SvgAttributeSpec {
    pub property: SvgPropertyId,
    pub grammar: SvgAttributeGrammar,
    pub initial_length: Option<SvgLength>,
    /// Negative lengths are serialized normally but reflect the initial value.
    pub non_negative_length: bool,
    pub animation: SvgAnimationKind,
    pub presentation: Option<&'static str>,
}

impl SvgAttributeSpec {
    pub const fn name(self) -> SvgAttributeName {
        self.property.name()
    }

    pub fn reflected_length(self, state: &SvgAttributeState) -> Option<SvgLength> {
        let initial = self.initial_length?;
        Some(match state {
            SvgAttributeState::Valid(SvgValue::Length(length))
                if !self.non_negative_length || length.value >= 0.0 =>
            {
                *length
            }
            _ => initial,
        })
    }

    pub fn parse(self, raw: Option<&str>) -> SvgAttributeState {
        use SvgAttributeGrammar as Grammar;
        let Some(raw) = raw else {
            return SvgAttributeState::Missing;
        };
        let parsed = match self.grammar {
            Grammar::Length => parse_length(raw).map(SvgValue::Length),
            Grammar::LengthList => {
                parse_length_list(raw).map(|values| SvgValue::LengthList(values.into()))
            }
            Grammar::Orient => SvgMarkerOrient::parse(raw).map(SvgValue::Orient),
            Grammar::Number => parse_number(raw).map(SvgValue::Number),
            Grammar::NumberList => {
                parse_number_list(raw).map(|values| SvgValue::NumberList(values.into()))
            }
            Grammar::Points => parse_point_list(raw).map(|values| SvgValue::Points(values.into())),
            Grammar::Path => valid_path_data(raw).then(|| SvgValue::Path(Arc::from(raw))),
            Grammar::TransformList => {
                parse_transform_attribute(raw).map(|values| SvgValue::TransformList(values.into()))
            }
            Grammar::ViewBox => SvgViewBox::parse(raw).map(SvgValue::ViewBox),
            Grammar::PreserveAspectRatio => {
                parse_aspect_ratio(raw).map(SvgValue::PreserveAspectRatio)
            }
            Grammar::UriReference => Some(SvgValue::UriReference(Arc::from(raw))),
        };
        parsed.map_or(SvgAttributeState::Invalid, SvgAttributeState::Valid)
    }

    pub fn serialize(self, value: &SvgValue) -> Result<String, SvgValueError> {
        if self.grammar != value.grammar() {
            return Err(SvgValueError::WrongGrammar);
        }
        use SvgValue::*;
        let value = match value {
            Length(length) if length.value.is_finite() => length.serialize(),
            LengthList(values) if values.iter().all(|length| length.value.is_finite()) => values
                .iter()
                .map(|length| length.serialize())
                .collect::<Vec<_>>()
                .join(" "),
            Orient(SvgMarkerOrient::Auto) => "auto".into(),
            Orient(SvgMarkerOrient::AutoStartReverse) => "auto-start-reverse".into(),
            Orient(SvgMarkerOrient::Angle(angle)) if angle.specified.is_finite() => {
                angle.serialize()
            }
            Number(value) if value.is_finite() => serialize_number(*value),
            NumberList(values) if values.iter().all(|value| value.is_finite()) => values
                .iter()
                .copied()
                .map(serialize_number)
                .collect::<Vec<_>>()
                .join(" "),
            Points(points) if points.iter().all(|(x, y)| x.is_finite() && y.is_finite()) => points
                .iter()
                .flat_map(|&(x, y)| [x, y])
                .map(serialize_number)
                .collect::<Vec<_>>()
                .join(" "),
            Path(path) if valid_path_data(path) => path.to_string(),
            TransformList(values)
                if values.iter().all(|value| {
                    value.angle.is_finite()
                        && value.rotation_center.0.is_finite()
                        && value.rotation_center.1.is_finite()
                        && value
                            .matrix
                            .to_affine()
                            .as_coeffs()
                            .into_iter()
                            .all(f64::is_finite)
                }) =>
            {
                values
                    .iter()
                    .copied()
                    .map(SvgTransform::serialize)
                    .collect::<Vec<_>>()
                    .join(" ")
            }
            // SVGRect fields can be written individually even when the
            // resulting rectangle has an invalid size as a viewBox.
            ViewBox(view_box) if view_box.0.iter().all(|value| value.is_finite()) => {
                view_box.serialize()
            }
            PreserveAspectRatio(value) => serialize_aspect_ratio(*value),
            UriReference(value) => value.to_string(),
            _ => return Err(SvgValueError::InvalidValue),
        };
        Ok(value)
    }
}

fn valid_path_data(raw: &str) -> bool {
    PathParser::from(raw).all(|segment| segment.is_ok())
}

fn parse_aspect_ratio(raw: &str) -> Option<AspectRatio> {
    // svgtypes accepts a prefix of the input. Require complete tokens so
    // invalid trailing data resets both the reflected value and the viewport.
    let mut words = raw.split_ascii_whitespace().peekable();
    let defer = words.next_if_eq(&"defer").is_some();
    let name = words.next()?;
    if !name.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let align = name.parse::<AspectRatio>().ok()?.align;
    let slice = match words.next() {
        None | Some("meet") => false,
        // A parsed "none" alignment ignores the mode. A DOM setter can
        // still store and reflect a slice mode on the live value.
        Some("slice") => align != svgtypes::Align::None,
        _ => return None,
    };
    words.next().is_none().then_some(AspectRatio {
        defer,
        align,
        slice,
    })
}

fn serialize_aspect_ratio(value: AspectRatio) -> String {
    use svgtypes::Align::*;
    let align = match value.align {
        None => "none",
        XMinYMin => "xMinYMin",
        XMidYMin => "xMidYMin",
        XMaxYMin => "xMaxYMin",
        XMinYMid => "xMinYMid",
        XMidYMid => "xMidYMid",
        XMaxYMid => "xMaxYMid",
        XMinYMax => "xMinYMax",
        XMidYMax => "xMidYMax",
        XMaxYMax => "xMaxYMax",
    };
    let prefix = if value.defer { "defer " } else { "" };
    let mode = if value.slice { " slice" } else { " meet" };
    format!("{prefix}{align}{mode}")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SvgMarkerOrient {
    Auto,
    AutoStartReverse,
    Angle(SvgAngleValue),
}

impl SvgMarkerOrient {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "auto" => Some(Self::Auto),
            "auto-start-reverse" => Some(Self::AutoStartReverse),
            _ => {
                let raw = raw.trim_ascii();
                let angle = raw.parse::<Angle>().ok()?;
                let specified = angle.number as f32;
                if !specified.is_finite() {
                    return None;
                }
                // svgtypes interprets bare numbers as degrees. SVGAngle exposes
                // distinct unit codes for a number and an explicit deg suffix.
                let unit = match angle.unit {
                    AngleUnit::Degrees if parse_number(raw).is_some() => None,
                    unit => Some(unit),
                };
                Some(Self::Angle(SvgAngleValue { unit, specified }))
            }
        }
    }

    pub fn angle(self) -> SvgAngleValue {
        match self {
            Self::Angle(angle) => angle,
            Self::Auto | Self::AutoStartReverse => SvgAngleValue::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SvgAngleValue {
    pub unit: Option<AngleUnit>,
    pub specified: f32,
}

impl SvgAngleValue {
    pub fn degrees_per_unit(self) -> f64 {
        Angle::new(1.0, self.unit.unwrap_or(AngleUnit::Degrees)).to_degrees()
    }

    pub fn degrees(self) -> f64 {
        f64::from(self.specified) * self.degrees_per_unit()
    }

    // Keep degrees wide during unit conversion. Clamp only the value exposed
    // to a float attribute or stored in the requested unit.
    pub fn degrees_as_float(self) -> f32 {
        Self::finite_float(self.degrees())
    }

    pub fn set_degrees(&mut self, degrees: f64) {
        self.specified = Self::finite_float(degrees / self.degrees_per_unit());
    }

    fn finite_float(value: f64) -> f32 {
        value.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    }

    pub fn serialize(self) -> String {
        let mut text = moli_css_parse::format_css_numeric_literal(f64::from(self.specified));
        text.push_str(match self.unit {
            Some(AngleUnit::Degrees) => "deg",
            Some(AngleUnit::Radians) => "rad",
            Some(AngleUnit::Gradians) => "grad",
            Some(AngleUnit::Turns) => "turn",
            None => "",
        });
        text
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SvgViewBox(pub [f32; 4]);

impl SvgViewBox {
    pub fn parse(raw: &str) -> Option<Self> {
        let values = parse_number_list(raw)?;
        let [x, y, width, height] = values.as_slice() else {
            return None;
        };
        if *width < 0.0 || *height < 0.0 {
            return None;
        }
        let values = [*x, *y, *width, *height].map(|number| number as f32);
        values
            .iter()
            .all(|value| value.is_finite())
            .then_some(Self(values))
    }

    pub fn serialize(self) -> String {
        self.0
            .map(|value| {
                if value == 0.0 {
                    "0".into()
                } else {
                    value.to_string()
                }
            })
            .join(" ")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SvgValue {
    Length(SvgLength),
    LengthList(Arc<[SvgLength]>),
    Orient(SvgMarkerOrient),
    Number(f64),
    NumberList(Arc<[f64]>),
    Points(Arc<[(f64, f64)]>),
    Path(Arc<str>),
    TransformList(Arc<[SvgTransform]>),
    ViewBox(SvgViewBox),
    PreserveAspectRatio(AspectRatio),
    UriReference(Arc<str>),
}

impl SvgValue {
    pub const fn grammar(&self) -> SvgAttributeGrammar {
        use SvgAttributeGrammar as Grammar;
        match self {
            Self::Length(_) => Grammar::Length,
            Self::LengthList(_) => Grammar::LengthList,
            Self::Orient(_) => Grammar::Orient,
            Self::Number(_) => Grammar::Number,
            Self::NumberList(_) => Grammar::NumberList,
            Self::Points(_) => Grammar::Points,
            Self::Path(_) => Grammar::Path,
            Self::TransformList(_) => Grammar::TransformList,
            Self::ViewBox(_) => Grammar::ViewBox,
            Self::PreserveAspectRatio(_) => Grammar::PreserveAspectRatio,
            Self::UriReference(_) => Grammar::UriReference,
        }
    }
}

/// State of an authored attribute before the binding's default or the CSS
/// cascade is applied. Relative units remain unresolved at this boundary.
#[derive(Clone, Debug, PartialEq)]
pub enum SvgAttributeState {
    Missing,
    Invalid,
    Valid(SvgValue),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SvgValueError {
    UnsupportedProperty,
    WrongGrammar,
    InvalidValue,
}
