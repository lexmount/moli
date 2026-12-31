use moli_encoding::DocumentStreamingDecoder;
use moli_encoding_detector::detect_legacy_html_encoding;
use moli_web_mime::{
    is_binary_navigation_mime_type, is_json_mime, is_text_document_mime, is_xml_document_mime,
};
use url::Url;

pub(crate) fn new_document_response_decoder(
    headers: &[(String, Vec<u8>)],
    content_type: Option<&str>,
    final_url: &Url,
    inherited_encoding: Option<&str>,
) -> DocumentStreamingDecoder {
    if let Some(mime) = content_type.filter(|mime| is_text_document_mime(mime)) {
        DocumentStreamingDecoder::new_text_document(
            headers,
            final_url.as_str(),
            detect_legacy_html_encoding,
            is_json_mime(mime),
            inherited_encoding,
        )
    } else if content_type.is_some_and(is_xml_document_mime) {
        DocumentStreamingDecoder::new_xml_document(headers)
    } else if inherited_encoding.is_some() {
        DocumentStreamingDecoder::new_with_fallback(headers, inherited_encoding)
    } else {
        DocumentStreamingDecoder::new_with_legacy_encoding_detector(
            headers,
            final_url.as_str(),
            detect_legacy_html_encoding,
        )
    }
}

pub(crate) fn decode_document_response(
    bytes: &[u8],
    headers: &[(String, Vec<u8>)],
    content_type: Option<&str>,
    final_url: &Url,
    inherited_encoding: Option<&str>,
) -> (String, &'static str) {
    let document =
        DecodedDocument::decode(bytes, headers, content_type, final_url, inherited_encoding);
    let encoding = document.encoding;
    (document.into_parser_input(), encoding)
}

/// DevTools needs the decoded response even when a fatal XML decoding error
/// prevents the parser and preload scanner from consuming that source.
pub(crate) struct DecodedDocument {
    pub(crate) source: String,
    pub(crate) encoding: &'static str,
    xml_decode_error: bool,
}

impl DecodedDocument {
    const XML_ERROR: &str = "<parsererror xmlns='http://www.w3.org/1999/xhtml'>\
                             Invalid byte sequence in the XML document.</parsererror>";

    pub(crate) fn decode(
        bytes: &[u8],
        headers: &[(String, Vec<u8>)],
        content_type: Option<&str>,
        final_url: &Url,
        inherited_encoding: Option<&str>,
    ) -> Self {
        if content_type.is_some_and(is_binary_navigation_mime_type) {
            // Binary navigation bodies stay in the response. A child document must
            // never feed these bytes to the markup parser.
            return Self {
                source: String::new(),
                encoding: "UTF-8",
                xml_decode_error: false,
            };
        }
        let mut decoder =
            new_document_response_decoder(headers, content_type, final_url, inherited_encoding);
        let source = decode_document_source(&mut decoder, bytes);
        Self {
            source,
            encoding: decoder.document_encoding_name(),
            xml_decode_error: decoder.had_errors()
                && content_type.is_some_and(is_xml_document_mime),
        }
    }

    pub(crate) fn parser_input(&self) -> &str {
        if self.xml_decode_error {
            Self::XML_ERROR
        } else {
            &self.source
        }
    }

    pub(crate) fn into_parser_input(self) -> String {
        if self.xml_decode_error {
            Self::XML_ERROR.to_owned()
        } else {
            self.source
        }
    }
}

/// Return the decoded source before XML parse errors replace the document.
pub(crate) fn decode_document_source(
    decoder: &mut DocumentStreamingDecoder,
    bytes: &[u8],
) -> String {
    let mut text = decoder.push(bytes).concat();
    if let Some(tail) = decoder.finish() {
        text.push_str(&tail);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_navigation_responses_have_no_markup_source() {
        let url = Url::parse("https://example.test/document").unwrap();
        for mime in ["image/png", "audio/wav", "video/webm"] {
            let (decoded, _) = decode_document_response(b"raw bytes", &[], Some(mime), &url, None);
            assert!(decoded.is_empty(), "{mime}");
        }
    }

    #[test]
    fn xml_responses_ignore_html_meta_encoding_declarations() {
        for mime in [
            "application/xml",
            "text/xml",
            "application/atom+xml",
            "text/example+xml",
            "application/xhtml+xml",
        ] {
            let headers = [("Content-Type".to_owned(), mime.as_bytes().to_vec())];
            for declaration in ["", "<?xml version='1.0' encoding='UTF-8'?>"] {
                let source = format!(
                    "{declaration}<html xmlns='http://www.w3.org/1999/xhtml'>\
                     <head><meta charset='windows-1252'/></head><body>café</body></html>"
                );
                let (decoded, encoding) = decode_document_response(
                    source.as_bytes(),
                    &headers,
                    Some(mime),
                    &Url::parse("https://example.test/document").unwrap(),
                    Some("GBK"),
                );
                assert_eq!(decoded, source, "{mime}: {declaration}");
                assert_eq!(encoding, "UTF-8", "{mime}: {declaration}");
            }
        }
    }

    #[test]
    fn json_and_xml_responses_keep_utf8_defaults_with_a_legacy_parent() {
        for (mime, source) in [
            ("application/json", "{\"text\":\"吴姓\"}"),
            ("Text/JSON", "{\"text\":\"吴姓\"}"),
            ("application/problem+json", "{\"text\":\"吴姓\"}"),
            ("application/atom+xml", "<feed>吴姓</feed>"),
            ("application/rss+xml", "<feed>吴姓</feed>"),
            ("text/example+xml", "<feed>吴姓</feed>"),
        ] {
            let headers = [("Content-Type".to_owned(), mime.as_bytes().to_vec())];
            let (decoded, encoding) = decode_document_response(
                source.as_bytes(),
                &headers,
                Some(mime),
                &Url::parse("https://example.test/document").unwrap(),
                Some("GBK"),
            );
            assert_eq!(decoded, source, "{mime}");
            assert_eq!(encoding, "UTF-8", "{mime}");
        }
    }

    #[test]
    fn xml_decode_errors_replace_only_the_parser_input() {
        let url = Url::parse("https://example.test/document").unwrap();
        let mime = Some("application/xml");
        let source = "<root>\u{fffd}</root>";
        let bytes = b"<root>\xff</root>";
        let document = DecodedDocument::decode(bytes, &[], mime, &url, None);
        assert_eq!(document.encoding, "UTF-8");
        assert_eq!(document.source, source);
        assert!(document.parser_input().starts_with("<parsererror "));
        let (decoded, _) = decode_document_response(bytes, &[], mime, &url, None);
        assert_eq!(decoded, document.parser_input());

        // An actual U+FFFD in valid UTF-8 must still reach the XML parser.
        let (decoded, _) = decode_document_response(source.as_bytes(), &[], mime, &url, None);
        assert_eq!(decoded, source);
    }
}
