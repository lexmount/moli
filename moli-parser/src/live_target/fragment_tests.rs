use super::*;
use crate::{HtmlParser, ParserFinishDiscoverySignals};

const HTML: &str = "http://www.w3.org/1999/xhtml";

struct Parsed {
    host: DomHost,
    root: NativeNodeId,
    signals: ParserFinishDiscoverySignals,
    reads: usize,
    requested_url: bool,
    events: Vec<FragmentEvent>,
}

fn parse(context: &str, input: &str, direct: bool, shadows: bool) -> Parsed {
    let url = Url::parse("https://fragment.test/").unwrap();
    let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
    let document = host.document_handle();
    let root = host.create_document_fragment();
    let (namespace, tag) = match context {
        "svg" => ("http://www.w3.org/2000/svg", "svg"),
        "svg-div" => ("http://www.w3.org/2000/svg", "div"),
        "form-child" => (HTML, "div"),
        tag => (HTML, tag),
    };
    let element = host.create_element_ns(Some(namespace), tag).unwrap();
    if context == "form-child" {
        let form = host.create_element("form");
        assert!(host.append_child(form, element));
    }
    let snapshot = host.snapshot_document();
    // Exercise registration in an already materialized sparse index.
    assert!(
        host.elements_by_tag_name_ns(root, Some(HTML), "span", false)
            .is_empty()
    );
    assert!(host.element_handle_by_id("present").is_none());
    let mut effects = DomMutationEffects::default();
    let mut events = Vec::new();
    let reads = std::cell::Cell::new(0);
    let mut consumer = TestReadTrackingCollector {
        target: TestTarget::Fragment {
            direct,
            events: &mut events,
        },
        host: &mut host,
        effects: &mut effects,
        read_calls: &reads,
        read_events: None,
    };
    let mut requested_url = false;
    let signals = HtmlParser::with_scripting_enabled(true)
        .parse_fragment_into_live_dom_with_lazy_url(
            |_| {
                requested_url = true;
                url
            },
            root,
            document,
            HtmlFragmentContext::new(Some(element), namespace, tag),
            input,
            &mut consumer,
            shadows,
        );
    assert_eq!(snapshot.first_child(root), None);
    assert!(host.first_child(document).is_none());
    assert!(!effects.did_change(), "{input}");
    Parsed {
        host,
        root,
        signals,
        reads: reads.get(),
        requested_url,
        events,
    }
}

