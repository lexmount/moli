fn is_html_space(value: char) -> bool {
    matches!(value, '\t' | '\n' | '\x0C' | '\r' | ' ')
}

pub fn system_language_tokens(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(',')
        .map(|token| token.trim_matches(is_html_space))
}

pub fn required_extension_tokens(value: &str) -> impl Iterator<Item = &str> {
    value.split(is_html_space).filter(|token| !token.is_empty())
}
