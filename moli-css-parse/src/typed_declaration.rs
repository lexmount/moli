//! Declaration-owned numeric values that CSSOM serialization cannot preserve.

use std::sync::Arc;

use style::{
    moli_declaration_block::CssDeclarationBlock as NativeBlock,
    properties::{PropertyDeclaration, PropertyDeclarationBlock, PropertyId},
};

use crate::CssDeclarationBlock;

#[derive(Clone, Debug, PartialEq)]
pub struct CssDeclaredUnitValue {
    pub value: f64,
    pub unit: String,
}

/// The operators exposed by CSSMathValue, in their native binding order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssMathOperator {
    Sum,
    Product,
    Negate,
    Invert,
    Min,
    Max,
    Clamp,
}

impl CssMathOperator {
    pub fn name(self) -> &'static str {
        match self {
            Self::Sum => "sum",
            Self::Product => "product",
            Self::Negate => "negate",
            Self::Invert => "invert",
            Self::Min => "min",
            Self::Max => "max",
            Self::Clamp => "clamp",
        }
    }

    pub fn arity(self) -> Option<usize> {
        match self {
            Self::Negate | Self::Invert => Some(1),
            Self::Clamp => Some(3),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CssDeclaredMathNode {
    Unit(CssDeclaredUnitValue),
    Math(CssMathOperator, Vec<usize>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum CssDeclaredNumericValue {
    Unit(CssDeclaredUnitValue),
    /// Index 0 is the root. A flat graph avoids recursive cloning and drops.
    Math(Arc<[CssDeclaredMathNode]>),
}

/// Values supplied as Typed OM objects, indexed by declaration iteration.
/// Missing entries use the native declaration's regular projection.
pub type CssDeclaredNumericValues = Vec<Option<CssDeclaredNumericValue>>;

impl CssDeclarationBlock {
    pub fn has_typed_numeric_values(&self) -> bool {
        !self.typed_numeric.is_empty()
    }

    /// Restore specified easing nodes after CSSOM has expanded step keywords.
    /// These declarations have no URL context; other values keep the parser's
    /// owning stylesheet context.
    pub fn restore_easing_declarations(&self, block: &mut PropertyDeclarationBlock) {
        self.with_declarations(|source| {
            for (declaration, importance) in source.declaration_importance_iter() {
                if matches!(
                    declaration,
                    PropertyDeclaration::AnimationTimingFunction(..)
                        | PropertyDeclaration::TransitionTimingFunction(..)
                ) {
                    block.push(declaration.clone(), importance);
                }
            }
        });
    }

    pub fn typed_numeric_values(&self, name: &str) -> Option<&CssDeclaredNumericValues> {
        if self.typed_numeric.is_empty() {
            return None;
        }
        let key = typed_numeric_property_key(name)?;
        self.typed_numeric.get(key)
    }

    /// Read the declaration's easing AST before CSSOM serialization expands
    /// step keywords, including in mixed lists containing opaque functions.
    pub fn typed_easing_values(&self, name: &str) -> Option<Vec<crate::TypedEasingValue>> {
        if !matches!(
            name,
            "animation-timing-function" | "transition-timing-function"
        ) {
            return None;
        }
        self.with_declarations(|block| crate::typed_om::easings::from_block(block, name))
    }

    /// Attach already-validated values without changing the native declaration.
    pub fn retain_typed_numeric_values(
        &mut self,
        name: &str,
        values: CssDeclaredNumericValues,
    ) -> bool {
        if values.iter().all(Option::is_none)
            || values.iter().flatten().any(|value| {
                matches!(value, CssDeclaredNumericValue::Unit(unit) if !unit.value.is_finite())
            })
            || !self.property_is_declared(name)
        {
            return false;
        }
        let Some(key) = typed_numeric_property_key(name) else {
            return false;
        };
        self.typed_numeric.insert(key, values);
        true
    }

    /// Compatibility declarations sometimes rebuild the native block. Carry
    /// over only values whose declaration survived, excluding the property the
    /// caller actually wrote (even if its serialization did not change).
    pub fn retain_unaffected_typed_numeric_values(
        &mut self,
        previous: &Self,
        changed_property: &str,
    ) {
        if previous.typed_numeric.is_empty() {
            return;
        }
        let affected =
            NativeBlock::affected_names_for_property(changed_property).unwrap_or_default();
        for (&name, value) in &previous.typed_numeric {
            if name != changed_property
                && !typed_numeric_is_affected(name, &affected)
                && self.property_is_declared(name)
                && self.property_value(name) == previous.property_value(name)
            {
                self.typed_numeric.insert(name, value.clone());
            }
        }
    }

    /// A compatibility declaration stored alongside this block can override
    /// its longhands without replacing the block itself.
    pub fn invalidate_typed_numeric_values_for_property(&mut self, name: &str) -> bool {
        let before = self.typed_numeric.len();
        if before != 0
            && let Some(affected) = NativeBlock::affected_names_for_property(name)
        {
            self.forget_typed_numeric_values(&affected);
        }
        self.typed_numeric.len() != before
    }

    pub(crate) fn forget_typed_numeric_values(&mut self, affected: &[String]) {
        if self.typed_numeric.is_empty() {
            return;
        }
        self.typed_numeric
            .retain(|name, _| !typed_numeric_is_affected(name, affected));
    }
}

fn typed_numeric_property_key(name: &str) -> Option<&'static str> {
    let property = PropertyId::parse_enabled_for_all_content(name).ok()?;
    property
        .longhand_id()
        .map(|id| id.name())
        .or_else(|| property.as_shorthand().ok().map(|id| id.name()))
}

fn typed_numeric_is_affected(name: &str, affected: &[String]) -> bool {
    affected.iter().any(|affected| affected == name)
        || PropertyId::parse_enabled_for_all_content(name)
            .ok()
            .and_then(|id| id.as_shorthand().ok())
            .is_some_and(|id| {
                id.longhands()
                    .any(|longhand| affected.iter().any(|name| name == longhand.name()))
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CssSetResult, parse_declaration_block};

    fn retain_unit(
        block: &mut CssDeclarationBlock,
        name: &str,
        unit: CssDeclaredUnitValue,
    ) -> bool {
        block.retain_typed_numeric_values(name, vec![Some(CssDeclaredNumericValue::Unit(unit))])
    }

    fn typed_unit<'a>(
        block: &'a CssDeclarationBlock,
        name: &str,
    ) -> Option<&'a CssDeclaredUnitValue> {
        let [Some(CssDeclaredNumericValue::Unit(unit))] =
            block.typed_numeric_values(name)?.as_slice()
        else {
            return None;
        };
        Some(unit)
    }

    #[test]
    fn selecting_declarations_preserves_pending_values_and_typed_numeric() {
        let mut block = parse_declaration_block(
            "border: var(--edge) !important; color: blue; opacity: 0.25; --empty: ;",
        );
        retain_unit(
            &mut block,
            "opacity",
            CssDeclaredUnitValue {
                value: 25.0,
                unit: "percent".to_owned(),
            },
        );
        let names = block
            .entries()
            .into_iter()
            .filter(|entry| entry.name != "color")
            .map(|entry| entry.name)
            .collect::<Vec<_>>();
        let selected = block
            .select_properties(names.iter().map(String::as_str))
            .expect("declared longhands and custom properties can be selected");
        assert_eq!(
            selected.property_value("border").as_deref(),
            Some("var(--edge)")
        );
        assert_eq!(selected.property_value("border-color").as_deref(), Some(""));
        assert!(selected.property_priority("border"));
        assert!(selected.property_has_unparsed_value("border"));
        assert!(selected.property_has_unparsed_value("border-top-color"));
        assert!(!selected.property_has_unparsed_value("opacity"));
        assert!(!selected.property_is_declared("color"));
        assert!(selected.property_is_declared("--empty"));
        assert_eq!(
            typed_unit(&selected, "opacity"),
            typed_unit(&block, "opacity")
        );
        assert!(
            selected
                .css_text()
                .contains("border: var(--edge) !important;")
        );
        assert!(block.property_is_declared("color"));
        assert!(block.select_properties(["border"]).is_none());
        assert!(block.select_properties(["outline-width"]).is_none());
    }

    #[test]
    fn font_shorthand_remains_usable_without_optional_size_adjust_support() {
        assert!(!crate::stylo_style_rule_property_name_is_enabled(
            "font-size-adjust"
        ));
        let mut block = parse_declaration_block("font: 16px serif");
        assert_eq!(block.property_value("font").as_deref(), Some("16px serif"));
        assert_ne!(
            block.set_property("font", "12px sans-serif", false),
            CssSetResult::ParseError
        );
        assert_eq!(
            block.property_value("font").as_deref(),
            Some("12px sans-serif")
        );
    }

    #[test]
    fn typed_numbers_follow_native_declaration_mutations() {
        let mut block = parse_declaration_block("opacity: 25%; margin-left: 1px");
        let percent = CssDeclaredUnitValue {
            value: 25.0,
            unit: "percent".into(),
        };
        assert!(retain_unit(&mut block, "opacity", percent.clone()));
        assert!(retain_unit(
            &mut block,
            "margin-left",
            CssDeclaredUnitValue {
                value: 1.1234567891234567,
                unit: "px".into(),
            }
        ));
        let snapshot = block.clone();
        assert_eq!(block.property_value("opacity").as_deref(), Some("0.25"));
        block.set_property("color", "red", false);
        assert_eq!(typed_unit(&block, "opacity"), Some(&percent));
        assert_eq!(
            block.set_property("opacity", "invalid", false),
            CssSetResult::ParseError
        );
        assert_eq!(typed_unit(&block, "opacity"), Some(&percent));
        block.set_property("margin", "2px", false);
        assert!(typed_unit(&block, "margin-left").is_none());
        assert_eq!(typed_unit(&block, "opacity"), Some(&percent));
        block.set_property("opacity", "0.25", false);
        assert!(typed_unit(&block, "opacity").is_none());
        assert_eq!(typed_unit(&snapshot, "opacity"), Some(&percent));
        assert!(retain_unit(&mut block, "opacity", percent));
        block.remove_property("all");
        assert!(block.typed_numeric.is_empty());
        assert!(!retain_unit(
            &mut block,
            "opacity",
            CssDeclaredUnitValue {
                value: 1.0,
                unit: "number".into(),
            }
        ));
    }

    #[test]
    fn typed_shorthand_units_follow_all_owned_longhand_mutations() {
        let unit = CssDeclaredUnitValue {
            value: 0.0,
            unit: "px".into(),
        };
        for (property, value) in [
            ("alignment-baseline", "middle"),
            ("baseline-shift", "2px"),
            ("baseline-source", "first"),
        ] {
            let mut block = parse_declaration_block("vertical-align: 0px; color: red");
            assert!(retain_unit(&mut block, "vertical-align", unit.clone()));
            block.set_property("color", "blue", false);
            assert_eq!(typed_unit(&block, "vertical-align"), Some(&unit));
            assert_ne!(
                block.set_property(property, value, false),
                CssSetResult::ParseError
            );
            assert!(typed_unit(&block, "vertical-align").is_none());
            block = parse_declaration_block("vertical-align: 0px; color: red");
            assert!(retain_unit(&mut block, "vertical-align", unit.clone()));
            // A rebuild starts without the previous declaration-owned units.
            let mut rebuilt = parse_declaration_block(&block.css_text());
            rebuilt.retain_unaffected_typed_numeric_values(&block, property);
            assert!(typed_unit(&rebuilt, "vertical-align").is_none());
        }
    }
}
