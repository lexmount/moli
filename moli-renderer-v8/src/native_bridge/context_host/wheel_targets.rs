use super::mouse_click::in_shadow_including_subtree;
use super::*;
use crate::dom::native::{DomHost, DomMutationEffects};
use moli_layout::{
    FrozenLayoutTree, LayoutDisplay, LayoutError, LayoutListMarkerPosition, LayoutQuery,
};
use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

#[derive(PartialEq, Eq)]
struct ScrollBoxShape {
    source: DomHandle,
    display: LayoutDisplay,
    list_marker_position: LayoutListMarkerPosition,
}

#[derive(PartialEq, Eq)]
struct ScrollBoxPath {
    css_root: DomHandle,
    boxes: Vec<ScrollBoxShape>,
}

pub(super) struct WheelTargetWatch {
    document: DomHandle,
    owner: WindowDocumentOwner,
    source: DomHandle,
    box_path: ScrollBoxPath,
    alive: Weak<Cell<bool>>,
}

impl WheelTargetWatch {
    fn is_alive(&self) -> bool {
        self.alive.upgrade().is_some_and(|alive| alive.get())
    }

    fn matches(&self, tree: &FrozenLayoutTree<DomHandle>) -> bool {
        scroll_box_path(tree, self.source).as_ref() == Some(&self.box_path)
    }
}

impl PageScriptHost {
    pub(crate) fn watched_wheel_scroll_sources(&self, document: DomHandle) -> Vec<DomHandle> {
        self.wheel_scroll_targets
            .borrow()
            .iter()
            .filter(|watch| watch.document == document && watch.is_alive())
            .map(|watch| watch.source)
            .collect()
    }

    pub(crate) fn watch_wheel_scroll_target(
        &self,
        document: DomHandle,
        owner: WindowDocumentTaskTarget,
        source: DomHandle,
    ) -> Option<Rc<Cell<bool>>> {
        let box_path = self
            .with_latest_layout_tree_for_document(document, |tree| scroll_box_path(tree, source))
            .flatten()?;
        let alive = Rc::new(Cell::new(true));
        let mut watches = self.wheel_scroll_targets.borrow_mut();
        watches.retain(WheelTargetWatch::is_alive);
        watches.push(WheelTargetWatch {
            document,
            owner: owner.owner(),
            source,
            box_path,
            alive: Rc::downgrade(&alive),
        });
        Some(alive)
    }

    pub(super) fn note_wheel_scroll_target_layout<'a>(
        &self,
        document: DomHandle,
        member: impl Fn(DomHandle) -> Option<&'a FrozenLayoutTree<DomHandle>>,
    ) {
        self.validate_wheel_scroll_targets(|watch| match member(watch.document) {
            Some(tree) => watch.matches(tree),
            None => document != watch.document && document != self.document_handle(),
        });
    }

    // A projection-only edit can discard a foreignObject's CSS tree. Resolve
    // just the watched sources before checking whether the latched box still
    // exists. Restoring a removed box later must not revive the gesture.
    pub(super) fn refresh_projected_wheel_targets(
        &self,
        document: DomHandle,
        root: Option<DomHandle>,
    ) -> Result<(), LayoutError> {
        let embedded = |watch: &WheelTargetWatch| {
            watch.document == document && Some(watch.box_path.css_root) != root
        };
        let queries: smallvec::SmallVec<[_; 2]> = self
            .wheel_scroll_targets
            .borrow()
            .iter()
            .filter(|watch| embedded(watch) && watch.is_alive())
            .map(|watch| LayoutQuery::ElementMetrics {
                source: watch.source,
            })
            .collect();
        if queries.is_empty() {
            return Ok(());
        }
        self.prepare_svg_query_geometry(document, &queries, None)?;
        self.with_latest_layout_tree_for_document(document, |tree| {
            self.validate_wheel_scroll_targets(|watch| !embedded(watch) || watch.matches(tree));
        })
        .ok_or(LayoutError::NoLayoutSnapshot)
    }

    fn validate_wheel_scroll_targets(&self, survives: impl Fn(&WheelTargetWatch) -> bool) {
        self.wheel_scroll_targets.borrow_mut().retain(|watch| {
            let Some(alive) = watch.alive.upgrade() else {
                return false;
            };
            if !survives(watch) {
                alive.set(false);
            }
            alive.get()
        });
    }

    pub(super) fn retire_wheel_scroll_targets(&mut self, owner: WindowDocumentOwner) {
        self.wheel_scroll_targets.get_mut().retain(|watch| {
            let Some(alive) = watch.alive.upgrade() else {
                return false;
            };
            if watch.owner == owner {
                alive.set(false);
                return false;
            }
            alive.get()
        });
    }

    pub(crate) fn note_wheel_scroll_target_removals(
        &mut self,
        dom: &DomHost,
        effects: &DomMutationEffects,
    ) {
        self.wheel_scroll_targets.get_mut().retain(|watch| {
            let Some(alive) = watch.alive.upgrade() else {
                return false;
            };
            if !alive.get() {
                return false;
            }
            // Mutation facts preserve actual removals even when the same node
            // is reinserted before the next wheel, with no observer installed.
            for mutation in effects.style().child_list_mutations() {
                for &root in mutation.removed_nodes() {
                    if in_shadow_including_subtree(dom, root, watch.source) {
                        alive.set(false);
                        return false;
                    }
                }
            }
            true
        });
    }
}

fn scroll_box_path(tree: &FrozenLayoutTree<DomHandle>, source: DomHandle) -> Option<ScrollBoxPath> {
    let view = tree.source_view(source);
    let (owner, scroller) = view.principal_box()?;
    if source != owner.source_root() && !scroller.scroll_extent.is_scroll_container {
        return None;
    }
    // Each publication numbers its boxes again. Compare the source-backed
    // boxes that establish this scroller's structure using published styles.
    let boxes = view
        .structural_boxes()
        .filter_map(|layout_box| {
            Some(ScrollBoxShape {
                source: layout_box.principal_source?,
                display: layout_box.display,
                list_marker_position: layout_box.list_marker_position,
            })
        })
        .collect();
    Some(ScrollBoxPath {
        css_root: owner.source_root(),
        boxes,
    })
}
