//! Plane geometry and checked byte offsets shared by construction and copies.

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
#[strum(serialize_all = "UPPERCASE")]
pub enum PixelFormat {
    I420,
    I420p10,
    I420p12,
    I420A,
    I420Ap10,
    I420Ap12,
    I422,
    I422p10,
    I422p12,
    I422A,
    I422Ap10,
    I422Ap12,
    I444,
    I444p10,
    I444p12,
    I444A,
    I444Ap10,
    I444Ap12,
    NV12,
    Rgba,
    Rgbx,
    Bgra,
    Bgrx,
}

impl PixelFormat {
    pub fn rgb(self) -> bool {
        matches!(self, Self::Rgba | Self::Rgbx | Self::Bgra | Self::Bgrx)
    }

    pub(crate) fn depth(self) -> u32 {
        match self {
            Self::I420p10
            | Self::I420Ap10
            | Self::I422p10
            | Self::I422Ap10
            | Self::I444p10
            | Self::I444Ap10 => 10,
            Self::I420p12
            | Self::I420Ap12
            | Self::I422p12
            | Self::I422Ap12
            | Self::I444p12
            | Self::I444Ap12 => 12,
            _ => 8,
        }
    }

    pub(crate) fn has_alpha(self) -> bool {
        self.opaque() != self
    }

    pub(crate) fn opaque(self) -> Self {
        match self {
            Self::Rgba => Self::Rgbx,
            Self::Bgra => Self::Bgrx,
            Self::I420A => Self::I420,
            Self::I420Ap10 => Self::I420p10,
            Self::I420Ap12 => Self::I420p12,
            Self::I422A => Self::I422,
            Self::I422Ap10 => Self::I422p10,
            Self::I422Ap12 => Self::I422p12,
            Self::I444A => Self::I444,
            Self::I444Ap10 => Self::I444p10,
            Self::I444Ap12 => Self::I444p12,
            _ => self,
        }
    }

