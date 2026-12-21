// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Natural sizing and the 300×150 default concrete object size follow Blink’s
// LayoutSVGRoot::UnscaledNaturalSizingInfo and ConcreteObjectSize.

/// Maximum encoded SVG body admitted to the static image decoder.
///
/// SVG parsing expands XML, paths, text, and embedded data into a substantially
/// larger tree. Keeping this below the raster input limit bounds that expansion
/// before the image document is parsed.
pub const MAX_ENCODED_SVG_BYTES: usize = 16 * 1024 * 1024;

const DEFAULT_OBJECT_SIZE: (f32, f32) = (300.0, 150.0);

/// Natural SVG sizing data and its CSS default concrete object size.
///
/// Width and height stay optional because a `viewBox` supplies an intrinsic
/// ratio, not intrinsic pixel dimensions. `concrete_*` applies the CSS Images
/// default-object-size algorithm against 300x150, matching Blink's
/// `ConcreteObjectSize` boundary for SVG image resources.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgImageMetadata {
    pub intrinsic_width: Option<f32>,
    pub intrinsic_height: Option<f32>,
    pub intrinsic_ratio: Option<f32>,
    pub concrete_width: f32,
    pub concrete_height: f32,
}

impl SvgImageMetadata {
    /// Correct the intrinsic axes for an HTML image request's pixel density
    /// before filling in missing dimensions with the default sizing algorithm.
    pub fn density_corrected_natural_size(self, density: f64) -> (f32, f32) {
        let density = if density > 0.0 { density } else { 1.0 };
        let scale = |dimension: f32| (f64::from(dimension) / density) as f32;
        concrete_object_size(
            self.intrinsic_width.map(scale),
            self.intrinsic_height.map(scale),
            self.intrinsic_ratio,
            DEFAULT_OBJECT_SIZE,
        )
    }

    /// Resolves missing natural axes against the consumer's default object size.
    pub fn concrete_size_for(self, default_size: (f32, f32)) -> (f32, f32) {
        concrete_object_size(
            self.intrinsic_width,
            self.intrinsic_height,
            self.intrinsic_ratio,
            default_size,
        )
    }

