//! Script preparation for a complete HTML document without a browsing context.
//! Fragment creation and the live parser have their own preparation policies.

use super::{DomHost, NativeNodeId};
use moli_page_types::ScriptKind;
use moli_script::{ScriptElementClassificationInput, classify_script_element};

pub(super) fn prepare_without_execution(host: &mut DomHost, id: NativeNodeId) {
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
        && host.is_connected_to_document(id)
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
    use super::super::{DomHost, HtmlParser, NativeDom, Url};

    #[test]
    fn only_connected_supported_parser_scripts_commit_in_a_windowless_document() {
        let html = concat!(
            "<script>text</script><script></script><script src=''></script>",
            "<script type='application/json'>{}</script><script type='module'>x</script>",
            "<template><script>inert</script></template><script type=' module '>x</script>",
            "<script language='vbscript'>x</script><script nomodule>x</script>",
            "<svg><script href='res'/></svg>"
        );
        let mut host = DomHost::from_dom(NativeDom::new_html(
            Url::parse("https://test.invalid/").unwrap(),
        ));
        let document = host.create_detached_html_document();
        HtmlParser::with_scripting_enabled(false)
            .parse_inert_tree_into_document(&mut host, document, html, false)
            .unwrap();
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
