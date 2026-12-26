//! Conservative broad-phase bounds for runs with a common translation.
//! The exact fragment checks still own clipping, pointer events and order.
use super::{
    BranchTranslation, FrozenLayoutBox, LayoutPoint,
    fragments::{LocalBounds, Run},
};
use std::sync::OnceLock;

// Each block indexes exactly BLOCK consecutive coordinate owners, all
// children of the same parent. Align starts relative to that parent so
// small intervening subtrees cannot shift all subsequent block boundaries.
const BLOCK: usize = 32;

#[derive(Default)]
pub(crate) struct HitIndex(OnceLock<Box<[OnceLock<HitBlock>]>>);

impl HitIndex {
    pub(crate) fn reservation(boxes: usize) -> usize {
        (boxes / BLOCK).saturating_mul(size_of::<OnceLock<HitBlock>>())
    }

    // A complete block starting at i fits in slot i/BLOCK. Since starts
    // cannot overlap, an edit can intersect only its own or the prior slot.
    pub(super) fn invalidate<N>(&mut self, owners: &[FrozenLayoutBox<N>]) {
        let Some(slots) = self.0.get_mut() else {
            return;
        };
        for owner in owners {
            let i = owner.id.index();
            for j in (i / BLOCK).saturating_sub(1)..=i / BLOCK {
                if let Some(slot) = slots.get_mut(j)
                    && slot
                        .get()
                        .is_some_and(|block| i.wrapping_sub(block.first) < BLOCK)
                {
                    slot.take();
                }
            }
        }
    }

    pub(super) fn skip<N>(
        &self,
        runs: &[Run],
        records: &[FrozenLayoutBox<N>],
        space: &HitSpace<'_>,
    ) -> Option<usize> {
        let first = runs[0].owner();
        let parent = records[first].layout_parent?;
        if !first.wrapping_sub(parent.index() + 1).is_multiple_of(BLOCK)
            || runs.len() < BLOCK
            || records.len() - first < BLOCK
        {
            return None;
        }
        let slots = self.0.get_or_init(|| {
            (0..records.len() / BLOCK)
                .map(|_| OnceLock::new())
                .collect()
        });
        let slot = &slots[first / BLOCK];
        if slot.get().is_none() {
            let mut block = HitBlock {
                first,
                min: [f64::INFINITY; 2],
                max: [f64::NEG_INFINITY; 2],
                bounds: LocalBounds::empty(),
            };
            for (i, run) in runs[..BLOCK].iter().enumerate() {
                #[cfg(feature = "projection-bench")]
                super::read_profile::Read::hit_run();
                let item = &records[run.owner()];
                if run.owner() != first + i
                    || item.layout_parent != Some(parent)
                    || item.svg_layout.is_some()
                {
                    return None;
                }
                let [x, y] = space.offset(item)?;
                block.min[0] = block.min[0].min(x);
                block.min[1] = block.min[1].min(y);
                block.max[0] = block.max[0].max(x);
                block.max[1] = block.max[1].max(y);
                block.bounds.include(run.bounds.min, run.bounds.max);
            }
            let _ = slot.set(block);
        }
        let block = slot.get()?;
        (block.first == first && block.misses(space)).then_some(BLOCK)
    }
}

struct HitBlock {
    first: usize,
    min: [f64; 2],
    max: [f64; 2],
    bounds: LocalBounds,
}

impl HitBlock {
    fn misses(&self, space: &HitSpace<'_>) -> bool {
        // Inverse translation is monotone even after the final f32 rounding.
        // Combining offsets with the far edges in f32 could round inward.
        let hi = space.local(self.min);
        let lo = space.local(self.max);
        hi.x < self.bounds.min.x
            || hi.y < self.bounds.min.y
            || lo.x >= self.bounds.max.x
            || lo.y >= self.bounds.max.y
    }
}

/// A translated group uses offsets from its parent. Unmoved siblings
/// already have viewport translations in the publication's reference frame.
pub(super) struct HitSpace<'a> {
    pub(super) group: Option<&'a BranchTranslation>,
    pub(super) base: [f64; 2],
    pub(super) shift: [f64; 2],
    pub(super) point: LayoutPoint,
}

impl HitSpace<'_> {
    pub(super) fn offset<N>(&self, item: &FrozenLayoutBox<N>) -> Option<[f64; 2]> {
        if let Some(group) = self.group {
            let d = group.offset(item);
            return Some([f64::from(d.x), f64::from(d.y)]);
        }
        #[cfg(feature = "projection-bench")]
        super::read_profile::Read::coordinate();
        let [1., 0., 0., 1., x, y] = item.coordinate_space.local_to_viewport.coefficients else {
            return None;
        };
        (x.is_finite() && y.is_finite()).then_some([x, y])
    }

    pub(super) fn local(&self, offset: [f64; 2]) -> LayoutPoint {
        // Match coordinate_space and inverse.map_point exactly.
        LayoutPoint::new(
            (f64::from(self.point.x) - (self.base[0] + offset[0] + self.shift[0])) as f32,
            (f64::from(self.point.y) - (self.base[1] + offset[1] + self.shift[1])) as f32,
        )
    }
}

#[test]
fn an_inward_rounded_right_edge_cannot_reject_a_whole_block() {
    let block = HitBlock {
        first: 7,
        min: [1.125, 0.],
        max: [1.125, 0.],
        bounds: LocalBounds {
            min: LayoutPoint::ZERO,
            max: LayoutPoint::new(1.1, 1.),
        },
    };
    let edge = 1.125 + block.bounds.max.x;
    let mut space = HitSpace {
        group: None,
        base: [0., 0.],
        shift: [0., 0.],
        point: LayoutPoint::new(edge, 0.),
    };
    assert!(block.bounds.contains(space.local(block.min)));
    assert!(!block.misses(&space));
    space.point.x = edge.next_up();
    assert!(block.misses(&space));
}
