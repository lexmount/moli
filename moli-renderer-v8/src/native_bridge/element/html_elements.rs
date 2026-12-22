use crate::document_runtime::DomHandle;
use crate::dom::forms::parse_html_integer_prefix;

use super::PageScriptHost;

mod lists;
mod marquee;
mod misc;
mod table;
mod track;

pub(super) use self::lists::*;
pub(super) use self::marquee::*;
pub(super) use self::misc::*;
pub(super) use self::table::*;
pub(super) use self::track::*;

pub(super) fn parse_i32_attribute_or(
    runtime: &PageScriptHost,
    handle: DomHandle,
    name: &str,
    default: i32,
) -> i32 {
    runtime
        .dom_host()
        .dom()
        .element(handle)
        .and_then(|element| element.attribute(name))
        .and_then(parse_html_integer_prefix)
        .unwrap_or(default)
}
