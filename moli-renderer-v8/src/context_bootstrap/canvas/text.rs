//! Resolve the Canvas font source at use time. A saved drawing state holds
//! font properties, not the set of fonts that happened to be loaded then.

mod web_font;

use super::super::css_fontface_runtime::{WORKER_FONTS_SLOT, canvas_font_candidates};
use super::{backing_store::canvas_owner_from_context, path::Canvas2dPathState};
use crate::{
    native_bridge::{
        document::document_font_face_set, node_runtime_and_handle_from_object_or_detached,
    },
    util::{context_host_ptr_from_context_slot, get_private_object, get_private_value},
};
use moli_canvas::{FontVariantCaps, TextBaseline, TextFontMetrics, TextMeasurement, TextRun};
use moli_webapi::canvas_context_values::{
    CANVAS_CONTEXT_FONT_KERNING_SLOT, CANVAS_CONTEXT_FONT_STRETCH_SLOT,
    CANVAS_CONTEXT_FONT_STYLE_WEIGHT_SLOT, CANVAS_CONTEXT_LANG_SLOT,
};
use web_font::{Face, WebFontRun};

pub(super) struct Style {
    pub font: moli_canvas::BitmapFont,
    pub caps: FontVariantCaps,
    pub letter_spacing: f64,
    pub word_spacing: f64,
}

impl Style {
    fn bitmap<'a>(&self, text: &'a str) -> TextRun<'a> {
        TextRun::new(text, self.font, self.letter_spacing, self.word_spacing)
            .with_variant_caps(self.caps)
    }
}

struct Source<'s> {
    fonts: v8::Local<'s, v8::Object>,
    language: String,
}

fn source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    mut language: String,
) -> Option<Source<'s>> {
    let canvas = canvas_owner_from_context(scope, context)?;
    let realm = canvas.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let (host_ptr, document, wrapper, element) = if let Ok((host, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, canvas)
    {
        let document = unsafe { &*host }.dom_host().owner_document_handle(handle)?;
        let wrapper = unsafe { &*host }
            .native_bridge()
            .cached_handle_wrapper(scope, document)?;
        (host, document, wrapper, Some(handle))
    } else if context_host_ptr_from_context_slot(realm).is_some() {
        let global = realm.global(scope);
        let wrapper = super::super::window_accessors::window_document(scope, global)?;
        let (host, document) =
            node_runtime_and_handle_from_object_or_detached(scope, wrapper).ok()?;
        (host, document, wrapper, None)
    } else {
        // WorkerGlobalScope has no document or inherited element language.
        let global = realm.global(scope);
        let fonts = get_private_object(scope, global, WORKER_FONTS_SLOT)?;
        if language == "inherit" {
            language.clear();
        }
        return Some(Source { fonts, language });
    };

    let host = unsafe { &*host_ptr };
    if language == "inherit" {
        let dom = host.dom_host();
        let mut current = element.or_else(|| dom.document_element_handle_for_document(document));
        language = loop {
            let Some(handle) = current else {
                break dom
                    .document_default_language_for_handle(document)
                    .unwrap_or_default()
                    .to_owned();
            };
            if let Some(value) = dom
                .node(handle)
                .and_then(|n| n.as_element())
                .and_then(|e| e.language_attribute())
            {
                break value.to_owned();
            }
            current = dom
                .parent_node(handle)
                .or_else(|| dom.shadow_root_host(handle));
        };
    }
    let fonts = document_font_face_set(scope, wrapper, host_ptr, document)?;
    Some(Source { fonts, language })
}

pub(super) enum CanvasText<'a> {
    Bitmap(TextRun<'a>),
    Shaped {
        spans: Vec<Span<'a>>,
        metrics: TextFontMetrics,
    },
}

pub(super) struct Span<'a> {
    offset: f64,
    run: Run<'a>,
}

enum Run<'a> {
    Bitmap(TextRun<'a>),
    Font(WebFontRun),
}

impl Run<'_> {
    fn width(&self) -> f64 {
        match self {
            Self::Bitmap(run) => run.width(),
            Self::Font(run) => run.width,
        }
    }
}

