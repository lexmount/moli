use encoding_rs::{CoderResult, Decoder, Encoding};
use moli_charset_parser::{HtmlMetaCharsetParser, HtmlMetaCharsetScanResult};

use crate::encoding_for_label;
use moli_web_mime::{MimeType, extract_response_mime_type};

const DEFAULT_HTML_DOCUMENT_ENCODING: &str = "windows-1252";
const UTF16LE_XML_PREFIX: &[u8; 6] = b"<\0?\0x\0";
const UTF16BE_XML_PREFIX: &[u8; 6] = b"\0<\0?\0x";

/// Stateless hook for optional, heuristic detection of legacy document
/// encodings. Deterministic BOM, transport and in-document declarations are
/// resolved before this hook is called.
pub type LegacyEncodingDetector =
    fn(bytes: &[u8], url_hint: Option<&str>) -> Option<&'static Encoding>;

pub fn decode_html_document(bytes: &[u8], headers: &[(String, Vec<u8>)]) -> (String, &'static str) {
    decode_html_document_with_fallback(bytes, headers, None)
}

pub fn decode_html_document_with_fallback(
    bytes: &[u8],
    headers: &[(String, Vec<u8>)],
    fallback_encoding: Option<&str>,
) -> (String, &'static str) {
    let mut decoder = DocumentStreamingDecoder::new_with_fallback(headers, fallback_encoding);
    let mut output = String::new();
    for chunk in decoder.push(bytes) {
        output.push_str(&chunk);
    }
    if let Some(chunk) = decoder.finish() {
        output.push_str(&chunk);
    }
    let encoding = decoder
        .selected_encoding_name()
        .unwrap_or(DEFAULT_HTML_DOCUMENT_ENCODING);
    (output, encoding)
}

#[derive(Clone, Copy)]
enum DocumentDeclarationPolicy {
    Html,
    Xml,
    Text,
}

/// Streaming decoder for HTML, XML, and text document responses.
///
/// [`Self::new`] uses HTML declaration rules. XML and text responses use
/// [`Self::new_xml_document`] and [`Self::new_text_document`] respectively.
pub struct DocumentStreamingDecoder {
    transport_encoding: Option<&'static Encoding>,
    fallback_encoding: &'static Encoding,
    sniff_buffer: Vec<u8>,
    emitted_sniff_len: usize,
    meta_prescan_fed_len: usize,
    meta_charset_parser: HtmlMetaCharsetParser,
    legacy_encoding_detector: Option<LegacyEncodingDetector>,
    url_hint: Option<String>,
    decoder: Option<Decoder>,
    selected_encoding: Option<&'static Encoding>,
    declaration_policy: DocumentDeclarationPolicy,
    had_errors: bool,
}

impl DocumentStreamingDecoder {
    /// Use the loader's selected record, even when interception later changed
    /// the exposed headers. A URL-derived type supplies no transport charset.
    pub fn from_document_mime(
        mime: Option<&MimeType>,
        content_type: Option<&str>,
        url_hint: &str,
        detector: LegacyEncodingDetector,
        inherited_encoding: Option<&str>,
    ) -> Self {
        if let Some(content_type) = content_type.filter(|s| moli_web_mime::is_text_document_mime(s))
        {
            Self::text(
                mime,
                url_hint,
                detector,
                moli_web_mime::is_json_mime(content_type),
                inherited_encoding,
            )
        } else if content_type.is_some_and(moli_web_mime::is_xml_document_mime) {
            Self::xml(mime)
        } else {
            Self::new_with_options(
                mime,
                inherited_encoding,
                inherited_encoding.is_none().then_some(url_hint),
                inherited_encoding.is_none().then_some(detector),
                DocumentDeclarationPolicy::Html,
            )
        }
    }

    pub fn new_text_document(
        headers: &[(String, Vec<u8>)],
        url_hint: &str,
        detector: LegacyEncodingDetector,
        json: bool,
        inherited_encoding: Option<&str>,
    ) -> Self {
        Self::text(
            extract_response_mime_type(headers).as_ref(),
            url_hint,
            detector,
            json,
            inherited_encoding,
        )
    }

    /// JSON uses UTF-8 regardless of charset (RFC 8259, sections 8.1 and 11).
    fn text(
        mime: Option<&MimeType>,
        url_hint: &str,
        detector: LegacyEncodingDetector,
        json: bool,
        inherited_encoding: Option<&str>,
    ) -> Self {
        if json {
            let mut decoder =
                Self::new_with_options(None, None, None, None, DocumentDeclarationPolicy::Text);
            decoder.start_decoder(encoding_rs::UTF_8, false);
            return decoder;
        }

        let inherited_encoding =
            inherited_encoding.filter(|label| encoding_for_label(label).is_some());
        Self::new_with_options(
            mime,
            inherited_encoding,
            Some(url_hint),
            inherited_encoding.is_none().then_some(detector),
            DocumentDeclarationPolicy::Text,
        )
    }

