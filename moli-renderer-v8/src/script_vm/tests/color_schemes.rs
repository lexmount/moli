use super::*;
use crate::native_bridge::LayoutPublicationRequest;
use moli_layout::{
    LayoutFlushReason, PaintCaptureRequest, PaintColor, PaintSnapshot, PaintViewport,
};
use moli_page_types::LayoutPolicy;

const DARK_CANVAS: [u8; 4] = [18, 18, 18, 255];
const WHITE: [u8; 4] = [255; 4];
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN_OVER_DARK: [u8; 4] = [9, 137, 9, 255];

fn pixel(snapshot: &PaintSnapshot) -> [u8; 4] {
    let image = moli_paint::raster_snapshot(snapshot).unwrap();
    let offset = (50 * image.width as usize + 50) * 4;
    image.rgba[offset..offset + 4].try_into().unwrap()
}

fn capture(vm: &mut ScriptVm, request: PaintCaptureRequest) -> [u8; 4] {
    let snapshot = vm
        .paint_layout_snapshot_with_capture(
            PaintViewport::new(200, 200, 1.0),
            LayoutFlushReason::Screenshot,
            request,
            LayoutPublicationRequest::Transient,
            None,
        )
        .unwrap()
        .unwrap();
    pixel(&snapshot)
}

#[test]
fn the_root_used_scheme_sets_the_canvas_under_propagated_backgrounds() {
    for (markup, expected) in [
        ("<html style='color-scheme:dark'>", DARK_CANVAS),
        ("<meta name=color-scheme content=dark>", DARK_CANVAS),
        ("<html style='color-scheme:dark;background:red'>", RED),
        (
            "<html style='color-scheme:dark'><body style='background:rgb(0 255 0 / 50%)'>",
            GREEN_OVER_DARK,
        ),
        ("<body style='color-scheme:dark'>", WHITE),
        (
            "<html style='color-scheme:dark;display:none;background:red'>",
            WHITE,
        ),
        (
            "<html style='color-scheme:light;display:none;background:red'><meta name=color-scheme content=dark>",
            DARK_CANVAS,
        ),
        (
            "<html style='color-scheme:dark;visibility:hidden'>",
            DARK_CANVAS,
        ),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://dark-canvas.test/",
            &format!("<!doctype html>{markup}"),
        );
        vm.set_layout_policy(LayoutPolicy::Lazy);
        assert_eq!(
            capture(&mut vm, PaintCaptureRequest::viewport()),
            expected,
            "{markup}"
        );
    }
}

#[test]
fn a_transparent_capture_preserves_css_alpha_and_background_suppression_skips_both() {
    let mut vm = new_parsed_test_vm(
        "https://dark-canvas.test/",
        "<!doctype html><html style='color-scheme:dark'>",
    );
    vm.set_layout_policy(LayoutPolicy::Realtime);
    let transparent = PaintCaptureRequest {
        base_background_color: PaintColor::TRANSPARENT,
        ..PaintCaptureRequest::viewport()
    };
    assert_eq!(capture(&mut vm, transparent), [0; 4]);
    vm.eval("document.body.style.background = 'rgb(0 255 0 / 50%)'")
        .unwrap();
    assert_eq!(capture(&mut vm, transparent), [0, 255, 0, 128]);
    let suppressed = PaintCaptureRequest {
        include_backgrounds: false,
        ..PaintCaptureRequest::viewport()
    };
    assert_eq!(capture(&mut vm, suppressed), WHITE);
}

#[cfg(feature = "devtools")]
fn retained_pixel(
    vm: &mut ScriptVm,
    session: &crate::runtime::RendererScreencastPaintSession,
) -> [u8; 4] {
    let viewport = {
        let host = vm._context_host.borrow();
        host.layout_viewport_for_document(host.document_handle())
    };
    let snapshot = vm
        .paint_current_screen_layout(
            Some(session),
            viewport,
            PaintCaptureRequest::viewport(),
            LayoutFlushReason::Screenshot,
        )
        .unwrap()
        .expect("the screencast must paint the retained layout");
    pixel(&snapshot)
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn retained_canvas_tracks_media_and_root_style_changes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut vm = new_parsed_test_vm(
                "https://dark-canvas.test/",
                "<!doctype html><html style='color-scheme:light dark'>",
            );
            vm.set_layout_policy(LayoutPolicy::Realtime);
            let session = crate::runtime::RendererScreencastPaintSession::default();
            assert_eq!(retained_pixel(&mut vm, &session), WHITE);
            vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
                color_scheme: Some("dark".into()),
                ..Default::default()
            });
            assert_eq!(retained_pixel(&mut vm, &session), DARK_CANVAS);
            vm.eval("document.documentElement.style.colorScheme = 'light'")
                .unwrap();
            assert_eq!(retained_pixel(&mut vm, &session), WHITE);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn frame_canvas_depends_on_the_embedding_element_and_child_root() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (owner_scheme, document, expected) in [
                ("light", Some("<body>"), RED),
                ("dark", Some("<body>"), WHITE),
                ("dark", Some("<html style='color-scheme:dark'>"), RED),
                (
                    "light",
                    Some("<html style='color-scheme:dark'>"),
                    DARK_CANVAS,
                ),
                (
                    "light",
                    Some(
                        "<meta name=color-scheme content=dark><body style='background:rgb(0 255 0 / 50%)'>",
                    ),
                    GREEN_OVER_DARK,
                ),
                ("dark", Some("<html style='display:none;color-scheme:dark'>"), WHITE),
                ("dark", None, RED),
            ] {
                let mut vm = new_storage_html_test_vm("https://frame-canvas.test/");
                vm.set_layout_policy(LayoutPolicy::Realtime);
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
                let transparent = PaintCaptureRequest {
                    base_background_color: PaintColor::TRANSPARENT,
                    ..PaintCaptureRequest::viewport()
                };
                assert_eq!(
                    capture(&mut vm, transparent),
                    expected,
                    "fresh {owner_scheme} owner, {document:?}"
                );
                #[cfg(feature = "devtools")]
                {
                    let session = crate::runtime::RendererScreencastPaintSession::default();
                    assert_eq!(
                        retained_pixel(&mut vm, &session),
                        expected,
                        "retained {owner_scheme} owner, {document:?}"
                    );
                    if document == Some("<body>") {
                        vm.eval("frame.style.colorScheme = 'dark'").unwrap();
                        assert_eq!(retained_pixel(&mut vm, &session), WHITE);
                        vm.eval("frame.style.colorScheme = 'light'").unwrap();
                        assert_eq!(retained_pixel(&mut vm, &session), RED);
                    }
                }
            }
        })
        .await;
}
