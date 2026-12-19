//! Final and size-only IFC results for an optional, document-owned working set.
//!
//! The accepted Parley layout and local fragments stay on their existing IFC
//! owner. This sidecar validates final numeric inputs and separately retains
//! bounded complete measurements under their exact constraints. It is
//! restored together with an unchanged IFC after construction/font validation;
//! ordinary one-shot worlds never allocate its per-owner index or entries.

use std::num::NonZeroU32;

use slotmap::SecondaryMap;
use taffy::{
    AvailableSpace, CompactLength, CoreStyle, LayoutInput, LayoutOutput, ResolvedAspectRatio,
    RunMode, WritingMode,
};

use crate::{
    LayoutBoxId, LayoutDisplay,
    style::{InlineDirection, NumericStyle},
};

fn cache_slot(index: usize) -> NonZeroU32 {
    NonZeroU32::new(
        u32::try_from(index.checked_add(1).expect("IFC cache index overflow"))
            .expect("IFC cache exceeds u32"),
    )
    .unwrap()
}

mod measurement;
pub(crate) use measurement::InlineMeasurementInputs;
use measurement::InlineMeasurements;

/// Inputs outside the shaped paragraph and its exact computed-style owner.
/// Preserve Taffy's input dependencies, including percentage bases, purpose
/// and requested axis. Only proven-unused raw width constraints are normalized
/// in the comparison copy. The parent classification changes fit-content
/// behavior even when the child's own physical constraints have not changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InlineNumericInputs {
    pub(crate) layout: LayoutInput,
    pub(crate) writing_mode: WritingMode,
    pub(crate) resolved_aspect_ratio: Option<ResolvedAspectRatio>,
    pub(crate) display: LayoutDisplay,
    pub(crate) alignment: parley::Alignment,
    pub(crate) direction: InlineDirection,
    pub(crate) parent_is_flex_or_grid: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct ComparisonLengths {
    width: bool,
    pub(super) height: bool,
}

impl ComparisonLengths {
    pub(crate) fn for_style(style: &impl CoreStyle) -> Self {
        fn absolute(value: CompactLength) -> bool {
            value.tag() == CompactLength::LENGTH_TAG && value.value().is_finite()
        }
        fn absolute_or_auto(value: CompactLength) -> bool {
            value.tag() == CompactLength::AUTO_TAG || absolute(value)
        }
        let size = style.size();
        let min_size = style.min_size();
        let max_size = style.max_size();
        let margin = style.margin();
        let padding = style.padding();
        let border = style.border();
        let width = [
            size.width.into_raw(),
            size.height.into_raw(),
            min_size.width.into_raw(),
            min_size.height.into_raw(),
            max_size.width.into_raw(),
            max_size.height.into_raw(),
            margin.left.into_raw(),
            margin.right.into_raw(),
            margin.top.into_raw(),
            margin.bottom.into_raw(),
        ]
        .into_iter()
        .all(absolute_or_auto)
            && [
                padding.left.into_raw(),
                padding.right.into_raw(),
                padding.top.into_raw(),
                padding.bottom.into_raw(),
                border.left.into_raw(),
                border.right.into_raw(),
                border.top.into_raw(),
                border.bottom.into_raw(),
            ]
            .into_iter()
            .all(absolute);
        let height = [
            size.height.into_raw(),
            min_size.height.into_raw(),
            max_size.height.into_raw(),
        ]
        .into_iter()
        .all(absolute_or_auto);
        Self { width, height }
    }
}

impl InlineNumericInputs {
    fn comparison_key(mut self, lengths: ComparisonLengths) -> Self {
        fn finite_nonnegative(value: f32) -> bool {
            value.is_finite() && value >= 0.0
        }

        if !matches!(
            self.layout.run_mode,
            RunMode::PerformLayout | RunMode::ComputeSize
        ) || self.writing_mode != WritingMode::HorizontalTb
            || self.layout.parent_writing_mode != WritingMode::HorizontalTb
            || !self
                .layout
                .known_dimensions
                .width
                .is_some_and(finite_nonnegative)
            || !self
                .layout
                .parent_size
                .width
                .is_some_and(finite_nonnegative)
            || !matches!(self.layout.available_space.width, AvailableSpace::Definite(width) if finite_nonnegative(width))
        {
            return self;
        }

        if !lengths.width {
            return self;
        }

        // Taffy 645bf5a, compute/leaf.rs::resolve_available_axis, applies
        // resolve_used_axis(known_width, ...) before maybe_set overrides the
        // raw available width. With only absolute/auto size and edge values,
        // the raw parent width cannot change that resolved content width or
        // complete measurement or final box. Moli's pure-text measurement uses
        // the content width; known_width also disables its shrink-to-fit branch.
        // This remains true for ComputeSize (including full baseline probes):
        // only the raw unused widths are normalized, not purpose or run mode.
        // Unchanged fixed-width IFCs can therefore survive parent column-width
        // changes without repeating text layout.
        //
        // Normalize only this comparison copy; layout receives the original
        // inputs. Keep definite sentinels, so an unknown input that fails the
        // checks above cannot collide with a normalized key. All other input
        // fields and the full actual numeric style remain part of the key.
        self.layout.parent_size.width = Some(0.0);
        self.layout.available_space.width = AvailableSpace::Definite(0.0);
        self
    }
}

