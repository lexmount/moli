use super::{
    Attribute, CustomElementState, Element, html_element_interface_name,
    mathml_element_interface_name, svg_element_interface_name,
};
use crate::native::{DomStringValue, NativeNodeId};

#[test]
fn media_volume_assignments_compare_the_initial_playback_volume() {
    for kind in ["audio", "video"] {
        let mut media = Element::new_html(kind);
        assert_eq!(media.media_volume(), 1.0);
        assert!(!media.set_media_volume(1.0));
        assert!(!media.set_media_volume(1.0));
        assert!(media.set_media_volume(0.7));
        assert_eq!(media.media_volume(), 0.7);
        assert!(!media.set_media_volume(0.7));
        assert!(media.set_media_volume(1.0));
        assert!(!media.set_media_volume(1.0));
        assert!(media.set_media_volume(0.0));
        assert!(!media.set_media_volume(-0.0));
        assert_eq!(media.media_volume(), 0.0);
    }
}

#[test]
fn media_muted_uses_default_attributes_until_the_explicit_setter_runs() {
    for kind in ["audio", "video"] {
        let mut namespaced = Element::new_html(kind);
        namespaced.set_attribute_ns("muted".into(), "urn:custom".into(), None, String::new());
        assert!(
            !namespaced.media_muted(),
            "only the unnamespaced HTML content attribute applies"
        );
        let mut media = Element::new_html(kind);
        assert!(!media.media_muted());
        media.set_attribute("muted".into(), String::new(), None, String::new());
        assert!(media.media_muted());
        assert!(
            media.set_media_muted(true),
            "replacing the default state is a mute-state change"
        );
        media.remove_attribute("muted");
        assert!(
            media.media_muted(),
            "an explicit preference overrides attribute removal"
        );
        assert!(media.set_media_muted(false));
        media.set_attribute("muted".into(), String::new(), None, String::new());
        assert!(
            !media.media_muted(),
            "an explicit false overrides the default attribute"
        );

        let mut initial = Element::new_html(kind);
        assert!(initial.set_media_muted(false));
        assert!(!initial.set_media_muted(false));
        initial.set_attribute("muted".into(), String::new(), None, String::new());
        assert!(
            !initial.media_muted(),
            "an initial equal-value setter must still latch the preference"
        );
    }
    let mut div = Element::new_html("div");
    div.set_attribute("muted".into(), String::new(), None, String::new());
    assert!(
        !div.media_muted(),
        "a muted attribute does not make ordinary elements media"
    );
}

#[test]
fn script_attribute_writes_drop_parser_locations_even_for_identical_values() {
    for mode in ["string", "utf16", "namespace", "namespace-utf16"] {
        let mut element = Element::new_html("button");
        let attribute = Attribute::new("onclick".into(), String::new(), None, "let = ;".into());
        let location = std::sync::Arc::new(crate::native::SourceLocation::new(
            "https://parser.test/original.html",
            12,
            34,
        ));
        assert!(element.set_attribute_from_parser(&attribute, Some(location)));
        assert_eq!(
            element
                .attribute_source_location("", "onclick")
                .unwrap()
                .line,
            12
        );
        let changed = match mode {
            "string" => {
                element.set_attribute("onclick".into(), String::new(), None, "let = ;".into())
            }
            "utf16" => element.set_attribute_utf16_units(
                "onclick".into(),
                String::new(),
                None,
                "let = ;".into(),
                "let = ;".encode_utf16().collect(),
            ),
            "namespace" => {
                element.set_attribute_ns("onclick".into(), String::new(), None, "let = ;".into())
            }
            _ => element.set_attribute_ns_utf16_units(
                "onclick".into(),
                String::new(),
                None,
                "let = ;".into(),
                "let = ;".encode_utf16().collect(),
            ),
        };
        assert!(
            !changed,
            "{mode}: source metadata is not a DOM value mutation"
        );
        assert_eq!(element.attribute("onclick"), Some("let = ;"));
        assert!(
            element.attribute_source_location("", "onclick").is_none(),
            "{mode}"
        );
    }
}

#[test]
fn handler_locations_are_discarded_by_removal_and_native_clone_attribute_steps() {
    use crate::native::{DomHost, NativeDom, ParserAttributes, SourceLocation};

    let location = std::sync::Arc::new(SourceLocation::new("https://parser.test/", 12, 34));
    let attribute = Attribute::new("onclick".into(), String::new(), None, "let = ;".into());
    for namespaced in [false, true] {
        let mut element = Element::new_html("button");
        assert!(!element.rare_data.is_materialized());
        element.set_attribute_from_parser(&attribute, Some(location.clone()));
        assert!(element.rare_data.is_materialized());
        assert!(if namespaced {
            element.remove_attribute_ns("", "onclick")
        } else {
            element.remove_attribute("onclick")
        });
        assert!(element.attribute_source_location("", "onclick").is_none());
        assert!(!element.rare_data.is_materialized());
        element.set_attribute("onclick".into(), String::new(), None, "return true".into());
        assert!(element.attribute_source_location("", "onclick").is_none());
    }

    let mut host = DomHost::from_dom(NativeDom::new_html(
        url::Url::parse("https://clone.test/").unwrap(),
    ));
    let original = host.create_element("button");
    host.add_attrs_if_missing_for_parser(
        original,
        ParserAttributes::new(vec![attribute], Some(location)),
    );
    let cloned = host.clone_node(original, true).unwrap();
    let original = host.node(original).unwrap().as_element().unwrap();
    let cloned = host.node(cloned).unwrap().as_element().unwrap();
    assert!(original.attribute_source_location("", "onclick").is_some());
    assert!(cloned.attribute_source_location("", "onclick").is_none());
    assert_eq!(original.attribute("onclick"), cloned.attribute("onclick"));
}

