use crate::parse::{mime_essence, mime_parameter};

pub fn is_html_document_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| mime == "text/html")
}

pub fn is_dom_parser_xml_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| {
        matches!(
            mime.as_str(),
            "text/xml" | "application/xml" | "application/xhtml+xml" | "image/svg+xml"
        )
    })
}

/// XML navigation responses, including registered and custom `+xml` subtypes.
/// DOMParser's Web API accepts a narrower, separately classified set of types.
pub fn is_xml_document_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| {
        matches!(mime.as_str(), "text/xml" | "application/xml") || mime.ends_with("+xml")
    })
}

pub fn is_javascript_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_javascript_mime_essence(&mime))
}

pub fn is_javascript_mime_essence(input: &str) -> bool {
    matches!(
        input,
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

pub fn is_css_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| mime == "text/css")
}

pub fn is_text_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_text_mime_essence(&mime))
}

pub fn is_text_mime_essence(input: &str) -> bool {
    input.starts_with("text/")
}

/// Navigation responses rendered as literal text rather than HTML or XML.
/// This also includes JSON and JavaScript resources opened as documents.
pub fn is_text_document_mime(input: &str) -> bool {
    !is_html_document_mime(input)
        && !is_xml_document_mime(input)
        && (is_text_mime(input) || is_json_mime(input) || is_javascript_mime(input))
}

/// Whether a `style` element's raw `type` attribute selects classic CSS.
///
/// HTML's update-a-style-block algorithm compares the untrimmed attribute
/// value directly; unlike a MIME type hint, parameters and surrounding ASCII
/// whitespace are not accepted.
pub fn is_css_style_element_type_attribute(value: Option<&str>) -> bool {
    value.is_none_or(|value| value.is_empty() || value.eq_ignore_ascii_case("text/css"))
}

/// Whether a stylesheet link or processing-instruction MIME hint selects CSS.
pub fn is_css_stylesheet_type_hint(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return true;
    };
    let value = value.trim();
    value.is_empty() || is_css_mime(value)
}

pub fn is_image_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_image_mime_essence(&mime))
}

pub fn is_image_mime_essence(input: &str) -> bool {
    input.starts_with("image/")
}

pub fn is_png_image_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_png_image_mime_essence(&mime))
}

pub fn is_png_image_mime_essence(input: &str) -> bool {
    input == "image/png"
}

pub fn is_svg_image_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_svg_image_mime_essence(&mime))
}

pub fn is_svg_image_mime_essence(input: &str) -> bool {
    input == "image/svg+xml"
}

pub fn is_audio_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_audio_mime_essence(&mime))
}

pub fn is_audio_mime_essence(input: &str) -> bool {
    input.starts_with("audio/")
}

pub fn is_video_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_video_mime_essence(&mime))
}

pub fn is_video_mime_essence(input: &str) -> bool {
    input.starts_with("video/")
}

pub fn is_font_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_font_mime_essence(&mime))
}

pub fn is_font_mime_essence(input: &str) -> bool {
    input.starts_with("font/")
        || matches!(
            input,
            "application/font-cff"
                | "application/font-otf"
                | "application/font-sfnt"
                | "application/font-ttf"
                | "application/font-woff"
                | "application/vnd.ms-fontobject"
                | "application/vnd.ms-opentype"
        )
}

pub fn is_form_urlencoded_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| mime == "application/x-www-form-urlencoded")
}

pub fn is_multipart_form_data_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| mime == "multipart/form-data")
}

pub fn multipart_form_data_boundary(input: &str) -> Option<String> {
    is_multipart_form_data_mime(input)
        .then(|| mime_parameter(input, "boundary"))
        .flatten()
}

/// The JSON MIME type group shared by JSON modules and documents.
pub fn is_json_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_json_mime_essence(&mime))
}

pub fn is_json_mime_essence(input: &str) -> bool {
    matches!(input, "application/json" | "text/json") || input.ends_with("+json")
}

pub fn is_webassembly_mime(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| mime == "application/wasm")
}

