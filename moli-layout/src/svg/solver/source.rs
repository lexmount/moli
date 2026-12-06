use std::{borrow::Cow, fmt::Debug, hash::Hash, sync::Arc};

use moli_css_parse::CssNumericContext;
use moli_svg::{
    SvgAttributeState, SvgCapabilities, SvgElementDescriptor, SvgLength, SvgLengthUnit,
    SvgPropertyId, SvgValue,
};
use style::{
    properties::{ComputedValues, LonghandId},
    servo_arc::Arc as ServoArc,
    values::computed::{font::LineHeight, url::ComputedUrl},
};

use crate::{
    DocumentLayoutServices, FrozenLayoutTree, LayoutImageResource, LayoutSize, PaintSnapshot,
    SvgReferenceDependencies,
};

/// One consistent view of the SVG inputs for a layout pass. The source owns
/// node identity, computed style, resource resolution, and instance lifetime.
pub trait SvgLayoutSource {
    type NodeId: Copy + Debug + Eq + Hash;

    fn descriptor(&self, node: Self::NodeId) -> Option<&'static SvgElementDescriptor>;
    fn children(&self, node: Self::NodeId) -> impl Iterator<Item = Self::NodeId> + '_;
    fn parent(&self, node: Self::NodeId) -> Option<Self::NodeId>;
    /// Traverse layout dependencies across host-managed embedded subtrees.
    fn invalidation_parent(&self, node: Self::NodeId) -> Option<Self::NodeId> {
        self.parent(node)
    }
    fn text(&self, node: Self::NodeId) -> Option<&str>;
    fn attribute(&self, node: Self::NodeId, namespace: &str, name: &str) -> Option<&str>;

    fn property(&self, node: Self::NodeId, property: SvgPropertyId) -> Option<SvgAttributeState> {
        let spec = self.descriptor(node)?.attribute(property)?;
        let name = spec.name();
        Some(spec.parse(self.attribute(node, name.namespace, name.local_name)))
    }

    fn sampled_geometry_length(
        &self,
        _node: Self::NodeId,
        _property: SvgPropertyId,
    ) -> Option<SvgLength> {
        None
    }

    fn svg_computed_values(&self, node: Self::NodeId) -> Option<ServoArc<ComputedValues>>;

    fn root_style(&self, _node: Self::NodeId) -> Option<ServoArc<ComputedValues>> {
        None
    }

    fn css_viewport(&self) -> (Option<f64>, Option<f64>) {
        (None, None)
    }

    fn length_context(&self, element: Self::NodeId, unit: SvgLengthUnit) -> CssNumericContext {
        let computed = self.svg_computed_values(element);
        let root = self.root_style(element);
        let font_size = |style: &ComputedValues| {
            f64::from(
                style
                    .effective_zoom
                    .unzoom(style.clone_font_size().computed_size().px()),
            )
        };
        let line_height = |style: &ComputedValues| {
            let size = style.clone_font_size().computed_size().px();
            let length = match style.clone_line_height() {
                LineHeight::Normal => size * 1.2,
                LineHeight::Number(number) => size * number.0,
                LineHeight::Length(length) => length.0.px(),
            };
            f64::from(style.effective_zoom.unzoom(length))
        };
        let font_size_px = computed.as_deref().map(font_size);
        let line_height_style = if unit == SvgLengthUnit::Rlh {
            root.as_deref().or(computed.as_deref())
        } else {
            computed.as_deref()
        };
        let (viewport_width_px, viewport_height_px) = self.css_viewport();
        CssNumericContext {
            font_size_px,
            root_font_size_px: root.as_deref().map(font_size).or(font_size_px),
            line_height_px: line_height_style.map(line_height),
            viewport_width_px,
            viewport_height_px,
            ..Default::default()
        }
    }

    fn computed_style_overrides_presentation_attribute(
        &self,
        _style: &ComputedValues,
        _property: LonghandId,
    ) -> bool {
        false
    }

