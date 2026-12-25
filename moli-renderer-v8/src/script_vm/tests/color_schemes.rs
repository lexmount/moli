use super::*;

const DARK_CANVAS: [u8; 4] = [18, 18, 18, 255];
const WHITE: [u8; 4] = [255; 4];
const RED: [u8; 4] = [255, 0, 0, 255];

fn pixel(snapshot: &moli_layout::PaintSnapshot, x: usize, y: usize) -> [u8; 4] {
    let image = moli_paint::raster_snapshot(snapshot).unwrap();
    let offset = (y * image.width as usize + x) * 4;

    image.rgba[offset..offset + 4].try_into().unwrap()
}

#[test]
fn a_dark_root_element_darkens_the_canvas() {
    let canvas = |vm: &mut StandaloneScriptVmHarness| {
        let snapshot = vm
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(200, 200, 1.0))
            .unwrap()
            .unwrap();
        pixel(&snapshot, 150, 150)
    };

    for (markup, expected) in [
        ("<html style='color-scheme:dark'>", DARK_CANVAS),
        ("<meta name=color-scheme content=dark>", DARK_CANVAS),
        ("<html style='color-scheme:dark;background:red'>", RED),
        ("<html style='color-scheme:light dark'>", WHITE),
        ("<body style='color-scheme:dark'>", WHITE),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://dark-canvas.test/",
            &format!("<!doctype html>{markup}"),
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        assert_eq!(canvas(&mut vm), expected, "{markup}");

        vm.eval("document.documentElement.style.cssText = 'color-scheme:dark'")
            .unwrap();
        assert_eq!(canvas(&mut vm), DARK_CANVAS, "{markup}, then dark");
    }
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn a_frame_hides_its_owner_if_their_schemes_differ() {
    for (owner_scheme, document, expected) in [
        ("light", Some("<body>"), RED),
        ("dark", Some("<body>"), WHITE),
        ("dark", Some("<html style='color-scheme:dark'>"), RED),
        (
            "light",
            Some("<html style='color-scheme:dark'>"),
            DARK_CANVAS,
        ),
        // The document before the first navigation stays transparent.
        ("dark", None, RED),
    ] {
        let mut vm = new_storage_html_test_vm("https://frame-canvas.test/");
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.eval(&format!(
            "const frame = document.createElement('iframe');
             frame.style.cssText = `position:absolute; left:0; top:0; width:100px; height:100px;
                 border:0; background:red; color-scheme:{owner_scheme}`;"
        ))
        .unwrap();
        if let Some(document) = document {
            vm.eval(&format!(
                "frame.srcdoc = \"<!doctype html>{document}\"; document.body.append(frame)"
            ))
            .unwrap();
            run_child_navigation_commit_and_host_load_for_test(&mut vm, "frame with a scheme")
                .await;
        } else {
            vm.eval("document.body.append(frame)").unwrap();
        }

        let viewport = {
            let host = vm._context_host.borrow();
            host.layout_viewport_for_document(host.document_handle())
        };
        let full = vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
        let retained = vm
            .paint_current_screen_layout(
                None,
                viewport,
                moli_layout::PaintCaptureRequest::viewport(),
                moli_layout::LayoutFlushReason::Screenshot,
            )
            .unwrap()
            .unwrap_or_else(|| vm.screenshot_layout_snapshot(viewport).unwrap().unwrap());

        for snapshot in [full, retained] {
            assert_eq!(
                pixel(&snapshot, 50, 50),
                expected,
                "{owner_scheme} owner, {document:?}"
            );
        }
    }
}