    pub fn concrete_dimensions(self) -> Option<(u32, u32)> {
        Some((
            rounded_dimension(self.concrete_width)?,
            rounded_dimension(self.concrete_height)?,
        ))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SvgDecodeError {
    #[error("encoded SVG contains {actual} bytes, exceeding the {max}-byte input budget")]
    EncodedBufferBudgetExceeded { actual: usize, max: usize },
    #[error("SVG source is not valid UTF-8")]
    InvalidUtf8,
    #[error("SVG source is not well-formed XML: {0}")]
    MalformedXml(String),
    #[error("SVG source has no root <svg> start tag")]
    MissingRoot,
}

/// Reads SVG natural sizing without constructing a vector tree.
pub fn probe_svg_image(bytes: &[u8]) -> Result<SvgImageMetadata, SvgDecodeError> {
    check_encoded_budget(bytes)?;
    let source = std::str::from_utf8(bytes).map_err(|_| SvgDecodeError::InvalidUtf8)?;
    let attributes = svg_root_attributes(source)?;
    let metadata = svg_image_metadata_from_root_attributes(
        attributes.width,
        attributes.height,
        attributes.view_box,
    );
    // An external SVG that opts out of preserving its aspect ratio needs
    // both natural lengths to supply its own size to the embedding element.
    if attributes.stretch
        && (metadata.intrinsic_width.is_none() || metadata.intrinsic_height.is_none())
    {
        return Ok(svg_image_metadata_from_root_attributes(None, None, None));
    }
    Ok(metadata)
}

/// Resolves natural SVG sizing directly from one live root element's textual
/// attributes without serializing or constructing a vector tree.
///
/// Inline-SVG layout adapters use this metadata-only boundary so geometry
/// demands can honor `width`, `height`, and `viewBox` before building a scene.
pub fn svg_image_metadata_from_root_attributes(
    width: Option<&str>,
    height: Option<&str>,
    view_box: Option<&str>,
) -> SvgImageMetadata {
    let intrinsic_width = width.and_then(svg_absolute_length);
    let intrinsic_height = height.and_then(svg_absolute_length);
    let view_box_ratio = view_box
        .and_then(svg_view_box)
        .map(|(width, height)| width / height);
    let intrinsic_ratio = intrinsic_width
        .zip(intrinsic_height)
        .filter(|(_, height)| *height > 0.0)
        .map(|(width, height)| width / height)
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .or(view_box_ratio)
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0);
    let (concrete_width, concrete_height) = concrete_object_size(
        intrinsic_width,
        intrinsic_height,
        intrinsic_ratio,
        DEFAULT_OBJECT_SIZE,
    );
    SvgImageMetadata {
        intrinsic_width,
        intrinsic_height,
        intrinsic_ratio,
        concrete_width,
        concrete_height,
    }
}

fn concrete_object_size(
    width: Option<f32>,
    height: Option<f32>,
    ratio: Option<f32>,
    (default_width, default_height): (f32, f32),
) -> (f32, f32) {
    match (width, height, ratio) {
        (Some(width), Some(height), _) => (width, height),
        (Some(width), None, Some(ratio)) => (width, width / ratio),
        (Some(width), None, None) => (width, default_height),
        (None, Some(height), Some(ratio)) => (height * ratio, height),
        (None, Some(height), None) => (default_width, height),
        (None, None, Some(ratio)) => {
            let width_at_default_height = default_height * ratio;
            if width_at_default_height <= default_width {
                (width_at_default_height, default_height)
            } else {
                (default_width, default_width / ratio)
            }
        }
        (None, None, None) => (default_width, default_height),
    }
}

fn check_encoded_budget(bytes: &[u8]) -> Result<(), SvgDecodeError> {
    if bytes.len() > MAX_ENCODED_SVG_BYTES {
        return Err(SvgDecodeError::EncodedBufferBudgetExceeded {
            actual: bytes.len(),
            max: MAX_ENCODED_SVG_BYTES,
        });
    }
    Ok(())
}

#[derive(Default)]
struct SvgRootAttributes<'a> {
    width: Option<&'a str>,
    height: Option<&'a str>,
    view_box: Option<&'a str>,
    stretch: bool,
}

/// Streams only the XML root start tag. This deliberately avoids constructing
/// an XML DOM on the network completion path. The
/// bounded worker performs the full parse exactly once after admission.
fn svg_root_attributes(source: &str) -> Result<SvgRootAttributes<'_>, SvgDecodeError> {
    let mut root_is_svg = false;
    let mut attributes = SvgRootAttributes::default();
    for token in xmlparser::Tokenizer::from(source) {
        match token.map_err(|error| SvgDecodeError::MalformedXml(error.to_string()))? {
            xmlparser::Token::ElementStart { local, .. } => {
                if root_is_svg || local.as_str() != "svg" {
                    return Err(SvgDecodeError::MissingRoot);
                }
                root_is_svg = true;
            }
            xmlparser::Token::Attribute {
                prefix,
                local,
                value,
                ..
            } if root_is_svg && prefix.as_str().is_empty() => match local.as_str() {
                "width" => attributes.width = Some(value.as_str()),
                "height" => attributes.height = Some(value.as_str()),
                "viewBox" => attributes.view_box = Some(value.as_str()),
                "preserveAspectRatio" => {
                    let mut tokens = value.as_str().split_ascii_whitespace();
                    attributes.stretch = matches!(
                        (tokens.next(), tokens.next(), tokens.next()),
                        (Some("none"), None | Some("meet" | "slice"), None)
                    );
                }
                _ => {}
            },
            xmlparser::Token::ElementEnd { .. } if root_is_svg => return Ok(attributes),
            _ => {}
        }
    }
    Err(SvgDecodeError::MissingRoot)
}