#[test]
fn ordinary_elements_keep_control_state_unmaterialized_until_needed() {
    let mut div = Element::new_html("div");
    assert!(!div.rare_data.is_materialized());

    // Reading default state must not allocate an element-owned rare payload.
    assert_eq!(div.scroll_top(), 0.0);
    assert!(!div.set_scroll_top(0.0));
    assert!(!div.set_scroll_left(0.0));
    assert!(!div.set_cryptographic_nonce(None));
    assert!(!div.popover_open());
    assert!(div.custom_states().is_empty());
    assert!(!div.rare_data.is_materialized());

    // Unrelated parser/DOM attributes must stay on the common element path.
    assert!(div.set_attribute("class".to_owned(), String::new(), None, "card".to_owned(),));
    assert!(!div.rare_data.is_materialized());

    assert!(div.set_scroll_top(12.0));
    assert_eq!(div.scroll_top(), 12.0);
    assert!(div.rare_data.is_materialized());
}

#[test]
fn prefix_lifetime_is_independent_of_other_rare_fields_and_clones() {
    let mut original = Element::new(
        "leaf".to_owned(),
        "urn:tree".to_owned(),
        Some("long-prefix".to_owned()),
        Vec::new(),
    );
    let mut cloned = original.clone();
    assert!(original.rare_data.is_materialized());
    assert!(!original.set_prefix(Some("long-prefix".to_owned())));
    assert!(original.set_prefix(None));
    assert!(!original.rare_data.is_materialized());
    assert_eq!(original.qualified_name(), "leaf");
    assert_eq!(cloned.prefix(), Some("long-prefix"));
    assert_eq!(cloned.qualified_name(), "long-prefix:leaf");
    assert!(cloned.set_custom_element_is_name(Some("x-leaf".into())));
    assert!(cloned.set_prefix(None));
    assert_eq!(
        cloned
            .custom_element_is_name()
            .and_then(|name| name.as_str()),
        Some("x-leaf")
    );

    // An explicit empty prefix is still observable through prefix(), even
    // though it does not contribute a colon to the qualified name.
    assert!(cloned.set_prefix(Some(String::new())));
    assert!(cloned.set_custom_element_is_name(None));
    assert_eq!(cloned.prefix(), Some(""));
    assert_eq!(cloned.qualified_name(), "leaf");
    assert!(cloned.set_prefix(None));
    assert!(!cloned.rare_data.is_materialized());
}

#[test]
fn html_creation_folds_ascii_only_and_cloning_the_name_starts_fresh() {
    let mut source = Element::new_html("An-EXAMPLE-Élément");
    assert_eq!(source.local_name(), "an-example-Élément");
    assert_eq!(source.namespace(), "http://www.w3.org/1999/xhtml");
    assert_eq!(source.custom_element_state(), CustomElementState::Undefined);
    assert!(source.set_prefix(Some("MiXeD".to_owned())));
    assert!(source.set_attribute("id".to_owned(), String::new(), None, "source".to_owned()));
    assert!(source.set_scroll_left(17.0));
    let copy = source.clone_name_only();
    assert_eq!(copy.qualified_name(), "MiXeD:an-example-Élément");
    assert_eq!(copy.custom_element_state(), CustomElementState::Undefined);
    assert!(!copy.has_attributes());
    assert_eq!(copy.scroll_left(), 0.0);
}

#[test]
fn namespaced_utf16_values_track_code_unit_changes_and_release_rare_data() {
    let mut element = Element::new_html("div");
    let write = |element: &mut Element, units: Vec<u16>| {
        element.set_attribute_ns_utf16_units(
            "value".to_owned(),
            "urn:value".to_owned(),
            Some("p".to_owned()),
            String::from_utf16_lossy(&units),
            units,
        )
    };

    // Valid pairs need no sidecar; both lone surrogates serialize to U+FFFD but
    // are distinct DOMString values and must count as separate native writes.
    assert!(write(&mut element, vec![0xD800, 0xDC00]));
    assert!(!element.rare_data.is_materialized());
    assert!(write(&mut element, vec![0xD800]));
    assert!(element.rare_data.is_materialized());
    assert!(!write(&mut element, vec![0xD800]));
    assert!(write(&mut element, vec![0xDC00]));
    assert_eq!(
        element.attribute_ns_utf16_units("urn:value", "value"),
        Some([0xDC00].as_slice())
    );
    assert!(element.set_attribute_ns(
        "value".to_owned(),
        "urn:value".to_owned(),
        Some("p".to_owned()),
        "\u{FFFD}".to_owned(),
    ));
    assert_eq!(element.attribute_ns_utf16_units("urn:value", "value"), None);
    assert!(!element.rare_data.is_materialized());

    assert!(write(&mut element, vec![0xD800]));
    assert!(element.remove_attribute_ns("urn:value", "value"));
    assert!(!element.rare_data.is_materialized());
}

#[test]
fn stateful_element_kinds_materialize_control_state_during_construction() {
    for local_name in ["input", "textarea", "option", "audio", "video", "script"] {
        let element = Element::new_html(local_name);
        assert!(
            element.rare_data.is_materialized(),
            "{local_name} requires initial control state"
        );
    }
}

#[test]
fn nonce_attribute_materializes_rare_state_without_affecting_unrelated_attributes() {
    let mut div = Element::new_html("div");
    assert!(div.set_attribute("nonce".to_owned(), String::new(), None, "token".to_owned(),));
    assert_eq!(div.cryptographic_nonce(), Some("token"));
    assert!(div.rare_data.is_materialized());

    assert!(div.remove_attribute("nonce"));
    assert_eq!(div.cryptographic_nonce(), None);
}

