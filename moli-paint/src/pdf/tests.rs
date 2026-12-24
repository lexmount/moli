use std::sync::Arc;

use moli_layout::{
    PaintBorderColors, PaintColor, PaintEdgeSizes, PaintFragment, PaintGlyph, PaintGlyphRun,
    PaintPoint, PaintRect, PaintShape, PaintSnapshot, PaintTextSemantics, PaintTransform2D,
    PaintViewport,
};
use skrifa::MetadataProvider;
use skrifa::raw::TableProvider;

use super::*;

fn snapshot() -> PaintSnapshot {
    PaintSnapshot::new(PaintViewport::new(300, 600, 1.0), PaintColor::WHITE)
}
fn options() -> PdfOptions {
    PdfOptions {
        width: 300.0,
        height: 300.0,
        margin_top: 0.0,
        margin_bottom: 0.0,
        margin_left: 0.0,
        margin_right: 0.0,
        ..Default::default()
    }
}
fn text(snapshot: &mut PaintSnapshot, text: &str, baseline: f32, cjk: bool) -> PaintGlyphRun {
    let bytes: &[u8] = if cjk {
        include_bytes!("../../../moli-layout/tests/fixtures/moli-cjk.ttf")
    } else {
        include_bytes!("../../../moli-layout/tests/fixtures/moli-ahem.ttf")
    };
    let font = peniko::FontData::new(peniko::Blob::new(Arc::new(bytes.to_vec())), 0);
    let face = skrifa::FontRef::from_index(bytes, 0).unwrap();
    let mut glyphs = Vec::new();
    let mut clusters = Vec::new();
    for (i, (offset, ch)) in text.char_indices().enumerate() {
        glyphs.push(PaintGlyph {
            id: face.charmap().map(ch).unwrap().to_u32(),
            x: 10.0 + i as f32 * 12.0,
            y: baseline,
        });
        clusters.push(offset..offset + ch.len_utf8());
    }
    PaintGlyphRun {
        font: snapshot.intern_font(&font),
        font_size: 20.0,
        normalized_coords: Vec::new(),
        color: PaintColor::BLACK,
        glyph_skew_radians: None,
        glyph_embolden: PaintPoint::ZERO,
        glyphs: glyphs.into(),
        text: Some(PaintTextSemantics {
            text: Arc::from(text),
            clusters,
        }),
        transform: PaintTransform2D::IDENTITY,
        stroke: None,
    }
}
fn document(snapshot: &PaintSnapshot, options: &PdfOptions) -> lopdf::Document {
    let pdf = pdf_snapshot(snapshot, options).unwrap();
    lopdf::Document::load_mem(&pdf).unwrap()
}
fn extracted(document: &lopdf::Document, pages: &[u32]) -> String {
    document
        .extract_text(pages)
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
#[test]
fn embeds_fonts_and_unicode_instead_of_a_page_image() {
    let mut snapshot = snapshot();
    let run = text(&mut snapshot, "Font Text 123", 35.0, false);
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    let chinese = text(&mut snapshot, "中文", 65.0, true);
    snapshot.push_fragment(PaintFragment::GlyphRun(chinese));
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1, 2]), "Font Text 123 中文");
    assert!(
        doc.objects
            .values()
            .any(|o| o.as_dict().is_ok_and(|d| d.has(b"FontFile2")))
    );
    assert!(
        !doc.objects.values().any(|o| o.as_stream().is_ok_and(|s| s
            .dict
            .get(b"Subtype")
            .and_then(|o| o.as_name())
            .ok()
            == Some(b"Image")))
    );
}
#[test]
fn each_page_emits_only_borders_touching_its_band() {
    let mut snapshot = snapshot();
    for y in [20.0, 295.0, 320.0] {
        snapshot.push_fragment(PaintFragment::Border {
            fallback_for: None,
            rect: PaintRect::new(0.0, 0.0, 100.0, 10.0),
            widths: PaintEdgeSizes::new(1.0, 1.0, 1.0, 1.0),
            colors: PaintBorderColors::all(PaintColor::BLACK),
            styles: Default::default(),
            radii: Default::default(),
            transform: PaintTransform2D::new([1.0, 0.0, 0.0, 1.0, 10.0, y]),
        });
    }

    let doc = document(&snapshot, &options());
    for page in doc.get_pages().into_values() {
        let content = lopdf::content::Content::decode(&doc.get_page_content(page)).unwrap();
        let strokes = content
            .operations
            .iter()
            .filter(|op| op.operator == "S")
            .count();
        assert_eq!(strokes, 2, "one local border and one spanning two pages");
    }
}

#[test]
fn pagination_and_ranges_do_not_duplicate_or_leak_text() {
    let mut snapshot = snapshot();
    for (label, y) in [("First", 40.0), ("Boundary", 302.0), ("Second", 350.0)] {
        let run = text(&mut snapshot, label, y, false);
        snapshot.push_fragment(PaintFragment::GlyphRun(run));
    }
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1]), "First Boundary");
    assert_eq!(extracted(&doc, &[2]), "Second");
    let selected = document(
        &snapshot,
        &PdfOptions {
            page_ranges: std::iter::once(1..=1).collect(),
            ..options()
        },
    );
    assert_eq!(selected.get_pages().len(), 1);
    assert_eq!(extracted(&selected, &[1]), "Second");
    assert!(matches!(
        pdf_snapshot(
            &snapshot,
            &PdfOptions {
                page_ranges: std::iter::once(100..=usize::MAX).collect(),
                ..options()
            }
        ),
        Err(PdfError::PageRangeExceeded)
    ));
}

#[test]
fn page_index_preserves_paint_order_and_enclosing_scopes() {
    let mut snapshot = snapshot();
    let clip = |y, height| PaintFragment::PushClip {
        shape: PaintShape::Rect(PaintRect::new(0.0, y, 300.0, height)),
        transform: PaintTransform2D::IDENTITY,
    };
    snapshot.push_fragment(clip(0.0, 600.0));
    let bottom = text(&mut snapshot, "Bottom", 380.0, false);
    snapshot.push_fragment(PaintFragment::GlyphRun(bottom));
    snapshot.push_fragment(clip(0.0, 100.0));
    let top = text(&mut snapshot, "Top", 40.0, false);
    snapshot.push_fragment(PaintFragment::GlyphRun(top));
    snapshot.push_fragment(PaintFragment::PopLayer);
    snapshot.push_fragment(PaintFragment::PopLayer);

    let mut glyphs = Default::default();
    let stream = PdfPaintStream::prepare(&snapshot, &snapshot.fragments, &mut glyphs).unwrap();
    let mut index = stream.page_index(&snapshot, 600.0, &mut glyphs);
    assert_eq!(
        index.advance(0.0..300.0).collect::<Vec<_>>(),
        [0, 2, 3, 4, 5]
    );
    assert_eq!(index.advance(300.0..600.0).collect::<Vec<_>>(), [0, 1, 5]);
    let pdf = document(&snapshot, &options());
    assert_eq!(extracted(&pdf, &[1]), "Top");
    assert_eq!(extracted(&pdf, &[2]), "Bottom");
}

#[test]
fn page_index_bounds_paths_decorations_and_shadows() {
    use moli_layout::{
        PaintBoxShadow, PaintBrush, PaintFillRule, PaintPath, PaintPathElement, PaintStroke,
        PaintTextDecoration, PaintTextDecorationStyle,
    };

    let mut snapshot = snapshot();
    snapshot.push_fragment(PaintFragment::Fill {
        fill_rule: PaintFillRule::NonZero,
        shape: PaintShape::Path(PaintPath {
            elements: vec![
                PaintPathElement::MoveTo(PaintPoint::new(10.0, 20.0)),
                PaintPathElement::LineTo(PaintPoint::new(20.0, 40.0)),
                PaintPathElement::LineTo(PaintPoint::new(10.0, 40.0)),
                PaintPathElement::Close,
            ],
            bounds: PaintRect::new(10.0, 20.0, 10.0, 20.0),
        }),
        brush: PaintBrush::Solid(PaintColor::BLACK),
        transform: PaintTransform2D::IDENTITY,
    });
    snapshot.push_fragment(PaintFragment::Stroke(PaintStroke {
        path: PaintPath {
            elements: vec![
                PaintPathElement::MoveTo(PaintPoint::new(10.0, 380.0)),
                PaintPathElement::LineTo(PaintPoint::new(45.0, 380.0)),
            ],
            bounds: PaintRect::new(10.0, 380.0, 35.0, 0.0),
        },
        color: PaintColor::BLACK,
        width: 4.0,
        join: Default::default(),
        start_cap: Default::default(),
        end_cap: Default::default(),
        miter_limit: 4.0,
        dash_pattern: Vec::new(),
        dash_offset: 0.0,
        transform: PaintTransform2D::IDENTITY,
    }));
    snapshot.push_fragment(PaintFragment::TextDecoration(PaintTextDecoration {
        x: 10.0,
        y: 0.0,
        width: 30.0,
        thickness: 0.1,
        color: PaintColor::BLACK,
        style: PaintTextDecorationStyle::Wavy,
        transform: PaintTransform2D::new([1.0, 0.0, 0.0, 16.0, 0.0, 312.0]),
    }));
    snapshot.push_fragment(PaintFragment::BoxShadow(PaintBoxShadow {
        rect: PaintRect::new(10.0, 500.0, 30.0, 20.0),
        radii: Default::default(),
        color: PaintColor::BLACK,
        offset: PaintPoint::new(0.0, 2.0),
        blur_radius: 4.0,
        spread_radius: 0.0,
        inset: false,
        transform: PaintTransform2D::IDENTITY,
    }));

    let mut glyphs = Default::default();
    let stream = PdfPaintStream::prepare(&snapshot, &snapshot.fragments, &mut glyphs).unwrap();
    let mut index = stream.page_index(&snapshot, 600.0, &mut glyphs);
    assert_eq!(index.advance(0.0..300.0).collect::<Vec<_>>(), [0, 2]);
    assert_eq!(index.advance(300.0..600.0).collect::<Vec<_>>(), [1, 2, 3]);
}

