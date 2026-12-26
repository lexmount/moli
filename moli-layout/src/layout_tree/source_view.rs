//! Source lookup within one published Document, including its embedded CSS trees.

use std::{fmt::Debug, hash::Hash};

use crate::{InlineSvgEmbeddedLayout, pass::InlineSvgViewport};

use super::{
    model::{FrozenCoordinateSpace, LayoutOutputBoxId, LayoutTransform2D},
    query::LayoutNodeOutput,
    tree::{FrozenLayoutBox, FrozenLayoutTree},
};

/// A source and its owning CSS tree in one immutable Document publication.
/// A source can contribute fragments, scroll proxies or SVG object geometry
/// even when its owner has no principal CSS box for it.
pub struct LayoutSourceView<'tree, N> {
    pub(super) source: N,
    pub(super) tree: &'tree FrozenLayoutTree<N>,
    pub(super) embeddings: Vec<EmbeddedCssLayout<'tree, N>>,
}

pub(super) struct EmbeddedCssLayout<'tree, N> {
    pub(super) parent: &'tree FrozenLayoutTree<N>,
    pub(super) svg: N,
    pub(super) child: &'tree InlineSvgEmbeddedLayout<N>,
}

pub(super) struct EmbeddedCssPlacement {
    pub(super) viewport: InlineSvgViewport,
    pub(super) svg_to_parent: LayoutTransform2D,
    pub(super) css_space: FrozenCoordinateSpace,
}

impl<N: Copy + Debug + Eq + Hash> EmbeddedCssLayout<'_, N> {
    pub(super) fn placement(&self) -> Option<EmbeddedCssPlacement> {
        let viewport = *self.parent.svg_viewport(self.svg)?;
        let (_, svg_space) = self.parent.local_svg_viewport_space(self.svg)?;
        Some(EmbeddedCssPlacement {
            viewport,
            svg_to_parent: svg_space.local_to_viewport,
            css_space: concatenate_space(svg_space, self.child.to_svg_viewport),
        })
    }
}

fn concatenate_space(
    mut space: FrozenCoordinateSpace,
    child: LayoutTransform2D,
) -> FrozenCoordinateSpace {
    space.local_to_viewport = space.local_to_viewport.concatenate(child);
    space.local_to_viewport_ignoring_css_transforms = space
        .local_to_viewport_ignoring_css_transforms
        .concatenate(child);
    space
}

impl<'tree, N: Copy + Debug + Eq + Hash> LayoutSourceView<'tree, N> {
    pub fn output(&self) -> Option<(&'tree FrozenLayoutTree<N>, LayoutNodeOutput)> {
        Some((self.tree, self.tree.source_output(self.source)?))
    }

    pub fn principal_box(&self) -> Option<(&'tree FrozenLayoutTree<N>, &'tree FrozenLayoutBox<N>)> {
        let id = self.tree.local_principal_box_for_source(self.source)?.id;
        Some((self.tree, self.tree.boxes.get(id.index())?))
    }

    pub(super) fn local_principal_box(
        &self,
    ) -> Option<(&'tree FrozenLayoutTree<N>, &'tree FrozenLayoutBox<N>)> {
        Some((
            self.tree,
            self.tree.local_principal_box_for_source(self.source)?,
        ))
    }

    /// The source's owner viewport mapped into the Document viewport.
    pub(super) fn viewport_space(&self) -> Option<FrozenCoordinateSpace> {
        self.viewport_space_for_tree(self.tree)
    }

    pub(super) fn viewport_space_for_tree(
        &self,
        tree: &FrozenLayoutTree<N>,
    ) -> Option<FrozenCoordinateSpace> {
        self.embeddings
            .iter()
            .take_while(|embedding| !std::ptr::eq(embedding.parent, tree))
            .try_fold(FrozenCoordinateSpace::VIEWPORT, |mut space, embedding| {
                let child = embedding.placement()?.css_space;
                space.local_to_viewport =
                    space.local_to_viewport.concatenate(child.local_to_viewport);
                space.local_to_viewport_ignoring_css_transforms = space
                    .local_to_viewport_ignoring_css_transforms
                    .concatenate(child.local_to_viewport_ignoring_css_transforms);
                Some(space)
            })
    }

    /// Structural boxes from the source through its enclosing CSS scopes.
    /// Box indices are resolved by their owner before crossing each boundary.
    pub fn structural_boxes(&self) -> impl Iterator<Item = &'tree FrozenLayoutBox<N>> + '_ {
        let start = self.principal_box().map(|(_, layout_box)| layout_box.id);
        self.ancestor_origins(start).flat_map(|(tree, start)| {
            std::iter::successors(tree.boxes.get(start.index()), move |layout_box| {
                tree.boxes.get(layout_box.structural_parent?.index())
            })
        })
    }

    pub(super) fn ancestor_origins(
        &self,
        start: Option<LayoutOutputBoxId>,
    ) -> impl Iterator<Item = (&'tree FrozenLayoutTree<N>, LayoutOutputBoxId)> + '_ {
        start.into_iter().map(|start| (self.tree, start)).chain(
            self.embeddings.iter().rev().filter_map(|embedding| {
                let viewport = embedding.parent.svg_viewport(embedding.svg)?;
                Some((embedding.parent, viewport.owner))
            }),
        )
    }
}

impl<N: Copy + Debug + Eq + Hash> FrozenLayoutTree<N> {
    /// Locates a source without reading live DOM or composing separate layout
    /// publications. Every scope in the view is owned by this Document tree.
    pub fn source_view(&self, source: N) -> LayoutSourceView<'_, N> {
        let mut tree = self;
        let mut embeddings = Vec::new();
        while let Some((svg, child)) = tree.embedded_svg_css_layout(source) {
            embeddings.push(EmbeddedCssLayout {
                parent: tree,
                svg,
                child,
            });
            tree = &child.tree;
        }
        LayoutSourceView {
            source,
            tree,
            embeddings,
        }
    }
}
