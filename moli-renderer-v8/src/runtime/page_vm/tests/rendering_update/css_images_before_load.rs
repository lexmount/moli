use super::*;
use crate::{
    frame_owner_model::FrameDocumentTaskOwner, network::ResourceRequestClient,
    protocol_types::OptionalResourceFetchMask, runtime::page_screenshot::CssImageCaptureWait,
};
use moli_page_types::LayoutPolicy;
use std::time::{Duration, Instant};

struct SilentImageServer {
    // Accepts connections in its backlog and never answers them.
    _listener: std::net::TcpListener,
    origin: String,
}

impl SilentImageServer {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        Self {
            _listener: listener,
            origin,
        }
    }
}

struct RequestedImages {
    paths: Vec<String>,
    holds_load: bool,
}

/// Runs a page up to the end of `DOMContentLoaded`, without any frame.
async fn images_requested_before_load(
    policy: LayoutPolicy,
    mask: OptionalResourceFetchMask,
    setup: &str,
) -> RequestedImages {
    let server = SilentImageServer::start();
    let loader = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
    loader.set_optional_resource_fetch_mask(mask);
    let (mut page, _, _wake) = page_vm_with_bound_task_sources_and_owner_wake(
        &loader,
        Url::parse(&format!("{}/document", server.origin)).unwrap(),
    );
    page.layout_configuration.policy = policy;
    page.vm_mut().set_layout_policy(policy);
    page.vm_mut().eval(setup).unwrap();
    let owner = dispatch_main_document_domcontentloaded_for_rendering_test(&mut page)
        .await
        .unwrap();

    let (_, _, _, _, urls) = page.vm().css_image_resource_observability_for_test();
    RequestedImages {
        paths: urls
            .iter()
            .map(|url| url.strip_prefix(&server.origin).unwrap_or(url).to_owned())
            .collect(),
        holds_load: !is_ready_for_load(&page, owner),
    }
}

fn is_ready_for_load(page: &PageVm, owner: FrameDocumentTaskOwner) -> bool {
    page.vm()
        .context_host_weak_for_test()
        .upgrade()
        .unwrap()
        .borrow()
        .current_main_document_complete_transition_is_ready(owner)
        .expect("the document should stay current")
}

fn page_setup(css: &str, body: &str) -> String {
    format!("document.head.innerHTML = `<style>{css}</style>`; document.body.innerHTML = `{body}`;")
}

#[test]
fn images_of_rendered_elements_are_requested_before_load_and_hold_it() {
    run_page_vm_large_stack_async_test("css-images-hold-load", || async move {
        let cases = [
            ("p { background: url(/a.png) }", "<p></p>", vec!["/a.png"]),
            (
                "p { background-image: url(/a.png), url(/b.png) }",
                "<p></p>",
                vec!["/a.png", "/b.png"],
            ),
            (
                "p { border: 1px solid; border-image: url(/a.png) 1 }",
                "<p></p>",
                vec!["/a.png"],
            ),
            ("p { mask-image: url(/a.png) }", "<p></p>", vec!["/a.png"]),
            (
                "p::before { content: ''; background: url(/a.png) }",
                "<p></p>",
                vec!["/a.png"],
            ),
            // Chromium loads these too, although the elements show no children.
            (
                "img::before { content: ''; background: url(/a.png) }
                 video::before { content: ''; background: url(/b.png) }
                 meter::before { content: ''; background: url(/c.png) }",
                "<img><video></video><meter></meter>",
                vec!["/a.png", "/b.png", "/c.png"],
            ),
            (
                "",
                "<p style='background: url(/a.png)'></p><p style='background: url(/a.png)'></p>",
                vec!["/a.png"],
            ),
            ("html { background: url(/a.png) }", "", vec!["/a.png"]),
            // Only the winning declaration counts.
            (
                "p { background: url(/lost.png) } p { background: url(/a.png) }",
                "<p></p>",
                vec!["/a.png"],
            ),
            (
                "p { visibility: hidden; background: url(/a.png) }",
                "<p></p>",
                vec!["/a.png"],
            ),
            // Chromium loads the images of an element without a box of its own,
            // although it does not paint them.
            (
                "div { display: contents; background: url(/a.png) } p { background: url(/b.png) }",
                "<div><p></p></div>",
                vec!["/a.png", "/b.png"],
            ),
            (
                "details::details-content { background: url(/a.png) }",
                "<details open><summary>s</summary>text</details>",
                vec!["/a.png"],
            ),
            // Only the contents of its box are hidden.
            (
                "details::details-content { background: url(/a.png) }",
                "<details><summary>s</summary>text</details>",
                vec!["/a.png"],
            ),
            (
                "p { background: url(/a.png) }",
                "<canvas><p></p></canvas>",
                vec!["/a.png"],
            ),
            // The layout decides which of the declarations wins.
            (
                "div { container-type: inline-size } p { background: url(/lost.png) }
                 @container (min-width: 200px) { p { background: url(/a.png) } }",
                "<div><p></p></div>",
                vec!["/a.png"],
            ),
            (
                "section { width: 100px } div { container-type: inline-size }
                 p { background: url(/lost.png) }
                 @container (max-width: 150px) { p { background: url(/a.png) } }",
                "<section><div><p></p></div></section>",
                vec!["/a.png"],
            ),
        ];

        for (css, body, expected) in cases {
            let requested = images_requested_before_load(
                LayoutPolicy::Realtime,
                OptionalResourceFetchMask::IMAGE,
                &page_setup(css, body),
            )
            .await;

            assert_eq!(requested.paths, expected, "{css} {body}");
            assert!(requested.holds_load, "{css} {body}");
        }
    });
}