fn svg_absolute_length(value: &str) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() || value.ends_with('%') {
        return None;
    }
    let units = [
        ("px", 1.0_f32),
        ("in", 96.0),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
        ("q", 96.0 / 101.6),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
    ];
    let (number, scale) = units
        .iter()
        .find_map(|(unit, scale)| value.strip_suffix(unit).map(|number| (number, *scale)))
        .unwrap_or((value.as_str(), 1.0));
    let number = number.trim().parse::<f32>().ok()?;
    let resolved = number * scale;
    (resolved.is_finite() && resolved >= 0.0).then_some(resolved)
}

fn svg_view_box(value: &str) -> Option<(f32, f32)> {
    let mut parts = value
        .split(|ch: char| ch == ',' || ch.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .map(str::parse::<f32>);
    let _min_x = parts.next()?.ok()?;
    let _min_y = parts.next()?.ok()?;
    let width = parts.next()?.ok()?;
    let height = parts.next()?.ok()?;
    if parts.next().is_some() || !width.is_finite() || !height.is_finite() {
        return None;
    }
    (width > 0.0 && height > 0.0).then_some((width, height))
}

fn rounded_dimension(value: f32) -> Option<u32> {
    if !value.is_finite() || value < 0.0 || value > u32::MAX as f32 {
        return None;
    }
    Some(value.round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_natural_dimensions_preserve_view_box_ratio() {
        for (width, height) in [("0", "40"), ("80", "0"), ("0", "0")] {
            let metadata = svg_image_metadata_from_root_attributes(
                Some(width),
                Some(height),
                Some("0 0 80 40"),
            );
            assert_eq!(metadata.intrinsic_ratio, Some(2.0));
        }
    }

    #[test]
    fn external_svg_without_preserved_ratio_needs_both_natural_axes() {
        for (size, expected) in [
            ("", (300, 150)),
            (r#"width="100""#, (300, 150)),
            (r#"width="100" height="50""#, (100, 50)),
        ] {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 6 1" preserveAspectRatio="none" {size}/>"#
            );
            let metadata = probe_svg_image(svg.as_bytes()).unwrap();
            assert_eq!(metadata.concrete_dimensions(), Some(expected));
        }
    }

    #[test]
    fn metadata_preserves_natural_dimensions_and_applies_default_object_size() {
        let explicit = probe_svg_image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="2in" height="25.4mm"/>"#,
        )
        .unwrap();
        assert_eq!(explicit.intrinsic_width, Some(192.0));
        assert!((explicit.intrinsic_height.unwrap() - 96.0).abs() < 0.001);
        assert_eq!(explicit.concrete_dimensions(), Some((192, 96)));

        let ratio_only =
            probe_svg_image(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"/>"#)
                .unwrap();
        assert_eq!(ratio_only.intrinsic_width, None);
        assert_eq!(ratio_only.intrinsic_height, None);
        assert_eq!(ratio_only.intrinsic_ratio, Some(1.0));
        assert_eq!(ratio_only.concrete_dimensions(), Some((150, 150)));

        let no_natural_size =
            probe_svg_image(br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#).unwrap();
        assert_eq!(no_natural_size.concrete_dimensions(), Some((300, 150)));

        let width_and_ratio = probe_svg_image(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="200" viewBox="0 0 100 100"/>"#,
        )
        .unwrap();
        assert_eq!(width_and_ratio.concrete_dimensions(), Some((200, 200)));
    }

    #[test]
    fn encoded_svg_budget_is_checked_before_tree_parsing() {
        let oversized = vec![b' '; MAX_ENCODED_SVG_BYTES + 1];
        assert!(matches!(
            probe_svg_image(&oversized),
            Err(SvgDecodeError::EncodedBufferBudgetExceeded { .. })
        ));
    }

    #[test]
    fn metadata_probe_uses_the_xml_root_instead_of_matching_comment_text() {
        let metadata = probe_svg_image(
            br#"<?xml version="1.0"?><!-- <svg width="999" height="999"> --><svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"/>"#,
        )
        .unwrap();
        assert_eq!(metadata.concrete_dimensions(), Some((20, 10)));
        assert!(matches!(
            probe_svg_image(br#"<html><svg/></html>"#),
            Err(SvgDecodeError::MissingRoot)
        ));
    }
}
