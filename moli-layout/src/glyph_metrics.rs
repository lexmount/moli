// SPDX-License-Identifier: MIT OR Apache-2.0

//! Glyph advances, bounds and line metrics as Chromium reads them from Skia.
//!
//! HarfBuzz receives every glyph advance from Chromium's font callbacks in
//! 16.16 fixed point and adds its own adjustments on top. The callback value,
//! the ink bounds and the line metrics all come from the platform scaler,
//! which is CoreText on Apple systems; elsewhere they are approximated from
//! the font tables.

use parley::{FontData, FontVariation};
use skrifa::{
    FontRef, MetadataProvider, raw::TableProvider, raw::types::F2Dot14, string::StringId,
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Axis {
    tag: [u8; 4],
    min: f32,
    default: f32,
    max: f32,
}

/// One face at one size and variation instance.
///
/// The font data is owned because CoreText borrows the bytes of fonts that
/// are loaded from data.
pub(crate) struct ScalerFont {
    data: FontData,
    pub(crate) units_per_em: u16,
    num_glyphs: u16,
    platform: platform::ScalerFont,
}

impl ScalerFont {
    /// `variations` are the user-space settings Chromium hands to the scaler:
    /// `font-variation-settings` and automatic optical sizing.
    pub(crate) fn load(
        data: FontData,
        size: f32,
        variations: &[FontVariation],
        coords: &[F2Dot14],
    ) -> Option<Self> {
        let font = FontRef::from_index(data.data.data(), data.index).ok()?;
        let units_per_em = font.head().ok()?.units_per_em();
        let num_glyphs = font.maxp().ok()?.num_glyphs();
        let settings: Vec<([u8; 4], f32)> = variations
            .iter()
            .map(|variation| (variation.tag.to_bytes(), variation.value))
            .collect();
        let axes: Vec<Axis> = font
            .fvar()
            .ok()
            .and_then(|fvar| fvar.axes().ok())
            .map(|axes| {
                axes.iter()
                    .map(|axis| Axis {
                        tag: axis.axis_tag().into_bytes(),
                        min: axis.min_value().to_f32(),
                        default: axis.default_value().to_f32(),
                        max: axis.max_value().to_f32(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let postscript_name = font
            .localized_strings(StringId::POSTSCRIPT_NAME)
            .english_or_first()
            .map(|name| name.chars().collect::<String>());
        let platform =
            platform::ScalerFont::new(&data, size, postscript_name, &axes, &settings, coords)?;
        Some(Self {
            data,
            units_per_em,
            num_glyphs,
            platform,
        })
    }

    /// The advance Chromium's font callback returns, in 16.16 fixed point.
    pub(crate) fn advance_fixed(&self, glyph: u32) -> i64 {
        let Ok(glyph) = u16::try_from(glyph) else {
            return 0;
        };
        self.platform.advance_fixed(glyph)
    }

    /// Ink bounds relative to the glyph origin, y down, in the order
    /// `x`, `y`, `width`, `height`; `None` when the glyph has no ink.
    pub(crate) fn bounds(&self, glyph: u32) -> Option<[f32; 4]> {
        let glyph = u16::try_from(glyph).ok()?;
        self.platform.bounds(glyph)
    }

    /// Ascent and descent after Chromium's rounding and its Mac adjustment.
    pub(crate) fn ascent_descent(&self) -> (f32, f32) {
        self.platform.ascent_descent()
    }

    /// The advance shaping starts from, in font units: `hmtx`, then `HVAR`,
    /// or for older variable fonts the `gvar` phantom points.
    ///
    /// The difference between this and the shaped advance is the adjustment
    /// HarfBuzz applied, which is re-scaled on top of the scaler's advance.
    pub(crate) fn base_advance_units(&self, glyph: u32, coords: &[F2Dot14]) -> i32 {
        table_advance_units(
            &self.data,
            self.num_glyphs,
            self.units_per_em,
            glyph,
            coords,
        )
    }
}

/// HarfBuzz's `em_scale`: font units to fixed point, rounded half away from
/// zero. `scale` is the font size in 16.16 fixed point.
pub(crate) fn em_scale(units: i32, scale: i64, units_per_em: u16) -> i64 {
    let multiplier = (scale << 16) / i64::from(units_per_em);
    (i64::from(units) * multiplier + 32768) >> 16
}

/// Converts a pixel length to HarfBuzz's fixed point the way
/// `SkiaScalarToHarfBuzzPosition` does: truncation toward zero.
pub(crate) fn harfbuzz_position(value: f32) -> i64 {
    if value.is_nan() {
        return 0;
    }
    (value * 65536.0).clamp(i32::MIN as f32, i32::MAX as f32) as i64
}

/// `SkScalarRoundToScalar`.
pub(crate) fn round_to_scalar(value: f32) -> f32 {
    (value + 0.5).floor()
}

fn table_advance_units(
    data: &FontData,
    num_glyphs: u16,
    units_per_em: u16,
    glyph: u32,
    coords: &[F2Dot14],
) -> i32 {
    let Ok(font) = FontRef::from_index(data.data.data(), data.index) else {
        return 0;
    };
    let glyph = skrifa::GlyphId::new(glyph);
    let mut advance = font
        .hmtx()
        .ok()
        .and_then(|hmtx| {
            let metrics = hmtx.h_metrics();
            metrics
                .get(glyph.to_u32() as usize)
                .or_else(|| metrics.last())
                .map(|metric| i32::from(metric.advance()))
        })
        .unwrap_or_else(|| {
            if glyph.to_u32() < u32::from(num_glyphs) {
                i32::from(units_per_em) / 2
            } else {
                0
            }
        });
    if !coords.is_empty() {
        if let Ok(hvar) = font.hvar() {
            advance += hvar
                .advance_width_delta(glyph, coords)
                .unwrap_or_default()
                .to_i32();
        } else if let (Ok(gvar), Ok(glyf), Ok(loca)) = (font.gvar(), font.glyf(), font.loca(None))
            && let Ok(Some(deltas)) = gvar.phantom_point_deltas(&glyf, &loca, coords, glyph)
        {
            advance += deltas[1].x.to_i32() - deltas[0].x.to_i32();
        }
    }
    advance
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod platform {
    use std::{ffi::c_void, ptr, ptr::NonNull};

    use objc2_core_foundation::{
        CFData, CFDictionary, CFIndex, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect,
        CGSize,
    };
    use objc2_core_graphics::{
        CGAffineTransformMakeScale, CGDataProvider, CGFont, CGPath, CGPathElement,
        CGPathElementType,
    };
    use objc2_core_text::{CTFont, CTFontDescriptor, CTFontOrientation, kCTFontVariationAttribute};
    use parley::FontData;
    use skrifa::raw::types::F2Dot14;

    use super::{Axis, harfbuzz_position, round_to_scalar};

    const OPSZ: [u8; 4] = *b"opsz";

    // Skia's scaler context opts out of the tracking CoreText folds into
    // advances, which leaves HarfBuzz as the only source of tracking, and
    // pins the optical size the typeface was created with.
    const OPTICAL_SIZE_ATTRIBUTE: &str = "NSCTFontOpticalSizeAttribute";
    const UNSCALED_TRACKING_ATTRIBUTE: &str = "NSCTFontUnscaledTrackingAttribute";

    pub(crate) struct ScalerFont {
        font: CFRetained<CTFont>,
        /// Backing store of a font loaded from data, which CoreText borrows.
        _data: Option<CFRetained<CFData>>,
    }

    impl ScalerFont {
        pub(crate) fn new(
            data: &FontData,
            size: f32,
            postscript_name: Option<String>,
            axes: &[Axis],
            settings: &[([u8; 4], f32)],
            _coords: &[F2Dot14],
        ) -> Option<Self> {
            let size = f64::from(size);
            let bytes = data.data.data();
            // Chromium resolves installed faces by name. Fonts CoreText does
            // not know, such as web fonts, are loaded from their data.
            let mut backing = None;
            let named = 'named: {
                let Some(name) = postscript_name.as_deref() else {
                    break 'named None;
                };
                let font =
                    unsafe { CTFont::with_name(&CFString::from_str(name), size, ptr::null()) };
                break 'named (unsafe { font.post_script_name() }.to_string() == name)
                    .then_some(font);
            };
            let mut base = match named {
                Some(font) => font,
                None if data.index == 0 => {
                    let cf_data = unsafe {
                        CFData::with_bytes_no_copy(
                            None,
                            bytes.as_ptr(),
                            bytes.len() as CFIndex,
                            None,
                        )?
                    };
                    let provider = CGDataProvider::with_cf_data(Some(&cf_data))?;
                    let graphics_font = CGFont::with_data_provider(&provider)?;
                    backing = Some(cf_data);
                    unsafe { CTFont::with_graphics_font(&graphics_font, size, ptr::null(), None) }
                }
                None => return None,
            };

            // Chromium reconfigures only the axes that font-variation-settings
            // or automatic optical sizing actually move.
            let mut opsz_value = None;
            if !axes.is_empty() {
                let current = unsafe { base.variation() };
                let mut coordinates = Vec::with_capacity(axes.len());
                let mut changed = false;
                for axis in axes {
                    let mut value = f64::from(axis.default);
                    if let Some(dict) = &current
                        && let Some(current_value) = variation_value(dict.as_ref(), axis.tag)
                    {
                        value = current_value;
                    }
                    for (tag, setting) in settings {
                        if *tag != axis.tag {
                            continue;
                        }
                        let setting = f64::from(setting.clamp(axis.min, axis.max));
                        if setting != value {
                            value = setting;
                            changed = true;
                            if *tag == OPSZ {
                                opsz_value = Some(value);
                            }
                        }
                    }
                    coordinates.push((
                        CFNumber::new_i32(i32::from_be_bytes(axis.tag)),
                        CFNumber::new_f64(value),
                    ));
                }
                if changed {
                    let (keys, values): (Vec<_>, Vec<_>) = coordinates.into_iter().unzip();
                    let (keys, values): (Vec<&CFType>, Vec<&CFType>) = (
                        keys.iter().map(|key| key.as_ref()).collect(),
                        values.iter().map(|value| value.as_ref()).collect(),
                    );
                    let variation = CFDictionary::<CFType, CFType>::from_slices(&keys, &values);
                    let attribute: &CFType = unsafe { kCTFontVariationAttribute };
                    let attributes = CFDictionary::<CFType, CFType>::from_slices(
                        &[attribute],
                        &[variation.as_ref()],
                    );
                    let descriptor =
                        unsafe { CTFontDescriptor::with_attributes(attributes.as_opaque()) };
                    base =
                        unsafe { base.copy_with_attributes(0.0, ptr::null(), Some(&descriptor)) };
                }
            }
            let opsz = opsz_value.unwrap_or_else(|| {
                unsafe { base.attribute(&CFString::from_str(OPTICAL_SIZE_ATTRIBUTE)) }
                    .and_then(|attribute| attribute.downcast::<CFNumber>().ok())
                    .and_then(|number| number.as_cgfloat())
                    .filter(|value| *value > 0.0)
                    .unwrap_or_else(|| unsafe { base.size() })
            });

            let optical_size_key = CFString::from_str(OPTICAL_SIZE_ATTRIBUTE);
            let tracking_key = CFString::from_str(UNSCALED_TRACKING_ATTRIBUTE);
            let (optical_size_value, tracking_value) =
                (CFNumber::new_f64(opsz), CFNumber::new_i32(0));
            let attributes = CFDictionary::<CFType, CFType>::from_slices(
                &[&optical_size_key, &tracking_key],
                &[&optical_size_value, &tracking_value],
            );
            let descriptor = unsafe { CTFontDescriptor::with_attributes(attributes.as_opaque()) };
            let font = unsafe { base.copy_with_attributes(size, ptr::null(), Some(&descriptor)) };
            Some(Self {
                font,
                _data: backing,
            })
        }

        pub(crate) fn advance_fixed(&self, glyph: u16) -> i64 {
            let mut advance = CGSize::new(0.0, 0.0);
            unsafe {
                self.font.advances_for_glyphs(
                    CTFontOrientation::Horizontal,
                    NonNull::from(&glyph),
                    &mut advance,
                    1,
                );
            }
            harfbuzz_position(advance.width as f32)
        }

        pub(crate) fn bounds(&self, glyph: u16) -> Option<[f32; 4]> {
            // Skia asks for the outline four times wider so hinting does not
            // roughen the advance direction, then scales the path back.
            let transform = CGAffineTransformMakeScale(4.0, 1.0);
            let path = unsafe { self.font.path_for_glyph(glyph, &transform) };
            match path {
                Some(path) => {
                    let mut sink = PathBounds::new();
                    unsafe {
                        CGPath::apply(
                            Some(&path),
                            ptr::from_mut(&mut sink).cast(),
                            Some(PathBounds::element),
                        );
                    }
                    sink.rect()
                }
                // Bitmap glyphs have no outline: Skia keeps CoreText's integer
                // bounds, rounded out and grown by a pixel for antialiasing.
                None => self.bitmap_bounds(glyph),
            }
        }

        fn bitmap_bounds(&self, glyph: u16) -> Option<[f32; 4]> {
            let glyph = NonNull::from(&glyph);
            let (mut advance, mut rect) = (
                CGSize::new(0.0, 0.0),
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0)),
            );
            unsafe {
                self.font.advances_for_glyphs(
                    CTFontOrientation::Horizontal,
                    glyph,
                    &mut advance,
                    1,
                );
                if advance.width == 0.0 && advance.height == 0.0 {
                    return None;
                }
                self.font.bounding_rects_for_glyphs(
                    CTFontOrientation::Horizontal,
                    glyph,
                    &mut rect,
                    1,
                );
            }
            let (width, height) = (rect.size.width, rect.size.height);
            if width <= 0.0 || height <= 0.0 {
                return None;
            }
            let x = rect.origin.x as f32;
            let y = (-rect.origin.y - height) as f32;
            let left = x.floor() as i32;
            let top = y.floor() as i32;
            let right = (x + width as f32).ceil() as i32;
            let bottom = (y + height as f32).ceil() as i32;
            Some([
                (left - 1) as f32,
                (top - 1) as f32,
                (right - left + 2) as f32,
                (bottom - top + 2) as f32,
            ])
        }

        pub(crate) fn ascent_descent(&self) -> (f32, f32) {
            let (line_ascent, line_descent) =
                unsafe { (self.font.ascent() as f32, self.font.descent() as f32) };
            let (mut ascent, descent) = if line_ascent < 3.0 || line_ascent + line_descent < 2.0 {
                (line_ascent, line_descent)
            } else {
                (round_to_scalar(line_ascent), round_to_scalar(line_descent))
            };
            // Times, Helvetica and Courier are stretched to the metrics of
            // their Microsoft counterparts.
            let family = unsafe { self.font.family_name() }.to_string();
            if matches!(family.as_str(), "Times" | "Helvetica" | "Courier") {
                ascent += ((ascent + descent) * 0.15 + 0.5).floor();
            }
            (ascent, descent)
        }
    }

    /// Reads one axis value out of the dictionary CoreText returns, which has
    /// number keys and values.
    fn variation_value(dict: &CFDictionary, tag: [u8; 4]) -> Option<f64> {
        // SAFETY: `CTFontCopyVariation` documents number keys and values.
        let dict: &CFDictionary<CFNumber, CFNumber> = unsafe { dict.cast_unchecked() };
        // SAFETY: same as above; the key is a number.
        unsafe { dict.get_unchecked(&CFNumber::new_i32(i32::from_be_bytes(tag))) }
            .and_then(|value| value.as_cgfloat())
    }

    /// Skia's path sink: only the points that reach the path count.
    struct PathBounds {
        started: bool,
        current: CGPoint,
        min_x: f32,
        max_x: f32,
        min_y: f32,
        max_y: f32,
        count: usize,
    }

    impl PathBounds {
        fn new() -> Self {
            Self {
                started: false,
                current: CGPoint::new(0.0, 0.0),
                min_x: 0.0,
                max_x: 0.0,
                min_y: 0.0,
                max_y: 0.0,
                count: 0,
            }
        }

        unsafe extern "C-unwind" fn element(context: *mut c_void, element: NonNull<CGPathElement>) {
            let this = unsafe { &mut *context.cast::<Self>() };
            let element = unsafe { element.as_ref() };
            let point = |index| unsafe { *element.points.as_ptr().add(index) };
            match element.r#type {
                CGPathElementType::MoveToPoint => {
                    this.started = false;
                    this.current = point(0);
                }
                CGPathElementType::AddLineToPoint => {
                    let end = point(0);
                    if this.current != end {
                        this.going_to(end);
                        this.push(end);
                    }
                }
                CGPathElementType::AddQuadCurveToPoint => {
                    let (control, end) = (point(0), point(1));
                    if this.current != control || this.current != end {
                        this.going_to(end);
                        this.push(control);
                        this.push(end);
                    }
                }
                CGPathElementType::AddCurveToPoint => {
                    let (first, second, end) = (point(0), point(1), point(2));
                    if this.current != first || this.current != second || this.current != end {
                        this.going_to(end);
                        this.push(first);
                        this.push(second);
                        this.push(end);
                    }
                }
                _ => {}
            }
        }

        fn going_to(&mut self, point: CGPoint) {
            if !self.started {
                self.started = true;
                self.push(self.current);
            }
            self.current = point;
        }

        fn push(&mut self, point: CGPoint) {
            // Skia converts the widened path to floats and scales it back.
            let x = (point.x as f32) * 0.25;
            let y = -(point.y as f32);
            if self.count == 0 {
                self.min_x = x;
                self.max_x = x;
                self.min_y = y;
                self.max_y = y;
            } else {
                self.min_x = self.min_x.min(x);
                self.max_x = self.max_x.max(x);
                self.min_y = self.min_y.min(y);
                self.max_y = self.max_y.max(y);
            }
            self.count += 1;
        }

        fn rect(&self) -> Option<[f32; 4]> {
            (self.count != 0).then_some([
                self.min_x,
                self.min_y,
                self.max_x - self.min_x,
                self.max_y - self.min_y,
            ])
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod platform {
    use parley::FontData;
    use skrifa::{
        FontRef, GlyphId,
        instance::Size,
        metrics::{GlyphMetrics, Metrics},
        raw::{TableProvider, types::F2Dot14},
    };

    use super::{Axis, harfbuzz_position, round_to_scalar, table_advance_units};

    /// Approximates the scaler from the font tables.
    pub(crate) struct ScalerFont {
        data: FontData,
        size: f32,
        units_per_em: u16,
        num_glyphs: u16,
        coords: Vec<F2Dot14>,
    }

    impl ScalerFont {
        pub(crate) fn new(
            data: &FontData,
            size: f32,
            _postscript_name: Option<String>,
            _axes: &[Axis],
            _settings: &[([u8; 4], f32)],
            coords: &[F2Dot14],
        ) -> Option<Self> {
            let font = FontRef::from_index(data.data.data(), data.index).ok()?;
            Some(Self {
                data: data.clone(),
                size,
                units_per_em: font.head().ok()?.units_per_em(),
                num_glyphs: font.maxp().ok()?.num_glyphs(),
                coords: coords.to_vec(),
            })
        }

        pub(crate) fn advance_fixed(&self, glyph: u16) -> i64 {
            let units = table_advance_units(
                &self.data,
                self.num_glyphs,
                self.units_per_em,
                u32::from(glyph),
                &self.coords,
            );
            harfbuzz_position(
                (f64::from(units) * f64::from(self.size) / f64::from(self.units_per_em)) as f32,
            )
        }

        pub(crate) fn bounds(&self, glyph: u16) -> Option<[f32; 4]> {
            let font = FontRef::from_index(self.data.data.data(), self.data.index).ok()?;
            let bounds = GlyphMetrics::new(&font, Size::unscaled(), self.coords.as_slice())
                .bounds(GlyphId::new(u32::from(glyph)))?;
            let scale = f64::from(self.size) / f64::from(self.units_per_em);
            let scale = |value: f64| (value * scale) as f32;
            Some([
                scale(f64::from(bounds.x_min)),
                -scale(f64::from(bounds.y_max)),
                scale(f64::from(bounds.x_max - bounds.x_min)),
                scale(f64::from(bounds.y_max - bounds.y_min)),
            ])
        }

        pub(crate) fn ascent_descent(&self) -> (f32, f32) {
            let Ok(font) = FontRef::from_index(self.data.data.data(), self.data.index) else {
                return (0.0, 0.0);
            };
            let metrics = Metrics::new(&font, Size::new(self.size), self.coords.as_slice());
            (
                round_to_scalar(metrics.ascent),
                round_to_scalar(-metrics.descent),
            )
        }
    }
}
