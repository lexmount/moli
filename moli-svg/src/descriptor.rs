use crate::attributes::{
    SVG_NAMESPACE, SvgAnimationKind, SvgAttributeGrammar, SvgAttributeSpec, SvgPropertyId,
};
use crate::{SvgLength, SvgLengthUnit};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SvgCapabilities(u16);

impl SvgCapabilities {
    pub const GRAPHICS: Self = Self(1 << 0);
    pub const GEOMETRY: Self = Self(1 << 1);
    pub const TRANSFORM: Self = Self(1 << 2);
    pub const VIEW_BOX: Self = Self(1 << 3);
    pub const URI_REFERENCE: Self = Self(1 << 4);
    pub const TEXT_POSITIONING: Self = Self(1 << 5);
    pub const SCRIPT: Self = Self(1 << 6);
    pub const RESOURCE: Self = Self(1 << 7);
    pub const FOREIGN_CONTENT: Self = Self(1 << 8);
    pub const ANIMATION: Self = Self(1 << 9);

    pub const fn contains(self, capability: Self) -> bool {
        self.0 & capability.0 == capability.0
    }

    const fn union(self, capability: Self) -> Self {
        Self(self.0 | capability.0)
    }
}

#[derive(Debug)]
pub struct SvgElementDescriptor {
    pub kind: SvgElementKind,
    pub interface: &'static str,
    pub capabilities: SvgCapabilities,
    attributes: &'static [SvgAttributeSpec],
}

impl SvgElementDescriptor {
    pub fn attributes(&self) -> impl Iterator<Item = &'static SvgAttributeSpec> + '_ {
        let group = |capability, attributes: &'static [SvgAttributeSpec]| {
            self.capabilities
                .contains(capability)
                .then_some(attributes)
                .into_iter()
                .flatten()
        };
        self.attributes
            .iter()
            .chain(group(SvgCapabilities::TRANSFORM, TRANSFORM_ATTRIBUTES))
            .chain(group(SvgCapabilities::GEOMETRY, GEOMETRY_ATTRIBUTES))
            .chain(group(SvgCapabilities::VIEW_BOX, VIEW_BOX_ATTRIBUTES))
            .chain(group(SvgCapabilities::URI_REFERENCE, URI_ATTRIBUTES))
    }

    pub fn attribute(&self, property: SvgPropertyId) -> Option<&'static SvgAttributeSpec> {
        self.attributes().find(|spec| spec.property == property)
    }

    pub fn attribute_named(
        &self,
        namespace: &str,
        local_name: &str,
    ) -> Option<&'static SvgAttributeSpec> {
        self.attributes().find(|spec| {
            let name = spec.name();
            name.namespace == namespace && name.local_name == local_name
        })
    }
}

const NONE: SvgCapabilities = SvgCapabilities(0);
const GRAPHICS: SvgCapabilities = SvgCapabilities::GRAPHICS.union(SvgCapabilities::TRANSFORM);
const GEOMETRY: SvgCapabilities = GRAPHICS.union(SvgCapabilities::GEOMETRY);
const VIEW_BOX: SvgCapabilities = SvgCapabilities::VIEW_BOX;
const URI: SvgCapabilities = SvgCapabilities::URI_REFERENCE;
const RESOURCE: SvgCapabilities = SvgCapabilities::RESOURCE;
const ANIMATION: SvgCapabilities = SvgCapabilities::ANIMATION.union(URI);
const TEXT_POSITIONING: SvgCapabilities = GRAPHICS.union(SvgCapabilities::TEXT_POSITIONING);

macro_rules! svg_elements {
    ($( $kind:ident => ($tag:literal, $interface:literal, $capabilities:expr, $attributes:expr) ),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum SvgElementKind {
            Unknown,
            $($kind),+
        }

        pub fn svg_descriptor_by_name(local_name: &str) -> &'static SvgElementDescriptor {
            match local_name {
                $($tag => const { &SvgElementDescriptor {
                    kind: SvgElementKind::$kind,
                    interface: $interface,
                    capabilities: $capabilities,
                    attributes: $attributes,
                } }),+,
                _ => &SvgElementDescriptor {
                    kind: SvgElementKind::Unknown,
                    interface: "SVGElement",
                    capabilities: NONE,
                    attributes: &[],
                },
            }
        }
    };
}

