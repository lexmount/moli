use anyhow::Result;

use std::sync::Arc;

use moli_core::page::{
    CompletedPageCommand, PendingPageCommand, RendererMainDocumentResource,
    RendererResourceContentBody, RendererResourceOutcome, RendererResourceRequest,
    RendererResourceSearch, RendererTextSearchMatch,
};
use serde::Deserialize;
use serde_json::json;

use super::{PageAction, PageCommandTaskStep, PendingPageCommandDispatch, PendingPageCommandKind};
use crate::conn::{CapturedBody, CdpConnection, Cmd, CommandOwnerScope};
use crate::domains::command_output::CommandOutputPlan;

const FRAME_NOT_FOUND: &str = "No frame for given id found";
const RESOURCE_NOT_FOUND: &str = "No resource with given URL found";
const CONTENT_UNAVAILABLE: &str = "Content unavailable. Resource was not cached";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceParams {
    frame_id: String,
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchInResourceParams {
    #[serde(flatten)]
    resource: ResourceParams,
    query: String,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    is_regex: bool,
}

pub(super) struct PendingResourceCommand {
    pending: PendingPageCommand,
}

pub(super) struct CompletedResourceCommand {
    completed: Result<CompletedPageCommand>,
}

impl CompletedResourceCommand {
    pub(super) fn renderer_output_predecessor(&self) -> Option<moli_core::RendererOutputFence> {
        self.completed
            .as_ref()
            .ok()
            .and_then(CompletedPageCommand::renderer_output_predecessor)
    }
}

impl PendingResourceCommand {
    pub(super) async fn wait(self) -> CompletedResourceCommand {
        CompletedResourceCommand {
            completed: self.pending.wait().await,
        }
    }
}

impl RendererResourceContentBody for CapturedBody {
    fn read_bytes(&self, materialize_limit: usize) -> Result<Vec<u8>> {
        self.materialize_bytes_limited(materialize_limit)
    }
}

pub(super) fn try_start_resource_command(
    conn: &mut CdpConnection,
    cmd: &Cmd<'_>,
    action: PageAction,
) -> PageCommandTaskStep {
    let invalid_params =
        || PageCommandTaskStep::Complete(CommandOutputPlan::error(-32602, "InvalidParams"));
    let (params, search) = if action == PageAction::SearchInResource {
        let Ok(Some(params)) = cmd.get_params::<SearchInResourceParams>() else {
            return invalid_params();
        };
        (
            params.resource,
            Some(RendererResourceSearch {
                query: params.query,
                case_sensitive: params.case_sensitive,
                is_regex: params.is_regex,
            }),
        )
    } else {
        let Ok(Some(params)) = cmd.get_params::<ResourceParams>() else {
            return invalid_params();
        };
        (params, None)
    };
    match conn.page_domain_enabled_for_session_owner(cmd.session_id) {
        Some(true) => {}
        Some(false) => return complete_error("Agent is not enabled."),
        None => {
            return PageCommandTaskStep::Complete(CommandOutputPlan::error(
                -31998,
                "TargetNotLoaded",
            ));
        }
    }
    let Some((root_frame_id, _, _, _)) =
        conn.target_session_owner_frame_tree_identity(cmd.session_id)
    else {
        return PageCommandTaskStep::Complete(CommandOutputPlan::error(-31998, "TargetNotLoaded"));
    };
    // The browser network owner retains the exact response body by loader.
    // Pass its immutable handle; source selection and decoding belong to the renderer.
    let main_document = conn
        .current_main_document_resource_for_session_owner(cmd.session_id)
        .map(|resource| RendererMainDocumentResource {
            frame_id: resource.frame_id,
            url: resource.url,
            response_headers: resource.response_headers,
            from_cache: resource.from_cache,
            body: resource
                .body
                .map(|body| Arc::new(body) as Arc<dyn RendererResourceContentBody>),
        });
    let request = RendererResourceRequest {
        root_frame_id,
        frame_id: params.frame_id,
        url: params.url,
        search,
        materialize_limit: conn.response_body_materialize_limit(),
        main_document,
    };
    let owner = CommandOwnerScope::capture(conn, cmd.session_id);
    let Some(page) = conn.loaded_page_mut_for_owner(&owner) else {
        return complete_error(CONTENT_UNAVAILABLE);
    };
    // Sources must remain usable while the inspected document is running
    // script or paused in the debugger. Its published response is immutable.
    #[cfg(feature = "molio")]
    if request.search.is_none()
        && request.frame_id == request.root_frame_id
        && let Some(source) = page.viewport_document_source(&request.url)
    {
        if source.len() > request.materialize_limit {
            return complete_error(CONTENT_UNAVAILABLE);
        }
        return complete_content(source, false);
    }
    match page.start_resource_read(request) {
        Ok(pending) => PageCommandTaskStep::Pending(PendingPageCommandDispatch {
            command_id: cmd.id,
            owner_scope: owner,
            kind: Box::new(PendingPageCommandKind::ReadResource(
                PendingResourceCommand { pending },
            )),
        }),
        Err(error) => complete_error(format!("Failed to read resource: {error}")),
    }
}

pub(super) fn complete_resource_command(
    conn: &mut CdpConnection,
    _command_id: Option<u64>,
    owner: &CommandOwnerScope,
    completed: CompletedResourceCommand,
) -> PageCommandTaskStep {
    let Some(page) = conn.loaded_page_mut_for_owner(owner) else {
        return complete_error(CONTENT_UNAVAILABLE);
    };
    let completion = match completed.completed {
        Ok(completion) => completion,
        Err(message) => return complete_error(format!("Failed to read resource: {message}")),
    };
    if page.renderer_agent_attachment_id() != completion.renderer_agent_attachment_id() {
        return complete_error(CONTENT_UNAVAILABLE);
    }
    match page.finish_resource_read(completion) {
        Ok(RendererResourceOutcome::Content {
            content,
            base64_encoded,
        }) => complete_content(&content, base64_encoded),
        Ok(RendererResourceOutcome::Matches(matches)) => {
            PageCommandTaskStep::Complete(CommandOutputPlan::result(json!({
                "result": matches.into_iter().map(|matched: RendererTextSearchMatch| json!({
                    "lineNumber": matched.line_number,
                    "lineContent": matched.line_content,
                })).collect::<Vec<_>>(),
            })))
        }
        Ok(RendererResourceOutcome::FrameNotFound) => complete_error(FRAME_NOT_FOUND),
        Ok(RendererResourceOutcome::ResourceNotFound) => complete_error(RESOURCE_NOT_FOUND),
        Ok(RendererResourceOutcome::ContentUnavailable) => complete_error(CONTENT_UNAVAILABLE),
        Err(error) => complete_error(format!("Failed to read resource: {error}")),
    }
}

fn complete_content(content: &str, base64_encoded: bool) -> PageCommandTaskStep {
    PageCommandTaskStep::Complete(CommandOutputPlan::result(json!({
        "content": content,
        "base64Encoded": base64_encoded,
    })))
}

fn complete_error(message: impl std::fmt::Display) -> PageCommandTaskStep {
    PageCommandTaskStep::Complete(CommandOutputPlan::error(-32000, message))
}
