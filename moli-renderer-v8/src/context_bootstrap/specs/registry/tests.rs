use std::collections::HashSet;

use super::*;

#[test]
fn static_table_matches_the_ordered_constructor_sources() {
    let gpu = moli_webapi::webgpu::INTERFACES
        .iter()
        .map(|&interface| ConstructorSpec {
            interface,
            kind: ConstructorKind::WebGpu,
        });
    let streams = moli_webapi::streams::interface_specs()
        .iter()
        .map(|stream| ConstructorSpec {
            interface: stream.interface,
            kind: if stream.has_constructor() {
                ConstructorKind::Stream
            } else {
                ConstructorKind::Illegal
            },
        });
    let bridges = node_bridge_descriptors()
        .iter()
        .map(|bridge| ConstructorSpec {
            interface: bridge.interface,
            kind: match bridge.interface.name() {
                "Document" => ConstructorKind::Document,
                "DocumentFragment" => ConstructorKind::DocumentFragment,
                "Text" => ConstructorKind::Text,
                "Comment" => ConstructorKind::Comment,
                "ProcessingInstruction" => ConstructorKind::ProcessingInstruction,
                name if name.starts_with("HTML") && name.ends_with("Element") => {
                    ConstructorKind::HtmlElement
                }
                _ => ConstructorKind::Illegal,
            },
        });
    // InterfaceId is the position after keeping the first occurrence of each name.
    let mut names = HashSet::new();
    let expected = CONSTRUCTOR_SPECS_BEFORE_TYPED_OM
        .iter()
        .chain(SHARED_TYPED_OM_SPECS)
        .chain(CONSTRUCTOR_SPECS_BEFORE_STREAMS)
        .copied()
        .chain(gpu)
        .chain(streams)
        .chain(CONSTRUCTOR_SPECS_AFTER_STREAMS.iter().copied())
        .chain(bridges)
        .filter(|spec| names.insert(spec.interface.name()));

    let specs = constructor_specs();
    assert!(std::ptr::eq(specs, constructor_specs()));
    let mut actual = specs.iter();
    for spec in expected {
        let entry = actual.next().expect("missing constructor");
        let name = spec.interface.name();
        assert_eq!(entry.interface.name(), name);
        assert_eq!(
            entry.interface.parent_name(),
            spec.interface.parent_name(),
            "{name}"
        );
        assert!(entry.kind == spec.kind, "wrong constructor kind for {name}");
    }
    assert!(actual.next().is_none());
}

#[test]
fn name_collisions_preserve_distinct_interfaces_and_reject_repeats() {
    let mut seen = [None; 4];
    // These names have the same hash.
    assert!(insert_name(&mut seen, "Aa"));
    assert!(insert_name(&mut seen, "BB"));
    assert!(!insert_name(&mut seen, "Aa"));
    assert!(!insert_name(&mut seen, "BB"));
}