svg_elements! {
    A => ("a", "SVGAElement", GRAPHICS.union(URI), &[]),
    Animate => ("animate", "SVGAnimateElement", ANIMATION, &[]),
    AnimateMotion => ("animateMotion", "SVGAnimateMotionElement", ANIMATION, &[]),
    AnimateTransform => ("animateTransform", "SVGAnimateTransformElement", ANIMATION, &[]),
    Circle => ("circle", "SVGCircleElement", GEOMETRY, CIRCLE),
    ClipPath => ("clipPath", "SVGClipPathElement", RESOURCE.union(SvgCapabilities::TRANSFORM), &[]),
    Defs => ("defs", "SVGDefsElement", GRAPHICS, &[]),
    Desc => ("desc", "SVGDescElement", NONE, &[]),
    Ellipse => ("ellipse", "SVGEllipseElement", GEOMETRY, ELLIPSE),
    FeBlend => ("feBlend", "SVGFEBlendElement", NONE, FILTER_PRIMITIVE),
    FeColorMatrix => ("feColorMatrix", "SVGFEColorMatrixElement", NONE, FILTER_PRIMITIVE),
    FeComponentTransfer => ("feComponentTransfer", "SVGFEComponentTransferElement", NONE, FILTER_PRIMITIVE),
    FeComposite => ("feComposite", "SVGFECompositeElement", NONE, FILTER_PRIMITIVE),
    FeConvolveMatrix => ("feConvolveMatrix", "SVGFEConvolveMatrixElement", NONE, FILTER_PRIMITIVE),
    FeDiffuseLighting => ("feDiffuseLighting", "SVGFEDiffuseLightingElement", NONE, FILTER_PRIMITIVE),
    FeDisplacementMap => ("feDisplacementMap", "SVGFEDisplacementMapElement", NONE, FILTER_PRIMITIVE),
    FeDistantLight => ("feDistantLight", "SVGFEDistantLightElement", NONE, &[]),
    FeDropShadow => ("feDropShadow", "SVGFEDropShadowElement", NONE, FILTER_PRIMITIVE),
    FeFlood => ("feFlood", "SVGFEFloodElement", NONE, FILTER_PRIMITIVE),
    FeFuncA => ("feFuncA", "SVGFEFuncAElement", NONE, &[]),
    FeFuncB => ("feFuncB", "SVGFEFuncBElement", NONE, &[]),
    FeFuncG => ("feFuncG", "SVGFEFuncGElement", NONE, &[]),
    FeFuncR => ("feFuncR", "SVGFEFuncRElement", NONE, &[]),
    FeGaussianBlur => ("feGaussianBlur", "SVGFEGaussianBlurElement", NONE, FILTER_PRIMITIVE),
    FeImage => ("feImage", "SVGFEImageElement", URI, FILTER_IMAGE),
    FeMerge => ("feMerge", "SVGFEMergeElement", NONE, FILTER_PRIMITIVE),
    FeMergeNode => ("feMergeNode", "SVGFEMergeNodeElement", NONE, &[]),
    FeMorphology => ("feMorphology", "SVGFEMorphologyElement", NONE, FILTER_PRIMITIVE),
    FeOffset => ("feOffset", "SVGFEOffsetElement", NONE, FILTER_PRIMITIVE),
    FePointLight => ("fePointLight", "SVGFEPointLightElement", NONE, &[]),
    FeSpecularLighting => ("feSpecularLighting", "SVGFESpecularLightingElement", NONE, FILTER_PRIMITIVE),
    FeSpotLight => ("feSpotLight", "SVGFESpotLightElement", NONE, &[]),
    FeTile => ("feTile", "SVGFETileElement", NONE, FILTER_PRIMITIVE),
    FeTurbulence => ("feTurbulence", "SVGFETurbulenceElement", NONE, FILTER_PRIMITIVE),
    Filter => ("filter", "SVGFilterElement", RESOURCE.union(URI), FILTER_REGION),
    ForeignObject => ("foreignObject", "SVGForeignObjectElement", GRAPHICS.union(SvgCapabilities::FOREIGN_CONTENT), GRAPHICS_BOX),
    G => ("g", "SVGGElement", GRAPHICS, &[]),
    Image => ("image", "SVGImageElement", GRAPHICS.union(URI), IMAGE),
    Line => ("line", "SVGLineElement", GEOMETRY, LINE),
    LinearGradient => ("linearGradient", "SVGLinearGradientElement", RESOURCE.union(URI), LINEAR_GRADIENT),
    Marker => ("marker", "SVGMarkerElement", RESOURCE.union(VIEW_BOX), MARKER),
    Mask => ("mask", "SVGMaskElement", RESOURCE, FILTER_REGION),
    Metadata => ("metadata", "SVGMetadataElement", NONE, &[]),
    Mpath => ("mpath", "SVGMPathElement", URI, &[]),
    Path => ("path", "SVGPathElement", GEOMETRY, PATH),
    Pattern => ("pattern", "SVGPatternElement", RESOURCE.union(VIEW_BOX).union(URI), PATTERN),
    Polygon => ("polygon", "SVGPolygonElement", GEOMETRY, POINTS),
    Polyline => ("polyline", "SVGPolylineElement", GEOMETRY, POINTS),
    RadialGradient => ("radialGradient", "SVGRadialGradientElement", RESOURCE.union(URI), RADIAL_GRADIENT),
    Rect => ("rect", "SVGRectElement", GEOMETRY, RECT),
    Script => ("script", "SVGScriptElement", SvgCapabilities::SCRIPT.union(URI), &[]),
    Set => ("set", "SVGSetElement", ANIMATION, &[]),
    Stop => ("stop", "SVGStopElement", NONE, &[]),
    Svg => ("svg", "SVGSVGElement", GRAPHICS.union(VIEW_BOX), SVG_ROOT),
    Style => ("style", "SVGStyleElement", NONE, &[]),
    Switch => ("switch", "SVGSwitchElement", GRAPHICS, &[]),
    Symbol => ("symbol", "SVGSymbolElement", GRAPHICS.union(VIEW_BOX), &[]),
    Text => ("text", "SVGTextElement", TEXT_POSITIONING, TEXT),
    TextPath => ("textPath", "SVGTextPathElement", GRAPHICS.union(URI), TEXT_PATH),
    Title => ("title", "SVGTitleElement", NONE, &[]),
    Tspan => ("tspan", "SVGTSpanElement", TEXT_POSITIONING, TEXT),
    Use => ("use", "SVGUseElement", GRAPHICS.union(URI), GRAPHICS_BOX),
    View => ("view", "SVGViewElement", VIEW_BOX, &[]),
}

