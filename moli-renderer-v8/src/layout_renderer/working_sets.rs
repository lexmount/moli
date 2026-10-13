use crate::document_runtime::DomHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativeLayoutWorkingSetMetrics {
    pub(crate) box_count: usize,
    pub(crate) retained_box_count: usize,
    pub(crate) retained_inline_layout_hits: usize,
}

impl NativeLayoutWorkingSetMetrics {
    pub(crate) fn from_pass(pass: &moli_layout::LayoutPassResult<DomHandle>) -> Self {
        Self {
            box_count: pass.metrics.box_count,
            retained_box_count: pass.metrics.retained_box_count,
            retained_inline_layout_hits: pass.retained_inline_layout_hits(),
        }
    }
}
