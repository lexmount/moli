use super::*;
use moli_css_parse::{
    CssFontFaceRuleView, CssFontFeatureValueEntryView, CssFontFeatureValuesRuleView,
    CssImportRuleView, CssMarginRuleView, CssNamespaceRuleView, CssPropertyRuleView,
};

impl StylesheetRuleWrapperBinding {
    pub(crate) fn font_face_view(&self) -> Option<CssFontFaceRuleView> {
        let NativeStylesheetRule::Css(CssRule::FontFace(rule)) = &self.rule else {
            return None;
        };
        let guard = self.shared_lock.read();
        let rule = rule.read_with(&guard);
        Some(CssFontFaceRuleView {
            css_text: rule.to_css_string(&guard),
            style_text: rule.style_css_text(),
        })
    }

    pub(crate) fn margin_view(&self) -> Option<CssMarginRuleView> {
        let NativeStylesheetRule::Css(CssRule::Margin(rule)) = &self.rule else {
            return None;
        };
        let guard = self.shared_lock.read();
        Some(CssMarginRuleView {
            css_text: rule.to_css_string(&guard),
            name: rule.name().to_owned(),
            style_text: serialize_declaration_block(&rule.block, &guard),
        })
    }

    pub(crate) fn namespace_view(&self) -> Option<CssNamespaceRuleView> {
        let NativeStylesheetRule::Css(CssRule::Namespace(rule)) = &self.rule else {
            return None;
        };
        let guard = self.shared_lock.read();
        Some(CssNamespaceRuleView {
            css_text: rule.to_css_string(&guard),
            prefix: rule
                .prefix
                .as_ref()
                .map(|prefix| prefix.0.to_string())
                .unwrap_or_default(),
            namespace_uri: rule.url.to_string(),
        })
    }

    pub(crate) fn import_view(&self) -> Option<CssImportRuleView> {
        use style::stylesheets::import_rule::ImportLayer;
        let NativeStylesheetRule::Css(CssRule::Import(rule)) = &self.rule else {
            return None;
        };
        let guard = self.shared_lock.read();
        let rule = rule.read_with(&guard);
        let layer_name = match &rule.layer {
            ImportLayer::None => None,
            ImportLayer::Anonymous => Some(String::new()),
            ImportLayer::Named(name) => Some(name.to_css_string()),
        };
        let supports_text = rule
            .supports
            .as_ref()
            .map(|supports| supports.condition.to_css_string());
        let mut conditions = Vec::new();
        if layer_name.is_some() {
            conditions.push(rule.layer.to_css_string());
        }
        if let Some(supports) = &supports_text {
            conditions.push(format!("supports({supports})"));
        }
        let condition_prefix = conditions.join(" ");
        let media_text = rule
            .stylesheet
            .media(&guard)
            .filter(|media| !media.is_empty())
            .map(ToCss::to_css_string)
            .unwrap_or_default();
        if !media_text.is_empty() {
            conditions.push(media_text.clone());
        }
        Some(CssImportRuleView {
            css_text: rule.to_css_string(&guard),
            href: rule.url.as_specified_str().to_owned(),
            condition_text: conditions.join(" "),
            condition_prefix,
            media_text,
            layer_name,
            supports_text,
        })
    }

    pub(crate) fn property_view(&self) -> Option<CssPropertyRuleView> {
        let NativeStylesheetRule::Css(CssRule::Property(rule)) = &self.rule else {
            return None;
        };
        let syntax = rule
            .descriptors
            .syntax
            .as_ref()
            .map(|syntax| {
                syntax
                    .specified_string()
                    .map(str::to_owned)
                    .unwrap_or_else(|| syntax.to_css_string())
            })
            .filter(|syntax| !syntax.is_empty())?;
        let guard = self.shared_lock.read();
        Some(CssPropertyRuleView {
            css_text: rule.to_css_string(&guard),
            name: format!("--{}", rule.name.0),
            syntax,
            inherits: rule.descriptors.inherits(),
            initial_value: rule
                .descriptors
                .initial_value
                .as_ref()
                .map(|value| value.css_text().trim().to_owned()),
        })
    }

    pub(crate) fn font_feature_values_view(&self) -> Option<CssFontFeatureValuesRuleView> {
        let NativeStylesheetRule::Css(CssRule::FontFeatureValues(rule)) = &self.rule else {
            return None;
        };
        let single = |value: &SingleValue| vec![value.0];
        let guard = self.shared_lock.read();
        Some(CssFontFeatureValuesRuleView {
            css_text: rule.to_css_string(&guard),
            font_family: rule.family_names.to_css_string(),
            annotation: font_feature_entries(&rule.annotation, single),
            ornaments: font_feature_entries(&rule.ornaments, single),
            stylistic: font_feature_entries(&rule.stylistic, single),
            swash: font_feature_entries(&rule.swash, single),
            styleset: font_feature_entries(&rule.styleset, |value| value.0.clone()),
            character_variant: font_feature_entries(&rule.character_variant, |value| {
                std::iter::once(value.0).chain(value.1).collect()
            }),
        })
    }
}

fn font_feature_entries<T>(
    entries: &[FFVDeclaration<T>],
    values: impl Fn(&T) -> Vec<u32>,
) -> Vec<CssFontFeatureValueEntryView> {
    entries
        .iter()
        .map(|entry| CssFontFeatureValueEntryView {
            name: entry.name.to_string(),
            values: values(&entry.value),
        })
        .collect()
}
