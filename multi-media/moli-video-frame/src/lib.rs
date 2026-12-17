//! CPU video frame layout, color conversion and display orientation.
//! A frame describes a borrowed byte buffer. Raw copies use the plane layout
//! directly and only RGB export and display need color conversion.

mod layout;
mod pixels;

pub use layout::{CopyPlane, Layout, PixelFormat, PlaneLayout, Rect, orientation};
pub use pixels::PixelError;

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[strum(serialize_all = "lowercase")]
pub enum Primaries {
    Bt709,
    Bt470Bg,
    Smpte170M,
    Bt2020,
    Smpte432,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[strum(serialize_all = "lowercase")]
pub enum Transfer {
    Bt709,
    Smpte170M,
    #[strum(serialize = "iec61966-2-1")]
    Iec61966_2_1,
    Linear,
    Pq,
    Hlg,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[strum(serialize_all = "lowercase")]
pub enum Matrix {
    Rgb,
    Bt709,
    Bt470Bg,
    Smpte170M,
    #[strum(serialize = "bt2020-ncl")]
    Bt2020Ncl,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum RgbColorSpace {
    #[default]
    Srgb,
    #[strum(serialize = "display-p3")]
    DisplayP3,
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ColorSpace {
    pub full_range: Option<bool>,
    pub matrix: Option<Matrix>,
    pub primaries: Option<Primaries>,
    pub transfer: Option<Transfer>,
}

impl ColorSpace {
    pub fn for_format(format: PixelFormat) -> Self {
        let rgb = format.rgb();
        Self {
            full_range: Some(rgb),
            matrix: Some(if rgb { Matrix::Rgb } else { Matrix::Bt709 }),
            primaries: Some(Primaries::Bt709),
            transfer: Some(if rgb {
                Transfer::Iec61966_2_1
            } else {
                Transfer::Bt709
            }),
        }
    }

    fn has_srgb_encoding(self) -> bool {
        matches!(self.primaries, None | Some(Primaries::Bt709))
            && matches!(self.transfer, None | Some(Transfer::Iec61966_2_1))
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct FrameInfo {
    pub format: PixelFormat,
    pub coded_width: u32,
    pub coded_height: u32,
    pub visible: Rect,
    pub display_width: u32,
    pub display_height: u32,
    pub rotation: u32,
    pub flip: bool,
    pub timestamp: i64,
    pub duration: Option<u64>,
    pub color_space: ColorSpace,
    pub layout: Vec<PlaneLayout>,
}

impl FrameInfo {
    pub fn needs_orientation(&self) -> bool {
        self.rotation != 0 || self.flip
    }

    pub fn coded_rect(&self) -> Rect {
        Rect::coded(self.coded_width, self.coded_height)
    }

    /// Check externally supplied metadata before attaching it to a backing store.
    pub fn validate(&self, byte_length: usize) -> Result<(), &'static str> {
        if self.display_width == 0
            || self.display_height == 0
            || !matches!(self.rotation, 0 | 90 | 180 | 270)
        {
            return Err("Invalid frame display geometry.");
        }
        let coded = self.coded_rect();
        self.visible.validate(coded, self.format)?;
        let layout = Layout::compute(coded, self.format, Some(&self.layout))?;
        if byte_length < layout.size as usize {
            return Err("The source buffer is too small.");
        }
        Ok(())
    }

    pub fn discard_alpha(&mut self) {
        self.format = self.format.opaque();
        self.layout.truncate(self.format.planes().len());
    }

    pub fn cropped_display_size(&self, visible: Rect) -> Result<(u32, u32), &'static str> {
        let (old_w, old_h) = if self.rotation.is_multiple_of(180) {
            (self.display_width, self.display_height)
        } else {
            (self.display_height, self.display_width)
        };
        let width =
            ((visible.width as f64 / self.visible.width as f64) * old_w as f64).round() as u32;
        let height =
            ((visible.height as f64 / self.visible.height as f64) * old_h as f64).round() as u32;
        if width == 0 || height == 0 {
            return Err("The computed display size must be nonzero.");
        }
        Ok((width, height))
    }
}
