use crate::native_bridge::WindowExecutionContextIdentity;

use super::{
    RendererPageWindowDocumentTask,
    window_document_task_source::{
        RendererPageWindowDocumentTaskRoute, RendererPageWindowDocumentTaskSender,
        RendererPageWindowDocumentTaskSource,
    },
};

slotmap::new_key_type! {
    pub(crate) struct RendererPagePerformanceTimelineTaskId;
}

pub(crate) type RendererPagePerformanceTimelineTask = RendererPageWindowDocumentTask<
    RendererPagePerformanceTimelineTaskId,
    (),
    WindowExecutionContextIdentity,
>;
pub(super) type RendererPagePerformanceTimelineRoute = RendererPageWindowDocumentTaskRoute<
    RendererPagePerformanceTimelineTaskId,
    (),
    WindowExecutionContextIdentity,
>;
pub(crate) type RendererPagePerformanceTimelineSender = RendererPageWindowDocumentTaskSender<
    RendererPagePerformanceTimelineTaskId,
    (),
    WindowExecutionContextIdentity,
>;
pub(super) type RendererPagePerformanceTimelineSource = RendererPageWindowDocumentTaskSource<
    RendererPagePerformanceTimelineTaskId,
    (),
    WindowExecutionContextIdentity,
>;
