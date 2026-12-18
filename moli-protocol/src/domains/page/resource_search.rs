use anyhow::Result;

use std::sync::Arc;

use moli_core::page::{
    CompletedPageCommand, PendingPageCommand, RendererDevToolsAgentToken,
    RendererMainDocumentResource, RendererResourceContentBody, RendererResourceOutcome,
    RendererResourceRequest, RendererResourceSearch, RendererTextSearchMatch,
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

pub(super) enum DocumentSource {
    Captured(RendererMainDocumentResource),
    #[cfg(feature = "molio")]
    Viewport(moli_core::page::ViewportDocumentSource),
}

impl DocumentSource {
    fn read(self, limit: usize) -> Result<RendererResourceOutcome> {
        match self {
            Self::Captured(resource) => Ok(resource.read(limit)),
            #[cfg(feature = "molio")]
            Self::Viewport(source) => match source.read(limit)? {
                Some(content) => Ok(RendererResourceOutcome::Content {
                    content,
                    base64_encoded: false,
                }),
                None => anyhow::bail!(
                    "Content unavailable. Resource was not cached. Reload the page in DevTools to view its source."
                ),
            },
        }
    }
}

pub(super) struct DocumentRead {
    agent: RendererDevToolsAgentToken,
    request: RendererResourceRequest,
}

pub(super) enum PendingResourceCommand {
    Renderer(PendingPageCommand),
    Document(Box<DocumentRead>, DocumentSource),
}

pub(super) enum CompletedResourceCommand {
    Renderer(Result<CompletedPageCommand>),
    Document(DocumentRead, Result<RendererResourceOutcome>),
}

impl CompletedResourceCommand {
    pub(super) fn renderer_output_predecessor(&self) -> Option<moli_core::RendererOutputFence> {
        match self {
            Self::Renderer(completed) => completed
                .as_ref()
                .ok()
                .and_then(CompletedPageCommand::renderer_output_predecessor),
            Self::Document(..) => None,
        }
    }
}

impl PendingResourceCommand {
    pub(super) async fn wait(self) -> CompletedResourceCommand {
        match self {
            Self::Renderer(pending) => CompletedResourceCommand::Renderer(pending.wait().await),
            Self::Document(read, source) => {
                let limit = read.request.materialize_limit;
                let result = crate::conn::run_body_storage_work(move || source.read(limit)).await;
                CompletedResourceCommand::Document(*read, result)
            }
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
                content: None,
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
    };
    let owner = CommandOwnerScope::capture(conn, cmd.session_id);
    let Some(page) = conn.loaded_page_mut_for_owner(&owner) else {
        return complete_error(CONTENT_UNAVAILABLE);
    };
    // Keep cache I/O off the protocol loop and the inspected renderer. A
    // debugger pause must not prevent the frontend from displaying source.
    if request.frame_id == request.root_frame_id {
        let captured = main_document
            .filter(|resource| resource.matches(&request))
            .map(DocumentSource::Captured);
        #[cfg(feature = "molio")]
        let captured = page
            .viewport_document_source(&request.url)
            .cloned()
            .map(DocumentSource::Viewport)
            .or(captured);
        if let Some(source) = captured {
            let read = DocumentRead {
                agent: page.renderer_devtools_agent_token(),
                request,
            };
            return pending_read(
                cmd.id,
                owner,
                PendingResourceCommand::Document(Box::new(read), source),
            );
        }
    }
    start_renderer_read(page, cmd.id, owner, request)
}

fn pending_read(
    command_id: Option<u64>,
    owner_scope: CommandOwnerScope,
    read: PendingResourceCommand,
) -> PageCommandTaskStep {
    PageCommandTaskStep::Pending(PendingPageCommandDispatch {
        command_id,
        owner_scope,
        kind: Box::new(PendingPageCommandKind::ReadResource(read)),
    })
}

fn start_renderer_read(
    page: &moli_core::page::Page,
    command_id: Option<u64>,
    owner: CommandOwnerScope,
    request: RendererResourceRequest,
) -> PageCommandTaskStep {
    match page.start_resource_read(request) {
        Ok(pending) => pending_read(command_id, owner, PendingResourceCommand::Renderer(pending)),
        Err(error) => complete_error(format!("Failed to read resource: {error}")),
    }
}

pub(super) fn complete_resource_command(
    conn: &mut CdpConnection,
    command_id: Option<u64>,
    owner: &CommandOwnerScope,
    completed: CompletedResourceCommand,
) -> PageCommandTaskStep {
    let Some(page) = conn.loaded_page_mut_for_owner(owner) else {
        return complete_error(CONTENT_UNAVAILABLE);
    };
    let outcome = match completed {
        CompletedResourceCommand::Renderer(Ok(completion)) => {
            if page.renderer_agent_attachment_id() != completion.renderer_agent_attachment_id() {
                return complete_error(CONTENT_UNAVAILABLE);
            }
            page.finish_resource_read(completion)
        }
        CompletedResourceCommand::Renderer(Err(message)) => Err(message),
        CompletedResourceCommand::Document(read, result) => {
            let DocumentRead { agent, mut request } = read;
            if page.renderer_devtools_agent_token() != agent {
                return complete_error(CONTENT_UNAVAILABLE);
            }
            match (request.search.as_mut(), result) {
                (Some(search), Ok(RendererResourceOutcome::Content { content, .. })) => {
                    // Regex matching still belongs to the renderer's isolated V8 context.
                    search.content = Some(content);
                    return start_renderer_read(page, command_id, owner.clone(), request);
                }
                (_, Err(error)) => return complete_error(error),
                (_, result) => result,
            }
        }
    };
    match outcome {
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