    /// Decode XML using BOMs, transport charsets, and its initial declaration.
    /// HTML meta elements never select an encoding; undeclared XML uses UTF-8.
    pub fn new_xml_document(headers: &[(String, Vec<u8>)]) -> Self {
        Self::xml(extract_response_mime_type(headers).as_ref())
    }

    fn xml(mime: Option<&MimeType>) -> Self {
        Self::new_with_options(
            mime,
            Some("UTF-8"),
            None,
            None,
            DocumentDeclarationPolicy::Xml,
        )
    }

    pub fn new(headers: &[(String, Vec<u8>)]) -> Self {
        Self::new_with_options(
            extract_response_mime_type(headers).as_ref(),
            None,
            None,
            None,
            DocumentDeclarationPolicy::Html,
        )
    }

    pub fn new_with_legacy_encoding_detector(
        headers: &[(String, Vec<u8>)],
        url_hint: &str,
        detector: LegacyEncodingDetector,
    ) -> Self {
        Self::new_with_options(
            extract_response_mime_type(headers).as_ref(),
            None,
            Some(url_hint),
            Some(detector),
            DocumentDeclarationPolicy::Html,
        )
    }

    pub fn new_with_fallback(
        headers: &[(String, Vec<u8>)],
        fallback_encoding: Option<&str>,
    ) -> Self {
        Self::new_with_options(
            extract_response_mime_type(headers).as_ref(),
            fallback_encoding,
            None,
            None,
            DocumentDeclarationPolicy::Html,
        )
    }

    fn new_with_options(
        mime: Option<&MimeType>,
        fallback_encoding: Option<&str>,
        url_hint: Option<&str>,
        legacy_encoding_detector: Option<LegacyEncodingDetector>,
        declaration_policy: DocumentDeclarationPolicy,
    ) -> Self {
        Self {
            transport_encoding: mime
                .and_then(|mime| mime.parameter("charset").and_then(encoding_for_label)),
            fallback_encoding: fallback_encoding
                .and_then(encoding_for_label)
                .unwrap_or(encoding_rs::WINDOWS_1252),
            sniff_buffer: Vec::new(),
            emitted_sniff_len: 0,
            meta_prescan_fed_len: 0,
            meta_charset_parser: HtmlMetaCharsetParser::new(),
            legacy_encoding_detector,
            url_hint: url_hint.map(str::to_owned),
            decoder: None,
            selected_encoding: None,
            declaration_policy,
            had_errors: false,
        }
    }

    pub fn had_errors(&self) -> bool {
        self.had_errors
    }