#[derive(Debug)]
struct InlineNumericEntry {
    owner: LayoutBoxId,
    inputs: InlineNumericInputs,
    // Keep the CSS input alive and compare the box adjustments present at
    // the call boundary, including temporary numeric overrides.
    style: NumericStyle,
    output: LayoutOutput,
    restored: bool,
}

#[derive(Debug)]
pub(crate) struct InlineNumericReuse {
    // Keep entries dense: most boxes are not eligible IFC owners. The small
    // index exists only when the caller opted into a retained working set.
    entries: Vec<InlineNumericEntry>,
    owner_slots: SecondaryMap<LayoutBoxId, NonZeroU32>,
    retained_hits: usize,
    measurements: Option<Box<InlineMeasurements>>,
}

impl InlineNumericReuse {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            owner_slots: SecondaryMap::new(),
            retained_hits: 0,
            measurements: None,
        }
    }

    pub(crate) fn contains(&self, owner: LayoutBoxId) -> bool {
        self.owner_slots.contains_key(owner)
            || self
                .measurements
                .as_ref()
                .is_some_and(|cache| cache.contains(owner))
    }

    pub(crate) fn discard_owner(&mut self, owner: LayoutBoxId) {
        self.remove(owner);
        if let Some(cache) = &mut self.measurements {
            cache.discard_owner(owner);
        }
    }

    pub(crate) fn begin_pass(&mut self) {
        self.reset_hits();
    }

    /// Retire owners rejected by construction/input validation. Surviving
    /// entries keep their generational handles across order changes.
    pub(crate) fn retain_owners(&mut self, mut keep: impl FnMut(LayoutBoxId) -> bool) {
        let previous_len = self.entries.len();
        self.entries.retain(|entry| keep(entry.owner));
        if self.entries.len() != previous_len {
            self.owner_slots.clear();
            for (slot, entry) in self.entries.iter().enumerate() {
                self.owner_slots.insert(entry.owner, cache_slot(slot));
            }
        }
        if let Some(cache) = &mut self.measurements {
            cache.retain_owners(keep);
        }
    }

    /// Begin a new pass after the caller has validated the surviving owners.
    /// Newly computed entries in this pass remain distinct from restored ones.
    pub(crate) fn reset_hits(&mut self) {
        self.retained_hits = 0;
        for entry in &mut self.entries {
            entry.restored = true;
        }
        if let Some(cache) = &mut self.measurements {
            cache.reset_hits();
        }
    }

    /// Number of final computations skipped using validated prior-pass data.
    /// This counts calls, not distinct owners; local newly computed hits do
    /// not contribute to evidence of cross-pass reuse.
    pub(crate) fn hits(&self) -> usize {
        self.retained_hits
    }

    pub(crate) fn measurement_hits(&self) -> usize {
        self.measurements.as_ref().map_or(0, |cache| cache.hits())
    }

    #[cfg(test)]
    pub(crate) fn has_measurement_storage_for_test(&self) -> bool {
        self.measurements.is_some()
    }

    pub(crate) fn lookup_measurement(
        &mut self,
        owner: LayoutBoxId,
        inputs: InlineMeasurementInputs,
        style: &NumericStyle,
    ) -> Option<LayoutOutput> {
        self.measurements.as_mut()?.lookup(owner, inputs, style)
    }

    pub(crate) fn store_measurement(
        &mut self,
        owner: LayoutBoxId,
        inputs: InlineMeasurementInputs,
        style: NumericStyle,
        output: LayoutOutput,
    ) {
        self.measurements
            .get_or_insert_with(|| Box::new(InlineMeasurements::new()))
            .store(owner, inputs, style, output);
    }

    /// Return the real constraints of the last accepted layout. Normalized
    /// comparison keys cannot be used to lay out replacement content.
    pub(crate) fn final_input(&self, owner: LayoutBoxId) -> Option<LayoutInput> {
        let slot = (self.owner_slots.get(owner)?.get() - 1) as usize;
        Some(self.entries[slot].inputs.layout)
    }

    pub(crate) fn lookup(
        &mut self,
        owner: LayoutBoxId,
        inputs: InlineNumericInputs,
        style: &NumericStyle,
    ) -> Option<LayoutOutput> {
        let slot = (self.owner_slots.get(owner)?.get() - 1) as usize;
        let entry = &mut self.entries[slot];
        let lengths = style.comparison_lengths();
        if entry.inputs.comparison_key(lengths) != inputs.comparison_key(lengths)
            || !style.same_snapshot(&entry.style)
        {
            return None;
        }
        entry.inputs = inputs;
        if entry.restored {
            self.retained_hits = self.retained_hits.saturating_add(1);
        }
        Some(entry.output.clone())
    }

    pub(crate) fn remove(&mut self, owner: LayoutBoxId) {
        let Some(slot) = self.owner_slots.remove(owner) else {
            return;
        };
        let slot = (slot.get() - 1) as usize;
        self.entries.swap_remove(slot);
        if let Some(moved) = self.entries.get(slot) {
            self.owner_slots.insert(moved.owner, cache_slot(slot));
        }
    }

    pub(crate) fn store(
        &mut self,
        owner: LayoutBoxId,
        inputs: InlineNumericInputs,
        style: NumericStyle,
        output: LayoutOutput,
    ) {
        self.remove(owner);
        // Numeric placeholders have no IFC input owner and must never enter
        // the persistent construction graph's index.
        self.owner_slots
            .insert(owner, cache_slot(self.entries.len()));
        self.entries.push(InlineNumericEntry {
            owner,
            inputs,
            style,
            output,
            restored: false,
        });
    }
}
