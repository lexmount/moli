use std::ops::Range;

use crate::LayoutBoxId;

use super::{output_ranges_are_monotonic, overlapping_output_indices};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineSourceMapEntry {
    pub(crate) output_range: Range<usize>,
    pub(crate) box_id: LayoutBoxId,
    pub(crate) source_byte_range: Range<usize>,
    pub(crate) source_utf16_range: Range<usize>,
}

impl InlineSourceMapEntry {
    fn starts_after(&self, previous: &Self) -> bool {
        fn adjacent(left: &Range<usize>, right: &Range<usize>) -> bool {
            left.end == right.start && left.len() == right.len()
        }

        self.box_id == previous.box_id
            && adjacent(&previous.output_range, &self.output_range)
            && adjacent(&previous.source_byte_range, &self.source_byte_range)
            && adjacent(&previous.source_utf16_range, &self.source_utf16_range)
    }
}

#[derive(Clone, Debug)]
struct InlineSourceRun {
    source: InlineSourceMapEntry,
    first_index: usize,
    len: usize,
}

impl InlineSourceRun {
    fn output_end(&self) -> usize {
        self.source.output_range.start + self.len * self.source.output_range.len()
    }

    fn entry(&self, index: usize) -> InlineSourceMapEntry {
        let offset = index - self.first_index;
        let shifted = |range: &Range<usize>| {
            let delta = offset * range.len();
            range.start + delta..range.end + delta
        };
        InlineSourceMapEntry {
            output_range: shifted(&self.source.output_range),
            box_id: self.source.box_id,
            source_byte_range: shifted(&self.source.source_byte_range),
            source_utf16_range: shifted(&self.source.source_utf16_range),
        }
    }
}

/// Maps normalized text back to its DOM source. Consecutive origins with the
/// same source and offset strides need only one record. Queries still expand
/// them into exact character entries, including separate origins for merged
/// whitespace and separate output entries for case expansion.
#[derive(Clone, Debug)]
pub(crate) struct InlineSourceMap {
    storage: SourceMapStorage,
    len: usize,
}

#[derive(Clone, Debug)]
enum SourceMapStorage {
    Entries(Vec<InlineSourceMapEntry>),
    Runs(Vec<InlineSourceRun>),
}

impl Default for InlineSourceMap {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl InlineSourceMap {
    pub(crate) fn new(entries: Vec<InlineSourceMapEntry>) -> Self {
        debug_assert!(output_ranges_are_monotonic(&entries));
        let len = entries.len();
        let chunks = || entries.chunk_by(|left, right| right.starts_after(left));
        let run_count = chunks().count();
        let storage = if run_count * size_of::<InlineSourceRun>()
            < len * size_of::<InlineSourceMapEntry>()
            && entries.iter().all(|source| !source.output_range.is_empty())
        {
            let mut first_index = 0;
            let mut runs = Vec::with_capacity(run_count);
            for chunk in chunks() {
                runs.push(InlineSourceRun {
                    source: chunk[0].clone(),
                    first_index,
                    len: chunk.len(),
                });
                first_index += chunk.len();
            }
            SourceMapStorage::Runs(runs)
        } else {
            SourceMapStorage::Entries(entries)
        };
        Self { storage, len }
    }

    pub(crate) fn get(&self, index: usize) -> Option<InlineSourceMapEntry> {
        match &self.storage {
            SourceMapStorage::Entries(entries) => entries.get(index).cloned(),
            SourceMapStorage::Runs(runs) => {
                if index >= self.len {
                    return None;
                }
                let run = runs.partition_point(|run| run.first_index <= index) - 1;
                Some(runs[run].entry(index))
            }
        }
    }

    pub(crate) fn references_only(&self, mut contains: impl FnMut(LayoutBoxId) -> bool) -> bool {
        match &self.storage {
            SourceMapStorage::Entries(entries) => {
                entries.iter().all(|entry| contains(entry.box_id))
            }
            SourceMapStorage::Runs(runs) => runs.iter().all(|run| contains(run.source.box_id)),
        }
    }

    pub(crate) fn overlapping(
        &self,
        range: &Range<usize>,
    ) -> impl Iterator<Item = (usize, InlineSourceMapEntry)> + '_ {
        let indices = match &self.storage {
            SourceMapStorage::Entries(entries) => overlapping_output_indices(entries, range),
            SourceMapStorage::Runs(runs) => Self::overlapping_runs(runs, range),
        };
        indices.map(|index| (index, self.get(index).expect("source map index")))
    }

    fn overlapping_runs(runs: &[InlineSourceRun], range: &Range<usize>) -> Range<usize> {
        if range.is_empty() {
            return 0..0;
        }
        let first = runs.partition_point(|run| run.output_end() <= range.start);
        let selected = &runs[first..];
        let end = selected.partition_point(|run| run.source.output_range.start < range.end);
        let [first, ..] = &selected[..end] else {
            return 0..0;
        };
        let last = &selected[end - 1];
        let left = &first.source.output_range;
        let right = &last.source.output_range;
        let start_in_run = range.start.saturating_sub(left.start) / left.len();
        let end_in_run = (range.end - right.start)
            .div_ceil(right.len())
            .min(last.len);
        first.first_index + start_in_run..last.first_index + end_in_run
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_preserve_partial_overlaps_and_duplicate_origins() {
        let first = LayoutBoxId::from_index(0);
        let second = LayoutBoxId::from_index(1);
        let utf16_base = usize::MAX - 32;
        let mut entries = (0..12)
            .map(|index| InlineSourceMapEntry {
                output_range: index * 4..(index + 1) * 4,
                box_id: first,
                source_byte_range: index * 4..(index + 1) * 4,
                source_utf16_range: utf16_base + index * 2..utf16_base + (index + 1) * 2,
            })
            .collect::<Vec<_>>();
        entries.extend([
            InlineSourceMapEntry {
                output_range: 48..49,
                box_id: first,
                source_byte_range: 48..49,
                source_utf16_range: utf16_base + 24..utf16_base + 25,
            },
            InlineSourceMapEntry {
                output_range: 48..49,
                box_id: second,
                source_byte_range: 0..1,
                source_utf16_range: 0..1,
            },
            InlineSourceMapEntry {
                output_range: 52..53,
                box_id: second,
                source_byte_range: 1..3,
                source_utf16_range: 1..2,
            },
            InlineSourceMapEntry {
                output_range: 53..54,
                box_id: second,
                source_byte_range: 1..3,
                source_utf16_range: 1..2,
            },
        ]);
        let map = InlineSourceMap::new(entries.clone());
        assert!(matches!(map.storage, SourceMapStorage::Runs(_)));
        assert_eq!(
            (0..entries.len())
                .map(|index| map.get(index).unwrap())
                .collect::<Vec<_>>(),
            entries
        );
        assert!(map.get(entries.len()).is_none());
        for start in 0..56 {
            for end in start..56 {
                let range = start..end;
                let expected = overlapping_output_indices(&entries, &range)
                    .map(|index| (index, entries[index].clone()))
                    .collect::<Vec<_>>();
                assert_eq!(map.overlapping(&range).collect::<Vec<_>>(), expected);
            }
        }
    }
}
