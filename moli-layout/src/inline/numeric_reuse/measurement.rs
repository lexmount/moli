//! Bounded size-only results; accepted line layouts remain on their IFC owner.

use std::{num::NonZeroU32, rc::Rc};

use slotmap::SecondaryMap;
use taffy::{AvailableSpace, LayoutOutput, Line, RequestedAxis, RunMode, Size, WritingMode};

use super::{ComparisonLengths, InlineNumericInputs, cache_slot};
use crate::{
    LayoutBoxId,
    style::{NumericStyle, NumericStyleSnapshot},
};

// Each owner can be probed under several intrinsic/definite constraints. Keep
// a small LRU rather than replacing its accepted final-layout result.
// Match Blink's per-object complete-measure LRU; this is not a document quota.
const CAPACITY: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InlineMeasurementInputs {
    pub(crate) numeric: InlineNumericInputs,
    // Full table measurements request baselines even when both dimensions
    // are known; ordinary size probes may use Taffy's size-only shortcut.
    pub(crate) measure_baselines: bool,
}

impl InlineMeasurementInputs {
    fn comparison_key(mut self, lengths: ComparisonLengths) -> Self {
        self.numeric = self.numeric.comparison_key(lengths);
        let layout = &mut self.numeric.layout;
        // The pure-text leaf computes both axes. These inputs affect only
        // child sizing, and an eligible inline context has no inline objects.
        layout.axis = RequestedAxis::Both;
        layout.known_dimensions_are_definite = Size {
            width: true,
            height: true,
        };
        layout.vertical_margins_are_collapsible = Line::FALSE;
        if self.numeric.writing_mode == WritingMode::HorizontalTb {
            // Text uses the available inline width and its measured line height.
            // A known height already overrides available height in the leaf.
            layout.available_space.height = AvailableSpace::MaxContent;
            if layout.parent_writing_mode == WritingMode::HorizontalTb && lengths.height {
                // Keep the basis for percentage box edges and height constraints.
                // With horizontal axes and absolute/auto heights, only width is used.
                layout.parent_size.height = None;
            }
        }
        self
    }
}

#[derive(Debug)]
struct ResultEntry {
    inputs: InlineMeasurementInputs,
    style: NumericStyleSnapshot,
    output: LayoutOutput,
    restored: bool,
}

#[derive(Debug)]
struct OwnerEntry {
    owner: LayoutBoxId,
    results: Vec<ResultEntry>,
}

#[derive(Debug)]
pub(super) struct InlineMeasurements {
    owners: Vec<OwnerEntry>,
    slots: SecondaryMap<LayoutBoxId, NonZeroU32>,
    retained_hits: usize,
}

impl InlineMeasurements {
    pub(super) fn new() -> Self {
        Self {
            owners: Vec::new(),
            slots: SecondaryMap::new(),
            retained_hits: 0,
        }
    }

    pub(super) fn contains(&self, owner: LayoutBoxId) -> bool {
        self.slots.contains_key(owner)
    }

    pub(super) fn retain_owners(&mut self, mut keep: impl FnMut(LayoutBoxId) -> bool) {
        let previous_len = self.owners.len();
        self.owners.retain(|entry| keep(entry.owner));
        if self.owners.len() == previous_len {
            return;
        }
        self.slots.clear();

        for (slot, entry) in self.owners.iter().enumerate() {
            self.slots.insert(entry.owner, cache_slot(slot));
        }
    }

    pub(super) fn discard_owner(&mut self, owner: LayoutBoxId) {
        let Some(slot) = self.slots.remove(owner) else {
            return;
        };
        let slot = (slot.get() - 1) as usize;
        self.owners.swap_remove(slot);
        if let Some(moved) = self.owners.get(slot) {
            self.slots.insert(moved.owner, cache_slot(slot));
        }
    }

    pub(super) fn reset_hits(&mut self) {
        self.retained_hits = 0;
        for owner in &mut self.owners {
            for result in &mut owner.results {
                result.restored = true;
            }
        }
    }

    pub(super) fn hits(&self) -> usize {
        self.retained_hits
    }

