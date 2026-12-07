use std::{collections::BTreeSet, ops::Range};

/// Sweep vertical bounds in page order while visiting painting commands in
/// their original order. Each entry is inserted and removed at most once.
pub(super) struct PageIndex {
    starts: std::iter::Peekable<std::vec::IntoIter<(f64, usize)>>,
    ends: std::iter::Peekable<std::vec::IntoIter<(f64, usize)>>,
    active: BTreeSet<usize>,
}

impl PageIndex {
    pub fn new(bounds: impl IntoIterator<Item = (usize, Range<f64>)>) -> Self {
        let (mut starts, mut ends): (Vec<_>, Vec<_>) = bounds
            .into_iter()
            .filter(|(_, range)| range.start <= range.end)
            .map(|(index, range)| ((range.start, index), (range.end, index)))
            .unzip();
        starts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        ends.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        Self {
            starts: starts.into_iter().peekable(),
            ends: ends.into_iter().peekable(),
            active: BTreeSet::new(),
        }
    }

    pub fn advance(&mut self, band: Range<f64>) -> impl Iterator<Item = usize> + '_ {
        while let Some((_, index)) = self.starts.next_if(|(top, _)| *top <= band.end) {
            self.active.insert(index);
        }
        while let Some((_, index)) = self.ends.next_if(|(bottom, _)| *bottom < band.start) {
            self.active.remove(&index);
        }
        self.active.iter().copied()
    }
}
