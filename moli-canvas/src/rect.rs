use crate::types::{CanvasRect, surface_matches_len};

/// Serialize an 8-bit sRGB color for the Canvas 2D style getter.
pub fn serialize_srgb_color([red, green, blue, alpha]: [u8; 4]) -> String {
    if alpha == u8::MAX {
        return format!("#{red:02x}{green:02x}{blue:02x}");
    }

    let fraction = f64::from(alpha) / 255.0;
    let hundredths = (fraction * 100.0).round() / 100.0;
    let alpha = if (hundredths * 255.0).round() as u8 == alpha {
        hundredths
    } else {
        (fraction * 1000.0).round() / 1000.0
    };
    format!("rgba({red}, {green}, {blue}, {alpha})")
}

/// Resolve a CSS named color without parsing color expressions.
pub fn css_named_color_rgb(value: &str) -> Option<(u8, u8, u8)> {
    cssparser::color::parse_named_color(value).ok()
}

#[test]
fn named_colors_are_ascii_insensitive_and_exclude_color_expressions() {
    assert_eq!(css_named_color_rgb("ReBeCcAPuRpLe"), Some((102, 51, 153)));
    assert_eq!(
        css_named_color_rgb("darkgrey"),
        css_named_color_rgb("darkgray")
    );
    for value in ["transparent", "currentColor", "rgb(255 0 0)", " red "] {
        assert_eq!(css_named_color_rgb(value), None);
    }
}

pub fn normalize_rect(x: f64, y: f64, width: f64, height: f64) -> Option<CanvasRect> {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
        return None;
    }
    let left = if width >= 0.0 { x } else { x + width };
    let top = if height >= 0.0 { y } else { y + height };
    let right = if width >= 0.0 { x + width } else { x };
    let bottom = if height >= 0.0 { y + height } else { y };
    Some((
        left.floor() as i32,
        top.floor() as i32,
        right.ceil() as i32,
        bottom.ceil() as i32,
    ))
}

/// Clear a rectangle whose four corners are in winding order in bitmap space.
pub fn clear_transformed_rect(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    corners: [(f64, f64); 4],
) {
    if !surface_matches_len(pixels, width, height) {
        return;
    }
    transformed_rect_spans(width, height, corners, |span| {
        pixels[span.start * 4..span.end * 4].fill(0);
    });
}

pub(crate) fn transformed_rect_spans(
    width: u32,
    height: u32,
    corners: [(f64, f64); 4],
    mut visit: impl FnMut(std::ops::Range<usize>),
) {
    if width == 0
        || height == 0
        || corners
            .iter()
            .any(|(x, y)| !x.is_finite() || !y.is_finite())
    {
        return;
    }

    // A transformed rectangle covers one contiguous span per scanline. Intersect
    // at pixel centers so a rotated or sheared clear leaves the corners intact.
    let rows = corners.map(|(_, y)| (y.round() as u32).min(height));
    let top = *rows.iter().min().unwrap();
    let bottom = *rows.iter().max().unwrap();
    for row in top..bottom {
        let center = f64::from(row) + 0.5;
        let (mut left, mut right) = (width, 0);
        let mut previous = corners[3];
        for (x, y) in corners {
            let (x0, y0) = previous;
            previous = (x, y);
            if (y0 < center) == (y < center) {
                continue;
            }
            let crossing = x0 + (x - x0) * ((center - y0) / (y - y0));
            let edge = (crossing.round() as u32).min(width);
            left = left.min(edge);
            right = right.max(edge);
        }
        if left < right {
            let start = row as usize * width as usize;
            visit(start + left as usize..start + right as usize);
        }
    }
}

pub fn paint_rect(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    rect: CanvasRect,
    rgba: [u8; 4],
) {
    if !surface_matches_len(pixels, canvas_width, canvas_height) {
        return;
    }
    let (left, top, right, bottom) = rect;
    if left >= right || top >= bottom {
        return;
    }
    let start_x = left.max(0).min(canvas_width as i32) as u32;
    let start_y = top.max(0).min(canvas_height as i32) as u32;
    let end_x = right.max(0).min(canvas_width as i32) as u32;
    let end_y = bottom.max(0).min(canvas_height as i32) as u32;
    for y in start_y..end_y {
        for x in start_x..end_x {
            let index = ((y * canvas_width + x) * 4) as usize;
            pixels[index..index + 4].copy_from_slice(&rgba);
        }
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn clipped_spans_are_independent_of_winding_and_pixel_format() {
        let corners = [(-1., 0.), (2., 0.), (4., 2.), (1., 2.)];
        let mut reversed = corners;
        reversed.reverse();
        for points in [corners, reversed] {
            let mut spans = Vec::new();
            transformed_rect_spans(3, 3, points, |range| spans.push(range));
            assert_eq!(spans, [0..3, 4..6]);
            let mut pixels = [255; 36];
            clear_transformed_rect(&mut pixels, 3, 3, points);
            for (index, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                let clear = spans.iter().any(|range| range.contains(&index));
                assert_eq!(*pixel, if clear { [0; 4] } else { [255; 4] });
            }
        }
    }

    #[test]
    fn empty_or_nonfinite_rectangles_emit_no_spans() {
        let corners = [(0., 0.), (3., 0.), (3., 3.), (0., 3.)];
        for (width, height) in [(0, 3), (3, 0)] {
            transformed_rect_spans(width, height, corners, |_| panic!("empty surface"));
        }
        let mut bad = corners;
        bad[2].1 = f64::NAN;
        transformed_rect_spans(3, 3, bad, |_| panic!("invalid geometry"));
        let mut short = [7; 16];
        clear_transformed_rect(&mut short, 3, 3, corners);
        assert_eq!(short, [7; 16]);
    }
}