pub fn svg_descriptor(namespace: &str, local_name: &str) -> Option<&'static SvgElementDescriptor> {
    (namespace == SVG_NAMESPACE).then(|| svg_descriptor_by_name(local_name))
}

use SvgAttributeGrammar as Grammar;
use SvgPropertyId as Property;

const fn spec(
    property: Property,
    grammar: Grammar,
    presentation: Option<&'static str>,
) -> SvgAttributeSpec {
    SvgAttributeSpec {
        property,
        grammar,
        initial_length: None,
        non_negative_length: false,
        animation: match grammar {
            Grammar::PreserveAspectRatio | Grammar::UriReference => SvgAnimationKind::Discrete,
            _ => SvgAnimationKind::Interpolated,
        },
        presentation,
    }
}

impl SvgAttributeSpec {
    const fn non_negative(mut self) -> Self {
        self.non_negative_length = true;
        self
    }
}

const fn length(property: Property, initial: f64) -> SvgAttributeSpec {
    length_with_unit(property, initial, SvgLengthUnit::Number)
}

const fn percentage(property: Property, initial: f64) -> SvgAttributeSpec {
    length_with_unit(property, initial, SvgLengthUnit::Percentage)
}

const fn length_with_unit(
    property: Property,
    initial: f64,
    unit: SvgLengthUnit,
) -> SvgAttributeSpec {
    SvgAttributeSpec {
        initial_length: Some(SvgLength::new(initial, unit)),
        ..spec(property, Grammar::Length, None)
    }
}

const fn geometry_length(property: Property) -> SvgAttributeSpec {
    SvgAttributeSpec {
        presentation: Some(property.name().local_name),
        ..length(property, 0.0)
    }
}

const TRANSFORM_ATTRIBUTES: &[SvgAttributeSpec] = &[spec(
    Property::Transform,
    Grammar::TransformList,
    Some("transform"),
)];
const GEOMETRY_ATTRIBUTES: &[SvgAttributeSpec] =
    &[spec(Property::PathLength, Grammar::Number, None)];
const ASPECT_RATIO: SvgAttributeSpec = spec(
    Property::PreserveAspectRatio,
    Grammar::PreserveAspectRatio,
    None,
);
const VIEW_BOX_ATTRIBUTES: &[SvgAttributeSpec] = &[
    spec(Property::ViewBox, Grammar::ViewBox, None),
    ASPECT_RATIO,
];
const URI_ATTRIBUTES: &[SvgAttributeSpec] = &[
    spec(Property::Href, Grammar::UriReference, None),
    spec(Property::XlinkHref, Grammar::UriReference, None),
];

