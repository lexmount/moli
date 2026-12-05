use std::collections::HashSet;

/// Resolve composite AbortSignal inputs to their source signals in input order.
pub(crate) fn collect_source_signals<'a>(
    inputs: impl IntoIterator<Item = (u32, Option<&'a [u32]>)>,
) -> Vec<u32> {
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    for (input, roots) in inputs {
        for &source in roots.unwrap_or(std::slice::from_ref(&input)) {
            if seen.insert(source) {
                sources.push(source);
            }
        }
    }
    sources
}