#[test]
fn page_index_bounds_svg_tiles_and_text_shadows() {
    use moli_layout::{
        PaintBrush, PaintSize, PaintSvgImage, PaintTextShadow, PaintTileAxis, PaintTileGrid,
        PaintTileSource, PaintTiles,
    };

    let mut snapshot = snapshot();
    let svg = moli_svg_dom::SvgImageDocument::parse(
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>"#,
        url::Url::parse("about:blank").unwrap(),
    )
    .unwrap()
    .layout(PaintSize::new(10.0, 10.0))
    .unwrap();
    assert!(svg.clips_viewport());
    let image = snapshot.add_svg_image(svg);
    snapshot.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
        image,
        destination: PaintRect::new(20.0, 20.0, 50.0, 50.0),
        transform: PaintTransform2D::translation(0.0, 500.0),
    }));
    snapshot.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
        source: PaintTileSource::Brush(PaintBrush::Solid(PaintColor::BLACK)),
        source_rect: PaintRect::new(0.0, 0.0, 15.0, 15.0),
        grid: PaintTileGrid {
            x: PaintTileAxis::new(10.0, 15.0, 20.0, 3),
            y: PaintTileAxis::new(110.0, 15.0, 20.0, 2),
            coverage: PaintRect::new(0.0, 0.0, 100.0, 600.0),
            snap_tiles: true,
        },
        transform: PaintTransform2D::IDENTITY,
    })));
    for (baseline, label) in [(299.0, "Across"), (450.0, "Below")] {
        let run = text(&mut snapshot, label, baseline, false);
        snapshot.push_fragment(PaintFragment::TextShadow(PaintTextShadow {
            run,
            color: PaintColor::BLACK,
            offset: PaintPoint::new(0.0, 5.0),
            blur_radius: 2.0,
        }));
    }

    let mut glyphs = Default::default();
    let stream = PdfPaintStream::prepare(&snapshot, &snapshot.fragments, &mut glyphs).unwrap();
    let mut index = stream.page_index(&snapshot, 600.0, &mut glyphs);
    assert_eq!(index.advance(0.0..300.0).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(index.advance(300.0..600.0).collect::<Vec<_>>(), [0, 2, 3]);
    let indexed = pdf_snapshot(&snapshot, &options()).unwrap();
    let full_scan = encode(&snapshot, &options(), None, false).unwrap();
    assert!(
        indexed == full_scan,
        "indexed PDF differs from the full scan"
    );
}

#[test]
fn page_index_reuses_raster_groups_across_page_edges() {
    use moli_layout::{
        PaintBlendMode, PaintBrush, PaintCompositeMode, PaintFillRule, PaintFilter, PaintLink,
        PaintLinkTarget,
    };

    let mut snapshot = PaintSnapshot::new(PaintViewport::new(300, 1200, 1.0), PaintColor::WHITE);
    let layer = |filter| PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 300.0, 1200.0)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::new([filter]),
    };
    snapshot.push_fragment(layer(PaintFilter::Blur(4.0)));
    snapshot.push_fragment(PaintFragment::Fill {
        fill_rule: PaintFillRule::NonZero,
        shape: PaintShape::Rect(PaintRect::new(20.0, 285.0, 60.0, 13.0)),
        brush: PaintBrush::Solid(PaintColor::BLACK),
        transform: PaintTransform2D::IDENTITY,
    });
    snapshot.push_fragment(PaintFragment::PopLayer);
    snapshot.push_fragment(layer(PaintFilter::Opacity(0.5)));
    let run = text(&mut snapshot, "Filtered label", 950.0, false);
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    snapshot.push_fragment(PaintFragment::PopLayer);
    snapshot.links.push(PaintLink {
        before_fragment: snapshot.fragments.len(),
        rect: PaintRect::new(10.0, 280.0, 50.0, 40.0),
        transform: PaintTransform2D::IDENTITY,
        target: PaintLinkTarget {
            url: "https://example.com/doc#target".into(),
            destination: Some(PaintPoint::new(20.0, 955.0)),
        },
    });

    let mut glyphs = Default::default();
    let stream = PdfPaintStream::prepare(&snapshot, &snapshot.fragments, &mut glyphs).unwrap();
    let mut index = stream.page_index(&snapshot, 1200.0, &mut glyphs);
    assert_eq!(index.advance(0.0..300.0).collect::<Vec<_>>(), [0]);
    assert_eq!(index.advance(300.0..600.0).collect::<Vec<_>>(), [0]);
    assert_eq!(index.advance(600.0..900.0).count(), 0);
    assert_eq!(index.advance(900.0..1200.0).collect::<Vec<_>>(), [3]);
    let pdf = document(&snapshot, &options());
    let selected = document(
        &snapshot,
        &PdfOptions {
            page_ranges: std::iter::once(1..=1).collect(),
            ..options()
        },
    );
    assert_eq!(extracted(&pdf, &[1, 2]), "");
    assert_eq!(extracted(&pdf, &[4]), "Filtered label");
    let cross_page_blur = |pdf: &lopdf::Document, page| {
        let content = pdf.get_page_content(pdf.get_pages()[&page]);
        let decoded = lopdf::content::Content::decode(&content).unwrap();
        assert!(decoded.operations.iter().any(|op| op.operator == "Do"));
        content
    };
    assert_eq!(cross_page_blur(&pdf, 2), cross_page_blur(&selected, 1));

    let options = PdfOptions {
        page_ranges: vec![0..=1, 3..=3],
        ..options()
    };
    let breaks = PrintBreaks {
        forced: vec![550.0],
        ..Default::default()
    };
    let indexed = pdf_print_snapshot(&snapshot, &options, &breaks, 1.0).unwrap();
    let full_scan = encode(&snapshot, &options, Some((&breaks, 1.0)), false).unwrap();
    assert!(indexed == full_scan, "indexed PDF differs on sparse pages");
}

#[test]
fn page_index_keeps_svg_filters_with_empty_input() {
    use moli_layout::svg::{SvgFilterGraph, SvgFilterNode, SvgFilterOperation};
    use moli_layout::{PaintBlendMode, PaintCompositeMode, PaintFilter};

    let mut snapshot = snapshot();
    let region = PaintRect::new(20.0, 350.0, 30.0, 30.0);
    let graph = SvgFilterGraph::new(
        region,
        vec![SvgFilterNode {
            operation: SvgFilterOperation::Flood(PaintColor::BLACK),
            region,
            linear_rgb: false,
        }],
    )
    .unwrap();
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(region),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::new([PaintFilter::SvgGraph(Arc::new(graph))]),
    });
    snapshot.push_fragment(PaintFragment::PopLayer);

    let mut glyphs = Default::default();
    let stream = PdfPaintStream::prepare(&snapshot, &snapshot.fragments, &mut glyphs).unwrap();
    let mut index = stream.page_index(&snapshot, 600.0, &mut glyphs);
    assert_eq!(index.advance(0.0..300.0).collect::<Vec<_>>(), [0]);
    assert_eq!(index.advance(300.0..600.0).collect::<Vec<_>>(), [0]);
    let pdf = document(&snapshot, &options());
    let content = pdf.get_page_content(pdf.get_pages()[&2]);
    let content = lopdf::content::Content::decode(&content).unwrap();
    assert!(content.operations.iter().any(|op| op.operator == "Do"));
}

#[test]
fn selected_page_of_a_large_document_preserves_text() {
    let mut snapshot =
        PaintSnapshot::new(PaintViewport::new(300, 30_000_600, 1.0), PaintColor::WHITE);
    let last_page = 100_001;
    let run = text(
        &mut snapshot,
        "Last page",
        last_page as f32 * 300.0 + 40.0,
        false,
    );
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    let doc = document(
        &snapshot,
        &PdfOptions {
            page_ranges: std::iter::once(last_page..=last_page).collect(),
            ..options()
        },
    );

    assert_eq!(doc.get_pages().len(), 1);
    assert_eq!(extracted(&doc, &[1]), "Last page");
}

#[test]
fn shadows_masks_and_filtered_text_have_one_semantic_copy() {
    use moli_layout::{PaintBlendMode, PaintCompositeMode, PaintFilter, PaintTextShadow};
    let mut snapshot = snapshot();
    let run = text(&mut snapshot, "Shadow", 35.0, false);
    snapshot.push_fragment(PaintFragment::TextShadow(PaintTextShadow {
        run: run.clone(),
        color: PaintColor::BLACK,
        offset: PaintPoint::new(2.0, 2.0),
        blur_radius: 2.0,
    }));
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    let run = text(&mut snapshot, "Filtered", 90.0, false);
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0.0, 60.0, 200.0, 50.0)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::new([PaintFilter::Blur(1.0)]),
    });
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    snapshot.push_fragment(PaintFragment::PopLayer);
    let mut run = text(&mut snapshot, "Mask", 140.0, false);
    run.text = None;
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1, 2]), "Shadow Filtered");
}
#[test]
fn box_shadow_pdf_mask_matches_the_screenshot() {
    use moli_layout::{PaintBoxShadow, PaintCornerRadii, PaintCornerRadius};

    let mut snapshot =
        PaintSnapshot::new(PaintViewport::new(700, 330, 2.0), PaintColor::TRANSPARENT);
    let shadow = PaintBoxShadow {
        rect: PaintRect::new(35.25, 30.75, 630.0, 266.0),
        radii: PaintCornerRadii::all(PaintCornerRadius::new(39.0, 14.0)),
        color: PaintColor::new(0.21, 0.41, 0.55, 0.8),
        offset: PaintPoint::new(-8.25, 12.0),
        blur_radius: 44.0,
        spread_radius: 13.0,
        inset: true,
        transform: PaintTransform2D::IDENTITY,
    };
    let ink = crate::raster::box_shadow_bounds(&shadow, 2.0);
    let region = Affine::scale(2.0)
        .transform_rect_bbox(Affine::scale(0.5).transform_rect_bbox(ink).expand());
    snapshot.push_fragment(PaintFragment::BoxShadow(shadow));
    let doc = document(
        &snapshot,
        &PdfOptions {
            width: 700.0,
            height: 330.0,
            ..options()
        },
    );
    let masks: Vec<_> = doc
        .objects
        .values()
        .filter_map(|object| {
            let image = object.as_stream().ok()?;
            let id = image.dict.get(b"SMask").ok()?.as_reference().ok()?;
            Some(doc.get_object(id).unwrap().as_stream().unwrap())
        })
        .collect();
    assert_eq!(masks.len(), 1, "one bounded image holds the entire shadow");
    let alpha = masks[0].decompressed_content().unwrap();
    assert_eq!(alpha.len(), region.area() as usize);
    assert!(alpha.iter().any(|&a| a > 30));

    let screenshot = crate::raster_snapshot(&snapshot).unwrap();
    let width = region.width() as usize;
    for (row, alpha) in alpha.chunks_exact(width).enumerate() {
        let start =
            ((region.y0 as usize + row) * screenshot.width as usize + region.x0 as usize) * 4;
        let screenshot_row = &screenshot.rgba[start..start + width * 4];
        assert!(
            alpha
                .iter()
                .zip(screenshot_row.as_chunks::<4>().0)
                .all(|(&pdf, rgba)| pdf == rgba[3])
        );
    }
}

