//! The rasterizer has no error path for an outline that cannot be drawn: it ends
//! the process, and with it every other page. Fonts from a page are checked here
//! before they are used.

use parley::FontData;
use skrifa::{
    FontRef, GlyphId, MetadataProvider, OutlineGlyph,
    outline::{
        Hinting, OutlineGlyphFormat,
        pen::{NullPen, PathStyle},
    },
    prelude::{LocationRef, Size},
    raw::{FileRef, TableProvider, tables::glyf::SimpleGlyphFlags},
};

use super::WebFontRegistrationError;

/// Composite glyphs can repeat a large outline thousands of times. The bound is
/// about three times what a variable font with 65,535 CJK glyphs needs.
const MAX_OUTLINE_MEMORY: usize = 1 << 30;

pub(super) fn validate_glyph_outlines(sfnt_bytes: &[u8]) -> Result<(), WebFontRegistrationError> {
    let mut memory_left = MAX_OUTLINE_MEMORY;
    let is_drawable = FileRef::new(sfnt_bytes).is_ok_and(|file| {
        file.fonts()
            .all(|font| font.is_ok_and(|font| can_draw_every_glyph(&font, &mut memory_left)))
    });

    is_drawable
        .then_some(())
        .ok_or(WebFontRegistrationError::UnsupportedPayload)
}

/// Shaping passes on glyph ids that the font only mentions, for example in its
/// character map. Ids from this count on have no checked outline.
pub(crate) fn glyph_count(font: &FontData) -> u32 {
    FontRef::from_index(font.data.as_ref(), font.index)
        .map(|font| declared_glyph_count(&font))
        .unwrap_or_default()
}

fn declared_glyph_count(font: &FontRef<'_>) -> u32 {
    font.selected_maxp()
        .map(|maxp| maxp.num_glyphs())
        .unwrap_or_default()
}

fn can_draw_every_glyph(font: &FontRef<'_>, memory_left: &mut usize) -> bool {
    let outlines = font.outline_glyphs();
    // The components of a VARC glyph depend on the variation, so drawing it once
    // proves nothing about other variations.
    if outlines.format() == Some(OutlineGlyphFormat::Varc) {
        return false;
    }

    (0..declared_glyph_count(font)).all(|id| {
        let glyph = outlines.get(GlyphId::new(id));
        let memory = size_of::<OutlineGlyph<'_>>()
            + glyph
                .as_ref()
                .map_or(0, |glyph| glyph.draw_memory_size(Hinting::None));
        let Some(rest) = memory_left.checked_sub(memory) else {
            return false;
        };
        *memory_left = rest;

        glyph.is_none_or(|glyph| can_draw(&glyph))
    })
}

fn can_draw(glyph: &OutlineGlyph<'_>) -> bool {
    if glyph.format() != OutlineGlyphFormat::Glyf {
        return glyph.draw(Size::unscaled(), &mut NullPen).is_ok();
    }

    // Hinting can turn curve points on and off. That breaks no outline with
    // quadratic curves only, but it can break one with cubic curves, whose flag
    // is reserved in the OpenType specification.
    glyph
        .with_scaled_glyf_outline(Size::unscaled(), LocationRef::default(), None, |outline| {
            outline.to_path(PathStyle::default(), &mut NullPen)?;
            Ok(!outline.flags.iter().any(|flags| {
                SimpleGlyphFlags::from_bits_truncate(flags.to_bits())
                    .contains(SimpleGlyphFlags::CUBIC)
            }))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests;
