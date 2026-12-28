use std::borrow::Cow;
use url::{Position, Url};

/// A path beginning with two slashes needs a "/." separator when no authority
/// is present. The component setter may have kept the previous separator.
/// Use the component offsets, since the unguarded serialization itself can
/// already look like it has an authority.
fn reconcile_path_prefix(url: &mut Url, has_authority: bool) {
    let prefix = if !has_authority && url.path().starts_with("//") {
        "/."
    } else {
        ""
    };
    if &url[Position::AfterPort..Position::BeforePath] == prefix {
        return;
    }
    let serialized = format!(
        "{}{}{}",
        &url[..Position::AfterPort],
        prefix,
        &url[Position::BeforePath..]
    );
    if let Ok(canonical) = Url::parse(&serialized) {
        *url = canonical;
    }
}

/// Apply the Web API host setter, including its partial host/port updates.
pub fn set_host(url: &mut Url, value: &str) {
    let value = strip_tabs_and_newlines(value);
    let mut updated = url.clone();
    if url::quirks::set_host(&mut updated, &value).is_err() {
        return;
    }
    // rust-url's host setter checks usernames but misses password-only
    // credentials when rejecting an empty host. Keep this guard shared by URL
    // and HTML hyperlinks; an empty host cannot retain credentials or a port.
    if url::quirks::hostname(&updated).is_empty()
        && (!updated.username().is_empty()
            || updated
                .password()
                .is_some_and(|password| !password.is_empty())
            || updated.port().is_some())
    {
        return;
    }
    if !url.has_authority() {
        reconcile_path_prefix(&mut updated, true);
    }
    *url = updated;
}

/// Apply the Web API hostname setter without interpreting a port suffix.
pub fn set_hostname(url: &mut Url, value: &str) {
    // In particular, file URLs must treat a tab/newline-only input as an empty
    // host, including rust-url's early check before entering its host parser.
    let had_authority = url.has_authority();
    if url::quirks::set_hostname(url, &strip_tabs_and_newlines(value)).is_ok() && !had_authority {
        reconcile_path_prefix(url, true);
    }
}

/// Apply the Web API port setter, distinguishing an empty value from empty input.
pub fn set_port(url: &mut Url, value: &str) {
    let input = strip_tabs_and_newlines(value);
    // Only the literal empty value clears the port. A nonempty value whose
    // parser input becomes empty leaves the existing port unchanged.
    if !value.is_empty() && input.is_empty() {
        return;
    }
    let _ = url::quirks::set_port(url, &input);
}

/// Apply the Web API pathname setter while preserving opaque paths.
pub fn set_pathname(url: &mut Url, value: &str) {
    if url.cannot_be_a_base() {
        return;
    }
    let value = strip_tabs_and_newlines(value);
    // rust-url represents an empty host like a missing host. An authority
    // distinguishes them: non-special URLs with an empty host can have no path.
    let has_authority = url.has_authority();
    if value.is_empty() && has_authority {
        url.set_path(&value);
    } else {
        url::quirks::set_pathname(url, &value);
    }
    if !has_authority {
        reconcile_path_prefix(url, false);
    }
}

fn strip_tabs_and_newlines(value: &str) -> Cow<'_, str> {
    if value
        .bytes()
        .any(|byte| matches!(byte, b'\t' | b'\n' | b'\r'))
    {
        Cow::Owned(value.replace(['\t', '\n', '\r'], ""))
    } else {
        Cow::Borrowed(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_host_setter_rejects_empty_hosts_with_credentials_or_ports() {
        for input in [
            "custom://user@example.test/path",
            "custom://:password@example.test/path",
            "custom://example.test:123/path",
        ] {
            for value in ["", "/discard", "?discard", "#discard", "\t\r\n"] {
                let mut url = Url::parse(input).unwrap();
                set_host(&mut url, value);
                assert_eq!(url.as_str(), input, "host = {value:?}");
            }
        }
    }

    #[test]
    fn web_host_setter_preserves_partial_updates_and_file_host_normalization() {
        for (input, value, expected) in [
            (
                "https://old.test:123/path",
                "new.test:65536",
                "https://new.test:123/path",
            ),
            (
                "https://old.test:123/path",
                "new.test:443tail",
                "https://new.test/path",
            ),
            ("custom://old.test/path", "", "custom:///path"),
            ("file://old.test/path", "loc%41lhost", "file:///path"),
            ("file://old.test/path", "\t\r\n", "file:///path"),
        ] {
            let mut url = Url::parse(input).unwrap();
            set_host(&mut url, value);
            assert_eq!(url.as_str(), expected);
        }
    }

    #[test]
    fn web_component_setters_distinguish_empty_inputs_and_filter_parser_controls() {
        let mut file = Url::parse("file://old.test/path").unwrap();
        set_hostname(&mut file, "\t\r\n");
        assert_eq!(file.as_str(), "file:///path");

        let mut url = Url::parse("https://example.test:123/path").unwrap();
        set_port(&mut url, "\t\r\n");
        assert_eq!(url.port(), Some(123));
        set_port(&mut url, "\t4\n5\r6tail");
        assert_eq!(url.port(), Some(456));
        set_port(&mut url, "");
        assert_eq!(url.port(), None);

        for (input, value, expected) in [
            ("custom:///path", "", "custom://"),
            ("custom:///path", "\t\r\n", "custom://"),
            ("custom:/path", "", "custom:/"),
            (
                "https://example.test/path",
                "\t/next",
                "https://example.test/next",
            ),
            (
                "https://example.test/path",
                "\n\\next",
                "https://example.test/next",
            ),
            ("data:payload", "replacement", "data:payload"),
        ] {
            let mut url = Url::parse(input).unwrap();
            set_pathname(&mut url, value);
            assert_eq!(url.as_str(), expected);
        }
    }
}

#[cfg(test)]
mod relative_authority_tests {
    use url::Url;

    fn assert_url(url: &Url, expected: &str, path: &str) {
        assert_eq!(url.as_str(), expected);
        assert_eq!(url.path(), path);
        url.check_invariants().unwrap();
        assert_eq!(Url::parse(url.as_str()).unwrap(), *url);
    }

    #[test]
    fn relative_authority_references_replace_credentials_ports_and_queries() {
        for scheme in ["http", "https", "ws", "wss", "ftp"] {
            let base = Url::parse(&format!("{scheme}://user:pass@old.test:123/a/b?q#f")).unwrap();
            let url = base.join("//new.test/a/../p?next#frag").unwrap();
            assert_url(&url, &format!("{scheme}://new.test/p?next#frag"), "/p");
            assert_eq!(url.host_str(), Some("new.test"));
            assert_eq!(url.port(), None);
            assert!(url.username().is_empty());
            assert_eq!(url.password(), None);
            for input in ["///", r"/\\", "////?query", r"\\#fragment"] {
                assert!(base.join(input).is_err(), "{scheme}: {input:?}");
            }
            for input in ["/p", r"\p"] {
                assert_url(
                    &base.join(input).unwrap(),
                    &format!("{scheme}://user:pass@old.test:123/p"),
                    "/p",
                );
            }
        }
    }
}
