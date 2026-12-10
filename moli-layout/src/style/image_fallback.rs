// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{
    InlineDirection, LayoutDisplay, LayoutOverflowMode, PaintBorderColors, PaintBorderStyle,
    PaintBorderStyles, PaintColor, PreferredAspectRatio, ResolvedLayoutStyle,
};
use crate::{LayoutError, LayoutImageFallback};
use taffy::{BlockItemStyle, BoxSizing, CoreStyle, Dimension, Float, LengthPercentage, Rect, Size};

/// Used styles for unavailable HTML images. The decisions follow Blink's
/// HTMLImageFallbackHelper; no author computed style or DOM is mutated.
pub(crate) struct ImageFallbackStyles {
    pub(crate) content: LayoutImageFallback,
    // Keep unavailable-image state small in the recursive box builder. Normal
    // ancestors must not each reserve a full additional style on the stack.
    pub(crate) container: Option<Box<ResolvedLayoutStyle>>,
    pub(crate) show_icon: bool,
}

impl ImageFallbackStyles {
    pub(crate) fn new(
        host: &mut ResolvedLayoutStyle,
        content: LayoutImageFallback,
        resolve_container: impl FnOnce(&ResolvedLayoutStyle) -> Result<ResolvedLayoutStyle, LayoutError>,
    ) -> Result<Self, LayoutError> {
        let mut size = host.numeric().size();
        if content.quirks_mode {
            if size.width.is_auto() {
                size.width = size.height;
            } else if size.height.is_auto() {
                size.height = size.width;
            }
        }
        let has_dimensions = !size.width.is_auto() && !size.height.is_auto();
        let has_ratio_dimensions = host.preferred_aspect_ratio != PreferredAspectRatio::Auto
            && (!size.width.is_auto() || !size.height.is_auto());
        let replaced = (has_dimensions || has_ratio_dimensions)
            && (content.quirks_mode || !content.has_nonempty_alt_attribute);
        let small = [size.width, size.height]
            .into_iter()
            .any(|axis| axis.into_option().is_some_and(|value| value < 18.0));
        let represents_nothing = match content.alt_text.as_deref() {
            Some(text) => text.is_empty(),
            None => !content.has_source,
        };
        let show_icon = if replaced {
            !small
        } else {
            !represents_nothing
        };
        let container = if replaced {
            let mut container = resolve_container(host)?;
            container.force_layout_display(LayoutDisplay::FlowRoot);
            container.numeric.set_size(size);
            container.numeric.set_max_size(host.numeric().max_size());
            container.overflow_clips = true;
            container.overflow_x = LayoutOverflowMode::Hidden;
            container.overflow_y = LayoutOverflowMode::Hidden;
            container.numeric.set_numeric_overflow(taffy::Point {
                x: taffy::Overflow::Hidden,
                y: taffy::Overflow::Hidden,
            });
            container.pointer_events = false;
            if show_icon {
                let zoom = host.effective_zoom();
                let border = LengthPercentage::length(zoom.trunc());
                let padding = LengthPercentage::length(zoom);
                container.numeric.set_border(Rect {
                    left: border,
                    right: border,
                    top: border,
                    bottom: border,
                });
                container.numeric.set_padding(Rect {
                    left: padding,
                    right: padding,
                    top: padding,
                    bottom: padding,
                });
                container.border_colors = PaintBorderColors::all(PaintColor::new(
                    192.0 / 255.0,
                    192.0 / 255.0,
                    192.0 / 255.0,
                    1.0,
                ));
                container.border_styles = PaintBorderStyles::all(PaintBorderStyle::Solid);
                container.numeric.set_box_sizing(BoxSizing::BorderBox);
            }
            Some(Box::new(container))
        } else {
            None
        };
        if content.quirks_mode {
            host.numeric.set_size(size);
        }
        if !replaced && host.display == LayoutDisplay::Inline {
            host.numeric.set_size(Size {
                width: Dimension::auto(),
                height: Dimension::auto(),
            });
            host.preferred_aspect_ratio = PreferredAspectRatio::Auto;
            host.numeric.suppress_aspect_ratio();
        }
        // Blink creates a block-flow LayoutObject for fallback content even
        // with an author flex/grid display. Inline hosts remain atomic inline.
        let display = if host.display.is_inline_level() {
            LayoutDisplay::InlineBlock
        } else {
            LayoutDisplay::FlowRoot
        };
        host.force_layout_display(display);
        host.numeric.adjustments_mut().clear_replaced();
        Ok(Self {
            content,
            container,
            show_icon,
        })
    }
}

impl ResolvedLayoutStyle {
    pub(crate) fn make_broken_image_icon(&mut self) {
        self.force_layout_display(LayoutDisplay::FlowRoot);
        let side = Dimension::length(16.0 * self.effective_zoom());
        self.numeric.set_size(Size {
            width: side,
            height: side,
        });
        let clear = self.numeric().clear();
        self.numeric.set_float_clear(
            if self.direction == InlineDirection::Rtl {
                Float::Right
            } else {
                Float::Left
            },
            clear,
        );
        self.out_of_flow = true;
        self.mark_replaced(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_without_fallback_content_skips_container_style() {
        let mut host = ResolvedLayoutStyle::synthetic(
            LayoutDisplay::Inline,
            taffy::Style::default(),
            PaintColor::TRANSPARENT,
        );
        let content = LayoutImageFallback {
            alt_text: None,
            has_nonempty_alt_attribute: false,
            has_source: false,
            quirks_mode: false,
        };
        let fallback = ImageFallbackStyles::new(&mut host, content, |_| {
            Err(LayoutError::style_resolution("img", "unexpected container"))
        })
        .unwrap();
        assert!(fallback.container.is_none());
        assert!(!fallback.show_icon);
    }
}
