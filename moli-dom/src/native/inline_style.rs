//! Node-owned CSSOM declarations and their specified-value serialization.

use std::{
    fmt,
    sync::{Arc, OnceLock},
};

use moli_css_parse::ensure_stylo_browser_compat_prefs;
use parking_lot::{MappedRwLockReadGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use style::{
    context::QuirksMode, moli_declaration_block::style_context, stylesheets::UrlExtraData,
};

use super::NativeNodeId;

#[derive(Clone, Default)]
pub struct CssInlineStyleDeclarationState {
    pub block: moli_css_parse::CssDeclarationBlock,
    pub parse_context: Option<InlineStyleParseContext>,
}

pub struct CssomStyleAttribute {
    state: RwLock<Option<Box<CssInlineStyleDeclarationState>>>,
    source: InlineStyleSource,
}

// The DOM text and the admitted declarations have independent lifetimes.
// A rejected write keeps just the last accepted source, never a history chain.
#[derive(Clone)]
enum InlineStyleSource {
    Attribute {
        text: Box<str>,
        admission: Admission,
        previous: Option<Arc<CssomStyleAttribute>>,
    },
    Cssom(OnceLock<Box<str>>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Admission {
    Pending,
    Allowed,
    Blocked,
}

impl CssomStyleAttribute {
    pub fn new(state: CssInlineStyleDeclarationState) -> Self {
        Self {
            state: RwLock::new(Some(Box::new(state))),
            source: InlineStyleSource::Cssom(OnceLock::new()),
        }
    }

    pub fn with_text(
        state: CssInlineStyleDeclarationState,
        text: String,
        cssom_authored: bool,
    ) -> Self {
        let text = text.into_boxed_str();
        Self {
            state: RwLock::new(Some(Box::new(state))),
            source: if cssom_authored {
                InlineStyleSource::Cssom(OnceLock::from(text))
            } else {
                InlineStyleSource::Attribute {
                    text,
                    admission: Admission::Allowed,
                    previous: None,
                }
            },
        }
    }

    pub fn is_cssom_authored(&self) -> bool {
        matches!(self.source, InlineStyleSource::Cssom(_))
    }

    pub(crate) fn from_attribute_text(text: String) -> Self {
        Self {
            state: RwLock::new(None),
            source: InlineStyleSource::Attribute {
                text: text.into_boxed_str(),
                admission: Admission::Pending,
                previous: None,
            },
        }
    }

    /// DOM clones copy the serialized attribute, not the original Typed OM
    /// inputs. Keep the admission decision, including any last accepted style.
    pub(super) fn clone_for_element(self: &Arc<Self>) -> Arc<Self> {
        let source = match &self.source {
            InlineStyleSource::Cssom(_) => InlineStyleSource::Attribute {
                text: self.serialized().into(),
                admission: Admission::Allowed,
                previous: None,
            },
            InlineStyleSource::Attribute {
                text,
                admission,
                previous: Some(previous),
            } if previous.is_cssom_authored() => InlineStyleSource::Attribute {
                text: text.clone(),
                admission: *admission,
                previous: Some(previous.clone_for_element()),
            },
            InlineStyleSource::Attribute { .. } => return Arc::clone(self),
        };
        Arc::new(Self {
            state: RwLock::new(None),
            source,
        })
    }

    pub(super) fn replacement(self: &Arc<Self>, text: String) -> Self {
        let previous = match &self.source {
            InlineStyleSource::Cssom(_)
            | InlineStyleSource::Attribute {
                admission: Admission::Allowed,
                ..
            } => Some(self.clone()),
            InlineStyleSource::Attribute { previous, .. } => previous.clone(),
        };
        Self {
            state: RwLock::new(None),
            source: InlineStyleSource::Attribute {
                text: text.into_boxed_str(),
                admission: Admission::Pending,
                previous,
            },
        }
    }

    pub(super) fn needs_admission(&self) -> bool {
        matches!(
            self.source,
            InlineStyleSource::Attribute {
                admission: Admission::Pending,
                ..
            }
        )
    }

    pub(super) fn is_blocked(&self) -> bool {
        matches!(
            self.source,
            InlineStyleSource::Attribute {
                admission: Admission::Blocked,
                ..
            }
        )
    }

    pub(super) fn effective(&self) -> Option<&Self> {
        match &self.source {
            InlineStyleSource::Attribute {
                admission: Admission::Blocked,
                previous,
                ..
            } => previous.as_deref(),
            _ => Some(self),
        }
    }

    pub(super) fn finish_admission(self: &mut Arc<Self>, allowed: bool) -> bool {
        if !self.needs_admission() {
            return false;
        }
        // Immutable DOM snapshots and cloned nodes may share this source.
        if Arc::get_mut(self).is_none() {
            *self = Arc::new(Self {
                state: RwLock::new(None),
                source: self.source.clone(),
            });
        }
        let InlineStyleSource::Attribute {
            admission,
            previous,
            ..
        } = &mut Arc::get_mut(self).unwrap().source
        else {
            unreachable!()
        };
        *admission = if allowed {
            *previous = None;
            Admission::Allowed
        } else {
            Admission::Blocked
        };
        true
    }

    pub(super) fn read(&self) -> Option<MappedRwLockReadGuard<'_, CssInlineStyleDeclarationState>> {
        RwLockReadGuard::try_map(self.state.read(), Option::as_deref).ok()
    }

    /// Inspect specified declarations without serializing CSSOM-authored styles.
    /// A detached read must not publish a parse with a synthetic document URL.
    pub fn with_detached_declarations<R>(
        &self,
        inspect: impl FnOnce(&moli_css_parse::CssDeclarationBlock) -> R,
    ) -> R {
        if let Some(state) = self.read() {
            return inspect(&state.block);
        }
        ensure_stylo_browser_compat_prefs();
        inspect(&moli_css_parse::parse_declaration_block(self.serialized()))
    }

    pub fn read_in_document(
        &self,
        document: NativeNodeId,
        quirks_mode: QuirksMode,
        base_url: impl FnOnce() -> url::Url,
    ) -> MappedRwLockReadGuard<'_, CssInlineStyleDeclarationState> {
        let state = self.state.read();
        if state
            .as_ref()
            .and_then(|state| state.parse_context.as_ref())
            .is_some_and(|context| {
                context.document == document && context.quirks_mode == quirks_mode
            })
        {
            return RwLockReadGuard::map(state, |state| state.as_deref().unwrap());
        }
        drop(state);
        let mut state = self.state.write();
        self.ensure_context(
            state.get_or_insert_with(Default::default),
            document,
            base_url(),
            quirks_mode,
        );
        RwLockReadGuard::map(RwLockWriteGuard::downgrade(state), |state| {
            state.as_deref().unwrap()
        })
    }

    pub fn publish(
        &self,
        document: NativeNodeId,
        base: &url::Url,
        quirks_mode: QuirksMode,
    ) -> style::servo_arc::Arc<
        style::shared_lock::Locked<style::properties::PropertyDeclarationBlock>,
    > {
        let mut state = self.state.write();
        let state = state.get_or_insert_with(Default::default);
        if !state
            .parse_context
            .as_ref()
            .is_some_and(|context| context.matches(document, base, quirks_mode))
        {
            self.ensure_context(state, document, base.clone(), quirks_mode);
        }
        state.block.publish()
    }

    fn ensure_context(
        &self,
        state: &mut CssInlineStyleDeclarationState,
        document: NativeNodeId,
        base_url: url::Url,
        quirks_mode: QuirksMode,
    ) {
        let context = InlineStyleParseContext {
            document,
            url_data: UrlExtraData::from(base_url),
            quirks_mode,
        };
        ensure_stylo_browser_compat_prefs();
        let parser = style_context(&context.url_data, quirks_mode);
        if self.is_cssom_authored() {
            if state.parse_context.is_some() {
                let block = std::mem::take(&mut state.block);
                state.block = moli_css_parse::CssDeclarationBlock::new(block.into_inner());
            }
        } else {
            state.block = moli_css_parse::CssDeclarationBlock::parse(self.serialized(), &parser);
        }
        state.parse_context = Some(context);
    }

    pub(super) fn edit(
        &mut self,
        mutate: impl FnOnce(&mut CssInlineStyleDeclarationState) -> bool,
    ) -> bool {
        let state = self.state.get_mut().get_or_insert_with(Default::default);
        if !mutate(state) {
            return false;
        }
        self.source = InlineStyleSource::Cssom(OnceLock::new());
        true
    }

    /// Whether the serialized style text is already available.
    pub fn is_serialized(&self) -> bool {
        match &self.source {
            InlineStyleSource::Attribute { .. } => true,
            InlineStyleSource::Cssom(text) => text.get().is_some(),
        }
    }
}

impl fmt::Debug for CssomStyleAttribute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CssomStyleAttribute")
            .finish_non_exhaustive()
    }
}

