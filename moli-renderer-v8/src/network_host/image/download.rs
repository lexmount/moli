use std::{ops::Range, sync::Arc};

use moli_file_api::{BlobData, BlobReadCompletion, BlobSource};
use moli_parkable_image::ParkableImage;

use crate::runtime::{RendererDownloadBody, RendererPendingDownloadResponse};

#[derive(Debug)]
struct ImageBytes(ParkableImage);

impl BlobSource for ImageBytes {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        // Restoring parked bytes may involve disk I/O. Only the download task
        // reads them, in the same bounded chunks as other retained blobs.
        let image = self.0.clone();
        tokio::task::spawn_blocking(move || {
            complete(image.read_range(range.start, range.len()));
        });
    }
}

impl crate::native_bridge::ImageResponseDescriptor {
    pub(crate) fn download_headers(headers: &[(String, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
        headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-disposition"))
            .cloned()
            .collect()
    }

    /// Capture the representation delivered by the image loader, including a
    /// service worker's response. Only successfully decoded elements expose it.
    pub(crate) fn with_download(
        mut self,
        url: &url::Url,
        download_headers: Vec<(String, Vec<u8>)>,
        encoded: &ParkableImage,
    ) -> Self {
        if !matches!(url.scheme(), "http" | "https") {
            return self;
        }
        let body = BlobData::from_source(Arc::new(ImageBytes(encoded.clone())), encoded.len());
        self.download = Some(Arc::new(RendererPendingDownloadResponse {
            final_url: url.to_string(),
            // This is a local blob download. A valid image can have arrived
            // with an HTTP error status, which still fails ordinary downloads.
            status: 200,
            headers: download_headers,
            body: RendererDownloadBody::Blob(body),
        }));
        self
    }
}
