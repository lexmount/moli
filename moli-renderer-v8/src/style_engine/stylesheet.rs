use std::{
    collections::HashSet,
    ptr::NonNull,
    sync::{Arc as StdArc, LazyLock},
};

use euclid::{Scale, Size2D};
use moli_css_parse::parse_stylesheet_without_import_loader as parse_stylesheet;
use style::{
    context::QuirksMode,
    device::{Device, servo::FontMetricsProvider},
    font_face::{FontFaceRule, Source, SourceList},
    font_metrics::FontMetrics,
    moli_font_face::supports_font_source,
    properties::{ComputedValues, PropertyDeclarationId, style_structs::Font},
    servo::media_features::PointerCapabilities,
    servo_arc::Arc as ServoArc,
    shared_lock::{Locked, SharedRwLock, ToCssWithGuard},
    stylesheets::{
        CssRule, CustomMediaMap, DocumentStyleSheet, Origin, Stylesheet, StylesheetInDocument,
        scope_rule::ImplicitScopeRoot,
    },
    stylist::Stylist,
    values::{
        computed::{
            CSSPixelLength, Length,
            font::{GenericFontFamily, SingleFontFamily},
        },
        specified::font::QueryFontMetricsFlags,
    },
};
use style_traits::{CSSPixel, CssWriter, DevicePixel, ToCss};

use crate::{document_runtime::DomHandle, dom::native::DomHost};

use super::{
    StyleViewport, StyloStyleEnvironment,
    active_stylesheets::{ActiveStylesheet, ActiveStylesheetCollection, ActiveWebFontResource},
    source::store::StyloStylesheetSource,
    source_id::{StyleSourceId, StyleSourceKind},
    world_key::{DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH},
};

static MOLI_UA_STYLESHEET_BASE_URL: LazyLock<url::Url> =
    LazyLock::new(|| url::Url::parse("about:blank").expect("valid built-in stylesheet base URL"));

#[cfg(test)]
thread_local! {
    static AUTHOR_SOURCE_TEXT_PARSE_COUNT: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
}

#[cfg(test)]
pub(crate) fn reset_author_source_text_parse_count_for_test() {
    AUTHOR_SOURCE_TEXT_PARSE_COUNT.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn author_source_text_parse_count_for_test() -> usize {
    AUTHOR_SOURCE_TEXT_PARSE_COUNT.with(std::cell::Cell::get)
}

pub(super) fn moli_ua_stylesheet_base_url() -> &'static url::Url {
    &MOLI_UA_STYLESHEET_BASE_URL
}

#[derive(Debug)]
struct HeadlessFontMetricsProvider {
    medium_font_size: f32,
    document_fonts: Option<StdArc<moli_layout::DocumentFontMetrics>>,
}

pub(super) fn install_active_stylesheets(
    host: &DomHost,
    shared_lock: &SharedRwLock,
    sources: &[StyloStylesheetSource],
    quirks_mode: QuirksMode,
) -> ActiveStylesheetCollection {
    ActiveStylesheetCollection::new(
        sources
            .iter()
            .map(|source| install_active_stylesheet(host, shared_lock, source, quirks_mode))
            .collect(),
    )
}

pub(super) fn install_active_stylesheet(
    host: &DomHost,
    shared_lock: &SharedRwLock,
    source: &StyloStylesheetSource,
    quirks_mode: QuirksMode,
) -> ActiveStylesheet {
    let stylesheet = author_stylesheet_for_source(shared_lock, source, quirks_mode);
    let rules = native_font_face_rules_for_stylesheet(&stylesheet);
    source.retain_font_face_rule_identities(&rules);
    let mut occurrences = std::collections::HashMap::new();
    let web_font_resources = rules
        .into_iter()
        .filter_map(|rule| {
            let occurrence = occurrences
                .entry(rule.rule_fingerprint.clone())
                .or_insert(0);
            let slot =
                source.font_face_registration_slot(&rule.rule, &rule.rule_fingerprint, *occurrence);
            *occurrence += 1;
            let resource =
                crate::css_resource_urls::stylesheet_web_font_resource_with_resolved_sources(
                    &rule.rule_fingerprint,
                    rule.sources,
                )?;
            let source_url = rule.source_url.or_else(|| {
                source.source_id().and_then(|id| {
                    matches!(
                        id.kind,
                        super::source_id::StyleSourceKind::LinkedStyleSheet { .. }
                    )
                    .then(|| source.base_url().to_string())
                })
            });
            Some(ActiveWebFontResource::new(
                rule.rule,
                resource
                    .with_registration_slot(slot)
                    .with_stylesheet_url(rule.stylesheet_url)
                    .with_resource_timing_initiator(source_url),
            ))
        })
        .collect::<Vec<_>>();
    ActiveStylesheet::new(
        source.clone(),
        document_stylesheet_for_source(host, source, stylesheet),
        StdArc::from(web_font_resources),
        source.import_urls(),
    )
}

