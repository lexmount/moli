use super::*;
use DocumentSource::{Image, Response};
use DownloadAction::{Cancel, Transfer};
use NavigationError::{EmptyHttpResponse, InvalidDownload};
use NavigationOutcome::{Commit, Download, ErrorPage, Retain};
use NavigationPlan::{CheckHttpBody, Ready};
use RetainReason::{NoContent, UnsupportedViewer};
use url::Url;

const HTTP: &str = "https://example.test/page";
const BLOB: &str = "blob:https://example.test/id";

fn content_type(mime: &str) -> (String, Vec<u8>) {
    ("Content-Type".into(), mime.as_bytes().to_vec())
}

fn head(url: &str, mime: &str) -> ResponseHead {
    ResponseHead {
        final_url: Url::parse(url).unwrap(),
        status: 200,
        status_text: None,
        headers: vec![content_type(mime)],
        request_cookie_report: None,
        cookie_set_reports: Vec::new(),
        redirected: false,
        redirect_chain: Vec::new(),
        from_cache: false,
        cache_state: Default::default(),
        network_metadata: Default::default(),
    }
}

fn assert_frames(head: &ResponseHead, main: NavigationOutcome, child: NavigationOutcome) {
    let plan = NavigationPlan::for_main(&mut head.clone());
    let outcome = NavigationOutcome::for_child(&mut head.clone());
    assert_eq!(NavigationPlan::captured(&mut head.clone(), 0), main);
    assert_eq!(NavigationPlan::captured(&mut head.clone(), 1), main);
    assert_eq!((plan, outcome), (Ready(main), child), "{head:?}");
}

fn attach(head: &mut ResponseHead) {
    head.headers.push((
        "Content-Disposition".into(),
        b"attachment; filename=test".to_vec(),
    ));
}

#[test]
fn frame_policy_distinguishes_source_inline_media_and_downloads() {
    for (mime, main, child) in [
        (
            "Image/SVG+XML; charset=utf-8",
            Commit(Response),
            Commit(Response),
        ),
        ("text/html", Commit(Response), Commit(Response)),
        ("application/xml", Commit(Response), Commit(Response)),
        ("application/xhtml+xml", Commit(Response), Commit(Response)),
        (
            "application/pdf",
            Download(Transfer),
            Retain(UnsupportedViewer),
        ),
        ("image/png", Download(Transfer), Commit(Response)),
        ("image/x-icon", Download(Transfer), Commit(Response)),
        ("audio/mp4", Download(Transfer), Commit(Response)),
        ("audio/ogg", Download(Transfer), Commit(Response)),
        ("video/webm", Download(Transfer), Commit(Response)),
        ("audio/matroska", Download(Transfer), Commit(Response)),
        ("audio/x-matroska", Download(Transfer), Commit(Response)),
        ("video/matroska", Download(Transfer), Commit(Response)),
        ("video/x-matroska", Download(Transfer), Commit(Response)),
    ] {
        let mut response = head(HTTP, mime);
        assert_frames(&response, main, child);
        for status in [204, 205] {
            response.status = status;
            assert_frames(&response, Retain(NoContent), Retain(NoContent));
        }
        attach(&mut response);
        assert_downloads(response);
    }
}

fn assert_downloads(mut response: ResponseHead) {
    for (status, expected) in [
        (200, Download(Transfer)),
        (204, Download(Cancel)),
        (205, Download(Cancel)),
        (404, ErrorPage(InvalidDownload)),
        (500, ErrorPage(InvalidDownload)),
    ] {
        response.status = status;
        let transfer = expected == Download(Transfer);
        assert_eq!(download_body_allowed(status), transfer);
        assert_frames(&response, expected.clone(), expected);
    }
}

