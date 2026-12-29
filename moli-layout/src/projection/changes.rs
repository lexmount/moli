//! Reasons for writing a *published* record. A cache miss or an intermediate
//! Taffy result alone cannot establish any of these. Compare the final staged
//! record against the publication that owns the fragment registrations.
use super::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Changes(u8);

impl Changes {
    pub(super) const MODEL: u8 = 1;
    pub(super) const PLACEMENT: u8 = 2;
    pub(super) const SCROLL: u8 = 4;
    pub(super) const HIT: u8 = 8;
    pub(super) const STRUCTURE: u8 = 16;
    pub(super) const FRAGMENTS: u8 = 32;

    pub(super) const REGISTRATIONS: u8 = 64;

    pub(super) fn writes_box(self) -> bool {
        self.has(!Self::FRAGMENTS)
    }

    pub(super) fn add(&mut self, flag: u8) {
        self.0 |= flag;
    }

    pub(super) fn has(self, flags: u8) -> bool {
        self.0 & flags != 0
    }

    pub(super) fn between<N: Copy + Eq>(
        old: &FrozenLayoutBox<N>,
        new: &FrozenLayoutBox<N>,
        placement_changed: bool,
    ) -> Self {
        let mut delta = Self::default();
        if old.content_box != new.content_box
            || old.padding_box != new.padding_box
            || old.border_box != new.border_box
            || old.margin_box != new.margin_box
            || old.effective_zoom != new.effective_zoom
            || old.css_sizing != new.css_sizing
            // Equal tracks can still have different allocation capacities.
            // Retain the exact Arc charged to the staged memory budget.
            || match (&old.resolved_grid_tracks, &new.resolved_grid_tracks) {
                (Some(a), Some(b)) => !std::sync::Arc::ptr_eq(a, b),
                (None, None) => false,
                _ => true,
            }
        {
            delta.add(Self::MODEL);
        }
        if placement_changed
            || old.layout_origin_in_document != new.layout_origin_in_document
            || old.coordinate_space != new.coordinate_space
        {
            delta.add(Self::PLACEMENT);
        }
        if old.scroll_extent != new.scroll_extent {
            delta.add(Self::SCROLL);
        }
        if old.hit_source != new.hit_source
            || old.is_event_layer != new.is_event_layer
            || old.visible != new.visible
            || old.pointer_events != new.pointer_events
            || old.clip_chain != new.clip_chain
        {
            delta.add(Self::HIT);
        }
        if old.display != new.display
            || old.list_marker_position != new.list_marker_position
            || old.geometry_source != new.geometry_source
            || old.principal_source != new.principal_source
            || old.pseudo != new.pseudo
            || old.id != new.id
            || old.structural_parent != new.structural_parent
            || old.parent != new.parent
            || old.layout_parent != new.layout_parent
            || old.position != new.position
            || old.geometry.coordinate_space != new.geometry.coordinate_space
            || old.is_in_top_layer != new.is_in_top_layer
            || old.is_body_element != new.is_body_element
            || old.is_table_offset_parent != new.is_table_offset_parent
            || old.establishes_positioned_containing_block
                != new.establishes_positioned_containing_block
            || old.establishes_fixed_containing_block != new.establishes_fixed_containing_block
        {
            delta.add(Self::STRUCTURE);
        }
        // The prefix borrows the old SVG slots and fragment registrations.
        // Replacement runs and their new registrations are compared separately.
        #[cfg(debug_assertions)]
        if delta.0 == 0 {
            let mut probe = old.clone();
            probe.geometry.fragments.clear();
            probe.svg_layout = None;
            debug_assert!(probe == *new, "unclassified frozen box change");
        }
        delta
    }
}
