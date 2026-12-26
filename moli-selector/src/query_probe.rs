//! Opt-in test instrumentation; absent from default production builds.
use std::cell::Cell;

thread_local! {
    static VISITED_NODES: Cell<usize> = const { Cell::new(0) };
}

/// Runs `query` and counts the nodes that its tree walks look at.
pub fn count_visited_nodes<T>(query: impl FnOnce() -> T) -> (T, usize) {
    let visited_before = VISITED_NODES.get();
    let result = query();
    (result, VISITED_NODES.get() - visited_before)
}

pub(crate) fn record_visited_node() {
    VISITED_NODES.set(VISITED_NODES.get() + 1);
}