#[test]
fn cloned_elements_do_not_share_materialized_rare_state() {
    let mut original = Element::new_html("div");
    assert!(original.set_scroll_top(12.0));
    assert!(original.set_custom_element_is_name(Some("fancy-div".into())));

    let mut cloned = original.clone();
    assert!(cloned.set_scroll_top(24.0));
    assert!(cloned.set_custom_element_is_name(Some("other-div".into())));

    assert_eq!(original.scroll_top(), 12.0);
    assert_eq!(cloned.scroll_top(), 24.0);
    assert_eq!(
        original
            .custom_element_is_name()
            .and_then(DomStringValue::as_str),
        Some("fancy-div")
    );
    assert_eq!(
        cloned
            .custom_element_is_name()
            .and_then(DomStringValue::as_str),
        Some("other-div")
    );
}

#[test]
fn custom_element_is_name_uses_and_releases_rare_data() {
    let mut button = Element::new_html("button");
    assert!(!button.rare_data.is_materialized());

    assert!(button.set_custom_element_is_name(Some("fancy-button".into())));
    assert_eq!(
        button
            .custom_element_is_name()
            .and_then(DomStringValue::as_str),
        Some("fancy-button")
    );
    assert!(button.rare_data.is_materialized());

    assert!(button.set_custom_element_is_name(None));
    assert_eq!(button.custom_element_is_name(), None);
    assert!(!button.rare_data.is_materialized());
}

#[test]
fn custom_element_is_name_compares_original_utf16_and_clones_rare_state() {
    let mut element = Element::new_html("button");
    let high = DomStringValue::from_utf16(&[0xd800]);
    let other = DomStringValue::from_utf16(&[0xd801]);
    assert!(element.set_custom_element_is_name(Some(high.clone())));
    assert!(!element.set_custom_element_is_name(Some(high.clone())));
    let cloned = element.clone();
    assert!(element.set_custom_element_is_name(Some(other.clone())));
    assert_eq!(cloned.custom_element_is_name(), Some(&high));
    assert_eq!(element.custom_element_is_name(), Some(&other));
    assert!(element.custom_element_is_name().unwrap().as_str().is_none());
    assert!(element.set_custom_element_is_name(Some("\u{fffd}".into())));
    assert!(element.set_custom_element_is_name(None));
    assert!(!element.rare_data.is_materialized());
}

#[test]
fn parser_associated_form_owner_uses_and_releases_rare_data() {
    let mut button = Element::new_html("button");
    let owner = NativeNodeId::new(42);
    assert!(!button.rare_data.is_materialized());

    assert!(button.set_parser_associated_form_owner(Some(owner)));
    assert_eq!(button.parser_associated_form_owner(), Some(owner));
    assert!(button.rare_data.is_materialized());

    assert!(button.set_parser_associated_form_owner(None));
    assert_eq!(button.parser_associated_form_owner(), None);
    assert!(!button.rare_data.is_materialized());
}

#[test]
fn custom_element_state_uses_and_releases_rare_data() {
    let mut div = Element::new_html("div");
    assert_eq!(div.custom_element_state(), CustomElementState::Uncustomized);
    assert!(!div.rare_data.is_materialized());

    assert!(div.set_custom_element_state(CustomElementState::Undefined));
    assert_eq!(div.custom_element_state(), CustomElementState::Undefined);
    assert!(div.rare_data.is_materialized());

    assert!(div.set_custom_element_state(CustomElementState::Custom));
    assert_eq!(div.custom_element_state(), CustomElementState::Custom);

    assert!(div.set_custom_element_state(CustomElementState::Uncustomized));
    assert!(!div.rare_data.is_materialized());
}

#[test]
fn custom_element_candidates_materialize_their_initial_state() {
    let autonomous = Element::new_html("fancy-card");
    assert_eq!(
        autonomous.custom_element_state(),
        CustomElementState::Undefined
    );
    assert!(autonomous.rare_data.is_materialized());

    let customized_builtin = Element::new(
        "button".to_owned(),
        "http://www.w3.org/1999/xhtml".to_owned(),
        None,
        vec![Attribute::new(
            "is".to_owned(),
            String::new(),
            None,
            "fancy-button".to_owned(),
        )],
    );
    assert_eq!(
        customized_builtin.custom_element_state(),
        CustomElementState::Undefined
    );
    assert!(customized_builtin.rare_data.is_materialized());
}

#[test]
fn template_contents_uses_and_releases_rare_data() {
    let mut template = Element::new_html("template");
    let contents = NativeNodeId::new(7);
    assert_eq!(template.template_contents(), None);
    assert!(!template.rare_data.is_materialized());

    template.set_template_contents(Some(contents));
    assert_eq!(template.template_contents(), Some(contents));
    assert!(template.rare_data.is_materialized());

    template.set_template_contents(None);
    assert_eq!(template.template_contents(), None);
    assert!(!template.rare_data.is_materialized());
}

#[test]
fn element_reference_state_is_owned_by_the_content_attribute() {
    let mut element = Element::new_html("div");
    assert!(element.set_attribute("commandfor".to_owned(), String::new(), None, String::new(),));
    element.set_explicit_element_references("commandfor", vec![NativeNodeId::new(7)]);

    assert!(!element.set_attribute("commandfor".to_owned(), String::new(), None, String::new(),));
    assert_eq!(element.explicit_element_references("commandfor"), None);

    element.set_explicit_element_references("commandfor", vec![NativeNodeId::new(8)]);
    assert!(element.set_attribute_ns(
        "commandfor".to_owned(),
        "urn:example".to_owned(),
        Some("x".to_owned()),
        "foreign".to_owned(),
    ));
    assert_eq!(
        element.explicit_element_references("commandfor"),
        Some([NativeNodeId::new(8)].as_slice())
    );

    assert!(element.remove_attribute("commandfor"));
    assert_eq!(element.explicit_element_references("commandfor"), None);

    assert!(element.set_attribute(
        "popovertarget".to_owned(),
        String::new(),
        None,
        String::new(),
    ));
    element.set_explicit_element_references("popovertarget", vec![NativeNodeId::new(9)]);
    assert!(!element.set_attribute(
        "popovertarget".to_owned(),
        String::new(),
        None,
        String::new(),
    ));
    assert_eq!(element.explicit_element_references("popovertarget"), None);
}

