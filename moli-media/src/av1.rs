use std::{mem::MaybeUninit, ptr::NonNull, slice};

use rav1d::{
    include::dav1d::{
        data::Dav1dData,
        dav1d::{Dav1dContext, Dav1dSettings},
        headers::{
            DAV1D_PIXEL_LAYOUT_I400, DAV1D_PIXEL_LAYOUT_I420, DAV1D_PIXEL_LAYOUT_I422,
            DAV1D_PIXEL_LAYOUT_I444,
        },
        picture::Dav1dPicture,
    },
    src::lib::{
        dav1d_close, dav1d_data_create, dav1d_data_unref, dav1d_default_settings,
        dav1d_get_picture, dav1d_open, dav1d_picture_unref, dav1d_send_data,
    },
};

use super::{ChromaSubsampling, DecodedVideoFrame, VideoColorSpace, VideoError, checked_pixels};

pub(super) struct Av1Decoder {
    context: Option<Dav1dContext>,
}

// The decoder owns the context and all access requires &mut self. It uses the
// decoder's default allocator and one decoding thread, with no thread-local
// callbacks or borrowed application data.
unsafe impl Send for Av1Decoder {}

impl Av1Decoder {
    pub(super) fn new(width: u32, height: u32, configuration: &[u8]) -> Result<Self, VideoError> {
        let limit = checked_pixels(width, height)? as u32;
        let mut settings = MaybeUninit::<Dav1dSettings>::uninit();
        // SAFETY: The initializer is given writable storage for a settings record.
        let mut settings = unsafe {
            dav1d_default_settings(NonNull::new(settings.as_mut_ptr()).unwrap());
            settings.assume_init()
        };
        settings.n_threads = 1;
        settings.max_frame_delay = 1;
        settings.all_layers = 0;
        settings.frame_size_limit = limit;
        let mut decoder = Self { context: None };
        // SAFETY: The initialized settings and context output live through this call.
        let result = unsafe {
            dav1d_open(
                Some(NonNull::from(&mut decoder.context)),
                Some(NonNull::from(&mut settings)),
            )
        };
        if result.0 != 0 {
            return Err(VideoError::Av1Decode(result.0));
        }
        if !configuration.is_empty() {
            decoder.submit(configuration)?;
            // Configuration OBUs may supply sequence or metadata data, but
            // cannot supply a displayed media sample.
            if decoder.next_picture()?.is_some() {
                return Err(VideoError::InvalidMp4);
            }
        }
        Ok(decoder)
    }

    fn submit(&mut self, bytes: &[u8]) -> Result<(), VideoError> {
        let mut data = Input(Dav1dData::default());
        // SAFETY: The input record is writable. The returned allocation, when
        // non-null, owns bytes.len() writable bytes until the record is released.
        let buffer = unsafe { dav1d_data_create(Some(NonNull::from(&mut data.0)), bytes.len()) };
        let buffer = NonNull::new(buffer).ok_or(VideoError::Limit)?;
        // SAFETY: The decoder allocation is distinct from bytes and large enough.
        unsafe {
            bytes
                .as_ptr()
                .copy_to_nonoverlapping(buffer.as_ptr(), bytes.len())
        };
        // SAFETY: The decoder owns an open context and the input record is initialized.
        let result = unsafe { dav1d_send_data(self.context, Some(NonNull::from(&mut data.0))) };
        if result.0 != 0 {
            return Err(VideoError::Av1Decode(result.0));
        }
        Ok(())
    }

    fn next_picture(&mut self) -> Result<Option<Picture>, VideoError> {
        let mut picture = Picture(Dav1dPicture::default());
        // SAFETY: The context is open and picture.0 is writable output storage.
        let result =
            unsafe { dav1d_get_picture(self.context, Some(NonNull::from(&mut picture.0))) };
        match result.0 {
            0 => Ok(Some(picture)),
            code if code == -libc::EAGAIN => Ok(None),
            code => Err(VideoError::Av1Decode(code)),
        }
    }

    pub(super) fn decode(
        &mut self,
        bytes: &[u8],
        timestamp: f64,
        color: VideoColorSpace,
        copy: bool,
    ) -> Result<Option<DecodedVideoFrame>, VideoError> {
        self.submit(bytes)?;
        let mut frame = None;
        while let Some(picture) = self.next_picture()? {
            if copy {
                frame = Some(picture.copy(timestamp, color)?);
            }
        }
        Ok(frame)
    }
}

