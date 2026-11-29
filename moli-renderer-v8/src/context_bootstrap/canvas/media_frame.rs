use crate::webidl;
use moli_video_frame::{
    ColorSpace, FrameInfo, Layout, Matrix as M, PixelFormat, Primaries as P, Rect, Transfer as T,
};

pub(super) fn render_decoded_media_frame(
    scope: &mut v8::PinScope<'_, '_>,
    frame: &moli_media::DecodedVideoFrame,
    conversion: moli_image::ColorProfileConversion,
) -> Option<(Vec<u8>, u32, u32)> {
    use moli_media::ChromaSubsampling::{Yuv420, Yuv422, Yuv444};

    let matrix = match frame.color_space.matrix {
        moli_media::MatrixCoefficients::Identity => M::Rgb,
        moli_media::MatrixCoefficients::Bt709 => M::Bt709,
        moli_media::MatrixCoefficients::Bt470bg => M::Bt470Bg,
        moli_media::MatrixCoefficients::Smpte170 | moli_media::MatrixCoefficients::Unknown => {
            M::Smpte170M
        }
        moli_media::MatrixCoefficients::Bt2020Ncl => M::Bt2020Ncl,
        _ => {
            webidl::throw_dom_exception(
                scope,
                "NotSupportedError",
                "The video color matrix is not supported.",
            );
            return None;
        }
    };
    let use_profile = frame.color_space.profile_known
        && !matches!(conversion, moli_image::ColorProfileConversion::Ignore);
    let primaries = if use_profile {
        match frame.color_space.primaries {
            moli_media::Primaries::Bt709 => P::Bt709,
            moli_media::Primaries::Bt601 => P::Bt470Bg,
            moli_media::Primaries::Bt2020 => P::Bt2020,
            moli_media::Primaries::SmpteRp432_2 => P::Smpte432,
            moli_media::Primaries::Smpte170 | moli_media::Primaries::Unknown => P::Smpte170M,
            // This native profile is outside WebCodecs' public primaries enum.
            // Its transform is supplied explicitly below.
            moli_media::Primaries::Bt470m => P::Bt709,
            _ => {
                webidl::throw_dom_exception(
                    scope,
                    "NotSupportedError",
                    "The video color primaries are not supported.",
                );
                return None;
            }
        }
    } else {
        P::Bt709
    };
    let rgb_to_xyz = (use_profile
        && matches!(frame.color_space.primaries, moli_media::Primaries::Bt470m))
    .then_some([
        // H.273 BT.470M, Bradford adapted from Illuminant C to D65.
        [0.598988236944, 0.166763614296, 0.184704075812],
        [0.296098023861, 0.593293722966, 0.110608253173],
        [-0.000140581634, 0.063999778543, 1.025198553851],
    ]);
    let transfer = if use_profile {
        match frame.color_space.transfer {
            moli_media::TransferCharacteristics::Bt709
            | moli_media::TransferCharacteristics::Unknown => T::Bt709,
            moli_media::TransferCharacteristics::Smpte170 => T::Smpte170M,
            moli_media::TransferCharacteristics::Iec61966_2_1 => T::Iec61966_2_1,
            moli_media::TransferCharacteristics::Linear => T::Linear,
            moli_media::TransferCharacteristics::Bt2100 => T::Pq,
            moli_media::TransferCharacteristics::Hlg => T::Hlg,
            _ => {
                webidl::throw_dom_exception(
                    scope,
                    "NotSupportedError",
                    "The video transfer function is not supported.",
                );
                return None;
            }
        }
    } else {
        T::Iec61966_2_1
    };
    let color_space = ColorSpace {
        matrix: Some(matrix),
        full_range: frame.color_space.full_range,
        primaries: Some(primaries),
        transfer: Some(transfer),
    };
    let format = match (frame.chroma_subsampling, frame.bit_depth) {
        (Yuv420, 8) => PixelFormat::I420,
        (Yuv420, 10) => PixelFormat::I420p10,
        (Yuv420, 12) => PixelFormat::I420p12,
        (Yuv422, 8) => PixelFormat::I422,
        (Yuv422, 10) => PixelFormat::I422p10,
        (Yuv422, 12) => PixelFormat::I422p12,
        (Yuv444, 8) => PixelFormat::I444,
        (Yuv444, 10) => PixelFormat::I444p10,
        (Yuv444, 12) => PixelFormat::I444p12,
        _ => return None,
    };
    let visible = Rect::coded(frame.width, frame.height);
    let layout = Layout::compute(visible, format, None)
        .map_err(|error| crate::util::throw_type_error(scope, error))
        .ok()?;
    let info = FrameInfo {
        format,
        coded_width: frame.width,
        coded_height: frame.height,
        visible,
        display_width: frame.width,
        display_height: frame.height,
        rotation: 0,
        flip: false,
        timestamp: frame.timestamp_micros(),
        duration: None,
        color_space,
        layout: layout.planes.iter().map(|plane| plane.layout).collect(),
    };
    let bytes = moli_webapi::video_frame::pixel_result(
        scope,
        info.visible_rgba(&frame.bytes, moli_canvas::MAX_RGBA8_BYTE_LENGTH, rgb_to_xyz),
    )?;
    Some((bytes, frame.width, frame.height))
}
pub(in crate::context_bootstrap) fn video_source_timestamp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<i64> {
    if !crate::web_api_interfaces::HTMLVideoElement::is_instance(scope, object) {
        return None;
    }
    let (host, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, object)
            .ok()?;
    let (frame, _) = unsafe { &*host }.media_video_frame_for_canvas(handle)?;
    Some(frame.timestamp_micros())
}
