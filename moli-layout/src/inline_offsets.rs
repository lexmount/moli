use std::{ops::Range, sync::Arc};

use crate::LayoutBoxId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MappingKind {
    /// One normalized byte per source UTF-16 code unit. Adjacent runs can merge.
    Identity,
    /// Source characters removed by whitespace normalization.
    Collapsed { follows_rendered_space: bool },
    /// A Unicode scalar or text transformation with a different byte length.
    Variable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineMappingUnit {
    pub(crate) box_id: LayoutBoxId,
    pub(crate) source_byte_range: Range<usize>,
    pub(crate) source_utf16_range: Range<usize>,
    pub(crate) output_range: Range<usize>,
    pub(crate) kind: MappingKind,
}

impl InlineMappingUnit {
    pub(crate) fn new(
        box_id: LayoutBoxId,
        source_byte_range: Range<usize>,
        source_utf16_range: Range<usize>,
        output_range: Range<usize>,
    ) -> Self {
        let kind = if output_range.is_empty() {
            MappingKind::Collapsed {
                follows_rendered_space: false,
            }
        } else if source_utf16_range.len() == output_range.len()
            && source_byte_range.len() == source_utf16_range.len()
        {
            MappingKind::Identity
        } else {
            MappingKind::Variable
        };
        Self {
            box_id,
            source_byte_range,
            source_utf16_range,
            output_range,
            kind,
        }
    }

    pub(crate) fn output_for_cluster(&self, cluster: &Range<usize>) -> Range<usize> {
        match self.kind {
            MappingKind::Identity => {
                self.output_range.start.max(cluster.start)..self.output_range.end.min(cluster.end)
            }
            _ => self.output_range.clone(),
        }
    }

    pub(crate) fn after_rendered_space(mut self) -> Self {
        debug_assert!(self.output_range.is_empty());
        self.kind = MappingKind::Collapsed {
            follows_rendered_space: true,
        };
        self
    }

    pub(crate) fn source_utf16_for_output(&self, output: &Range<usize>) -> Range<usize> {
        self.source_for_output(&self.source_utf16_range, output)
    }

    pub(crate) fn source_for_output(
        &self,
        source: &Range<usize>,
        output: &Range<usize>,
    ) -> Range<usize> {
        if self.kind == MappingKind::Identity {
            let start = source.start + (output.start - self.output_range.start);
            start..start + output.len()
        } else {
            source.clone()
        }
    }

    fn output_for_selection(&self, source: &Range<usize>) -> Option<Range<usize>> {
        let start = source.start.max(self.source_utf16_range.start);
        let end = source.end.min(self.source_utf16_range.end);
        if start >= end {
            return None;
        }
        match self.kind {
            MappingKind::Identity => {
                let output_start = self.output_offset(start);
                Some(output_start..output_start + (end - start))
            }
            MappingKind::Collapsed { .. } => None,
            MappingKind::Variable => Some(self.output_range.clone()),
        }
    }

    fn output_offset(&self, offset: usize) -> usize {
        let source = &self.source_utf16_range;
        match self.kind {
            MappingKind::Identity => {
                self.output_range.start + (offset.clamp(source.start, source.end) - source.start)
            }
            MappingKind::Variable if offset >= source.end => self.output_range.end,
            _ => self.output_range.start,
        }
    }
}

/// DOM offsets are UTF-16 code units. The normalized offsets are UTF-8 bytes
/// so they can be used directly for shaping, line geometry, and selection.
#[derive(Debug, Default)]
pub(crate) struct InlineOffsetMapping {
    pub(crate) units: Vec<InlineMappingUnit>,
}

impl InlineOffsetMapping {
    pub(crate) fn push(&mut self, unit: InlineMappingUnit) {
        if let Some(previous) = self.units.last_mut()
            && previous.box_id == unit.box_id
            && previous.output_range.end == unit.output_range.start
        {
            if previous.kind == MappingKind::Identity
                && unit.kind == MappingKind::Identity
                && previous.source_utf16_range.end == unit.source_utf16_range.start
            {
                previous.source_utf16_range.end = unit.source_utf16_range.end;
                previous.source_byte_range.end = unit.source_byte_range.end;
                previous.output_range.end = unit.output_range.end;
                return;
            }
            if previous.source_utf16_range == unit.source_utf16_range {
                // A case transform can emit multiple scalars for one source.
                previous.output_range.end = unit.output_range.end;
                previous.kind = MappingKind::Variable;
                return;
            }
        }
        self.units.push(unit);
    }
}

/// Maps one source box's selection to the nonempty part of the shaped text.
pub(crate) fn selected_output(
    units: &[InlineMappingUnit],
    source: &Range<usize>,
) -> Option<Range<usize>> {
    let first = units.partition_point(|unit| unit.source_utf16_range.end <= source.start);
    units[first..]
        .iter()
        .take_while(|unit| unit.source_utf16_range.start < source.end)
        .filter_map(|unit| unit.output_for_selection(source))
        .reduce(|first, last| first.start..last.end)
}

pub(crate) fn caret_output(units: &[InlineMappingUnit], source: usize) -> Option<usize> {
    let index = units.partition_point(|unit| unit.source_utf16_range.end < source);
    let unit = units.get(index).or_else(|| units.last())?;
    if unit.output_range.is_empty() {
        // Generated bidi controls can lie between the collapsed unit and the
        // nearest rendered character. Resolve against this source's text.
        if let Some(next) = units[index.min(units.len())..]
            .iter()
            .find(|next| !next.output_range.is_empty())
        {
            return Some(next.output_range.start);
        }
        if let Some(previous) = units[..index]
            .iter()
            .rfind(|previous| !previous.output_range.is_empty())
        {
            return Some(previous.output_range.end);
        }
    }
    Some(unit.output_offset(source))
}

/// A frozen source box shares the IFC's units with layout and selection paint.
pub(crate) struct PublishedTextOffsets {
    pub(crate) mapping: Arc<InlineOffsetMapping>,
    pub(crate) unit_indices: Range<usize>,
}

impl PublishedTextOffsets {
    fn units(&self) -> &[InlineMappingUnit] {
        &self.mapping.units[self.unit_indices.clone()]
    }

    pub(crate) fn output_for_range(&self, source: &Range<usize>) -> Option<Range<usize>> {
        let units = self.units();
        if source.start > source.end
            || source.end < units.first()?.source_utf16_range.start
            || source.start > units.last()?.source_utf16_range.end
        {
            return None;
        }
        selected_output(units, source).or_else(|| {
            let offset = caret_output(units, source.start)?;
            Some(offset..offset)
        })
    }

    pub(crate) fn source_at_fragment_end(&self, output_end: usize, source_end: usize) -> usize {
        let units = self.units();
        let index = units.partition_point(|unit| unit.source_utf16_range.start < source_end);
        // A space within this source can advance the caret across its tail.
        // At the end of the source, the rendered glyph is the last caret stop.
        if let [tail, next, ..] = &units[index..]
            && matches!(
                tail.kind,
                MappingKind::Collapsed {
                    follows_rendered_space: true
                }
            )
            && tail.output_range.start == output_end
            && next.output_range.start == output_end
        {
            return tail.source_utf16_range.end;
        }
        source_end
    }
}
