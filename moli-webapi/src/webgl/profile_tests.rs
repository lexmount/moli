use super::*;
use crate::webgl::extensions::{extension_shape, is_interface_backed};

fn assert_unique<T: PartialEq + std::fmt::Debug>(what: &str, items: &[T]) {
    for (index, item) in items.iter().enumerate() {
        assert!(
            !items[..index].contains(item),
            "{what}: duplicate entry {item:?}"
        );
    }
}

#[test]
fn default_profile_is_windows_d3d11_until_installed() {
    assert_eq!(WebGlProfile::active().name, "chrome-windows-d3d11");
    assert_unique("builtin profile names", &WebGlProfile::builtin_names());
    for name in WebGlProfile::builtin_names() {
        assert_eq!(WebGlProfile::builtin(name).map(|p| p.name), Some(name));
    }
    assert!(WebGlProfile::builtin("chrome-linux").is_none());
}

#[test]
fn parameter_tables_have_one_entry_per_pname_and_no_shared_overlap() {
    for profile in BUILTIN_PROFILES {
        let shared: Vec<u32> = profile.shared_parameters.iter().map(|(p, _)| *p).collect();
        let webgl2: Vec<u32> = profile.webgl2_parameters.iter().map(|(p, _)| *p).collect();
        assert_unique(profile.name, &shared);
        assert_unique(profile.name, &webgl2);
        for pname in &webgl2 {
            assert!(
                !shared.contains(pname),
                "{}: {pname:#x} is both shared and WebGL2-only",
                profile.name
            );
        }
        // String pnames are answered from the dedicated fields, never from a table.
        for pname in [0x1F00, 0x1F01, 0x1F02, 0x8B8C, UNMASKED_VENDOR_WEBGL] {
            assert!(!shared.contains(&pname) && !webgl2.contains(&pname));
        }
        let [width, height] = profile.max_viewport_dims();
        assert!(width > 0 && height > 0);
    }
}

#[test]
fn every_advertised_extension_can_be_built() {
    for profile in BUILTIN_PROFILES {
        for webgl2 in [false, true] {
            let names = profile.extensions(webgl2);
            assert_unique(profile.name, names);
            for name in names {
                assert!(
                    is_interface_backed(name) || extension_shape(name).is_some(),
                    "{}: {name} is advertised but has no extension shape",
                    profile.name
                );
            }
        }
    }
}

#[test]
fn identity_strings_are_chromium_shaped_and_vendor_matches_renderer() {
    for profile in BUILTIN_PROFILES {
        assert_eq!(profile.vendor, "WebKit");
        assert_eq!(profile.renderer, "WebKit WebGL");
        assert!(profile.webgl1_version.starts_with("WebGL 1.0 "));
        assert!(profile.webgl2_version.starts_with("WebGL 2.0 "));
        let gpu_vendor = profile
            .unmasked_vendor
            .strip_prefix("Google Inc. (")
            .and_then(|rest| rest.strip_suffix(')'))
            .expect("unmasked vendor is `Google Inc. (<GPU vendor>)`");
        assert!(
            profile
                .unmasked_renderer
                .starts_with(&format!("ANGLE ({gpu_vendor}, ")),
            "{}: renderer does not name vendor {gpu_vendor}",
            profile.name
        );
    }
}

#[test]
fn unmasked_overrides_replace_only_the_given_strings() {
    let profile = CHROME_WINDOWS_D3D11.with_unmasked(Some("Google Inc. (Intel)".into()), None);
    assert_eq!(profile.unmasked_vendor, "Google Inc. (Intel)");
    assert_eq!(
        profile.unmasked_renderer,
        CHROME_WINDOWS_D3D11.unmasked_renderer
    );
    assert_eq!(
        profile.webgl2_parameters,
        CHROME_WINDOWS_D3D11.webgl2_parameters
    );
}

#[test]
fn shader_precision_rejects_invalid_enums() {
    let profile = &CHROME_WINDOWS_D3D11;
    assert_eq!(
        profile.shader_precision(0x8B31, 0x8DF2),
        Some(ANGLE_FLOAT_PRECISION)
    );
    assert_eq!(
        profile.shader_precision(0x8B30, 0x8DF3),
        Some(ANGLE_INT_PRECISION)
    );
    assert_eq!(profile.shader_precision(0, 0x8DF2), None);
    assert_eq!(profile.shader_precision(0x8B31, 0x8DF6), None);
}

#[test]
fn macos_renderer_defaults_to_a_common_base_chip_from_the_choice_table() {
    // A fixed top-end chip (the M5 Max the tables were captured on) is rare
    // in the wild and so is itself a signal; the default is a base M-series.
    let choices = CHROME_MACOS_METAL.renderer_choices;
    assert!(
        choices.len() >= 4,
        "a small set of real Apple-silicon strings"
    );
    let keys: Vec<&str> = choices.iter().map(|choice| choice.key).collect();
    assert_unique("renderer choice keys", &keys);
    let default = CHROME_MACOS_METAL
        .renderer_choice(CHROME_MACOS_METAL_DEFAULT_RENDERER)
        .expect("default key is in the table");
    assert_eq!(
        CHROME_MACOS_METAL.unmasked_renderer,
        default.unmasked_renderer
    );
    assert!(
        !default.unmasked_renderer.contains(" Max,")
            && !default.unmasked_renderer.contains(" Pro,"),
        "{}",
        default.unmasked_renderer
    );
    for choice in choices {
        // Same vendor and ANGLE Metal shape as the captured parameter tables.
        assert!(choice.key.starts_with("apple-m"), "{}", choice.key);
        let chip = choice
            .unmasked_renderer
            .strip_prefix("ANGLE (Apple, ANGLE Metal Renderer: Apple M")
            .and_then(|rest| rest.strip_suffix(", Unspecified Version)"))
            .unwrap_or_else(|| panic!("not ANGLE Metal shaped: {}", choice.unmasked_renderer));
        assert!(
            chip.chars().next().is_some_and(|c| c.is_ascii_digit()),
            "{chip}"
        );
        assert!(!choice.source.is_empty(), "{}: source note", choice.key);
    }
    // Profiles without captured alternatives expose no choices.
    assert!(CHROME_WINDOWS_D3D11.renderer_choices.is_empty());
    assert!(CHROME_WINDOWS_D3D11.renderer_choice("apple-m1").is_none());
}