    pub fn selected_encoding_name(&self) -> Option<&'static str> {
        self.selected_encoding.map(Encoding::name)
    }

    pub fn document_encoding_name(&self) -> &'static str {
        self.selected_encoding_name()
            .or_else(|| self.transport_encoding.map(Encoding::name))
            .unwrap_or(self.fallback_encoding.name())
    }

    pub fn push(&mut self, data: &[u8]) -> Vec<String> {
        let chunk = self
            .push_decoded(data)
            .unwrap_or_else(|| self.take_safe_ascii_sniff_prefix());
        non_empty_chunk(chunk)
    }

    /// Keep the entire prefix buffered while the encoding is undecided.
    /// Only the incremental document parser needs early ASCII output.
    pub(crate) fn push_decoded(&mut self, data: &[u8]) -> Option<String> {
        if data.is_empty() {
            return Some(String::new());
        }
        if self.decoder.is_some() {
            return Some(self.decode(data, false));
        }

        self.sniff_buffer.extend_from_slice(data);
        let encoding = self.encoding_ready(false)?;
        self.start_decoder(encoding, self.emitted_sniff_len > 0);
        let buffered = std::mem::take(&mut self.sniff_buffer);
        let decode_start = self.emitted_sniff_len.min(buffered.len());
        self.emitted_sniff_len = 0;
        Some(self.decode(&buffered[decode_start..], false))
    }

    pub fn finish(&mut self) -> Option<String> {
        if self.decoder.is_none() {
            let encoding = self
                .encoding_ready(true)
                .unwrap_or(self.transport_encoding.unwrap_or(self.fallback_encoding));
            self.start_decoder(encoding, self.emitted_sniff_len > 0);
            let buffered = std::mem::take(&mut self.sniff_buffer);
            let decode_start = self.emitted_sniff_len.min(buffered.len());
            self.emitted_sniff_len = 0;
            let decoded = self.decode(&buffered[decode_start..], true);
            return (!decoded.is_empty()).then_some(decoded);
        }

        let decoded = self.decode(&[], true);
        (!decoded.is_empty()).then_some(decoded)
    }

    fn encoding_ready(&mut self, finishing: bool) -> Option<&'static Encoding> {
        if let Some(encoding) = encoding_for_document_bom(&self.sniff_buffer) {
            return Some(encoding);
        }
        if !finishing && bytes_could_still_be_bom_prefix(&self.sniff_buffer) {
            return None;
        }
        if let Some(encoding) = self.transport_encoding {
            return Some(encoding);
        }
        match self.declaration_policy {
            DocumentDeclarationPolicy::Html => self.html_encoding_ready(finishing),
            DocumentDeclarationPolicy::Xml => self.xml_encoding_ready(finishing),
            DocumentDeclarationPolicy::Text => {
                if self.legacy_encoding_detector.is_none() {
                    return Some(self.fallback_encoding);
                }
                (finishing || self.sniff_buffer.len() >= 1024).then(|| {
                    self.detected_legacy_content_encoding()
                        .unwrap_or(self.fallback_encoding)
                })
            }
        }
    }

    fn xml_encoding_ready(&self, finishing: bool) -> Option<&'static Encoding> {
        let bytes = &self.sniff_buffer;
        if let Some(encoding) = encoding_for_document_utf16_xml_prefix(bytes) {
            return Some(encoding);
        }
        if !finishing
            && (bytes_could_still_be_utf16_xml_prefix(bytes) || b"<?xml".starts_with(bytes))
        {
            return None;
        }
        // Only an initial XML declaration can select an encoding. In particular,
        // <?xml-stylesheet ...?> is an ordinary processing instruction.
        if bytes.starts_with(b"<?xml") && matches!(bytes.get(5), Some(b' ' | b'\t' | b'\r' | b'\n'))
        {
            let Some(end) = bytes.iter().position(|byte| *byte == b'>') else {
                return finishing.then_some(self.fallback_encoding);
            };
            if bytes[end - 1] == b'?' {
                return Some(
                    encoding_for_document_xml_declaration(&bytes[..=end])
                        .unwrap_or(self.fallback_encoding),
                );
            }
        }
        Some(self.fallback_encoding)
    }

    fn html_encoding_ready(&mut self, finishing: bool) -> Option<&'static Encoding> {
        if let Some(encoding) = encoding_for_document_utf16_xml_prefix(&self.sniff_buffer) {
            return Some(encoding);
        }
        let meta_scan = self.feed_meta_charset_prescan(finishing);
        if let HtmlMetaCharsetScanResult::Found(encoding) = meta_scan {
            return Some(encoding);
        }
        match meta_scan {
            HtmlMetaCharsetScanResult::NotFound => Some(self.encoding_after_prescan()),
            HtmlMetaCharsetScanResult::Pending if finishing => Some(self.encoding_after_prescan()),
            HtmlMetaCharsetScanResult::Pending | HtmlMetaCharsetScanResult::Found(_) => None,
        }
    }

    fn encoding_after_prescan(&self) -> &'static Encoding {
        encoding_for_document_xml_declaration(&self.sniff_buffer)
            .or_else(|| self.detected_legacy_content_encoding())
            .unwrap_or(self.fallback_encoding)
    }

    fn detected_legacy_content_encoding(&self) -> Option<&'static Encoding> {
        self.legacy_encoding_detector
            .and_then(|detector| detector(&self.sniff_buffer, self.url_hint.as_deref()))
    }

    fn feed_meta_charset_prescan(&mut self, finishing: bool) -> HtmlMetaCharsetScanResult {
        let scan = if self.meta_prescan_fed_len < self.sniff_buffer.len() {
            let scan = self
                .meta_charset_parser
                .feed(&self.sniff_buffer[self.meta_prescan_fed_len..]);
            self.meta_prescan_fed_len = self.sniff_buffer.len();
            scan
        } else {
            self.meta_charset_parser.status()
        };
        if finishing && matches!(scan, HtmlMetaCharsetScanResult::Pending) {
            self.meta_charset_parser.finish()
        } else {
            scan
        }
    }

    fn start_decoder(&mut self, encoding: &'static Encoding, stream_prefix_already_emitted: bool) {
        self.selected_encoding = Some(encoding);
        self.decoder = Some(if stream_prefix_already_emitted {
            encoding.new_decoder_without_bom_handling()
        } else {
            encoding.new_decoder_with_bom_removal()
        });
    }

    fn decode(&mut self, bytes: &[u8], last: bool) -> String {
        let mut output = String::new();
        let mut total_read = 0usize;
        loop {
            let input = &bytes[total_read..];
            let reserve = self
                .decoder
                .as_ref()
                .and_then(|decoder| decoder.max_utf8_buffer_length(input.len()))
                .unwrap_or_else(|| input.len().saturating_mul(3).saturating_add(16));
            output.reserve(reserve);
            let (result, read, had_errors) = self
                .decoder
                .as_mut()
                .expect("document decoder should be initialized before decode")
                .decode_to_string(input, &mut output, last);
            self.had_errors |= had_errors;
            total_read += read;
            match result {
                CoderResult::InputEmpty => return output,
                CoderResult::OutputFull => continue,
            }
        }
    }

    fn take_safe_ascii_sniff_prefix(&mut self) -> String {
        if self.emitted_sniff_len >= self.sniff_buffer.len()
            || bytes_could_still_be_bom_prefix(&self.sniff_buffer)
            || bytes_could_still_be_utf16_xml_prefix(&self.sniff_buffer)
        {
            return String::new();
        }

        let start = self.emitted_sniff_len;
        let end = self.sniff_buffer[start..]
            .iter()
            .position(|byte| !byte.is_ascii())
            .map(|offset| start + offset)
            .unwrap_or(self.sniff_buffer.len());
        if end == start {
            return String::new();
        }
        self.emitted_sniff_len = end;
        std::str::from_utf8(&self.sniff_buffer[start..end])
            .expect("ASCII sniff prefix must be valid UTF-8")
            .to_owned()
    }
}

