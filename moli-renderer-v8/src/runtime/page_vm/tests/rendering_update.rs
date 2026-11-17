use super::*;

mod backdrop;
mod image_repeat;
mod planar_transforms;
mod print;
#[cfg(feature = "devtools")]
mod print_isolation;
mod transform_precision;

use base64::Engine as _;

use super::super::main_document_lifecycle_completion::execute_main_document_lifecycle_on_owner_local_task;

use crate::page_task_queue::{
    PageRenderingUpdateTargetEffect, RendererPageRenderingUpdateTaskKind,
};
use crate::script_vm::MainDocumentLifecycleBody;

#[cfg(feature = "devtools")]
fn viewport_screencast_request(
    known_visual_state: Option<crate::runtime::RendererVisualStateToken>,
) -> crate::runtime::RendererCaptureScreencastFrameRequest {
    crate::runtime::RendererCaptureScreencastFrameRequest {
        base_background_color: [255; 4],
        format: crate::runtime::RendererScreenshotFormat::Png,
        quality: 100,
        optimize_for_speed: true,
        max_width: None,
        max_height: None,
        known_visual_state,
        paint_session: Default::default(),
    }
}

pub(super) async fn dispatch_main_document_domcontentloaded_for_rendering_test(
    page_vm: &mut PageVm,
) -> anyhow::Result<crate::frame_owner_model::FrameDocumentTaskOwner> {
    let owner = page_vm
        .vm()
        .current_main_document_task_owner()
        .expect("main Document owner");
    let interactive = page_vm
        .vm_mut()
        .finish_current_main_document_parsing(owner)
        .expect("parser completion should prepare the interactive transition");
    execute_main_document_lifecycle_on_owner_local_task(
        page_vm,
        MainDocumentLifecycleBody::Interactive(interactive),
    )
    .await?;
    execute_main_document_lifecycle_on_owner_local_task(
        page_vm,
        MainDocumentLifecycleBody::DomContentLoaded { owner },
    )
    .await?;
    Ok(owner)
}

async fn wait_for_css_image(
    page: &mut PageVm,
    loader: &crate::network::ResourceRequestClient,
    wake: &mut tokio::sync::mpsc::UnboundedReceiver<crate::page_task_queue::RendererOwnerWake>,
    image_url: &str,
) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !page.vm().css_image_resource_is_ready_for_test(image_url) {
            if !page
                .run_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::ResourceCompletion,
                    loader,
                )
                .await
                .unwrap()
            {
                assert!(wake.recv().await.is_some());
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("CSS image must decode: {image_url}"));
}

pub(super) async fn finish_initial_document_reveals_for_rendering_test(
    page_vm: &mut PageVm,
    loader: &crate::network::ResourceRequestClient,
) -> anyhow::Result<()> {
    while let Some(task) = page_vm
        .claim_exact_selected_page_task_for_test(PageSelectedTaskTestSelector::DocumentReveal)
    {
        assert_eq!(
            task.rendering_update_owner_and_kind().unwrap().1,
            RendererPageRenderingUpdateTaskKind::DocumentReveal
        );
        page_vm
            .run_claimed_selected_page_task_for_test(task, loader)
            .await?;
    }
    Ok(())
}

mod document_events;
mod form_controls;
mod layout_geometry;
mod media_queries;
mod optical_sizing;
mod painting_tables;
mod realtime_animation_frames;
mod realtime_capture;
mod realtime_environment;
mod realtime_events;
mod realtime_fonts;
mod realtime_input;
mod realtime_intersection_observer;
mod realtime_missing_layout;
mod realtime_opportunity;
mod realtime_print;
mod realtime_resize_observer;
mod realtime_working_set_feed;
mod scrollbars;
mod synthetic_wheel;
#[cfg(feature = "devtools")]
mod text_control_interaction;
mod text_stroke;
mod text_styles;
mod update_lifecycle;
mod vertical_text;
mod visual_output;
