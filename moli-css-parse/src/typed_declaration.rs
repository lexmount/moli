//! Declaration-owned numeric values that CSSOM serialization cannot preserve.

#[derive(Clone, Debug, PartialEq)]
pub struct CssDeclaredUnitValue {
    pub value: f64,
    pub unit: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CssDeclaredNumericValue {
    Unit(CssDeclaredUnitValue),
    /// A unit that must be written as a calculation to defer range checking.
    RangeRestrictedUnit(CssDeclaredUnitValue),
    /// A declaration snapshot with full-precision numeric operands. The native
    /// block validates the property grammar and owns its CSSOM/cascade value.
    Expression(String),
}

impl CssDeclaredNumericValue {
    /// Input for a native declaration write, independent of display rounding.
    pub fn declaration_text(&self) -> String {
        match self {
            Self::Unit(unit) => unit.declaration_text(),
            Self::RangeRestrictedUnit(unit) => format!("calc({})", unit.declaration_text()),
            Self::Expression(source) => source.clone(),
        }
    }
}

impl CssDeclaredUnitValue {
    pub fn declaration_text(&self) -> String {
        let suffix = match self.unit.as_str() {
            "number" => "",
            "percent" => "%",
            unit => unit,
        };
        format!("{}{suffix}", self.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CssSetResult, parse_declaration_block};

    #[test]
    fn typed_numeric_values_follow_native_declaration_mutations() {
        let mut block = parse_declaration_block("opacity: 25%; margin-left: 1px");
        let percent = CssDeclaredNumericValue::Unit(CssDeclaredUnitValue {
            value: 25.0,
            unit: "percent".into(),
        });
        assert!(block.retain_typed_numeric_value("opacity", percent.clone()));
        assert!(block.retain_typed_numeric_value(
            "margin-left",
            CssDeclaredNumericValue::Unit(CssDeclaredUnitValue {
                value: 1.1234567891234567,
                unit: "px".into(),
            })
        ));
        block.publish();
        let snapshot = block.clone();
        assert_eq!(block.property_value("opacity").as_deref(), Some("0.25"));
        block.set_property("color", "red", false);
        assert_eq!(block.typed_numeric_value("opacity"), Some(&percent));
        assert_eq!(
            block.set_property("opacity", "invalid", false),
            CssSetResult::ParseError
        );
        assert_eq!(block.typed_numeric_value("opacity"), Some(&percent));
        block.set_property("margin", "2px", false);
        assert!(block.typed_numeric_value("margin-left").is_none());
        assert_eq!(block.typed_numeric_value("opacity"), Some(&percent));
        block.set_property("opacity", "0.25", false);
        assert!(block.typed_numeric_value("opacity").is_none());
        assert_eq!(snapshot.typed_numeric_value("opacity"), Some(&percent));
        assert!(block.retain_typed_numeric_value("opacity", percent));
        block.remove_property("all");
        assert!(block.typed_numeric_value("opacity").is_none());
        assert!(!block.retain_typed_numeric_value(
            "opacity",
            CssDeclaredNumericValue::Unit(CssDeclaredUnitValue {
                value: 1.0,
                unit: "number".into(),
            })
        ));
    }

    #[test]
    fn typed_expressions_share_declaration_snapshot_and_invalidation_rules() {
        let expression = CssDeclaredNumericValue::Expression("calc(100000.4px - 100000px)".into());
        let mut block = parse_declaration_block("margin-left: calc(100000.4px - 100000px)");
        assert!(block.retain_typed_numeric_value("margin-left", expression.clone()));
        let snapshot = block.clone();
        block.set_property("color", "red", false);
        assert_eq!(block.typed_numeric_value("margin-left"), Some(&expression));
        block.set_property("margin-left", "invalid", false);
        assert_eq!(block.typed_numeric_value("margin-left"), Some(&expression));
        let serialized = block.property_value("margin-left").unwrap();
        block.set_property("margin-left", &serialized, false);
        assert!(block.typed_numeric_value("margin-left").is_none());
        assert_eq!(
            snapshot.typed_numeric_value("margin-left"),
            Some(&expression)
        );
        assert!(block.retain_typed_numeric_value("margin-left", expression));
        block.set_property("margin", "2px", false);
        assert!(block.typed_numeric_value("margin-left").is_none());
    }
}
