//! Complete output binds SVG roots while emitting their CSS boxes. Local
//! output stages just the changed roots, without borrowing the old tree
//! across a call to the SVG solver.
use super::*;
use crate::{InlineSvgConsumers, InlineSvgDemand, pass::InlineSvgViewport};

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    fn svg_viewport(&self, id: LayoutBoxId) -> Option<InlineSvgViewport> {
        let item = &self.boxes[id];
        let size = crate::pass::svg_viewport_size(item);
        (size.width > 0.0 && size.height > 0.0).then(|| InlineSvgViewport {
            owner: self.output_id(id),
            size,
            clips_overflow: !item.style.overflow_is_visible_along_both_axes(),
            geometry_projected: false,
        })
    }

    pub(super) fn stage_svg_viewports(
        &self,
        previous: &FrozenLayoutTree<N>,
        demand: InlineSvgDemand<'_, N>,
    ) -> Option<Vec<InlineSvgViewport>> {
        let roots = &self.svg_roots;
        if roots.rebind || roots.published != previous.has_svg_viewports() {
            return None;
        }
        if !roots.published && roots.changed.is_empty() {
            return Some(Vec::new());
        }
        match demand {
            InlineSvgDemand::Filter(_) => return None,
            InlineSvgDemand::Roots(required) => {
                // A new observer can require a previously deferred scene even
                // when neither the viewport nor its contents have changed.
                for &root in required {
                    if previous.svg_viewport(root).is_some()
                        && (previous.svg_layout_result(root).is_none()
                            || roots.changed.contains(&self.source_box(root)?))
                    {
                        return None;
                    }
                }
            }
            InlineSvgDemand::Deferred => {}
        }
        let mut updates = Vec::with_capacity(roots.changed.len());
        for &id in &roots.changed {
            let root = self.boxes[id].source()?;
            match (previous.svg_viewport(root), self.svg_viewport(id)) {
                (Some(old), Some(new)) if old.owner == new.owner => {
                    self.inline_svg_layouts
                        .borrow_mut()
                        .discard_resized(id, new.size);
                    updates.push(new);
                }
                (None, None) => {}
                // Adding or removing a slot requires relinking dense owners.
                _ => return None,
            }
        }
        Some(updates)
    }

    pub(super) fn publish_svg_viewport(
        &self,
        id: LayoutBoxId,
        root: N,
        viewport: LayoutViewport,
        retain: bool,
        svg: &InlineSvgConsumers<'_, N>,
        published: &mut Option<Box<PublishedSvgLayouts<N>>>,
    ) {
        let item = &self.boxes[id];
        let (Some(source), Some(measured)) = (item.source(), self.svg_viewport(id)) else {
            self.inline_svg_layouts.borrow_mut().remove(id);
            return;
        };
        let published = published.get_or_insert_with(|| Box::new(PublishedSvgLayouts::new()));
        let Some(slot) = published.measure(source, measured) else {
            return;
        };
        let mut layouts = self.inline_svg_layouts.borrow_mut();
        layouts.discard_resized(id, measured.size);
        if !layouts.contains(id)
            && !(svg.solve.is_some()
                && match svg.freeze {
                    InlineSvgDemand::Deferred => false,
                    InlineSvgDemand::Roots(required) => required.contains(&source),
                    InlineSvgDemand::Filter(filter) => filter(source),
                })
        {
            return;
        }
        if let Some(input) = layouts.update(id, measured.size, |layout| {
            layout.resolve(retain, |options| {
                svg.solve.and_then(|solve| {
                    solve(root, viewport, source, &item.style, measured.size, options)
                })
            })
        }) {
            published.insert(slot, input);
        }
    }
}
