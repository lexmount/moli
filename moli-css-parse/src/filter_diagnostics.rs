//! Diagnostics for URL filters rejected by Stylo's Servo parser before paint.

use cssparser::{Parser, SourceLocation, Token};
use style::{
    error_reporting::{ContextualParseError, ParseErrorReporter},
    stylesheets::UrlExtraData,
};

struct FilterParseDiagnostics<F>(F);

/// Only opt in to Stylo's declaration error reporting when warnings are visible.
/// Rejected URL filters never reach computed values or paint projection.
pub fn filter_parse_reporter() -> Option<&'static dyn ParseErrorReporter> {
    static REPORTER: FilterParseDiagnostics<fn(&'static str, &str)> =
        FilterParseDiagnostics(|code, name| {
            tracing::warn!(target: "moli_paint", code,
                "Stylo rejected URL-referenced {name}, ignoring the declaration");
        });
    tracing::enabled!(target: "moli_paint", tracing::Level::WARN)
        .then_some(&REPORTER as &dyn ParseErrorReporter)
}

impl<F: Fn(&'static str, &str)> ParseErrorReporter for FilterParseDiagnostics<F> {
    fn report_error(
        &self,
        _url: &UrlExtraData,
        _location: SourceLocation,
        error: ContextualParseError<'_>,
    ) {
        let ContextualParseError::UnsupportedPropertyDeclaration(declaration, ..) = error else {
            return;
        };
        let mut parser = Parser::new(declaration);
        let Ok(name) = parser.expect_ident_cloned() else {
            return;
        };
        let code = if name.eq_ignore_ascii_case("backdrop-filter")
            || name.eq_ignore_ascii_case("-webkit-backdrop-filter")
        {
            "backdrop-filter-url-reference-unsupported"
        } else if name.eq_ignore_ascii_case("filter") || name.eq_ignore_ascii_case("-webkit-filter")
        {
            "filter-url-reference-unsupported"
        } else {
            return;
        };
        if parser.expect_colon().is_err() {
            return;
        }
        while let Ok(token) = parser.next() {
            let url = match token {
                Token::UnquotedUrl(_) => true,
                Token::Function(name) => name.eq_ignore_ascii_case("url"),
                _ => false,
            };
            if url {
                (self.0)(code, &name);
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use style::{context::QuirksMode, properties::parse_style_attribute, stylesheets::CssRuleType};

    #[test]
    fn rejected_url_filters_emit_diagnostics_at_the_real_parse_boundary() {
        crate::ensure_stylo_browser_compat_prefs();
        let diagnostics = RefCell::new(Vec::new());
        let reporter = FilterParseDiagnostics(|code, _: &str| diagnostics.borrow_mut().push(code));
        let url = UrlExtraData::from(url::Url::parse("https://example.com/").unwrap());
        for (declaration, expected) in [
            (
                "backdrop-filter: blur(3px) url(#f) saturate(2)",
                Some("backdrop-filter-url-reference-unsupported"),
            ),
            (
                "backdrop-filter: URL(\"#f\")",
                Some("backdrop-filter-url-reference-unsupported"),
            ),
            ("filter: url(#f)", Some("filter-url-reference-unsupported")),
            ("backdrop-filter: blur(3px) drop-shadow(1px 1px red)", None),
            ("backdrop-filter: unknown(\"url(#f)\")", None),
            ("background-image: url(test.png)", None),
        ] {
            diagnostics.borrow_mut().clear();
            parse_style_attribute(
                declaration,
                &url,
                Some(&reporter),
                QuirksMode::NoQuirks,
                CssRuleType::Style,
            );
            let diagnostics = diagnostics.borrow();
            assert_eq!(diagnostics.first().copied(), expected, "{declaration}");
            assert_eq!(diagnostics.len(), usize::from(expected.is_some()));
        }
    }
}
