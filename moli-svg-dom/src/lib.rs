//! Native document adapters for SVG layout.

mod inert_document;
mod inert_style;
mod native_source;
mod style_values;
mod use_tree;

use std::{borrow::Cow, sync::LazyLock};

pub use native_source::{
    native_svg_hit_target, native_svg_reference_target, native_svg_text, native_svg_use_instance,
    svg_id_target,
};

pub fn default_svg_languages() -> Cow<'static, [String]> {
    static LANGUAGES: LazyLock<Vec<String>> = LazyLock::new(|| {
        moli_browser_profile::parse_accept_language(moli_browser_profile::DEFAULT_ACCEPT_LANGUAGE)
    });
    Cow::Borrowed(LANGUAGES.as_slice())
}

pub use inert_document::{SvgImageDocument, SvgImageDocumentError};
pub use style_values::{overrides_presentation_attribute, specified_svg_url_is_local};
pub use use_tree::{
    SvgUseDependency, SvgUseResolver, local_reference_target, reconcile_svg_use_reference,
};
