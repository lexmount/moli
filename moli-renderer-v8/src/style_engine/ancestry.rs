use std::{collections::HashMap, ops::ControlFlow};

use crate::document_runtime::DomHandle;

#[cfg(test)]
thread_local! {
    static ANCESTOR_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_ancestor_steps_for_test() -> usize {
    ANCESTOR_STEPS.replace(0)
}

/// Memoized ancestor queries for one synchronous, read-only style observation.
/// Neither node contents nor tree edges are copied. Stop at the first ancestor
/// already resolved by this observation, independent of the caller's node order.
#[derive(Default)]
pub(crate) struct AncestorQueries<T> {
    resolved: HashMap<DomHandle, T>,
    pending: Vec<DomHandle>,
}

impl<T: Copy> AncestorQueries<T> {
    /// Single-element reads should not allocate an ancestor table. A batch
    /// shares the same predicate and stops at the first known result.
    pub(crate) fn resolve_or_walk(
        cache: Option<&mut Self>,
        mut handle: DomHandle,
        mut step: impl FnMut(DomHandle) -> ControlFlow<T, DomHandle>,
    ) -> T {
        #[cfg(test)]
        let mut step = |node| {
            ANCESTOR_STEPS.with(|steps| steps.set(steps.get() + 1));
            step(node)
        };
        if let Some(cache) = cache {
            return cache.resolve(handle, step);
        }
        loop {
            match step(handle) {
                ControlFlow::Break(value) => return value,
                ControlFlow::Continue(parent) => handle = parent,
            }
        }
    }

    pub(crate) fn resolve(
        &mut self,
        handle: DomHandle,
        mut step: impl FnMut(DomHandle) -> ControlFlow<T, DomHandle>,
    ) -> T {
        self.pending.clear();
        let mut current = handle;
        let result = loop {
            if let Some(&result) = self.resolved.get(&current) {
                break result;
            }
            self.pending.push(current);
            match step(current) {
                ControlFlow::Break(result) => break result,
                ControlFlow::Continue(parent) => current = parent,
            }
        };
        for node in self.pending.drain(..) {
            self.resolved.insert(node, result);
        }
        result
    }
}
