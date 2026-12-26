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
        assert_eq!(binding.snapshot().css_text, expected);
    }
}

#[test]
fn simple_style_rule_snapshot_fields_materialize_without_reparse() {
    let rule_snapshot = insert(".one { color: red; background-image: url(icon.png); }")
        .unwrap()
        .snapshot();
    assert_eq!(rule_snapshot.rule_type, CssRuleType::Style);
    assert_eq!(rule_snapshot.selector_text.as_deref(), Some(".one"));
    assert_eq!(
        rule_snapshot.declaration_text.as_deref(),
        Some(r#"color: red; background-image: url("icon.png");"#)
    );

    assert_eq!(
        rule_snapshot.css_text,
        r#".one { color: red; background-image: url("icon.png"); }"#
    );
}

#[test]
fn nested_style_rule_snapshot_fields_materialize_without_reparse() {
    let rule_snapshot = insert(".host { color: red; & .child { color: blue; } --after: 1; }")
        .unwrap()
        .snapshot();
    assert_eq!(rule_snapshot.rule_type, CssRuleType::Style);
    assert_eq!(rule_snapshot.selector_text.as_deref(), Some(".host"));
    assert!(!rule_snapshot.child_rules.is_empty());
    assert_eq!(
        rule_snapshot.declaration_text.as_deref(),
        Some("color: red;")
    );
    assert_eq!(
        rule_snapshot.child_rules[0].css_text,
        "& .child { color: blue; }"
    );
    assert_eq!(rule_snapshot.child_rules[1].css_text, "--after: 1;");

    assert_eq!(
        rule_snapshot.css_text,
        ".host {\n  color: red;\n  & .child { color: blue; }\n  --after: 1;\n}"
    );
}

#[test]
fn descriptor_rule_snapshots_expose_declaration_fields() {
    let sheet = sheet(
        r#"@font-face { font-family: Foo; src: local(Foo); } @page :first { margin-top: 1px; @top-left { content: "x"; } }"#,
    );
    let rule_snapshots =
        [0, 1].map(|index| sheet.rule_binding_at_path(vec![index]).unwrap().snapshot());

    assert_eq!(rule_snapshots[0].rule_type, CssRuleType::FontFace);
    assert_eq!(
        rule_snapshots[0].declaration_text.as_deref(),
        Some("font-family: Foo; src: local(Foo);")
    );
    assert_eq!(rule_snapshots[1].rule_type, CssRuleType::Page);
    assert_eq!(rule_snapshots[1].selector_text.as_deref(), Some(":first"));
    assert_eq!(
        rule_snapshots[1].declaration_text.as_deref(),
        Some("margin-top: 1px;")
    );
    assert_eq!(
        rule_snapshots[1].child_rules[0].rule_type,
        CssRuleType::Margin
    );
    assert_eq!(
        rule_snapshots[1].child_rules[0].declaration_text.as_deref(),
        Some(r#"content: "x";"#)
    );
}

#[test]
fn css_keyframes_rule_child_snapshots_use_native_rule_children() {
    let child_rules = insert("@keyframes slide { from { opacity: 0; } to { opacity: 1; } }")
        .unwrap()
        .snapshot()
        .child_rules;

    assert_eq!(
        child_rules
            .iter()
            .map(|rule| rule.css_text.as_str())
            .collect::<Vec<_>>(),
        ["0% { opacity: 0; }", "100% { opacity: 1; }"]
    );
    assert_eq!(child_rules[0].selector_text.as_deref(), Some("0%"));
    assert_eq!(
        child_rules[0].declaration_text.as_deref(),
        Some("opacity: 0;")
    );
    assert_eq!(child_rules[1].selector_text.as_deref(), Some("100%"));
    assert_eq!(
        child_rules[1].declaration_text.as_deref(),
        Some("opacity: 1;")
    );
    assert!(child_rules.iter().all(|rule| rule.child_rules.is_empty()));
}

#[test]
fn insert_rule_accepts_exactly_one_style_rule() {
    let rule = insert(".one { color: red; }").unwrap();
    assert_eq!(rule.style_selector_text().as_deref(), Some(".one"));
    assert_eq!(
        rule.snapshot().declaration_text.as_deref(),
        Some("color: red;")
    );
    assert_eq!(rule.css_text(), ".one { color: red; }");
    assert!(insert(".one { color: red; } .two { color: blue; }").is_err());
}

#[test]
fn css_grouping_rule_child_snapshots_use_native_rule_children() {
    let child_rules = insert("@media screen { .one { color: red; } @supports (display: grid) { .two { display: grid; } } }").unwrap().snapshot().child_rules;

    assert_eq!(
        child_rules
            .iter()
            .map(|rule| rule.css_text.as_str())
            .collect::<Vec<_>>(),
        [
            ".one { color: red; }",
            "@supports (display: grid) {\n  .two { display: grid; }\n}",
        ]
    );
    assert_eq!(
        child_rules[1].child_rules[0].css_text,
        ".two { display: grid; }"
    );
}

#[test]
fn css_grouping_rule_child_snapshots_use_stylo_page_margin_children() {
    let child_rules =
        insert(r#"@page :first { margin-top: 1px; @top-left { content: "x"; color: red; } }"#)
            .unwrap()
            .snapshot()
            .child_rules;

    assert_eq!(
        child_rules
            .iter()
            .map(|rule| rule.css_text.as_str())
            .collect::<Vec<_>>(),
        [r#"@top-left { content: "x"; color: red; }"#]
    );
}

#[test]
fn css_style_rule_child_snapshots_use_stylo_stylesheet_context() {
    let child_rules = sheet(".a { --a: 1; & { --c: 1; } --d: 1; @media (width > 100px) { --x: 1; .b { } --z: 1; } --w: 1; }").rule_binding_at_path(vec![0]).unwrap().snapshot().child_rules;

    assert_eq!(
        child_rules
            .iter()
            .map(|rule| rule.css_text.as_str())
            .collect::<Vec<_>>(),
        [
            "& { --c: 1; }",
            "--d: 1;",
            "@media (width > 100px) {\n  --x: 1;\n  & .b { }\n  --z: 1;\n}",
            "--w: 1;",
        ]
    );
    assert_eq!(child_rules[1].rule_type, CssRuleType::NestedDeclarations);
    assert_eq!(
        child_rules[2].child_rules[0].rule_type,
        CssRuleType::NestedDeclarations
    );
    assert_eq!(child_rules[2].child_rules[1].css_text, "& .b { }");
}

#[test]
fn css_style_rule_child_snapshots_use_parent_namespace_context() {
    let child_rules = sheet(r#"@namespace svg url("http://www.w3.org/2000/svg"); .host { & > svg|path { color: blue; } }"#).rule_binding_at_path(vec![1]).unwrap().snapshot().child_rules;

    assert_eq!(
        child_rules
            .iter()
            .map(|rule| rule.css_text.as_str())
            .collect::<Vec<_>>(),
        ["& > svg|path { color: blue; }"]
    );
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
    let view = insert("@scope (.a) to (> .b) {}")
        .unwrap()
        .condition_rule_read()
        .expect("scope rule view");
    assert_eq!(view.scope_start.as_deref(), Some(".a"));
    assert_eq!(view.scope_end.as_deref(), Some("> .b"));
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
fn grouping_rule_css_text_uses_stylo_rule_view_serialization() {
    let css_text = "@media screen { .one { margin: 0; } @supports (display: grid) { .two { display: grid; } } }";
    let stylo_css_text = style::moli_rule_tree::parse_stylesheet_rule_views(css_text)
        .into_iter()
        .next()
        .expect("media rule should parse")
        .css_text;

    assert_eq!(inserted_text(css_text, CssRuleType::Media), stylo_css_text);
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
fn grouping_rule_css_text_uses_stylo_page_rule_child_serialization() {
    let css_text =
        r#"@media screen { @page :first { margin-top: 1px; @top-left { content: "x"; } } }"#;
    let stylo_css_text = style::moli_rule_tree::parse_stylesheet_rule_views(css_text)
        .into_iter()
        .next()
        .expect("media rule should parse")
        .css_text;

    assert_eq!(inserted_text(css_text, CssRuleType::Media), stylo_css_text);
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
fn property_rule_css_text_uses_stylo_rule_view_serialization() {
    let css_text =
        r#"@property --accent { inherits: false; initial-value: red; syntax: "<color>"; }"#;
    let stylo_css_text = style::moli_rule_tree::parse_stylesheet_rule_views(css_text)
        .into_iter()
        .next()
        .expect("property rule should parse")
        .css_text;

    assert_eq!(
        inserted_text(css_text, CssRuleType::Property),
        stylo_css_text
    );
}

#[test]
fn font_feature_values_rule_css_text_uses_stylo_rule_view_serialization() {
    let css_text = "@font-feature-values test_family { @annotation { the_first: 6; } @styleset { yo: 7; di: 10 9 4 5; } }";
    let stylo_css_text = style::moli_rule_tree::parse_stylesheet_rule_views(css_text)
        .into_iter()
        .next()
        .expect("font-feature-values rule should parse")
        .css_text;

    assert_eq!(
        inserted_text(css_text, CssRuleType::FontFeatureValues),
        stylo_css_text
    );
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
