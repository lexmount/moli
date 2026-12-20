mod layout;
mod queries;

pub(super) use layout::mock_text_has_fragment;

#[cfg(any(test, feature = "devtools"))]
pub(super) use layout::{MockHitTestOptions, mock_hit_test_handle};
pub(crate) use layout::{
    compute_mock_client_rect, compute_mock_intersection_client_rect,
    compute_mock_intersection_scrollport_client_rect,
};
pub(super) use queries::{answer_queries, answer_query};
