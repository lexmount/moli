//! Native PDF requests, replies and isolated print-layout lifecycle.

use super::PageVm;
use crate::style_engine::StyloStyleEnvironment;
use moli_layout::{LayoutFlushReason, LayoutPassRequest, LayoutViewport, PaintCaptureRequest};
use moli_page_types::LayoutPolicy;
use style::{
    properties::ComputedValues,
    values::computed::{Length, Margin, PageSize, PageSizeOrientation},
};

pub use moli_paint::pdf::PdfOptions as RendererPdfOptions;

const POINTS_PER_CSS_PIXEL: f64 = 72.0 / 96.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RendererPrintToPdfRequest {
    pub options: RendererPdfOptions,
    pub print_background: bool,
    pub prefer_css_page_size: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RendererPrintToPdfReply {
    Printed(Vec<u8>),
    Failed(String),
    LayoutDisabled,
    NoDocument,
}

impl PageVm {
    pub(super) fn print_style_environment_override(&self) -> Option<StyloStyleEnvironment> {
        let media = self.vm().document_runtime.emulated_media();
        if media.media.is_some() {
            return None;
        }
        let mut print = media.clone();
        print.media = Some("print".to_owned());
        Some(StyloStyleEnvironment::from_emulated_media(&print))
    }

    /// Projects print media and encodes PDF without allocating a full-document
    /// bitmap or publishing interactive screen geometry. Both output clients
    /// use this lifecycle, including restoration before any encoding error.
    pub(super) fn print_to_pdf(
        &mut self,
        request: RendererPrintToPdfRequest,
    ) -> anyhow::Result<RendererPrintToPdfReply> {
        use RendererPrintToPdfReply as Reply;
        self.flush_page_action_window(moli_action_window::ActionBarrier::Explicit)?;
        if self.layout_configuration.policy == LayoutPolicy::Mock {
            return Ok(Reply::LayoutDisabled);
        }
        if let Err(error) = request.options.validate() {
            return Ok(Reply::Failed(error.to_string()));
        }
        let environment_override = self.print_style_environment_override();
        let requested = request.options;
        let media_viewport = print_layout_viewport(&requested);
        let default_margins = [
            requested.margin_top,
            requested.margin_right,
            requested.margin_bottom,
            requested.margin_left,
        ]
        .map(|margin| (margin / POINTS_PER_CSS_PIXEL) as f32);
        let mut paper = self
            .vm()
            .print_page_style(media_viewport, environment_override, default_margins)
            .and_then(|style| css_page_options(&requested, &style))
            .unwrap_or_else(|| requested.clone());
        let viewport = print_layout_viewport(&paper);
        let environment_override = if viewport == media_viewport {
            environment_override
        } else {
            Some(
                environment_override
                    .unwrap_or_else(|| {
                        StyloStyleEnvironment::from_emulated_media(
                            self.vm().document_runtime.emulated_media(),
                        )
                    })
                    .with_print_media_size(media_viewport.css_width, media_viewport.css_height),
            )
        };
        let mut points_per_pixel = POINTS_PER_CSS_PIXEL * paper.scale;
        if !request.prefer_css_page_size {
            points_per_pixel *= fit_css_page_to_paper(&mut paper, &requested);
        }
        let result = self.vm_mut().with_fresh_layout_pass_in_environment(
            LayoutPassRequest::with_capture(
                viewport,
                LayoutFlushReason::Print,
                PaintCaptureRequest {
                    include_backgrounds: request.print_background,
                    ..PaintCaptureRequest::print_document()
                },
            ),
            crate::native_bridge::LayoutPublicationRequest::Transient,
            environment_override,
            |pass| {
                Ok((
                    pass.take_paint_snapshot()?,
                    pass.print_breaks.take().unwrap_or_default(),
                ))
            },
        );
        Ok(match result? {
            Some((snapshot, breaks)) => match moli_paint::pdf::pdf_print_snapshot(
                &snapshot,
                &paper,
                &breaks,
                points_per_pixel,
            ) {
                Ok(bytes) => Reply::Printed(bytes),
                Err(error) => Reply::Failed(error.to_string()),
            },
            None => Reply::NoDocument,
        })
    }
}

fn print_layout_viewport(options: &RendererPdfOptions) -> LayoutViewport {
    let (width, height) = options.printable_size();
    let scale = POINTS_PER_CSS_PIXEL * options.scale;
    LayoutViewport::new(
        (width / scale).floor().max(1.0) as u32,
        (height / scale).floor().max(1.0) as u32,
        1.0,
    )
}

fn css_page_options(
    requested: &RendererPdfOptions,
    style: &ComputedValues,
) -> Option<RendererPdfOptions> {
    let mut page = requested.clone();
    match style.get_page().clone_size() {
        PageSize::Auto => {}
        PageSize::Orientation(orientation) => {
            if (page.width > page.height) != (orientation == PageSizeOrientation::Landscape) {
                std::mem::swap(&mut page.width, &mut page.height);
            }
        }
        PageSize::Size(size) => {
            page.width = f64::from(size.width.0.px()) * POINTS_PER_CSS_PIXEL;
            page.height = f64::from(size.height.0.px()) * POINTS_PER_CSS_PIXEL;
        }
    }
    let resolve_margin = |margin: Margin, basis: f64| match margin {
        Margin::LengthPercentage(length) => {
            let basis = Length::new((basis / POINTS_PER_CSS_PIXEL) as f32);
            f64::from(length.resolve(basis).px()) * POINTS_PER_CSS_PIXEL
        }
        _ => 0.0,
    };
    let margins = style.get_margin();
    page.margin_top = resolve_margin(margins.clone_margin_top(), page.height);
    page.margin_right = resolve_margin(margins.clone_margin_right(), page.width);
    page.margin_bottom = resolve_margin(margins.clone_margin_bottom(), page.height);
    page.margin_left = resolve_margin(margins.clone_margin_left(), page.width);
    page.validate().ok()?;
    Some(page)
}

fn fit_css_page_to_paper(page: &mut RendererPdfOptions, paper: &RendererPdfOptions) -> f64 {
    let (mut width, mut height) = (paper.width, paper.height);
    if page.width != page.height && (width > height) != (page.width > page.height) {
        std::mem::swap(&mut width, &mut height);
    }
    let fit = (width / page.width).min(height / page.height).min(1.0);
    let center_x = (width - page.width * fit) * 0.5;
    let center_y = (height - page.height * fit) * 0.5;
    page.margin_top = center_y + page.margin_top * fit;
    page.margin_right = center_x + page.margin_right * fit;
    page.margin_bottom = center_y + page.margin_bottom * fit;
    page.margin_left = center_x + page.margin_left * fit;
    page.width = width;
    page.height = height;
    fit
}
