//! Content that follows a specific response from the renderer memory cache to its consumers.
//! A Document owns its request descriptor, canvas permissions and events.

pub(crate) mod image_budget;

use std::sync::{Arc, Weak};

use moli_parkable_image::ParkableImage;

use self::image_budget::{ImageDecodedBytesPermit, SharedImageResourceBudget};

/// A response and the derived content specific to this version. Individual
/// consumers still go through Fetch, including on a memory-cache hit.
#[derive(Clone, Debug)]
pub(crate) struct Resource<T> {
    pub(crate) payload: T,
    pub(crate) image_decode: Option<SharedImageDecode>,
}

impl<T> Resource<T> {
    pub(crate) fn uncached(payload: T) -> Self {
        Self {
            payload,
            image_decode: None,
        }
    }

    /// Account for the per-response slot and the allocation its weak reference
    /// can keep alive. The decoded payload has a separate, shared byte permit.
    pub(crate) fn derived_storage_bytes(&self) -> usize {
        self.image_decode.as_ref().map_or(0, |slot| {
            std::mem::size_of_val(&*slot.0) + size_of::<DecodedImage>()
        })
    }

    pub(crate) fn into_inner(self) -> T {
        self.payload
    }

    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> U) -> Resource<U> {
        Resource {
            payload: f(self.payload),
            image_decode: self.image_decode,
        }
    }
}

pub(crate) type EncodedImage = Resource<ParkableImage>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ImageDecodeMetadata {
    Raster(moli_image::RasterImageMetadata),
    Svg(moli_image::SvgImageMetadata),
}

impl ImageDecodeMetadata {
    pub(crate) fn retained_byte_len(self, encoded_len: usize) -> Option<usize> {
        match self {
            Self::Raster(metadata) => Some(metadata.decoded_byte_len()),
            // Reserve a conservative amount before the decoded tree can be measured.
            Self::Svg(_) => encoded_len.checked_mul(8),
        }
    }
}

/// One in-flight decode or weak result. The memory cache scopes its slot to
/// a response version. A coordinator can also key a slot by verified input
/// after all consumers have passed their own Fetch checks.
#[derive(Clone, Default, Debug)]
pub(crate) struct SharedImageDecode(Arc<tokio::sync::Mutex<Weak<DecodedImage>>>);

pub(crate) struct DecodedImage {
    pub(crate) content: DecodedImageContent,
    permit: ImageDecodedBytesPermit,
}

impl DecodedImage {
    pub(crate) fn new(content: DecodedImageContent, permit: ImageDecodedBytesPermit) -> Self {
        Self { content, permit }
    }

    fn matches(&self, metadata: ImageDecodeMetadata, svg_base_url: Option<&url::Url>) -> bool {
        match (&self.content, metadata) {
            (DecodedImageContent::Raster(_), ImageDecodeMetadata::Raster(_)) => true,
            (DecodedImageContent::Svg { base_url, .. }, ImageDecodeMetadata::Svg(_)) => {
                base_url.as_deref() == svg_base_url
            }
            _ => false,
        }
    }
}

impl Drop for DecodedImage {
    fn drop(&mut self) {
        match &self.content {
            DecodedImageContent::Raster(pixels) => self.permit.retire_with(pixels),
            DecodedImageContent::Svg { document, .. } => self.permit.retire_with(document),
        }
    }
}

#[derive(Clone)]
pub(crate) struct RasterImagePixels {
    pub(crate) srgb: Arc<moli_image::RgbaImage>,
    pub(crate) color_managed: Option<Arc<moli_image::ColorManagedRasterImage>>,
}

impl From<moli_image::DecodedRasterImage> for RasterImagePixels {
    fn from(decoded: moli_image::DecodedRasterImage) -> Self {
        Self {
            srgb: Arc::new(decoded.image),
            color_managed: decoded.color_managed.map(Arc::new),
        }
    }
}

#[derive(Clone)]
pub(crate) enum DecodedImageContent {
    Raster(RasterImagePixels),
    Svg {
        document: Arc<moli_svg_dom::SvgImageDocument>,
        base_url: Option<Arc<url::Url>>,
    },
}

impl SharedImageDecode {
    pub(crate) fn in_use(&self) -> bool {
        Arc::strong_count(&self.0) > 1
    }

    /// Serialize only work on this representation. Waiting consumers never
    /// take a decoder permit or hold the renderer cache lock.
    pub(crate) async fn get_or_decode(
        &self,
        budget: &SharedImageResourceBudget,
        metadata: ImageDecodeMetadata,
        svg_base_url: Option<&url::Url>,
        decode: impl Future<Output = Result<Arc<DecodedImage>, String>>,
    ) -> Result<Arc<DecodedImage>, String> {
        let mut slot = self.0.lock().await;
        if let Some(decoded) = slot.upgrade()
            && decoded.permit.belongs_to(budget)
            && decoded.matches(metadata, svg_base_url)
        {
            return Ok(decoded);
        }

        let decoded = decode.await?;
        *slot = Arc::downgrade(&decoded);
        Ok(decoded)
    }
}
