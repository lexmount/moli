use std::rc::Rc;

use moli_core::{
    RendererPageCommand, RendererPageNavigationState, RendererPageReply,
    download::{DownloadBody, non_empty_filename, sanitize_filename},
    page::{Page, RendererPrintToPdfReply, RendererPrintToPdfRequest},
};

use crate::downloads::Downloads;

pub enum PageFormat {
    Markdown,
    Pdf,
}

impl PageFormat {
    pub(super) fn save(
        self,
        downloads: &Rc<Downloads>,
        page: &Page,
        state: &RendererPageNavigationState,
    ) {
        let nav = &state.navigation;
        let (extension, command) = match self {
            PageFormat::Markdown => (
                ".md",
                RendererPageCommand::RenderMarkdown {
                    options: Default::default(),
                },
            ),
            PageFormat::Pdf => (
                ".pdf",
                RendererPageCommand::PrintToPdf(RendererPrintToPdfRequest {
                    // Match Moli's PDF export, including page artwork and @page sizes.
                    print_background: true,
                    prefer_css_page_size: true,
                    ..Default::default()
                }),
            ),
        };
        let title = non_empty_filename(&nav.title)
            .or_else(|| nav.url.host_str())
            .unwrap_or("page");
        let name = page_filename(title, extension);
        // Bind the export to the document that opened the menu. A later navigation
        // must never turn this into a save of the replacement page.
        let pending = page
            .document_command_target(state.document)
            .and_then(|target| target.start(command));
        downloads.enqueue(name.clone(), Some(&nav.url), async move |_, _, cancel| {
            let completion = tokio::select! {
                biased;
                () = cancel.cancelled() => anyhow::bail!("Download canceled"),
                result = pending?.wait() => result?,
            };
            let (reply, _) = completion.into_output().into_reply_and_state();
            let bytes = match reply {
                RendererPageReply::OptionalString(Some(text)) => text.into_bytes(),
                RendererPageReply::PrintToPdf(RendererPrintToPdfReply::Printed(bytes)) => bytes,
                RendererPageReply::PrintToPdf(RendererPrintToPdfReply::Failed(error)) => {
                    anyhow::bail!("{error}")
                }
                RendererPageReply::PrintToPdf(RendererPrintToPdfReply::LayoutDisabled) => {
                    anyhow::bail!("PDF export requires page layout")
                }
                RendererPageReply::PrintToPdf(RendererPrintToPdfReply::NoDocument) => {
                    anyhow::bail!("No document to print")
                }
                _ => anyhow::bail!("Unexpected page export reply"),
            };
            Ok((name, DownloadBody::Buffered(bytes)))
        });
    }
}

fn page_filename(title: &str, extension: &str) -> String {
    let stem = sanitize_filename(&title.replace(['/', '\\'], "-"));
    let stem = non_empty_filename(stem.trim_start_matches('.')).unwrap_or("page");
    let stem = &stem[..stem.floor_char_boundary(255 - extension.len())];
    format!("{stem}{extension}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_filenames_keep_the_extension_and_fit_in_one_path_component() {
        assert_eq!(page_filename(".notes/第一章", ".md"), "notes-第一章.md");
        let name = page_filename(&"页面".repeat(100), ".pdf");
        assert!(name.starts_with("页面") && name.ends_with(".pdf"));
        assert!(name.len() <= 255);
    }
}