#[test]
fn clips_exclude_off_page_text_and_dpr_does_not_change_pagination() {
    let mut snapshot = snapshot();
    snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(
        0.0, 0.0, 300.0, 60.0,
    )));
    for (label, y) in [("Visible", 35.0), ("Hidden", 100.0)] {
        let run = text(&mut snapshot, label, y, false);
        snapshot.push_fragment(PaintFragment::GlyphRun(run));
    }
    snapshot.push_fragment(PaintFragment::PopLayer);
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1, 2]), "Visible");
    snapshot.surface.device_scale = 3.0;
    let high_dpi = document(&snapshot, &options());
    assert_eq!(high_dpi.get_pages().len(), doc.get_pages().len());
    assert_eq!(extracted(&high_dpi, &[1, 2]), "Visible");
}
#[test]
fn rejects_malformed_semantics_and_layer_streams() {
    let mut snapshot = snapshot();
    let mut run = text(&mut snapshot, "Bad", 35.0, false);
    run.text.as_mut().unwrap().clusters[0] = 0..999;
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    assert!(matches!(
        pdf_snapshot(&snapshot, &options()),
        Err(PdfError::Encoding(_))
    ));
    snapshot.fragments = vec![PaintFragment::PopLayer];
    assert!(matches!(
        pdf_snapshot(&snapshot, &options()),
        Err(PdfError::Paint(_))
    ));
}

#[test]
fn variable_fonts_invert_avar_and_keep_distinct_instances() {
    let bytes = include_bytes!("../../tests/fixtures/moli-pdf.ttf");
    let coords = super::text::variation_coordinates(bytes, 0, &[12288]).unwrap();
    assert_eq!(coords[0].0.get(), b"wght");
    assert_eq!(coords[0].1, 650.0);
    let mut snapshot = snapshot();
    let font = peniko::FontData::new(peniko::Blob::new(Arc::new(bytes.to_vec())), 0);
    let id = snapshot.intern_font(&font);
    for (coords, y) in [(vec![0], 30.0), (vec![12288], 80.0)] {
        let mut run = text(&mut snapshot, "Weight", y, false);
        run.font = id;
        run.normalized_coords = coords;
        snapshot.push_fragment(PaintFragment::GlyphRun(run));
    }
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1]), "Weight Weight");
    let fonts = doc.get_page_fonts(doc.get_pages()[&1]).unwrap();
    assert_eq!(
        fonts.len(),
        2,
        "different variable instances need distinct PDF font resources"
    );
}

#[test]
fn transparency_group_bounds_include_the_last_glyph_advance() {
    let mut snapshot = snapshot();
    let run = text(&mut snapshot, "Opacity", 50.0, false);
    let right = run.glyphs.last().unwrap().x + 12.0;
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 0.5,
        blend_mode: moli_layout::PaintBlendMode::Normal,
        composite: moli_layout::PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 300.0, 300.0)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::default(),
    });
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    snapshot.push_fragment(PaintFragment::PopLayer);
    let document = document(&snapshot, &options());
    let bounds: Vec<_> = document
        .objects
        .values()
        .filter_map(|object| {
            let stream = object.as_stream().ok()?;
            if stream.dict.get(b"Subtype").ok()?.as_name().ok()? != b"Form" {
                return None;
            }
            Some(
                stream.dict.get(b"BBox").ok()?.as_array().ok()?[2]
                    .as_float()
                    .unwrap(),
            )
        })
        .collect();
    assert!(!bounds.is_empty());
    assert!(
        bounds.iter().any(|bound| *bound >= right - 0.01),
        "opacity XObjects must not clip their final glyph: {bounds:?}"
    );
}

#[test]
fn hidden_masks_and_zero_opacity_do_not_export_source_text() {
    use moli_layout::{PaintBlendMode, PaintCompositeMode};
    let layer = |composite, opacity| PaintFragment::PushLayer {
        opacity,
        blend_mode: PaintBlendMode::Normal,
        composite,
        clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 300.0, 300.0)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::default(),
    };
    let mut snapshot = snapshot();
    let hidden = text(&mut snapshot, "Hidden", 40.0, false);
    snapshot.fragments = vec![
        layer(PaintCompositeMode::SrcOver, 1.0),
        PaintFragment::GlyphRun(hidden.clone()),
        layer(PaintCompositeMode::DestIn, 1.0),
        PaintFragment::PopLayer, // An empty mask removes all destination ink.
        PaintFragment::PopLayer,
        layer(PaintCompositeMode::SrcOver, 0.0),
        PaintFragment::GlyphRun(hidden),
        PaintFragment::PopLayer,
    ];
    assert_eq!(extracted(&document(&snapshot, &options()), &[1, 2]), "");
    snapshot.fragments.insert(
        3,
        PaintFragment::Fill {
            fill_rule: moli_layout::PaintFillRule::NonZero,
            shape: PaintShape::Rect(PaintRect::new(0.0, 0.0, 30.0, 100.0)),
            brush: moli_layout::PaintBrush::Solid(PaintColor::BLACK),
            transform: PaintTransform2D::IDENTITY,
        },
    );
    assert!(
        matches!(pdf_snapshot(&snapshot, &options()), Err(PdfError::Encoding(message))
        if message.contains("destination masks"))
    );
}

#[test]
fn path_clips_test_ink_instead_of_only_the_clip_bounding_box() {
    use moli_layout::{PaintPath, PaintPathElement as El};
    let mut snapshot = snapshot();
    snapshot.push_fragment(PaintFragment::PushClip {
        shape: PaintShape::Path(PaintPath {
            elements: vec![
                El::MoveTo(PaintPoint::ZERO),
                El::LineTo(PaintPoint::new(100.0, 0.0)),
                El::LineTo(PaintPoint::new(0.0, 100.0)),
                El::Close,
            ],
            bounds: PaintRect::new(0.0, 0.0, 100.0, 100.0),
        }),
        transform: PaintTransform2D::IDENTITY,
    });
    let visible = text(&mut snapshot, "Hi", 30.0, false);
    let mut hidden = text(&mut snapshot, "No", 90.0, false);
    for glyph in hidden.glyphs.iter_mut() {
        glyph.x += 70.0;
    }
    snapshot.push_fragment(PaintFragment::GlyphRun(visible));
    snapshot.push_fragment(PaintFragment::GlyphRun(hidden));
    snapshot.push_fragment(PaintFragment::PopLayer);
    assert_eq!(extracted(&document(&snapshot, &options()), &[1, 2]), "Hi");
}

#[test]
fn embedded_snapshot_rebases_fonts_and_preserves_owned_text() {
    let mut parent = snapshot();
    let parent_run = text(&mut parent, "中文", 30.0, true);
    parent.push_fragment(PaintFragment::GlyphRun(parent_run));
    let mut child = snapshot();
    let child_run = text(&mut child, "Child", 30.0, false);
    child.push_fragment(PaintFragment::GlyphRun(child_run));
    parent.append_embedded_snapshot(
        child,
        PaintRect::new(0.0, 0.0, 100.0, 60.0),
        PaintTransform2D::translation(40.0, 80.0),
    );
    assert_eq!(
        extracted(&document(&parent, &options()), &[1, 2]),
        "中文 Child"
    );
}

#[test]
fn boundary_cluster_ownership_follows_the_remaining_clipped_ink() {
    let mut snapshot = snapshot();
    let run = text(&mut snapshot, "Boundary", 302.0, false);
    snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(
        0.0, 300.0, 300.0, 20.0,
    )));
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    snapshot.push_fragment(PaintFragment::PopLayer);
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1]), "");
    assert_eq!(extracted(&doc, &[2]), "Boundary");
}

#[test]
fn native_path_fill_rules_reach_pdf_vector_operators() {
    use moli_layout::{PaintBrush, PaintFillRule, PaintPath, PaintPathElement as E};
    for (rule, operator) in [
        (PaintFillRule::NonZero, "f"),
        (PaintFillRule::EvenOdd, "f*"),
    ] {
        let mut snapshot = snapshot();
        snapshot.push_fragment(PaintFragment::Fill {
            shape: PaintShape::Path(PaintPath {
                bounds: PaintRect::new(10., 10., 20., 20.),
                elements: vec![
                    E::MoveTo(PaintPoint::new(10., 10.)),
                    E::LineTo(PaintPoint::new(30., 10.)),
                    E::LineTo(PaintPoint::new(30., 30.)),
                    E::LineTo(PaintPoint::new(10., 30.)),
                    E::Close,
                ],
            }),
            brush: PaintBrush::Solid(PaintColor::BLACK),
            transform: PaintTransform2D::IDENTITY,
            fill_rule: rule,
        });
        let doc = document(&snapshot, &options());
        let operations: Vec<_> = doc
            .objects
            .values()
            .filter_map(|object| object.as_stream().ok())
            .map(|stream| {
                stream
                    .decompressed_content()
                    .unwrap_or_else(|_| stream.content.clone())
            })
            .filter_map(|bytes| lopdf::content::Content::decode(&bytes).ok())
            .flat_map(|content| content.operations)
            .collect();
        assert!(
            operations
                .iter()
                .any(|operation| operation.operator == operator),
            "missing {operator} for {rule:?}"
        );
        if rule == PaintFillRule::NonZero {
            assert!(
                !operations
                    .iter()
                    .any(|operation| operation.operator == "f*")
            );
        }
    }
}

#[test]
fn pdf_images_use_the_snapshot_device_grid() {
    let mut snapshot = PaintSnapshot::new(PaintViewport::new(300, 600, 2.0), PaintColor::WHITE);
    let image = snapshot.add_image(Arc::new(
        moli_image::RgbaImage::try_new(1, 1, vec![0, 0, 255, 255]).unwrap(),
    ));
    let page_content = |mut snapshot: PaintSnapshot, destination| {
        snapshot.push_fragment(PaintFragment::Image(moli_layout::PaintImage {
            image,
            destination,
            sampling: moli_layout::PaintImageSampling::Nearest,
            transform: PaintTransform2D::IDENTITY,
        }));
        let pdf = document(&snapshot, &options());
        let content = pdf.get_page_content(pdf.get_pages()[&1]);
        assert!(!content.is_empty());
        content
    };
    assert_eq!(
        page_content(snapshot.clone(), PaintRect::new(10.26, 12.26, 8.0, 6.0)),
        page_content(snapshot, PaintRect::new(10.5, 12.5, 8.0, 6.0))
    );
}