impl Drop for Av1Decoder {
    fn drop(&mut self) {
        // SAFETY: The output slot contains only our owned context or None.
        unsafe { dav1d_close(Some(NonNull::from(&mut self.context))) };
    }
}

struct Input(Dav1dData);

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: The record owns any reference left after dav1d_send_data.
        unsafe { dav1d_data_unref(Some(NonNull::from(&mut self.0))) };
    }
}

struct Picture(Dav1dPicture);

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: The picture record is initialized and owns its plane references.
        unsafe { dav1d_picture_unref(Some(NonNull::from(&mut self.0))) };
    }
}

impl Picture {
    fn copy(
        &self,
        timestamp: f64,
        color: VideoColorSpace,
    ) -> Result<DecodedVideoFrame, VideoError> {
        let params = &self.0.p;
        let bit_depth = match params.bpc {
            8 | 10 | 12 => params.bpc as u8,
            _ => return Err(VideoError::Unsupported),
        };
        let chroma_subsampling = match params.layout {
            DAV1D_PIXEL_LAYOUT_I400 | DAV1D_PIXEL_LAYOUT_I420 => ChromaSubsampling::Yuv420,
            DAV1D_PIXEL_LAYOUT_I422 => ChromaSubsampling::Yuv422,
            DAV1D_PIXEL_LAYOUT_I444 => ChromaSubsampling::Yuv444,
            _ => return Err(VideoError::Unsupported),
        };
        let width = u32::try_from(params.w).map_err(|_| VideoError::Limit)?;
        let height = u32::try_from(params.h).map_err(|_| VideoError::Limit)?;
        let y_size = checked_pixels(width, height)?;
        let cw = match chroma_subsampling {
            ChromaSubsampling::Yuv420 | ChromaSubsampling::Yuv422 => width.div_ceil(2),
            ChromaSubsampling::Yuv444 => width,
        } as usize;
        let ch = match chroma_subsampling {
            ChromaSubsampling::Yuv420 => height.div_ceil(2),
            ChromaSubsampling::Yuv422 | ChromaSubsampling::Yuv444 => height,
        } as usize;
        let bytes_per_sample = if bit_depth == 8 { 1 } else { 2 };
        let size = (y_size + 2 * cw * ch) * bytes_per_sample;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| VideoError::Limit)?;
        self.copy_plane(
            0,
            width as usize * bytes_per_sample,
            height as usize,
            &mut bytes,
        )?;
        if params.layout != DAV1D_PIXEL_LAYOUT_I400 {
            self.copy_plane(1, cw * bytes_per_sample, ch, &mut bytes)?;
            self.copy_plane(2, cw * bytes_per_sample, ch, &mut bytes)?;
        } else if bit_depth == 8 {
            bytes.resize(size, 128);
        } else {
            let neutral = (1u16 << (bit_depth - 1)).to_ne_bytes();
            for _ in 0..2 * cw * ch {
                bytes.extend_from_slice(&neutral);
            }
        }
        #[cfg(target_endian = "big")]
        if bit_depth > 8 {
            for sample in bytes.chunks_exact_mut(2) {
                sample.swap(0, 1);
            }
        }
        // SAFETY: The picture retains its sequence header until picture_unref.
        let header = unsafe { self.0.seq_hdr.as_ref().map(|header| header.as_ref()) };
        let color_space = if color.profile_known {
            color
        } else {
            header.map_or(color, |header| {
                VideoColorSpace::from_cicp(
                    header.mtrx.into(),
                    header.pri.into(),
                    header.trc.into(),
                    Some(header.color_range != 0),
                )
            })
        };
        Ok(DecodedVideoFrame {
            width,
            height,
            timestamp,
            color_space,
            chroma_subsampling,
            bit_depth,
            bytes,
        })
    }

    fn copy_plane(
        &self,
        index: usize,
        width: usize,
        height: usize,
        output: &mut Vec<u8>,
    ) -> Result<(), VideoError> {
        let stride = self.0.stride[index.min(1)];
        if stride.unsigned_abs() < width {
            return Err(VideoError::Unsupported);
        }
        let plane = self.0.data[index]
            .ok_or(VideoError::Unsupported)?
            .cast::<u8>();
        for row in 0..height {
            let offset = stride.checked_mul(row as isize).ok_or(VideoError::Limit)?;
            // SAFETY: The returned picture retains this plane and guarantees
            // its visible rows and signed stride until the picture is dropped.
            let bytes = unsafe { slice::from_raw_parts(plane.as_ptr().offset(offset), width) };
            output.extend_from_slice(bytes);
        }
        Ok(())
    }
}
