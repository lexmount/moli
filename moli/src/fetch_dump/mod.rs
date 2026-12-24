mod document;
mod dom;
mod node_details;
mod pdf;
mod screenshot;
mod semantic;

#[cfg(test)]
mod tests;

use anyhow::{Result, anyhow, bail};
use moli_core::{
    LayoutPolicy,
    page::{Page, RendererScreenshotRegion, SubresourceResponseWaitCriteria},
    runtime::{RawDocument, RawDocumentFetchPolicy, RawDocumentPageRequired},
};

use crate::{
    cli::{DumpFormat, StripOptions},
    config::FetchCommandConfig,
    network_trace::{NetworkTraceConfigSummary, NetworkTraceOptions},
};

pub use node_details::summarize_node_details_async;

pub(crate) fn validate_layout(dump: Option<DumpFormat>, policy: LayoutPolicy) -> Result<()> {
    if policy.uses_real_layout() {
        return Ok(());
    }
    let name = match dump {
        Some(DumpFormat::Pdf) => "pdf",
        Some(DumpFormat::Screenshot) => "screenshot",
        Some(DumpFormat::ScreenshotFull) => "screenshot_full",
        _ => return Ok(()),
    };
    Err(layout_disabled_error(name))
}

fn layout_disabled_error(dump_mode: &str) -> anyhow::Error {
    anyhow!(
        "--dump {dump_mode} requires --lazy or --realtime (MOLI_LAYOUT=true or MOLI_REALTIME=true)"
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RawDocumentOutputPolicy {
    Passthrough,
    Json,
    Markdown,
    RequiresPage(DumpFormat),
}

impl RawDocumentOutputPolicy {
    pub(crate) fn from_command(command: &FetchCommandConfig) -> Self {
        match command.dump_mode {
            None => Self::Passthrough,
            Some(DumpFormat::Json) => Self::Json,
            Some(DumpFormat::Markdown) => Self::Markdown,
            Some(format) => Self::RequiresPage(format),
        }
    }

    pub(crate) const fn fetch_policy(self) -> RawDocumentFetchPolicy {
        match self {
            Self::Passthrough | Self::Json => RawDocumentFetchPolicy::Materialize,
            Self::Markdown => {
                RawDocumentFetchPolicy::MaterializeSuccessfulTypes(document::MIME_TYPES)
            }
            Self::RequiresPage(_) => RawDocumentFetchPolicy::RequirePage,
        }
    }

    pub(crate) fn map_fetch_error(self, error: anyhow::Error) -> anyhow::Error {
        if error.is::<RawDocumentPageRequired>()
            && let Self::RequiresPage(format) = self
        {
            return raw_document_requires_page_error(format);
        }
        error
    }
}

pub async fn render_page_output_async(
    page: &mut Page,
    command: &FetchCommandConfig,
) -> Result<Vec<u8>> {
    match command.dump_mode.unwrap_or(DumpFormat::Html) {
        DumpFormat::Screenshot => {
            screenshot::render_screenshot(page, RendererScreenshotRegion::Viewport, "screenshot")
                .await
        }
        DumpFormat::ScreenshotFull => {
            screenshot::render_screenshot(
                page,
                RendererScreenshotRegion::FullDocument,
                "screenshot_full",
            )
            .await
        }
        DumpFormat::Pdf => pdf::render_pdf(page).await,
        _ => render_page_dump_async(page, command)
            .await
            .map(String::into_bytes),
    }
}

pub async fn render_page_dump_async(
    page: &mut Page,
    command: &FetchCommandConfig,
) -> Result<String> {
    let dump_mode = command.dump_mode.unwrap_or(DumpFormat::Html);
    render_page_dump_with_trace_config_async(
        page,
        dump_mode,
        command.strip,
        command.with_base,
        command.with_frames,
        command.trace_network,
        command.response_wait.as_ref(),
        command.network_trace_config.as_ref(),
        NetworkTraceOptions {
            include_matched_response_body: command.trace_matched_response_body,
        },
    )
    .await
}

pub(crate) fn render_raw_document_output(
    raw: &RawDocument,
    policy: RawDocumentOutputPolicy,
) -> Result<Vec<u8>> {
    match policy {
        RawDocumentOutputPolicy::Passthrough => Ok(raw.body_bytes().to_vec()),
        RawDocumentOutputPolicy::Markdown if raw.body_bytes().is_empty() => {
            Err(raw_document_requires_page_error(DumpFormat::Markdown))
        }
        RawDocumentOutputPolicy::Markdown => document::markdown(raw.body_bytes()),
        RawDocumentOutputPolicy::Json => {
            let redirect_chain = raw.navigation_redirect_chain().to_vec();
            let payload = dom::render_raw_json_payload(
                raw.final_url().as_str(),
                raw.status(),
                raw.headers(),
                &redirect_chain,
                raw.body_bytes(),
            )?;
            Ok(payload.into_bytes())
        }
        RawDocumentOutputPolicy::RequiresPage(format) => {
            Err(raw_document_requires_page_error(format))
        }
    }
}

fn raw_document_requires_page_error(format: DumpFormat) -> anyhow::Error {
    match format {
        DumpFormat::Html => {
            anyhow!("--dump html requires a renderable HTML document, not a raw download")
        }
        DumpFormat::Json => unreachable!("JSON output accepts raw documents"),
        DumpFormat::Markdown
        | DumpFormat::Screenshot
        | DumpFormat::ScreenshotFull
        | DumpFormat::Pdf
        | DumpFormat::SemanticTree
        | DumpFormat::SemanticTreeText => {
            anyhow!(
                "raw download output only supports automatic output, --dump json, or --dump markdown for successful PDF and DOCX downloads"
            )
        }
    }
}

pub async fn render_page_dump_with_options_async(
    page: &mut Page,
    dump_mode: DumpFormat,
    strip: StripOptions,
    with_base: bool,
    with_frames: bool,
    trace_network: bool,
    response_wait: Option<&SubresourceResponseWaitCriteria>,
) -> Result<String> {
    render_page_dump_with_trace_config_async(
        page,
        dump_mode,
        strip,
        with_base,
        with_frames,
        trace_network,
        response_wait,
        None,
        NetworkTraceOptions::default(),
    )
    .await
}

async fn render_page_dump_with_trace_config_async(
    page: &mut Page,
    dump_mode: DumpFormat,
    strip: StripOptions,
    with_base: bool,
    with_frames: bool,
    trace_network: bool,
    response_wait: Option<&SubresourceResponseWaitCriteria>,
    network_trace_config: Option<&NetworkTraceConfigSummary>,
    network_trace_options: NetworkTraceOptions,
) -> Result<String> {
    match dump_mode {
        DumpFormat::Json => {
            dom::render_json(
                page,
                strip,
                with_base,
                with_frames,
                trace_network,
                response_wait,
                network_trace_config,
                network_trace_options,
            )
            .await
        }
        DumpFormat::Html => dom::render_html(page, strip, with_base, with_frames).await,
        DumpFormat::Markdown => dom::render_markdown(page, strip, with_frames).await,
        DumpFormat::Screenshot | DumpFormat::ScreenshotFull | DumpFormat::Pdf => {
            bail!("binary dump formats are only supported by the fetch CLI output path")
        }
        DumpFormat::SemanticTree => semantic::render_json(page, with_frames).await,
        DumpFormat::SemanticTreeText => semantic::render_text(page, with_frames).await,
    }
}
