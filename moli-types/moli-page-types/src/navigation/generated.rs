//! Browser-generated input shared by protocol and standalone navigations.

use super::NavigationError;
use moli_web_mime::{MimeType, parse_mime_type};
use std::sync::Arc;
use url::Url;

pub const NETWORK_ERROR_PAGE_URL: &str = "chrome-error://chromewebdata/";

/// Parser input owned by the browser. The original resource remains the
/// sole source of status, headers, redirects and network observations.
#[derive(Debug, Clone)]
pub struct GeneratedDocument {
    pub url: Url,
    pub markup: String,
    pub mime: Arc<MimeType>,
}

impl GeneratedDocument {
    pub fn error(url: &Url, error: &NavigationError) -> Self {
        let html = match error {
            NavigationError::EmptyHttpResponse(status) => http_error_page_html(url, *status),
            _ => network_error_page_html(url, error.error_text()),
        };
        Self::html(
            Url::parse(NETWORK_ERROR_PAGE_URL).expect("valid internal error URL"),
            html,
        )
    }

    pub fn image(url: &Url) -> Self {
        let src = escape_page_html(url.as_str());
        Self::html(url.clone(), format!(r#"<!doctype html><img src="{src}">"#))
    }

    fn html(url: Url, markup: String) -> Self {
        Self {
            url,
            markup,
            mime: Arc::new(parse_mime_type("text/html;charset=utf-8").expect("valid HTML MIME")),
        }
    }

    pub fn parser_headers(&self) -> moli_fetch::DocumentHeaders {
        moli_fetch::DocumentHeaders {
            fields: Vec::new(),
            mime: Some(self.mime.clone()),
        }
    }
}

fn escape_page_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    v_htmlescape::escape_string(value, &mut escaped);
    escaped
}

fn network_error_page_html(unreachable_url: &Url, error_text: &str) -> String {
    let title = unreachable_url
        .host_str()
        .unwrap_or(unreachable_url.as_str());
    let title = escape_page_html(title);
    let url = escape_page_html(unreachable_url.as_str());
    let error_text = escape_page_html(error_text);
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><main><h1>This site can’t be reached</h1><p>The webpage at <strong>{url}</strong> could not be loaded.</p><div>{error_text}</div></main></body></html>"
    )
}

fn http_error_page_html(unreachable_url: &Url, status: u16) -> String {
    let title = unreachable_url
        .host_str()
        .unwrap_or(unreachable_url.as_str());
    let title = escape_page_html(title);
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><main><h1>This page isn't working</h1><p>If the problem continues, contact the site owner.</p><p>HTTP ERROR {status}</p></main></body></html>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_parser_inputs_have_a_mime_and_no_http_fields() {
        let image = Url::parse("data:image/png;base64,AQID").unwrap();
        let image_document = GeneratedDocument::image(&image);
        assert_eq!(image_document.url, image);
        assert!(image_document.markup.contains("<img src="));
        let failed = Url::parse("https://example.test/missing").unwrap();
        let error = GeneratedDocument::error(&failed, &NavigationError::EmptyHttpResponse(404));
        assert_eq!(error.url.as_str(), NETWORK_ERROR_PAGE_URL);
        assert!(error.markup.contains("HTTP ERROR 404"));
        for input in [image_document, error] {
            let headers = input.parser_headers();
            assert!(headers.fields.is_empty());
            assert_eq!(
                headers.mime.as_ref().unwrap().to_string(),
                "text/html;charset=utf-8"
            );
        }
    }

    #[test]
    fn network_error_page_escapes_url_and_error_markup() {
        let url = url::Url::parse("https://error.test/path?first=1&second=2").unwrap();
        let html = super::network_error_page_html(&url, "café <script>alert(\"'&\");</script>");
        assert!(html.contains(
            "<strong>https:&#x2f;&#x2f;error.test&#x2f;path?first=1&amp;second=2</strong>"
        ));
        assert!(html.contains(
            "<div>café &lt;script&gt;alert(&quot;&#x27;&amp;&quot;);&lt;&#x2f;script&gt;</div>"
        ));
        assert!(!html.contains("<script>"));
    }
}
