use std::ops::Range;

use moli_layout::PrintBreaks;

use super::PdfError;

pub(super) enum PdfPages {
    Uniform { height: f64, count: usize },
    Paginated(Vec<f64>),
}

impl PdfPages {
    pub fn uniform(document_height: f64, height: f64) -> Result<Self, PdfError> {
        let count = (document_height / height).ceil().max(1.0);
        if !height.is_finite() || height <= 0.0 || !count.is_finite() || count >= usize::MAX as f64
        {
            return Err(PdfError::InvalidParameters);
        }
        Ok(Self::Uniform {
            height,
            count: count as usize,
        })
    }

    pub fn paginated(
        document_height: f64,
        height: f64,
        breaks: &PrintBreaks,
    ) -> Result<Self, PdfError> {
        let uniform = Self::uniform(document_height, height)?;
        if breaks.opportunities.is_empty() && breaks.forced.is_empty() && breaks.avoid.is_empty() {
            return Ok(uniform);
        }

        let avoid = fitting_avoid_intervals(&breaks.avoid, height);
        let opportunities: Vec<_> = breaks
            .opportunities
            .iter()
            .copied()
            .filter(|&y| spanning_interval(&avoid, y).is_none())
            .collect();
        let mut cuts = vec![0.0];
        let mut top = 0.0;
        while top < document_height {
            let limit = (top + height).min(document_height);
            let forced = breaks.forced.partition_point(|&y| y <= top);
            let bottom = if let Some(&y) = breaks.forced.get(forced).filter(|&&y| y <= limit) {
                y
            } else if limit == document_height {
                limit
            } else {
                let avoid_start = spanning_interval(&avoid, limit)
                    .map(|range| range.start)
                    .filter(|&y| y > top);
                let candidate =
                    opportunities.partition_point(|&y| y <= avoid_start.unwrap_or(limit));
                candidate
                    .checked_sub(1)
                    .map(|index| opportunities[index])
                    .filter(|&y| y > top)
                    .or(avoid_start)
                    .unwrap_or(limit)
            };
            if bottom <= top {
                return Err(PdfError::InvalidParameters);
            }
            cuts.push(bottom);
            top = bottom;
        }
        Ok(Self::Paginated(cuts))
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Uniform { count, .. } => *count,
            Self::Paginated(cuts) => cuts.len() - 1,
        }
    }

    pub fn band(&self, index: usize) -> Range<f64> {
        match self {
            Self::Uniform { height, .. } => index as f64 * height..(index + 1) as f64 * height,
            Self::Paginated(cuts) => cuts[index]..cuts[index + 1],
        }
    }

    pub fn at(&self, y: f64) -> usize {
        match self {
            Self::Uniform { height, count } => ((y / height).floor() as usize).min(count - 1),
            Self::Paginated(cuts) => cuts
                .partition_point(|&edge| edge <= y)
                .saturating_sub(1)
                .min(cuts.len() - 2),
        }
    }
}

fn fitting_avoid_intervals(ranges: &[Range<f64>], height: f64) -> Vec<Range<f64>> {
    let mut ranges: Vec<_> = ranges
        .iter()
        .filter(|range| range.end - range.start <= height)
        .cloned()
        .collect();
    ranges.sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
    let mut merged: Vec<Range<f64>> = Vec::new();
    for range in ranges {
        if let Some(previous) = merged.last_mut()
            && range.start < previous.end
        {
            previous.end = previous.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

fn spanning_interval(ranges: &[Range<f64>], y: f64) -> Option<&Range<f64>> {
    let index = ranges.partition_point(|range| range.start < y);
    let range = ranges.get(index.checked_sub(1)?)?;
    (y < range.end).then_some(range)
}