#[test]
fn aria_element_reference_state_is_owned_by_the_content_attribute() {
    let mut element = Element::new_html("div");
    assert!(element.set_attribute(
        "aria-controls".to_owned(),
        String::new(),
        None,
        String::new(),
    ));
    element.set_explicit_element_references("aria-controls", vec![NativeNodeId::new(7)]);

    assert!(!element.set_attribute(
        "aria-controls".to_owned(),
        String::new(),
        None,
        String::new(),
    ));
    assert_eq!(element.explicit_element_references("aria-controls"), None);

    element.set_explicit_element_references("aria-controls", vec![NativeNodeId::new(8)]);
    assert!(element.set_attribute_ns(
        "aria-controls".to_owned(),
        "urn:example".to_owned(),
        Some("x".to_owned()),
        "foreign".to_owned(),
    ));
    assert_eq!(
        element.explicit_element_references("aria-controls"),
        Some([NativeNodeId::new(8)].as_slice())
    );

    assert!(element.remove_attribute("aria-controls"));
    assert_eq!(element.explicit_element_references("aria-controls"), None);
}

#[test]
fn html_element_interface_name_covers_replay_tags() {
    assert_eq!(html_element_interface_name("meta"), "HTMLMetaElement");
    assert_eq!(html_element_interface_name("span"), "HTMLSpanElement");
    assert_eq!(
        html_element_interface_name("tbody"),
        "HTMLTableSectionElement"
    );
    assert_eq!(html_element_interface_name("tr"), "HTMLTableRowElement");
    assert_eq!(html_element_interface_name("slot"), "HTMLSlotElement");
    assert_eq!(html_element_interface_name("applet"), "HTMLUnknownElement");
    assert_eq!(html_element_interface_name("menubar"), "HTMLMenuBarElement");
    assert_eq!(html_element_interface_name("submenu"), "HTMLSubMenuElement");
    assert_eq!(
        html_element_interface_name("menuitem"),
        "HTMLUnknownElement"
    );
    assert_eq!(html_element_interface_name("section"), "HTMLElement");
    assert_eq!(html_element_interface_name("basefont"), "HTMLElement");
    assert_eq!(html_element_interface_name("wbr"), "HTMLElement");
    assert_eq!(html_element_interface_name("unknown"), "HTMLUnknownElement");
    assert_eq!(html_element_interface_name("hi"), "HTMLUnknownElement");
    assert_eq!(html_element_interface_name("x-foo"), "HTMLElement");
    assert_eq!(html_element_interface_name("sPan"), "HTMLUnknownElement");
    assert_eq!(html_element_interface_name("x-Foo"), "HTMLUnknownElement");
    assert_eq!(html_element_interface_name("x-名"), "HTMLElement");
}

