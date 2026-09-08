pub mod components;
pub mod origin;
pub mod search_params;

#[cfg(test)]
mod file_url;

pub use origin::is_about_srcdoc;
#[cfg(test)]
mod hierarchical_path;
#[cfg(test)]
mod path_encoding;

pub use origin::{
    WebOrigin, is_about_blank, is_opaque_origin, is_potentially_trustworthy_url,
    origin_ascii_serialization, origin_ascii_serialization_with_about_blank_inheritance,
    origin_unicode_serialization, parsed_same_origin, same_origin, tuple_origin_url,
};

/// Compare the serialized URLs through the query, excluding any fragment.
pub fn equal_ignoring_fragment(a: &url::Url, b: &url::Url) -> bool {
    a[..url::Position::AfterQuery] == b[..url::Position::AfterQuery]
}

#[test]
fn ignoring_fragments_keeps_empty_queries_and_encoded_hashes() {
    let parse = |s| url::Url::parse(s).unwrap();
    let url = parse("https://example.org/p?q=%23");
    assert!(equal_ignoring_fragment(
        &url,
        &parse("https://example.org/p?q=%23#")
    ));
    assert!(!equal_ignoring_fragment(
        &url,
        &parse("https://example.org/p?q=#")
    ));
    assert!(!equal_ignoring_fragment(
        &parse("about:blank?"),
        &parse("about:blank#")
    ));
}
