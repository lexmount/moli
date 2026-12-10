use super::{normalize_cssom_font_feature_values_families, normalize_insert_rule_index};
use crate::live_stylesheet::{
    LiveStylesheetRef, LiveStylesheetRegistry, StylesheetRuleWrapperBinding,
};
use moli_css_parse::CssRuleInsertError;
use style::{
    context::QuirksMode,
    shared_lock::SharedRwLock,
    stylesheets::{AllowImportRules, CssRuleType},
    values::KeyframesName,
};
use style_traits::ToCss;

fn sheet(text: &str) -> LiveStylesheetRef {
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    LiveStylesheetRegistry::default().create(
        text,
        url::Url::parse("https://example.test/sheet.css").unwrap(),
        QuirksMode::NoQuirks,
        AllowImportRules::Yes,
        SharedRwLock::new(),
    )
}

fn parsed_top_level_rule_texts(text: &str) -> Vec<String> {
    let sheet = sheet(text);
    (0..sheet.top_level_rule_count())
        .map(|i| sheet.rule_binding_at_path(vec![i]).unwrap().css_text())
        .collect()
}

fn insert(text: &str) -> Result<StylesheetRuleWrapperBinding, CssRuleInsertError> {
    let sheet = sheet("");
    sheet.insert_rule(text, 0)?;
    Ok(sheet.rule_binding_at_path(vec![0]).unwrap())
}

fn inserted_text(text: &str, kind: CssRuleType) -> String {
    let rule = insert(text).unwrap();
    assert_eq!(rule.rule_type(), kind);
    rule.css_text()
}

#[test]
fn missing_insert_rule_index_defaults_to_zero_by_contract() {
    assert_eq!(normalize_insert_rule_index(0, 3), Some(0));
}

#[test]
fn explicit_insert_rule_index_greater_than_length_is_rejected_by_contract() {
    assert_eq!(normalize_insert_rule_index(4, 3), None);
    assert_eq!(normalize_insert_rule_index(u32::MAX, 3), None);
}

#[test]
fn explicit_insert_rule_index_at_or_below_length_is_allowed() {
    assert_eq!(normalize_insert_rule_index(1, 3), Some(1));
    assert_eq!(normalize_insert_rule_index(3, 3), Some(3));
}

