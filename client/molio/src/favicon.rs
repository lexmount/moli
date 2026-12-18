use std::{io::Cursor, sync::Arc};

use gpui::RenderImage;
use image::{Frame, ImageReader, Limits, RgbaImage};
use moli_core::{RendererViewportNavigation, network::ResourceRequestClient, runtime::Browser};
use moli_fetch::{
    BrowserRequestMetadata, FetchCancelHandle, Request, RequestCredentialsMode, RequestMode,
    RequestResourceType, ensure_http_status_success,
};
use moli_layout::LayoutSize;
use moli_svg_dom::SvgImageDocument;
use url::Url;

const ICON_PIXELS: u32 = 32;
const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;

pub async fn load(
    browser: &Browser,
    navigation: &RendererViewportNavigation,
) -> Option<Arc<RenderImage>> {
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

fn decode(bytes: &[u8], url: Url) -> Option<Arc<RenderImage>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut image = if reader.format().is_some() {
        let mut limits = Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(moli_image::MAX_DECODED_RGBA_BYTES as u64);
        reader.limits(limits);
        reader
            .decode()
            .ok()?
            .thumbnail(ICON_PIXELS, ICON_PIXELS)
            .into_rgba8()
    } else {
        rasterize_svg(bytes, url)?
    };
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([Frame::new(image)])))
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

#[cfg(test)]
mod tests {
    use super::*;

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