    /// Return the target available in this pass. The host tracks changes to
    /// resource availability and supplies a fresh view when it invalidates layout.
    fn resolve_reference(
        &self,
        _consumer: Self::NodeId,
        _reference: SvgReference<'_>,
    ) -> Option<Self::NodeId> {
        None
    }

    /// Observe the references read by one scene node, including its transitive
    /// resource lookups. A nested observation belongs to a separately reusable node.
    fn observe_references<T>(
        &self,
        solve: impl FnOnce() -> T,
    ) -> (T, Option<SvgReferenceDependencies<Self::NodeId>>) {
        (solve(), None)
    }

    fn use_instance(&self, _use_element: Self::NodeId) -> Option<SvgUseInstance<Self::NodeId>> {
        None
    }

    fn hit_target(&self, node: Self::NodeId) -> Option<Self::NodeId> {
        Some(node)
    }

    fn languages(&self, _node: Self::NodeId) -> Cow<'_, [String]> {
        Cow::Borrowed(&[])
    }

    fn image(&self, _node: Self::NodeId) -> Option<LayoutImageResource> {
        None
    }

    fn image_intrinsic_size(&self, node: Self::NodeId) -> Option<(f32, f32)> {
        let image = self.image(node)?;
        Some((image.intrinsic_width, image.intrinsic_height))
    }

    fn foreign_object(
        &self,
        _node: Self::NodeId,
        _size: LayoutSize,
        _clips_overflow: bool,
        _services: &mut DocumentLayoutServices,
    ) -> Option<SvgForeignObjectLayout<Self::NodeId>> {
        None
    }

    fn max_tree_depth(&self) -> usize {
        128
    }
}

pub enum SvgReference<'a> {
    Href(&'a str),
    Computed {
        style: &'a ComputedValues,
        property: LonghandId,
        url: &'a ComputedUrl,
    },
}

pub struct SvgUseInstance<N> {
    /// The instance subtree supplied by the source, with inherited style.
    pub root: N,
    pub target: N,
}

/// CSS layout in the foreignObject's local viewport.
pub struct SvgForeignObjectLayout<N> {
    pub tree: Box<FrozenLayoutTree<N>>,
    pub snapshot: Arc<PaintSnapshot>,
    pub descendants: Vec<N>,
}

/// Typed element access within the solver. Reads continue borrowing the source.
pub(super) struct SvgElement<'a, S: SvgLayoutSource> {
    source: &'a S,
    node: S::NodeId,
    descriptor: &'static SvgElementDescriptor,
}

impl<'a, S: SvgLayoutSource> SvgElement<'a, S> {
    pub(super) fn new(source: &'a S, node: S::NodeId) -> Option<Self> {
        Some(Self {
            source,
            node,
            descriptor: source.descriptor(node)?,
        })
    }

    pub(super) fn handle(&self) -> S::NodeId {
        self.node
    }

    pub(super) fn descriptor(&self) -> &'static SvgElementDescriptor {
        self.descriptor
    }

    pub(super) fn attribute(&self, name: &str) -> Option<&'a str> {
        self.source.attribute(self.node, "", name)
    }

    pub(super) fn raw_attribute(&self, property: SvgPropertyId) -> Option<&'a str> {
        let name = self.descriptor.attribute(property)?.name();
        self.source
            .attribute(self.node, name.namespace, name.local_name)
    }

    pub(super) fn base_value(&self, property: SvgPropertyId) -> Option<SvgAttributeState> {
        self.source.property(self.node, property)
    }

    pub(super) fn href(&self) -> Option<&'a str> {
        if !self
            .descriptor
            .capabilities
            .contains(SvgCapabilities::URI_REFERENCE)
        {
            return None;
        }
        self.raw_attribute(SvgPropertyId::Href)
            .or_else(|| self.raw_attribute(SvgPropertyId::XlinkHref))
    }

    pub(super) fn path_length(&self) -> Option<f64> {
        match self.base_value(SvgPropertyId::PathLength)? {
            SvgAttributeState::Valid(SvgValue::Number(value))
                if value.is_finite() && value >= 0.0 =>
            {
                Some(value)
            }
            _ => None,
        }
    }
}
