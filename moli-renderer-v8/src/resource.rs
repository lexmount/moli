//! Content that follows a specific response from the renderer memory cache to its consumers.
//! A Document owns its request descriptor, canvas permissions and events.

pub(crate) mod image_budget;
pub(crate) mod decode_budget;
pub(crate) mod raster_cache;
use self::raster_cache::RasterSource;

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

/// One in-flight decode or weak result. The memory cache scopes its slot to
/// a response version. A coordinator can also key a slot by verified input
/// after all consumers have passed their own Fetch checks.
#[derive(Clone, Default, Debug)]
pub(crate) struct SharedImageDecode(Arc<tokio::sync::Mutex<Weak<ImageSource>>>);

#[derive(Clone)]
pub(crate) struct RasterImagePixels {
    pub(crate) srgb: moli_image::PixelLease,
    pub(crate) color_managed: Option<Arc<Resident<moli_image::ColorManagedRasterImage>>>,
}

impl RasterImagePixels {
    fn new(
        image: moli_image::RgbaImage,
        colors: Option<moli_image::ColorManagedRasterImage>,
        mut permit: ImageDecodedBytesPermit,
    ) -> Self {
        // Paint and Canvas can outlive each other. Charge each plane until
        // its own last view is dropped, including after cache eviction.
        let color_managed = colors.map(|data| {
            Arc::new(Resident {
                data,
                permit: permit.split_off(image.rgba.len()),
            })
        });
        permit.shrink_to(image.rgba.len());
        Self {
            srgb: Arc::new(Resident {
                data: image,
                permit,
            }),
            color_managed,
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

 /// A shareable response version. Request URL, permissions, source density and
/// load events always stay with the consumer. Neither kind borrows a Document.
pub(crate) enum ImageSource {
    Raster(Arc<RasterSource>),
    Svg {
        document: Arc<Resident<moli_svg_dom::SvgImageDocument>>,
        base_url: Option<Arc<url::Url>>,
    },
}

/// All projections share one allocation and return its charge on last drop.
pub(crate) struct Resident<T> {
    pub(crate) data: T,
    pub(crate) permit: ImageDecodedBytesPermit,
}

impl AsRef<[u8]> for Resident<moli_image::RgbaImage> {
    fn as_ref(&self) -> &[u8] {
        self.data.as_ref()
    }
}

impl moli_image::PixelStorage for Resident<moli_image::RgbaImage> {
    fn image(&self) -> &moli_image::RgbaImage {
        &self.data
    }

    fn into_image(self: Arc<Self>) -> moli_image::RgbaImage {
        Arc::try_unwrap(self).map_or_else(|shared| shared.data.clone(), |owned| owned.data)
    }
}

impl std::fmt::Debug for Resident<moli_svg_dom::SvgImageDocument> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.data, f)
    }
}

impl moli_layout::svg::SvgImageSource for Resident<moli_svg_dom::SvgImageDocument> {
    fn metadata(&self) -> moli_image::SvgImageMetadata {
        self.data.metadata()
    }
    fn layout(
        &self,
        size: moli_layout::LayoutSize,
    ) -> Option<Arc<moli_layout::svg::SvgPaintScene>> {
        self.data.layout(size)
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
                source.matches(budget, metadata)
            }
            (Self::Svg { base_url, document }, ImageDecodeMetadata::Svg(_)) => {
                document.permit.belongs_to(budget) && base_url.as_deref() == svg_base_url
            }
            _ => false,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(image: moli_image::RgbaImage, permit: ImageDecodedBytesPermit) -> Self {
        let bytes = moli_image::encode_png(&image).unwrap().bytes;
        let source = RasterSource::new(
            raster_cache::RasterCache::new(permit.budget.clone()),
            moli_parkable_image::ParkableImageManager::default().from_frozen_bytes(bytes.clone()),
            moli_image::probe_raster_image(&bytes).unwrap(),
        )
        .unwrap();
        source.prime(RasterImagePixels::new(image, None, permit));
        Self::Raster(source)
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
