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
    Some(match value.to_ascii_lowercase().as_str() {
        "aliceblue" => (240, 248, 255),
        "antiquewhite" => (250, 235, 215),
        "aqua" => (0, 255, 255),
        "aquamarine" => (127, 255, 212),
        "azure" => (240, 255, 255),
        "beige" => (245, 245, 220),
        "bisque" => (255, 228, 196),
        "black" => (0, 0, 0),
        "blanchedalmond" => (255, 235, 205),
        "blue" => (0, 0, 255),
        "blueviolet" => (138, 43, 226),
        "brown" => (165, 42, 42),
        "burlywood" => (222, 184, 135),
        "cadetblue" => (95, 158, 160),
        "chartreuse" => (127, 255, 0),
        "chocolate" => (210, 105, 30),
        "coral" => (255, 127, 80),
        "cornflowerblue" => (100, 149, 237),
        "cornsilk" => (255, 248, 220),
        "crimson" => (220, 20, 60),
        "cyan" => (0, 255, 255),
        "darkblue" => (0, 0, 139),
        "darkcyan" => (0, 139, 139),
        "darkgoldenrod" => (184, 134, 11),
        "darkgray" | "darkgrey" => (169, 169, 169),
        "darkgreen" => (0, 100, 0),
        "darkkhaki" => (189, 183, 107),
        "darkmagenta" => (139, 0, 139),
        "darkolivegreen" => (85, 107, 47),
        "darkorange" => (255, 140, 0),
        "darkorchid" => (153, 50, 204),
        "darkred" => (139, 0, 0),
        "darksalmon" => (233, 150, 122),
        "darkseagreen" => (143, 188, 143),
        "darkslateblue" => (72, 61, 139),
        "darkslategray" | "darkslategrey" => (47, 79, 79),
        "darkturquoise" => (0, 206, 209),
        "darkviolet" => (148, 0, 211),
        "deeppink" => (255, 20, 147),
        "deepskyblue" => (0, 191, 255),
        "dimgray" | "dimgrey" => (105, 105, 105),
        "dodgerblue" => (30, 144, 255),
        "firebrick" => (178, 34, 34),
        "floralwhite" => (255, 250, 240),
        "forestgreen" => (34, 139, 34),
        "fuchsia" => (255, 0, 255),
        "gainsboro" => (220, 220, 220),
        "ghostwhite" => (248, 248, 255),
        "gold" => (255, 215, 0),
        "goldenrod" => (218, 165, 32),
        "gray" | "grey" => (128, 128, 128),
        "green" => (0, 128, 0),
        "greenyellow" => (173, 255, 47),
        "honeydew" => (240, 255, 240),
        "hotpink" => (255, 105, 180),
        "indianred" => (205, 92, 92),
        "indigo" => (75, 0, 130),
        "ivory" => (255, 255, 240),
        "khaki" => (240, 230, 140),
        "lavender" => (230, 230, 250),
        "lavenderblush" => (255, 240, 245),
        "lawngreen" => (124, 252, 0),
        "lemonchiffon" => (255, 250, 205),
        "lightblue" => (173, 216, 230),
        "lightcoral" => (240, 128, 128),
        "lightcyan" => (224, 255, 255),
        "lightgoldenrodyellow" => (250, 250, 210),
        "lightgray" | "lightgrey" => (211, 211, 211),
        "lightgreen" => (144, 238, 144),
        "lightpink" => (255, 182, 193),
        "lightsalmon" => (255, 160, 122),
        "lightseagreen" => (32, 178, 170),
        "lightskyblue" => (135, 206, 250),
        "lightslategray" | "lightslategrey" => (119, 136, 153),
        "lightsteelblue" => (176, 196, 222),
        "lightyellow" => (255, 255, 224),
        "lime" => (0, 255, 0),
        "limegreen" => (50, 205, 50),
        "linen" => (250, 240, 230),
        "magenta" => (255, 0, 255),
        "maroon" => (128, 0, 0),
        "mediumaquamarine" => (102, 205, 170),
        "mediumblue" => (0, 0, 205),
        "mediumorchid" => (186, 85, 211),
        "mediumpurple" => (147, 112, 219),
        "mediumseagreen" => (60, 179, 113),
        "mediumslateblue" => (123, 104, 238),
        "mediumspringgreen" => (0, 250, 154),
        "mediumturquoise" => (72, 209, 204),
        "mediumvioletred" => (199, 21, 133),
        "midnightblue" => (25, 25, 112),
        "mintcream" => (245, 255, 250),
        "mistyrose" => (255, 228, 225),
        "moccasin" => (255, 228, 181),
        "navajowhite" => (255, 222, 173),
        "navy" => (0, 0, 128),
        "oldlace" => (253, 245, 230),
        "olive" => (128, 128, 0),
        "olivedrab" => (107, 142, 35),
        "orange" => (255, 165, 0),
        "orangered" => (255, 69, 0),
        "orchid" => (218, 112, 214),
        "palegoldenrod" => (238, 232, 170),
        "palegreen" => (152, 251, 152),
        "paleturquoise" => (175, 238, 238),
        "palevioletred" => (219, 112, 147),
        "papayawhip" => (255, 239, 213),
        "peachpuff" => (255, 218, 185),
        "peru" => (205, 133, 63),
        "pink" => (255, 192, 203),
        "plum" => (221, 160, 221),
        "powderblue" => (176, 224, 230),
        "purple" => (128, 0, 128),
        "rebeccapurple" => (102, 51, 153),
        "red" => (255, 0, 0),
        "rosybrown" => (188, 143, 143),
        "royalblue" => (65, 105, 225),
        "saddlebrown" => (139, 69, 19),
        "salmon" => (250, 128, 114),
        "sandybrown" => (244, 164, 96),
        "seagreen" => (46, 139, 87),
        "seashell" => (255, 245, 238),
        "sienna" => (160, 82, 45),
        "silver" => (192, 192, 192),
        "skyblue" => (135, 206, 235),
        "slateblue" => (106, 90, 205),
        "slategray" | "slategrey" => (112, 128, 144),
        "snow" => (255, 250, 250),
        "springgreen" => (0, 255, 127),
        "steelblue" => (70, 130, 180),
        "tan" => (210, 180, 140),
        "teal" => (0, 128, 128),
        "thistle" => (216, 191, 216),
        "tomato" => (255, 99, 71),
        "turquoise" => (64, 224, 208),
        "violet" => (238, 130, 238),
        "wheat" => (245, 222, 179),
        "white" => (255, 255, 255),
        "whitesmoke" => (245, 245, 245),
        "yellow" => (255, 255, 0),
        "yellowgreen" => (154, 205, 50),
        _ => return None,
    })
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