#[test]
fn repeated_images_fill_the_clipped_pdf_region() {
    let mut snapshot = snapshot();
    let image = snapshot.add_image(Arc::new(
        moli_image::RgbaImage::try_new(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]).unwrap(),
    ));
    snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(
        12.0, 10.0, 32.0, 16.0,
    )));
    snapshot.push_fragment(PaintFragment::Tiles(Box::new(moli_layout::PaintTiles {
        source: moli_layout::PaintTileSource::Image(
            image,
            moli_layout::PaintImageSampling::Nearest,
        ),
        source_rect: PaintRect::new(0.0, 0.0, 2.0, 1.0),
        grid: moli_layout::PaintTileGrid {
            x: moli_layout::PaintTileAxis::new(8.0, 2.0, 2.0, 20),
            y: moli_layout::PaintTileAxis::new(8.0, 1.0, 1.0, 20),
            coverage: PaintRect::new(8.0, 8.0, 40.0, 20.0),
            snap_tiles: false,
        },
        transform: PaintTransform2D::IDENTITY,
    })));
    snapshot.push_fragment(PaintFragment::PopLayer);
    let doc = document(&snapshot, &options());
    let repeated_images: Vec<_> = doc
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter(|stream| {
            stream.dict.get(b"Subtype").and_then(|v| v.as_name()).ok() == Some(b"Image")
                && stream.dict.get(b"Width").and_then(|v| v.as_i64()).ok() == Some(64)
                && stream.dict.get(b"Height").and_then(|v| v.as_i64()).ok() == Some(32)
        })
        .map(|stream| stream.decompressed_content().expect("PDF image bytes"))
        .filter(|bytes| bytes.len() == 64 * 32 * 3)
        .collect();
    assert_eq!(repeated_images.len(), 1, "one bounded RGB image in the PDF");
    for (index, &pixel) in repeated_images[0].as_chunks::<3>().0.iter().enumerate() {
        let expected = if ((index % 64) / 2).is_multiple_of(2) {
            [255, 0, 0]
        } else {
            [0, 255, 0]
        };
        assert_eq!(pixel, expected, "PDF pattern at pixel {index}");
    }
}

#[test]
fn pdf_rejects_nonfinite_image_tile_bounds() {
    let mut snapshot = snapshot();
    let image = snapshot.add_image(Arc::new(
        moli_image::RgbaImage::try_new(1, 1, vec![255; 4]).unwrap(),
    ));
    snapshot.push_fragment(PaintFragment::Tiles(Box::new(moli_layout::PaintTiles {
        source: moli_layout::PaintTileSource::Image(
            image,
            moli_layout::PaintImageSampling::Nearest,
        ),
        source_rect: PaintRect::new(0.0, 0.0, 1.0, 1.0),
        grid: moli_layout::PaintTileGrid {
            x: moli_layout::PaintTileAxis::new(0.0, 1.0, 1.0, 20),
            y: moli_layout::PaintTileAxis::new(0.0, 1.0, 1.0, 20),
            coverage: PaintRect::new(0.0, 0.0, f32::NAN, 20.0),
            snap_tiles: false,
        },
        transform: PaintTransform2D::IDENTITY,
    })));
    assert!(matches!(
        pdf_snapshot(&snapshot, &options()),
        Err(PdfError::Encoding(_))
    ));
}

fn content_operations(doc: &lopdf::Document) -> Vec<lopdf::content::Operation> {
    doc.objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .map(|stream| {
            stream
                .decompressed_content()
                .unwrap_or_else(|_| stream.content.clone())
        })
        .filter_map(|bytes| lopdf::content::Content::decode(&bytes).ok())
        .flat_map(|content| content.operations)
        .collect()
}

fn form_contents(doc: &lopdf::Document) -> Vec<(&lopdf::Stream, lopdf::content::Content)> {
    doc.objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter(|stream| {
            stream.dict.get(b"Subtype").and_then(|v| v.as_name()).ok() == Some(b"Form")
        })
        .map(|stream| {
            let bytes = stream
                .decompressed_content()
                .unwrap_or_else(|_| stream.content.clone());
            (stream, lopdf::content::Content::decode(&bytes).unwrap())
        })
        .collect()
}

fn page_graphic_contents(doc: &lopdf::Document) -> Vec<(&lopdf::Stream, lopdf::content::Content)> {
    let page = doc.get_pages()[&1];
    let resources = doc
        .get_dict_in_dict(doc.get_dictionary(page).unwrap(), b"Resources")
        .unwrap();
    let Ok(graphics) = doc.get_dict_in_dict(resources, b"XObject") else {
        return Vec::new();
    };
    // Inspect graphics drawn by the page, excluding artwork embedded in fonts.
    let content = lopdf::content::Content::decode(&doc.get_page_content(page)).unwrap();
    let names: std::collections::BTreeSet<_> = content
        .operations
        .iter()
        .filter(|op| op.operator == "Do")
        .map(|op| op.operands[0].as_name().unwrap().to_vec())
        .collect();
    names
        .iter()
        .map(|name| {
            let stream = doc
                .dereference(graphics.get(name).unwrap())
                .unwrap()
                .1
                .as_stream()
                .unwrap();
            let bytes = stream
                .decompressed_content()
                .unwrap_or_else(|_| stream.content.clone());
            (stream, lopdf::content::Content::decode(&bytes).unwrap())
        })
        .collect()
}

fn synthetic_stroke_run(
    snapshot: &mut PaintSnapshot,
    bytes: &[u8],
    label: &str,
    size: f32,
) -> PaintGlyphRun {
    let mut run = text(snapshot, &"A".repeat(label.chars().count()), 110.0, false);
    let face = skrifa::FontRef::from_index(bytes, 0).unwrap();
    let font = peniko::FontData::new(peniko::Blob::new(Arc::new(bytes.to_vec())), 0);
    run.font = snapshot.intern_font(&font);
    for (glyph, ch) in run.glyphs.iter_mut().zip(label.chars()) {
        glyph.id = face.charmap().map(ch).unwrap().to_u32();
    }
    run.font_size = size;
    run.text = Some(PaintTextSemantics {
        text: Arc::from(label),
        clusters: label
            .char_indices()
            .map(|(offset, ch)| offset..offset + ch.len_utf8())
            .collect(),
    });
    run.glyph_embolden = PaintPoint::new((size * 0.015125).min(0.3), (size * 0.0121).min(0.3));
    run.stroke = Some(moli_layout::PaintTextStroke::css(
        2.0,
        PaintColor::new(1.0, 0.0, 0.0, 1.0),
        false,
    ));
    run
}

fn extracted_type3_unicode(doc: &lopdf::Document) -> String {
    // Prefer ToUnicode to Type3 Differences, matching PDF readers rather than
    // lopdf's glyph-name fallback. Mixed runs can use both CID and Type3 fonts.
    let mut doc = doc.clone();
    for object in doc.objects.values_mut() {
        if let Ok(font) = object.as_dict_mut()
            && font.get(b"Subtype").and_then(|value| value.as_name()).ok() == Some(b"Type3")
        {
            font.remove(b"Encoding");
        }
    }
    extracted(&doc, &[1]).replace(' ', "")
}