#[test]
fn unsupported_binary_formats_cannot_select_an_xml_parser() {
    for mime in [
        "application/zip",
        "font/woff2",
        "Application/Octet-Stream; name=file",
        "image/vnd.acme",
        "audio/vnd.acme",
        "video/vnd.acme",
        "image/other+xml",
        "image/vnd.example+xml",
        "audio/other+xml",
        "video/other+xml",
        "font/other+xml",
    ] {
        assert!(!moli_web_mime::is_supported_document_mime_type(mime));
        assert_downloads(head(HTTP, mime));
    }
}

#[test]
fn only_the_main_http_error_document_depends_on_body_presence() {
    for status in [400, 404, 500, 599] {
        for mime in ["text/html", "image/svg+xml"] {
            let mut response = head(HTTP, mime);
            response.status = status;
            let plan = NavigationPlan::for_main(&mut response);
            assert_eq!(plan, CheckHttpBody { status });
            let error = ErrorPage(EmptyHttpResponse(status));
            assert_eq!(NavigationPlan::captured(&mut response, 0), error);
            assert_eq!(NavigationPlan::captured(&mut response, 1), Commit(Response));
            let child = NavigationOutcome::for_child(&mut response);
            assert_eq!(child, Commit(Response));
        }
        let mut binary = head(HTTP, "application/octet-stream");
        binary.status = status;
        let error = ErrorPage(InvalidDownload);
        assert_frames(&binary, error.clone(), error);
    }
}

#[test]
fn only_committing_outcomes_need_a_renderer() {
    assert!(Commit(Response).commits_document());
    assert!(Commit(Image).commits_document());
    assert!(ErrorPage(InvalidDownload).commits_document());
    assert!(!Retain(NoContent).commits_document());
    assert!(!Retain(UnsupportedViewer).commits_document());
    assert!(!Download(Transfer).commits_document());
    assert!(!Download(Cancel).commits_document());
}

#[test]
fn continued_response_uses_original_mime_and_final_disposition_and_status() {
    let original = [
        content_type("text/plain"),
        content_type("image/svg+xml; charset=utf-8"),
    ];
    let fulfilled = head(HTTP, "application/octet-stream");
    let mut continued = fulfilled.clone();
    continued.network_metadata.preserve_document_mime(&original);

    assert_frames(&continued, Commit(Response), Commit(Response));
    assert_frames(&fulfilled, Download(Transfer), Download(Transfer));
    assert_eq!(
        continued.select_document_mime().unwrap().to_string(),
        "image/svg+xml;charset=utf-8"
    );
    assert_eq!(continued.headers, fulfilled.headers);
    attach(&mut continued);
    continued.status = 205;
    assert_frames(&continued, Download(Cancel), Download(Cancel));
}

#[test]
fn only_fulfillment_can_supply_a_missing_original_mime() {
    let mut fulfilled = head(HTTP, "application/pdf");
    let mut continued = fulfilled.clone();
    continued.network_metadata.preserve_document_mime(&[]);
    assert_frames(&continued, Commit(Response), Commit(Response));
    assert_frames(&fulfilled, Download(Transfer), Retain(UnsupportedViewer));
    assert!(continued.select_document_mime().is_none());
    assert_eq!(
        fulfilled.select_document_mime().unwrap().essence(),
        "application/pdf"
    );
}

#[test]
fn only_main_frame_binary_data_images_receive_an_image_document() {
    for (url, mime, main) in [
        (
            "data:image/svg+xml,%3Csvg/%3E",
            "image/svg+xml",
            Commit(Response),
        ),
        (BLOB, "image/svg+xml", Commit(Response)),
        ("data:image/png;base64,AQID", "image/png", Commit(Image)),
        (BLOB, "image/png", Download(Transfer)),
    ] {
        let mut response = head(url, mime);
        assert_frames(&response, main, Commit(Response));
        for status in [204, 205] {
            response.status = status;
            assert_frames(&response, Retain(NoContent), Retain(NoContent));
        }
        attach(&mut response);
        assert_frames(&response, Download(Cancel), Download(Cancel));
    }
}