impl CssomStyleAttribute {
    pub(super) fn serialized(&self) -> &str {
        let text = match &self.source {
            InlineStyleSource::Attribute { text, .. } => return text,
            InlineStyleSource::Cssom(text) => text,
        };
        text.get_or_init(|| {
            self.read()
                .expect("CSSOM-authored style")
                .css_text()
                .into_boxed_str()
        })
    }
}

#[derive(Clone)]
pub struct InlineStyleParseContext {
    pub document: NativeNodeId,
    pub url_data: style::stylesheets::UrlExtraData,
    pub quirks_mode: style::context::QuirksMode,
}

impl InlineStyleParseContext {
    pub fn matches(
        &self,
        document: NativeNodeId,
        base: &url::Url,
        quirks_mode: style::context::QuirksMode,
    ) -> bool {
        self.document == document
            && self.url_data.0.as_ref() == base
            && self.quirks_mode == quirks_mode
    }
}

impl CssInlineStyleDeclarationState {
    pub fn css_text(&self) -> String {
        self.block.css_text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_css_parse::{CssDeclarationBlock, CssSetResult, ParsedCssomProperty};
    use style::moli_declaration_block::with_detached_style_context;

    #[test]
    fn admission_is_local_to_the_written_source_and_retains_only_the_last_accepted_value() {
        let mut style = Arc::new(CssomStyleAttribute::from_attribute_text("color:red".into()));
        let mut snapshot = style.clone();
        assert!(style.finish_admission(true));
        assert!(snapshot.needs_admission());
        assert!(snapshot.finish_admission(false));
        assert!(snapshot.effective().is_none());
        assert!(!style.finish_admission(false));
        let accepted = Arc::downgrade(&style);

        for text in ["color:green", "color:blue"] {
            let previous = Arc::downgrade(&style);
            style = Arc::new(style.replacement(text.into()));
            assert!(style.finish_admission(false));
            assert_eq!(style.serialized(), text);
            assert_eq!(style.effective().unwrap().serialized(), "color:red");
            if !previous.ptr_eq(&accepted) {
                assert!(previous.upgrade().is_none());
            }
        }
        style = Arc::new(style.replacement("color:purple".into()));
        assert!(style.finish_admission(true));
        assert_eq!(style.effective().unwrap().serialized(), "color:purple");
        assert!(accepted.upgrade().is_none());
        assert!(snapshot.effective().is_none());
    }

    #[test]
    fn detached_reads_preserve_source_and_defer_document_parsing() {
        let source =
            r#"color: red; content: "a;b"; background-image: url("data:image/svg+xml;a=b");"#;
        let attribute = CssomStyleAttribute::from_attribute_text(source.into());
        attribute.with_detached_declarations(|block| {
            assert_eq!(block.len(), 3);
            assert_eq!(block.property_value("content").as_deref(), Some(r#""a;b""#));
            assert_eq!(
                block.property_value("background-image").as_deref(),
                Some(r#"url("data:image/svg+xml;a=b")"#)
            );
        });
        assert!(attribute.read().is_none());
        assert_eq!(attribute.serialized(), source);
    }

    #[test]
    fn cssom_style_serializes_only_the_winning_declarations_after_an_edit() {
        ensure_stylo_browser_compat_prefs();
        let block = with_detached_style_context(|context| {
            CssDeclarationBlock::parse_css_text(
                "padding-left: 10px !important; padding-left: 20px; broken { color: red; } width: 10px;",
                context,
            )
        });
        let mut attribute = CssomStyleAttribute::new(CssInlineStyleDeclarationState {
            block,
            parse_context: None,
        });
        attribute.with_detached_declarations(|block| {
            assert_eq!(block.len(), 1);
            assert!(block.property_priority("padding-left"));
            assert_eq!(
                block.property_value("padding-left").as_deref(),
                Some("10px")
            );
        });
        assert!(!attribute.is_serialized());
        assert_eq!(attribute.serialized(), "padding-left: 10px !important;");
        let parsed = with_detached_style_context(|context| {
            ParsedCssomProperty::parse("padding-left", "0", false, context).unwrap()
        });
        assert!(attribute.edit(|state| {
            state.block.set_parsed_property(parsed) == CssSetResult::ModifiedExisting
        }));
        assert!(!attribute.is_serialized());
        assert_eq!(attribute.serialized(), "padding-left: 0px;");
    }
}