#[test]
fn svg_backed_pdf_glyphs_keep_their_outline_paint_and_text() {
    let bytes = include_bytes!("../../tests/fixtures/moli-text-stroke-svg.ttf");
    let face = skrifa::FontRef::from_index(bytes, 0).unwrap();
    let svg = face.svg().unwrap();
    assert!(
        svg.glyph_data(face.charmap().map('R').unwrap())
            .unwrap()
            .is_some()
    );
    assert!(
        svg.glyph_data(face.charmap().map('A').unwrap())
            .unwrap()
            .is_none()
    );
    for size in [20.0, 32.0] {
        for paint_first in [false, true] {
            for alpha in [0.0, 0.5, 1.0] {
                let mut reference = None;
                for label in ["RR", "RA"] {
                    let mut snapshot = snapshot();
                    let mut run = synthetic_stroke_run(&mut snapshot, bytes, label, size);
                    run.color = PaintColor::new(0.0, 0.0, 1.0, alpha);
                    run.stroke = Some(moli_layout::PaintTextStroke::css(
                        4.0,
                        run.stroke.as_ref().unwrap().color,
                        paint_first,
                    ));
                    for (i, glyph) in run.glyphs.iter_mut().enumerate() {
                        glyph.x = 40.0 + i as f32 * 60.0;
                    }
                    snapshot.push_fragment(PaintFragment::GlyphRun(run));
                    let doc = document(&snapshot, &options());
                    assert_eq!(extracted_type3_unicode(&doc), label);
                    let forms = page_graphic_contents(&doc);
                    let strokes: Vec<_> = forms
                        .iter()
                        .filter(|(_, content)| {
                            content.operations.iter().any(|op| op.operator == "S")
                        })
                        .collect();
                    assert_eq!(
                        strokes.len(),
                        if label == "RR" { 1 } else { 2 },
                        "SVG fallback must retain authored stroke; size={size}, alpha={alpha}, first={paint_first}, label={label}"
                    );
                    for (_, content) in &strokes {
                        assert!(content.operations.iter().any(|op| {
                            op.operator == "w" && op.operands[0].as_float().unwrap() == 4.0
                        }));
                        assert!(
                            content.operations.iter().any(|op| {
                                op.operator == "RG"
                                    && op
                                        .operands
                                        .iter()
                                        .map(|value| value.as_float().unwrap())
                                        .eq([1.0, 0.0, 0.0])
                            }),
                            "the stroke must remain red"
                        );
                    }
                    if let Some(reference) = &reference {
                        assert!(
                            strokes
                                .iter()
                                .any(|(_, content)| content.encode().unwrap() == *reference),
                            "the same R must have the same contour and paint regardless of its neighbor"
                        );
                    } else {
                        reference = Some(strokes[0].1.encode().unwrap());
                    }
                    let fills: Vec<_> = forms
                        .iter()
                        .filter(|(_, content)| {
                            content.operations.iter().any(|op| op.operator == "f")
                        })
                        .collect();
                    if alpha == 0.0 {
                        assert!(
                            fills.is_empty(),
                            "hollow SVG-backed text must not acquire a fill"
                        );
                    } else {
                        assert!(
                            !fills.is_empty(),
                            "SVG-backed synthetic fill must use its expanded outline"
                        );
                        assert!(
                            fills
                                .iter()
                                .all(|(_, content)| content.operations.iter().any(|op| {
                                    op.operator == "rg"
                                        && op
                                            .operands
                                            .iter()
                                            .map(|value| value.as_float().unwrap())
                                            .eq([0.0, 0.0, 1.0])
                                })),
                            "the fill must remain blue"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn hollow_synthetic_fallback_text_never_uses_visible_native_fill() {
    for paint_first in [false, true] {
        for label in ["★★", "★A"] {
            let mut snapshot = snapshot();
            let mut run = synthetic_stroke_run(
                &mut snapshot,
                include_bytes!("../../tests/fixtures/moli-pdf.ttf"),
                label,
                32.0,
            );
            run.color = PaintColor::TRANSPARENT;
            run.stroke.as_mut().unwrap().paint_first = paint_first;
            for (i, glyph) in run.glyphs.iter_mut().enumerate() {
                glyph.x = 40.0 + i as f32 * 60.0;
            }
            snapshot.push_fragment(PaintFragment::GlyphRun(run));
            let doc = document(&snapshot, &options());
            assert_eq!(extracted_type3_unicode(&doc), label);
            let page = doc.get_pages()[&1];
            let content = lopdf::content::Content::decode(&doc.get_page_content(page)).unwrap();
            let mut mode = 0;
            let mut saved = Vec::new();
            for operation in &content.operations {
                match operation.operator.as_str() {
                    "q" => saved.push(mode),
                    "Q" => mode = saved.pop().unwrap(),
                    "Tr" => mode = operation.operands[0].as_i64().unwrap(),
                    "Tj" | "TJ" => {
                        assert_eq!(mode, 3, "semantic text needs 3 Tr, not ca=0: {label}");
                    }
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn unused_svg_records_do_not_change_colr_fill_or_semantics() {
    for bytes in [
        include_bytes!("../../tests/fixtures/moli-text-stroke-colr.ttf").as_slice(),
        include_bytes!("../../tests/fixtures/moli-text-stroke-colr-svg.ttf").as_slice(),
    ] {
        for size in [20.0, 32.0] {
            for alpha in [0.0, 0.5, 1.0] {
                for paint_first in [false, true] {
                    for label in ["AA", "AB", "BA"] {
                        let mut snapshot = snapshot();
                        let mut run = synthetic_stroke_run(&mut snapshot, bytes, label, size);
                        run.color = PaintColor::new(0.0, 0.0, 1.0, alpha);
                        run.stroke.as_mut().unwrap().paint_first = paint_first;
                        for (i, glyph) in run.glyphs.iter_mut().enumerate() {
                            glyph.x = 40.0 + i as f32 * 60.0;
                        }
                        snapshot.push_fragment(PaintFragment::GlyphRun(run));
                        let doc = document(&snapshot, &options());
                        assert_eq!(extracted_type3_unicode(&doc), label);
                        let page = doc.get_pages()[&1];
                        let content =
                            lopdf::content::Content::decode(&doc.get_page_content(page)).unwrap();
                        let invisible = content
                            .operations
                            .iter()
                            .any(|op| op.operator == "Tr" && op.operands[0].as_i64().unwrap() == 3);
                        if label == "AA" && alpha == 1.0 {
                            assert!(
                                !invisible,
                                "native COLR fill already carries the text, including in a font with unrelated SVG data"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn synthetic_weight_preserves_both_axes_in_pdf_fill_and_stroke_contours() {
    for bytes in [
        include_bytes!("../../tests/fixtures/moli-text-stroke.ttf").as_slice(),
        include_bytes!("../../tests/fixtures/moli-text-stroke-250.ttf").as_slice(),
    ] {
        for size in [16.0, 20.0, 32.0] {
            for paint_first in [false, true] {
                for alpha in [0.5, 1.0] {
                    if size == 32.0 && alpha == 1.0 {
                        continue; // Opaque uniform expansion uses native text below.
                    }
                    let mut snapshot = snapshot();
                    let mut run = synthetic_stroke_run(&mut snapshot, bytes, "R", size);
                    run.color.alpha = alpha;
                    run.stroke.as_mut().unwrap().paint_first = paint_first;
                    let x = run.glyph_embolden.x;
                    let y = run.glyph_embolden.y;
                    snapshot.push_fragment(PaintFragment::GlyphRun(run));
                    let doc = document(&snapshot, &options());
                    assert_eq!(extracted(&doc, &[1, 2]), "R");
                    let forms = form_contents(&doc);
                    let fills: Vec<_> = forms
                        .iter()
                        .filter(|(_, content)| {
                            content.operations.iter().any(|op| op.operator == "f")
                        })
                        .collect();
                    assert_eq!(fills.len(), 1, "one visible fill with opacity applied once");
                    let bounds = fills[0].0.dict.get(b"BBox").unwrap().as_array().unwrap();
                    for (actual, expected) in
                        bounds.iter().zip([-x, -size * 0.8 - y, size * 0.6 + x, y])
                    {
                        assert!(
                            (actual.as_float().unwrap() - expected).abs() < 0.02,
                            "size={size}, alpha={alpha}, paint_first={paint_first}, bbox={bounds:?}"
                        );
                    }
                    let strokes: Vec<_> = forms
                        .iter()
                        .filter(|(_, content)| {
                            content.operations.iter().any(|op| op.operator == "S")
                        })
                        .collect();
                    assert_eq!(strokes.len(), 1);
                    assert!(
                        strokes[0].1.operations.iter().any(|op| {
                            op.operator == "w" && op.operands[0].as_float().unwrap() == 2.0
                        }),
                        "the authored stroke width must remain unchanged"
                    );
                    assert!(
                        !content_operations(&doc).iter().any(|op| {
                            op.operator == "Tr" && op.operands[0].as_i64().unwrap() == 2
                        }),
                        "expanded translucent fills must not add a native fill-and-stroke pass"
                    );
                }
            }
        }
    }
}

#[test]
fn repeated_uniform_synthetic_text_keeps_native_fill_and_reuses_stroke_graphics() {
    for paint_first in [false, true] {
        let mut snapshot = snapshot();
        let label = "R".repeat(180);
        let mut run = synthetic_stroke_run(
            &mut snapshot,
            include_bytes!("../../tests/fixtures/moli-text-stroke.ttf"),
            &label,
            32.0,
        );
        run.stroke.as_mut().unwrap().paint_first = paint_first;
        for (i, glyph) in run.glyphs.iter_mut().enumerate() {
            let row = i / 10;
            glyph.x = 10.0 + (i % 10) as f32 * 24.0;
            glyph.y = 30.0 + row as f32 * 30.0 + if row >= 9 { 30.0 } else { 0.0 };
        }
        snapshot.push_fragment(PaintFragment::GlyphRun(run));
        let doc = document(&snapshot, &options());
        assert_eq!(extracted(&doc, &[1, 2]).replace(' ', ""), label);
        let forms = form_contents(&doc);
        assert_eq!(
            forms.len(),
            1,
            "one stroke graphic shared by glyphs on both pages"
        );
        assert!(forms[0].1.operations.iter().any(|op| op.operator == "S"));
        assert!(!forms[0].1.operations.iter().any(|op| op.operator == "f"));
        for page in doc.get_pages().values() {
            let content = lopdf::content::Content::decode(&doc.get_page_content(*page)).unwrap();
            assert!(
                content
                    .operations
                    .iter()
                    .any(|op| { op.operator == "Tr" && op.operands[0].as_i64().unwrap() == 2 }),
                "the visible native fill must own the text semantics"
            );
        }
    }
}

#[test]
fn expanded_pdf_only_embeds_glyphs_visible_on_the_selected_page() {
    let mut snapshot = snapshot();
    let mut run = synthetic_stroke_run(
        &mut snapshot,
        include_bytes!("../../tests/fixtures/moli-text-stroke.ttf"),
        "RRAB",
        20.0,
    );
    run.glyphs[2].y = 400.0;
    run.glyphs[3].x = 400.0;
    snapshot.push_fragment(PaintFragment::GlyphRun(run.clone()));
    for page_index in [0, 1] {
        let doc = document(
            &snapshot,
            &PdfOptions {
                page_ranges: std::iter::once(page_index..=page_index).collect(),
                ..options()
            },
        );
        assert_eq!(
            extracted(&doc, &[1]),
            if page_index == 0 { "RR" } else { "A" }
        );
        assert_eq!(
            form_contents(&doc).len(),
            2,
            "only the visible glyph's fill and stroke should be embedded"
        );
        for invisible in [false, true] {
            let mut fonts = text::FontCache::default();
            let mut pdf = Document::new();
            let mut page = pdf.start_page_with(PageSettings::from_wh(300.0, 300.0).unwrap());
            let mut surface = page.surface();
            draw_cached_text(
                &mut surface,
                &snapshot,
                &run,
                &mut fonts,
                page_index,
                invisible,
            );
            let expected = if invisible {
                Vec::new()
            } else {
                vec![run.glyphs[if page_index == 0 { 0 } else { 2 }].id]
            };
            assert_eq!(
                fonts.expanded_glyphs, expected,
                "only visible unique glyphs should be expanded; page={page_index}, invisible={invisible}"
            );
            surface.finish();
            page.finish();
            pdf.finish().unwrap();
        }
    }
}

fn draw_cached_text(
    surface: &mut krilla::surface::Surface<'_>,
    snapshot: &PaintSnapshot,
    run: &PaintGlyphRun,
    fonts: &mut text::FontCache,
    page_index: usize,
    invisible: bool,
) {
    let top = page_index as f64 * 300.0;
    surface.push_transform(&krilla::geom::Transform::from_translate(0.0, -top as f32));
    text::draw(
        surface,
        snapshot,
        run,
        fonts,
        Rect::new(0.0, 0.0, 300.0, 600.0),
        Rect::new(0.0, top, 300.0, top + 300.0),
        &[],
        &PdfPages::Uniform {
            height: 300.0,
            count: 2,
        },
        page_index,
        invisible,
    )
    .unwrap();
    surface.pop();
}

#[test]
fn expanded_pdf_contours_are_cached_across_runs_and_pages() {
    let mut snapshot = snapshot();
    let run = synthetic_stroke_run(
        &mut snapshot,
        include_bytes!("../../tests/fixtures/moli-text-stroke.ttf"),
        "RRBB",
        20.0,
    );
    let mut fonts = text::FontCache::default();
    let mut pdf = Document::new();
    for page_index in 0..2 {
        let mut page = pdf.start_page_with(PageSettings::from_wh(300.0, 300.0).unwrap());
        let mut surface = page.surface();
        for y in [60.0, 160.0] {
            let mut run = run.clone();
            for glyph in run.glyphs.iter_mut() {
                glyph.y = page_index as f32 * 300.0 + y;
            }
            draw_cached_text(&mut surface, &snapshot, &run, &mut fonts, page_index, false);
            assert_eq!(
                fonts.expanded_glyphs,
                [run.glyphs[0].id, run.glyphs[2].id],
                "each distinct contour should be expanded once in the document"
            );
        }
        surface.finish();
        page.finish();
    }
    let doc = lopdf::Document::load_mem(&pdf.finish().unwrap()).unwrap();
    for page in [1, 2] {
        assert_eq!(extracted(&doc, &[page]).replace(' ', ""), "RRBBRRBB");
    }
    assert_eq!(form_contents(&doc).len(), 4, "two fills and two strokes");
}

#[test]
fn expanded_pdf_cache_separates_geometry_and_paint() {
    let mut snapshot = snapshot();
    let base = synthetic_stroke_run(
        &mut snapshot,
        include_bytes!("../../tests/fixtures/moli-text-stroke.ttf"),
        "R",
        20.0,
    );
    let mut repainted = base.clone();
    repainted.color = PaintColor::new(0.0, 0.0, 1.0, 0.5);
    let stroke = repainted.stroke.as_ref().unwrap();
    repainted.stroke = Some(moli_layout::PaintTextStroke::css(
        4.0,
        stroke.color,
        stroke.paint_first,
    ));
    repainted.stroke.as_mut().unwrap().color = PaintColor::new(0.0, 1.0, 0.0, 1.0);
    repainted.stroke.as_mut().unwrap().paint_first = true;
    let mut resized = base.clone();
    resized.font_size = 24.0;
    let mut expanded_x = base.clone();
    expanded_x.glyph_embolden.x = 0.15;
    let mut expanded_y = base.clone();
    expanded_y.glyph_embolden.y = 0.12;
    let other_font = synthetic_stroke_run(
        &mut snapshot,
        include_bytes!("../../tests/fixtures/moli-text-stroke-250.ttf"),
        "R",
        20.0,
    );
    let mut variable = synthetic_stroke_run(
        &mut snapshot,
        include_bytes!("../../tests/fixtures/moli-pdf.ttf"),
        "A",
        20.0,
    );
    variable.normalized_coords = vec![4096];
    let mut other_variation = variable.clone();
    other_variation.normalized_coords = vec![12288];
    let mut fonts = text::FontCache::default();
    let mut pdf = Document::new();
    let mut page = pdf.start_page_with(PageSettings::from_wh(300.0, 300.0).unwrap());
    let mut surface = page.surface();
    for (i, (mut run, preparations)) in [
        (base.clone(), 1),
        (repainted, 1),
        (resized, 2),
        (expanded_x, 3),
        (expanded_y, 4),
        (other_font, 5),
        (variable, 6),
        (other_variation, 7),
        (base, 7),
    ]
    .into_iter()
    .enumerate()
    {
        run.glyphs[0].y = 30.0 + i as f32 * 28.0;
        draw_cached_text(&mut surface, &snapshot, &run, &mut fonts, 0, false);
        assert_eq!(fonts.expanded_glyphs.len(), preparations);
    }
    surface.finish();
    page.finish();
    let doc = lopdf::Document::load_mem(&pdf.finish().unwrap()).unwrap();
    assert_eq!(extracted(&doc, &[1]).replace(' ', ""), "RRRRRRAAR");
    let forms = form_contents(&doc);
    assert!(
        forms
            .iter()
            .any(|(_, content)| content.operations.iter().any(|op| {
                op.operator == "rg"
                    && op
                        .operands
                        .iter()
                        .map(|v| v.as_float().unwrap())
                        .collect::<Vec<_>>()
                        == [0.0, 0.0, 1.0]
            })),
        "the repainted fill must retain its blue color"
    );
    assert!(
        forms
            .iter()
            .any(|(_, content)| content.operations.iter().any(|op| {
                op.operator == "RG"
                    && op
                        .operands
                        .iter()
                        .map(|v| v.as_float().unwrap())
                        .collect::<Vec<_>>()
                        == [0.0, 1.0, 0.0]
            })),
        "the repainted stroke must retain its green color"
    );
    assert!(
        forms.iter().any(|(_, content)| content
            .operations
            .iter()
            .any(|op| { op.operator == "w" && op.operands[0].as_float().unwrap() == 4.0 })),
        "the repainted stroke must retain its width"
    );
}

#[test]
fn expanded_pdf_cache_does_not_repaint_invisible_text() {
    let mut snapshot = snapshot();
    let mut run = synthetic_stroke_run(
        &mut snapshot,
        include_bytes!("../../tests/fixtures/moli-text-stroke.ttf"),
        "R",
        20.0,
    );
    let mut fonts = text::FontCache::default();
    let mut pdf = Document::new();
    for page_index in 0..2 {
        let mut page = pdf.start_page_with(PageSettings::from_wh(300.0, 300.0).unwrap());
        let mut surface = page.surface();
        run.glyphs[0].y = page_index as f32 * 300.0 + 60.0;
        draw_cached_text(
            &mut surface,
            &snapshot,
            &run,
            &mut fonts,
            page_index,
            page_index == 1,
        );
        assert_eq!(fonts.expanded_glyphs.len(), 1);
        surface.finish();
        page.finish();
    }
    let doc = lopdf::Document::load_mem(&pdf.finish().unwrap()).unwrap();
    assert_eq!(extracted(&doc, &[1]), "R");
    assert_eq!(extracted(&doc, &[2]), "R");
    let content =
        lopdf::content::Content::decode(&doc.get_page_content(doc.get_pages()[&2])).unwrap();
    assert!(
        content.operations.iter().all(|op| op.operator != "Do"),
        "the invisible pass must not draw cached visible graphics"
    );
}

#[test]
fn text_stroke_is_exported_as_a_pdf_stroke_with_one_semantic_copy() {
    for paint_first in [false, true] {
        let mut snapshot = snapshot();
        let mut run = text(&mut snapshot, "Stroke", 35.0, false);
        run.stroke = Some(moli_layout::PaintTextStroke::css(
            2.0,
            PaintColor::new(1.0, 0.0, 0.0, 1.0),
            paint_first,
        ));
        snapshot.push_fragment(PaintFragment::GlyphRun(run));
        let doc = document(&snapshot, &options());
        assert_eq!(extracted(&doc, &[1]), "Stroke", "paint_first={paint_first}");
        let operations = content_operations(&doc);
        let stroked_text = operations.iter().any(|op| {
            op.operator == "Tr" && op.operands.first().and_then(|o| o.as_i64().ok()) == Some(1)
        });
        let stroked_path = operations.iter().any(|op| op.operator == "S");
        assert!(
            stroked_text || stroked_path,
            "missing stroke operator, paint_first={paint_first}"
        );
        assert!(operations.iter().any(|op| {
            op.operator == "w" && op.operands.first().and_then(|o| o.as_float().ok()) == Some(2.0)
        }));
    }
}

#[test]
fn pdf_text_stroke_sets_the_miter_limit_and_keeps_miter_only_ink() {
    let mut snapshot = snapshot();
    let mut run = text(&mut snapshot, "A", 130.0, false);
    let font = peniko::FontData::new(
        peniko::Blob::new(Arc::new(
            include_bytes!("../../tests/fixtures/moli-text-stroke.ttf").to_vec(),
        )),
        0,
    );
    run.font = snapshot.intern_font(&font);
    run.font_size = 100.0;
    run.glyphs[0].id = 1;
    run.glyphs[0].x = 50.0;
    run.color = PaintColor::TRANSPARENT;
    run.stroke = Some(moli_layout::PaintTextStroke::css(
        10.0,
        PaintColor::BLACK,
        false,
    ));
    // Only the miter tip (y=36..45) enters this clip; the unexpanded glyph
    // starts at y=50, and a round join reaches no further than y=45.
    snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(
        75.0, 36.0, 10.0, 7.0,
    )));
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    snapshot.push_fragment(PaintFragment::PopLayer);
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1]), "A");
    let operations = content_operations(&doc);
    assert!(
        operations.iter().any(|op| {
            op.operator == "M" && op.operands.first().and_then(|o| o.as_float().ok()) == Some(4.0)
        }),
        "text strokes must explicitly set miter limit 4"
    );
    assert!(
        !operations.iter().any(|op| {
            op.operator == "j" && op.operands.first().and_then(|o| o.as_i64().ok()) == Some(1)
        }),
        "text strokes must not use round joins"
    );
}

#[test]
fn pdf_synthetic_bold_uses_css_pixels_with_and_without_text_stroke() {
    for cjk in [false, true] {
        for font_size in [16.0, 32.0, 64.0] {
            for stroke in [None, Some(false), Some(true)] {
                let mut snapshot = snapshot();
                let label = if cjk { "中" } else { "B" };
                let mut run = text(&mut snapshot, label, 90.0, cjk);
                run.font_size = font_size;
                run.glyph_embolden = PaintPoint::new(0.3, 0.3);
                run.stroke = stroke.map(|paint_first| {
                    moli_layout::PaintTextStroke::css(2.0, PaintColor::BLACK, paint_first)
                });
                snapshot.push_fragment(PaintFragment::GlyphRun(run));
                let doc = document(&snapshot, &options());
                assert_eq!(extracted(&doc, &[1]), label);
                let widths: Vec<_> = content_operations(&doc)
                    .iter()
                    .filter(|op| op.operator == "w")
                    .filter_map(|op| op.operands.first()?.as_float().ok())
                    .collect();
                assert!(
                    widths.iter().any(|width| (width - 0.6).abs() < 0.001),
                    "cjk={cjk}, size={font_size}, stroke={stroke:?}: {widths:?}"
                );
                if stroke.is_some() {
                    assert!(widths.iter().any(|width| (width - 2.0).abs() < 0.001));
                }
            }
        }
    }
}

#[test]
fn synthetic_bold_path_strokes_keep_one_copy_of_positioned_and_hollow_text() {
    for paint_first in [false, true] {
        for hollow in [false, true] {
            let mut snapshot = snapshot();
            let mut run = text(&mut snapshot, "AB", 150.0, false);
            run.font_size = 28.0;
            run.glyph_embolden = PaintPoint::new(0.3, 0.3);
            run.glyph_skew_radians = Some(0.2);
            run.glyphs[1].x = 70.0;
            run.glyphs[1].y = 168.0;
            run.transform.coefficients = [1.0, 0.1, 0.2, 1.0, 0.0, 0.0];
            if hollow {
                run.color = PaintColor::TRANSPARENT;
            }
            run.stroke = Some(moli_layout::PaintTextStroke::css(
                2.0,
                PaintColor::new(1.0, 0.0, 0.0, 1.0),
                paint_first,
            ));
            snapshot.push_fragment(PaintFragment::GlyphRun(run));
            let doc = document(&snapshot, &options());
            assert_eq!(
                extracted(&doc, &[1]).replace(' ', ""),
                "AB",
                "paint_first={paint_first}, hollow={hollow}"
            );
        }
    }
}

#[test]
fn pdf_text_stroke_only_ink_survives_clipping_and_transforms() {
    for scale in [1.0_f32, 2.0] {
        let mut snapshot = snapshot();
        let mut run = text(&mut snapshot, "A", 50.0, false);
        run.glyphs[0].x = 70.0;
        run.stroke = Some(moli_layout::PaintTextStroke::css(
            8.0,
            PaintColor::new(1.0, 0.0, 0.0, 1.0),
            false,
        ));
        run.transform.coefficients = [f64::from(scale), 0.0, 0.0, f64::from(scale), 0.0, 0.0];
        snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(
            0.0,
            0.0,
            67.0 * scale,
            100.0 * scale,
        )));
        snapshot.push_fragment(PaintFragment::GlyphRun(run));
        snapshot.push_fragment(PaintFragment::PopLayer);
        let doc = document(&snapshot, &options());
        assert_eq!(extracted(&doc, &[1]), "A", "scale={scale}");
        assert!(content_operations(&doc).iter().any(|op| {
            op.operator == "S"
                || (op.operator == "Tr"
                    && op.operands.first().and_then(|o| o.as_i64().ok()) == Some(1))
        }));
    }
}

#[test]
fn pdf_text_stroke_crosses_page_boundaries_without_duplicating_text() {
    let mut snapshot = snapshot();
    let mut run = text(&mut snapshot, "A", 299.0, false);
    run.stroke = Some(moli_layout::PaintTextStroke::css(
        8.0,
        PaintColor::BLACK,
        false,
    ));
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1, 2]), "A");
    let page = doc.get_pages()[&2];
    let operations = lopdf::content::Content::decode(&doc.get_page_content(page))
        .unwrap()
        .operations;
    assert!(
        operations.iter().any(|op| op.operator == "S"),
        "the second page must retain the outline crossing the page edge"
    );
}

#[test]
fn filtered_wide_text_stroke_retains_all_rasterized_ink() {
    use moli_layout::{PaintBlendMode, PaintCompositeMode, PaintFilter};
    for (scale, width, skew, label) in [
        (1.0_f64, 8.0, None, "A"),
        (1.0, 100.0, None, "A"),
        (1.5, 100.0, None, "A"),
        (1.5, 8.0, Some(0.7), "A"),
        (1.5, 100.0, Some(0.7), "A"),
        (1.0, 8.0, None, "A A"),
        (1.0, 8.0, None, "中"),
        (1.5, 8.0, None, "B"),
        (1.0, 2.0, None, "C"),
    ] {
        let mut snapshot =
            PaintSnapshot::new(PaintViewport::new(300, 300, 2.0), PaintColor::TRANSPARENT);
        snapshot.push_fragment(PaintFragment::PushLayer {
            opacity: 1.0,
            blend_mode: PaintBlendMode::Normal,
            composite: PaintCompositeMode::SrcOver,
            clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 300.0, 300.0)),
            transform: PaintTransform2D::IDENTITY,
            filters: Box::new([PaintFilter::Opacity(0.5)]),
        });
        let mut run = text(&mut snapshot, label, 150.0, label == "中");
        for glyph in run.glyphs.iter_mut() {
            glyph.x += 140.0;
        }
        run.glyph_skew_radians = skew;
        if label == "B" {
            let font = peniko::FontData::new(
                peniko::Blob::new(Arc::new(
                    include_bytes!("../../tests/fixtures/moli-pdf.ttf").to_vec(),
                )),
                0,
            );
            run.font = snapshot.intern_font(&font);
            run.normalized_coords = vec![12288];
        }
        if label == "C" {
            let font = peniko::FontData::new(
                peniko::Blob::new(Arc::new(
                    include_bytes!("../../tests/fixtures/moli-text-stroke.ttf").to_vec(),
                )),
                0,
            );
            run.font = snapshot.intern_font(&font);
            run.glyphs[0].id = 3;
        }
        run.color = PaintColor::TRANSPARENT;
        run.stroke = Some(moli_layout::PaintTextStroke::css(
            width,
            PaintColor::new(1.0, 0.0, 0.0, 1.0),
            false,
        ));
        run.transform.coefficients = [
            scale,
            0.0,
            0.0,
            scale,
            150.0 * (1.0 - scale),
            150.0 * (1.0 - scale),
        ];
        if label == "A A" {
            let mut empty = run.clone();
            empty.glyphs = vec![run.glyphs[1]].into();
            empty.text = None;
            snapshot.push_fragment(PaintFragment::GlyphRun(empty));
        }
        snapshot.push_fragment(PaintFragment::GlyphRun(run));
        snapshot.push_fragment(PaintFragment::PopLayer);
        let reference = crate::raster_snapshot(&snapshot).unwrap();
        let expected_ink = reference
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] > 0)
            .count();
        assert!(expected_ink > 0);
        let doc = document(&snapshot, &options());
        assert_eq!(extracted(&doc, &[1]), label);
        let images: Vec<_> = doc
            .objects
            .values()
            .filter_map(|object| object.as_stream().ok())
            .filter(|stream| stream.dict.has(b"SMask"))
            .collect();
        assert_eq!(images.len(), 1, "one filtered text image");
        let image_width = images[0].dict.get(b"Width").unwrap().as_i64().unwrap();
        let image_height = images[0].dict.get(b"Height").unwrap().as_i64().unwrap();
        if width == 8.0 && scale == 1.0 && matches!(label, "A" | "A A") {
            // A 20px glyph plus an 8px outline should not allocate the old
            // 224x224 image around its origin. Measure ink and keep the
            // conservative miter margin rather than a whole-em guard.
            assert!(
                image_width * image_height < 20_000,
                "oversized filter raster: {image_width}x{image_height}"
            );
        }
        let masks: Vec<_> = doc
            .objects
            .values()
            .filter_map(|object| object.as_stream().ok())
            .filter_map(|stream| stream.dict.get(b"SMask").ok()?.as_reference().ok())
            .map(|id| {
                doc.get_object(id)
                    .unwrap()
                    .as_stream()
                    .unwrap()
                    .decompressed_content()
                    .unwrap()
            })
            .collect();
        assert_eq!(masks.len(), 1, "one filtered text image");
        let actual_ink = masks[0].iter().filter(|&&alpha| alpha > 0).count();
        assert_eq!(
            actual_ink, expected_ink,
            "filter allocation must preserve the complete stroke, scale={scale}, stroke={width}, skew={skew:?}, text={label:?}"
        );
    }
}

#[test]
fn filtered_hollow_text_keeps_one_searchable_semantic_copy() {
    use moli_layout::{PaintBlendMode, PaintCompositeMode, PaintFilter};
    for paint_first in [false, true] {
        let mut snapshot = snapshot();
        snapshot.push_fragment(PaintFragment::PushLayer {
            opacity: 1.0,
            blend_mode: PaintBlendMode::Normal,
            composite: PaintCompositeMode::SrcOver,
            clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 200.0, 100.0)),
            transform: PaintTransform2D::IDENTITY,
            filters: Box::new([PaintFilter::Blur(1.0)]),
        });
        let mut run = text(&mut snapshot, "TEST", 50.0, false);
        run.color = PaintColor::TRANSPARENT;
        run.stroke = Some(moli_layout::PaintTextStroke::css(
            4.0,
            PaintColor::new(1.0, 0.0, 0.0, 1.0),
            paint_first,
        ));
        snapshot.push_fragment(PaintFragment::GlyphRun(run));
        snapshot.push_fragment(PaintFragment::PopLayer);
        let doc = document(&snapshot, &options());
        assert_eq!(
            extracted(&doc, &[1, 2]),
            "TEST",
            "paint_first={paint_first}"
        );
        assert!(doc.objects.values().any(|object| {
            object.as_stream().is_ok_and(|stream| {
                stream
                    .dict
                    .get(b"Subtype")
                    .and_then(|value| value.as_name())
                    .ok()
                    == Some(b"Image")
            })
        }));
    }
}

fn filtered_fixture_glyph(bytes: &[u8], ch: char, stroke: Option<f32>) -> PaintSnapshot {
    use moli_layout::{PaintBlendMode, PaintCompositeMode, PaintFilter, PaintTextStroke};
    let mut snapshot =
        PaintSnapshot::new(PaintViewport::new(300, 300, 2.0), PaintColor::TRANSPARENT);
    let mut run = text(&mut snapshot, "A", 150.0, false);
    let font = peniko::FontData::new(peniko::Blob::new(Arc::new(bytes.to_vec())), 0);
    let face = skrifa::FontRef::from_index(bytes, 0).unwrap();
    run.font = snapshot.intern_font(&font);
    run.font_size = 100.0;
    run.glyphs[0].id = face.charmap().map(ch).unwrap().to_u32();
    run.glyphs[0].x = 100.0;
    run.color = if stroke.is_some() {
        PaintColor::TRANSPARENT
    } else {
        PaintColor::BLACK
    };
    run.stroke =
        stroke.map(|width| PaintTextStroke::css(width, PaintColor::new(1.0, 0.0, 0.0, 1.0), false));
    let semantics = run.text.as_mut().unwrap();
    semantics.text = Arc::from(ch.to_string());
    semantics.clusters[0] = 0..ch.len_utf8();
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 300.0, 300.0)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::new([PaintFilter::Opacity(0.5)]),
    });
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    snapshot.push_fragment(PaintFragment::PopLayer);
    snapshot
}

// Count actual painted pixels and each fixture color, including alpha. This
// catches losing a color layer even when the base glyph remains visible.
fn glyph_ink_counts(pixels: &[u8]) -> [usize; 3] {
    let mut counts = [0; 3];
    for pixel in pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[3] > 0)
    {
        counts[0] += 1;
        counts[1] += usize::from(pixel[2] > 200 && pixel[0] < 60 && pixel[1] < 120);
        counts[2] += usize::from(pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60);
    }
    counts
}

