use std::collections::HashMap;

#[cfg(test)]
use crate::dom::native::NativeDom;
use crate::dom::native::NativeNodeId;
use crate::runtime::page_surface::RendererMarkdownOptions;
use moli_html2md::Dom;
use moli_page_types::MAX_DOM_OUTPUT_TREE_DEPTH;

use super::page_vm::PageVm;

mod disclosure;
mod frames;
mod live_dom;
mod visibility;

impl PageVm {
    pub(crate) fn render_markdown(&self, options: RendererMarkdownOptions) -> String {
        let host = self.vm().document_runtime.dom_host();
        let dom = live_dom::LiveDom::new(host);
        if dom.has_shadow_roots() {
            self.render_markdown_source(&dom, options)
        } else {
            self.render_markdown_source(host.dom(), options)
        }
    }

    fn render_markdown_source(
        &self,
        dom: &impl live_dom::MarkdownSource,
        options: RendererMarkdownOptions,
    ) -> String {
        let native = dom.native();
        let top = native.document_node_id();
        let mut visible = visibility::MarkdownDom::new(dom, options.strip);
        let mut frames = if options.with_frames {
            self.vm().embedded_document_handles_for_export()
        } else {
            Default::default()
        };
        let mut anchors = frames::FrameAnchors::default();
        let mut pending = vec![top];
        while let Some(document) = pending.pop() {
            // Decide which owners are visible before crossing into a child.
            // Each document gets its own style, disclosure and URL context.
            let DocumentElements { elements, owners } =
                collect_document_elements(dom, document, &frames);
            let styles = self
                .vm()
                .computed_style_export_values_for_document_snapshot(
                    elements.iter().map(|element| element.node),
                );
            visible.apply_document(document, &elements, &styles, &frames);
            if document != top || !owners.is_empty() {
                anchors.scope(
                    dom,
                    &mut visible,
                    document == top,
                    elements.iter().map(|element| element.node),
                );
            }
            for owner in owners.into_iter().rev() {
                if let Some(child) = frames.remove(&owner)
                    && visible.attach_frame(owner, child)
                {
                    pending.push(child);
                }
            }
        }
        render_markdown_view(&visible, native.body_node_id().unwrap_or(top))
    }
}

/// Parent indices refer to the same document's flat tree, in preorder.
/// Both disclosure paths and CSS inheritance follow these edges.
#[derive(Clone, Copy)]
struct Element {
    node: NativeNodeId,
    parent: Option<usize>,
}

#[derive(Default)]
struct DocumentElements {
    elements: Vec<Element>,
    owners: Vec<NativeNodeId>,
}

fn collect_document_elements(
    dom: &impl live_dom::MarkdownSource,
    document: NativeNodeId,
    frames: &HashMap<NativeNodeId, NativeNodeId>,
) -> DocumentElements {
    let mut result = DocumentElements::default();
    let body = dom.native().document_body_handle_for_document(document);
    let mut parent = None;
    if body.is_some()
        && let Some(html) = dom.native().document_element_handle_for_document(document)
    {
        result.elements.push(Element {
            node: html,
            parent: None,
        });
        parent = Some(0);
    }
    let mut stack = vec![(body.unwrap_or(document), parent)];
    while let Some((node, mut parent)) = stack.pop() {
        if matches!(dom.node_kind(node), moli_html2md::NodeKind::Element(_)) {
            let index = result.elements.len();
            result.elements.push(Element { node, parent });
            parent = Some(index);
            if frames.contains_key(&node) {
                result.owners.push(node);
                continue;
            }
        }
        let start = stack.len();
        stack.extend(dom.children(node).map(|child| (child, parent)));
        stack[start..].reverse();
    }
    result
}

#[cfg(test)]
fn render_markdown_document(dom: &NativeDom) -> String {
    let visible = visibility::MarkdownDom::new(dom, Default::default());
    render_markdown_view(
        &visible,
        dom.body_node_id().unwrap_or(dom.document_node_id()),
    )
}

