//! Convert codec coordinates into the presentation coordinates used by consumers.
use crate::{RasterOrientation as Orientation, RgbaImage};

pub(super) fn from_exif(exif: Option<&[u8]>) -> Orientation {
    exif.and_then(|data| {
        Orientation::from_exif_chunk(data.strip_prefix(b"Exif\0\0").unwrap_or(data))
    })
    .unwrap_or(Orientation::NoTransforms)
}

pub(super) fn swaps_axes(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

pub(super) fn dimensions((width, height): (u32, u32), orientation: Orientation) -> (u32, u32) {
    if swaps_axes(orientation) {
        (height, width)
    } else {
        (width, height)
    }
}

pub(super) fn apply(image: RgbaImage, orientation: Orientation) -> RgbaImage {
    if orientation == Orientation::NoTransforms {
        return image;
    }
    let pixels = image::RgbaImage::from_raw(image.width, image.height, image.rgba)
        .expect("validated RGBA image");
    let mut image = image::DynamicImage::ImageRgba8(pixels);
    image.apply_orientation(orientation);
    let rgba = image.into_rgba8();
    RgbaImage {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    }
}
