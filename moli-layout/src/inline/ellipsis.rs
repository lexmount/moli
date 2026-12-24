use parley::{Layout, PositionedLayoutItem};

use crate::{
    PaintPoint, ResolvedLayoutStyle, stylo_to_parley::TextBrush, text::ParleyDocumentServices,
};

use super::InlineLinePlacement;

#[derive(Debug)]
pub(crate) struct InlineEllipsis {
    kind: EllipsisKind,
    marker: Layout<TextBrush>,
}

#[derive(Debug)]
enum EllipsisKind {
    Clamp { limit: usize, show: bool },
    End(Option<TextCut>),
}

/// The first partially or fully elided glyph run, in visual item order.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextCut {
    pub(crate) item: usize,
    pub(crate) glyphs: usize,
    pub(crate) x: f32,
}

impl InlineEllipsis {
    pub(super) fn new(
        style: &ResolvedLayoutStyle,
        can_clamp: bool,
        parley: &mut ParleyDocumentServices,
    ) -> Option<Self> {
        let kind = if let Some(limit) = style.legacy_line_clamp().filter(|_| can_clamp) {
            EllipsisKind::Clamp { limit, show: false }
        } else if style.end_ellipsis() {
            EllipsisKind::End(None)
        } else {
            return None;
        };
        let text = "…";
        let mut text_style = style.parley_text_style();
        parley.resolve_font_families(&mut text_style, text.chars().next());
        let mut builder =
            parley
                .layout_context
                .style_run_builder(&mut parley.font_context, text, 1.0, true);
        let style = builder.push_style(text_style);
        builder.push_style_run(style, 0..text.len());
        let mut marker = builder.build(text);
        marker.break_all_lines(None);
        Some(Self { kind, marker })
    }

    pub(super) fn limit(&self) -> Option<usize> {
        match self.kind {
            EllipsisKind::Clamp { limit, .. } => Some(limit),
            EllipsisKind::End(_) => None,
        }
    }

    pub(super) fn text_cut(&self) -> Option<TextCut> {
        match self.kind {
            EllipsisKind::End(cut) => cut,
            EllipsisKind::Clamp { .. } => None,
        }
    }

    pub(crate) fn place(&mut self, layout: &Layout<TextBrush>, show_clamp: bool) {
        match &mut self.kind {
            EllipsisKind::Clamp { show, .. } => *show = show_clamp,
            EllipsisKind::End(cut) => *cut = end_cut(layout, self.marker.width()),
        }
    }

    pub(super) fn marker_reservation(
        &self,
        layout: &Layout<TextBrush>,
        available_width: f32,
    ) -> Option<(usize, f32)> {
        let limit = self.limit()?;
        let width = self.marker.width();
        (width > 0.0
            && width <= available_width
            && layout.lines().skip(limit).any(|line| !line.is_empty()))
        .then_some((limit - 1, width))
    }

    pub(super) fn marker_layout(
        &self,
        layout: &Layout<TextBrush>,
        placements: &[InlineLinePlacement],
    ) -> Option<(&Layout<TextBrush>, PaintPoint)> {
        let limit = match self.kind {
            EllipsisKind::End(Some(cut)) => {
                let y = placements.first()?.baseline - self.marker.first_baseline()?;
                return Some((&self.marker, PaintPoint::new(cut.x, y)));
            }
            EllipsisKind::Clamp { limit, show: true } if limit < layout.len() => limit,
            _ => return None,
        };
        let line = layout.get(limit - 1)?;
        let metrics = line.metrics();
        let visible_advance = line
            .items()
            .map(|item| match item {
                PositionedLayoutItem::GlyphRun(run) => run.advance(),
                PositionedLayoutItem::InlineBox(inline) => inline.width,
            })
            .sum::<f32>()
            - metrics.hanging_advance;
        // A single unbreakable item may exceed the reserved width.
        let reserved_width = metrics.inline_max_coord - metrics.inline_min_coord;
        let tolerance = reserved_width.abs().max(1.0) * f32::EPSILON * 8.0;
        if visible_advance > reserved_width + tolerance {
            return None;
        }
        let mut x = metrics.inline_min_coord + metrics.offset;
        if layout.is_rtl() {
            x += metrics.hanging_advance - self.marker.width();
        } else {
            x += visible_advance;
        }
        let y = placements.get(limit - 1)?.baseline - self.marker.first_baseline()?;
        Some((&self.marker, PaintPoint::new(x, y)))
    }
}

/// Keep the accepted line intact for scroll geometry, hit testing, and ranges.
/// Only paint needs a shorter prefix. A positioned cluster includes the widths
/// of any preceding boxes, e.g. a list number before the text.
fn end_cut(layout: &Layout<TextBrush>, marker_width: f32) -> Option<TextCut> {
    if layout.len() != 1 || layout.is_rtl() || marker_width <= 0.0 {
        return None;
    }
    let line = layout.get(0)?;
    let metrics = line.metrics();
    let end = metrics.inline_max_coord - metrics.inline_min_coord;
    let tolerance = end.abs().max(1.0) * f32::EPSILON * 8.0;
    if metrics.offset + metrics.advance - metrics.hanging_advance <= end + tolerance {
        return None;
    }
    let available = end - marker_width + tolerance;
    let mut glyphs = 0;
    let mut clusters = line.positioned_visual_clusters().peekable();
    let x = loop {
        let (mut cluster, x) = clusters.next()?;
        let mut right = x + cluster.advance();
        // The glyph-bearing grapheme comes last in an embedded RTL ligature.
        // Keep the entire ligature on the same side of the cut.
        if cluster.is_rtl() {
            while cluster.is_ligature_continuation() {
                let (next, offset) = clusters.next()?;
                right = offset + next.advance();
                cluster = next;
            }
        } else if cluster.is_ligature_start() {
            while let Some((next, offset)) =
                clusters.next_if(|(next, _)| !next.is_rtl() && next.is_ligature_continuation())
            {
                right = offset + next.advance();
            }
        }
        if right > available {
            // The first item must be clipped rather than replaced.
            if x > available || (glyphs == 0 && x <= metrics.offset) {
                return None;
            }
            break metrics.inline_min_coord + x;
        }
        glyphs += cluster.glyphs().count();
    };
    for (item, positioned) in line.items().enumerate() {
        if let PositionedLayoutItem::GlyphRun(run) = positioned {
            let count = run.glyphs().take(glyphs + 1).count();
            if glyphs < count {
                return Some(TextCut { item, glyphs, x });
            }
            glyphs -= count;
        }
    }
    None
}