fn render_markdown_view(visible: &impl Dom<NodeId = NativeNodeId>, root: NativeNodeId) -> String {
    moli_html2md::Converter::new(moli_html2md::Options {
        max_depth: MAX_DOM_OUTPUT_TREE_DEPTH,
        default_code_language: Some("text".to_owned()),
        ..Default::default()
    })
    .convert(visible, root)
}

#[cfg(test)]
mod tests {
    use moli_parser::HtmlParser;
    use url::Url;

    use super::*;

    fn test_url() -> Url {
        Url::parse("https://example.test/").expect("test URL should parse")
    }

    fn append_text(dom: &mut NativeDom, parent: NativeNodeId, text: &str) {
        let text = dom.create_text_node(text);
        assert!(dom.append_child(parent, text));
    }

    fn markdown_from_html(html: &str) -> String {
        let dom = HtmlParser::SCRIPTING_DISABLED.parse(test_url(), html.to_owned());
        render_markdown_document(&dom)
    }

    #[test]
    fn markdown_renderer_preserves_common_inline_and_list_shape() {
        let mut dom = NativeDom::new_html(test_url());
        let body = dom.create_element("body");
        assert!(dom.append_child(dom.document_node_id(), body));

        let paragraph = dom.create_element("p");
        assert!(dom.append_child(body, paragraph));
        append_text(&mut dom, paragraph, "Go ");
        let link = dom.create_element("a");
        assert!(dom.set_attribute(link, "href", "https://example.test/docs"));
        assert!(dom.append_child(paragraph, link));
        append_text(&mut dom, link, " docs ");
        append_text(&mut dom, paragraph, " now");

        let list = dom.create_element("ul");
        let item = dom.create_element("li");
        assert!(dom.append_child(body, list));
        assert!(dom.append_child(list, item));
        append_text(&mut dom, item, "One");

        assert_eq!(
            render_markdown_document(&dom),
            "Go [docs](https://example.test/docs) now\n\n- One"
        );
    }

    #[test]
    fn markdown_renderer_preserves_whitespace_across_inline_nodes() {
        for (html, expected) in [
            (
                "<p>by <small>Albert Einstein</small></p>",
                "by Albert Einstein",
            ),
            (
                "<p><span>538 points</span> by <a href='/user'>onderkalaci</a></p>",
                "538 points by [onderkalaci](/user)",
            ),
            (
                "<div><span>one</span> \n\t <span>two</span></div>",
                "one two",
            ),
            (
                "<p><span>one </span><span> two</span>   three</p>",
                "one two three",
            ),
            (
                "<p>a<span> </span>b<strong> </strong>c<em> </em>d<a> </a>e</p>",
                "a b c d e",
            ),
            ("<p>one&nbsp;<span>two</span></p>", "one\u{00a0}two"),
            (
                "<p><span>one</span><!-- comment --> <span>two</span></p>",
                "one two",
            ),
            (
                "<ul><li>one <span>two</span> three</li></ul>",
                "- one two three",
            ),
        ] {
            assert_eq!(markdown_from_html(html), expected, "HTML: {html}");
        }
    }

    #[test]
    fn markdown_renderer_keeps_boundary_spaces_outside_inline_markup() {
        for (html, expected) in [
            (
                "<p>before<a href='/docs'> docs </a>after</p>",
                "before [docs](/docs) after",
            ),
            (
                "<p>before<a href='/docs'><em> docs </em></a>after</p>",
                "before [*docs*](/docs) after",
            ),
            (
                "<p>before<strong> bold </strong>after</p>",
                "before **bold** after",
            ),
            (
                "<p>before<em> emphasis </em>after</p>",
                "before *emphasis* after",
            ),
            (
                "<p>before<code> code </code>after</p>",
                "before `code` after",
            ),
            (
                "<p>before<strong> <em> nested </em> </strong>after</p>",
                "before ***nested*** after",
            ),
            ("<p>a<code> \t\n </code>b</p>", "a b"),
        ] {
            assert_eq!(markdown_from_html(html), expected, "HTML: {html}");
        }
    }

