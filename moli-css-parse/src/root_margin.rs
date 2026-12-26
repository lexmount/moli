use cssparser::{Parser, Token};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq)]
enum MarginSide {
    Px(f32),
    Percent(f32),
}

/// Four physical sides of an IntersectionObserver root or scroll margin.
/// Percentages remain relative until each root or clip width is known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObserverMargin([MarginSide; 4]);

impl Default for ObserverMargin {
    fn default() -> Self {
        Self([MarginSide::Px(0.0); 4])
    }
}

impl ObserverMargin {
    pub fn parse(value: &str) -> Option<Self> {
        let mut input = Parser::new(value);
        let mut parts = [MarginSide::Px(0.0); 4];
        let mut count = 0;
        while !input.is_exhausted() {
            *parts.get_mut(count)? = match input.next().ok()? {
                Token::Dimension { value, unit, .. }
                    if unit.eq_ignore_ascii_case("px") && value.is_finite() =>
                {
                    MarginSide::Px(*value)
                }
                Token::Percentage {
                    unit_value,
                    int_value,
                    ..
                } => {
                    let percent = int_value.map_or(unit_value * 100.0, |v| v as f32);
                    if !percent.is_finite() {
                        return None;
                    }
                    MarginSide::Percent(percent)
                }
                _ => return None,
            };
            count += 1;
        }
        let [top, right, bottom, _] = parts;
        Some(Self(match count {
            1 => [top; 4],
            2 => [top, right, top, right],
            3 => [top, right, bottom, right],
            _ => parts,
        }))
    }

    pub fn resolve(&self, width: f64) -> [f64; 4] {
        self.0.map(|side| match side {
            MarginSide::Px(px) => f64::from(px),
            MarginSide::Percent(percent) => f64::from(percent) / 100.0 * width,
        })
    }
}

impl fmt::Display for ObserverMargin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, side) in self.0.iter().enumerate() {
            if index != 0 {
                f.write_str(" ")?;
            }
            let (value, unit) = match *side {
                MarginSide::Px(px) => (px, "px"),
                MarginSide::Percent(percent) => (percent, "%"),
            };
            let value = if value == 0.0 { 0.0 } else { value };
            write!(f, "{value}{unit}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ObserverMargin;

    #[test]
    fn one_parsed_margin_resolves_against_each_clip_width() {
        let margin = ObserverMargin::parse("30% -0PX /* side */ -2.5%").unwrap();
        assert_eq!(margin.to_string(), "30% 0px -2.5% 0px");
        assert_eq!(margin.resolve(200.0), [60.0, 0.0, -5.0, 0.0]);
        assert_eq!(margin.resolve(80.0), [24.0, 0.0, -2.0, 0.0]);
    }

    #[test]
    fn parser_uses_cssparser_tokens() {
        for value in ["", " \r\n\t\u{c}", "/**/", "/* unclosed", " /**/ \n /**/ "] {
            assert_eq!(
                ObserverMargin::parse(value),
                Some(ObserverMargin::default()),
                "{value:?}"
            );
        }
        for (value, expected) in [
            ("10px /*comment*/ 5% 0px -2.5px", "10px 5% 0px -2.5px"),
            ("\n1PX\t2px", "1px 2px 1px 2px"),
        ] {
            assert_eq!(ObserverMargin::parse(value).unwrap().to_string(), expected);
        }
    }

    #[test]
    fn parser_rejects_non_margin_tokens() {
        for value in [
            "0",
            "+0",
            "-0",
            "0.0",
            "0e0",
            "1e-50",
            "1px 0",
            "0% 0 1px",
            "\u{a0}",
            "\u{2003}",
            "\u{b}",
            "\u{85}",
            "\u{2028}",
            "\u{2029}",
            "()",
            "[]",
            "{}",
            ")",
            "]",
            "}",
            "calc(1px)",
            "1px, 2px",
            "1em",
            "1px 2px 3px 4px 5px",
        ] {
            assert!(ObserverMargin::parse(value).is_none(), "{value:?}");
        }
    }

    #[test]
    fn components_resolve_percentages_against_root_width() {
        assert_eq!(
            ObserverMargin::parse("10px 5% 0px -2.5px")
                .unwrap()
                .resolve(200.0),
            [10.0, 10.0, 0.0, -2.5]
        );
    }
}
