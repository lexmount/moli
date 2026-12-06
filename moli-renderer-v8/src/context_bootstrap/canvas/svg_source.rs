//! Immutable external SVG image snapshots, resolved at the consumer's viewport.

use super::pixels::CanvasImage;
use std::sync::Arc;

pub(super) struct SvgSource {
    image: Arc<crate::resource::Resident<moli_svg_dom::SvgImageDocument>>,
    viewport: (f32, f32),
    pub(super) origin_clean: bool,
}

impl SvgSource {
    pub(super) fn new(
        image: Arc<crate::resource::Resident<moli_svg_dom::SvgImageDocument>>,
        origin_clean: bool,
    ) -> Self {
        let metadata = image.data.metadata();
        Self {
            image,
            viewport: (metadata.concrete_width, metadata.concrete_height),
            origin_clean,
        }
    }

    pub(super) fn render_for_draw(
        &self,
        source: [f64; 4],
        destination: [f64; 4],
        transform: moli_layout::LayoutTransform2D,
    ) -> Result<Option<CanvasImage>, String> {
        use super::path::coordinates::{NativeAffine, Scalar};
        let (width, height) = self.dimensions();
        if destination[2] == 0.0
            || destination[3] == 0.0
            || !super::image_paint::source_rect_intersects_image(source, [width, height])
            || NativeAffine::inverse(kurbo::Affine::new(transform.coefficients)).is_none()
        {
            return Ok(None);
        }
        let [a, b, c, d, _, _] = transform.coefficients;
        let x = Scalar::new(width) * Scalar::new(destination[2]) / Scalar::new(source[2]);
        let y = Scalar::new(height) * Scalar::new(destination[3]) / Scalar::new(source[3]);
        let raster_width = (x * Scalar::new(a))
            .lossy()
            .hypot((x * Scalar::new(b)).lossy())
            .ceil()
            .max(1.0);
        let raster_height = (y * Scalar::new(c))
            .lossy()
            .hypot((y * Scalar::new(d)).lossy())
            .ceil()
            .max(1.0);
        if !raster_width.is_finite()
            || !raster_height.is_finite()
            || raster_width > f64::from(u32::MAX)
            || raster_height > f64::from(u32::MAX)
        {
            return Err("SVG raster dimensions exceed the supported image surface.".to_owned());
        }
        self.render_region(
            [width, height],
            [0.0, 0.0, width, height],
            raster_width as u32,
            raster_height as u32,
        )
        .map(Some)
    }

    pub(super) fn has_natural_dimensions(&self) -> bool {
        let metadata = self.image.data.metadata();
        metadata.intrinsic_width.is_some() && metadata.intrinsic_height.is_some()
    }

    pub(super) fn dimensions(&self) -> (f64, f64) {
        (f64::from(self.viewport.0), f64::from(self.viewport.1))
    }

    pub(super) fn with_default_size(self, width: f32, height: f32) -> Result<Self, String> {
        let (width, height) = self
            .image
            .data
            .metadata()
            .concrete_size_for((width, height));
        self.with_viewport(width, height)
    }

    pub(super) fn with_viewport(mut self, width: f32, height: f32) -> Result<Self, String> {
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return Err("Invalid SVG image viewport.".to_owned());
        }
        self.viewport = (width, height);
        Ok(self)
    }

    pub(super) fn render_region(
        &self,
        [image_width, image_height]: [f64; 2],
        [x, y, width, height]: [f64; 4],
        output_width: u32,
        output_height: u32,
    ) -> Result<CanvasImage, String> {
        let sx = f64::from(output_width) / width;
        let sy = f64::from(output_height) / height;
        let scene = self
            .image
            .data
            .layout(moli_layout::LayoutSize::new(
                self.viewport.0,
                self.viewport.1,
            ))
            .ok_or_else(|| "Unable to resolve the SVG image viewport.".to_owned())?;
        let size = scene.size();
        let transform = moli_layout::LayoutTransform2D {
            coefficients: [
                sx * image_width / f64::from(size.width),
                0.0,
                0.0,
                sy * image_height / f64::from(size.height),
                -x * sx,
                -y * sy,
            ],
        };
        let mut snapshot = moli_layout::PaintSnapshot::new(
            moli_layout::PaintViewport::new(output_width, output_height, 1.0),
            moli_layout::PaintColor::TRANSPARENT,
        );
        scene.paint_image(&mut snapshot, transform);
        let image = moli_paint::raster_snapshot(&snapshot).map_err(|error| error.to_string())?;
        CanvasImage::rgba8(image.width, image.height, image.rgba)
            .map(|image| image.with_origin_clean(self.origin_clean))
            .ok_or_else(|| "Unable to allocate SVG image pixels.".to_owned())
    }

    pub(super) fn rasterize(
        self,
        default_width: f32,
        default_height: f32,
    ) -> Result<CanvasImage, String> {
        let source = self.with_default_size(default_width, default_height)?;
        let (width, height) = source.dimensions();
        source.render_region(
            [width, height],
            [0.0, 0.0, width, height],
            width.round() as u32,
            height.round() as u32,
        )
    }
}