    #[test]
    fn markdown_renderer_preserves_intentional_inline_adjacency() {
        for (html, expected) in [
            ("<p>word<span>piece</span></p>", "wordpiece"),
            ("<p>日<span>本</span>語</p>", "日本語"),
            ("<p>foo<strong>bar</strong>baz</p>", "foo**bar**baz"),
            (
                "<p>Read <a href='/docs'>docs</a>, <em>now</em>!</p>",
                "Read [docs](/docs), *now*!",
            ),
        ] {
            assert_eq!(markdown_from_html(html), expected, "HTML: {html}");
        }
    }

    #[test]
    fn markdown_renderer_separates_text_at_block_boundaries() {
        for (html, expected) in [
            (
                "<span>Main menu</span><div>Main menu</div>",
                "Main menu\n\nMain menu",
            ),
            (
                "<div>outer<div>inner</div>tail</div>",
                "outer\n\ninner\n\ntail",
            ),
            (
                "<span>by <small>Albert Einstein</small></span><div>Tags:\n <a>change</a>\n <a>deep-thoughts</a> <a>thinking</a> <a>world</a></div>",
                "by Albert Einstein\n\nTags: change deep-thoughts thinking world",
            ),
        ] {
            assert_eq!(markdown_from_html(html), expected, "HTML: {html}");
        }
    }

    #[test]
    fn markdown_renderer_collapses_split_text_and_cdata_whitespace() {
        for use_cdata in [false, true] {
            let mut dom = NativeDom::new_html(test_url());
            let body = dom.create_element("body");
            assert!(dom.append_child(dom.document_node_id(), body));
            for chunk in ["one", " \t", "\n ", "two ", " ", "three"] {
                let node = if use_cdata {
                    dom.create_cdata_section(chunk)
                } else {
                    dom.create_text_node(chunk)
                };
                assert!(dom.append_child(body, node));
            }
            assert_eq!(render_markdown_document(&dom), "one two three");
        }
    }

    #[test]
    fn markdown_renderer_preserves_preformatted_spacing() {
        assert_eq!(
            markdown_from_html("<pre>  first  line\n    second  line\n</pre>"),
            "```text\n  first  line\n    second  line\n```",
        );
    }

    #[test]
    fn markdown_renderer_outputs_gfm_tables() {
        assert_eq!(
            markdown_from_html(
                "<table><tr><th>Name</th><th>Count</th></tr><tr><td>moli</td><td>2</td></tr></table>"
            ),
            "| Name | Count |\n| --- | --- |\n| moli | 2 |"
        );
        assert_eq!(
            markdown_from_html(
                "<table><tr><td>苹果</td><td>5 元</td></tr><tr><td>香蕉</td><td>3 元</td></tr></table>"
            ),
            "|  |  |\n| --- | --- |\n| 苹果 | 5 元 |\n| 香蕉 | 3 元 |"
        );
    }

    #[test]
    fn markdown_renderer_preserves_hacker_news_layout_content() {
        let dom = HtmlParser::SCRIPTING_DISABLED.parse(
            test_url(),
            include_str!("../../../moli-html2md/tests/fixtures/hacker-news-layout.html").to_owned(),
        );
        let before = dom.serialize_document();
        let markdown = render_markdown_document(&dom);
        assert_eq!(
            markdown,
            include_str!("../../../moli-html2md/tests/fixtures/hacker-news-layout.md")
                .trim_end_matches('\n')
        );
        assert_eq!(dom.serialize_document(), before);
    }

    #[test]
    fn markdown_renderer_preserves_ordered_and_nested_lists() {
        assert_eq!(
            markdown_from_html(
                "<ol start='3'><li>three<ul><li>nested</li></ul></li><li>four</li></ol>"
            ),
            "3. three\n   - nested\n4. four"
        );
    }