fn non_empty_chunk(chunk: String) -> Vec<String> {
    if chunk.is_empty() {
        Vec::new()
    } else {
        vec![chunk]
    }
}

fn bytes_could_still_be_bom_prefix(bytes: &[u8]) -> bool {
    matches!(bytes, [] | [0xEF] | [0xEF, 0xBB] | [0xFF] | [0xFE])
}

fn bytes_could_still_be_utf16_xml_prefix(bytes: &[u8]) -> bool {
    bytes.len() < UTF16LE_XML_PREFIX.len()
        && (UTF16LE_XML_PREFIX.starts_with(bytes) || UTF16BE_XML_PREFIX.starts_with(bytes))
}

fn encoding_for_document_bom(bytes: &[u8]) -> Option<&'static Encoding> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Some(encoding_rs::UTF_8);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Some(encoding_rs::UTF_16BE);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Some(encoding_rs::UTF_16LE);
    }
    None
}

/// Detect BOM-less UTF-16LE/BE documents that begin with an XML declaration.
///
/// The HTML Standard requires the following case-sensitive six-byte patterns:
///   UTF-16LE: 3C 00 3F 00 78 00  ("\<?x")
///   UTF-16BE: 00 3C 00 3F 00 78  ("\<?x")
///
/// These match the start of `<?xml` without requiring a BOM or transport charset.
fn encoding_for_document_utf16_xml_prefix(bytes: &[u8]) -> Option<&'static Encoding> {
    if bytes.starts_with(UTF16LE_XML_PREFIX) {
        return Some(encoding_rs::UTF_16LE);
    }
    if bytes.starts_with(UTF16BE_XML_PREFIX) {
        return Some(encoding_rs::UTF_16BE);
    }
    None
}

/// Applies the HTML prescan's compatibility parser for an ASCII-compatible
/// XML encoding declaration at the very start of a `text/html` byte stream.
///
/// This deliberately implements the permissive "get an XML encoding"
/// algorithm rather than XML syntax. In particular, only `<?xml` and the
/// lowercase `encoding` keyword are fixed syntax, control bytes are accepted
/// around `=`, and the declaration ends at the first `>` byte.
///
/// <https://html.spec.whatwg.org/multipage/parsing.html#concept-get-xml-encoding>
fn encoding_for_document_xml_declaration(bytes: &[u8]) -> Option<&'static Encoding> {
    if !bytes.starts_with(b"<?xml") {
        return None;
    }

    let declaration_end = bytes.iter().position(|byte| *byte == b'>')?;
    let declaration = &bytes[..declaration_end];
    let keyword_offset = declaration
        .windows(b"encoding".len())
        .position(|window| window == b"encoding")?;
    let mut position = keyword_offset + b"encoding".len();

    while declaration.get(position).is_some_and(|byte| *byte <= 0x20) {
        position += 1;
    }
    if declaration.get(position) != Some(&b'=') {
        return None;
    }
    position += 1;
    while declaration.get(position).is_some_and(|byte| *byte <= 0x20) {
        position += 1;
    }

    let quote = *declaration.get(position)?;
    if !matches!(quote, b'\'' | b'"') {
        return None;
    }
    position += 1;
    let label_end = declaration[position..]
        .iter()
        .position(|byte| *byte == quote)
        .map(|offset| position + offset)?;
    let label = &declaration[position..label_end];
    if label.iter().any(|byte| *byte <= 0x20) {
        return None;
    }

    let encoding = Encoding::for_label(label)?;
    Some(
        if encoding == encoding_rs::UTF_16BE || encoding == encoding_rs::UTF_16LE {
            encoding_rs::UTF_8
        } else {
            encoding
        },
    )
}
