pub mod body_data;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use encoding_rs::{Encoding, UTF_8};
use moli_web_mime::{mime_charset, normalize_web_api_mime_type};

mod blob_data;
mod blob_store;
pub mod data_transfer;
pub mod file;

pub use blob_data::{BlobData, BlobReadCompletion, BlobSource};
pub use blob_store::{
    BlobId, BlobStore, ObjectUrlData, ObjectUrlEntry, ObjectUrlResourceData,
    ObjectUrlResourceEntry, ObjectUrlTarget,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlobLineEndings {
    Transparent,
    Native,
}

impl BlobLineEndings {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "transparent" => Some(Self::Transparent),
            "native" => Some(Self::Native),
            _ => None,
        }
    }
}

pub fn normalize_blob_line_endings(value: &str, endings: BlobLineEndings) -> String {
    normalize_blob_line_endings_with_native_ending(value, endings, "\n")
}

pub fn normalize_blob_line_endings_with_native_ending(
    value: &str,
    endings: BlobLineEndings,
    native_ending: &str,
) -> String {
    match endings {
        BlobLineEndings::Transparent => value.to_owned(),
        BlobLineEndings::Native => value
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\n', native_ending),
    }
}

pub fn normalize_blob_mime_type(raw: &str) -> String {
    normalize_web_api_mime_type(raw)
}

pub fn blob_slice_relative_index(index: i64, size: usize) -> usize {
    let magnitude = usize::try_from(index.unsigned_abs()).unwrap_or(usize::MAX);
    if index < 0 {
        size.saturating_sub(magnitude)
    } else {
        magnitude.min(size)
    }
}

pub fn file_reader_data_url(bytes: &[u8], mime_type: &str) -> String {
    let mime = if mime_type.is_empty() {
        "application/octet-stream"
    } else {
        mime_type
    };
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

pub fn file_reader_binary_string(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

pub fn file_reader_text(
    bytes: &[u8],
    explicit_encoding_label: Option<&str>,
    mime_type: &str,
) -> String {
    let encoding = explicit_encoding_label
        .and_then(|label| Encoding::for_label(label.as_bytes()))
        .or_else(|| {
            let charset = mime_charset(mime_type)?;
            Encoding::for_label(charset.as_bytes())
        })
        .unwrap_or(UTF_8);
    encoding.decode(bytes).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_line_endings_parse_standard_tokens() {
        assert_eq!(
            BlobLineEndings::parse("transparent"),
            Some(BlobLineEndings::Transparent)
        );
        assert_eq!(
            BlobLineEndings::parse("native"),
            Some(BlobLineEndings::Native)
        );
        assert_eq!(BlobLineEndings::parse("Native"), None);
        assert_eq!(BlobLineEndings::parse("unknown"), None);
    }

    #[test]
    fn blob_line_endings_normalize_native_newlines() {
        assert_eq!(
            normalize_blob_line_endings("a\r\nb\rc\nd", BlobLineEndings::Native),
            "a\nb\nc\nd"
        );
        assert_eq!(
            normalize_blob_line_endings_with_native_ending(
                "a\r\nb\rc\nd",
                BlobLineEndings::Native,
                "\r\n"
            ),
            "a\r\nb\r\nc\r\nd"
        );
        assert_eq!(
            normalize_blob_line_endings("a\r\nb", BlobLineEndings::Transparent),
            "a\r\nb"
        );
    }

    #[test]
    fn blob_slice_relative_index_clamps_to_size() {
        assert_eq!(blob_slice_relative_index(3, 10), 3);
        assert_eq!(blob_slice_relative_index(20, 10), 10);
        assert_eq!(blob_slice_relative_index(-3, 10), 7);
        assert_eq!(blob_slice_relative_index(-20, 10), 0);
    }

    #[test]
    fn blob_slice_relative_index_handles_signed_extremes_for_all_sizes() {
        for size in [0, 1, 4, usize::MAX / 2 + 1, usize::MAX] {
            for index in [
                i64::MIN,
                i64::MIN + 1,
                -4,
                -1,
                0,
                1,
                4,
                i64::MAX - 1,
                i64::MAX,
            ] {
                let relative = if index < 0 {
                    size as i128 + i128::from(index)
                } else {
                    i128::from(index)
                };
                let expected = relative.clamp(0, size as i128) as usize;
                assert_eq!(
                    blob_slice_relative_index(index, size),
                    expected,
                    "index={index}, size={size}"
                );
            }
        }
    }

    #[test]
    fn blob_mime_type_uses_web_api_normalization() {
        assert_eq!(
            normalize_blob_mime_type("Text/Plain; Charset=UTF-8"),
            "text/plain; charset=utf-8"
        );
        assert_eq!(normalize_blob_mime_type("text/plain\n"), "");
    }

    #[test]
    fn file_reader_data_url_defaults_empty_mime_type_to_octet_stream() {
        assert_eq!(
            file_reader_data_url(b"hello", ""),
            "data:application/octet-stream;base64,aGVsbG8="
        );
    }

    #[test]
    fn file_reader_data_url_preserves_blob_mime_type() {
        assert_eq!(
            file_reader_data_url(b"hello", "text/plain;charset=utf-8"),
            "data:text/plain;charset=utf-8;base64,aGVsbG8="
        );
    }

    #[test]
    fn file_reader_binary_string_maps_bytes_to_code_units() {
        assert_eq!(file_reader_binary_string(&[0x41, 0x00, 0xFF]), "A\0\u{ff}");
    }

    #[test]
    fn file_reader_text_selects_a_fallback_encoding() {
        assert_eq!(
            file_reader_text(&[0x80], None, "Text/Plain ; Charset=\"windows-1252\""),
            "€"
        );
        assert_eq!(
            file_reader_text(&[0x80], Some("windows-1252"), "text/plain;charset=utf-8"),
            "€"
        );
        assert_eq!(
            file_reader_text(
                &[0x83, 0x65],
                Some("invalid"),
                "text/plain;charset=Shift_JIS"
            ),
            "テ"
        );
        assert_eq!(
            file_reader_text(&[0x80], None, "charset=windows-1252"),
            "\u{fffd}"
        );
        assert_eq!(
            file_reader_text(&[b'A', 0x00], None, "text/plain;charset=utf-16le"),
            "A"
        );
    }

    #[test]
    fn file_reader_text_consumes_one_bom_and_uses_its_encoding() {
        assert_eq!(
            file_reader_text(&[0xff, 0xfe, b'A', 0], Some("windows-1252"), "text/plain"),
            "A"
        );
        assert_eq!(
            file_reader_text(
                b"\xef\xbb\xbf\xef\xbb\xbfA",
                None,
                "text/plain;charset=utf-8"
            ),
            "\u{feff}A"
        );
    }
}