#[test]
fn svg_element_interface_name_specializes_standard_elements() {
    assert_eq!(svg_element_interface_name("a"), "SVGAElement");
    assert_eq!(svg_element_interface_name("circle"), "SVGCircleElement");
    assert_eq!(svg_element_interface_name("clipPath"), "SVGClipPathElement");
    assert_eq!(svg_element_interface_name("defs"), "SVGDefsElement");
    assert_eq!(svg_element_interface_name("desc"), "SVGDescElement");
    assert_eq!(svg_element_interface_name("ellipse"), "SVGEllipseElement");
    assert_eq!(svg_element_interface_name("feBlend"), "SVGFEBlendElement");
    assert_eq!(
        svg_element_interface_name("feColorMatrix"),
        "SVGFEColorMatrixElement"
    );
    assert_eq!(
        svg_element_interface_name("feComposite"),
        "SVGFECompositeElement"
    );
    assert_eq!(
        svg_element_interface_name("feConvolveMatrix"),
        "SVGFEConvolveMatrixElement"
    );
    assert_eq!(
        svg_element_interface_name("feDiffuseLighting"),
        "SVGFEDiffuseLightingElement"
    );
    assert_eq!(
        svg_element_interface_name("feDisplacementMap"),
        "SVGFEDisplacementMapElement"
    );
    assert_eq!(
        svg_element_interface_name("feDistantLight"),
        "SVGFEDistantLightElement"
    );
    assert_eq!(
        svg_element_interface_name("feDropShadow"),
        "SVGFEDropShadowElement"
    );
    assert_eq!(svg_element_interface_name("feFuncA"), "SVGFEFuncAElement");
    assert_eq!(svg_element_interface_name("feFuncB"), "SVGFEFuncBElement");
    assert_eq!(svg_element_interface_name("feFuncG"), "SVGFEFuncGElement");
    assert_eq!(svg_element_interface_name("feFuncR"), "SVGFEFuncRElement");
    assert_eq!(
        svg_element_interface_name("feGaussianBlur"),
        "SVGFEGaussianBlurElement"
    );
    assert_eq!(
        svg_element_interface_name("feMorphology"),
        "SVGFEMorphologyElement"
    );
    assert_eq!(svg_element_interface_name("feOffset"), "SVGFEOffsetElement");
    assert_eq!(
        svg_element_interface_name("fePointLight"),
        "SVGFEPointLightElement"
    );
    assert_eq!(
        svg_element_interface_name("feSpecularLighting"),
        "SVGFESpecularLightingElement"
    );
    assert_eq!(
        svg_element_interface_name("feSpotLight"),
        "SVGFESpotLightElement"
    );
    assert_eq!(
        svg_element_interface_name("feTurbulence"),
        "SVGFETurbulenceElement"
    );
    assert_eq!(svg_element_interface_name("filter"), "SVGFilterElement");
    assert_eq!(
        svg_element_interface_name("foreignObject"),
        "SVGForeignObjectElement"
    );
    assert_eq!(svg_element_interface_name("g"), "SVGGElement");
    assert_eq!(svg_element_interface_name("image"), "SVGImageElement");
    assert_eq!(svg_element_interface_name("line"), "SVGLineElement");
    assert_eq!(
        svg_element_interface_name("linearGradient"),
        "SVGLinearGradientElement"
    );
    assert_eq!(svg_element_interface_name("metadata"), "SVGMetadataElement");
    assert_eq!(svg_element_interface_name("marker"), "SVGMarkerElement");
    assert_eq!(svg_element_interface_name("mask"), "SVGMaskElement");
    assert_eq!(svg_element_interface_name("path"), "SVGPathElement");
    assert_eq!(svg_element_interface_name("pattern"), "SVGPatternElement");
    assert_eq!(svg_element_interface_name("polygon"), "SVGPolygonElement");
    assert_eq!(svg_element_interface_name("polyline"), "SVGPolylineElement");
    assert_eq!(
        svg_element_interface_name("radialGradient"),
        "SVGRadialGradientElement"
    );
    assert_eq!(svg_element_interface_name("rect"), "SVGRectElement");
    assert_eq!(svg_element_interface_name("script"), "SVGScriptElement");
    assert_eq!(svg_element_interface_name("stop"), "SVGStopElement");
    assert_eq!(svg_element_interface_name("svg"), "SVGSVGElement");
    assert_eq!(svg_element_interface_name("symbol"), "SVGSymbolElement");
    assert_eq!(svg_element_interface_name("text"), "SVGTextElement");
    assert_eq!(svg_element_interface_name("textPath"), "SVGTextPathElement");
    assert_eq!(svg_element_interface_name("title"), "SVGTitleElement");
    assert_eq!(svg_element_interface_name("tspan"), "SVGTSpanElement");
    assert_eq!(svg_element_interface_name("use"), "SVGUseElement");
    assert_eq!(svg_element_interface_name("view"), "SVGViewElement");
    assert_eq!(svg_element_interface_name("style"), "SVGStyleElement");
    assert_eq!(svg_element_interface_name("custom"), "SVGElement");
}

#[test]
fn svg_text_content_role_covers_text_tspan_and_text_path() {
    for local_name in ["text", "tspan", "textPath"] {
        let element = Element::new(
            local_name.to_owned(),
            "http://www.w3.org/2000/svg".to_owned(),
            None,
            Vec::new(),
        );
        assert!(element.is_svg_text_content_element(), "{local_name}");
    }

    for (namespace, local_name) in [
        ("http://www.w3.org/2000/svg", "textpath"),
        ("http://www.w3.org/1999/xhtml", "text"),
    ] {
        let element = Element::new(
            local_name.to_owned(),
            namespace.to_owned(),
            None,
            Vec::new(),
        );
        assert!(
            !element.is_svg_text_content_element(),
            "{namespace} {local_name}"
        );
    }
}

#[test]
fn mathml_element_interface_name_distinguishes_lowercase_anchors() {
    assert_eq!(mathml_element_interface_name("a"), "MathMLAnchorElement");
    assert_eq!(mathml_element_interface_name("A"), "MathMLElement");
    assert_eq!(mathml_element_interface_name("math"), "MathMLElement");
    assert_eq!(mathml_element_interface_name("mrow"), "MathMLElement");
}

#[test]
fn tag_name_matching_uses_qualified_name_for_prefixed_elements() {
    let html_prefixed = Element::new(
        "aÇ".to_owned(),
        "http://www.w3.org/1999/xhtml".to_owned(),
        Some("test".to_owned()),
        Vec::new(),
    );

    assert!(html_prefixed.matches_tag_name("test:aÇ"));
    assert!(html_prefixed.matches_tag_name("TEST:AÇ"));
    assert!(!html_prefixed.matches_tag_name("test:aç"));
    assert!(!html_prefixed.matches_tag_name("aÇ"));

    let foreign_prefixed = Element::new(
        "st".to_owned(),
        "urn:moli:test".to_owned(),
        Some("te".to_owned()),
        Vec::new(),
    );

    assert!(foreign_prefixed.matches_tag_name("te:st"));
    assert!(!foreign_prefixed.matches_tag_name("st"));
    assert!(!foreign_prefixed.matches_tag_name("TE:ST"));
}

#[test]
fn set_attribute_preserves_existing_prefix_on_update() {
    let mut element = Element::new(
        "g".to_owned(),
        "http://www.w3.org/2000/svg".to_owned(),
        Some("svg".to_owned()),
        vec![Attribute::new(
            "kind".to_owned(),
            "urn:moli:test".to_owned(),
            Some("lm".to_owned()),
            "before".to_owned(),
        )],
    );

    assert!(element.set_attribute(
        "lm:kind".to_owned(),
        "urn:moli:test".to_owned(),
        Some("other".to_owned()),
        "after".to_owned(),
    ));

    let attribute = &element.attributes()[0];
    assert_eq!(attribute.prefix(), Some("lm"));
    assert_eq!(attribute.name(), "lm:kind");
    assert_eq!(attribute.value(), "after");
}