#[test]
fn images_of_elements_without_a_box_do_not_hold_load() {
    run_page_vm_large_stack_async_test("css-images-without-box", || async move {
        let cases = [
            ("p { display: none; background: url(/a.png) }", "<p></p>"),
            (
                "div { display: none } p { background: url(/a.png) }",
                "<div><p></p></div>",
            ),
            ("p::before { background: url(/a.png) }", "<p></p>"),
            (
                "p::before { content: ''; display: none; background: url(/a.png) }",
                "<p></p>",
            ),
            (".unused { background: url(/a.png) }", "<p></p>"),
            ("@media print { p { background: url(/a.png) } }", "<p></p>"),
            (
                "p { background: url(/a.png) }",
                "<details><summary>s</summary><p></p></details>",
            ),
            (
                "div { content-visibility: hidden } p { background: url(/a.png) }",
                "<div><p></p></div>",
            ),
            // `display: contents` means `none` for these elements.
            (
                "img, select { display: contents; background: url(/a.png) }",
                "<img alt=''><select></select>",
            ),
            (
                "object { display: contents } p { background: url(/a.png) }",
                "<object><p></p></object>",
            ),
            (
                "details::details-content { display: none; background: url(/a.png) }",
                "<details open><summary>s</summary>text</details>",
            ),
            // Chromium shows its own controls instead of these children, and
            // renders those of an object only after it has checked for `load`.
            (
                "p { background: url(/a.png) }",
                "<video><p></p></video><audio controls><p></p></audio>
                 <progress><p></p></progress><object><p></p></object>",
            ),
            (
                "div { container-type: inline-size } p { background: url(/a.png) }
                 @container (min-width: 200px) { p { background: none } }",
                "<div><p></p></div>",
            ),
        ];

        for (css, body) in cases {
            let requested = images_requested_before_load(
                LayoutPolicy::Realtime,
                OptionalResourceFetchMask::IMAGE,
                &page_setup(css, body),
            )
            .await;

            assert!(requested.paths.is_empty(), "{css} {body}");
            assert!(!requested.holds_load, "{css} {body}");
        }
    });
}