#[test]
fn insert_rule_enforces_import_order_and_keyword_boundaries() {
    let sheet = sheet("");
    sheet.insert_rule(r#"@import url("a.css");"#, 0).unwrap();
    sheet
        .insert_rule(r#"@namespace svg url("http://www.w3.org/2000/svg");"#, 1)
        .unwrap();
    assert!(sheet.insert_rule(r#"@import url("b.css");"#, 2).is_err());
    for text in [
        r#"@imported url("a.css");"#,
        r#"@namespacex svg url("http://www.w3.org/2000/svg");"#,
    ] {
        assert!(sheet.insert_rule(text, 0).is_err(), "{text}");
    }
    assert_eq!(sheet.top_level_rule_count(), 2);
}

#[test]
fn css_style_sheet_rule_text_parser_keeps_top_level_rules() {
    assert_eq!(
        parsed_top_level_rule_texts(
            "  @import url(\"a.css\"); .one { color: red; } /* skip */ .two { content: \"}\"; }  "
        ),
        vec![
            String::from("@import url(\"a.css\");"),
            String::from(".one { color: red; }"),
            String::from(".two { content: \"}\"; }"),
        ]
    );
}

#[test]
fn css_style_sheet_rule_text_parser_keeps_nested_blocks_as_one_rule() {
    assert_eq!(
        parsed_top_level_rule_texts(
            "@media screen { body { color: red; } p { color: blue; } } .next { display: block; }"
        ),
        vec![
            String::from("@media screen {\n  body { color: red; }\n  p { color: blue; }\n}"),
            String::from(".next { display: block; }"),
        ]
    );
}

#[test]
fn css_style_sheet_rule_text_parser_keeps_escaped_namespace_attribute_selectors() {
    assert_eq!(
        parsed_top_level_rule_texts(
            r#"@namespace ns\:odd url(ns);[ns\:odd|odd\:name] { color: red; }"#
        ),
        vec![
            String::from(r#"@namespace ns\:odd url("ns");"#),
            String::from(r#"[ns\:odd|odd\:name] { color: red; }"#),
        ]
    );
}

#[test]
fn custom_media_rules_serialize_empty_and_nonempty_conditions() {
    for (source, expected) in [
        ("@custom-media --empty;", "@custom-media --empty;"),
        ("@custom-media --first TRUE;", "@custom-media --first true;"),
        (
            "@custom-media --second false;",
            "@custom-media --second false;",
        ),
        (
            r"@custom-media --a\;b print,screen;",
            r"@custom-media --a\;b print, screen;",
        ),
    ] {
        let binding = insert(source).unwrap();
        assert_eq!(binding.css_text(), expected);
    }
}

#[test]
fn insert_rule_accepts_one_style_rule_and_exposes_its_declarations() {
    let rule = insert(".one { color: red; background-image: url(icon.png); }").unwrap();
    assert_eq!(rule.rule_type(), CssRuleType::Style);
    assert_eq!(rule.style_selector_text().as_deref(), Some(".one"));
    assert_eq!(
        rule.declarations().unwrap().css_text(),
        r#"color: red; background-image: url("icon.png");"#
    );
    assert_eq!(
        rule.css_text(),
        r#".one { color: red; background-image: url("icon.png"); }"#
    );
    assert!(insert(".one { color: red; } .two { color: blue; }").is_err());
}

#[test]
fn constructed_sheets_discard_imports_and_reject_inserting_them() {
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let sheet = LiveStylesheetRegistry::default().create(
        r#"@import url("ignored.css"); .target { color: blue; }"#,
        url::Url::parse("https://example.test/sheet.css").unwrap(),
        QuirksMode::NoQuirks,
        AllowImportRules::No,
        SharedRwLock::new(),
    );
    assert_eq!(sheet.top_level_rule_count(), 1);
    assert_eq!(
        sheet.rule_binding_at_path(vec![0]).unwrap().css_text(),
        ".target { color: blue; }"
    );
    assert_eq!(
        sheet.insert_rule(r#"@import url("ignored.css");"#, 0),
        Err(CssRuleInsertError::Syntax)
    );
}

#[test]
fn native_rule_fields_are_read_by_path_without_serializing_the_rule() {
    let sheet = sheet(
        r#"@import url("support/c.css") layer(A.B) supports((display: flex) or (foo: bar)) print and (WiDtH);
           @namespace svg url(http://servo);
           @layer A, B.C;
           @layer A.B { @container card (inline-size > 10px) {} }"#,
    );
    crate::live_stylesheet::reset_live_stylesheet_mutation_metrics_for_test();
    let import = sheet.rule_binding_at_path(vec![0]).unwrap();
    import
        .with_import(|rule| {
            assert_eq!(rule.url.as_specified_str(), "support/c.css");
            assert_eq!(rule.layer.to_css_string(), "layer(A.B)");
            assert_eq!(
                rule.supports.as_ref().unwrap().condition.to_css_string(),
                "(display: flex) or (foo: bar)"
            );
        })
        .unwrap();
    assert_eq!(
        import.with_media_list(ToCss::to_css_string).as_deref(),
        Some("print and (width)")
    );
    let binding = sheet.rule_binding_at_path(vec![1]).unwrap();
    let ns = binding.namespace_rule().unwrap();
    assert_eq!(ns.prefix.as_ref().unwrap().0.to_string(), "svg");
    assert_eq!(ns.url.to_string(), "http://servo");

    let statement = sheet.rule_binding_at_path(vec![2]).unwrap();
    assert_eq!(statement.rule_type(), CssRuleType::LayerStatement);
    assert_eq!(statement.layer_statement_names(), ["A", "B.C"]);
    let layer = sheet.rule_binding_at_path(vec![3]).unwrap();
    assert_eq!(layer.rule_type(), CssRuleType::LayerBlock);
    assert_eq!(layer.layer_block_name().as_deref(), Some("A.B"));
    assert!(layer.layer_statement_names().is_empty());
    assert!(layer.condition_text().is_none());

    let container = sheet.rule_binding_at_path(vec![3, 0]).unwrap();
    assert!(container.layer_block_name().is_none());
    assert_eq!(container.rule_type(), CssRuleType::Container);
    assert_eq!(
        container.condition_text().as_deref(),
        Some("card (inline-size > 10px)")
    );
    let [condition] = container.container_conditions() else {
        panic!("expected a single container condition")
    };
    assert_eq!(style_traits::ToCss::to_css_string(condition.name()), "card");
    assert_eq!(
        style_traits::ToCss::to_css_string(condition.query_condition().unwrap()),
        "(inline-size > 10px)"
    );
    assert_eq!(
        crate::live_stylesheet::live_stylesheet_mutation_metrics_for_test().rule_serializations,
        0
    );
}

#[test]
fn nested_style_rules_keep_parent_namespaces_and_declaration_order() {
    let sheet = sheet(
        r#"@namespace svg url("http://www.w3.org/2000/svg");
        .host { color: red; & > svg|path { color: blue; } --after: 1; }"#,
    );
    let host = sheet.rule_binding_at_path(vec![1]).unwrap();
    assert_eq!(host.style_selector_text().as_deref(), Some(".host"));
    assert_eq!(host.declarations().unwrap().css_text(), "color: red;");
    assert_eq!(host.child_rule_count(), Some(2));
    let path = host.child(0).unwrap();
    assert_eq!(path.style_selector_text().as_deref(), Some("& > svg|path"));
    assert_eq!(path.declarations().unwrap().css_text(), "color: blue;");
    assert_eq!(path.css_text(), "& > svg|path { color: blue; }");
    let trailing = host.child(1).unwrap();
    assert_eq!(trailing.rule_type(), CssRuleType::NestedDeclarations);
    assert_eq!(trailing.declarations().unwrap().css_text(), "--after: 1;");
    assert_eq!(trailing.css_text(), "--after: 1;");
}

#[test]
fn descriptor_rule_bindings_expose_native_declarations_and_margin_children() {
    let sheet = sheet(
        r#"@font-face { src: url(http://foo/bar/font.ttf); font-family: Foo; font-weight: bold; }
           @page :first { margin-top: 1px; color: red;
             @top-left { content: "x"; color: red; }
             @bottom-right { margin-top: 4px; bad-descriptor: 1; }
             @not-a-margin { content: "invalid"; }
           }"#,
    );
    let face = sheet.rule_binding_at_path(vec![0]).unwrap();
    assert_eq!(face.rule_type(), CssRuleType::FontFace);
    assert_eq!(
        face.with_font_face(|rule| rule.style_css_text()).unwrap(),
        r#"font-family: Foo; src: url("http://foo/bar/font.ttf"); font-weight: bold;"#
    );
    let page = sheet.rule_binding_at_path(vec![1]).unwrap();
    assert_eq!(page.rule_type(), CssRuleType::Page);
    assert_eq!(page.page_selector_text().as_deref(), Some(":first"));
    assert_eq!(page.declarations().unwrap().css_text(), "margin-top: 1px;");
    assert_eq!(page.child_rule_count(), Some(2));
    let top = page.child(0).unwrap();
    assert_eq!(top.rule_type(), CssRuleType::Margin);
    assert_eq!(top.margin_name().as_deref(), Some("top-left"));
    assert_eq!(
        top.declarations().unwrap().css_text(),
        r#"content: "x"; color: red;"#
    );
    assert_eq!(top.css_text(), r#"@top-left { content: "x"; color: red; }"#);
    let bottom = page.child(1).unwrap();
    assert_eq!(bottom.margin_name().as_deref(), Some("bottom-right"));
    assert_eq!(
        bottom.declarations().unwrap().css_text(),
        "margin-top: 4px;"
    );
}

#[test]
fn keyframe_edits_preserve_selector_matching_and_canonical_declarations() {
    let sheet = sheet(r#"@keyframes "slide show" { from { opacity: 0; } to { opacity: 1; } }"#);
    let frames = sheet.rule_binding_at_path(vec![0]).unwrap();
    assert_eq!(frames.keyframes_name().as_deref(), Some("slide show"));
    assert_eq!(
        frames.css_text(),
        "@keyframes slide\\ show {\n0% { opacity: 0; }\n100% { opacity: 1; }\n}"
    );
    assert_eq!(frames.child_rule_count(), Some(2));
    for (index, selector, text) in [(0, "0%", "opacity: 0;"), (1, "100%", "opacity: 1;")] {
        let frame = frames.child(index).unwrap();
        assert_eq!(frame.rule_type(), CssRuleType::Keyframe);
        assert_eq!(frame.keyframe_selector_text().as_deref(), Some(selector));
        assert_eq!(frame.declarations().unwrap().css_text(), text);
        assert!(frame.child(0).is_none());
    }
    assert_eq!(frames.find_keyframe_rule_index("from"), Some(0));
    assert_eq!(frames.find_keyframe_rule_index("0%"), Some(0));
    assert_eq!(frames.find_keyframe_rule_index("body"), None);

    sheet
        .insert_keyframe_rule(
            &[0],
            "50%, to { opacity: 1; transform: translateX(10px); }",
            2,
        )
        .unwrap();
    sheet.delete_keyframe_rule(&[0], 0).unwrap();
    let frames = sheet.rule_binding_at_path(vec![0]).unwrap();
    assert_eq!(frames.child_rule_count(), Some(2));
    assert_eq!(frames.find_keyframe_rule_index("50%, to"), Some(1));
    assert_eq!(frames.find_keyframe_rule_index("50%, 100%"), Some(1));
    assert_eq!(frames.find_keyframe_rule_index("50%"), None);
    assert_eq!(
        frames.child(1).unwrap().css_text(),
        "50%, 100% { opacity: 1; transform: translateX(10px); }"
    );
}

#[test]
fn grouping_rule_edits_expose_native_children_in_order() {
    let sheet = sheet("@media screen { .one { margin: 0; } }");
    sheet
        .insert_nested_rule(
            &[0],
            "@supports (display: grid) { .two { display: grid; } }",
            1,
            CssRuleType::Media.bit(),
            None,
        )
        .unwrap();
    let media = sheet.rule_binding_at_path(vec![0]).unwrap();
    assert_eq!(media.child_rule_count(), Some(2));
    assert_eq!(
        media.css_text(),
        "@media screen {\n  .one { margin: 0px; }\n  @supports (display: grid) {\n  .two { display: grid; }\n}\n}"
    );
    let first = media.child(0).unwrap();
    assert_eq!(first.style_selector_text().as_deref(), Some(".one"));
    assert_eq!(first.declarations().unwrap().css_text(), "margin: 0px;");
    assert_eq!(first.css_text(), ".one { margin: 0px; }");
    sheet.delete_nested_rule(&[0], 0).unwrap();
    let media = sheet.rule_binding_at_path(vec![0]).unwrap();
    assert_eq!(media.child_rule_count(), Some(1));
    let supports = media.child(0).unwrap();
    assert_eq!(supports.rule_type(), CssRuleType::Supports);
    assert_eq!(
        supports.css_text(),
        "@supports (display: grid) {\n  .two { display: grid; }\n}"
    );
    let second = supports.child(0).unwrap();
    assert_eq!(second.style_selector_text().as_deref(), Some(".two"));
    assert_eq!(second.declarations().unwrap().css_text(), "display: grid;");
    assert_eq!(second.css_text(), ".two { display: grid; }");
}

#[test]
fn nested_declarations_follow_their_enclosing_style_context() {
    let sheet = sheet(
        ".a { --a: 1; & { --c: 1; } --d: 1; @media (width > 100px) { --x: 1; .b { } --z: 1; } --w: 1; }",
    );
    let host = sheet.rule_binding_at_path(vec![0]).unwrap();
    assert_eq!(host.child_rule_count(), Some(4));
    assert_eq!(host.child(0).unwrap().css_text(), "& { --c: 1; }");
    let declarations = host.child(1).unwrap();
    assert_eq!(declarations.rule_type(), CssRuleType::NestedDeclarations);
    assert_eq!(declarations.css_text(), "--d: 1;");
    let media = host.child(2).unwrap();
    assert_eq!(
        media.css_text(),
        "@media (width > 100px) {\n  --x: 1;\n  & .b { }\n  --z: 1;\n}"
    );
    assert_eq!(
        media.child(0).unwrap().rule_type(),
        CssRuleType::NestedDeclarations
    );
    assert_eq!(media.child(1).unwrap().css_text(), "& .b { }");
    assert_eq!(host.child(3).unwrap().css_text(), "--w: 1;");
}

#[test]
fn nested_insert_uses_the_parent_sheet_namespaces() {
    let sheet = sheet(r#"@namespace svg url("http://www.w3.org/2000/svg"); .host {}"#);
    let insert_child = |text| {
        sheet.insert_nested_rule(
            &[1],
            text,
            0,
            CssRuleType::Style.bit(),
            Some(CssRuleType::Style),
        )
    };
    assert!(insert_child("& > missing|path { color: blue; }").is_err());
    insert_child("& > svg|path { color: blue; }").unwrap();
    assert_eq!(
        sheet.rule_binding_at_path(vec![1, 0]).unwrap().css_text(),
        "& > svg|path { color: blue; }"
    );
}

#[test]
fn nested_style_rule_serialization_uses_the_live_rule() {
    assert_eq!(
        inserted_text(
            ".host { color: red; & .child { color: blue } --after: 1 }",
            CssRuleType::Style
        ),
        ".host {\n  color: red;\n  & .child { color: blue; }\n  --after: 1;\n}"
    );
}

#[test]
fn nested_grouping_serialization_uses_the_live_rule() {
    assert_eq!(
        sheet(".host { @media screen { color: red; & .child { color: blue } } }")
            .rule_binding_at_path(vec![0, 0])
            .unwrap()
            .css_text(),
        "@media screen {\n  color: red;\n  & .child { color: blue; }\n}"
    );
}

#[test]
fn inserted_at_rules_expose_the_native_rule_type() {
    assert_eq!(
        insert("@import url(\"a.css\");").unwrap().rule_type(),
        CssRuleType::Import
    );
    assert_eq!(
        insert("@layer A;").unwrap().rule_type(),
        CssRuleType::LayerStatement
    );
    assert_eq!(
        insert("@media screen { body { color: red; } }")
            .unwrap()
            .rule_type(),
        CssRuleType::Media
    );
    assert_eq!(
        insert("@scope (.a) { body { color: red; } }")
            .unwrap()
            .rule_type(),
        CssRuleType::Scope
    );
    assert_eq!(
        insert("@supports (display: grid) { body { display: grid; } }")
            .unwrap()
            .rule_type(),
        CssRuleType::Supports
    );
    assert_eq!(
        insert("@container name (min-width: 100px) { body { color: red; } }")
            .unwrap()
            .rule_type(),
        CssRuleType::Container
    );
    assert_eq!(
        insert("@font-face { font-family: Test; src: url(test.woff2); }")
            .unwrap()
            .rule_type(),
        CssRuleType::FontFace
    );
    assert_eq!(
        insert("@keyframes fade { from { opacity: 0; } to { opacity: 1; } }")
            .unwrap()
            .rule_type(),
        CssRuleType::Keyframes
    );
    assert_eq!(
        insert("@page { margin: 0; }").unwrap().rule_type(),
        CssRuleType::Page
    );
    assert_eq!(
        insert("@namespace svg url(\"http://www.w3.org/2000/svg\");")
            .unwrap()
            .rule_type(),
        CssRuleType::Namespace
    );
    assert_eq!(
        insert("@counter-style thumbs { system: cyclic; symbols: \"*\"; }")
            .unwrap()
            .rule_type(),
        CssRuleType::CounterStyle
    );
    assert_eq!(
        insert("@function --double() { result: 2px; }")
            .unwrap()
            .rule_type(),
        CssRuleType::Function
    );
    assert!(insert(r#"@document url("https://example.test/") { body { color: red; } }"#).is_err());
}

#[test]
fn css_insert_rule_validation_rejects_block_at_rules_without_blocks() {
    assert!(insert("@media bad syntax;").is_err());
    assert!(insert("@media print {}").is_ok());
    assert!(insert("@import url(\"a.css\");").is_ok());
    assert!(insert("@import url(\"a.css\") {}").is_err());
    assert!(insert("@counter-style bad { system: cyclic; }").is_err());
    assert!(insert("@property --bad { syntax: \"<color>\"; inherits: false; }").is_err());
    assert_eq!(
        insert("@function --double() { result: 2px; }")
            .unwrap()
            .rule_type(),
        CssRuleType::Function
    );
    assert!(insert("@function color() { result: red; }").is_err());
    assert!(insert("@function --double(--size <length>: 1px) returns <length> { result: calc(2 * var(--size)); }").is_ok());
    assert!(insert("@function --double(--size <length>: red) {}").is_err());
    assert!(insert("@function --double();").is_err());
    assert!(insert("@function --double() { result: 2px; } @function --again() {}").is_err());
    assert!(insert("@function --double() { result: 2px; } div {}").is_err());
}

#[test]
fn css_insert_rule_validation_accepts_valid_layer_rules_only() {
    for css_text in [
        "@layer A;",
        "@layer A, B, C;",
        "@layer A.A;",
        "@layer A, B.C.D, C;",
        "@layer {}",
        "@layer A {}",
        "@layer A.B {}",
    ] {
        assert!(insert(css_text).is_ok(), "{css_text} should be insertable");
    }

    for css_text in [
        "@layer;",
        "@layer A . A;",
        "@layer A . B {}",
        "@layer A, B, C {}",
    ] {
        assert!(
            insert(css_text).is_err(),
            "{css_text} should not be insertable"
        );
    }
}

#[test]
fn css_insert_rule_validation_accepts_valid_scope_rules_only() {
    for css_text in [
        "@scope (.a) {}",
        "@scope (.a + .b) {}",
        "@scope (.a:hover, #b, div) {}",
        "@scope (.a) to (.b) {}",
        "@scope {}",
        "@scope to (.a) {}",
        "@scope (.a) to (& > &) {}",
        "@scope (.a) to (> .b) {}",
    ] {
        assert!(insert(css_text).is_ok(), "{css_text} should be insertable");
    }

    for css_text in [
        "@scope ();",
        "@scope ();",
        "@scope () {}",
        "@scope div {}",
        "@scope (.a) unknown (.c) {}",
        "@scope (div::before) {}",
        "@scope (.a) to (div::before) {}",
        "@scope (> &) to (>>) {}",
        "@scope to {}",
    ] {
        assert!(
            insert(css_text).is_err(),
            "{css_text} should not be insertable"
        );
    }
}

#[test]
fn css_insert_rule_validation_accepts_valid_container_rules_only() {
    for css_text in [
        "@container (width) {}",
        "@container (width: 100px) {}",
        "@container name (height) {}",
        "@container screen {}",
        "@container --foo {}",
        "@container container, container2 {}",
    ] {
        assert!(insert(css_text).is_ok(), "{css_text} should be insertable");
    }

    for css_text in [
        "@container {}",
        "@container name screen {}",
        "@container screen and (width: 100px) {}",
        "@container foo (width: 100px) garbage {}",
        "@container foo foo not (width) {}",
        "@container inherit not (width) {}",
        "@container none not (width) {}",
    ] {
        assert!(
            insert(css_text).is_err(),
            "{css_text} should not be insertable"
        );
    }
}

#[test]
fn container_rule_css_text_is_canonicalized() {
    assert_eq!(
        inserted_text(
            "@container (width=100px) { #id { color: green } }",
            CssRuleType::Container
        ),
        "@container (width = 100px) {\n  #id { color: green; }\n}"
    );
    assert_eq!(
        inserted_text(
            "@container NAMe   (inline-sizE  < 1300px ) { #id { color: lime } }",
            CssRuleType::Container
        ),
        "@container NAMe (inline-size < 1300px) {\n  #id { color: lime; }\n}"
    );
    assert_eq!(
        inserted_text(
            "@container (width),(height) ,--foo ,--bar { }",
            CssRuleType::Container
        ),
        "@container (width), (height), --foo, --bar {\n}"
    );
}

#[test]
fn namespace_rule_css_text_is_canonicalized() {
    assert_eq!(
        inserted_text("@namespace svg url(http://servo);", CssRuleType::Namespace),
        "@namespace svg url(\"http://servo\");"
    );
    assert_eq!(
        inserted_text("@font-face { font-family: Test; }", CssRuleType::FontFace),
        "@font-face { font-family: Test; }"
    );
}

#[test]
fn layer_rule_css_text_is_canonicalized() {
    assert_eq!(
        inserted_text("@layer A;", CssRuleType::LayerStatement),
        "@layer A;"
    );
    assert_eq!(
        inserted_text("@layer A,B.C.D,C;", CssRuleType::LayerStatement),
        "@layer A, B.C.D, C;"
    );
    assert_eq!(
        inserted_text("@layer {}", CssRuleType::LayerBlock),
        "@layer {\n}"
    );
    assert_eq!(
        inserted_text("@layer A.B {}", CssRuleType::LayerBlock),
        "@layer A.B {\n}"
    );
    assert_eq!(
        inserted_text(r"@layer abc\;oops\!;", CssRuleType::LayerStatement),
        r"@layer abc\;oops\!;"
    );
    assert_eq!(
        inserted_text(r"@layer a\.b.c {}", CssRuleType::LayerBlock),
        "@layer a\\.b.c {\n}"
    );
}

#[test]
fn scope_rule_css_text_is_canonicalized() {
    assert_eq!(
        inserted_text("@scope (.a){}", CssRuleType::Scope),
        "@scope (.a) {\n}"
    );
    assert_eq!(
        inserted_text("@scope (.a)to (.b){}", CssRuleType::Scope),
        "@scope (.a) to (.b) {\n}"
    );
    assert_eq!(inserted_text("@scope{}", CssRuleType::Scope), "@scope {\n}");
    assert_eq!(
        inserted_text(
            "@scope (.a) to (.b) { div { display: block; } }",
            CssRuleType::Scope
        ),
        "@scope (.a) to (.b) {\n  div { display: block; }\n}"
    );
    let binding = insert("@scope (.a) to (> .b) {}").unwrap();
    assert!(binding.condition_text().is_none());
    let bounds = &binding.scope_rule().unwrap().bounds;
    assert_eq!(
        cssparser::ToCss::to_css_string(bounds.start.as_ref().unwrap()),
        ".a"
    );
    assert_eq!(
        cssparser::ToCss::to_css_string(bounds.end.as_ref().unwrap()),
        "> .b"
    );
}

#[test]
fn grouping_rule_css_text_canonicalizes_nested_style_rules() {
    assert_eq!(
        inserted_text(
            "@supports (padding: 0) { dfn { width:0; } @supports (width: 0) { br { height:0; } } }",
            CssRuleType::Supports
        ),
        "@supports (padding: 0) {\n  dfn { width: 0px; }\n  @supports (width: 0) {\n  br { height: 0px; }\n}\n}"
    );
}

#[test]
fn starting_style_rule_accepts_an_empty_prelude_and_rejects_nonempty_preludes() {
    crate::style_engine::ensure_stylo_browser_compat_prefs();

    assert_eq!(
        parsed_top_level_rule_texts("@starting-style {}"),
        ["@starting-style {\n}"]
    );
    for css_text in [
        "@starting-style div {}",
        "@starting-style () {}",
        "@starting-style ( {}",
        "@starting-style }{}",
    ] {
        assert!(
            parsed_top_level_rule_texts(css_text).is_empty(),
            "unexpectedly accepted {css_text:?}"
        );
    }
}

#[test]
fn grouping_rule_serializes_its_page_child_in_stylesheet_form() {
    let css_text =
        r#"@media screen { @page :first { margin-top: 1px; @top-left { content: "x"; } } }"#;
    assert_eq!(
        inserted_text(css_text, CssRuleType::Media),
        "@media screen {\n  @page :first {\n  margin-top: 1px;\n  @top-left { content: \"x\"; }\n}\n}"
    );
}

#[test]
fn keyframes_rule_css_text_canonicalizes_keyframe_declarations() {
    assert_eq!(
        inserted_text(
            "@keyframes foo { from { top: 0; left: 0; } to { top: 100px; left: 100px; } }",
            CssRuleType::Keyframes
        ),
        "@keyframes foo {\n0% { top: 0px; left: 0px; }\n100% { top: 100px; left: 100px; }\n}"
    );
}

#[test]
fn keyframes_default_name_is_reserved_custom_ident() {
    assert!(insert("@keyframes default { from { opacity: 0; } to { opacity: 1; } }").is_err());
    assert_eq!(
        KeyframesName::from_ident("default").to_css_string(),
        "\"default\""
    );
}

#[test]
fn keyframes_reserved_names_are_not_custom_ident_names() {
    for name in [
        "none",
        "initial",
        "inherit",
        "unset",
        "revert",
        "revert-layer",
        "revert-rule",
    ] {
        let css_text = format!("@keyframes {name} {{ from {{ opacity: 0; }} }}");
        assert!(
            insert(&css_text).is_err(),
            "{name} should not be insertable as a bare keyframes name"
        );
        assert_eq!(
            KeyframesName::from_ident(name).to_css_string(),
            format!("\"{name}\"")
        );
    }
}

#[test]
fn keyframes_name_setter_serialization_is_validated_by_stylo() {
    let sheet = sheet("@keyframes original {}");
    sheet.set_keyframes_rule_name(&[0], "slide show").unwrap();
    let rule = sheet.rule_binding_at_path(vec![0]).unwrap();
    assert_eq!(rule.keyframes_name().as_deref(), Some("slide show"));
    assert_eq!(rule.css_text(), "@keyframes slide\\ show {\n}");
}

#[test]
fn descriptor_block_rule_css_text_is_single_line() {
    assert_eq!(
        inserted_text(
            "@font-face {\n src: local(\"foo\");\n font-family: foo;\n}",
            CssRuleType::FontFace
        ),
        "@font-face { font-family: foo; src: local(\"foo\"); }"
    );
    assert_eq!(
        inserted_text(
            "@counter-style foo {\n system: cyclic;\n symbols: \"*\";\n suffix: \" \";\n}",
            CssRuleType::CounterStyle
        ),
        "@counter-style foo { system: cyclic; suffix: \" \"; symbols: \"*\"; }"
    );
}

#[test]
fn property_rules_validate_initial_values_and_serialize_descriptors_in_order() {
    let rule =
        insert(r#"@property --accent { inherits: false; initial-value: red; syntax: "<color>"; }"#)
            .unwrap();
    assert_eq!(rule.rule_type(), CssRuleType::Property);
    assert_eq!(
        rule.css_text(),
        r#"@property --accent { syntax: "<color>"; inherits: false; initial-value: red; }"#
    );
    let property = rule.property_rule().unwrap();
    assert_eq!(property.name.0.to_string(), "accent");
    assert_eq!(
        property
            .descriptors
            .syntax
            .as_ref()
            .unwrap()
            .specified_string(),
        Some("<color>")
    );
    assert!(!property.descriptors.inherits());
    assert_eq!(
        property
            .descriptors
            .initial_value
            .as_ref()
            .unwrap()
            .css_text()
            .trim(),
        "red"
    );
    assert!(
        insert(
            r#"@property --accent { syntax: "<color>"; inherits: false; initial-value: 10px; }"#
        )
        .is_err()
    );
}

#[test]
fn font_feature_values_keep_ordered_native_entries() {
    let rule = insert("@font-feature-values test_family { @annotation { the_first: 6; } @styleset { yo: 7; di: 10 9 4 5; } }").unwrap();
    assert_eq!(rule.rule_type(), CssRuleType::FontFeatureValues);
    assert_eq!(
        rule.css_text(),
        "@font-feature-values test_family {\n@annotation {\nthe_first: 6;\n}\n@styleset {\nyo: 7;\ndi: 10 9 4 5;\n}\n}"
    );
    let features = rule.font_feature_values_rule().unwrap();
    assert_eq!(features.family_names.to_css_string(), "test_family");
    assert_eq!(features.annotation[0].name.to_string(), "the_first");
    assert_eq!(features.annotation[0].value.0, 6);
    assert_eq!(features.styleset[0].name.to_string(), "yo");
    assert_eq!(features.styleset[0].value.0, [7]);
    assert_eq!(features.styleset[1].name.to_string(), "di");
    assert_eq!(features.styleset[1].value.0, [10, 9, 4, 5]);
    assert!(insert("@font-feature-values serif { @annotation { the_first: 6; } }").is_err());
}

#[test]
fn font_feature_values_family_normalization_matches_chromium_raw_string_contract() {
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let cases = [
        (
            "serif, foo bar, changed_family,,",
            "\"serif\", \"foo bar\", changed_family",
        ),
        (
            "SERIF, System-UI, math, default, initial, revert-layer",
            "SERIF, System-UI, \"math\", \"default\", \"initial\", \"revert-layer\"",
        ),
        (
            "foo\\ bar, --custom, -valid, 1bad, _ok, 日本語",
            "\"foo\\\\ bar\", \"--custom\", -valid, \"1bad\", _ok, 日本語",
        ),
        ("\"foo,bar\", baz", "\"\\\"foo\", \"bar\\\"\", baz"),
        ("\"serif\"", "\"\\\"serif\\\"\""),
        ("foo/*x*/bar", "\"foo/*x*/bar\""),
        (r"--, -, café, \66 oo", r#""--", "-", café, "\\66 oo""#),
    ];

    for (input, expected) in cases {
        assert_eq!(
            normalize_cssom_font_feature_values_families(input)
                .iter()
                .map(ToCss::to_css_string)
                .collect::<Vec<_>>()
                .join(", "),
            expected,
            "typed native state diverged for input: {input:?}"
        );
    }
}

#[test]
fn font_feature_values_family_normalization_tracks_enabled_css_wide_keywords() {
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    assert_eq!(
        normalize_cssom_font_feature_values_families("revert-rule, ReVeRt-RuLe")
            .iter()
            .map(ToCss::to_css_string)
            .collect::<Vec<_>>()
            .join(", "),
        r#""revert-rule", "ReVeRt-RuLe""#
    );
}

#[test]
fn page_rule_css_text_uses_the_single_line_cssom_form() {
    let css_text = r#"@page :first { margin-top: 1px; @top-left { content: "x"; color: red; } }"#;
    assert_eq!(inserted_text(css_text, CssRuleType::Page), css_text);
}
