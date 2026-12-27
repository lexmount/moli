pub(crate) fn document_default_language_from_headers(
    headers: &[(String, Vec<u8>)],
) -> Option<String> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-language"))
        .and_then(|(_, value)| {
            single_content_language_value(&moli_fetch::decode_header_value(value))
        })
}

fn single_content_language_value(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.contains(',') {
        return None;
    }
    is_basic_language_tag(value).then(|| value.to_ascii_lowercase())
}

fn is_basic_language_tag(value: &str) -> bool {
    value
        .split('-')
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_language_uses_the_first_header_field() {
        let mut headers = [
            ("Content-Type".to_owned(), b"text/html".to_vec()),
            ("Content-Language".to_owned(), b"ko".to_vec()),
            ("content-language".to_owned(), b"ja".to_vec()),
        ];
        assert_eq!(
            document_default_language_from_headers(&headers).as_deref(),
            Some("ko")
        );
        headers[1].1 = b"ko, fr".to_vec();
        assert_eq!(document_default_language_from_headers(&headers), None);
    }

    #[test]
    fn content_language_default_requires_single_language_tag() {
        assert_eq!(single_content_language_value(" ko ").as_deref(), Some("ko"));
        assert_eq!(
            single_content_language_value("en-US").as_deref(),
            Some("en-us")
        );
        assert_eq!(single_content_language_value("ko, zh"), None);
        assert_eq!(single_content_language_value(""), None);
        assert_eq!(single_content_language_value("ko@x"), None);
    }
}
