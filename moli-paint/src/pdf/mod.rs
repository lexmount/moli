//! Native PDF output from owned paint snapshots. Layout and shaping remain in Moli.
//!
//! PDF pages are bands of a print layout. Unsupported
//! effects are rasterized at their own clipped bounds; ordinary text stays text.

mod image;
mod index;
mod links;
mod pages;
mod primitives;
mod text;
mod validation;

use std::{collections::BTreeSet, fmt, ops::RangeInclusive};

use krilla::{Document, geom::Size, page::PageSettings};
use moli_layout::{PaintRect, PaintSnapshot, PrintBreaks};
use peniko::kurbo::{Affine, Rect};

use pages::PdfPages;
use primitives::PdfPainter;

/// Page geometry in PDF points (72 per inch). Ranges are zero-based and inclusive.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfOptions {
    pub width: f64,
    pub height: f64,
    pub margin_top: f64,
    pub margin_bottom: f64,
    pub margin_left: f64,
    pub margin_right: f64,
    pub scale: f64,
    pub page_ranges: Vec<RangeInclusive<usize>>,
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            width: 612.0,
            height: 792.0,
            margin_top: 72.0 / 2.54,
            margin_bottom: 72.0 / 2.54,
            margin_left: 72.0 / 2.54,
            margin_right: 72.0 / 2.54,
            scale: 1.0,
            page_ranges: Vec::new(),
        }
    }
}

impl PdfOptions {
    pub fn printable_size(&self) -> (f64, f64) {
        (
            self.width - self.margin_left - self.margin_right,
            self.height - self.margin_top - self.margin_bottom,
        )
    }

    pub fn validate(&self) -> Result<(), PdfError> {
        let (width, height) = self.printable_size();
        if [self.width, self.height, width, height]
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0)
            || [
                self.margin_top,
                self.margin_right,
                self.margin_bottom,
                self.margin_left,
            ]
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
            || self.width > 14_400.0
            || self.height > 14_400.0
            || !(0.1..=2.0).contains(&self.scale)
        {
            return Err(PdfError::InvalidParameters);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum PdfError {
    InvalidParameters,
    PageRangeExceeded,
    Paint(crate::PaintError),
    Encoding(String),
}

impl fmt::Display for PdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParameters => f.write_str("invalid print parameters"),
            Self::PageRangeExceeded => f.write_str("Page range exceeds page count"),
            Self::Paint(error) => error.fmt(f),
            Self::Encoding(message) => write!(f, "Printing failed: {message}"),
        }
    }
}
impl std::error::Error for PdfError {}
impl From<crate::PaintError> for PdfError {
    fn from(error: crate::PaintError) -> Self {
        Self::Paint(error)
    }
}

/// Writes embedded, subsetted fonts and native drawing commands. Device pixel
/// ratio does not affect page geometry. Fits an existing snapshot to the paper.
pub fn pdf_snapshot(snapshot: &PaintSnapshot, options: &PdfOptions) -> Result<Vec<u8>, PdfError> {
    encode(snapshot, options, None)
}

/// Prints a page-width layout. `points_per_pixel` includes the print scale and
/// any paper fitting already applied to the margins in `options`.
pub fn pdf_print_snapshot(
    snapshot: &PaintSnapshot,
    options: &PdfOptions,
    breaks: &PrintBreaks,
    points_per_pixel: f64,
) -> Result<Vec<u8>, PdfError> {
    encode(snapshot, options, Some((breaks, points_per_pixel)))
}

