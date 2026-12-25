use cssparser::{Delimiter, Parser, Token};

/// Preserve double precision for literal numeric items of an already parsed
/// declaration. Stylo owns the grammar, type and list boundaries. Only visit
/// the original tokens when the consumer encounters a numeric leaf.
pub struct CssNumericLiterals<'a> {
    input: Parser<'a>,
    next: usize,
}

impl<'a> CssNumericLiterals<'a> {
    pub fn new(source: &'a str) -> Self {
        Self {
            input: Parser::new(source),
            next: 0,
        }
    }

    /// Visit indices in increasing order. A compound item or a different
    /// dimension cannot replace the value computed by the property parser.
    pub fn value_for(&mut self, index: usize, unit: &str) -> Option<f64> {
        while self.next <= index && !self.input.is_exhausted() {
            let item = self.input.parse_until_after(Delimiter::Comma, literal);
            self.next += 1;
            if self.next - 1 == index {
                return item.ok()?.value_for(unit);
            }
        }
        None
    }
}

struct Literal {
    value: f64,
    unit: String,
}

impl Literal {
    fn value_for(&self, unit: &str) -> Option<f64> {
        if self.unit == unit || (self.unit == "number" && self.value == 0.) {
            return Some(self.value);
        }
        (self.unit == "percent" && unit == "number").then_some(self.value * 0.01)
    }
}

// cssparser validates the token but exposes a single-precision magnitude.
// Read the original spelling only for one literal, never serialized CSS.
fn literal(input: &mut Parser<'_>) -> Result<Literal, cssparser::ParseError<()>> {
    input.skip_whitespace();
    let start = input.position();
    let token = input.next()?.clone();
    let raw = input.slice_from(start);
    input.expect_exhausted()?;
    let (unit, numeric) = match token {
        Token::Number { .. } => ("number".to_owned(), raw),
        Token::Percentage { .. } => ("percent".to_owned(), &raw[..raw.len() - 1]),
        Token::Dimension { unit, .. } => {
            let number = raw
                .strip_suffix(unit.as_ref())
                .or_else(|| crate::number_len(raw).map(|end| &raw[..end]))
                .ok_or_else(|| cssparser::ParseError::custom(()))?;
            (unit.to_ascii_lowercase(), number)
        }
        _ => return Err(cssparser::ParseError::custom(())),
    };
    let value = numeric
        .parse::<f64>()
        .map_err(|_| cssparser::ParseError::custom(()))?;
    Ok(Literal {
        unit,
        value: value.clamp(-f64::from(f32::MAX), f64::from(f32::MAX)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_numeric_literals_follow_mixed_declaration_items_without_rounding() {
        let mut source = CssNumericLiterals::new(
            r#"max(1px, 2px), auto, 3.1415946243561px, 8% auto, .354e1p\78, 0.025%"#,
        );
        assert_eq!(source.value_for(2, "px"), Some(3.1415946243561));
        assert_eq!(source.value_for(3, "percent"), None);
        assert_eq!(source.value_for(4, "px"), Some(3.54));
        assert_eq!(source.value_for(5, "number"), Some(0.00025));
    }
}
