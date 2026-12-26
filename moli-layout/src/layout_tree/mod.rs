//! Frozen layout-tree storage and the projections derived from it.
//!
//! `model` contains value types, `tree` owns the sole retainable state, and
//! the query modules derive short-lived CSSOM, scroll, hit-test, and caret
//! views. `pass_result` is deliberately outside the retained-tree boundary.

mod boxes;
mod fragments;
mod hit_index;
mod hit_test;
mod model;
mod pass_result;
mod query;
#[cfg(feature = "projection-bench")]
mod read_profile;
mod scroll_query;
mod source_query;
mod source_view;
mod tree;

pub use boxes::FrozenLayoutBoxes;
pub(crate) use boxes::{BranchTranslation, Translations};
pub(crate) use fragments::FragmentEdit;
pub use fragments::LayoutFragments;
pub use hit_test::*;
pub use model::*;
pub use pass_result::*;
pub use query::*;
pub use source_view::LayoutSourceView;
pub use tree::*;