impl<'a> CanvasText<'a> {
    pub(super) fn new<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
        text: &'a str,
        style: Style,
    ) -> Self {
        let fallback = || Self::Bitmap(style.bitmap(text));
        let mut slot = |name| {
            get_private_value(scope, context, name)
                .expect("initialized Canvas text attribute")
                .to_rust_string_lossy(scope)
        };
        let font = slot(moli_webapi::canvas_context_values::CANVAS_CONTEXT_FONT_SLOT);
        if font == moli_canvas::DEFAULT_FONT {
            return fallback();
        }
        let prefix = slot(CANVAS_CONTEXT_FONT_STYLE_WEIGHT_SLOT);
        let stretch = slot(CANVAS_CONTEXT_FONT_STRETCH_SLOT);
        let language = slot(CANVAS_CONTEXT_LANG_SLOT);
        let kerning = slot(CANVAS_CONTEXT_FONT_KERNING_SLOT);
        let Some(moli_css_parse::FontLoadQuery::Authored {
            families,
            mut selection,
        }) = moli_css_parse::parse_font_load_query(&format!("{prefix} {font}"))
        else {
            return fallback();
        };
        if !families
            .iter()
            .any(|family| matches!(family, moli_css_parse::CssFontFamily::Named(_)))
        {
            return fallback();
        }
        selection.width = moli_css_parse::FontSelectionCapabilities::parse_descriptors(
            "normal", &stretch, "normal",
        )
        .0
        .width;
        let Some(source) = source(scope, context, language) else {
            return fallback();
        };
        // Canvas converts ASCII whitespace to U+0020 without collapsing it.
        let normalized = text.replace(['\t', '\n', '\r', '\x0c'], " ");
        let faces = canvas_font_candidates(scope, source.fonts, &families, selection, &normalized)
            .into_iter()
            .filter_map(Face::from_load)
            .collect::<Vec<_>>();
        if faces.is_empty() {
            return fallback();
        }
        let mut spans = Vec::new();
        let mut offset = 0.0;
        // A unicode-range match alone isn't sufficient: keep searching the
        // fallback list when the font has no glyph for this code point.
        let maps = faces.iter().map(Face::charmap).collect::<Vec<_>>();
        let mut chars = normalized
            .char_indices()
            .map(|(i, ch)| {
                (
                    i,
                    faces
                        .iter()
                        .zip(&maps)
                        .position(|(face, map)| map.as_ref().is_some_and(|m| face.covers(m, ch))),
                )
            })
            .peekable();
        while let Some((start, index)) = chars.next() {
            while chars.next_if(|&(_, i)| i == index).is_some() {}
            let end = chars.peek().map_or(text.len(), |&(i, _)| i);
            let run = index
                .and_then(|i| {
                    WebFontRun::shape(
                        &faces[i],
                        &normalized[start..end],
                        &style,
                        &source.language,
                        &kerning,
                    )
                })
                .map(Run::Font)
                // ASCII whitespace replacement preserves UTF-8 byte offsets.
                .unwrap_or_else(|| Run::Bitmap(style.bitmap(&text[start..end])));
            let width = run.width();
            spans.push(Span { offset, run });
            offset += width;
        }
        // Use the first available font for the whole line, independently of
        // which fonts supplied the individual glyphs (or whether there are any).
        let script = spans.iter().find_map(|span| match &span.run {
            Run::Font(run) => Some(run.script),
            Run::Bitmap(_) => None,
        });
        let tag = script.unwrap_or_else(|| read_fonts::types::Tag::new(b"latn"));
        let px = style.font.size_px();
        let primary = faces.iter().find_map(|face| face.line_metrics(px, tag));
        if script.is_none() && primary.is_none() {
            return fallback();
        }
        let metrics = primary.unwrap_or_else(|| style.bitmap(text).font_metrics());
        Self::Shaped { spans, metrics }
    }

    pub(super) fn font_metrics(&self) -> TextFontMetrics {
        match self {
            Self::Bitmap(run) => run.font_metrics(),
            Self::Shaped { metrics, .. } => *metrics,
        }
    }

    pub(super) fn needs_positioned_glyphs(&self) -> bool {
        match self {
            Self::Bitmap(run) => run.needs_positioned_glyphs(),
            Self::Shaped { .. } => true,
        }
    }

    pub(super) fn width(&self) -> f64 {
        match self {
            Self::Bitmap(run) => run.width(),
            Self::Shaped { spans, .. } => spans
                .last()
                .map_or(0.0, |span| span.offset + span.run.width()),
        }
    }

    pub(super) fn measure(&self, baseline: TextBaseline) -> TextMeasurement {
        let spans = match self {
            Self::Bitmap(run) => return run.measure(baseline),
            Self::Shaped { spans, .. } => spans,
        };
        let mut ink: Option<TextMeasurement> = None;
        for span in spans {
            let mut item = match &span.run {
                Run::Bitmap(run) => run.measure(TextBaseline::Alphabetic),
                Run::Font(run) => run.measure(),
            };
            if item.left >= item.right {
                continue;
            }
            item.left += span.offset;
            item.right += span.offset;
            if let Some(bounds) = &mut ink {
                bounds.left = bounds.left.min(item.left);
                bounds.right = bounds.right.max(item.right);
                bounds.ascent = bounds.ascent.max(item.ascent);
                bounds.descent = bounds.descent.max(item.descent);
            } else {
                ink = Some(item);
            }
        }
        if let Some(bounds) = &mut ink {
            let origin = self.font_metrics().origin(baseline);
            bounds.ascent -= origin;
            bounds.descent += origin;
        }
        TextMeasurement {
            width: self.width(),
            ..ink.unwrap_or_default()
        }
    }

    pub(super) fn append_path(
        &self,
        path: &mut Canvas2dPathState,
        x: f64,
        y: f64,
        scale_x: f64,
        baseline: TextBaseline,
    ) {
        fn bitmap(
            path: &mut Canvas2dPathState,
            run: &TextRun<'_>,
            x: f64,
            y: f64,
            scale_x: f64,
            baseline: TextBaseline,
        ) {
            run.visit_rects(0.0, y, baseline, |left, top, w, h| {
                path.rect(x + left * scale_x, top, w * scale_x, h);
            });
        }
        match self {
            Self::Bitmap(run) => bitmap(path, run, x, y, scale_x, baseline),
            Self::Shaped { spans, metrics } => {
                let y = y + metrics.origin(baseline);
                for span in spans {
                    let x = x + span.offset * scale_x;
                    match &span.run {
                        Run::Bitmap(run) => {
                            bitmap(path, run, x, y, scale_x, TextBaseline::Alphabetic)
                        }
                        Run::Font(run) => run.append_path(path, x, y, scale_x),
                    }
                }
            }
        }
    }
}