fn encode(
    snapshot: &PaintSnapshot,
    options: &PdfOptions,
    print: Option<(&PrintBreaks, f64)>,
) -> Result<Vec<u8>, PdfError> {
    crate::validation::validate_fragment_stream(snapshot)?;
    validation::validate(snapshot)?;
    let width = f64::from(snapshot.surface.css_width);
    let height = f64::from(snapshot.surface.css_height);
    let (printable_width, printable_height) = options.printable_size();
    options.validate()?;
    if [width, height]
        .iter()
        .any(|value| !value.is_finite() || *value <= 0.0)
    {
        return Err(PdfError::InvalidParameters);
    }
    let (scale, pages) = if let Some((breaks, points_per_pixel)) = print {
        if !points_per_pixel.is_finite() || points_per_pixel <= 0.0 {
            return Err(PdfError::InvalidParameters);
        }
        let scale = points_per_pixel.min(printable_width / width);
        let pages = PdfPages::paginated(height, printable_height / scale, breaks)?;
        (scale, pages)
    } else {
        let scale = printable_width * options.scale / width;
        let pages = PdfPages::uniform(height, printable_height / scale)?;
        (scale, pages)
    };
    let page_count = pages.len();
    let selected: BTreeSet<usize> = if options.page_ranges.is_empty() {
        (0..page_count).collect()
    } else {
        options
            .page_ranges
            .iter()
            .flat_map(|range| *range.start()..=(*range.end()).min(page_count - 1))
            .collect()
    };
    if selected.is_empty() {
        return Err(PdfError::PageRangeExceeded);
    }
    let mut document = Document::new();
    let mut fonts = text::FontCache::default();
    let mut images = std::collections::HashMap::new();
    let (canvas, contents) = if print.is_some() {
        snapshot.split_print_canvas()
    } else {
        (&[][..], snapshot.fragments.as_slice())
    };
    let canvas_scopes = primitives::scope_ends(canvas)?;
    let scopes = primitives::scope_ends(contents)?;
    let mut index = (selected.len() > 1).then(|| {
        primitives::paint_index(
            snapshot,
            contents,
            &scopes,
            printable_width / scale,
            pages.band(page_count - 1).end,
            &mut fonts.glyphs,
        )
    });
    let regions = links::collect(snapshot)?;
    let selected = selected
        .into_iter()
        .enumerate()
        .map(|(output, original)| (original, output))
        .collect();
    let mut page_links = links::PageLinks {
        regions: &regions,
        index: links::page_index(&regions),
        selected: &selected,
        pages: &pages,
        scale,
        options,
    };
    for &page_index in selected.keys() {
        let band = pages.band(page_index);
        let source = Rect::new(0.0, band.start, printable_width / scale, band.end);
        let mut page = document.start_page_with(
            PageSettings::from_wh(options.width as f32, options.height as f32)
                .ok_or(PdfError::InvalidParameters)?,
        );
        let mut surface = page.surface();
        let transform = primitives::transform(
            Affine::translate((options.margin_left, options.margin_top - band.start * scale))
                * Affine::scale(scale),
        );
        let page_area = Rect::new(
            options.margin_left,
            options.margin_top,
            options.width - options.margin_right,
            options.height - options.margin_bottom,
        );
        if print.is_some() {
            primitives::fill_rect(&mut surface, page_area, snapshot.canvas_color);
        }
        let mut paint = |source,
                         target,
                         fragments: &[moli_layout::PaintFragment],
                         scopes: &[_],
                         index: Option<&mut index::PageIndex>,
                         fill_canvas| {
            surface.push_clip_path(
                &primitives::path(&target).ok_or(PdfError::InvalidParameters)?,
                &Default::default(),
            );
            surface.push_transform(&transform);
            let mut painter = PdfPainter::new(
                &mut surface,
                snapshot,
                source,
                scale,
                &pages,
                page_index,
                &mut fonts,
                &mut images,
            );
            if fill_canvas {
                painter.fill_canvas();
            }
            let result = if let Some(index) = index {
                painter.paint(fragments, scopes, index.advance(source.y0..source.y1))
            } else {
                painter.paint(fragments, scopes, 0..fragments.len())
            };
            drop(painter);
            surface.pop();
            surface.pop();
            result
        };
        if !canvas.is_empty() {
            let canvas_source = Rect::new(
                0.0,
                band.start,
                source.x1,
                band.start + printable_height / scale,
            );
            paint(
                canvas_source,
                page_area,
                canvas,
                &canvas_scopes,
                None,
                false,
            )?;
        }
        let band_area = Rect::new(
            page_area.x0,
            page_area.y0,
            page_area.x1,
            page_area.y0 + (band.end - band.start) * scale,
        );
        paint(
            source,
            band_area,
            contents,
            &scopes,
            index.as_mut(),
            print.is_none(),
        )?;
        surface.finish();
        page_links.append(&mut page, source)?;
        page.finish();
    }
    let mut bytes = document
        .finish()
        .map_err(|error| PdfError::Encoding(format!("{error:?}")))?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn rect(rect: PaintRect) -> Rect {
    Rect::new(
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.x + rect.width),
        f64::from(rect.y + rect.height),
    )
}

fn image_size(width: u32, height: u32) -> Result<Size, PdfError> {
    Size::from_wh(width as f32, height as f32).ok_or(PdfError::InvalidParameters)
}

#[cfg(test)]
mod links_tests;
#[cfg(test)]
mod tests;
