//! Frame owners belong to the frame tree. An inline SVG stays in this
//! document and its CSS box is the sole source of its viewport dimensions.
use super::*;
use crate::{LayoutFrameCoverage, LayoutReplacedKind, LayoutViewport};

#[derive(Debug, Default)]
pub(crate) struct FrameOwners {
    // Empty frames are still live owners. Coverage is a publication choice.
    pub(super) owners: HashSet<LayoutBoxId>,
    pub(crate) published: Option<LayoutFrameCoverage>,
}

impl FrameOwners {
    pub(crate) fn contains(&self, id: LayoutBoxId) -> bool {
        self.owners.contains(&id)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.owners.is_empty()
    }

    pub(crate) fn can_reuse(&self, coverage: LayoutFrameCoverage) -> bool {
        self.published == Some(coverage)
    }

    pub(crate) fn publish<N: Copy + Debug + Eq + Hash>(
        &self,
        world: &LayoutWorld<N>,
        coverage: LayoutFrameCoverage,
        scale: f32,
    ) -> HashMap<LayoutBoxId, (N, LayoutViewport)> {
        self.owners
            .iter()
            .filter_map(|&id| Some((id, world.frame_viewport(id, coverage, scale)?)))
            .collect()
    }
}

/// Delta against the paired screen tree. A measurement can be consumed
/// before publication, so the delta survives until the output is staged.
#[derive(Debug, Default)]
pub(crate) struct SvgRoots {
    pub(crate) changed: HashSet<LayoutBoxId>,
    /// The old slot bindings cannot be reused.
    pub(crate) rebind: bool,
    /// The paired output contains at least one positive viewport.
    pub(crate) published: bool,
}

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    pub(crate) fn frame_viewport(
        &self,
        id: LayoutBoxId,
        coverage: LayoutFrameCoverage,
        scale: f32,
    ) -> Option<(N, LayoutViewport)> {
        let size = crate::overflow::query_content_box_size(self, id);
        if coverage == LayoutFrameCoverage::PositiveViewport
            && (size.width <= 0.0 || size.height <= 0.0)
        {
            return None;
        }
        Some((
            self.boxes[id].source()?,
            LayoutViewport::for_embedded_content(size, scale),
        ))
    }

    pub(crate) fn register_frame(&mut self, id: LayoutBoxId) {
        if self.boxes[id].element_semantics().and_then(|s| s.replaced)
            == Some(LayoutReplacedKind::Frame)
        {
            self.frame_owners.owners.insert(id);
        }
    }

    pub(crate) fn retire_viewport(&mut self, id: LayoutBoxId) {
        match self.boxes[id].element_semantics().and_then(|s| s.replaced) {
            Some(LayoutReplacedKind::Frame) => {
                self.frame_owners.owners.remove(&id);
                self.frame_owners.published = None;
            }
            Some(LayoutReplacedKind::Svg) => {
                self.svg_roots.rebind = true;
                self.svg_roots.changed.remove(&id);
                self.inline_svg_layouts.get_mut().remove(id);
            }
            _ => {}
        }
    }

    /// A translation leaves the SVG's local coordinate system intact.
    pub(crate) fn svg_viewport_changed(&mut self, id: LayoutBoxId) {
        // The first publication visits every CSS box anyway. Avoid allocating
        // a second list of all the SVG roots on cold load.
        if self.svg_roots.published {
            self.svg_roots.changed.insert(id);
        } else {
            self.svg_roots.rebind = true;
        }
    }
}
