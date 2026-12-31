use super::*;
use DocumentAction::{CheckHttpBody, Ignore, Parse, WrapImage};
use DownloadAction::{Cancel, Transfer};
use NavigationDecision::{Document, Download, InvalidDownload, NoContent};
use NavigationTarget::{ChildFrame, DataUrl, MainFrame};

fn headers(mime: &str) -> Vec<(String, Vec<u8>)> {
    vec![("Content-Type".into(), mime.as_bytes().to_vec())]
}

fn attachment() -> (String, Vec<u8>) {
    (
        "Content-Disposition".into(),
        b"attachment; filename=test".to_vec(),
    )
}

#[test]
fn frame_policy_distinguishes_source_inline_media_and_downloads() {
    for (mime, main, child, empty) in [
        (
            "Image/SVG+XML; charset=utf-8",
            Document(Parse),
            Document(Parse),
            NoContent,
        ),
        ("text/html", Document(Parse), Document(Parse), NoContent),
        (
            "application/xml",
            Document(Parse),
            Document(Parse),
            NoContent,
        ),
        (
            "application/xhtml+xml",
            Document(Parse),
            Document(Parse),
            NoContent,
        ),
        (
            "application/pdf",
            Download(Transfer),
            Document(Ignore),
            NoContent,
        ),
        ("image/png", Download(Transfer), Document(Parse), NoContent),
        (
            "image/x-icon",
            Download(Transfer),
            Document(Parse),
            NoContent,
        ),
        ("audio/mp4", Download(Transfer), Document(Parse), NoContent),
        ("audio/ogg", Download(Transfer), Document(Parse), NoContent),
        ("video/webm", Download(Transfer), Document(Parse), NoContent),
        (
            "application/zip",
            Download(Transfer),
            Download(Transfer),
            Download(Cancel),
        ),
        (
            "font/woff2",
            Download(Transfer),
            Download(Transfer),
            Download(Cancel),
        ),
        (
            "Application/Octet-Stream; name=file",
            Download(Transfer),
            Download(Transfer),
            Download(Cancel),
        ),
    ] {
        for (target, expected) in [(MainFrame, main), (ChildFrame, child)] {
            let mut fields = headers(mime);
            for (status, outcome) in [(200, expected), (204, empty), (205, empty)] {
                assert_eq!(
                    NavigationResponseHead::new(status, &fields).decide(target),
                    outcome,
                    "{target:?} {mime} {status}"
                );
            }
            fields.push(attachment());
            for (status, outcome) in [
                (200, Download(Transfer)),
                (204, Download(Cancel)),
                (205, Download(Cancel)),
                (404, InvalidDownload),
            ] {
                let decision = NavigationResponseHead::new(status, &fields).decide(target);
                assert_eq!(decision, outcome, "{target:?} {mime} {status}");
                assert!(decision.is_download());
                assert_eq!(
                    download_body_allowed(status),
                    decision == Download(Transfer)
                );
            }
        }
    }
}

#[test]
fn unsupported_binary_formats_cannot_select_an_xml_parser() {
    for mime in [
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
        for target in [MainFrame, ChildFrame] {
            for (status, expected) in [
                (200, Download(Transfer)),
                (204, Download(Cancel)),
                (205, Download(Cancel)),
                (500, InvalidDownload),
            ] {
                assert_eq!(
                    NavigationResponseHead::new(status, &headers(mime)).decide(target),
                    expected,
                    "{target:?} {mime} {status}"
                );
            }
        }
    }
}

#[test]
fn only_the_main_http_error_document_depends_on_body_presence() {
    for status in [400, 404, 500, 599] {
        for mime in ["text/html", "image/svg+xml"] {
            let head = NavigationResponseHead::new(status, &headers(mime));
            let main = head.decide(MainFrame);
            assert_eq!(main, Document(CheckHttpBody(status)));
            assert_eq!(
                main.document_error(true),
                Some(NavigationError::EmptyHttpResponse(status))
            );
            assert_eq!(main.document_error(false), None);
            assert_eq!(head.decide(ChildFrame), Document(Parse));
        }
        for target in [MainFrame, ChildFrame] {
            let decision =
                NavigationResponseHead::new(status, &headers("application/octet-stream"))
                    .decide(target);
            assert_eq!(decision, InvalidDownload);
            assert_eq!(
                decision.loading_failure(),
                Some(NavigationError::InvalidDownload)
            );
            assert_eq!(
                decision.document_error(true),
                decision.document_error(false)
            );
        }
    }
    assert_eq!(NoContent.loading_failure(), Some(NavigationError::Aborted));
    assert!(!NoContent.is_download());
}

#[test]
fn continued_response_uses_original_mime_and_final_disposition_and_status() {
    let mut original = headers("text/plain");
    original.extend(headers("image/svg+xml; charset=utf-8"));
    let mut metadata = NetworkResponseMetadata::default();
    metadata.preserve_document_mime(&original);
    let mut exposed = headers("application/octet-stream");
    let continued = NavigationResponseHead::from_network(200, &exposed, &metadata);
    let fulfilled = NavigationResponseHead::new(200, &exposed);
    let decoded = metadata.parser_headers(&exposed);
    assert_eq!(
        response_document_content_type(&decoded).as_deref(),
        Some("image/svg+xml")
    );
    assert_eq!(exposed, headers("application/octet-stream"));
    for target in [MainFrame, ChildFrame] {
        assert_eq!(continued.decide(target), Document(Parse));
        assert_eq!(fulfilled.decide(target), Download(Transfer));
    }
    exposed.push(attachment());
    assert_eq!(
        NavigationResponseHead::from_network(205, &exposed, &metadata).decide(MainFrame),
        Download(Cancel)
    );
    metadata.preserve_document_mime(&[]);
    assert_eq!(
        NavigationResponseHead::from_network(200, &headers("application/pdf"), &metadata)
            .into_mime(),
        None
    );
}

#[test]
fn image_data_urls_only_wrap_binary_formats() {
    assert_eq!(
        NavigationResponseHead::new(200, &headers("image/svg+xml")).decide(DataUrl),
        Document(Parse)
    );
    assert_eq!(
        NavigationResponseHead::new(200, &headers("image/png")).decide(DataUrl),
        Document(WrapImage)
    );
}
