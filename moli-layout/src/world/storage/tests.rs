use super::*;
use crate::{LayoutBoxKind, LayoutDisplay, LayoutWorld, PaintColor, ResolvedLayoutStyle};

fn block(source: usize) -> LayoutBox<usize> {
    LayoutWorld::new_box(
        Some(source),
        None,
        None,
        format!("box-{source}"),
        None,
        None,
        None,
        LayoutBoxKind::PrincipalBlock,
        ResolvedLayoutStyle::synthetic(
            LayoutDisplay::Block,
            taffy::Style::default(),
            PaintColor::TRANSPARENT,
        ),
        None,
    )
}

#[test]
fn dense_swap_removal_preserves_handles_and_rejects_retired_generations() {
    let mut boxes = LayoutBoxes::default();
    let first = boxes.insert(block(1));
    let removed = boxes.insert(block(2));
    let last = boxes.insert(block(3));
    boxes.retain(|id, _| id != removed);
    assert_eq!(boxes.get(first).unwrap().source(), Some(1));
    assert_eq!(boxes.get(last).unwrap().source(), Some(3));
    assert_eq!(
        boxes
            .values()
            .map(|value| value.source())
            .collect::<Vec<_>>(),
        vec![Some(1), Some(3)]
    );
    assert_eq!(boxes.index_of(first), 0);
    assert_eq!(boxes.index_of(last), 1);
    assert_eq!(boxes.id_at(1), last);
    assert_eq!(boxes[1].source(), Some(3));
    assert!(boxes.get(removed).is_none());

    let mut current = boxes.insert(block(4));
    let capacity = boxes.capacity();
    let mut retired = vec![removed];
    for source in 5..105 {
        boxes.retain(|id, _| id != current);
        retired.push(current);
        current = boxes.insert(block(source));
        assert_eq!(boxes.capacity(), capacity);
        assert_eq!(boxes.get(current).unwrap().source(), Some(source));
        assert_eq!(boxes.get(first).unwrap().source(), Some(1));
        assert_eq!(boxes.get(last).unwrap().source(), Some(3));
        for old in &retired {
            assert!(
                boxes.get(*old).is_none(),
                "a retired handle must never name a new box"
            );
            assert_ne!(*old, current);
        }
    }
}

#[test]
fn viewport_node_ids_do_not_alias_growing_or_recycled_box_handles() {
    let mut world = LayoutWorld::new(block(0), false);
    let viewport = world.viewport_taffy_node();
    let fixed = world.fixed_viewport_taffy_node();
    assert_ne!(viewport, fixed);
    let mut old = Vec::new();
    for source in 1..65 {
        let handle = world.allocate(block(source));
        assert_ne!(handle.to_taffy(), viewport);
        assert_ne!(handle.to_taffy(), fixed);
        assert_eq!(LayoutBoxId::from_taffy(handle.to_taffy()), handle);
        assert_eq!(world.viewport_taffy_node(), viewport);
        assert_eq!(world.fixed_viewport_taffy_node(), fixed);
        old.push(handle);
    }
    world.compact_reachable();
    for source in 65..129 {
        let handle = world.allocate(block(source));
        assert!(old.iter().all(|key| *key != handle));
        assert_eq!(LayoutBoxId::from_taffy(handle.to_taffy()), handle);
        assert_ne!(handle.to_taffy(), viewport);
        assert_ne!(handle.to_taffy(), fixed);
    }
    assert!(old.into_iter().all(|key| world.box_by_id(key).is_none()));
}

#[test]
fn retiring_a_construction_wrapper_cleans_links_without_renaming_children() {
    let mut world = LayoutWorld::new(block(0), false);
    let root = world.root();
    world.map_source(0, root);
    let wrapper = world.allocate(block(1));
    let child = world.allocate(block(2));
    world.map_source(1, wrapper);
    world.map_source(2, child);
    world.replace_children(root, vec![child]).unwrap();
    world.boxes[child].structural_parent = Some(wrapper);
    world.compact_reachable();
    assert!(world.box_by_id(wrapper).is_none());
    assert_eq!(world.source_box(1), None);
    assert_eq!(world.source_box(2), Some(child));
    assert_eq!(world.boxes[child].structural_parent, None);
    assert_eq!(world.boxes[child].parent, Some(root));
    assert_eq!(
        world.validate_invariants(),
        Err(crate::LayoutError::InvalidBoxHandle { id: child })
    );
    // Construction must supply the replacement source ancestry before the
    // completed graph can be validated or published.
    world.record_structural_children(root, &[child]).unwrap();
    world.validate_invariants().unwrap();
}

#[test]
fn physical_geometry_snapshot_detects_same_length_slot_replacement() {
    let mut boxes = LayoutBoxes::default();
    boxes.insert(block(1));
    let removed = boxes.insert(block(2));
    boxes.insert(block(3));
    boxes.retain(|id, _| id != removed);
    boxes.insert(block(4));
    let read_order = boxes.values().map(|b| b.source()).collect::<Vec<_>>();
    let write_order = boxes.values_mut().map(|b| b.source()).collect::<Vec<_>>();
    assert_eq!(
        read_order, write_order,
        "a physical snapshot must restore in physical order"
    );
    assert!(boxes.get(removed).is_none());
    let revision = boxes.storage_revision();
    boxes.pop();
    boxes.insert(block(5));
    assert_eq!(boxes.len(), 3);
    assert_ne!(
        boxes.storage_revision(),
        revision,
        "same length does not imply the same storage identities"
    );
}

#[test]
fn size_query_candidates_follow_box_identity_and_style_membership() {
    use style::{
        properties::{ComputedValues, style_structs::Font},
        servo_arc::Arc,
        values::specified::box_::ContainerType,
    };

    let container_style = |kind| {
        let initial = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let mut style = (*initial).clone();
        style.mutate_box().set_container_type(kind);
        ResolvedLayoutStyle::from_stylo(Arc::new(style))
    };
    let mut boxes = LayoutBoxes::default();
    let first = boxes.insert(block(1));
    let second = boxes.insert(block(2));
    assert!(boxes.size_query_candidates().is_empty());
    let inline = container_style(ContainerType::INLINE_SIZE);
    let item = boxes.for_restyle(second, &inline);
    item.style = inline;
    assert_eq!(boxes.size_query_candidates(), &[second]);

    let size = container_style(ContainerType::SIZE);
    let item = boxes.for_restyle(second, &size);
    item.style = size;
    assert!(boxes.size_query_candidates.get().is_some());
    assert_eq!(
        boxes[second].size_query_axes(),
        Some(taffy::Size {
            width: true,
            height: true
        })
    );

    // Move the container to a different dense slot, then recycle its handle.
    boxes.remove(first);
    assert_eq!(boxes.size_query_candidates(), &[second]);
    boxes.remove(second);
    let replacement = boxes.insert(block(3));
    assert_ne!(replacement, second);
    assert!(boxes.size_query_candidates().is_empty());
}