fn assert_filtered_fixture_ink(snapshot: &PaintSnapshot, label: &str) -> [usize; 3] {
    let reference = crate::raster_snapshot(snapshot).unwrap();
    let expected = glyph_ink_counts(&reference.rgba);
    let doc = document(snapshot, &options());
    let images: Vec<_> = doc
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter(|stream| stream.dict.has(b"SMask"))
        .collect();
    if expected[0] == 0 {
        assert!(
            images.is_empty(),
            "empty glyphs must not allocate a PDF image"
        );
        return expected;
    }
    assert_eq!(fixture_unicode(&doc), label);
    assert_eq!(images.len(), 1);
    let width = images[0].dict.get(b"Width").unwrap().as_i64().unwrap();
    let height = images[0].dict.get(b"Height").unwrap().as_i64().unwrap();
    let rgb = images[0].decompressed_content().unwrap();
    let mask = images[0]
        .dict
        .get(b"SMask")
        .unwrap()
        .as_reference()
        .unwrap();
    let alpha = doc
        .get_object(mask)
        .unwrap()
        .as_stream()
        .unwrap()
        .decompressed_content()
        .unwrap();
    assert_eq!(rgb.len(), alpha.len() * 3);
    let pixels: Vec<_> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .zip(alpha)
        .flat_map(|(rgb, alpha)| [rgb[0], rgb[1], rgb[2], alpha])
        .collect();
    assert_eq!(
        glyph_ink_counts(&pixels),
        expected,
        "all glyph layers and stroke ink must survive"
    );
    if matches!(label, "★" | "☆" | "A") {
        assert!(
            width * height < 100_000,
            "image glyphs must use their prepared ink, got {width}x{height}"
        );
    }
    expected
}

