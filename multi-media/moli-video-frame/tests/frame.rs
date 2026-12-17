use moli_video_frame::{
    ColorSpace, FrameInfo, Layout, Matrix, PixelError, PixelFormat, PlaneLayout, Rect,
    RgbColorSpace, Transfer,
};

fn frame(format: PixelFormat, width: u32, height: u32) -> FrameInfo {
    let visible = Rect::coded(width, height);
    let layout = Layout::compute(visible, format, None).unwrap();
    FrameInfo {
        format,
        coded_width: width,
        coded_height: height,
        visible,
        display_width: width,
        display_height: height,
        rotation: 0,
        flip: false,
        timestamp: 0,
        duration: None,
        color_space: ColorSpace::for_format(format),
        layout: layout.planes.into_iter().map(|p| p.layout).collect(),
    }
}

fn rgba(frame: &FrameInfo, bytes: &[u8]) -> Result<Vec<u8>, PixelError> {
    frame.copy_rgb(
        bytes,
        frame.visible,
        PixelFormat::Rgba,
        RgbColorSpace::Srgb,
        1024,
    )
}

#[test]
fn planar_identity_reads_gbr_and_keeps_alpha_full_range() {
    let mut info = frame(PixelFormat::I444A, 2, 1);
    info.color_space = ColorSpace::for_format(PixelFormat::Rgba);
    let full = [20, 21, 30, 31, 40, 41, 160, 40];
    assert_eq!(
        rgba(&info, &full).unwrap(),
        [40, 20, 30, 160, 41, 21, 31, 40]
    );
    info.color_space.full_range = Some(false);
    let limited = [16, 235, 16, 16, 235, 16, 16, 235];
    assert_eq!(
        rgba(&info, &limited).unwrap(),
        [255, 0, 0, 16, 0, 255, 0, 235]
    );
    info.discard_alpha();
    assert_eq!(
        rgba(&info, &limited).unwrap(),
        [255, 0, 0, 255, 0, 255, 0, 255]
    );
}

#[test]
fn wide_planar_identity_scales_each_component_at_its_bit_depth() {
    for (format, scale) in [(PixelFormat::I444Ap10, 4u16), (PixelFormat::I444Ap12, 16)] {
        let mut info = frame(format, 1, 1);
        info.color_space = ColorSpace::for_format(PixelFormat::Rgba);
        info.color_space.full_range = Some(false);
        let bytes = [16, 235, 89, 128]
            .into_iter()
            .flat_map(|sample| (sample * scale).to_le_bytes())
            .collect::<Vec<_>>();
        assert_eq!(rgba(&info, &bytes).unwrap(), [85, 0, 255, 128]);
    }
}

#[test]
fn subsampled_planes_and_nv12_keep_the_yuv_conversion() {
    for format in [PixelFormat::I420, PixelFormat::I422, PixelFormat::NV12] {
        let mut info = frame(format, 2, 1);
        info.color_space.matrix = Some(Matrix::Rgb);
        assert_eq!(
            rgba(&info, &[16, 235, 128, 128]).unwrap(),
            [0, 0, 0, 255, 255, 255, 255, 255]
        );
    }
    let yuv = frame(PixelFormat::I444, 1, 1);
    assert_eq!(rgba(&yuv, &[16, 128, 128]).unwrap(), [0, 0, 0, 255]);
}

#[test]
fn odd_nv12_crop_counts_interleaved_chroma_pairs_and_requires_aligned_offsets() {
    let format = PixelFormat::NV12;
    let coded = Rect::coded(7, 5);
    let crop = Rect::parse(coded, Some([2.0, 2.0, 5.0, 3.0]), coded, format).unwrap();
    let layout = Layout::compute(crop, format, None).unwrap();
    assert_eq!(layout.size, 27);
    let chroma = layout.planes[1];
    assert_eq!((chroma.left, chroma.top), (2, 1));
    assert_eq!((chroma.row_bytes, chroma.rows), (6, 2));
    assert_eq!((chroma.layout.offset, chroma.layout.stride), (15, 6));
    for (x, y) in [(1.0, 0.0), (0.0, 1.0)] {
        assert!(Rect::parse(coded, Some([x, y, 5.0, 3.0]), coded, format).is_err());
    }
}

#[test]
fn display_orients_a_padded_crop_without_changing_coded_copies() {
    let mut info = frame(PixelFormat::Rgba, 3, 3);
    info.layout[0] = PlaneLayout {
        offset: 1,
        stride: 13,
    };
    info.visible = Rect {
        x: 1,
        y: 0,
        width: 2,
        height: 3,
    };
    let mut source = [0; 40];
    source[5..13].copy_from_slice(&[1, 0, 0, 255, 2, 0, 0, 255]);
    source[18..26].copy_from_slice(&[3, 0, 0, 255, 4, 0, 0, 255]);
    source[31..39].copy_from_slice(&[5, 0, 0, 255, 6, 0, 0, 255]);
    info.rotation = 90;
    info.flip = true;
    let (display, w, h) = info.oriented_rgba(&source, 24).unwrap();
    assert_eq!((w, h), (3, 2));
    let red = |pixels: &[u8]| pixels.iter().step_by(4).copied().collect::<Vec<_>>();
    assert_eq!(red(&display), [1, 3, 5, 2, 4, 6]);
    assert_eq!(red(&rgba(&info, &source).unwrap()), [1, 2, 3, 4, 5, 6]);
    assert!(info.packed_rgba_range(source.len(), 24).is_none());
}

#[test]
fn invalid_layout_hdr_and_raster_limits_fail_before_export() {
    let mut info = frame(PixelFormat::Rgba, 2, 1);
    assert_eq!(info.packed_rgba_range(8, 8), Some(0..8));
    assert_eq!(info.packed_rgba_range(8, 7), None);
    assert_eq!(info.oriented_rgba(&[0; 8], 7), Err(PixelError::TooLarge));
    assert_eq!(rgba(&info, &[0; 7]), Err(PixelError::InvalidLayout));
    info.color_space.transfer = Some(Transfer::Pq);
    assert_eq!(rgba(&info, &[0; 8]), Err(PixelError::UnsupportedHdr));
    let mut planar = frame(PixelFormat::I420, 2, 2);
    planar.layout[1].offset = 0;
    assert_eq!(rgba(&planar, &[0; 6]), Err(PixelError::InvalidLayout));
    planar.layout.clear();
    assert_eq!(rgba(&planar, &[]), Err(PixelError::InvalidLayout));
}