    pub(super) fn lookup(
        &mut self,
        owner: LayoutBoxId,
        inputs: InlineMeasurementInputs,
        style: &NumericStyle,
    ) -> Option<LayoutOutput> {
        let slot = (self.slots.get(owner)?.get() - 1) as usize;
        let inputs = inputs.comparison_key(style.comparison_lengths());
        let results = &mut self.owners[slot].results;
        let index = results
            .iter()
            .position(|result| result.inputs == inputs && style.matches_snapshot(&result.style))?;
        let result = results.remove(index);
        let output = result.output.clone();
        if result.restored {
            self.retained_hits = self.retained_hits.saturating_add(1);
        }
        results.push(result);
        Some(output)
    }

    pub(super) fn store(
        &mut self,
        owner: LayoutBoxId,
        inputs: InlineMeasurementInputs,
        style: NumericStyleSnapshot,
        output: LayoutOutput,
    ) {
        assert_eq!(inputs.numeric.layout.run_mode, RunMode::ComputeSize);
        let inputs = inputs.comparison_key(style.comparison_lengths());
        let slot = if let Some(slot) = self.slots.get(owner) {
            (slot.get() - 1) as usize
        } else {
            let slot = self.owners.len();
            self.owners.push(OwnerEntry {
                owner,
                results: Vec::with_capacity(1),
            });
            self.slots.insert(owner, cache_slot(slot));
            slot
        };
        let results = &mut self.owners[slot].results;
        if let Some(index) = results.iter().position(|result| {
            result.inputs == inputs
                && (Rc::ptr_eq(&result.style, &style) || result.style.same_snapshot(&style))
        }) {
            results.remove(index);
        } else if results.len() == CAPACITY {
            results.remove(0);
        }
        results.push(ResultEntry {
            inputs,
            style,
            output,
            restored: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LayoutDisplay, style::InlineDirection};
    use taffy::{Dimension, Rect, Style};

    fn inputs(width: f32) -> InlineMeasurementInputs {
        InlineMeasurementInputs {
            numeric: InlineNumericInputs {
                layout: taffy::LayoutInput {
                    run_mode: RunMode::ComputeSize,
                    available_space: Size {
                        width: AvailableSpace::Definite(width),
                        height: AvailableSpace::MaxContent,
                    },
                    ..taffy::LayoutInput::HIDDEN
                },
                writing_mode: WritingMode::HorizontalTb,
                resolved_aspect_ratio: None,
                scrollbar_insets: Rect::zero(),
                display: LayoutDisplay::Block,
                alignment: parley::Alignment::Start,
                direction: InlineDirection::Ltr,
                parent_is_flex_or_grid: false,
            },
            measure_baselines: true,
        }
    }

    #[test]
    fn dense_owner_indices_reject_a_retired_generation_without_removing_its_replacement() {
        let mut arena = slotmap::SlotMap::<LayoutBoxId, ()>::with_key();
        let retired = arena.insert(());
        let style = NumericStyle::explicit(Style::default());
        let input = inputs(100.0);
        let mut measurement = InlineMeasurements::new();
        let mut accepted = super::super::InlineNumericReuse::new();
        let mut final_input = input.numeric;
        final_input.layout.run_mode = RunMode::PerformLayout;
        measurement.store(
            retired,
            input,
            style.clone().into_snapshot(),
            LayoutOutput::HIDDEN,
        );
        accepted.store(
            retired,
            final_input,
            style.clone().into_snapshot(),
            LayoutOutput::HIDDEN,
        );
        arena.remove(retired);
        let current = arena.insert(());
        assert_ne!(retired, current);
        measurement.store(
            current,
            input,
            style.clone().into_snapshot(),
            LayoutOutput::DEFAULT,
        );
        accepted.store(
            current,
            final_input,
            style.clone().into_snapshot(),
            LayoutOutput::DEFAULT,
        );
        assert!(measurement.lookup(retired, input, &style).is_none());
        assert!(accepted.lookup(retired, final_input, &style).is_none());
        measurement.discard_owner(retired);
        accepted.discard_owner(retired);
        assert_eq!(
            measurement.lookup(current, input, &style),
            Some(LayoutOutput::DEFAULT)
        );
        assert_eq!(
            accepted.lookup(current, final_input, &style),
            Some(LayoutOutput::DEFAULT)
        );
    }

    #[test]
    fn pure_text_measurements_keep_height_dependencies_in_the_key() {
        let mut original = inputs(100.0);
        original.numeric.layout.parent_size.height = Some(200.0);
        original.numeric.layout.available_space.height = AvailableSpace::Definite(80.0);
        let mut changed = original;
        changed.numeric.layout.parent_size.height = Some(260.0);
        changed.numeric.layout.available_space.height = AvailableSpace::Definite(90.0);
        changed.numeric.layout.axis = RequestedAxis::Horizontal;

        let auto = Style::<style::Atom>::default();
        assert_eq!(
            original.comparison_key(ComparisonLengths::for_style(&auto)),
            changed.comparison_key(ComparisonLengths::for_style(&auto))
        );
        let percent = Style::<style::Atom> {
            size: Size {
                width: Dimension::length(100.0),
                height: Dimension::percent(0.5),
            },
            ..Style::default()
        };
        assert_ne!(
            original.comparison_key(ComparisonLengths::for_style(&percent)),
            changed.comparison_key(ComparisonLengths::for_style(&percent))
        );

        original.numeric.writing_mode = WritingMode::VerticalRl;
        changed.numeric.writing_mode = WritingMode::VerticalRl;
        assert_ne!(
            original.comparison_key(ComparisonLengths::for_style(&auto)),
            changed.comparison_key(ComparisonLengths::for_style(&auto))
        );
        changed = original;
        changed.numeric.layout.known_dimensions.height = Some(25.0);
        assert_ne!(
            original.comparison_key(ComparisonLengths::for_style(&auto)),
            changed.comparison_key(ComparisonLengths::for_style(&auto))
        );
    }

    #[test]
    fn inline_measurements_bound_results_and_distinguish_retained_hits() {
        let owner = LayoutBoxId::from_index(0);
        let style = NumericStyle::explicit(Style::default());
        let mut cache = InlineMeasurements::new();
        for width in 0..CAPACITY {
            cache.store(
                owner,
                inputs(width as f32),
                style.clone().into_snapshot(),
                LayoutOutput::HIDDEN,
            );
        }
        assert!(cache.lookup(owner, inputs(0.0), &style).is_some());
        assert_eq!(cache.hits(), 0);
        cache.reset_hits();
        assert!(cache.lookup(owner, inputs(0.0), &style).is_some());
        assert_eq!(cache.hits(), 1);
        cache.store(
            owner,
            inputs(100.0),
            style.clone().into_snapshot(),
            LayoutOutput::DEFAULT,
        );
        assert_eq!(
            cache.lookup(owner, inputs(100.0), &style),
            Some(LayoutOutput::DEFAULT)
        );
        assert_eq!(cache.hits(), 1, "new results are not previous-pass hits");
        assert!(cache.lookup(owner, inputs(1.0), &style).is_none());
        assert!(cache.lookup(owner, inputs(0.0), &style).is_some());
        for width in 100..140 {
            cache.store(
                owner,
                inputs(width as f32),
                style.clone().into_snapshot(),
                LayoutOutput::HIDDEN,
            );
            assert_eq!(cache.owners[0].results.len(), CAPACITY);
        }
    }

    #[test]
    fn inline_measurement_owner_retirement_releases_keys_and_never_revives_them() {
        let mut cache = InlineMeasurements::new();
        let owner = LayoutBoxId::from_index(2);
        let style = NumericStyle::explicit(Style::default());
        cache.store(
            owner,
            inputs(100.0),
            style.clone().into_snapshot(),
            LayoutOutput::DEFAULT,
        );
        cache.retain_owners(|id| id != owner);
        assert!(!cache.contains(owner));
        assert!(cache.owners.is_empty());
        cache.retain_owners(|_| true);
        assert!(cache.lookup(owner, inputs(100.0), &style).is_none());
    }

    #[test]
    fn a_size_override_invalidates_memoized_length_checks() {
        let mut style = NumericStyle::explicit(Style::default());
        let mut probe = inputs(100.0);
        probe.numeric.layout.parent_writing_mode = WritingMode::HorizontalTb;
        probe.numeric.layout.parent_size.height = Some(240.0);
        assert_eq!(
            probe
                .comparison_key(style.comparison_lengths())
                .numeric
                .layout
                .parent_size
                .height,
            None,
        );

        style.set_size(Size {
            width: Dimension::auto(),
            height: Dimension::percent(0.5),
        });
        assert_eq!(
            probe
                .comparison_key(style.comparison_lengths())
                .numeric
                .layout
                .parent_size
                .height,
            Some(240.0),
        );
    }
}