fn fixture_unicode(doc: &lopdf::Document) -> String {
    // lopdf's general extractor prefers Type3 Differences names to ToUnicode.
    // Decode the emitted text through its CMap, as PDF readers do. These
    // one-glyph fixtures have exactly one font in their page resources.
    let page = doc.get_pages()[&1];
    let fonts = doc.get_page_fonts(page).unwrap();
    assert_eq!(fonts.len(), 1);
    let mut font = (*fonts.values().next().unwrap()).clone();
    if font.get(b"Subtype").unwrap().as_name().unwrap() == b"Type3" {
        font.remove(b"Encoding");
    }
    let encoding = font.get_font_encoding(doc).unwrap();
    let content = lopdf::content::Content::decode(&doc.get_page_content(page)).unwrap();
    let mut text = String::new();
    for operation in content
        .operations
        .iter()
        .filter(|op| matches!(op.operator.as_str(), "Tj" | "TJ"))
    {
        for operand in &operation.operands {
            let items = match operand {
                lopdf::Object::Array(items) => items.as_slice(),
                value => std::slice::from_ref(value),
            };
            for item in items {
                if let lopdf::Object::String(bytes, _) = item {
                    text.push_str(&encoding.bytes_to_string(bytes).unwrap());
                }
            }
        }
    }
    text
}