pub(crate) fn is_office_document_mime_essence(input: &str) -> bool {
    matches!(
        input,
        "application/msexcel"
            | "application/mspowerpoint"
            | "application/msword"
            | "application/msword-template"
            | "application/vnd.ms-excel"
            | "application/vnd.ms-excel.addin.macroenabled.12"
            | "application/vnd.ms-excel.sheet.binary.macroenabled.12"
            | "application/vnd.ms-excel.sheet.macroenabled.12"
            | "application/vnd.ms-excel.template.macroenabled.12"
            | "application/vnd.ms-powerpoint"
            | "application/vnd.ms-powerpoint.addin.macroenabled.12"
            | "application/vnd.ms-powerpoint.presentation.macroenabled.12"
            | "application/vnd.ms-powerpoint.slideshow.macroenabled.12"
            | "application/vnd.ms-powerpoint.template.macroenabled.12"
            | "application/vnd.ms-word"
            | "application/vnd.ms-word.document.12"
            | "application/vnd.ms-word.document.macroenabled.12"
            | "application/vnd.ms-word.template.macroenabled.12"
            | "application/vnd.msword"
            | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            | "application/vnd.openxmlformats-officedocument.presentationml.slideshow"
            | "application/vnd.openxmlformats-officedocument.presentationml.template"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.template"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.template"
            | "application/vnd.presentation-openxml"
            | "application/vnd.presentation-openxmlm"
            | "application/vnd.spreadsheet-openxml"
            | "application/vnd.wordprocessing-openxml"
    )
}

/// A format capability, independent of the frame, status and disposition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentMime {
    Source,
    Image,
    UnsupportedImage,
    Media,
    Pdf,
    Binary,
    Other,
}

impl DocumentMime {
    pub fn is_binary_image(self) -> bool {
        matches!(self, Self::Image | Self::UnsupportedImage)
    }

    pub fn supports_inline_document(self) -> bool {
        matches!(self, Self::Source | Self::Image | Self::Media)
    }
}

/// Classify a normalized MIME essence. Only SVG has a document parser among
/// image formats, even if another binary type has an XML suffix.
pub fn document_mime(essence: &str) -> DocumentMime {
    if is_svg_image_mime_essence(essence) {
        DocumentMime::Source
    } else if is_image_mime_essence(essence) {
        if is_inline_media_mime_essence(essence) {
            DocumentMime::Image
        } else {
            DocumentMime::UnsupportedImage
        }
    } else if essence == "application/pdf" {
        DocumentMime::Pdf
    } else if is_inline_media_mime_essence(essence) {
        DocumentMime::Media
    } else if is_binary_document_mime_essence(essence) {
        DocumentMime::Binary
    } else if is_text_mime_essence(essence)
        || is_javascript_mime_essence(essence)
        || is_json_mime_essence(essence)
        || essence == "application/xml"
        || essence.ends_with("+xml")
    {
        DocumentMime::Source
    } else {
        DocumentMime::Other
    }
}

pub fn is_supported_document_mime_type(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| document_mime(&mime).supports_inline_document())
}

/// SVG is a raw image for file extraction but has its own document parser.
/// Other binary media do not become documents just by having a +xml suffix.
pub fn is_binary_navigation_mime_type(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| {
        !matches!(
            document_mime(&mime),
            DocumentMime::Source | DocumentMime::Other
        )
    })
}

pub fn is_binary_document_mime_type(input: &str) -> bool {
    mime_essence(input).is_some_and(|mime| is_binary_document_mime_essence(&mime))
}

fn is_media_mime_essence(mime: &str) -> bool {
    is_audio_mime_essence(mime) || is_image_mime_essence(mime) || is_video_mime_essence(mime)
}

/// Navigation recognizes a finite set of inline formats. A media prefix or
/// an XML suffix alone does not imply that a browser has a viewer.
fn is_inline_media_mime_essence(mime: &str) -> bool {
    use crate::media::{MediaMimeSupport, media_mime_support_essence};

    media_mime_support_essence(mime) != MediaMimeSupport::Unsupported
        || matches!(
            mime,
            "image/apng"
                | "image/avif"
                | "image/bmp"
                | "image/gif"
                | "image/jpeg"
                | "image/jpg"
                | "image/jxl"
                | "image/pjpeg"
                | "image/png"
                | "image/vnd.microsoft.icon"
                | "image/webp"
                | "image/x-icon"
                | "image/x-png"
                | "image/x-xbitmap"
                | "audio/matroska"
                | "audio/mp4"
                | "audio/x-matroska"
                | "audio/x-m4a"
                | "audio/x-mp3"
                | "audio/x-wav"
                | "video/3gpp"
                | "video/matroska"
                | "video/x-m4v"
                | "video/x-matroska"
        )
}

fn is_binary_document_mime_essence(mime: &str) -> bool {
    is_media_mime_essence(mime)
        || is_font_mime_essence(mime)
        || is_office_document_mime_essence(mime)
        || matches!(
            mime,
            "application/gzip"
                | "application/octet-stream"
                | "application/pdf"
                | "application/vnd.ms-fontobject"
                | "application/x-7z-compressed"
                | "application/x-bzip2"
                | "application/x-gzip"
                | "application/x-rar-compressed"
                | "application/x-tar"
                | "application/zip"
                | "application/wasm"
        )
}
