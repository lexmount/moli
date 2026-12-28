//! Script preparation for a complete HTML document without a browsing context.
//! Fragment creation and the live parser have their own preparation policies.

use super::{
    DomHost, HtmlParser, HtmlTreeSinkStream, NativeNodeId, ParserStreamHtmlTreeSinkTarget, Url,
    html_chunks,
};
use moli_page_types::ScriptKind;
use moli_script::{ScriptElementClassificationInput, classify_script_element};

impl HtmlParser {
    /// Parse a new windowless document, including the parser-side state of
    /// scripts that may later be cloned or adopted into a live document.
    pub fn parse_windowless_html(
        url: Url,
        html: &str,
        allow_declarative_shadow_roots: bool,
    ) -> DomHost {
        let target = ParserStreamHtmlTreeSinkTarget::new_with_declarative_shadow_roots(
            url,
            allow_declarative_shadow_roots,
        );
        let stream = HtmlTreeSinkStream::from_target_with_scripting(target, false);
        for chunk in html_chunks(html) {
            stream.feed(chunk);
        }
        let (mut host, scripts) = stream.finish_with_closed_scripts();
        // No script or mutation can observe the tree until the entire parse
        // is complete. Visit only the nodes closed by this parser.
        for script in scripts {
            prepare_without_execution(&mut host, script);
        }
        host
    }
}

fn prepare_without_execution(host: &mut DomHost, id: NativeNodeId) {
    let Some(node) = host.dom().node_ref(id) else {
        return;
    };
    let Some(element) = node.value().as_element() else {
        return;
    };
    if element.script_already_started() {
        return;
    }
    // A missing source, disconnected template content or an unsupported
    // type leaves the element available for a later preparation attempt.
    // An empty external attribute counts as present.
    let has_source = element.script_source_attribute().is_some()
        || node.children().any(|child| {
            let child = child.value();
            (child.is_text() || child.is_cdata_section())
                && child.data_value().is_some_and(|text| !text.is_empty())
        });
    let language = element
        .is_html_script()
        .then(|| element.attribute("language"))
        .flatten();
    if has_source
        && node.value().is_connected()
        && recognized_type(element.attribute("type"), language)
    {
        // HTML prepares the element before checking if scripting is
        // enabled. Stop here, without scheduling work or fetching a URL.
        host.set_script_already_started(id, true);
    } else if element.is_html_script() && element.script_parser_inserted_for_prepare() {
        let force_async = !element.has_attribute("async");
        host.set_script_parser_inserted_for_prepare(id, false);
        host.set_script_force_async(id, force_async);
    }
}

fn recognized_type(script_type: Option<&str>, language: Option<&str>) -> bool {
    let classification = classify_script_element(ScriptElementClassificationInput {
        script_type,
        language,
        ..Default::default()
    });
    if classification.kind == ScriptKind::Classic {
        return true;
    }
    // Blink compares special types against the untrimmed attribute. It
    // recognizes speculation rules and web bundles before checking for a
    // Window, even though this parser never schedules those resources.
    script_type.is_some_and(|ty| {
        ["module", "importmap", "speculationrules", "webbundle"]
            .iter()
            .any(|expected| ty.eq_ignore_ascii_case(expected))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_connected_supported_parser_scripts_commit_in_a_windowless_document() {
        let html = concat!(
            "<script>text</script><script></script><script src=''></script>",
            "<script type='application/json'>{}</script><script type='module'>x</script>",
            "<template><script>inert</script></template><script type=' module '>x</script>",
            "<script language='vbscript'>x</script><script nomodule>x</script>",
            "<svg><script href='res'/></svg>"
        );
        let host = HtmlParser::parse_windowless_html(
            Url::parse("https://test.invalid/").unwrap(),
            html,
            false,
        );
        let scripts = host.dom().script_handles();
        let states = scripts
            .iter()
            .map(|&id| host.element(id).unwrap().script_already_started())
            .collect::<Vec<_>>();
        assert_eq!(
            states,
            [
                true, false, true, false, true, false, false, false, true, true
            ]
        );
        assert!(host.element(scripts[1]).unwrap().script_async());
        assert!(host.element(scripts[5]).unwrap().script_async());
    }
}
