//! A fresh Stylo device for a frozen, script-free SVG document.

use std::{collections::HashMap, sync::LazyLock};

use euclid::{Scale, Size2D};
use moli_dom::native::{DomHost, NativeNodeId};
use moli_layout::LayoutSize;
use moli_selector::{
    InlineStyleSnapshot, StyloDomStyleAdapter, StyloLayoutThreadGuard, layout_style_context,
};
use style::{
    context::{QuirksMode, StyleContext, ThreadLocalStyleContext},
    device::{Device, servo::FontMetricsProvider},
    dom::TElement,
    font_metrics::FontMetrics,
    media_queries::MediaType,
    properties::{
        ComputedValues, PropertyDeclarationBlock, parse_style_attribute, style_structs::Font,
    },
    queries::values::PrefersColorScheme,
    selector_parser::SnapshotMap,
    servo_arc::Arc,
    shared_lock::{Locked, SharedRwLock, StylesheetGuards},
    stylesheets::{CssRuleType, DocumentStyleSheet, Origin, UrlExtraData},
    stylist::Stylist,
    traversal::restyle_element,
    values::{
        computed::{CSSPixelLength, Length, font::GenericFontFamily},
        specified::font::QueryFontMetricsFlags,
    },
};
use url::Url;

pub(super) struct ImageStylesheets {
    sheets: Vec<DocumentStyleSheet>,
    inline: HashMap<NativeNodeId, Arc<Locked<PropertyDeclarationBlock>>>,
    base: UrlExtraData,
}

static IMAGE_UA: LazyLock<(SharedRwLock, DocumentStyleSheet)> = LazyLock::new(|| {
    let lock = SharedRwLock::new();
    let url = Url::parse("about:blank").expect("valid built-in stylesheet base URL");
    let ua = parse_sheet(
        &lock,
        &url,
        moli_css_parse::BROWSER_UA_STYLESHEET,
        "",
        Origin::UserAgent,
    );
    (lock, ua)
});

impl ImageStylesheets {
    pub(super) fn parse(host: &DomHost, document: NativeNodeId, base: &Url) -> Self {
        moli_css_parse::ensure_stylo_browser_compat_prefs();
        let lock = &IMAGE_UA.0;
        let sheets = host
            .stylesheet_candidate_handles_for_tree_scope(document)
            .iter()
            .filter_map(|&node| {
                let element = host.element(node)?;
                if !(element.is_svg_element("style") || element.is_html_element("style"))
                    || element.attribute_ns("", "type").is_some_and(|value| {
                        !value.trim().is_empty() && !value.trim().eq_ignore_ascii_case("text/css")
                    })
                {
                    return None;
                }
                let text = host.dom().text_content(node)?;
                Some(parse_sheet(
                    lock,
                    base,
                    &text,
                    element.attribute_ns("", "media").unwrap_or(""),
                    Origin::Author,
                ))
            })
            .collect();
        let base = UrlExtraData::from(base.clone());
        let inline = host
            .dom()
            .nodes()
            .filter_map(|node| {
                let raw = node.as_element()?.attribute_ns("", "style")?;
                let declarations = parse_style_attribute(
                    raw,
                    &base,
                    None,
                    QuirksMode::NoQuirks,
                    CssRuleType::Style,
                );
                Some((node.id(), Arc::new(lock.wrap(declarations))))
            })
            .collect();
        Self {
            sheets,
            inline,
            base,
        }
    }

    pub(super) fn lock(&self) -> &SharedRwLock {
        &IMAGE_UA.0
    }

    pub(super) fn compute(
        &self,
        host: &DomHost,
        root: NativeNodeId,
        viewport: LayoutSize,
    ) -> HashMap<NativeNodeId, Arc<ComputedValues>> {
        let (lock, ua) = &*IMAGE_UA;
        let adapter = StyloDomStyleAdapter::with_shared_lock(lock.clone());
        let document = host.document_handle();
        let device = Device::new(
            MediaType::screen(),
            QuirksMode::NoQuirks,
            Size2D::new(viewport.width, viewport.height),
            Size2D::new(viewport.width, viewport.height),
            Scale::new(1.0),
            Box::new(ImageFontMetrics),
            ComputedValues::initial_values_with_font_override(Font::initial_values()),
            PrefersColorScheme::Light,
            Default::default(),
            Default::default(),
        );
        let mut stylist = Stylist::new(device, QuirksMode::NoQuirks);
        let guard = lock.read();
        stylist.append_stylesheet(ua.clone(), &guard);
        for sheet in &self.sheets {
            stylist.append_stylesheet(sheet.clone(), &guard);
        }
        stylist.flush(&StylesheetGuards::same(&guard));
        let _layout = StyloLayoutThreadGuard::enter();
        adapter.with_bound_host(host, |binding| {
            for (&node, declarations) in &self.inline {
                adapter.set_inline_style_attribute(
                    node,
                    InlineStyleSnapshot {
                        document,
                        source: None,
                        url_data: self.base.clone(),
                        quirks_mode: QuirksMode::NoQuirks,
                        declarations: declarations.clone(),
                    },
                );
            }
            let snapshots = SnapshotMap::new();
            let shared = layout_style_context(&stylist, StylesheetGuards::same(&guard), &snapshots);
            let mut local = ThreadLocalStyleContext::new();
            let mut context = StyleContext {
                shared: &shared,
                thread_local: &mut local,
            };
            let mut pending = vec![(root, 0)];
            let mut computed = HashMap::new();
            while let Some((node, depth)) = pending.pop() {
                if let Some(element) = binding.element(host, node) {
                    context.thread_local.current_dom_depth = depth;
                    // The adapter and this synchronous traversal own all of
                    // the ElementData for the cloned DOM during style resolution.
                    let mut data = unsafe { element.ensure_data() };
                    if let Some(kind) = data.restyle_kind(&shared) {
                        restyle_element(&mut context, element, &mut data, kind);
                    }
                    if let Some(style) = data.styles.get_primary() {
                        computed.insert(node, style.clone());
                    }
                }
                pending.extend(host.child_handles(node).map(|child| (child, depth + 1)));
                if let Some((shadow, _)) = host.svg_use_instance(node) {
                    pending.extend(host.child_handles(shadow).map(|child| (child, depth + 1)));
                }
            }
            computed
        })
    }
}

fn parse_sheet(
    lock: &SharedRwLock,
    url: &Url,
    source: &str,
    media: &str,
    origin: Origin,
) -> DocumentStyleSheet {
    DocumentStyleSheet::new(Arc::new(
        moli_css_parse::parse_stylesheet_without_import_loader(
            lock,
            url,
            source,
            origin,
            QuirksMode::NoQuirks,
            media,
        ),
    ))
}

#[derive(Debug)]
struct ImageFontMetrics;

impl FontMetricsProvider for ImageFontMetrics {
    fn query_font_metrics(
        &self,
        _vertical: bool,
        _font: &Font,
        _base_size: CSSPixelLength,
        _flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        FontMetrics::default()
    }

    fn base_size_for_generic(&self, _family: GenericFontFamily) -> Length {
        Length::new(
            Font::initial_values()
                .clone_font_size()
                .computed_size()
                .px(),
        )
    }
}
