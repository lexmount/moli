//! Browser-generated input shared by protocol and standalone navigations.

use super::NavigationError;
use moli_fetch::{RawResponse, ResponseHead};
use url::Url;

pub const NETWORK_ERROR_PAGE_URL: &str = "chrome-error://chromewebdata/";

pub fn error_document(url: &Url, error: &NavigationError) -> RawResponse {
    let html = match error {
        NavigationError::EmptyHttpResponse(status) => http_error_page_html(url, *status),
        _ => network_error_page_html(url, error.error_text()),
    };
    html_response(
        Url::parse(NETWORK_ERROR_PAGE_URL).expect("valid internal error URL"),
        html,
    )
}

pub fn image_document(url: &Url) -> RawResponse {
    let src = escape_page_html(url.as_str());
    html_response(url.clone(), format!(r#"<!doctype html><img src="{src}">"#))
}

fn html_response(final_url: Url, html: String) -> RawResponse {
    RawResponse::from_head_and_body(
        ResponseHead {
            status_text: None,
            final_url,
            status: 200,
            headers: vec![(
                "content-type".to_owned(),
                b"text/html; charset=utf-8".to_vec(),
            )],
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            network_metadata: Default::default(),
        },
        html.into_bytes(),
    )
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
