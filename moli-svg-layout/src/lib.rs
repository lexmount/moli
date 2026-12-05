//! Shared native SVG layout for live pages and inert image documents.

mod clip;
mod filter;
mod geometry;
mod gradient;
mod image;
mod inert_document;
mod inert_style;
mod marker;
mod mask;
mod path;
mod pattern;
mod scene;
mod style_values;
mod text;
mod use_tree;

use std::{borrow::Cow, sync::LazyLock};

use moli_css_parse::CssNumericContext;
use moli_dom::native::{DomHost, NativeNodeId};
use moli_layout::{
    DocumentLayoutServices, FrozenLayoutTree, LayoutImageResource,
    svg::{SvgSceneNode, SvgViewport},
};
use moli_svg::SvgLengthUnit;
use style::{
    properties::{ComputedValues, LonghandId},
    servo_arc::Arc,
};

pub use geometry::{
    SvgUsePlacement, svg_geometry_for_viewport, svg_nested_viewport,
    svg_use_instance_for_native_layout, svg_use_placement, svg_viewport_mapping,
};
pub use image::svg_image_positioning_rect;
pub use scene::{clips_svg_overflow, collect_svg_input, svg_switch_child};
pub use text::{SvgTextGeometry, prepare_svg_text_geometry, svg_text_character_count};

/// The document-specific inputs to SVG geometry and paint. Implementations
/// read one consistent DOM and computed style world for the layout call.
pub trait SvgLayoutSource<'dom> {
    fn dom_host(&self) -> &'dom DomHost;
    fn svg_computed_values(&self, element: NativeNodeId) -> Option<Arc<ComputedValues>>;
    fn css_viewport(&self) -> (Option<f64>, Option<f64>);
    fn length_context(&self, element: NativeNodeId, unit: SvgLengthUnit) -> CssNumericContext {
        use style::values::computed::font::LineHeight;

        let dom = self.dom_host();
        let computed = self.svg_computed_values(element);
        let root = dom
            .owner_document_handle(element)
            .and_then(|document| dom.document_element_handle_for_document(document))
            .and_then(|root| self.svg_computed_values(root));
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
        style: &ComputedValues,
        property: LonghandId,
    ) -> bool;
    fn specified_svg_url_is_local(
        &self,
        style: &ComputedValues,
        property: LonghandId,
        url: &url::Url,
    ) -> Option<bool>;

    fn languages(&self, _element: NativeNodeId) -> Cow<'_, [String]> {
        default_svg_languages()
    }

    fn image(&self, element: NativeNodeId) -> Option<LayoutImageResource>;

    fn foreign_object(
        &self,
        element: NativeNodeId,
        style: &ComputedValues,
        viewport: SvgViewport,
        services: &mut DocumentLayoutServices,
        element_index: usize,
        elements: &mut Vec<NativeNodeId>,
    ) -> Option<SvgForeignObjectLayout>;

    fn max_tree_depth(&self) -> usize {
        128
    }
}

pub struct SvgForeignObjectLayout {
    pub node: SvgSceneNode,
    pub subtree: Option<Box<FrozenLayoutTree<NativeNodeId>>>,
}

pub fn default_svg_languages() -> Cow<'static, [String]> {
    static LANGUAGES: LazyLock<Vec<String>> = LazyLock::new(|| {
        moli_browser_profile::parse_accept_language(moli_browser_profile::DEFAULT_ACCEPT_LANGUAGE)
    });
    Cow::Borrowed(LANGUAGES.as_slice())
}

pub use inert_document::{SvgImageDocument, SvgImageDocumentError};
pub use style_values::{overrides_presentation_attribute, specified_svg_url_is_local};
pub use use_tree::{local_reference_target, reconcile_svg_use_reference};
