//! Normalize authored frames before grouping them into property tracks. Values
//! remain specified CSS, so em/var()/currentColor still resolve at sample time.
use super::Easing;
use moli_animation::KeyframeValue;
use std::rc::Rc;
use style::{
    context::QuirksMode,
    properties::{
        Importance, OwnedPropertyDeclarationId, PropertyDeclaration, PropertyDeclarationBlock,
        PropertyId, SourcePropertyDeclaration, parse_one_declaration_into,
    },
    stylesheets::{CssRuleType, Origin, UrlExtraData},
};
use style_traits::ParsingMode;

#[derive(Clone, Debug)]
pub(crate) struct SpecifiedKeyframes {
    pub(crate) property: OwnedPropertyDeclarationId,
    pub(crate) values: Vec<KeyframeValue<PropertyDeclaration, Rc<Easing>>>,
}

pub(crate) struct SpecifiedSample {
    pub(crate) property: OwnedPropertyDeclarationId,
    pub(crate) from: Option<PropertyDeclaration>,
    pub(crate) to: Option<PropertyDeclaration>,
    pub(crate) progress: f64,
}

// Retain pending shorthand substitutions as parsed declarations. Their CSSOM
// longhand serialization is empty and cannot serve as an internal value.
pub(crate) struct KeyframeDeclarations(Vec<PropertyDeclaration>);

impl KeyframeDeclarations {
    pub(crate) fn from_native(declarations: Vec<PropertyDeclaration>) -> Self {
        Self(declarations)
    }

    pub(crate) fn from_script(
        mut properties: Vec<(String, String)>,
        base_url: Option<&url::Url>,
    ) -> Self {
        use std::cmp::Reverse;
        // JS keyframes give longhands precedence over shorthands, independent
        // of object enumeration order. CSS declarations keep their own order.
        properties.sort_by_cached_key(|(name, _)| {
            let count = PropertyId::parse_enabled_for_all_content(name)
                .ok()
                .and_then(|id| id.as_shorthand().ok())
                .map_or(0, |id| id.longhands().count());
            (Reverse(count), name.clone())
        });
        Self::parse(properties, base_url)
    }

    fn parse(properties: Vec<(String, String)>, base_url: Option<&url::Url>) -> Self {
        let url_data = UrlExtraData::from(
            base_url
                .cloned()
                .unwrap_or_else(|| url::Url::parse("about:blank").unwrap()),
        );
        let mut block = PropertyDeclarationBlock::new();
        let mut declarations = SourcePropertyDeclaration::default();
        for (name, value) in properties {
            let Ok(property) = PropertyId::parse_enabled_for_all_content(&name) else {
                continue;
            };
            if parse_one_declaration_into(
                &mut declarations,
                property,
                &value,
                Origin::Author,
                &url_data,
                None,
                ParsingMode::DEFAULT,
                QuirksMode::NoQuirks,
                CssRuleType::Style,
            )
            .is_ok()
            {
                block.extend(declarations.drain(), Importance::Normal);
            } else {
                declarations.clear();
            }
        }
        Self(
            block
                .declaration_importance_iter()
                .filter(|(declaration, _)| declaration.id().is_animatable())
                .map(|(declaration, _)| declaration.clone())
                .collect(),
        )
    }
}

impl IntoIterator for KeyframeDeclarations {
    type Item = PropertyDeclaration;
    type IntoIter = std::vec::IntoIter<Self::Item>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

#[derive(Default)]
pub(crate) struct KeyframeTrackBuilder(Vec<SpecifiedKeyframes>);
impl KeyframeTrackBuilder {
    pub(crate) fn push_frame(
        &mut self,
        offset: f64,
        easing: Option<Rc<Easing>>,
        declarations: KeyframeDeclarations,
    ) {
        for value in declarations {
            let property = value.id().to_owned();
            let index = self
                .0
                .iter()
                .position(|track| track.property == property)
                .unwrap_or_else(|| {
                    self.0.push(SpecifiedKeyframes {
                        property,
                        values: Vec::new(),
                    });
                    self.0.len() - 1
                });
            self.0[index].values.push(KeyframeValue {
                offset,
                value: Some(value),
                easing: easing.clone(),
            });
        }
    }

