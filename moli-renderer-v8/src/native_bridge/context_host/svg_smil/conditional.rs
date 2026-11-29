use super::{DomHandle, DomHost, SVG_NS, is_animation_element};
use moli_svg::{required_extension_tokens, system_language_tokens};

pub(super) fn is_switch(dom: &DomHost, handle: DomHandle) -> bool {
    dom.node(handle)
        .is_some_and(|node| node.namespace() == Some(SVG_NS) && node.local_name() == Some("switch"))
}

pub(super) fn supports_conditional_processing(dom: &DomHost, handle: DomHandle) -> bool {
    is_animation_element(dom, handle)
        || dom.node(handle).is_some_and(|node| {
            node.namespace() == Some(SVG_NS)
                && matches!(
                    node.local_name(),
                    Some(
                        "a" | "circle"
                            | "defs"
                            | "ellipse"
                            | "foreignObject"
                            | "g"
                            | "image"
                            | "line"
                            | "path"
                            | "polygon"
                            | "polyline"
                            | "rect"
                            | "svg"
                            | "switch"
                            | "symbol"
                            | "text"
                            | "textPath"
                            | "tspan"
                            | "use"
                    )
                )
        })
}

pub(super) fn passes(dom: &DomHost, handle: DomHandle, languages: &[String]) -> bool {
    !supports_conditional_processing(dom, handle) || rank(dom, handle, languages).is_some()
}

pub(super) fn selected_switch_child(
    dom: &DomHost,
    handle: DomHandle,
    languages: &[String],
) -> Option<DomHandle> {
    dom.child_handles(handle)
        .filter(|&child| supports_conditional_processing(dom, child))
        .filter_map(|child| rank(dom, child, languages).map(|rank| (child, rank)))
        .min_by_key(|&(_, rank)| rank)
        .map(|(child, _)| child)
}

// Order by the user's preference list, then prefer an exact language match.
// A child without a language condition is the fallback after all matches.
fn rank(dom: &DomHost, handle: DomHandle, languages: &[String]) -> Option<(usize, bool)> {
    let element = dom.element(handle)?;
    if let Some(extensions) = element.attribute_ns("", "requiredExtensions") {
        let mut tokens = required_extension_tokens(extensions).peekable();
        if tokens.peek().is_none()
            || !tokens.all(|token| {
                matches!(
                    token,
                    "http://www.w3.org/1999/xhtml" | "http://www.w3.org/1998/Math/MathML"
                )
            })
        {
            return None;
        }
    }
    let Some(value) = element.attribute_ns("", "systemLanguage") else {
        return Some((usize::MAX, false));
    };
    for (preference, language) in languages.iter().enumerate() {
        if language.is_empty() {
            continue;
        }
        let mut prefix_match = false;
        for tag in system_language_tokens(value) {
            if tag.eq_ignore_ascii_case(language) {
                return Some((preference, false));
            }
            if tag.as_bytes().get(language.len()) == Some(&b'-')
                && tag
                    .get(..language.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(language))
            {
                prefix_match = true;
            }
        }
        if prefix_match {
            return Some((preference, true));
        }
    }
    None
}
