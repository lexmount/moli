//! Canvas scaling and WebCodecs exceptions for native pixel operations.

use super::{VideoFrameInfo, webidl};
use moli_video_frame::PixelError;

pub(super) fn result<T>(
    scope: &mut v8::PinScope<'_, '_>,
    result: Result<T, PixelError>,
) -> Option<T> {
    let (name, message) = match result {
        Ok(value) => return Some(value),
        Err(PixelError::UnsupportedHdr) => {
            ("NotSupportedError", "HDR tone mapping is not available.")
        }
        Err(PixelError::InvalidLayout) => ("InvalidStateError", "The frame layout is invalid."),
        Err(PixelError::TooLarge) => (
            "InvalidStateError",
            "The frame exceeds the CPU raster allocation limit.",
        ),
        Err(PixelError::Allocation) => (
            "InvalidStateError",
            "The frame pixels could not be allocated.",
        ),
    };
    webidl::throw_dom_exception(scope, name, message);
    None
}

pub(super) fn render(
    scope: &mut v8::PinScope<'_, '_>,
    info: &VideoFrameInfo,
    data: &[u8],
) -> Option<(Vec<u8>, u32, u32)> {
    let (pixels, rw, rh) = result(
        scope,
        info.oriented_rgba(data, moli_canvas::MAX_RGBA8_BYTE_LENGTH),
    )?;
    if (rw, rh) == (info.display_width, info.display_height) {
        return Some((pixels, rw, rh));
    }
    let size = result(
        scope,
        moli_canvas::byte_len(info.display_width, info.display_height).ok_or(PixelError::TooLarge),
    )?;
    let mut scaled = Vec::new();
    result(
        scope,
        scaled
            .try_reserve_exact(size)
            .map_err(|_| PixelError::Allocation),
    )?;
    scaled.resize(size, 0);
    moli_canvas::blit_draw_image_filtered(
        &mut scaled,
        info.display_width,
        info.display_height,
        &pixels,
        rw,
        rh,
        moli_canvas::DrawImageBlit::new(
            0.0,
            0.0,
            rw as f64,
            rh as f64,
            0.0,
            0.0,
            info.display_width as f64,
            info.display_height as f64,
        )?,
        moli_canvas::ScaleFilter::Bilinear,
    );
    Some((scaled, info.display_width, info.display_height))
}
