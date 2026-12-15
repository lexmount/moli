//! Content that follows a specific response from the renderer memory cache to its consumers.
//! A Document owns its request descriptor, canvas permissions and events.

pub(crate) mod image_budget;

use std::sync::{Arc, OnceLock, Weak};

use moli_parkable_image::ParkableImage;
use parking_lot::Mutex;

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

/// A fresh slot belongs to one response version. Only a hit on that exact
/// memory-cache entry can obtain another handle. The last consumer releases
/// the decoded bytes even if the encoded response stays cached.
#[derive(Clone, Default, Debug)]
pub(crate) struct SharedImageDecode(Arc<tokio::sync::Mutex<Weak<DecodedImage>>>);

pub(crate) struct DecodedImage {
    pub(crate) content: DecodedImageContent,
    permit: ImageDecodedBytesPermit,
    // Keep at most one discardable reference per decode, even when different
    // request slots (or densities) share the same pixels.
    previous: Mutex<Weak<PreviousImagePixels>>,
}

impl DecodedImage {
    pub(crate) fn new(content: DecodedImageContent, permit: ImageDecodedBytesPermit) -> Self {
        Self {
            content,
            permit,
            previous: Mutex::default(),
        }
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

    pub(crate) fn retain_for_display(self: &Arc<Self>) -> Arc<PreviousImagePixels> {
        let mut previous = self.previous.lock();
        if let Some(shared) = previous.upgrade() {
            shared.replacement.get_or_init(Arc::default);
            return shared;
        }
        let shared = Arc::new(PreviousImagePixels {
            pixels: Mutex::new(Some(self.clone())),
            replacement: OnceLock::new(),
        });
        *previous = Arc::downgrade(&shared);
        shared
    }
}

pub(crate) struct PreviousImagePixels {
    pixels: Mutex<Option<Arc<DecodedImage>>>,
    // Only shared displays need to coordinate concurrent replacements.
    // A worker can join without owning the old image or blocking paint.
    pub(crate) replacement: OnceLock<Arc<SharedReplacement>>,
}

#[derive(Default)]
pub(crate) struct SharedReplacement {
    first: OnceLock<([u8; 32], Mutex<Weak<DecodedImage>>)>,
}

impl SharedReplacement {
    /// Two responses can arrive before either has entered the Document's
    /// available-image list. Share one reservation only for identical input.
    pub(crate) fn decode(
        &self,
        bytes: &[u8],
        metadata: ImageDecodeMetadata,
        base_url: Option<&url::Url>,
        decode: impl FnOnce() -> Result<Arc<DecodedImage>, String>,
    ) -> Result<Arc<DecodedImage>, String> {
        let digest = moli_crypto::sha256_digest(bytes);
        let (first, shared) = self.first.get_or_init(|| (digest, Mutex::default()));
        if *first != digest {
            return decode();
        }
        let mut slot = shared.lock();
        if let Some(decoded) = slot.upgrade()
            && decoded.matches(metadata, base_url)
        {
            return Ok(decoded);
        }
        let decoded = decode()?;
        *slot = Arc::downgrade(&decoded);
        Ok(decoded)
    }
}

impl PreviousImagePixels {
    pub(crate) fn with_image<T>(&self, read: impl FnOnce(&DecodedImage) -> T) -> Option<T> {
        self.pixels.lock().as_deref().map(read)
    }

    /// Keep a normal consumer's decode intact. Drop the byte permit before
    /// waking any other replacement that may also need to retry its reserve.
    pub(crate) fn release_if_unused(&self) -> bool {
        let mut pixels = self.pixels.lock();
        let Some(decoded) = pixels.take() else {
            return false;
        };
        if let Err(in_use) = Arc::try_unwrap(decoded) {
            *pixels = Some(in_use);
            return false;
        }
        true
    }
}

pub(crate) enum DecodedImageContent {
    Raster(Arc<moli_image::RgbaImage>),
    Svg {
        document: Arc<moli_svg_dom::SvgImageDocument>,
        base_url: Option<Arc<url::Url>>,
    },
}

impl SharedImageDecode {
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
