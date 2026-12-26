use crate::CompositeOperation;
use crate::pixel::{composite_rgba8_over, copy_rgba8_rect, scale_rgba8};
use crate::types::{
    DrawImageBlit, ImageDataRect, Rgba8Rect, ScaleFilter, byte_len, surface_matches_len,
};

pub fn extract_image_data(
    pixels: &[u8],
    canvas_width: u32,
    canvas_height: u32,
    rect: ImageDataRect,
) -> Vec<u8> {
    let (width, height) = (rect.width, rect.height);
    let mut out = vec![0; byte_len(width, height).unwrap_or(0)];
    if !surface_matches_len(pixels, canvas_width, canvas_height) {
        return out;
    }
    let Some((source_rect, dest_x, dest_y)) =
        clipped_source_rect_for_extract(rect, canvas_width, canvas_height)
    else {
        return out;
    };
    let _ = copy_rgba8_rect(
        pixels,
        canvas_width,
        canvas_height,
        source_rect,
        &mut out,
        width,
        height,
        dest_x,
        dest_y,
    );
    out
}

fn clipped_source_rect_for_extract(
    rect: ImageDataRect,
    canvas_width: u32,
    canvas_height: u32,
) -> Option<(Rgba8Rect, u32, u32)> {
    let left = rect.x;
    let top = rect.y;
    let right = left + i64::from(rect.width);
    let bottom = top + i64::from(rect.height);
    let copy_left = left.max(0).min(canvas_width as i64);
    let copy_top = top.max(0).min(canvas_height as i64);
    let copy_right = right.max(0).min(canvas_width as i64);
    let copy_bottom = bottom.max(0).min(canvas_height as i64);
    if copy_left >= copy_right || copy_top >= copy_bottom {
        return None;
    }
    let source_rect = Rgba8Rect::new(
        copy_left as u32,
        copy_top as u32,
        (copy_right - copy_left) as u32,
        (copy_bottom - copy_top) as u32,
    )?;
    Some((
        source_rect,
        (copy_left - left) as u32,
        (copy_top - top) as u32,
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn blit_image_data(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    source: &[u8],
    source_width: u32,
    source_height: u32,
    dx: i32,
    dy: i32,
    dirty_rect: ImageDataRect,
) {
    if !surface_matches_len(pixels, canvas_width, canvas_height)
        || !surface_matches_len(source, source_width, source_height)
        || dirty_rect.width == 0
        || dirty_rect.height == 0
    {
        return;
    }
    let Some((source_rect, dest_x, dest_y)) = clipped_blit_rect(
        source_width,
        source_height,
        canvas_width,
        canvas_height,
        dx,
        dy,
        dirty_rect,
    ) else {
        return;
    };
    let _ = copy_rgba8_rect(
        source,
        source_width,
        source_height,
        source_rect,
        pixels,
        canvas_width,
        canvas_height,
        dest_x,
        dest_y,
    );
}

fn clipped_blit_rect(
    source_width: u32,
    source_height: u32,
    dest_width: u32,
    dest_height: u32,
    dest_x: i32,
    dest_y: i32,
    dirty_rect: ImageDataRect,
) -> Option<(Rgba8Rect, u32, u32)> {
    // Intersect in source coordinates. A source pixel (x, y) is always written
    // to (dest_x + x, dest_y + y), even when the dirty rectangle is clipped.
    let dest_x = i64::from(dest_x);
    let dest_y = i64::from(dest_y);
    let source_left = dirty_rect.x.max(0).max(-dest_x);
    let source_top = dirty_rect.y.max(0).max(-dest_y);
    let source_right = (dirty_rect.x + i64::from(dirty_rect.width))
        .min(i64::from(source_width))
        .min(i64::from(dest_width) - dest_x);
    let source_bottom = (dirty_rect.y + i64::from(dirty_rect.height))
        .min(i64::from(source_height))
        .min(i64::from(dest_height) - dest_y);
    if source_left >= source_right || source_top >= source_bottom {
        return None;
    }
    let source_rect = Rgba8Rect::new(
        source_left as u32,
        source_top as u32,
        (source_right - source_left) as u32,
        (source_bottom - source_top) as u32,
    )?;
    Some((
        source_rect,
        (dest_x + source_left) as u32,
        (dest_y + source_top) as u32,
    ))
}

pub fn blit_draw_image(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    source: &[u8],
    source_width: u32,
    source_height: u32,
    blit: DrawImageBlit,
) {
    blit_draw_image_filtered(
        pixels,
        canvas_width,
        canvas_height,
        source,
        source_width,
        source_height,
        blit,
        ScaleFilter::Nearest,
    );
}

pub fn blit_draw_image_filtered(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    source: &[u8],
    source_width: u32,
    source_height: u32,
    blit: DrawImageBlit,
    filter: ScaleFilter,
) {
    blit_draw_image_composited(
        pixels,
        canvas_width,
        canvas_height,
        source,
        source_width,
        source_height,
        blit,
        filter,
        CompositeOperation::SourceOver,
        1.0,
    );
}

/// Composite the sampled source using the drawing state, including transparent
/// source outside the destination rectangle for unbounded operators.
pub fn blit_draw_image_composited(
    pixels: &mut [u8],
    canvas_width: u32,
    canvas_height: u32,
    source: &[u8],
    source_width: u32,
    source_height: u32,
    blit: DrawImageBlit,
    filter: ScaleFilter,
    operation: CompositeOperation,
    global_alpha: f64,
) {
    if !surface_matches_len(pixels, canvas_width, canvas_height)
        || !surface_matches_len(source, source_width, source_height)
    {
        return;
    }
    // With no clip, a fully transparent source has the same effect inside
    // and outside the destination rectangle. Clear never reads the source.
    if global_alpha == 0.0 || operation == CompositeOperation::Clear {
        if operation.affects_transparent_source() {
            pixels.fill(0);
        }
        return;
    }
    let dest_left = blit.dest_x.floor() as i32;
    let dest_top = blit.dest_y.floor() as i32;
    let dest_right = (blit.dest_x + blit.dest_width).ceil() as i32;
    let dest_bottom = (blit.dest_y + blit.dest_height).ceil() as i32;

    let start_x = dest_left.max(0).min(canvas_width as i32);
    let start_y = dest_top.max(0).min(canvas_height as i32);
    let end_x = dest_right.max(0).min(canvas_width as i32);
    let end_y = dest_bottom.max(0).min(canvas_height as i32);
    if start_x >= end_x || start_y >= end_y {
        if operation.affects_transparent_source() {
            pixels.fill(0);
        }
        return;
    }

    let visible_width = (end_x - start_x) as u32;
    let visible_height = (end_y - start_y) as u32;
    let source_left = blit.source_x + (f64::from(start_x) - blit.dest_x);
    let source_top = blit.source_y + (f64::from(start_y) - blit.dest_y);
    let scaled;
    let (source, source_stride, source_x, source_y) = if blit.source_width == blit.dest_width
        && blit.source_height == blit.dest_height
        && source_left.fract() == 0.0
        && source_top.fract() == 0.0
        && source_left >= 0.0
        && source_top >= 0.0
        && source_left + f64::from(visible_width) <= f64::from(source_width)
        && source_top + f64::from(visible_height) <= f64::from(source_height)
    {
        // Pixel-aligned draws can read the original rows for either filter.
        (
            source,
            source_width,
            source_left as usize,
            source_top as usize,
        )
    } else {
        let Some(resampled) = scale_rgba8(
            source,
            source_width,
            source_height,
            blit,
            start_x,
            start_y,
            visible_width,
            visible_height,
            filter,
        ) else {
            return;
        };
        scaled = resampled;
        (scaled.as_slice(), visible_width, 0, 0)
    };

    let row_bytes = visible_width as usize * 4;
    let source_offset = source_x * 4;
    let dest_offset = start_x as usize * 4;
    let unbounded = operation.affects_transparent_source();
    if unbounded {
        let stride = canvas_width as usize * 4;
        pixels[..start_y as usize * stride].fill(0);
        pixels[end_y as usize * stride..].fill(0);
    }
    let source_rows = source
        .chunks_exact(source_stride as usize * 4)
        .skip(source_y);
    let dest_rows = pixels
        .chunks_exact_mut(canvas_width as usize * 4)
        .skip(start_y as usize);
    for (dest_row, source_row) in dest_rows.zip(source_rows).take(visible_height as usize) {
        if unbounded {
            dest_row[..dest_offset].fill(0);
            dest_row[dest_offset + row_bytes..].fill(0);
        }
        let dst = &mut dest_row[dest_offset..dest_offset + row_bytes];
        let src = &source_row[source_offset..source_offset + row_bytes];
        if operation == CompositeOperation::SourceOver && global_alpha == 1.0 {
            composite_rgba8_over(dst, src);
            continue;
        }
        for (destination, mut sample) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<4>().0.iter().copied())
        {
            sample[3] = (f64::from(sample[3]) * global_alpha).round_ties_even() as u8;
            *destination = operation.apply_rgba8(*destination, sample);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CompositeOperation::*;

    #[test]
    fn transparent_image_draws_keep_or_clear_the_entire_destination() {
        let original = [10, 20, 30, 0, 40, 50, 60, 127, 70, 80, 90, 255];
        let draw = |source: &[u8], operation, alpha| {
            let mut pixels = original;
            let blit = DrawImageBlit::new(0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 2.0, 1.0).unwrap();
            blit_draw_image_composited(
                &mut pixels,
                3,
                1,
                source,
                1,
                1,
                blit,
                ScaleFilter::Bilinear,
                operation,
                alpha,
            );
            pixels
        };
        let source = [10, 30, 50, 255];
        for op in [SourceOver, DestinationOut, Xor, Lighter, Multiply] {
            assert_eq!(draw(&source, op, 0.0), original, "{op:?}");
        }
        for op in [
            Clear,
            Copy,
            SourceIn,
            SourceOut,
            DestinationIn,
            DestinationAtop,
            PlusDarker,
        ] {
            assert_eq!(draw(&source, op, 0.0), [0; 12], "{op:?}");
        }
        assert_eq!(draw(&source, Clear, 1.0), [0; 12]);
        assert_eq!(draw(&[], Clear, 0.0), original);
    }
}