    #[test]
    fn markdown_renderer_preserves_blockquotes_and_hard_breaks() {
        assert_eq!(
            markdown_from_html("<blockquote><p>first<br>second</p></blockquote>"),
            "> first  \n> second"
        );
    }

    #[test]
    fn markdown_renderer_preserves_code_language_fences_and_blank_lines() {
        assert_eq!(
            markdown_from_html(
                "<pre><code class='language-rust'>let s = \"```\";\n\n\nend\n</code></pre>"
            ),
            "````rust\nlet s = \"```\";\n\n\nend\n````"
        );
        assert_eq!(
            markdown_from_html("<p>before<code> a`b </code>after</p>"),
            "before ``a`b`` after"
        );
    }

    #[test]
    fn markdown_renderer_skips_non_content_tags() {
        assert_eq!(
            markdown_from_html(
                "<head><title>title</title></head><body><script>script</script><style>style</style><noscript>noscript</noscript><p>Visible</p></body>"
            ),
            "Visible"
        );
    }

    #[test]
    fn markdown_renderer_keeps_boundaries_around_empty_blocks() {
        for tag in ["p", "div", "h2", "blockquote", "ul", "ol", "pre", "table"] {
            for content in ["", " \n\t "] {
                let html = format!("before<{tag}>{content}</{tag}>after");
                assert_eq!(markdown_from_html(&html), "before\n\nafter", "{html}");
            }
        }
    }

    #[test]
    fn markdown_renderer_keeps_empty_links_and_links_around_blocks() {
        for (html, expected) in [
            ("<a href='/a'></a><a href='/b'></a>", "[](/a)[](/b)"),
            ("<a href=''>label</a>", "label"),
            ("<a id='target'>label</a>", "label"),
            ("<a href='/a'><h2>heading</h2></a>", "## [heading](/a)"),
            (
                "<a href='/a'><blockquote>quote</blockquote></a>",
                "> [quote](/a)",
            ),
            ("<a href='/a'><ul><li>item</li></ul></a>", "- [item](/a)"),
            ("<a href='/a'><img src='/i'></a>", "[![](/i)](/a)"),
        ] {
            assert_eq!(markdown_from_html(html), expected, "{html}");
        }
    }

    #[test]
    fn markdown_renderer_keeps_paragraphs_in_list_items() {
        for (html, expected) in [
            ("<ul><li><p>one</p></li><li>two</li></ul>", "- one\n\n- two"),
            ("<ul><li>one</li><li><p>two</p></li></ul>", "- one\n\n- two"),
            ("<ol start='3'><li></li><li>four</li></ol>", "4. four"),
            (
                "<ul><li>parent<ul><li>child</li></ul>tail</li></ul>",
                "- parent\n  - child\n\n  tail",
            ),
        ] {
            assert_eq!(markdown_from_html(html), expected, "{html}");
        }
    }

    #[test]
    fn markdown_renderer_preserves_combined_math_and_formatting_boundaries() {
        for (source, expected) in [
            (r"<p>\(\verb|}|\)\(x\)</p>", r"\\(\\verb|}|\\)$x$"),
            (
                r"<strong><em>a</em><sub><em>\(b\)</em></sub></strong>",
                "<strong>*a*<sub>*$b$*</sub></strong>",
            ),
            (
                "<p>Let<span> <math><mi>x</mi></math><span aria-hidden='true'>x</span> </span>be positive.</p>",
                "Let <math><mi>x</mi></math> be positive.",
            ),
            (
                "<p>Let<span>&nbsp;<math><mi>x</mi></math><span aria-hidden='true'>x</span>&nbsp;</span>be positive.</p>",
                "Let\u{a0}<math><mi>x</mi></math>\u{a0}be positive.",
            ),
        ] {
            assert_eq!(markdown_from_html(source), expected, "{source}");
        }
    }

