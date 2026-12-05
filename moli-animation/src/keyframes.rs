/// Resolve each missing run between its adjacent explicit offsets. Offsets are
/// not sorted: an out-of-order declaration is invalid rather than reordered.
pub fn resolve_keyframe_offsets(offsets: &[Option<f64>]) -> Option<Vec<f64>> {
    let mut previous = 0.0;
    for value in offsets.iter().flatten() {
        if !value.is_finite() || !(0.0..=1.0).contains(value) || *value < previous {
            return None;
        }
        previous = *value;
    }
    if offsets.is_empty() {
        return Some(Vec::new());
    }
    let mut result = offsets.to_vec();
    let last = result.len() - 1;
    if result[last].is_none() {
        result[last] = Some(1.0);
    }
    if result[0].is_none() {
        result[0] = Some(0.0);
    }
    let mut start = 0;
    while start < last {
        let end = (start + 1..=last).find(|i| result[*i].is_some())?;
        let from = result[start]?;
        let to = result[end]?;
        for (index, value) in result.iter_mut().enumerate().take(end).skip(start + 1) {
            *value = Some(from + (to - from) * (index - start) as f64 / (end - start) as f64);
        }
        start = end;
    }
    result.into_iter().collect()
}

/// Complete a sorted track with neutral endpoints that are resolved by the
/// caller when interpolating.
pub fn ensure_neutral_endpoints<V, E>(values: &mut Vec<KeyframeValue<V, E>>) {
    if values.is_empty() {
        return;
    }
    if values.first().is_none_or(|v| v.offset != 0.0) {
        values.insert(0, KeyframeValue::underlying(0.0));
    }
    if values.last().is_none_or(|v| v.offset != 1.0) {
        values.push(KeyframeValue::underlying(1.0));
    }
}

/// Per-property keyframe information survives interval selection and sorting.
#[derive(Clone, Debug)]
pub struct KeyframeValue<V, E> {
    pub offset: f64,
    /// None is a neutral endpoint, resolved against the current underlying
    /// value during effect-stack composition, never against creation-time style.
    pub value: Option<V>,
    pub easing: Option<E>,
}
impl<V, E> KeyframeValue<V, E> {
    pub fn new(offset: f64, value: V) -> Self {
        Self {
            offset,
            value: Some(value),
            easing: None,
        }
    }
    pub fn underlying(offset: f64) -> Self {
        Self {
            offset,
            value: None,
            easing: None,
        }
    }
}

/// Borrow the selected interval. The caller supplies property identity,
/// endpoint resolution and interval easing.
pub struct KeyframeInterval<'a, V, E> {
    pub from: &'a KeyframeValue<V, E>,
    pub to: &'a KeyframeValue<V, E>,
    pub progress: f64,
}

pub fn sample_keyframe_interval<V, E>(
    values: &[KeyframeValue<V, E>],
    progress: f64,
) -> Option<KeyframeInterval<'_, V, E>> {
    let first = values.first()?;
    let last = values.last()?;
    let (from, to) = if progress < 0.0 && values.get(1).is_some_and(|v| v.offset == 0.0) {
        (first, first)
    } else if progress >= 1.0
        && values
            .get(values.len().saturating_sub(2))
            .is_some_and(|v| v.offset == 1.0)
    {
        (last, last)
    } else {
        let pair = values
            .windows(2)
            .rev()
            .find(|v| v[0].offset <= progress && v[0].offset < 1.0)
            .or_else(|| values.windows(2).next())?;
        (&pair[0], &pair[1])
    };
    let range = to.offset - from.offset;
    let local = if range == 0.0 {
        1.0
    } else {
        (progress - from.offset) / range
    };
    Some(KeyframeInterval {
        from,
        to,
        progress: local,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_runs_use_adjacent_explicit_offsets() {
        assert_eq!(
            resolve_keyframe_offsets(&[Some(0.0), Some(0.6), None, Some(1.0)]),
            Some(vec![0.0, 0.6, 0.8, 1.0])
        );
        let values =
            resolve_keyframe_offsets(&[None, Some(0.2), None, None, Some(0.8), None]).unwrap();
        assert!(
            values
                .iter()
                .zip([0.0, 0.2, 0.4, 0.6, 0.8, 1.0])
                .all(|(a, b)| (a - b).abs() < 1e-15)
        );
        assert_eq!(resolve_keyframe_offsets(&[None]), Some(vec![1.0]));
    }
    #[test]
    fn explicit_order_and_range_are_validated_without_sorting() {
        assert!(resolve_keyframe_offsets(&[Some(0.6), Some(0.2)]).is_none());
        assert!(resolve_keyframe_offsets(&[Some(f64::NAN)]).is_none());
        assert!(resolve_keyframe_offsets(&[Some(-0.1)]).is_none());
        assert_eq!(
            resolve_keyframe_offsets(&[Some(0.5), Some(0.5)]),
            Some(vec![0.5, 0.5])
        );
    }
}
