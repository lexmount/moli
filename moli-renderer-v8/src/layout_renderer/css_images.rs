//! Finds CSS images from the computed styles, before a layout needs them.

use indexmap::IndexMap;
use moli_layout::{
    LayoutCssImageReference, LayoutNamespace, computed_css_image_urls,
    html_display_contents_is_none,
};
use style::{
    properties::ComputedValues, selector_parser::PseudoElement, values::computed::Content,
};

use super::layout_style_read_scope;
use crate::{
    document_runtime::DomHandle,
    dom::native::Node,
    dom_presentation::{flat_children, is_details_content_child, suppresses_noscript_box},
    native_bridge::PageScriptHost,
    style_engine::hides_contents,
};

/// The images of all rendered elements, each URL once. The styles stay in the
/// style world, so the next layout does not compute them again.
pub(crate) fn rendered_css_images(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Vec<LayoutCssImageReference<DomHandle>> {
    let host = runtime.dom_host();
    let Some(root) = host.dom().document_element_handle_for_document(document) else {
        return Vec::new();
    };
    let is_scripting_enabled = runtime.document_scripting_enabled(document);
    let viewport = runtime.layout_viewport_for_document(document);
    let mut observation = layout_style_read_scope(runtime, document, viewport, None);

    let mut images = IndexMap::new();
    observation.with_resolution_pass(document, |pass| {
        let mut remaining = vec![root];
        while let Some(element) = remaining.pop() {
            if suppresses_noscript_box(host, element, is_scripting_enabled) {
                continue;
            }
            let Some(styles) = pass.element_styles(element) else {
                continue;
            };
            let (primary, before, after) = styles.into_element_computed_values();
            if suppresses_box(host.node(element), &primary) {
                continue;
            }

            let mut note_images = |style: &ComputedValues| {
                for (purpose, url) in computed_css_image_urls(style) {
                    if !images.contains_key(url) {
                        images.insert(url.to_owned(), (element, purpose));
                    }
                }
            };
            note_images(&primary);
            if hides_contents(&primary) {
                continue;
            }
            for pseudo in [before, after].into_iter().flatten() {
                if is_rendered_pseudo(&pseudo) {
                    note_images(&pseudo);
                }
            }

            let hides_details_content = host.is_html_element_named(element, "details")
                && pass
                    .pseudo_style(element, &PseudoElement::DetailsContent)
                    .is_some_and(|content| {
                        content.clone_display().is_none() || hides_contents(&content)
                    });
            remaining.extend(
                flat_children(host, root, element)
                    .into_iter()
                    .rev()
                    .filter(|child| host.node(*child).is_some_and(Node::is_element))
                    .filter(|child| {
                        !hides_details_content || !is_details_content_child(host, element, *child)
                    }),
            );
        }
    });

    images
        .into_iter()
        .map(
            |(resolved_url, (source, purpose))| LayoutCssImageReference {
                purpose,
                source,
                resolved_url,
            },
        )
        .collect()
}

/// Whether the used `display` is `none`, which `contents` means for `img`,
/// `select` and similar elements.
fn suppresses_box(element: Option<&Node>, style: &ComputedValues) -> bool {
    let display = style.clone_display();

    display.is_none()
        || (display.is_contents()
            && element.and_then(Node::as_element).is_some_and(|element| {
                element.namespace() == LayoutNamespace::HTML_URI
                    && html_display_contents_is_none(element.local_name())
            }))
}

fn is_rendered_pseudo(style: &ComputedValues) -> bool {
    !style.clone_display().is_none() && matches!(style.get_counters().content, Content::Items(_))
}
