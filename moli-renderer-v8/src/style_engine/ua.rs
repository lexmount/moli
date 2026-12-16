// SPDX-License-Identifier: MIT OR Apache-2.0

/// Moli's built-in HTML user-agent stylesheet.
///
/// Keep source provenance and engine-specific adaptations next to the CSS so
/// UA behavior can be audited without growing the retained-style owner.
const HTML_STYLESHEET: &str = moli_css_parse::BROWSER_UA_STYLESHEET;

// The viewer belongs to the browser. The image response's CSP still governs
// author styles, including any subsequently added to the generated document.
const IMAGE_DOCUMENT_STYLESHEET: &str = r#"
    body {
        margin: 0;
        background: #222;
        display: flex;
        align-items: center;
        justify-content: center;
        height: 100vh;
    }
    body > img {
        display: block;
        max-width: 100%;
        max-height: 100vh;
    }
"#;

pub(super) fn stylesheets(content_type: Option<&str>) -> impl Iterator<Item = &'static str> {
    let image_document = content_type.is_some_and(|mime| {
        moli_web_mime::is_image_mime_essence(mime) && !moli_web_mime::is_xml_document_mime(mime)
    });
    std::iter::once(HTML_STYLESHEET).chain(image_document.then_some(IMAGE_DOCUMENT_STYLESHEET))
}
