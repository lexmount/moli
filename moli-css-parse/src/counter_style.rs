use cssparser::Parser;
use style::{
    counter_style::{CounterStyleRule, DescriptorId, parse_counter_style_name_definition},
    parser::ParserContext,
};
use style_traits::{CssStringWriter, ToCss};

#[derive(Clone, Copy, Debug)]
pub enum CssCounterStyleProperty {
    Name,
    Descriptor(DescriptorId),
}

impl CssCounterStyleProperty {
    pub fn read(self, rule: &CounterStyleRule) -> String {
        match self {
            Self::Name => rule.name().to_css_string(),
            Self::Descriptor(id) => {
                let mut value = CssStringWriter::new();
                rule.descriptors()
                    .get(id, &mut value)
                    .expect("serializing a counter style descriptor into a string must not fail");
                value
            }
        }
    }

    /// The native setters enforce the descriptor grammar and the constraints
    /// of the rule's existing system before mutating it.
    pub fn set(self, rule: &mut CounterStyleRule, context: &ParserContext, value: &str) -> bool {
        let mut input = Parser::new(value);
        match self {
            Self::Name => {
                // Match Chromium's setter by parsing the counter-style prelude.
                // The CSSOM invalid-name WPT expects inputs such as "123" to be ignored.
                let Ok(name) = input.parse_entirely(parse_counter_style_name_definition) else {
                    return false;
                };
                if rule.name() == &name {
                    return false;
                }
                rule.set_name(name);
                true
            }
            Self::Descriptor(id) => rule
                .set_descriptor(id, context, &mut input)
                .unwrap_or(false),
        }
    }
}