#[test]
fn input_type_change_tracks_the_default_until_the_value_is_dirty() {
    let mut input = Element::new_html("input");
    assert_eq!(input.input_value(), "");
    assert!(!input.input_value_dirty());

    assert!(input.set_attribute("type".to_owned(), String::new(), None, "color".to_owned()));
    assert_eq!(input.input_value(), "#000000");
    assert!(!input.input_value_dirty());

    assert!(input.set_attribute("type".to_owned(), String::new(), None, "text".to_owned()));
    assert_eq!(input.input_value(), "");
    assert_eq!(input.attribute_ns("", "value"), None);
    assert!(!input.input_value_dirty());

    assert!(input.set_attribute("type".to_owned(), String::new(), None, "color".to_owned()));
    assert!(input.set_input_value("#ffffff"));
    assert!(input.input_value_dirty());
    assert!(input.set_attribute("type".to_owned(), String::new(), None, "text".to_owned()));
    assert_eq!(input.input_value(), "#ffffff");
    assert!(input.input_value_dirty());
}

#[test]
fn input_reflected_value_modes_follow_attributes_without_creating_a_dirty_value() {
    use crate::native::DomStringValue;
    let raw = DomStringValue::from_utf16(&[0xd800, 13, 10, 0xdc00]);
    let mut input = Element::new_html("input");
    input.set_attribute("type".to_owned(), String::new(), None, "hidden".to_owned());
    assert!(input.set_input_value(&raw));
    assert_eq!(
        input.attribute_ns_dom_string("", "value"),
        Some(raw.clone())
    );
    assert!(!input.input_value_dirty());
    assert_eq!(input.input_value_dom_string(), raw);
    input.set_attribute(
        "value".to_owned(),
        String::new(),
        None,
        "attribute".to_owned(),
    );
    assert_eq!(input.input_value(), "attribute");
    input.set_attribute("type".to_owned(), String::new(), None, "text".to_owned());
    assert!(!input.input_value_dirty());
    input.set_input_value("live");
    input.set_attribute(
        "type".to_owned(),
        String::new(),
        None,
        "checkbox".to_owned(),
    );
    assert_eq!(input.attribute_ns("", "value"), Some("live"));
    assert!(input.input_value_dirty());
    input.remove_attribute("value");
    assert_eq!(input.input_value(), "on");
    input.set_attribute("type".to_owned(), String::new(), None, "text".to_owned());
    assert_eq!(input.input_value(), "");
    assert!(!input.input_value_dirty());
}

#[test]
fn input_type_changes_transfer_current_utf16_values_and_clear_file_state() {
    use crate::native::{DomStringValue, SelectedFile};
    let mut input = Element::new_html("input");
    let raw = DomStringValue::from_utf16(&[0xd800, 0x61, 0xdc00]);
    input.set_input_value(&raw);
    input.set_attribute_ns("type".to_owned(), String::new(), None, "button".to_owned());
    assert_eq!(
        input.attribute_ns_dom_string("", "value"),
        Some(raw.clone())
    );
    input.remove_attribute_ns("", "type");
    assert_eq!(input.input_value_dom_string(), raw);
    assert!(!input.input_value_dirty());
    input.set_attribute("type".to_owned(), String::new(), None, "file".to_owned());
    input.set_selected_files(vec![SelectedFile {
        name: "file.txt".to_owned(),
        data: vec![1].into(),
        mime_type: "text/plain".to_owned(),
        relative_path: String::new(),
        last_modified: 0.0,
    }]);
    input.set_attribute("type".to_owned(), String::new(), None, "FILE".to_owned());
    assert_eq!(input.selected_files().len(), 1);
    assert_eq!(input.input_value(), "C:\\fakepath\\file.txt");
    input.remove_attribute("type");
    assert_eq!(input.input_value_dom_string(), raw);
    assert!(!input.input_value_dirty());
    input.set_attribute("type".to_owned(), String::new(), None, "file".to_owned());
    assert!(input.selected_files().is_empty());
    assert_eq!(input.input_value(), "");
}

#[test]
fn input_values_preserve_utf16_through_dirty_defaults_cloning_and_sanitization() {
    use crate::native::DomStringValue;

    let high = DomStringValue::from_utf16(&[0xd800]);
    let low = DomStringValue::from_utf16(&[0xdc00]);
    let mut input = Element::new_html("input");
    assert!(input.set_attribute_ns_utf16_units(
        "value".to_owned(),
        String::new(),
        None,
        high.as_str_lossy().to_owned(),
        high.utf16_units().into_owned(),
    ));
    assert_eq!(input.input_value_dom_string(), high);
    assert!(!input.input_value_dirty());
    assert!(input.set_input_value(&low));
    assert!(input.input_value_dirty());
    assert!(input.set_attribute(
        "value".to_owned(),
        String::new(),
        None,
        "\u{fffd}".to_owned()
    ));
    assert_eq!(input.input_value_dom_string(), low);
    let clone = input.clone();
    assert_eq!(clone.input_value_dom_string(), low);
    assert!(clone.input_value_dirty());

    assert!(input.set_attribute("type".to_owned(), String::new(), None, "url".to_owned()));
    assert!(input.set_input_value(DomStringValue::from_utf16(&[
        0x20, 0xd800, 0x0d, 0x0a, 0x20
    ])));
    assert_eq!(input.input_value_dom_string(), high);
    let default_value = input.attribute_dom_string("value").unwrap();
    assert!(input.set_input_value_with_dirty(default_value, false));
    assert_eq!(
        input.input_value_dom_string(),
        DomStringValue::from("\u{fffd}")
    );
    assert!(!input.input_value_dirty());

    for input_type in ["number", "date", "month", "time", "week", "datetime-local"] {
        input.set_attribute(
            "type".to_owned(),
            String::new(),
            None,
            input_type.to_owned(),
        );
        input.set_input_value(&high);
        assert!(input.input_value_dom_string().is_empty(), "{input_type}");
    }
    let mut textarea = Element::new_html("textarea");
    let raw = DomStringValue::from_utf16(&[0xd800, 0x0d, 0x0a, 0xdc00, 0x0d]);
    assert!(textarea.set_input_value(&raw));
    assert_eq!(textarea.input_value_dom_string(), raw);
    assert_eq!(
        crate::forms::normalize_textarea_dom_string_value(&raw)
            .utf16_units()
            .as_ref(),
        &[0xd800, 0x0a, 0xdc00, 0x0a],
    );
}

