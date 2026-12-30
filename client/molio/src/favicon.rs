use std::io::Cursor;
#[cfg(not(target_env = "ohos"))]
use std::sync::Arc;

#[cfg(not(target_env = "ohos"))]
use gpui::RenderImage;
#[cfg(not(target_env = "ohos"))]
use image::Frame;
#[cfg(not(target_env = "ohos"))]
pub type Icon = Arc<RenderImage>;
#[cfg(target_env = "ohos")]
pub type Icon = RgbaImage;
use image::{ImageFormat, ImageReader, Limits, RgbaImage};
use moli_core::{RendererViewportNavigation, network::ResourceRequestClient, runtime::Browser};
use moli_fetch::{
    BrowserRequestMetadata, FetchCancelHandle, Request, RequestCredentialsMode, RequestMode,
    RequestResourceType, ensure_http_status_success,
};
use moli_layout::LayoutSize;
use moli_svg_dom::SvgImageDocument;
use url::Url;

const ICON_PIXELS: u32 = 32;
const MAX_ICON_DIMENSION: u32 = 4096;
const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;

pub async fn load(browser: &Browser, navigation: &RendererViewportNavigation) -> Option<Icon> {
    // The browser fetches icons outside the Document loader. Keep this tab's
    // emulated preference local to its icon requests.
    let client = browser
        .resource_request_client()
        .fork_with_isolated_page_network_policy();
    client
        .page_network_policy()
        .set_prefers_dark_color_scheme(navigation.prefers_dark_color_scheme);
    for url in navigation.favicon_urls.iter() {
        let Ok((bytes, url)) = fetch_icon(&client, &navigation.url, url.clone()).await else {
            continue;
        };
        if let Ok(Some(icon)) = tokio::task::spawn_blocking(move || decode(&bytes, url)).await {
            return Some(icon);
        }
    }
    None
}

