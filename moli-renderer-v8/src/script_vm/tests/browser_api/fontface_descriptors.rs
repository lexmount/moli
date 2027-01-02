use super::*;

#[test]
fn font_face_descriptors_parse_css_and_convert_dictionaries_in_main_and_child_realms() {
    let mut vm = new_storage_test_vm("https://font-face-descriptors.test/");
    vm.eval(
        &format!(
            r#"(async () => {{
                {}
                const frame = (document.body || document.documentElement || document)
                    .appendChild(document.createElement('iframe'));
                const child = frame.contentWindow;
                const mainFace = new FontFace('Main', 'url(unused.ttf)');
                const childFace = new child.FontFace('Child', 'url(unused.ttf)');
                const mainSetter = Object.getOwnPropertyDescriptor(FontFace.prototype, 'ascentOverride').set;
                const childSetter = Object.getOwnPropertyDescriptor(child.FontFace.prototype, 'ascentOverride').set;
                childSetter.call(mainFace, '20%');
                mainSetter.call(childFace, '30%');
                let borrowedError = false;
                try {{ childSetter.call(mainFace, 'invalid'); }}
                catch (error) {{
                    borrowedError = error instanceof child.DOMException &&
                        !(error instanceof DOMException) && error.name === 'SyntaxError';
                }}
                return JSON.stringify({{
                    main: await fontFaceDescriptorsProbe(window),
                    child: await fontFaceDescriptorsProbe(child),
                    borrowedValues: [mainFace.ascentOverride, childFace.ascentOverride],
                    borrowedError,
                }});
            }})().then(result => {{ globalThis.descriptorResult = result; }})"#,
            include_str!("../../../../tests/fixtures/fontface-descriptors.js"),
        ),
    ).expect("descriptor probe should evaluate");
    let result = vm.eval("descriptorResult").unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    for realm in ["main", "child"] {
        assert_eq!(result[realm]["failures"], serde_json::json!([]), "{result}");
        assert_eq!(result[realm]["checks"], 452, "{result}");
    }
    assert_eq!(result["borrowedValues"], serde_json::json!(["20%", "30%"]));
    assert_eq!(result["borrowedError"], true, "{result}");
}

#[test]
fn borrowed_font_face_descriptor_changes_reach_the_original_face() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const face = new FontFace('OriginalFace', 'local("Example")');
        const loaded = face.loaded;
        const proto = Object.getPrototypeOf(face);
        if (Reflect.get(proto, 'status', face) !== 'unloaded' || Reflect.get(proto, 'loaded', face) !== loaded || Reflect.get(proto, 'family', face) !== face.family) return 'initial';
        Reflect.set(proto, 'weight', '600', face);
        face.family = 'ReplacementFace';
        if (face.weight !== '600' || Reflect.get(proto, 'family', face) !== face.family) return 'edit';
        try { Reflect.set(proto, 'weight', 'bad-value', face); return 'accepted'; } catch (e) { if (e.name !== 'SyntaxError') throw e; }
        if (Reflect.get(proto, 'weight', face) !== '600' || Reflect.get(proto, 'loaded', face) !== loaded) return 'rollback';
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}