const X: SvgAttributeSpec = geometry_length(Property::X);
const Y: SvgAttributeSpec = geometry_length(Property::Y);
const WIDTH: SvgAttributeSpec = geometry_length(Property::Width).non_negative();
const HEIGHT: SvgAttributeSpec = geometry_length(Property::Height).non_negative();
const CX: SvgAttributeSpec = geometry_length(Property::Cx);
const CY: SvgAttributeSpec = geometry_length(Property::Cy);
const RX: SvgAttributeSpec = geometry_length(Property::Rx).non_negative();
const RY: SvgAttributeSpec = geometry_length(Property::Ry).non_negative();
const CIRCLE: &[SvgAttributeSpec] = &[CX, CY, geometry_length(Property::R).non_negative()];
const ELLIPSE: &[SvgAttributeSpec] = &[CX, CY, RX, RY];
const RECT: &[SvgAttributeSpec] = &[X, Y, WIDTH, HEIGHT, RX, RY];
const GRAPHICS_BOX: &[SvgAttributeSpec] = &[X, Y, WIDTH, HEIGHT];
const IMAGE: &[SvgAttributeSpec] = &[X, Y, WIDTH, HEIGHT, ASPECT_RATIO];
const LINE: &[SvgAttributeSpec] = &[
    length(Property::X1, 0.0),
    length(Property::Y1, 0.0),
    length(Property::X2, 0.0),
    length(Property::Y2, 0.0),
];
const PATH: &[SvgAttributeSpec] = &[spec(Property::D, Grammar::Path, Some("d"))];
const POINTS: &[SvgAttributeSpec] = &[spec(Property::Points, Grammar::Points, None)];
const SVG_ROOT: &[SvgAttributeSpec] = &[
    X,
    Y,
    percentage(Property::Width, 100.0).non_negative(),
    percentage(Property::Height, 100.0).non_negative(),
];
const FILTER_REGION: &[SvgAttributeSpec] = &[
    percentage(Property::X, -10.0),
    percentage(Property::Y, -10.0),
    percentage(Property::Width, 120.0),
    percentage(Property::Height, 120.0),
];
const FILTER_PRIMITIVE: &[SvgAttributeSpec] = &[
    percentage(Property::X, 0.0),
    percentage(Property::Y, 0.0),
    percentage(Property::Width, 100.0),
    percentage(Property::Height, 100.0),
];
const FILTER_IMAGE: &[SvgAttributeSpec] = &[
    FILTER_PRIMITIVE[0],
    FILTER_PRIMITIVE[1],
    FILTER_PRIMITIVE[2],
    FILTER_PRIMITIVE[3],
    ASPECT_RATIO,
];
const GRADIENT_TRANSFORM: SvgAttributeSpec = spec(
    Property::GradientTransform,
    Grammar::TransformList,
    Some("transform"),
);
const LINEAR_GRADIENT: &[SvgAttributeSpec] = &[
    percentage(Property::X1, 0.0),
    percentage(Property::Y1, 0.0),
    percentage(Property::X2, 100.0),
    percentage(Property::Y2, 0.0),
    GRADIENT_TRANSFORM,
];
const RADIAL_GRADIENT: &[SvgAttributeSpec] = &[
    percentage(Property::Cx, 50.0),
    percentage(Property::Cy, 50.0),
    percentage(Property::R, 50.0).non_negative(),
    percentage(Property::Fx, 50.0),
    percentage(Property::Fy, 50.0),
    percentage(Property::Fr, 0.0).non_negative(),
    GRADIENT_TRANSFORM,
];
const MARKER: &[SvgAttributeSpec] = &[
    spec(Property::Orient, Grammar::Orient, None),
    length(Property::RefX, 0.0),
    length(Property::RefY, 0.0),
    length(Property::MarkerWidth, 3.0).non_negative(),
    length(Property::MarkerHeight, 3.0).non_negative(),
];
const PATTERN: &[SvgAttributeSpec] = &[
    length(Property::X, 0.0),
    length(Property::Y, 0.0),
    length(Property::Width, 0.0).non_negative(),
    length(Property::Height, 0.0).non_negative(),
    spec(
        Property::PatternTransform,
        Grammar::TransformList,
        Some("transform"),
    ),
];
const TEXT: &[SvgAttributeSpec] = &[
    spec(Property::X, Grammar::LengthList, None),
    spec(Property::Y, Grammar::LengthList, None),
    spec(Property::Dx, Grammar::LengthList, None),
    spec(Property::Dy, Grammar::LengthList, None),
    spec(Property::Rotate, Grammar::NumberList, None),
    length(Property::TextLength, 0.0).non_negative(),
];
const TEXT_PATH: &[SvgAttributeSpec] = &[
    length(Property::TextLength, 0.0).non_negative(),
    length(Property::StartOffset, 0.0),
];
