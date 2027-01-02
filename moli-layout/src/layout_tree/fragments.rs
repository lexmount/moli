//! The one-shot path keeps its construction buffer. A retained publication
//! transfers each coordinate owner's complete result to independent storage.
//! Layout order and fragment identity are deliberately separate.
use super::{
    LayoutCoordinateSpaceId, LayoutFragment, LayoutFragmentId, LayoutPoint, LayoutRect,
    MAX_RETAINED_LAYOUT_FRAGMENTS,
};
use std::ops::{Index, Range};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutFragments {
    pub(crate) dense: Vec<LayoutFragment>,
    owners: Option<Box<Owners>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Owners {
    runs: Vec<Run>,
    len: usize,
    // Only variable-length replacements need an address outside the original
    // ranges. Entries are ordered by address, and point at live runs only.
    moved: Vec<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Run {
    base: usize,
    bounds: LocalBounds,
    pub(crate) items: Box<[LayoutFragment]>,
}

/// Keep the far edges directly. Rounding (right - left) + left could
/// otherwise exclude an edge point accepted by an individual fragment.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LocalBounds {
    min: LayoutPoint,
    max: LayoutPoint,
}

impl LocalBounds {
    fn new(items: &[LayoutFragment]) -> Self {
        let mut min = LayoutPoint::new(f32::INFINITY, f32::INFINITY);
        let mut max = LayoutPoint::new(f32::NEG_INFINITY, f32::NEG_INFINITY);
        // A scroll container clips the lines that it scrolls, so its own box
        // bounds them at every scroll offset.
        let unscrolled = items
            .iter()
            .filter(|fragment| !fragment.coordinate_space.is_scrolled_contents());
        for f in unscrolled {
            min.x = min.x.min(f.rect.x);
            min.y = min.y.min(f.rect.y);
            max.x = max.x.max(f.rect.right());
            max.y = max.y.max(f.rect.bottom());
        }
        Self { min, max }
    }

    pub(crate) fn contains(&self, p: LayoutPoint) -> bool {
        p.x >= self.min.x && p.x < self.max.x && p.y >= self.min.y && p.y < self.max.y
    }
}

impl Run {
    fn owner(&self) -> usize {
        self.items[0].coordinate_space.index() - 1
    }

    fn start(&self) -> usize {
        self.items[0].id.index()
    }
}

impl Owners {
    fn locate(&self, address: usize) -> Option<usize> {
        if address < MAX_RETAINED_LAYOUT_FRAGMENTS {
            self.runs
                .partition_point(|r| r.base <= address)
                .checked_sub(1)
        } else {
            let at = self
                .moved
                .partition_point(|&(start, _)| start as usize <= address);
            Some(self.moved[at.checked_sub(1)?].1 as usize)
        }
    }

    fn lookup(&self, address: usize) -> Option<&[LayoutFragment]> {
        let run = self.runs.get(self.locate(address)?)?;
        run.items.get(address.checked_sub(run.start())?..)
    }
}

/// A candidate only owns changed runs. The previous publication owns all
/// surviving values until the geometry and registration checks have passed.
pub(crate) struct FragmentEdit {
    cut: usize,
    pub(crate) first_tail_id: usize,
    pub(crate) retained: usize,
    replacements: Vec<(usize, Box<[LayoutFragment]>)>,
    next: usize,
}

impl FragmentEdit {
    pub(crate) fn allocate(&mut self, count: usize) -> Option<usize> {
        let start = self.next;
        self.next = start.checked_add(count)?;
        u32::try_from(self.next).ok()?;
        Some(start)
    }

    pub(crate) fn replace(&mut self, slot: usize, old_len: usize, items: Vec<LayoutFragment>) {
        self.retained = self.retained - old_len + items.len();
        self.replacements.push((slot, items.into_boxed_slice()));
    }

    pub(crate) fn growth(&self, old: &LayoutFragments, tail: &LayoutFragments) -> isize {
        let owners = old.owners.as_ref().unwrap();
        let suffix = tail.owners.as_ref().unwrap();
        let capacity = owners.runs.capacity().max(self.cut + suffix.runs.len());
        let moved = owners
            .moved
            .capacity()
            .max(owners.moved.len() + self.replacements.len());
        (self.retained * size_of::<LayoutFragment>() + moved * size_of::<(u32, u32)>()) as isize
            + (capacity as isize - suffix.runs.capacity() as isize) * size_of::<Run>() as isize
    }

    pub(crate) fn commit(self, old: &mut LayoutFragments, tail: &mut LayoutFragments) {
        let mut owners = old.owners.take().unwrap();
        let suffix = tail.owners.as_mut().unwrap();
        owners.runs.truncate(self.cut);
        owners.runs.reserve_exact(suffix.runs.len());
        owners.runs.append(&mut suffix.runs);
        owners.len = self.retained + suffix.len;
        owners.moved.reserve_exact(self.replacements.len());
        owners.moved.retain(|&(_, i)| (i as usize) < self.cut);
        for (slot, items) in self.replacements {
            let run = &mut owners.runs[slot];
            if run.base != run.start() {
                let key = (run.start() as u32, slot as u32);
                owners
                    .moved
                    .remove(owners.moved.binary_search(&key).unwrap());
            }
            run.bounds = LocalBounds::new(&items);
            run.items = items;
            owners.moved.push((run.start() as u32, slot as u32));
        }
        tail.owners = Some(owners);
    }
}

impl LayoutFragments {
    pub(crate) fn new(items: Vec<LayoutFragment>) -> Self {
        Self {
            dense: items,
            owners: None,
        }
    }

    pub(crate) fn separate_owners(&mut self) {
        let items = std::mem::take(&mut self.dense);
        let len = items.len();
        let mut iter = items.into_iter();
        let mut runs = Vec::new();
        while let Some(first) = iter.as_slice().first() {
            let base = first.id.index();
            let count = iter
                .as_slice()
                .iter()
                .take_while(|f| f.coordinate_space.index() == first.coordinate_space.index())
                .count();
            let items: Box<[_]> = iter.by_ref().take(count).collect();
            runs.push(Run {
                base,
                bounds: LocalBounds::new(&items),
                items,
            });
        }
        self.owners = Some(Box::new(Owners {
            runs,
            len,
            moved: Vec::new(),
        }));
    }

    pub(crate) fn estimated_bytes(&self) -> usize {
        self.owners.as_ref().map_or_else(
            || self.dense.capacity() * size_of::<LayoutFragment>(),
            |o| {
                size_of::<Owners>()
                    + o.runs.capacity() * size_of::<Run>()
                    + o.len * size_of::<LayoutFragment>()
                    + o.moved.capacity() * size_of::<(u32, u32)>()
            },
        )
    }

    pub fn len(&self) -> usize {
        self.owners.as_ref().map_or(self.dense.len(), |o| o.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &LayoutFragment> {
        self.runs().flatten()
    }

    pub(crate) fn runs(&self) -> impl Iterator<Item = &[LayoutFragment]> {
        self.filtered_runs(|_, _| true)
    }

    pub(super) fn filtered_runs(
        &self,
        mut keep: impl FnMut(LayoutCoordinateSpaceId, &LocalBounds) -> bool,
    ) -> impl Iterator<Item = &[LayoutFragment]> {
        std::iter::once(self.dense.as_slice())
            .filter(|s| !s.is_empty())
            .chain(
                self.owners
                    .iter()
                    .flat_map(|o| &o.runs)
                    .filter(move |r| keep(r.items[0].coordinate_space, &r.bounds))
                    .map(|r| r.items.as_ref()),
            )
    }

    /// The ordinal in layout order. Resolve stable IDs with FrozenLayoutTree::fragment.
    pub fn get(&self, index: usize) -> Option<&LayoutFragment> {
        if let Some(o) = &self.owners
            && !o.moved.is_empty()
        {
            return self.iter().nth(index);
        }
        self.lookup(index)?.first()
    }

    fn lookup(&self, address: usize) -> Option<&[LayoutFragment]> {
        match &self.owners {
            Some(o) => o.lookup(address),
            None => self.dense.get(address..),
        }
    }

    pub(crate) fn by_id(&self, id: LayoutFragmentId) -> Option<&LayoutFragment> {
        self.lookup(id.index())?.first()
    }

    pub(crate) fn set_rects(&mut self, rects: &[(LayoutFragmentId, LayoutRect)]) {
        let owners = self.owners.as_mut().unwrap();
        // matches_owner emits consecutive changes for the same context.
        let mut rects = rects;
        while let Some(&(id, _)) = rects.first() {
            let slot = owners.locate(id.index()).unwrap();
            let run = &mut owners.runs[slot];
            let start = run.start();
            while let Some(&(id, rect)) = rects.first() {
                let Some(item) = run.items.get_mut(id.index().wrapping_sub(start)) else {
                    break;
                };
                item.rect = rect;
                rects = &rects[1..];
            }
            run.bounds = LocalBounds::new(&run.items);
        }
    }

    pub(crate) fn slice(&self, range: Range<usize>) -> &[LayoutFragment] {
        if range.is_empty() {
            return &[];
        }
        &self.lookup(range.start).expect("live fragment address")[..range.len()]
    }

    pub(crate) fn owner(&self, i: usize) -> (usize, &[LayoutFragment]) {
        let runs = &self.owners.as_ref().unwrap().runs;
        let slot = runs.partition_point(|r| r.owner() < i);
        (
            slot,
            runs.get(slot)
                .filter(|r| r.owner() == i)
                .map_or(&[], |r| r.items.as_ref()),
        )
    }

    pub(crate) fn edit(&self, prefix: usize) -> Option<(FragmentEdit, &[Run])> {
        let o = self.owners.as_ref()?;
        let cut = o.runs.partition_point(|r| r.owner() < prefix);
        let tail = &o.runs[cut..];
        let retained = o.len - tail.iter().map(|r| r.items.len()).sum::<usize>();
        let first_tail_id = tail.first().map_or_else(
            || o.runs.last().map_or(0, |r| r.base + r.items.len()),
            |r| r.base,
        );
        let next = o
            .moved
            .last()
            .map_or(MAX_RETAINED_LAYOUT_FRAGMENTS, |&(address, slot)| {
                address as usize + o.runs[slot as usize].items.len()
            });
        Some((
            FragmentEdit {
                cut,
                first_tail_id,
                retained,
                replacements: Vec::new(),
                next,
            },
            tail,
        ))
    }
}

impl Index<usize> for LayoutFragments {
    type Output = LayoutFragment;
    fn index(&self, index: usize) -> &Self::Output {
        self.get(index).expect("fragment ordinal out of range")
    }
}