#[test]
fn heading_reflections_parse_range_and_require_explicit_reset() {
    let mut heading = Element::new_html("h1");
    assert_eq!(heading.heading_offset(), 0);
    assert!(!heading.heading_reset());

    for (raw, expected) in [
        ("3", 3),
        (" +7tail", 7),
        ("20", 8),
        ("429496729600", 8),
        ("-0", 0),
        ("-3", 0),
        ("invalid", 0),
        ("\u{000b}7", 0),
    ] {
        assert!(heading.set_attribute(
            "headingoffset".to_owned(),
            String::new(),
            None,
            raw.to_owned(),
        ));
        assert_eq!(heading.heading_offset(), expected, "{raw:?}");
    }

    assert!(heading.set_attribute(
        "headingreset".to_owned(),
        String::new(),
        None,
        String::new(),
    ));
    assert!(heading.heading_reset());

    let mut dialog = Element::new_html("dialog");
    assert!(!dialog.heading_reset());
    assert!(dialog.set_dialog_modal(true));
    assert!(!dialog.heading_reset());
    assert!(dialog.set_dialog_modal(false));
    assert!(!dialog.heading_reset());
}

#[test]
fn script_element_state_distinguishes_dynamic_and_parser_created_scripts() {
    let dynamic = Element::new_html("script");
    assert!(dynamic.script_async());
    assert!(!dynamic.script_already_started());
    assert!(!dynamic.script_parser_inserted_for_prepare());

    let parser_created = Element::new_parser_created(
        "script".to_owned(),
        "http://www.w3.org/1999/xhtml".to_owned(),
        None,
        Vec::new(),
    );
    assert!(!parser_created.script_async());
    assert!(!parser_created.script_already_started());
    assert!(parser_created.script_parser_inserted_for_prepare());

    let dynamic_svg = Element::new(
        "script".to_owned(),
        "http://www.w3.org/2000/svg".to_owned(),
        None,
        vec![Attribute::new(
            "href".to_owned(),
            String::new(),
            None,
            "/dynamic.js".to_owned(),
        )],
    );
    assert!(dynamic_svg.is_script_element());
    assert!(dynamic_svg.script_async());
    assert_eq!(dynamic_svg.script_source_attribute(), Some("/dynamic.js"));

    let xlink_svg = Element::new(
        "script".to_owned(),
        "http://www.w3.org/2000/svg".to_owned(),
        None,
        vec![Attribute::new(
            "href".to_owned(),
            "http://www.w3.org/1999/xlink".to_owned(),
            Some("xlink".to_owned()),
            "/legacy.js".to_owned(),
        )],
    );
    assert_eq!(xlink_svg.script_source_attribute(), Some("/legacy.js"));

    let parser_created_svg = Element::new_parser_created(
        "script".to_owned(),
        "http://www.w3.org/2000/svg".to_owned(),
        None,
        Vec::new(),
    );
    assert!(!parser_created_svg.script_async());
    assert!(parser_created_svg.script_parser_inserted_for_prepare());
}

#[test]
fn parser_created_link_processing_state_is_consumed_at_children_finish() {
    let dynamic = Element::new_html("link");
    assert!(!dynamic.link_created_by_parser());

    let mut parser_created = Element::new_parser_created(
        "link".to_owned(),
        "http://www.w3.org/1999/xhtml".to_owned(),
        None,
        Vec::new(),
    );
    assert!(!parser_created.link_created_by_parser());
    assert!(parser_created.begin_parsing_children(&Default::default()));
    assert!(parser_created.link_created_by_parser());
    assert!(parser_created.finish_parsing_link_children());
    assert!(!parser_created.link_created_by_parser());
    assert!(!parser_created.finish_parsing_link_children());
}

#[test]
fn namespaced_input_attributes_do_not_change_the_type_or_value_mode() {
    let mut input = Element::new_html("input");
    input.set_attribute_ns(
        "type".to_owned(),
        "urn:foreign".to_owned(),
        None,
        "checkbox".to_owned(),
    );
    input.set_attribute_ns(
        "value".to_owned(),
        "urn:foreign".to_owned(),
        None,
        "foreign".to_owned(),
    );
    assert_eq!(input.input_type(), super::InputType::Text);
    assert_eq!(input.input_value(), "");
    input.set_attribute_ns(
        "type".to_owned(),
        String::new(),
        None,
        "checkbox".to_owned(),
    );
    assert_eq!(input.input_value(), "on");
    assert!(input.set_input_value("native"));
    assert!(!input.input_value_dirty());
    assert_eq!(input.input_value(), "native");
    assert_eq!(input.attribute_ns("urn:foreign", "value"), Some("foreign"));
    assert_eq!(input.attribute_ns("", "value"), Some("native"));
    input.remove_attribute_ns("urn:foreign", "type");
    assert_eq!(input.input_type(), super::InputType::Checkbox);
}

