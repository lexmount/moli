use super::*;
use crate::{RasterDecodePlan, RgbaImage, decode_raster_image, probe_raster_image};

pub(crate) fn encode_lossless(image: &RgbaImage) -> Vec<u8> {
    image.validate().unwrap();
    let mut dst = std::ptr::null_mut();
    // SAFETY: the validated RGBA image contains exactly height rows of
    // width * 4 bytes. Copy the encoder-owned buffer before freeing it.
    unsafe {
        let len = webp::WebPEncodeLosslessRGBA(
            image.rgba.as_ptr(),
            image.width as i32,
            image.height as i32,
            (image.width * 4) as i32,
            &mut dst,
        );
        assert!(len > 0 && !dst.is_null());
        let bytes = std::slice::from_raw_parts(dst, len).to_vec();
        webp::WebPFree(dst.cast());
        bytes
    }
}

// Solid blue, lossy VP8.
const PHOTO: &[u8] = b"RIFFD\0\0\0WEBPVP8 \x38\0\0\0\
        \xf0\x02\0\x9d\x01\x2a\x11\0\x09\0\x3e\x6d\x2c\x91\x45\xa4\x22\xa1\x98\x04\
        \0\x40\x06\xc4\xa0\x0b\xb2\xe8\0\x08\x1b\0\0\xfe\xef\xde\x5f\xff\x8d\xe3\
        \xc0\xaf\x25\xd9\x5f\xff\x5b\x6e\xfe\x6f\x6b\x53\0\0\0\0";

#[test]
fn lossy_thumbnails_use_native_scaling_even_for_odd_dimensions() {
    let source = probe_raster_image(PHOTO).unwrap();
    assert_eq!((source.width, source.height), (17, 9));
    for (scale, size) in [(0.5, (9, 5)), (0.25, (5, 3)), (0.01, (1, 1))] {
        let plan = RasterDecodePlan::new(source, scale);
        assert_eq!(plan.dimensions(), size);
        let native = plan.decode_once(PHOTO).unwrap().unwrap();
        assert_eq!(plan.peak_rgba_bytes(), native.rgba.len());
        assert_eq!((native.width, native.height), size);
        assert!(native.rgba.as_chunks::<4>().0.iter().all(|&[r, g, b, a]| {
            r.abs_diff(40) <= 5 && g.abs_diff(90) <= 5 && b.abs_diff(160) <= 5 && a == 255
        }));
    }
    assert_eq!(
        RasterDecodePlan::new(source, 1.).decode(PHOTO).unwrap(),
        decode_raster_image(PHOTO).unwrap().image
    );
}

#[test]
fn webp_checks_source_dimensions_and_requires_pixel_data() {
    let source = probe_raster_image(PHOTO).unwrap();
    let wrong = RasterImageMetadata {
        width: 18,
        ..source
    };
    // Both would round to 9 pixels wide. Check the original dimensions.
    assert!(matches!(
        RasterDecodePlan::new(wrong, 0.5).decode(PHOTO),
        Err(RasterDecodeError::MetadataMismatch { .. })
    ));
    let plan = RasterDecodePlan::new(source, 0.5);
    assert!(plan.decode(&PHOTO[..32]).is_err());
    // Both 14-bit VP8L dimensions claim their maximum. A small requested
    // output must never bypass the source budget.
    let mut huge = encode_lossless(&RgbaImage::try_new(1, 1, vec![255; 4]).unwrap());
    huge[21..25].copy_from_slice(&0x0fff_ffff_u32.to_le_bytes());
    assert!(matches!(
        probe_raster_image(&huge),
        Err(RasterDecodeError::InvalidOutput(
            crate::RgbaImageError::BufferBudgetExceeded { .. }
        ))
    ));
    let claimed = RasterImageMetadata {
        width: 16384,
        height: 16384,
        ..source
    };
    assert!(RasterDecodePlan::new(claimed, 0.001).decode(&huge).is_err());
}

#[test]
fn alpha_uses_premultiplied_filtering() {
    let image = RgbaImage::try_new(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 0]).unwrap();
    let bytes = encode_lossless(&image);
    let source = probe_raster_image(&bytes).unwrap();
    let plan = RasterDecodePlan::new(source, 0.5);
    assert_eq!(plan.decode(&bytes).unwrap().rgba, [255, 0, 0, 128]);
}