fn compare(context: &str, input: &str, shadows: bool, expected_direct: bool) {
    let reference = parse(context, input, false, shadows);
    let candidate = parse(context, input, true, shadows);
    assert!(reference.requested_url);
    assert_eq!(
        candidate.requested_url, !expected_direct,
        "{context}: {input}"
    );
    if expected_direct {
        assert!(candidate.events.is_empty());
        assert_eq!(
            candidate.reads, 0,
            "unexpected stream fallback for {context}: {input}"
        );
    } else {
        assert!(reference.reads > 0 || !reference.events.is_empty());
        assert_eq!(candidate.events, reference.events, "{context}: {input}");
        assert_eq!(candidate.reads, reference.reads, "{context}: {input}");
    }
    let a = &reference.host;
    let b = &candidate.host;
    assert_eq!(a.dom().parse_errors(), b.dom().parse_errors());
    assert_eq!(
        a.dom().len(),
        b.dom().len(),
        "abandoned allocations: {input}"
    );
    assert_eq!(
        a.inner_html(reference.root),
        b.inner_html(candidate.root),
        "{input}"
    );
    assert!(a.node(reference.root).unwrap().is_equal_node_in(
        a.dom(),
        b.node(candidate.root).unwrap(),
        b.dom(),
    ));
    assert_eq!(
        a.elements_by_tag_name_ns(reference.root, Some(HTML), "span", false),
        b.elements_by_tag_name_ns(candidate.root, Some(HTML), "span", false),
    );
    assert_eq!(
        a.element_handle_by_id_in_subtree(reference.root, "present"),
        b.element_handle_by_id_in_subtree(candidate.root, "present"),
    );
    // Compare every allocated record, including inert template contents
    // outside the fragment's light tree, and the complete sibling chains.
    for left in a.dom().nodes() {
        let right = b.node(left.id()).unwrap();
        assert_eq!(left.flags(), right.flags());
        assert_eq!(left.owner_document(), right.owner_document());
        assert_eq!(left.parent_node(), right.parent_node());
        assert_eq!(left.first_child(), right.first_child());
        assert_eq!(left.last_child(), right.last_child());
        assert_eq!(left.next_sibling(), right.next_sibling());
        assert_eq!(left.prev_sibling(), right.prev_sibling());
        assert_eq!(left.namespace(), right.namespace());
        assert_eq!(left.prefix(), right.prefix());
        assert_eq!(left.local_name(), right.local_name());
        assert_eq!(left.node_value(), right.node_value());
        if let Some(l) = left.as_element() {
            let r = right.as_element().unwrap();
            assert_eq!(l.custom_element_state(), r.custom_element_state());
            assert_eq!(
                l.parser_associated_form_owner(),
                r.parser_associated_form_owner()
            );
            assert_eq!(l.template_contents(), r.template_contents());
            assert_eq!(l.script_already_started(), r.script_already_started());
            assert_eq!(
                l.script_parser_inserted_for_prepare(),
                r.script_parser_inserted_for_prepare()
            );
            assert_eq!(l.script_text_internal_slot(), r.script_text_internal_slot());
            assert_eq!(l.attributes().len(), r.attributes().len());
            for (lhs, rhs) in l.attributes().iter().zip(r.attributes()) {
                assert_eq!(lhs.local_name(), rhs.local_name());
                assert_eq!(lhs.prefix(), rhs.prefix());
                assert_eq!(lhs.namespace(), rhs.namespace());
                assert_eq!(lhs.value(), rhs.value());
            }
        }
    }
    let a = reference.signals;
    let b = candidate.signals;
    assert_eq!(
        a.parser_created_null_registry_elements,
        b.parser_created_null_registry_elements
    );
    assert_eq!(
        a.discovered_modulepreload_link_candidates,
        b.discovered_modulepreload_link_candidates
    );
    assert_eq!(
        a.discovered_parser_meta_csp_candidates,
        b.discovered_parser_meta_csp_candidates
    );
    assert_eq!(
        a.discovered_stylesheet_inputs.len(),
        b.discovered_stylesheet_inputs.len()
    );
}

#[test]
fn synchronous_fragment_matches_html5ever_for_balanced_content() {
    for (context, input) in [
        ("div", ""),
        (
            "body",
            "before\n<main><h1>题🙂</h1><hr><p><em>one</em>two<br>three</p></main>after",
        ),
        (
            "div",
            "<section id='present' class=\"a b\"><span data-x='π'>字</span><span></span></section>",
        ),
        (
            "div",
            "<p><output>value</output><label>x</label><wbr><u>name</u></p>",
        ),
        ("ul", "<li><ol><li><b>a</b></li></ol></li>\n<li>second</li>"),
        ("ul", "\t\n<li title='a\u{c}b'>\u{a0}字</li>\u{c}"),
        ("span", "á<b><i>Italic</i> bold</b>🙂"),
        (
            "article",
            "<div>before</div>\n<footer title='x = y'>after</footer>",
        ),
        ("div", "<b><b><b><b>four</b></b></b></b> <i>rest</i>"),
        (
            "div",
            "<address><blockquote><p><span title=''>\n</span></p></blockquote></address>",
        ),
        (
            "body",
            "<ol><li value='1'><h3>title</h3><p>text</p><hr></li></ol>",
        ),
    ] {
        compare(context, input, false, true);
    }
    compare(
        "div",
        &"<li><b>key</b><i>value</i></li>".repeat(360),
        false,
        true,
    );
}

#[test]
fn literal_attribute_slices_are_bounded_and_reset_for_each_tag() {
    use std::fmt::Write;
    for count in [16, 17] {
        let mut input = String::from("<span");
        for i in 0..count {
            write!(input, " data-{i}='row={i}字'").unwrap();
        }
        input.push_str("></span><i></i><b nonce='' style='color:red' id='present'></b>");
        compare("div", &input, false, count == 16);
    }
}

