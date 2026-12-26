use super::*;

impl StylesheetRuleWrapperBinding {
    pub(crate) fn with_font_face<R>(&self, read: impl FnOnce(&FontFaceRule) -> R) -> Option<R> {
        let NativeStylesheetRule::Css(CssRule::FontFace(rule)) = &self.rule else {
            return None;
        };
        Some(read(rule.read_with(&self.shared_lock.read())))
    }

    pub(crate) fn margin_name(&self) -> Option<String> {
        let NativeStylesheetRule::Css(CssRule::Margin(rule)) = &self.rule else {
            return None;
        };
        Some(rule.name().to_owned())
    }

    pub(crate) fn namespace_rule(&self) -> Option<&style::stylesheets::NamespaceRule> {
        let NativeStylesheetRule::Css(CssRule::Namespace(rule)) = &self.rule else {
            return None;
        };
        Some(rule)
    }

    pub(crate) fn with_import<R>(&self, read: impl FnOnce(&ImportRule) -> R) -> Option<R> {
        let NativeStylesheetRule::Css(CssRule::Import(rule)) = &self.rule else {
            return None;
        };
        Some(read(rule.read_with(&self.shared_lock.read())))
    }

    pub(crate) fn property_rule(&self) -> Option<&style::stylesheets::PropertyRule> {
        let NativeStylesheetRule::Css(CssRule::Property(rule)) = &self.rule else {
            return None;
        };
        Some(rule)
    }

    pub(crate) fn font_feature_values_rule(&self) -> Option<&ServoArc<FontFeatureValuesRule>> {
        let NativeStylesheetRule::Css(CssRule::FontFeatureValues(rule)) = &self.rule else {
            return None;
        };
        Some(rule)
    }
}
