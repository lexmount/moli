use crate::dom::native::Element;
use crate::native_bridge::document::XHTML_NS;
pub(super) fn is_collapsible_space(unit: u16) -> bool {
    matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20)
}

pub(super) fn is_replaced_element(element: &Element) -> bool {
    element.namespace() == XHTML_NS
        && matches!(
            element.local_name(),
            "img"
                | "input"
                | "textarea"
                | "select"
                | "iframe"
                | "object"
                | "embed"
                | "canvas"
                | "audio"
                | "video"
        )
}