#[test]
fn lossy_alpha_uses_the_same_filter_as_other_rasters() {
    // VP8 plus a separate ALPH plane. Only the left half is opaque.
    let bytes = b"RIFFp\0\0\0WEBPVP8X\x0a\0\0\0\x10\0\0\0\x03\0\0\0\0\0ALPH\x05\0\0\0\
        \0\xff\xff\0\0\0VP8 D\0\0\0\x10\x02\0\x9d\x01*\x04\0\x01\0\0\x80\x0e%\xa8\
        \x02t\xba\x01\xf8\x01\xfa\0\x03\xc8\0\xfe\xfb\xb0+\xff\x830\xd6\xbc\xcf\xfe\
        \x1c\xa7\xff\x08\x0f\xfd\xea\xec\xfff7\xf8\xce\x9f\xc8T\x1f\xfb\xd5\xd9\xfe\
        \xcco\xf1\x9d\x7f\xf9\xd3\xc0\0\0";
    let full = decode_raster_image(bytes).unwrap();
    let thumb = RasterDecodePlan::new(full.metadata, 0.25)
        .decode(bytes)
        .unwrap();
    assert_eq!(thumb.rgba[3], 128);
    assert_eq!(thumb, crate::scale::reduce(&full.image, 1, 1).unwrap());
}

#[test]
fn animated_thumbnails_keep_the_first_composited_frame() {
    // Two 4x4 opaque frames, red followed by blue.
    let bytes = b"RIFF\x84\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0\x03\0\0\x03\0\0\
            ANIM\x06\0\0\0\0\0\0\0\0\0ANMF\x28\0\0\0\0\0\0\0\0\0\x03\0\0\x03\0\0\
            \x64\0\0\x02VP8L\x0f\0\0\0\x2f\x03\xc0\0\0\x07\x10\xfd\x8f\xfe\x07\x22\xa2\xff\x01\0\
            ANMF\x28\0\0\0\0\0\0\0\0\0\x03\0\0\x03\0\0\x64\0\0\0VP8L\x0f\0\0\0\
            \x2f\x03\xc0\0\0\x07\x10\xd1\xff\xfe\x07\x22\xa2\xff\x01\0";
    let source = probe_raster_image(bytes).unwrap();
    let plan = RasterDecodePlan::new(source, 0.5);
    assert_eq!(plan.decode(bytes).unwrap().rgba, [255, 0, 0, 255].repeat(4));

    // Move the first frame to (2, 2) on a transparent 6x6 canvas.
    let mut partial = *bytes;
    partial[20] |= 0x10;
    partial[24] = 5;
    partial[27] = 5;
    partial[52] = 1;
    partial[55] = 1;
    let source = probe_raster_image(&partial).unwrap();
    let plan = RasterDecodePlan::new(source, 0.5);
    assert_eq!(plan.peak_rgba_bytes(), 36);
    assert!(plan.decode_once(&partial).unwrap().is_none());
    assert_eq!(
        plan.full_decode_fallback().unwrap().peak_rgba_bytes(),
        144 + 36
    );
    let thumbnail = plan.decode(&partial).unwrap();
    let mut expected = [0; 3 * 3 * 4];
    for pixel in [4, 5, 7, 8] {
        expected[4 * pixel..4 * pixel + 4].copy_from_slice(&[255, 0, 0, 255]);
    }
    assert_eq!(thumbnail.rgba, expected);
}

#[test]
fn lossless_webp_thumbnails_average_the_source_pixels() {
    let mut rgba = Vec::new();
    for y in 0..4 {
        for x in 0..4 {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            rgba.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let bytes = encode_lossless(&RgbaImage::try_new(4, 4, rgba).unwrap());
    let source = probe_raster_image(&bytes).unwrap();
    let plan = RasterDecodePlan::new(source, 0.5);
    assert_eq!(
        plan.decode(&bytes).unwrap().rgba,
        [128, 128, 128, 255].repeat(4)
    );
}
