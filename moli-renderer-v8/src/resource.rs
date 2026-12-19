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
            std::mem::size_of_val(&*slot.0) + size_of::<ImageSource>()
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
pub(crate) struct SharedImageDecode(Arc<tokio::sync::Mutex<Weak<ImageSource>>>);

/// A shareable response version. Request URL, permissions, source density and
/// load events always stay with the consumer. Neither kind borrows a Document.
pub(crate) enum ImageSource {
    Raster(RasterSource),
    Svg {
        document: Arc<moli_svg_dom::SvgImageDocument>,
        base_url: Option<Arc<url::Url>>,
        permit: ImageDecodedBytesPermit,
    },
}

/// Retain the parkable handle, never its reader lease. The bytes can be
/// parked even while the response is displayed or a capture retains it.
pub(crate) struct RasterSource {
    pub(crate) encoded: ParkableImage,
    pub(crate) metadata: moli_image::RasterImageMetadata,
    pub(crate) pixels: DecodedPixels,
}

/// A transient pixel allocation has a separate lifetime from its input.
pub(crate) struct DecodedPixels {
    pub(crate) image: Arc<moli_image::RgbaImage>,
    pub(crate) permit: ImageDecodedBytesPermit,
}

impl Drop for DecodedPixels {
    fn drop(&mut self) {
        self.permit.retire_with(&self.image);
    }
}

impl ImageSource {
    fn matches(
        &self,
        budget: &SharedImageResourceBudget,
        metadata: ImageDecodeMetadata,
        svg_base_url: Option<&url::Url>,
    ) -> bool {
        match (self, metadata) {
            (Self::Raster(source), ImageDecodeMetadata::Raster(metadata)) => {
                source.pixels.permit.belongs_to(budget) && source.metadata == metadata
            }
            (
                Self::Svg {
                    base_url, permit, ..
                },
                ImageDecodeMetadata::Svg(_),
            ) => permit.belongs_to(budget) && base_url.as_deref() == svg_base_url,
            _ => false,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        image: Arc<moli_image::RgbaImage>,
        permit: ImageDecodedBytesPermit,
    ) -> Self {
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        Self::Raster(RasterSource {
            metadata: moli_image::probe_raster_image(&bytes).unwrap(),
            encoded: moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes),
            pixels: DecodedPixels { image, permit },
        })
    }
}

impl Drop for ImageSource {
    fn drop(&mut self) {
        match self {
            Self::Svg {
                document, permit, ..
            } => permit.retire_with(document),
            Self::Raster(source) => tracing::trace!(
                encoded_bytes = source.encoded.len(),
                resident_bytes = source.encoded.retained_memory_bytes(),
                "released raster source"
            ),
        }
    }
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
        decode: impl Future<Output = Result<Arc<ImageSource>, String>>,
    ) -> Result<Arc<ImageSource>, String> {
        let mut slot = self.0.lock().await;
        if let Some(decoded) = slot.upgrade()
            && decoded.matches(budget, metadata, svg_base_url)
        {
            return Ok(decoded);
        }

        let decoded = decode.await?;
        *slot = Arc::downgrade(&decoded);
        Ok(decoded)
    }
}