pub(super) fn stylesheet_imports_and_css_lifecycle(
    css_text: &str,
    base_url: &url::Url,
) -> (Vec<url::Url>, bool) {
    let stylesheet = moli_css_parse::parse_detached_author_stylesheet_with_stylo(
        css_text,
        base_url,
        QuirksMode::NoQuirks,
    );
    let imports = moli_css_parse::stylesheet_imports_from_native_with_stylo(&stylesheet);
    (imports.urls, stylesheet_may_have_css_lifecycle(&stylesheet))
}

pub(in crate::style_engine) fn stylesheet_may_have_css_lifecycle(
    stylesheet: &ServoArc<Stylesheet>,
) -> bool {
    let guard = stylesheet.shared_lock.read();
    css_rules_may_have_lifecycle(stylesheet.contents(&guard).rules(&guard), &guard)
}

pub(crate) fn declarations_may_have_css_lifecycle(
    block: &style::properties::PropertyDeclarationBlock,
) -> bool {
    block
        .declarations()
        .iter()
        .any(|declaration| match declaration.id() {
            PropertyDeclarationId::Longhand(id) => {
                id.name().starts_with("animation-") || id.name().starts_with("transition-")
            }
            PropertyDeclarationId::Custom(_) => false,
        })
}

fn css_rules_may_have_lifecycle(
    rules: &[CssRule],
    guard: &style::shared_lock::SharedRwLockReadGuard<'_>,
) -> bool {
    rules.iter().any(|rule| {
        let applies = match rule {
            CssRule::Import(_) | CssRule::Keyframes(_) => true,
            CssRule::Style(rule) => {
                declarations_may_have_css_lifecycle(rule.read_with(guard).block.read_with(guard))
            }
            CssRule::NestedDeclarations(rule) => {
                declarations_may_have_css_lifecycle(rule.read_with(guard).block.read_with(guard))
            }
            _ => false,
        };
        applies || css_rules_may_have_lifecycle(rule.children(guard), guard)
    })
}