#[test]
fn filtered_colr_layers_outside_the_base_outline_survive() {
    let snapshot = filtered_fixture_glyph(
        include_bytes!("../../tests/fixtures/moli-pdf.ttf"),
        '★',
        None,
    );
    let counts = assert_filtered_fixture_ink(&snapshot, "★");
    assert!(counts[1] > 0, "the blue layer lies above the base outline");
}

#[test]
fn filtered_colr_glyph_with_an_empty_base_keeps_ink_and_text() {
    let snapshot = filtered_fixture_glyph(
        include_bytes!("../../tests/fixtures/moli-colr.ttf"),
        '☆',
        None,
    );
    let counts = assert_filtered_fixture_ink(&snapshot, "☆");
    assert!(
        counts[1] > 0 && counts[2] > 0,
        "both color layers are visible"
    );
}

#[test]
fn filtered_colr_v1_translated_layers_use_their_clip_box() {
    let mut snapshot = filtered_fixture_glyph(
        include_bytes!("../../tests/fixtures/moli-colr-v1.ttf"),
        '☆',
        None,
    );
    for fragment in &mut snapshot.fragments {
        if let PaintFragment::GlyphRun(run) = fragment {
            run.glyphs[0].y = 280.0;
        }
    }
    let counts = assert_filtered_fixture_ink(&snapshot, "☆");
    assert!(counts[1] > 0 && counts[2] > 0);
}

#[test]
fn filtered_bitmap_strike_uses_image_placement_and_keeps_text() {
    let snapshot = filtered_fixture_glyph(
        include_bytes!("../../tests/fixtures/moli-bitmap.ttf"),
        'A',
        None,
    );
    let counts = assert_filtered_fixture_ink(&snapshot, "A");
    assert_eq!(counts[1], 32 * 48 * 4);
}

#[test]
fn native_pdf_culling_keeps_colr_layer_ink_outside_the_base_outline() {
    for (bytes, ch, baseline, top) in [
        (
            include_bytes!("../../tests/fixtures/moli-pdf.ttf").as_slice(),
            '★',
            150.0,
            35.0,
        ),
        (
            include_bytes!("../../tests/fixtures/moli-colr.ttf").as_slice(),
            '☆',
            150.0,
            35.0,
        ),
        (
            include_bytes!("../../tests/fixtures/moli-colr-v1.ttf").as_slice(),
            '☆',
            280.0,
            5.0,
        ),
    ] {
        let mut snapshot = filtered_fixture_glyph(bytes, ch, None);
        let PaintFragment::GlyphRun(mut run) = snapshot.fragments.remove(1) else {
            unreachable!()
        };
        run.glyphs[0].y = baseline;
        snapshot.fragments = vec![
            PaintFragment::PushClip {
                shape: PaintShape::Rect(PaintRect::new(90.0, top, 90.0, 30.0)),
                transform: PaintTransform2D::IDENTITY,
            },
            PaintFragment::GlyphRun(run),
            PaintFragment::PopLayer,
        ];
        let doc = document(&snapshot, &options());
        assert_eq!(fixture_unicode(&doc), ch.to_string());
    }
}

#[test]
fn native_pdf_culling_keeps_synthetic_weight_axes_independent() {
    for (embolden, horizontal) in [
        (PaintPoint::new(0.3, 0.0), true),
        (PaintPoint::new(0.0, 0.3), false),
    ] {
        for clip_left in [false, true] {
            let mut snapshot = filtered_fixture_glyph(
                include_bytes!("../../tests/fixtures/moli-text-stroke.ttf"),
                'R',
                None,
            );
            let PaintFragment::GlyphRun(mut run) = snapshot.fragments.remove(1) else {
                unreachable!()
            };
            run.glyph_embolden = embolden;
            // The raw rectangle occupies x=100..160, y=70..150. A clip just
            // outside an edge sees ink only if that axis was expanded.
            let clip = if clip_left {
                PaintRect::new(99.71, 70.0, 0.19, 80.0)
            } else {
                PaintRect::new(100.0, 69.71, 60.0, 0.19)
            };
            snapshot.fragments = vec![
                PaintFragment::PushClip {
                    shape: PaintShape::Rect(clip),
                    transform: PaintTransform2D::IDENTITY,
                },
                PaintFragment::GlyphRun(run),
                PaintFragment::PopLayer,
            ];
            let doc = document(&snapshot, &options());
            if horizontal == clip_left {
                assert_eq!(fixture_unicode(&doc), "R");
            } else {
                assert!(
                    doc.get_page_fonts(doc.get_pages()[&1]).unwrap().is_empty(),
                    "unexpanded axis must not contribute ink: {embolden:?}, clip_left={clip_left}"
                );
            }
        }
    }
}

#[test]
fn native_pdf_bitmap_culling_keeps_its_own_strike_placement() {
    let mut snapshot = filtered_fixture_glyph(
        include_bytes!("../../tests/fixtures/moli-bitmap.ttf"),
        'A',
        None,
    );
    let PaintFragment::GlyphRun(run) = snapshot.fragments.remove(1) else {
        unreachable!()
    };
    // Krilla applies this sbix glyph's x bearing in the opposite direction to
    // the CPU renderer. Its bitmap occupies x=76..108, CPU x=124..156.
    snapshot.fragments = vec![
        PaintFragment::PushClip {
            shape: PaintShape::Rect(PaintRect::new(100.0, 0.0, 5.0, 300.0)),
            transform: PaintTransform2D::IDENTITY,
        },
        PaintFragment::GlyphRun(run),
        PaintFragment::PopLayer,
    ];
    assert_eq!(fixture_unicode(&document(&snapshot, &options())), "A");
}

#[test]
fn filtered_stroked_line_outlines_keep_ink_and_text_but_spaces_stay_empty() {
    for (ch, expected_ink) in [('D', 3200), ('E', 2400), (' ', 0)] {
        let snapshot = filtered_fixture_glyph(
            include_bytes!("../../tests/fixtures/moli-text-stroke.ttf"),
            ch,
            Some(10.0),
        );
        let counts = assert_filtered_fixture_ink(&snapshot, &ch.to_string());
        assert_eq!(counts[2], expected_ink, "glyph={ch:?}");
    }
}

#[test]
fn root_blending_replays_only_the_affected_page_region_with_its_backdrop() {
    use moli_layout::{PaintBlendMode, PaintBrush, PaintCompositeMode, PaintFillRule};
    let mut snapshot = snapshot();
    snapshot.canvas_color = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let fill = |x, w, color| PaintFragment::Fill {
        shape: PaintShape::Rect(PaintRect::new(x, 20.0, w, 10.0)),
        brush: PaintBrush::Solid(color),
        fill_rule: PaintFillRule::NonZero,
        transform: PaintTransform2D::IDENTITY,
    };
    let clip = PaintRect::new(0.0, 0.0, 300.0, 600.0);
    let layer = PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: PaintBlendMode::PlusLighter,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(clip),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::default(),
    };
    snapshot.fragments = vec![
        fill(20.0, 10.0, PaintColor::new(0.0, 0.0, 1.0, 1.0)),
        PaintFragment::push_clip(clip),
        layer,
        fill(10.0, 30.0, PaintColor::new(0.0, 1.0, 0.0, 1.0)),
        PaintFragment::PopLayer,
        PaintFragment::PopLayer,
        fill(30.0, 10.0, PaintColor::BLACK),
    ];
    let run = text(&mut snapshot, "Native", 60.0, false);
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1, 2]), "Native");
    let images: Vec<_> = doc
        .objects
        .values()
        .filter_map(|obj| obj.as_stream().ok())
        .filter(|s| s.dict.get(b"Subtype").and_then(|v| v.as_name()).ok() == Some(b"Image"))
        .collect();
    assert_eq!(images.len(), 1);
    let rgb = images[0].decompressed_content().unwrap();
    assert_eq!(rgb.len(), 60 * 20 * 3);
    for (x, expected) in [(10, [255, 255, 0]), (30, [0, 255, 255]), (50, [0, 0, 0])] {
        let start = (60 * 10 + x) * 3;
        assert_eq!(&rgb[start..start + 3], expected);
    }
    let second = PdfOptions {
        page_ranges: std::iter::once(1..=1).collect(),
        ..options()
    };
    assert!(!document(&snapshot, &second).objects.values().any(|obj| {
        obj.as_stream().ok().is_some_and(|s| {
            s.dict.get(b"Subtype").and_then(|v| v.as_name()).ok() == Some(b"Image")
        })
    }));
}

#[test]
fn backdrop_reads_the_page_behind_the_panel_and_keeps_other_content_native() {
    let mut snapshot = snapshot();
    snapshot.canvas_color = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let rect = PaintRect::new(10.0, 20.0, 30.0, 10.0);
    snapshot.fragments = vec![
        PaintFragment::solid_rect(PaintRect::new(20.0, 20.0, 10.0, 10.0), PaintColor::BLACK),
        PaintFragment::PushLayer {
            opacity: 1.0,
            blend_mode: moli_layout::PaintBlendMode::Normal,
            composite: moli_layout::PaintCompositeMode::SrcOver,
            clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 300.0, 600.0)),
            transform: PaintTransform2D::IDENTITY,
            filters: Box::default(),
        },
        PaintFragment::Backdrop {
            filters: Box::new([moli_layout::PaintFilter::Invert(1.)]),
            clip: PaintShape::Rect(rect),
            transform: PaintTransform2D::IDENTITY,
            ancestor_layers: 1,
        },
        PaintFragment::solid_rect(PaintRect::new(30.0, 20.0, 10.0, 10.0), PaintColor::BLACK),
        PaintFragment::PopLayer,
    ];
    let run = text(&mut snapshot, "Native", 60.0, false);
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    let doc = document(&snapshot, &options());
    assert_eq!(extracted(&doc, &[1, 2]), "Native");
    let images: Vec<_> = doc
        .objects
        .values()
        .filter_map(|obj| obj.as_stream().ok())
        .filter(|s| s.dict.get(b"Subtype").and_then(|v| v.as_name()).ok() == Some(b"Image"))
        .collect();
    assert_eq!(images.len(), 1);
    let rgb = images[0].decompressed_content().unwrap();
    assert_eq!(rgb.len(), 60 * 20 * 3);
    for (x, expected) in [(10, [0, 255, 255]), (30, [255; 3]), (50, [0; 3])] {
        let start = (60 * 10 + x) * 3;
        assert_eq!(&rgb[start..start + 3], expected);
    }
}