#[test]
fn unsupported_fragments_fall_back_before_the_first_write() {
    for (context, input) in [
        (
            "div",
            "<div>ok</div><script>1</script><style>b{color:red}</style>",
        ),
        (
            "div",
            "<span>start</span><link rel='modulepreload' href='/a.js'>",
        ),
        (
            "div",
            "<div>start</div><template><span>contents</span></template>",
        ),
        ("div", "<span is='x-test'>custom</span>"),
        ("div", "<x-foo customelementregistry=''></x-foo>"),
        ("div", "<span onclick='f()'>on</span>"),
        ("div", "<span id='a' id='b'></span>"),
        ("div", "<span title='x>y'>test</span>"),
        ("div", "<span>字</span >"),
        ("div", "<b>ok</b><span unfinished"),
        ("div", "<span>before</span class='bad'>"),
        ("div", "<p>one<div>two</div></p>"),
        ("div", "<li><div><li>x</li></div></li>"),
        ("div", "<b><i>one</b>two</i>"),
        ("div", "<strong>start</strong><span>unterminated"),
        ("div", "<p>a&amp;b\r\nc\0</p>"),
        ("div", "<P>one<BR/>two</P>"),
        ("div", "<span/>after<br/>"),
        ("div", "<li>a<li>b"),
        ("div", "<p>&#xD800;&#xDFFF;&#x1F642;</p>"),
        ("div", "<table>before<tr><td>x</table>after"),
        ("form-child", "<output>inside form</output>"),
        ("svg", "<title>SVG</title>"),
        ("svg-div", "<span>looks like HTML</span>"),
        ("textarea", "<b>literal text</b>"),
        ("template", "<span>text</span>"),
    ] {
        compare(context, input, false, false);
    }
    compare("div", "<div>declarative shadow mode</div>", true, false);
    let deep = "<div>".repeat(300) + "x" + &"</div>".repeat(300);
    compare("div", &deep, false, false);
}

#[test]
fn fragment_form_pointer_suppresses_nested_start_without_owning_detached_controls() {
    let input = "<FORM><output>first</output></form><form><output>second</output></form>";
    for context in ["form", "form-child"] {
        for direct in [false, true] {
            let parsed = parse(context, input, direct, false);
            let host = &parsed.host;
            assert_eq!(
                host.inner_html(parsed.root).as_deref(),
                Some("<output>first</output><form><output>second</output></form>")
            );
            let first = host.first_child(parsed.root).unwrap();
            assert_eq!(host.form_control_owner(first), None);
            assert_eq!(
                host.node(first)
                    .unwrap()
                    .as_element()
                    .unwrap()
                    .parser_associated_form_owner(),
                None
            );
            let form = host.next_sibling(first).unwrap();
            assert_eq!(
                host.form_control_owner(host.first_child(form).unwrap()),
                Some(form)
            );
        }
    }
}

#[test]
fn fragments_preserve_feff_in_text_and_attributes_across_tokenizer_feeds() {
    let check = |html: &str| {
        for direct in [false, true] {
            let result = parse("div", html, direct, false);
            assert_eq!(result.host.inner_html(result.root).as_deref(), Some(html));
            if direct {
                assert_eq!(result.reads, 0);
            }
        }
    };
    check("\u{feff}<span>after</span>");
    for split in crate::STREAM_CHUNK_BYTES - 2..=crate::STREAM_CHUNK_BYTES + 1 {
        // A UTF-8 code point straddling the limit moves to the next feed.
        let text = "x".repeat(split);
        check(&format!("{text}\u{feff}<span>after</span>"));
        let prefix = "<span title=\"";
        let value = "x".repeat(split - prefix.len());
        check(&format!("{prefix}{value}\u{feff}y\">z</span>"));
    }
}