    pub(crate) fn planes(self) -> &'static [Plane] {
        const fn planar(width: u32, height: u32, bytes: u32) -> [Plane; 4] {
            let full = Plane {
                width: 1,
                height: 1,
                bytes,
            };
            let chroma = Plane {
                width,
                height,
                bytes,
            };
            [full, chroma, chroma, full]
        }
        const I420: [Plane; 4] = planar(2, 2, 1);
        const I420_WIDE: [Plane; 4] = planar(2, 2, 2);
        const I422: [Plane; 4] = planar(2, 1, 1);
        const I422_WIDE: [Plane; 4] = planar(2, 1, 2);
        const I444: [Plane; 4] = planar(1, 1, 1);
        const I444_WIDE: [Plane; 4] = planar(1, 1, 2);
        let planes = match self.opaque() {
            Self::I420 => &I420,
            Self::I420p10 | Self::I420p12 => &I420_WIDE,
            Self::I422 => &I422,
            Self::I422p10 | Self::I422p12 => &I422_WIDE,
            Self::I444 => &I444,
            Self::I444p10 | Self::I444p12 => &I444_WIDE,
            Self::NV12 => return &[I420[0], I420_WIDE[1]],
            Self::Rgbx | Self::Bgrx => {
                return &[Plane {
                    width: 1,
                    height: 1,
                    bytes: 4,
                }];
            }
            _ => unreachable!("opaque formats have no alpha plane"),
        };
        if self.has_alpha() {
            planes
        } else {
            &planes[..3]
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Plane {
    pub width: u32,
    pub height: u32,
    pub bytes: u32,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct PlaneLayout {
    pub offset: u32,
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn coded(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }
    pub fn values(self) -> [f64; 4] {
        [
            self.x as f64,
            self.y as f64,
            self.width as f64,
            self.height as f64,
        ]
    }
    pub fn parse(
        default: Self,
        override_rect: Option<[f64; 4]>,
        coded: Self,
        format: PixelFormat,
    ) -> Result<Self, &'static str> {
        let rect = if let Some([x, y, width, height]) = override_rect {
            if [x, y, width, height]
                .iter()
                .any(|v| !v.is_finite() || *v < 0.0)
                || width < 1.0
                || height < 1.0
                || x + width > coded.width as f64
                || y + height > coded.height as f64
            {
                return Err("The frame rectangle is empty or outside the coded size.");
            }
            if x.fract() != 0.0 || y.fract() != 0.0 {
                return Err("The frame rectangle offset is not sample-aligned.");
            }
            Self {
                x: x as u32,
                y: y as u32,
                width: width as u32,
                height: height as u32,
            }
        } else {
            default
        };
        rect.validate(coded, format)?;
        Ok(rect)
    }

    pub(crate) fn validate(self, coded: Self, format: PixelFormat) -> Result<(), &'static str> {
        if self.width == 0
            || self.height == 0
            || self
                .x
                .checked_add(self.width)
                .is_none_or(|right| right > coded.width)
            || self
                .y
                .checked_add(self.height)
                .is_none_or(|bottom| bottom > coded.height)
        {
            return Err("The frame rectangle is empty or outside the coded size.");
        }
        if format
            .planes()
            .iter()
            .any(|p| !self.x.is_multiple_of(p.width) || !self.y.is_multiple_of(p.height))
        {
            return Err("The frame rectangle offset is not sample-aligned.");
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct CopyPlane {
    pub layout: PlaneLayout,
    pub top: u32,
    pub rows: u32,
    pub left: u32,
    pub row_bytes: u32,
}

pub struct Layout {
    pub planes: Vec<CopyPlane>,
    pub size: u32,
}

impl Layout {
    pub fn compute(
        rect: Rect,
        format: PixelFormat,
        supplied: Option<&[PlaneLayout]>,
    ) -> Result<Self, &'static str> {
        let specs = format.planes();
        if supplied.is_some_and(|layout| layout.len() != specs.len()) {
            return Err("The layout must describe every plane.");
        }
        let mut planes: Vec<CopyPlane> = Vec::with_capacity(specs.len());
        let mut ends = [0; 4];
        let mut size = 0;
        for (index, spec) in specs.iter().enumerate() {
            let rows = rect.height.div_ceil(spec.height);
            let row_bytes = rect
                .width
                .div_ceil(spec.width)
                .checked_mul(spec.bytes)
                .ok_or("Frame row size overflow.")?;
            let layout = supplied
                .map(|layouts| layouts[index])
                .unwrap_or(PlaneLayout {
                    offset: size,
                    stride: row_bytes,
                });
            if layout.stride < row_bytes {
                return Err("The plane stride is too small.");
            }
            let end = layout
                .stride
                .checked_mul(rows)
                .and_then(|n| layout.offset.checked_add(n))
                .ok_or("Frame plane size overflow.")?;
            if planes
                .iter()
                .zip(&ends)
                .any(|(p, end_before)| layout.offset < *end_before && p.layout.offset < end)
            {
                return Err("Frame planes overlap.");
            }
            size = size.max(end);
            ends[index] = end;
            planes.push(CopyPlane {
                layout,
                top: rect.y / spec.height,
                rows,
                left: (rect.x / spec.width)
                    .checked_mul(spec.bytes)
                    .ok_or("Frame plane offset overflow.")?,
                row_bytes,
            });
        }
        Ok(Self { planes, size })
    }
}

pub fn orientation(base_rotation: u32, base_flip: bool, rotation: f64, flip: bool) -> (u32, bool) {
    // Reduce first so even a finite double near f64::MAX cannot overflow.
    let delta = ((rotation % 360.0) / 90.0 + 0.5).floor() as i32 * 90;
    let rotation = ((base_rotation % 360) as i32 + if base_flip { -delta } else { delta })
        .rem_euclid(360) as u32;
    (rotation, base_flip ^ flip)
}