#[test]
fn a_style_that_the_domcontentloaded_event_adds_still_holds_load() {
    run_page_vm_large_stack_async_test("css-images-late-style", || async move {
        let requested = images_requested_before_load(
            LayoutPolicy::Realtime,
            OptionalResourceFetchMask::IMAGE,
            r#"
            document.body.innerHTML = '<p></p>';
            document.addEventListener('DOMContentLoaded', () => {
                const style = document.createElement('style');
                style.textContent = 'p { background: url(/a.png) }';
                document.head.append(style);
            });
            "#,
        )
        .await;

        assert_eq!(requested.paths, ["/a.png"]);
        assert!(requested.holds_load);
    });
}

#[test]
fn nothing_is_requested_where_css_images_are_not_wanted() {
    run_page_vm_large_stack_async_test("css-images-not-wanted", || async move {
        let setup = page_setup("p { background: url(/a.png) }", "<p></p>");
        for (policy, mask) in [
            (LayoutPolicy::Lazy, OptionalResourceFetchMask::IMAGE),
            (LayoutPolicy::Mock, OptionalResourceFetchMask::IMAGE),
            (LayoutPolicy::Realtime, OptionalResourceFetchMask::FONT),
        ] {
            let requested = images_requested_before_load(policy, mask, &setup).await;

            assert!(requested.paths.is_empty(), "{policy:?}");
            assert!(!requested.holds_load, "{policy:?}");
        }
    });
}

#[test]
fn a_data_url_is_there_before_load_and_does_not_hold_it() {
    run_page_vm_large_stack_async_test("css-images-data-url", || async move {
        const IMAGE: &str =
            "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        let requested = images_requested_before_load(
            LayoutPolicy::Realtime,
            OptionalResourceFetchMask::IMAGE,
            &page_setup(&format!("p {{ background: url({IMAGE}) }}"), "<p></p>"),
        )
        .await;

        assert_eq!(requested.paths, [IMAGE]);
        assert!(!requested.holds_load);
    });
}

fn queue_background_decode(page: &mut PageVm, color: &str) {
    let image = format!(
        "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='1' height='1'%3E\
         %3Crect width='1' height='1' fill='{color}'/%3E%3C/svg%3E"
    );
    page.vm_mut()
        .eval(&format!(
            "document.body.style.backgroundImage = `url(\"{image}\")`; 'ok'"
        ))
        .unwrap();
    page.vm_mut()
        .screenshot_layout_snapshot(moli_layout::PaintViewport::new(32, 32, 1.0))
        .unwrap()
        .expect("the page should have a layout");
}

#[test]
fn each_capture_waits_for_new_images_but_not_again_for_a_stuck_one() {
    run_page_vm_large_stack_async_test("css-images-capture-wait", || async move {
        let loader = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        loader.set_optional_resource_fetch_mask(OptionalResourceFetchMask::IMAGE);
        let (mut page, _, _wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/capture.html").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);

        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);
        let wait_until = |wake_at, deadline| {
            Some(CssImageCaptureWait {
                wake_at: at(wake_at),
                deadline: at(deadline),
            })
        };

        // No Page task runs in this test, so no decode completes.
        queue_background_decode(&mut page, "red");
        assert_eq!(
            page.css_image_wait_for_capture(at(0), None),
            wait_until(2_000, 2_000)
        );
        assert_eq!(
            page.css_image_wait_for_capture(at(1_900), None),
            wait_until(2_000, 3_900),
            "a second capture must not sleep past the end of the wait for the stuck image"
        );
        for deadline in [2_000, 3_900] {
            assert_eq!(
                page.css_image_wait_for_capture(at(2_000), Some(at(deadline))),
                None,
                "both captures should give up the stuck image"
            );
        }

        queue_background_decode(&mut page, "blue");
        assert_eq!(page.vm().css_image_resource_observability_for_test().1, 2);
        assert_eq!(
            page.css_image_wait_for_capture(at(2_000), Some(at(2_000))),
            None,
            "a new image must not prolong the first capture"
        );
        assert_eq!(
            page.css_image_wait_for_capture(at(2_500), None),
            wait_until(4_500, 4_500),
            "a later capture should wait for the new image"
        );
        assert_eq!(
            page.css_image_wait_for_capture(at(2_500), Some(at(3_900))),
            wait_until(3_900, 3_900)
        );
    });
}