#[test]
fn fragment_tag_case_folds_only_ascii_source_names() {
    for (context, input) in [
        (
            "div",
            "<DIV><sPaN id='present' title='MiXeD 字K'>🙂</SPAN><Br></dIv>",
        ),
        ("div", "<span>first</SPAN><SPAN>last</span>"),
        ("div", "<SeCtIoN><H2>title</h2><HR><WbR><P>π</p></SECTION>"),
        ("ul", "<LI><Ol><lI>nested</LI></oL></li>\n<Li>other</lI>"),
        (
            "div",
            "<BlOcKqUoTe><FIGCAPTION>text</figcaption></blockquote>",
        ),
    ] {
        compare(context, input, false, true);
    }
    for (context, input) in [
        ("div", "<SPaN>ok</span><P><DIV>closes p</div></p>"),
        ("div", "<P><H1>also closes p</H1></P>"),
        ("div", "<LI><div><Li>x</lI></div></LI>"),
        ("div", "<SPaN>ok</span><DIV>late mismatch</Di>"),
        ("div", "<DIV><SPAN>crossed</DIV></SPAN>"),
        ("div", "<DIV>ok</DIV><SpAN CLASS='Mixed'>attrs</SPAN>"),
        ("div", "<DIV id='first' ID='second'></DIV>"),
        ("div", "<SPAN is='x-test'>custom</SPAN>"),
        ("div", "<SPAN ONCLICK='f()'>event</SPAN>"),
        ("div", "<SCRIPT>0</script>"),
        ("div", "<SΡAN>Greek rho</SΡAN>"),
        ("div", "<KBD>Kelvin sign</KBD>"),
        ("div", "<DIVISIONANDMORETEXT></DIVISIONANDMORETEXT>"),
        ("DIV", "<SPAN>noncanonical context</SPAN>"),
        ("form-child", "<OUTPUT>form</OUTPUT>"),
        ("svg-div", "<SPaN>foreign</span>"),
    ] {
        compare(context, input, false, false);
    }
}

#[test]
fn complete_text_references_match_html5ever_without_retokenizing_the_result() {
    for input in [
        "before&#65;<span>π&#128578;&#x1F331;&#X4e2d;🙂</span>after",
        "<p>&lt;span&gt;&nbsp;&notin;&NotEqualTilde;&fjlig;&AMP;</p>",
        "<p>&#38;amp; &#x3C;i&#x3E; &amp;lt; &amp;amp;</p>",
        "<p>&Tab;&NewLine;&#xfeff;&CounterClockwiseContourIntegral;</p>",
        "<span id='present'>a&amp;b</span>plain<br>before&#39;after",
        "<section>no refs<p>&quot;quoted&quot;</p><p>plain</p>end&amp;</section>",
    ] {
        compare("div", input, false, true);
    }
    let prefix = "x".repeat(crate::STREAM_CHUNK_BYTES - 4);
    compare("div", &format!("{prefix}&#x1f642;𠮷&amp;字"), false, true);
}

#[test]
fn ambiguous_text_references_fall_back_before_any_fragment_allocation() {
    for body in [
        "&amp",
        "&ampB",
        "&notit;",
        "&missing;",
        "&#;",
        "&#x;",
        "&#-1;",
        "&#+1;",
        "&#x+41;",
        "&#xg;",
        "&#0;",
        "&#128;",
        "&#13;",
        "&#xD800;",
        "&#xDFFF;",
        "&#x110000;",
        "&#xFDD0;",
        "&#x1FFFE;",
        "&#x10FFFF;",
        "&#99999999999999999999;",
        "&amp;\r\n",
        "&amp;\0",
        "&amp;&bad;",
        "&&amp;",
        "&amp;𠮷&",
        "&123456789012345678901234567890𠮷;",
    ] {
        compare(
            "div",
            &format!("<span>ok</span><p>{body}</p>"),
            false,
            false,
        );
    }
    compare("div", "<span title='a&amp;b'>x&amp;y</span>", false, false);
    compare(
        "div",
        "<span>ok</span><p onclick='x()'>&amp;</p>",
        false,
        false,
    );
    compare("ul", "<li>x</li>&nbsp;<li>y</li>", false, false);
    compare("textarea", "<b>raw&amp;</b>", false, false);
}

#[test]
fn mixed_case_tags_and_references_share_the_same_preflight() {
    compare(
        "div",
        "<SPAN id='present'>&#65;&amp;&#x1F331;&NotEqualTilde;</sPaN>",
        false,
        true,
    );
    compare("div", "<SPAN>&amp;</span><P>&notit;</p>", false, false);
    compare(
        "div",
        "<SPAN>ok&amp;</span><P><Div>implicit close</div></P>",
        false,
        false,
    );
}
