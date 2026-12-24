//! Dense local geometry and the document-coordinate view exposed to callers.

use std::ops::{Deref, DerefMut};

use super::{FrozenCoordinateSpace, FrozenLayoutBox, LayoutPoint};

/// A publication's dense boxes. Public borrows include the current document
/// origin. Internal algorithms needing only box-local data may skip that work.
#[derive(Clone, Debug, PartialEq)]
pub struct FrozenLayoutBoxes<N> {
    records: Vec<FrozenLayoutBox<N>>,
}

impl<N> FrozenLayoutBoxes<N> {
    pub(super) fn new(records: Vec<FrozenLayoutBox<N>>) -> Self {
        Self { records }
    }

    /// Access only local geometry, provenance, and fragment registrations.
    /// Use `origin` or `space` for placement.
    pub(crate) fn local(&self) -> &Vec<FrozenLayoutBox<N>> {
        &self.records
    }

    pub(crate) fn local_mut(&mut self) -> &mut Vec<FrozenLayoutBox<N>> {
        &mut self.records
    }

    #[inline]
    pub(super) fn origin(&self, index: usize) -> Option<LayoutPoint> {
        Some(self.records.get(index)?.layout_origin_in_document)
    }

    #[inline]
    pub(super) fn space(&self, index: usize) -> Option<FrozenCoordinateSpace> {
        Some(self.records.get(index)?.coordinate_space)
    }
}

impl<N> Deref for FrozenLayoutBoxes<N> {
    type Target = Vec<FrozenLayoutBox<N>>;

    fn deref(&self) -> &Self::Target {
        &self.records
    }
}

impl<N> DerefMut for FrozenLayoutBoxes<N> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.records
    }
}

impl<'a, N> IntoIterator for &'a FrozenLayoutBoxes<N> {
    type Item = &'a FrozenLayoutBox<N>;
    type IntoIter = std::slice::Iter<'a, FrozenLayoutBox<N>>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, N> IntoIterator for &'a mut FrozenLayoutBoxes<N> {
    type Item = &'a mut FrozenLayoutBox<N>;
    type IntoIter = std::slice::IterMut<'a, FrozenLayoutBox<N>>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<N> IntoIterator for FrozenLayoutBoxes<N> {
    type Item = FrozenLayoutBox<N>;
    type IntoIter = std::vec::IntoIter<FrozenLayoutBox<N>>;

    fn into_iter(self) -> Self::IntoIter {
        self.records.into_iter()
    }
}