    pub(crate) fn finish(mut self) -> Vec<SpecifiedKeyframes> {
        for property in &mut self.0 {
            // Stable sorting preserves distinct authored frames at equal offsets.
            property
                .values
                .sort_by(|a, b| a.offset.total_cmp(&b.offset));
        }
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn declarations(css: bool, entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        let entries = entries
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        (if css {
            KeyframeDeclarations::parse(entries, None)
        } else {
            KeyframeDeclarations::from_script(entries, None)
        })
        .into_iter()
        .map(|declaration| {
            let mut css = String::new();
            let _ = declaration.to_css(&mut css);
            (declaration.id().name().into_owned(), css)
        })
        .collect()
    }

    #[test]
    fn script_longhands_win_in_both_property_orders_while_css_keeps_declaration_order() {
        let entries = [("margin-left", "20px"), ("margin", "0px")];
        assert_eq!(declarations(false, &entries)["margin-left"], "20px");
        assert_eq!(
            declarations(false, &[entries[1], entries[0]])["margin-left"],
            "20px"
        );
        assert_eq!(declarations(true, &entries)["margin-left"], "0px");
        assert_eq!(
            declarations(true, &[entries[1], entries[0]])["margin-left"],
            "20px"
        );
    }

    #[test]
    fn invalid_values_do_not_create_keyframes_or_erase_the_remaining_interval() {
        let mut tracks = KeyframeTrackBuilder::default();
        for (offset, value) in [(0.0, "0px"), (0.5, "bogus"), (1.0, "100px")] {
            tracks.push_frame(
                offset,
                None,
                KeyframeDeclarations::from_script(vec![("width".into(), value.into())], None),
            );
        }
        let tracks = tracks.finish();
        assert_eq!(tracks.len(), 1);
        assert_eq!(
            tracks[0]
                .values
                .iter()
                .map(|v| v.offset)
                .collect::<Vec<_>>(),
            vec![0.0, 1.0]
        );
    }

    #[test]
    fn equal_offsets_preserve_authored_frame_identity() {
        let mut tracks = KeyframeTrackBuilder::default();
        for (offset, value) in [(0.0, "0"), (0.0, ".4"), (1.0, "1")] {
            tracks.push_frame(
                offset,
                None,
                KeyframeDeclarations::from_script(vec![("opacity".into(), value.into())], None),
            );
        }
        let tracks = tracks.finish();
        assert_eq!(tracks[0].values.len(), 3);
        let css = |index: usize| {
            let mut css = String::new();
            tracks[0].values[index]
                .value
                .as_ref()
                .unwrap()
                .to_css(&mut css)
                .unwrap();
            css
        };
        assert_eq!(css(0), "0");
        assert_eq!(css(1), "0.4");
    }

    #[test]
    fn normalization_retains_environment_dependent_specified_values() {
        let values = declarations(false, &[("width", "2em"), ("height", "var(--height)")]);
        assert_eq!(values["width"], "2em");
        assert_eq!(values["height"], "var(--height)");
    }

    #[test]
    fn pending_shorthand_declarations_survive_empty_cssom_serialization() {
        let values =
            KeyframeDeclarations::from_script(vec![("margin".into(), "var(--m)".into())], None);
        let declarations = values.into_iter().collect::<Vec<_>>();
        assert_eq!(declarations.len(), 4);
        for declaration in declarations {
            assert!(matches!(declaration, PropertyDeclaration::WithVariables(_)));
            let mut serialized = String::new();
            declaration.to_css(&mut serialized).unwrap();
            assert!(serialized.is_empty());
        }
    }
}
