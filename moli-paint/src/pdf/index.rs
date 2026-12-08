use std::{collections::BTreeSet, ops::Range};

/// Sweep vertical bounds in page order while visiting painting commands in
/// their original order. Each entry is inserted and removed at most once.
pub(super) struct PageIndex {
    starts: std::iter::Peekable<std::vec::IntoIter<(usize, Range<f64>)>>,
    ends: std::iter::Peekable<std::vec::IntoIter<(f64, usize)>>,
    active: BTreeSet<usize>,
}

impl PageIndex {
    pub fn new(bounds: impl IntoIterator<Item = (usize, Range<f64>)>) -> Self {
        let mut starts: Vec<_> = bounds
            .into_iter()
            .filter(|(_, range)| range.start <= range.end)
            .collect();
        let mut ends: Vec<_> = starts
            .iter()
            .map(|(index, range)| (range.end, *index))
            .collect();
        starts.sort_unstable_by(|a, b| a.1.start.total_cmp(&b.1.start));
        ends.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        Self {
            starts: starts.into_iter().peekable(),
            ends: ends.into_iter().peekable(),
            active: BTreeSet::new(),
        }
    }

    pub fn advance(&mut self, band: Range<f64>) -> impl Iterator<Item = usize> + '_ {
        while let Some((_, index)) = self.ends.next_if(|(bottom, _)| *bottom < band.start) {
            self.active.remove(&index);
        }
        while let Some((index, range)) = self.starts.next_if(|(_, range)| range.start <= band.end) {
            if range.end >= band.start {
                self.active.insert(index);
            }
        }
        self.active.iter().copied()
    }

    pub fn candidates(
        index: Option<&mut Self>,
        band: Range<f64>,
        len: usize,
    ) -> impl Iterator<Item = usize> + '_ {
        let all = 0..if index.is_none() { len } else { 0 };
        all.chain(index.map(|index| index.advance(band)).into_iter().flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_page_bands_preserve_crossing_entries_and_boundary_order() {
        let skipped = (2..1_002).map(|id| (id, 1.0..2.0));
        let mut index = PageIndex::new(skipped.chain([
            (0, 0.0..201.0),
            (1, 10.0..100.0),
            (1_002, 110.0..200.0),
            (1_003, 199.0..205.0),
        ]));
        assert_eq!(
            index.advance(100.0..110.0).collect::<Vec<_>>(),
            [0, 1, 1_002]
        );
        assert_eq!(
            index.advance(200.0..201.0).collect::<Vec<_>>(),
            [0, 1_002, 1_003]
        );
    }
}
