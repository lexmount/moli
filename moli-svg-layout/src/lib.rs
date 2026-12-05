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
    DocumentLayoutServices, LayoutImageResource,
    svg::{SvgSceneNode, SvgViewport},
};
use moli_svg::SvgLengthUnit;
use style::{
    properties::{ComputedValues, LonghandId},
    servo_arc::Arc,
};

pub use geometry::{
    svg_geometry_for_viewport, svg_nested_viewport, svg_use_instance_for_native_layout,
    svg_use_viewport, svg_viewport_mapping,
};
pub use image::svg_image_positioning_rect;
pub use scene::{clips_svg_overflow, collect_svg_input};
pub use text::{SvgTextGeometry, prepare_svg_text_geometry};

/// The document-specific inputs to SVG geometry and paint. Implementations
/// read one consistent DOM and computed style world for the layout call.
pub trait SvgLayoutSource<'dom> {
    fn dom_host(&self) -> &'dom DomHost;
    fn svg_computed_values(&self, element: NativeNodeId) -> Option<Arc<ComputedValues>>;
    fn css_viewport(&self) -> (Option<f64>, Option<f64>);
    fn length_context(&self, element: NativeNodeId, unit: SvgLengthUnit) -> CssNumericContext;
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
    ) -> Option<SvgSceneNode>;

    fn max_tree_depth(&self) -> usize {
        128
    }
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