async fn fetch_icon(
    client: &ResourceRequestClient,
    document: &Url,
    url: Url,
) -> anyhow::Result<(Vec<u8>, Url)> {
    anyhow::ensure!(matches!(url.scheme(), "http" | "https" | "data"));
    let request = Request::new_browser("GET", url, None, Vec::new(), document.into())
        .with_initiator_url(document)
        .without_inferred_referrer()
        .with_request_mode(RequestMode::NoCors)
        .with_credentials_mode(RequestCredentialsMode::Include)
        .with_browser_request_metadata(BrowserRequestMetadata::Image)
        .with_resource_type(RequestResourceType::Image)
        .with_page_network_policy();
    let mut response = client
        .fetch_raw_stream_with_cancel(request, FetchCancelHandle::new())
        .await?;
    ensure_http_status_success(response.final_url.as_str(), response.status, false)?;
    let final_url = response.final_url.clone();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.next_chunk().await {
        anyhow::ensure!(
            chunk.len() <= MAX_ICON_BYTES - bytes.len(),
            "favicon is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    response.finish().await?;
    Ok((bytes, final_url))
}

fn decode(bytes: &[u8], url: Url) -> Option<Icon> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let image = match reader.format() {
        Some(ImageFormat::WebP) => decode_webp_icon(bytes)?,
        Some(_) => {
            let mut limits = Limits::default();
            limits.max_image_width = Some(MAX_ICON_DIMENSION);
            limits.max_image_height = Some(MAX_ICON_DIMENSION);
            limits.max_alloc = Some(moli_image::MAX_DECODED_RGBA_BYTES as u64);
            reader.limits(limits);
            reader
                .decode()
                .ok()?
                .thumbnail(ICON_PIXELS, ICON_PIXELS)
                .into_rgba8()
        }
        None => rasterize_svg(bytes, url)?,
    };
    #[cfg(target_env = "ohos")]
    {
        Some(image)
    }
    #[cfg(not(target_env = "ohos"))]
    {
        let mut image = image;
        for pixel in image.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Some(Arc::new(RenderImage::new([Frame::new(image)])))
    }
}

fn decode_webp_icon(bytes: &[u8]) -> Option<RgbaImage> {
    let source = moli_image::probe_raster_image(bytes).ok()?;
    let longest = source.width.max(source.height);
    if longest > MAX_ICON_DIMENSION {
        return None;
    }
    let scale = f64::from(ICON_PIXELS) / f64::from(longest);
    let pixels = moli_image::RasterDecodePlan::new(source, scale)
        .decode(bytes)
        .ok()?;
    let rgba = RgbaImage::from_raw(pixels.width, pixels.height, pixels.rgba)?;
    // Fit the original aspect ratio, before rounding to a power-of-two level.
    let fit = |axis| (f64::from(axis) * scale).round().max(1.0) as u32;
    let size = (fit(source.width), fit(source.height));
    if rgba.dimensions() == size {
        return Some(rgba);
    }
    Some(image::imageops::thumbnail(&rgba, size.0, size.1))
}

fn rasterize_svg(bytes: &[u8], url: Url) -> Option<RgbaImage> {
    let image = SvgImageDocument::parse(bytes, url).ok()?;
    let natural = image.metadata();
    let (width, height) = (natural.concrete_width, natural.concrete_height);
    if [width, height]
        .iter()
        .any(|&axis| !axis.is_finite() || axis <= 0.0)
    {
        return None;
    }
    let scale = ICON_PIXELS as f32 / width.max(height);
    let width = (width * scale).round().max(1.0) as u32;
    let height = (height * scale).round().max(1.0) as u32;
    let scene = image.layout(LayoutSize::new(width as f32, height as f32))?;
    let raster = moli_paint::raster_svg_scene(&scene, width, height).ok()?;
    RgbaImage::from_raw(width, height, raster.rgba)
}

#[cfg(all(test, not(target_env = "ohos")))]
mod tests {
    use super::*;

    #[test]
    fn webp_favicon_decodes_to_bgra_and_respects_the_icon_limit() {
        // A red 65x3 lossless WebP. Its 33x2 decode must fit a 32x1 icon.
        let bytes =
            b"RIFF\x1c\0\0\0WEBPVP8L\x0f\0\0\0/@\x80\0\0\x07\x10\xfd\x8f\xfe\x07\x22\xa2\xff\x01\0";
        let url = Url::parse("https://example.test/favicon.ico").unwrap();
        let icon = decode(bytes, url.clone()).unwrap();
        assert_eq!(icon.as_bytes(0).unwrap(), [0, 0, 255, 255].repeat(32));

        let mut wide = *bytes;
        // VP8L stores width - 1 in the low 14 bits.
        wide[21..23].copy_from_slice(&0x5000_u16.to_le_bytes());
        assert_eq!(moli_image::probe_raster_image(&wide).unwrap().width, 4097);
        assert!(decode(&wide, url).is_none());
    }

    #[test]
    fn deep_svg_favicon_renders_on_the_blocking_worker_stack() {
        tokio::runtime::Builder::new_current_thread()
            .thread_stack_size(2 * 1024 * 1024)
            .build()
            .unwrap()
            .block_on(async {
                tokio::task::spawn_blocking(|| {
                    // Opacity keeps the groups nested in the converted scene.
                    let source = format!(
                        "<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'>{}<rect width='10' height='10' fill='red'/>{}</svg>",
                        "<g opacity='0.999'>".repeat(1023),
                        "</g>".repeat(1023),
                    );
                    let url = Url::parse("https://example.test/favicon.svg").unwrap();
                    let image = rasterize_svg(source.as_bytes(), url).expect("deep SVG favicon");
                    assert_eq!(image.dimensions(), (ICON_PIXELS, ICON_PIXELS));
                    let pixel = image.get_pixel(ICON_PIXELS / 2, ICON_PIXELS / 2);
                    assert!(pixel[0] > 0 && pixel[3] > 0, "{pixel:?}");
                })
                .await
                .unwrap();
            });
    }
}