#[derive(Clone, Debug)]
pub(crate) struct StylesheetFontFaceRuleProjection {
    pub(crate) rule_identity: u64,
    pub(crate) rule_fingerprint: String,
    pub(crate) descriptor: moli_css_parse::CssFontFace,
    pub(crate) resource: Option<crate::css_resource_urls::StylesheetLoadBlockingResource>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct StylesheetFontFaceProjection {
    pub(crate) all_rules: Vec<StylesheetFontFaceRuleProjection>,
    pub(crate) effective_rule_identities: HashSet<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct NativeStylesheetFontFaceRuleProjection {
    /// None denotes a rule in the root sheet; the owner supplies its source.
    pub(crate) source_url: Option<String>,
    pub(crate) rule: ServoArc<Locked<FontFaceRule>>,
    pub(crate) rule_fingerprint: String,
    pub(crate) descriptor: moli_css_parse::CssFontFace,
    /// Supported sources, resolved by Stylo in the exact parser
    /// context that owns this rule. Imported rules therefore retain the base
    /// URL of their imported stylesheet rather than inheriting the root base.
    pub(crate) sources: Vec<moli_css_parse::CssFontSource>,
    /// URL of the stylesheet whose text holds the rule: the `@import` URL for
    /// imported rules, else the root sheet's URL data. Chromium sends it as
    /// the font request's Referer (inline sheets: equal to the document base).
    pub(crate) stylesheet_url: url::Url,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct NativeStylesheetFontFaceProjection {
    pub(crate) all_rules: Vec<NativeStylesheetFontFaceRuleProjection>,
    pub(crate) effective_rule_addresses: HashSet<usize>,
}

pub(crate) fn native_font_face_projection_for_stylesheet(
    stylesheet: &ServoArc<Stylesheet>,
    environment: StyloStyleEnvironment,
    viewport: StyleViewport,
) -> NativeStylesheetFontFaceProjection {
    let guard = stylesheet.shared_lock.read();
    let quirks_mode = stylesheet.contents.read_with(&guard).quirks_mode;
    let stylist = new_stylist_with_viewport(viewport, environment, quirks_mode, None);

    let mut projection = NativeStylesheetFontFaceProjection::default();
    let contents = stylesheet.contents(&guard);
    collect_font_face_rule_projections(
        contents.rules(&guard),
        &contents.url_data.0,
        &guard,
        None,
        &mut projection.all_rules,
    );

    let document_stylesheet = DocumentStyleSheet::new(stylesheet.clone());
    projection.effective_rule_addresses = native_effective_font_face_rule_addresses_with_guard(
        &document_stylesheet,
        stylist.device(),
        &CustomMediaMap::default(),
        &guard,
    );
    projection
}

pub(super) fn native_effective_font_face_rule_addresses(
    stylesheet: &DocumentStyleSheet,
    device: &Device,
    custom_media: &CustomMediaMap,
) -> HashSet<usize> {
    let guard = stylesheet.0.shared_lock.read();
    native_effective_font_face_rule_addresses_with_guard(stylesheet, device, custom_media, &guard)
}

fn native_effective_font_face_rule_addresses_with_guard(
    stylesheet: &DocumentStyleSheet,
    device: &Device,
    custom_media: &CustomMediaMap,
    guard: &style::shared_lock::SharedRwLockReadGuard<'_>,
) -> HashSet<usize> {
    if !stylesheet.enabled() || !stylesheet.is_effective_for_device(device, custom_media, guard) {
        return HashSet::new();
    }
    stylesheet
        .contents(guard)
        .effective_rules(device, custom_media, guard)
        .filter_map(|rule| match rule {
            CssRule::FontFace(rule) => Some(rule.raw_ptr().as_ptr() as usize),
            _ => None,
        })
        .collect()
}

pub(crate) fn native_font_face_rules_for_stylesheet(
    stylesheet: &ServoArc<Stylesheet>,
) -> Vec<NativeStylesheetFontFaceRuleProjection> {
    let guard = stylesheet.shared_lock.read();
    let mut rules = Vec::new();
    let contents = stylesheet.contents(&guard);
    collect_font_face_rule_projections(
        contents.rules(&guard),
        &contents.url_data.0,
        &guard,
        None,
        &mut rules,
    );
    rules
}

fn collect_font_face_rule_projections(
    rules: &[CssRule],
    stylesheet_url: &url::Url,
    guard: &style::shared_lock::SharedRwLockReadGuard<'_>,
    source_url: Option<&str>,
    projections: &mut Vec<NativeStylesheetFontFaceRuleProjection>,
) {
    for rule in rules {
        if let CssRule::FontFace(rule) = rule {
            let locked_rule = rule.read_with(guard);
            let Some(family) = locked_rule.descriptors.font_family.as_ref() else {
                continue;
            };
            let Some(source) = locked_rule.descriptors.src.as_ref() else {
                continue;
            };
            let mut serialized_source = String::new();
            if source
                .to_css(&mut CssWriter::new(&mut serialized_source))
                .is_ok()
            {
                projections.push(NativeStylesheetFontFaceRuleProjection {
                    source_url: source_url.map(str::to_owned),
                    rule: rule.clone(),
                    rule_fingerprint: locked_rule.to_css_string(guard),
                    descriptor: moli_css_parse::CssFontFace {
                        family: family.name.to_string(),
                        source: serialized_source,
                    },
                    sources: native_font_sources(source),
                    stylesheet_url: stylesheet_url.clone(),
                });
            }
            continue;
        }
        // Rules inside an imported sheet were written in that sheet.
        let imported_url = match rule {
            CssRule::Import(import) => import.read_with(guard).url.url().map(|url| (**url).clone()),
            _ => None,
        };
        let imported_source = if let CssRule::Import(import) = rule {
            import
                .read_with(guard)
                .stylesheet
                .as_sheet()
                .map(|sheet| sheet.contents(guard).url_data.0.to_string())
        } else {
            None
        };
        collect_font_face_rule_projections(
            rule.children(guard),
            imported_url.as_ref().unwrap_or(stylesheet_url),
            guard,
            imported_source.as_deref().or(source_url),
            projections,
        );
    }
}

fn native_font_sources(source_list: &SourceList) -> Vec<moli_css_parse::CssFontSource> {
    source_list
        .0
        .iter()
        .filter_map(|source| {
            if let Source::Local(name) = source {
                return Some(moli_css_parse::CssFontSource::Local(name.name.to_string()));
            }
            let Source::Url(source) = source else {
                return None;
            };
            if !supports_font_source(source) {
                return None;
            }
            let url = source.url.url()?;
            crate::css_resource_urls::font_source_url_is_fetchable(url)
                .then(|| moli_css_parse::CssFontSource::Url(url.to_string()))
        })
        .collect()
}

pub(super) fn new_stylist_with_viewport(
    viewport: StyleViewport,
    environment: StyloStyleEnvironment,
    quirks_mode: QuirksMode,
    document_fonts: Option<StdArc<moli_layout::DocumentFontMetrics>>,
) -> Stylist {
    Stylist::new(
        new_style_device_with_viewport(viewport, environment, quirks_mode, document_fonts),
        quirks_mode,
    )
}

pub(crate) fn initial_font_size_px() -> f64 {
    f64::from(
        Font::initial_values()
            .clone_font_size()
            .computed_size()
            .px(),
    )
}

pub(super) fn new_style_device_with_viewport(
    viewport: StyleViewport,
    environment: StyloStyleEnvironment,
    quirks_mode: QuirksMode,
    document_fonts: Option<StdArc<moli_layout::DocumentFontMetrics>>,
) -> Device {
    let width = viewport.width.unwrap_or(f64::from(DEFAULT_VIEWPORT_WIDTH)) as f32;
    let height = viewport
        .height
        .unwrap_or(f64::from(DEFAULT_VIEWPORT_HEIGHT)) as f32;
    let ratio = viewport.device_pixel_ratio.unwrap_or(1.0) as f32;
    let screen_width = viewport.screen_width.unwrap_or(f64::from(width)) as f32;
    let screen_height = viewport.screen_height.unwrap_or(f64::from(height)) as f32;
    let scale = environment.preferred_text_scale();
    let medium_font_size = environment.medium_font_size_px();
    let mut font = Font::initial_values();
    let mut font_size = font.clone_font_size();
    font_size.computed_size.0 = Length::new(medium_font_size);
    font_size.used_size = font_size.computed_size;
    font.set_font_size(font_size);
    let initial_style = ComputedValues::initial_values_with_font_override(font);
    let mut device = Device::new(
        environment.stylo_media_type(),
        quirks_mode,
        Size2D::<f32, CSSPixel>::new(width, height),
        Size2D::<f32, DevicePixel>::new(screen_width * ratio, screen_height * ratio),
        Scale::<f32, CSSPixel, DevicePixel>::new(ratio),
        Box::new(HeadlessFontMetricsProvider {
            medium_font_size,
            document_fonts,
        }),
        initial_style,
        environment.stylo_prefers_color_scheme(),
        PointerCapabilities::default(),
        PointerCapabilities::default(),
    );
    device.set_media_feature_preferences(environment.stylo_media_feature_preferences());
    device.set_page_color_schemes(environment.stylo_page_color_schemes());
    device.set_preferred_text_scale(scale);
    device
}

fn document_stylesheet_for_source(
    host: &DomHost,
    source: &StyloStylesheetSource,
    stylesheet: ServoArc<Stylesheet>,
) -> DocumentStyleSheet {
    implicit_scope_root_for_source(host, source.source_id())
        .map(|root| DocumentStyleSheet::with_implicit_scope_root(stylesheet.clone(), root))
        .unwrap_or_else(|| DocumentStyleSheet::new(stylesheet))
}

fn implicit_scope_root_for_source(
    host: &DomHost,
    source_id: Option<&StyleSourceId>,
) -> Option<ImplicitScopeRoot> {
    let source_id = source_id?;
    match &source_id.kind {
        StyleSourceKind::OwnerStyleSheet { owner }
        | StyleSourceKind::LinkedStyleSheet { owner } => {
            implicit_scope_root_for_stylesheet_owner(host, *owner)
        }
        StyleSourceKind::DocumentAdoptedStyleSheet { .. }
        | StyleSourceKind::ShadowRootAdoptedStyleSheet { .. } => {
            Some(ImplicitScopeRoot::Constructed)
        }
    }
}

fn implicit_scope_root_for_stylesheet_owner(
    host: &DomHost,
    owner: DomHandle,
) -> Option<ImplicitScopeRoot> {
    let parent = host.node(owner)?.parent_node()?;
    if host.is_shadow_root(parent) {
        // A sheet directly under a ShadowRoot has the same implicit scope
        // as a sheet adopted there. Stylo resolves Constructed against the
        // current host. Only sheets nested under an element in the shadow
        // tree need the per-sheet lookup on TElement.
        return Some(ImplicitScopeRoot::Constructed);
    }
    host.node(parent)?.as_element()?;
    let opaque_parent = opaque_element_for_handle(host, parent)?;
    if host.containing_shadow_root(parent).is_some() {
        Some(ImplicitScopeRoot::InShadowTree(opaque_parent))
    } else {
        Some(ImplicitScopeRoot::InLightTree(opaque_parent))
    }
}

fn opaque_element_for_handle(
    host: &DomHost,
    handle: DomHandle,
) -> Option<selectors::OpaqueElement> {
    let node = host.node(handle)?;
    node.as_element()?;
    Some(selectors::OpaqueElement::from_non_null_ptr(
        NonNull::new(node as *const crate::dom::native::Node as *mut ())
            .expect("DOM node pointers are never null"),
    ))
}

pub(super) fn append_stylesheet_to_stylist(
    stylist: &mut Stylist,
    shared_lock: &SharedRwLock,
    css_text: &str,
    base_url: &url::Url,
    origin: Origin,
    quirks_mode: QuirksMode,
) {
    let stylesheet = parse_stylesheet(shared_lock, base_url, css_text, origin, quirks_mode, "");
    let guard = shared_lock.read();
    stylist.append_stylesheet(DocumentStyleSheet::new(ServoArc::new(stylesheet)), &guard);
}

fn author_stylesheet_for_source(
    shared_lock: &SharedRwLock,
    source: &StyloStylesheetSource,
    quirks_mode: QuirksMode,
) -> ServoArc<Stylesheet> {
    if let Some(stylesheet) = source.parsed_stylesheet() {
        return stylesheet;
    }
    #[cfg(test)]
    AUTHOR_SOURCE_TEXT_PARSE_COUNT.with(|count| count.set(count.get() + 1));
    let css_text = source
        .input_css_text()
        .expect("stylesheet without parsed contents must remain text-backed");
    ServoArc::new(parse_stylesheet(
        shared_lock,
        source.base_url(),
        css_text,
        Origin::Author,
        quirks_mode,
        source.media_text(),
    ))
}

impl FontMetricsProvider for HeadlessFontMetricsProvider {
    fn query_font_metrics(
        &self,
        vertical: bool,
        font: &Font,
        base_size: CSSPixelLength,
        flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        let mut metrics = FontMetrics::default();
        if flags.contains(QueryFontMetricsFlags::NEEDS_CH) {
            metrics.zero_advance_measure = self
                .document_fonts
                .as_ref()
                .filter(|_| flags.contains(QueryFontMetricsFlags::USE_USER_FONT_SET))
                .and_then(|fonts| fonts.zero_advance(font, base_size.px(), vertical))
                .map(CSSPixelLength::new)
                .or_else(|| font_family_list_starts_with_ahem(font).then_some(base_size));
        }
        metrics
    }

    fn base_size_for_generic(&self, _generic: GenericFontFamily) -> Length {
        Length::new(self.medium_font_size)
    }
}

fn font_family_list_starts_with_ahem(font: &Font) -> bool {
    font.clone_font_family()
        .families
        .iter()
        .next()
        .is_some_and(|family| match family {
            SingleFontFamily::FamilyName(name) => {
                AsRef::<str>::as_ref(&name.name).eq_ignore_ascii_case("Ahem")
            }
            SingleFontFamily::Generic(_) => false,
        })
}