#[test]
fn native_input_values_reflect_only_in_default_modes() {
    use crate::native::{DomHost, NativeDom};

    let url = url::Url::parse("https://input.test/").unwrap();
    let mut host = DomHost::from_dom(NativeDom::new_html(url));
    for kind in ["checkbox", "radio", "hidden", "submit", "text"] {
        let input = host.create_element("input");
        host.set_attribute(input, "type", kind);
        host.set_attribute(input, "value", "initial");
        assert!(host.set_input_value(input, "next"), "{kind}");
        let element = host.node(input).unwrap().as_element().unwrap();
        assert_eq!(element.input_value(), "next", "{kind}");
        assert_eq!(element.input_value_dirty(), kind == "text", "{kind}");
        assert_eq!(
            element.attribute_ns("", "value"),
            Some(if kind == "text" { "initial" } else { "next" }),
            "{kind}"
        );
    }
}

#[test]
fn email_multiple_attribute_resanitizes_dirty_value() {
    let mut input = Element::new_html("input");
    assert!(input.set_attribute("type".to_owned(), String::new(), None, "email".to_owned()));
    assert!(input.set_input_value("  first@example.com  , second@example.test  "));
    assert_eq!(
        input.input_value(),
        "first@example.com  , second@example.test"
    );
    assert!(input.input_value_dirty());

    assert!(input.set_attribute("multiple".to_owned(), String::new(), None, String::new()));
    assert_eq!(input.input_value(), "first@example.com,second@example.test");
    assert!(input.input_value_dirty());
}

#[test]
fn range_input_value_uses_live_min_max_and_step_attributes() {
    let attribute = |name: &str, value: &str| {
        Attribute::new(name.to_owned(), String::new(), None, value.to_owned())
    };
    let mut input = Element::new(
        "input".to_owned(),
        "http://www.w3.org/1999/xhtml".to_owned(),
        None,
        vec![
            attribute("type", "range"),
            attribute("min", "0"),
            attribute("max", "100"),
            attribute("step", "20"),
            attribute("value", "40"),
        ],
    );

    assert_eq!(input.input_value(), "40");
    assert!(input.set_input_value(""));
    assert_eq!(input.input_value(), "60");
    assert!(input.input_value_dirty());

    assert!(input.set_input_value("80"));
    assert!(input.set_attribute("max".to_owned(), String::new(), None, "50".to_owned()));
    assert_eq!(input.input_value(), "40");
    assert!(input.input_value_dirty());

    let defaulted = Element::new(
        "input".to_owned(),
        "http://www.w3.org/1999/xhtml".to_owned(),
        None,
        vec![
            attribute("type", "range"),
            attribute("min", "2"),
            attribute("max", "6"),
        ],
    );
    assert_eq!(defaulted.input_value(), "4");
    assert!(!defaulted.input_value_dirty());
}

#[test]
fn range_value_setters_use_element_bounds_and_step_authority() {
    let mut input = Element::new_html("input");
    for (name, value) in [
        ("type", "range"),
        ("min", "100"),
        ("max", "200"),
        ("step", "10"),
    ] {
        input.set_attribute(name.into(), String::new(), None, value.into());
    }
    for (value, expected) in [
        ("180", "180"),
        ("185", "190"),
        ("250", "200"),
        ("90", "100"),
        ("invalid", "150"),
    ] {
        input.set_input_value(value);
        assert_eq!(input.input_value(), expected);
    }
    input.set_attribute("step".into(), String::new(), None, "any".into());
    input.set_input_value("180.25");
    assert_eq!(input.input_value(), "180.25");
}

#[test]
fn parser_input_finalization_preserves_dirty_values_and_skips_other_elements() {
    let mut input = Element::new_html("input");
    input.set_attribute("type".into(), String::new(), None, "text".into());
    input.set_attribute("value".into(), String::new(), None, "default".into());
    input.set_input_value(" edited\nvalue ");
    assert!(!input.resanitize_input_value_after_parser_attributes());
    assert_eq!(input.input_value(), " editedvalue ");
    assert!(input.input_value_dirty());
    assert_eq!(input.attribute("value"), Some("default"));

    let mut hidden = Element::new_html("input");
    hidden.set_attribute("type".into(), String::new(), None, "hidden".into());
    hidden.set_input_value(" edited\nvalue ");
    assert!(!hidden.input_value_dirty());
    hidden.resanitize_input_value_after_parser_attributes();
    assert_eq!(hidden.input_value(), " edited\nvalue ");
    assert_eq!(hidden.attribute("value"), Some(" edited\nvalue "));

    let mut div = Element::new_html("div");
    assert!(!div.resanitize_input_value_after_parser_attributes());
    assert!(!div.rare_data.is_materialized());
}

#[test]
fn foreign_control_attributes_do_not_change_native_state() {
    let mut input = Element::new_html("input");
    input.set_attribute_ns("value".into(), "urn:other".into(), None, "foreign".into());
    assert_eq!(input.input_value(), "");
    input.set_attribute("value".into(), String::new(), None, "updated".into());
    assert_eq!(input.attribute_ns("urn:other", "value"), Some("updated"));
    assert_eq!(input.input_value(), "");
    input.set_attribute_ns("type".into(), String::new(), None, "checkbox".into());
    assert_eq!(input.input_value(), "on");
    input.set_attribute_ns("checked".into(), "urn:other".into(), None, String::new());
    assert!(!input.checked());
    input.set_attribute_ns("checked".into(), String::new(), None, String::new());
    input.remove_attribute_ns("urn:other", "checked");
    assert!(input.checked());

    let mut option = Element::new_html("option");
    option.set_attribute_ns("selected".into(), "urn:other".into(), None, String::new());
    assert!(!option.selected());
    option.set_attribute_ns("selected".into(), String::new(), None, String::new());
    option.remove_attribute("selected");
    assert!(option.selected());
    assert!(option.has_attribute_ns("", "selected"));
}