    #[test]
    fn markdown_renderer_normalizes_image_and_link_attribute_newlines() {
        for (html, expected) in [
            (
                "<a href='/a' title='one\n  two'>link</a>",
                "[link](/a \"one two\")",
            ),
            (
                "<img src='/i' alt='one\n  two' title='one\n  two'>",
                "![one two](/i \"one two\")",
            ),
            (
                "<h2><a href='/a' title='one\n  two'>link</a></h2>",
                "## [link](/a \"one two\")",
            ),
            (
                "<a href='/feed.atom' title=\"Armin Ronacher's\n            Thoughts and Writings\">atom</a>",
                "[atom](/feed.atom \"Armin Ronacher's Thoughts and Writings\")",
            ),
            (
                "<a href='/a' title='one&amp;#10;two'>link</a>",
                "[link](/a \"one&amp;#10;two\")",
            ),
        ] {
            assert_eq!(markdown_from_html(html), expected, "{html}");
        }
    }

    #[test]
    fn markdown_renderer_retains_labels_for_unavailable_images() {
        for (html, expected) in [
            (
                "a<img alt='label'>b<img src='' alt='label'>c",
                "alabelblabelc",
            ),
            (
                "<a href='mailto:contact@example.test'><img alt='Email'></a>",
                "[Email](mailto:contact@example.test)",
            ),
            (
                "<img alt='[label](javascript:alert(1))'>",
                r"\[label\](javascript:alert(1))",
            ),
            ("a<img alt=''>b<img src='' alt=''>c", "abc"),
        ] {
            assert_eq!(markdown_from_html(html), expected, "{html}");
        }
    }

    #[test]
    fn markdown_renderer_preserves_literal_entities_and_split_list_markers() {
        assert_eq!(
            markdown_from_html("<p>&amp;copy; &lt;b&gt;literal&lt;/b&gt;</p>"),
            "&amp;copy; \\<b\\>literal\\</b\\>"
        );
        let mut dom = NativeDom::new_html(test_url());
        let body = dom.create_element("body");
        assert!(dom.append_child(dom.document_node_id(), body));
        for chunk in ["12", ".", " ", "item"] {
            append_text(&mut dom, body, chunk);
        }
        assert_eq!(render_markdown_document(&dom), "12\\. item");
    }

    #[test]
    fn markdown_converter_supports_preformatted_inline_code_on_native_dom() {
        let dom = HtmlParser::SCRIPTING_DISABLED.parse(
            test_url(),
            "<body>before<code> a  b </code>after</body>".to_owned(),
        );
        let before = dom.serialize_document();
        let root = dom.body_node_id().expect("body");
        let converter = moli_html2md::Converter::new(moli_html2md::Options {
            preformatted_code: true,
            ..Default::default()
        });
        assert_eq!(converter.convert(&dom, root), "before`  a  b  `after");
        assert_eq!(render_markdown_document(&dom), "before `a b` after");
        assert_eq!(dom.serialize_document(), before);
    }

    #[test]
    fn markdown_renderer_reads_dom_without_mutating_nodes() {
        let dom = HtmlParser::SCRIPTING_DISABLED.parse(
            test_url(),
            "<body><p><em>foo</em><i>bar</i></p><pre>  a  b\n</pre></body>".to_owned(),
        );
        let before = dom.serialize_document();
        assert_eq!(
            render_markdown_document(&dom),
            "*foobar*\n\n```text\n  a  b\n```"
        );
        assert_eq!(dom.serialize_document(), before);
    }

    #[test]
    fn markdown_renderer_truncates_deep_tree() {
        for tag in ["div", "span", "strong", "blockquote"] {
            let mut dom = NativeDom::new_html(test_url());
            let body = dom.create_element("body");
            assert!(dom.append_child(dom.document_node_id(), body));
            append_text(&mut dom, body, "Visible");
            let mut parent = body;
            for _ in 0..(MAX_DOM_OUTPUT_TREE_DEPTH + 32) {
                let child = dom.create_element(tag);
                assert!(dom.append_child(parent, child));
                parent = child;
            }
            append_text(&mut dom, parent, "too deep");
            assert_eq!(render_markdown_document(&dom), "Visible", "tag: {tag}");
        }
    }
}
