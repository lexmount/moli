use crate::{css_style::CssInlineStyleDeclarationState, document_runtime::DomHandle};
use style::stylesheets::UrlExtraData;

use super::super::super::super::PageScriptHost;

mod cssom_mutation;

pub(in crate::native_bridge::element::styles) use cssom_mutation::{
    replace_inline_style_block, set_inline_style_css_text, set_inline_style_property,
};
