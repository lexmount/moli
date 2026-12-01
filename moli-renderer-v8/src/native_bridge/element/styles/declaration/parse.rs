use crate::{
    css_style::{CssInlineStyleDeclarationState, CssStyleEntry as StyleEntry},
    document_runtime::DomHandle,
};
use style::stylesheets::UrlExtraData;

use super::super::super::super::PageScriptHost;

mod cssom_mutation;
mod entry_conversion;

pub(crate) use cssom_mutation::commit_animation_style_declarations;

pub(in crate::native_bridge::element::styles) use cssom_mutation::{
    set_inline_style_css_text, set_inline_style_property,
};
pub(super) use entry_conversion::style_entries;
