// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Construction decisions are narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8,
// packages/blitz-dom/src/layout/{construct,inline,table,list,replaced}.rs. The
// source project is licensed MIT OR Apache-2.0. Anonymous-table insertion is
// aligned with Blink's LayoutObject/LayoutTable/LayoutTableSection/
// LayoutTableRow AddChild paths in the Chromium source pinned by the plan.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use crate::{
    AnonymousInlineRunRole, ChildBoxPolicy, LayoutAnonymousReason, LayoutAnonymousStyleContext,
    LayoutBoxId, LayoutBoxKind, LayoutCapabilityDiagnostic, LayoutDisplay, LayoutElementCategory,
    LayoutElementSemantics, LayoutElementStyleUpdate, LayoutError, LayoutFormControlKind,
    LayoutListboxScope, LayoutPseudo, LayoutSource, LayoutSourceKind, LayoutStyleResolver,
    LayoutWorld, ResolvedLayoutPseudoStyle, ResolvedLayoutStyle,
    form::form_control_context,
    replaced::ReplacedContext,
    style::{ImageFallbackStyles, LayoutOverflowMode},
    text_is_ignorable_in_anonymous_run,
    world::{ViewportDefiningBox, ViewportScrollPolicy},
};

mod listbox;
mod retained;
pub(crate) use retained::{
    BoxScope, InlineScope, can_retain_root, inline_update_scope, refresh_box_scope,
    select_relayout_scope, update_layout_world,
};
use retained::{RestyledChildren, RetainedBoxes, can_refresh_box};

mod image_fallback;

/// Constructs a complete pass-local CSS box tree from a borrowed source view.
pub fn build_layout_world<S, R>(
    source: &S,
    styles: &mut R,
) -> Result<LayoutWorld<S::NodeId>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    BoxBuilder::new(source, styles).build()
}

struct BoxBuilder<'a, S, R>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    source: &'a S,
    styles: &'a mut R,
    active_sources: HashSet<S::NodeId>,
    seen_sources: HashMap<S::NodeId, S::NodeId>,
    seen_css_images: HashSet<(S::NodeId, String, crate::LayoutCssImagePurpose)>,
    css_image_references: Vec<crate::LayoutCssImageReference<S::NodeId>>,
    source_root: Option<S::NodeId>,
    root_is_html: bool,
    viewport_body_candidate: Option<ViewportBodyCandidate<S::NodeId>>,
    retained: Option<RetainedBoxes<'a, S::NodeId>>,
}

enum BoxParticipation {
    Suppressed,
    Transparent,
    Principal,
}

impl BoxParticipation {
    fn classify(semantics: &LayoutElementSemantics, style: &ResolvedLayoutStyle) -> Self {
        match style.display() {
            _ if semantics.is_hidden_input() => Self::Suppressed,
            LayoutDisplay::None => Self::Suppressed,
            LayoutDisplay::Contents if semantics.display_contents_is_none() => Self::Suppressed,
            LayoutDisplay::Contents => Self::Transparent,
            _ => Self::Principal,
        }
    }
}

#[derive(Clone, Copy)]
enum InheritedStyle<'a> {
    Principal,
    Transparent(&'a ResolvedLayoutStyle),
}

/// A box receives the child stream while a transparent element can supply
/// the inherited style for part of that stream.
#[derive(Clone, Copy)]
struct ChildStream<'a> {
    parent: LayoutBoxId,
    inherited: InheritedStyle<'a>,
    prune: bool,
    restore_item_styles: bool,
    listbox_children: Option<(LayoutListboxScope, LayoutElementCategory)>,
}

impl<'a> ChildStream<'a> {
    fn principal(parent: LayoutBoxId) -> Self {
        Self {
            parent,
            inherited: InheritedStyle::Principal,
            prune: false,
            restore_item_styles: false,
            listbox_children: None,
        }
    }

    fn inherited_style<'w, N: Copy + std::fmt::Debug + Eq + std::hash::Hash>(
        &'w self,
        world: &'w LayoutWorld<N>,
    ) -> &'w ResolvedLayoutStyle {
        match self.inherited {
            InheritedStyle::Principal => &world.boxes[self.parent].style,
            InheritedStyle::Transparent(style) => style,
        }
    }
}

#[derive(Default)]
struct ChildBoxes {
    boxes: Vec<LayoutBoxId>,
    changed: bool,
    reattach: bool,
}

impl AnonymousInlineRunRole {
    fn box_kind(self) -> LayoutBoxKind {
        match self {
            Self::MixedFlow => LayoutBoxKind::AnonymousBlock,
            Self::FlexItem => LayoutBoxKind::AnonymousFlexItem,
            Self::GridItem => LayoutBoxKind::AnonymousGridItem,
        }
    }

    fn reason(self) -> LayoutAnonymousReason {
        match self {
            Self::MixedFlow => LayoutAnonymousReason::MixedFlowInlineRun,
            Self::FlexItem => LayoutAnonymousReason::FlexTextRun,
            Self::GridItem => LayoutAnonymousReason::GridTextRun,
        }
    }
}

impl<'a, S, R> BoxBuilder<'a, S, R>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    fn new(source: &'a S, styles: &'a mut R) -> Self {
        Self {
            source,
            styles,
            active_sources: HashSet::new(),
            seen_sources: HashMap::new(),
            seen_css_images: HashSet::new(),
            css_image_references: Vec::new(),
            source_root: None,
            root_is_html: false,
            viewport_body_candidate: None,
            retained: None,
        }
    }

    fn build(mut self) -> Result<LayoutWorld<S::NodeId>, LayoutError> {
        let profile_started = moli_trace::cpu_profile_enabled().then(std::time::Instant::now);
        let source_root = self.source.root();
        let source_label = self.source.label(source_root);
        if let Some(parent) = self.source.flat_parent(source_root) {
            return Err(LayoutError::source_contract(
                &source_label,
                format!(
                    "view root must not have a flat parent, got {}",
                    self.source.label(parent)
                ),
            ));
        }
        let source_kind = self.source.node_kind(source_root);
        if source_kind != LayoutSourceKind::Element {
            return Err(LayoutError::source_contract(
                &source_label,
                format!("view root must be an element, got {source_kind:?}"),
            ));
        }
        let mut root_semantics = self.validated_element_semantics(source_root, source_kind)?;
        self.source_root = Some(source_root);
        self.root_is_html = root_semantics.is_html_element("html");
        let Some(root_styles) = self.styles.element_styles(source_root)? else {
            return Err(LayoutError::MissingRootStyle { source_label });
        };
        let (mut root_style, root_before, root_after) = root_styles.into_parts();
        let mut root_metrics = self.source.replaced_metrics(source_root);
        if root_semantics.is_hidden_input()
            || (root_style.display() == LayoutDisplay::Contents
                && root_semantics.display_contents_is_none())
        {
            // A LayoutWorld always needs a carrier root for Taffy and paint.
            // Preserve that internal carrier but give it the correct no-box
            // used display and never construct source descendants.
            root_style.force_display_none();
        }
        let root_fallback =
            self.prepare_image_fallback(source_root, &mut root_semantics, &mut root_style)?;
        if root_fallback.is_some() {
            root_metrics = None;
        }
        root_style.apply_principal_box_semantics(&root_semantics);
        let root_kind = principal_kind(&root_semantics, &root_style);
        let root_generates_principal_box = root_style.display() != LayoutDisplay::None;
        let mut root = self.principal_box(
            source_root,
            source_label,
            root_semantics.clone(),
            root_kind,
            root_style.clone(),
            root_metrics,
        );
        if !root_generates_principal_box {
            // Taffy requires one root node even when the source root generates
            // no CSS box. Keep that carrier internal: exposing its zero-sized
            // fragment would make CSSOM geometry report a rect for
            // `display:none`.
            root.source = None;
        }
        let mut world = LayoutWorld::new(root, self.source.root_is_document_element());
        world.quirks_mode = self.source.quirks_mode();
        let root_box = world.root();
        if root_generates_principal_box {
            world.map_source(source_root, root_box);
            if root_semantics.is_html_element("img") {
                world.image_box_changes.attached.push(source_root);
            }
        }
        self.seen_sources.insert(source_root, source_root);

        if !matches!(
            root_style.display(),
            LayoutDisplay::None | LayoutDisplay::Contents
        ) && (root_semantics.is_select_listbox()
            || root_semantics
                .category
                .child_box_policy(root_semantics.is_replaced(), root_style.display())
                != ChildBoxPolicy::None)
        {
            if let Some(fallback) = root_fallback {
                self.populate_image_fallback(
                    &mut world,
                    root_box,
                    source_root,
                    &root_style,
                    fallback,
                    (root_before, root_after),
                )?;
            } else {
                self.populate_root(
                    &mut world,
                    root_box,
                    source_root,
                    &root_style,
                    root_before,
                    root_after,
                )?;
            }
        }

        let construction_finished = profile_started.map(|_| std::time::Instant::now());
        let allocated_box_count = world.boxes.len();
        world.compact_reachable();
        self.finalize_viewport_scroll_policy(&mut world);
        let finalization_finished = profile_started.map(|_| std::time::Instant::now());
        world.validate_invariants()?;
        if let (Some(started), Some(constructed), Some(finalized)) = (
            profile_started,
            construction_finished,
            finalization_finished,
        ) {
            tracing::info!(
                target: "moli_cpu_profile",
                stage = "layout_box_construction",
                root = ?source_root,
                construction_us = constructed.duration_since(started).as_micros(),
                finalization_us = finalized.duration_since(constructed).as_micros(),
                validation_us = finalized.elapsed().as_micros(),
                allocated_box_count,
                compacted_box_count = world.boxes.len(),
            );
        }
        world.css_image_references = self.css_image_references;
        Ok(world)
    }

    fn populate_root(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        root_box: LayoutBoxId,
        source_node: S::NodeId,
        style: &ResolvedLayoutStyle,
        before: Option<ResolvedLayoutPseudoStyle>,
        after: Option<ResolvedLayoutPseudoStyle>,
    ) -> Result<(), LayoutError> {
        self.enter_source(source_node)?;
        let result = (|| {
            if world.boxes[root_box]
                .element_semantics
                .as_ref()
                .is_some_and(LayoutElementSemantics::is_select_listbox)
            {
                return self.build_listbox(world, root_box, source_node, style);
            }
            let mut children = ChildBoxes::default();
            self.build_element_child_stream(
                world,
                source_node,
                ChildStream::principal(root_box),
                before,
                after,
                &mut children,
            )?;
            self.attach_children(world, root_box, source_node, style, children.boxes, false)?;
            Ok(())
        })();
        self.active_sources.remove(&source_node);
        result
    }

    fn enter_source(&mut self, source_node: S::NodeId) -> Result<(), LayoutError> {
        crate::error::check_layout_depth(self.active_sources.len() + 1)?;
        if !self.active_sources.insert(source_node) {
            return Err(LayoutError::SourceCycle {
                source_label: self.source.label(source_node),
            });
        }
        Ok(())
    }

    fn build_source_node(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        node: S::NodeId,
        stream: ChildStream<'_>,
        children: &mut ChildBoxes,
    ) -> Result<(), LayoutError> {
        // Normalization may wrap a child in an anonymous box. Its structural
        // owner still identifies the stream that originally contributed it.
        let previous = self.retained.as_ref().and_then(|retained| {
            retained
                .sources
                .get(&node)
                .copied()
                .filter(|id| world.boxes[*id].structural_parent == Some(stream.parent))
        });
        let was_split = self
            .retained
            .as_ref()
            .is_some_and(|retained| retained.split_inline_sources.contains(&node));
        // A split inline contributes more than its principal box. With
        // complete hints, refresh the stream while preserving its source boxes.
        let reusable = previous
            .filter(|id| (!was_split || stream.prune) && can_refresh_box(&world.boxes[*id]));
        if !was_split
            && let Some(id) = reusable
            && stream.prune
            && self
                .retained
                .as_ref()
                .is_some_and(|retained| retained.is_clean(node))
        {
            let old = &world.boxes[id];
            if let Some(semantics) = old.element_semantics() {
                self.record_viewport_body_candidate(node, semantics, &old.style);
            }
            children.boxes.push(id);
            self.retained
                .as_mut()
                .expect("retained box")
                .record_pruned_box(world.boxes.index_of(id));
            return Ok(());
        }

        let kind = self.source.node_kind(node);
        if stream.listbox_children.is_some() && kind != LayoutSourceKind::Element {
            return Ok(());
        }
        match kind {
            kind @ (LayoutSourceKind::Comment | LayoutSourceKind::Other) => {
                self.validate_non_element_semantics(node, kind)?;
                children.changed |= previous.is_some();
                Ok(())
            }
            LayoutSourceKind::Text => {
                self.build_text_child(world, node, stream, previous, children)
            }
            LayoutSourceKind::Element => {
                self.enter_source(node)?;
                let result = self.build_element(world, node, stream, previous, reusable, children);
                self.active_sources.remove(&node);
                result
            }
        }
    }

    fn build_text_child(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        node: S::NodeId,
        stream: ChildStream<'_>,
        previous: Option<LayoutBoxId>,
        children: &mut ChildBoxes,
    ) -> Result<(), LayoutError> {
        self.validate_non_element_semantics(node, LayoutSourceKind::Text)?;
        let Some(text) = self.source.text(node) else {
            children.changed |= previous.is_some();
            return Ok(());
        };
        let previous = previous.filter(|id| world.boxes[*id].kind == LayoutBoxKind::Text);
        let inherited = stream.inherited_style(world);
        let selection = self.source.text_selection(node);
        let label = self.source.label(node);
        let id = if let Some(id) = previous {
            let old = &world.boxes[id];
            let same_text = old.text.as_deref() == Some(text);
            let same_style = old
                .style
                .stylo_computed_values()
                .zip(inherited.stylo_computed_values())
                .is_some_and(|(old, inherited)| std::ptr::eq(old.as_ref(), inherited.as_ref()));
            if same_text && same_style {
                children.changed |= old.text_selection != selection;
                let old = &mut world.boxes[id];
                old.text_selection = selection;
                old.source_label = label;
            } else {
                let style = ResolvedLayoutStyle::text_leaf_from(inherited);
                if same_text
                    && matches!(stream.inherited, InheritedStyle::Principal)
                    && world.boxes[stream.parent].inline_layout.is_some()
                    && old.style.same_inline_preparation(&style)
                {
                    // Compatible changes to a paragraph's inputs can rebreak
                    // the text with the retained shaping context.
                    children.changed |= old.text_selection != selection;
                    let old = &mut world.boxes[id];
                    old.style = style;
                    old.text_selection = selection;
                    old.source_label = label;
                } else {
                    world.replace_retained_box(
                        id,
                        Self::text_box(node, label, text, style, selection),
                    );
                    self.retained
                        .as_mut()
                        .expect("retained text")
                        .rebuilt_in_place
                        .insert(id);
                    children.changed = true;
                    children.reattach = true;
                }
            }
            id
        } else {
            let style = ResolvedLayoutStyle::text_leaf_from(inherited);
            // Anonymous run normalization can drop whitespace again. Only
            // an attached run changes the parent's numeric children.
            world.allocate(Self::text_box(node, label, text, style, selection))
        };
        world.map_source(node, id);
        children.boxes.push(id);
        Ok(())
    }

    fn text_box(
        node: S::NodeId,
        label: String,
        text: &str,
        style: ResolvedLayoutStyle,
        selection: Option<crate::LayoutTextSelection>,
    ) -> crate::LayoutBox<S::NodeId> {
        let mut layout_box = LayoutWorld::new_box(
            Some(node),
            None,
            None,
            label,
            None,
            None,
            None,
            LayoutBoxKind::Text,
            style,
            Some(Arc::from(text)),
        );
        layout_box.text_selection = selection;
        layout_box
    }

    fn resolve_element_input(
        &mut self,
        node: S::NodeId,
        previous: Option<&crate::LayoutBox<S::NodeId>>,
        listbox_scope: Option<LayoutListboxScope>,
    ) -> Result<(LayoutElementSemantics, LayoutElementStyleUpdate), LayoutError> {
        let semantics = self.validated_element_semantics(node, LayoutSourceKind::Element)?;
        if listbox_scope
            .is_some_and(|scope| !scope.accepts(&semantics.namespace, &semantics.local_name))
        {
            return Ok((semantics, LayoutElementStyleUpdate::Resolved(None)));
        }
        let previous = previous.filter(|old| {
            old.element_semantics() == Some(&semantics)
                && (semantics.replaced != Some(crate::LayoutReplacedKind::Svg)
                    || old.replaced_context
                        == Some(ReplacedContext::for_element(
                            crate::LayoutReplacedKind::Svg,
                            self.source.replaced_metrics(node),
                        )))
        });
        let styles = if let Some(old) = previous {
            self.styles.refresh_element_styles(node, &old.style)?
        } else {
            LayoutElementStyleUpdate::Resolved(self.styles.element_styles(node)?)
        };
        Ok((semantics, styles))
    }

    fn build_element(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        node: S::NodeId,
        stream: ChildStream<'_>,
        previous: Option<LayoutBoxId>,
        reusable: Option<LayoutBoxId>,
        children: &mut ChildBoxes,
    ) -> Result<(), LayoutError> {
        // Moving out of flex or grid may require projecting a previously
        // blockified inline item again.
        let previous_style = reusable
            .map(|id| &world.boxes[id])
            .filter(|old| !stream.restore_item_styles || !old.style.display().is_inline_level());
        let listbox_scope = stream.listbox_children.map(|(scope, _)| scope);
        let (mut semantics, styles) =
            self.resolve_element_input(node, previous_style, listbox_scope)?;
        let styles = match styles {
            LayoutElementStyleUpdate::Unchanged => {
                let id = reusable.expect("style was compared with a retained box");
                return self.refresh_container(world, id, node, None, stream.prune, children);
            }
            LayoutElementStyleUpdate::Resolved(styles) => styles,
        };
        children.changed |= previous.is_some();
        let Some(styles) = styles else {
            return Ok(());
        };
        let (mut style, before, after) = styles.into_parts();
        self.record_viewport_body_candidate(node, &semantics, &style);
        let participation = BoxParticipation::classify(&semantics, &style);
        let fallback = self.prepare_image_fallback(node, &mut semantics, &mut style)?;
        style.apply_principal_box_semantics(&semantics);
        if listbox_scope.is_some()
            && matches!(
                semantics.category,
                LayoutElementCategory::Generic
                    | LayoutElementCategory::FormControl(LayoutFormControlKind::OptionGroup)
            )
            && matches!(
                style.display(),
                LayoutDisplay::Block | LayoutDisplay::FlowRoot
            )
            && !style.uses_horizontal_writing_mode()
        {
            style.set_vertical_listbox_column(false);
        }
        let listbox_children =
            listbox_scope.map(|scope| (scope.descendants(semantics.category), semantics.category));
        match participation {
            BoxParticipation::Suppressed => Ok(()),
            BoxParticipation::Transparent => {
                let first = children.boxes.len();
                // The wrapper can supply inherited values and pseudo content
                // without owning a box. A change to the wrapper itself requires
                // reviewing the children even when they have no explicit hints.
                let stream = ChildStream {
                    inherited: InheritedStyle::Transparent(&style),
                    listbox_children,
                    prune: stream.prune
                        && self
                            .retained
                            .as_ref()
                            .is_some_and(|retained| !retained.review_transparent_children(node)),
                    ..stream
                };
                self.build_element_child_stream(world, node, stream, before, after, children)?;
                world.map_display_contents_source(node, &children.boxes[first..]);
                Ok(())
            }
            BoxParticipation::Principal => {
                // Some containers need fresh element inputs on every visit.
                // They cannot be pruned, but rebuilding their principal in
                // place keeps the structural parent of ordinary children.
                let container = reusable.or_else(|| {
                    previous.filter(|_| {
                        listbox_scope.is_none()
                            && !semantics.is_replaced()
                            && match semantics.category {
                                LayoutElementCategory::FormControl(
                                    LayoutFormControlKind::Button
                                    | LayoutFormControlKind::FieldSet
                                    | LayoutFormControlKind::Legend,
                                ) => true,
                                LayoutElementCategory::Generic => {
                                    semantics.namespace == crate::LayoutNamespace::Html
                                        && !semantics.is_html_element("img")
                                        && style.is_fixed_positioned()
                                }
                                _ => false,
                            }
                    })
                });
                if let Some(id) = container
                    && !self
                        .retained
                        .as_ref()
                        .is_some_and(|retained| retained.split_inline_sources.contains(&node))
                    && !world.boxes[id].children.is_empty()
                    && let Some(restore_item_styles) = self.restyle_existing_container(
                        world,
                        id,
                        node,
                        &semantics,
                        &style,
                        before.is_some() || after.is_some(),
                    )
                {
                    self.retained
                        .as_mut()
                        .expect("retained container")
                        .rebuilt_in_place
                        .insert(id);
                    return self.refresh_container(
                        world,
                        id,
                        node,
                        Some(RestyledChildren {
                            before,
                            after,
                            restore_item_styles,
                        }),
                        stream.prune,
                        children,
                    );
                }
                self.build_principal(
                    world,
                    node,
                    semantics,
                    style,
                    before,
                    after,
                    listbox_children,
                    fallback,
                    previous,
                    children,
                )
            }
        }
    }

    fn build_principal(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        node: S::NodeId,
        semantics: LayoutElementSemantics,
        style: ResolvedLayoutStyle,
        before: Option<ResolvedLayoutPseudoStyle>,
        after: Option<ResolvedLayoutPseudoStyle>,
        listbox_children: Option<(LayoutListboxScope, LayoutElementCategory)>,
        fallback: Option<ImageFallbackStyles>,
        previous: Option<LayoutBoxId>,
        children: &mut ChildBoxes,
    ) -> Result<(), LayoutError> {
        // Replacing an image leaf in place (e.g. after a decode) keeps
        // its binding. A different structural parent may need a new one.
        if previous.is_none() && semantics.is_html_element("img") {
            world.image_box_changes.attached.push(node);
        }
        let kind = principal_kind(&semantics, &style);
        let policy = semantics
            .category
            .child_box_policy(semantics.is_replaced(), style.display());
        let is_control = matches!(semantics.category, LayoutElementCategory::FormControl(_));
        let listbox_style = semantics.is_select_listbox().then(|| style.clone());
        let metrics = semantics
            .is_replaced()
            .then(|| self.source.replaced_metrics(node))
            .flatten();
        let mut layout_box = self.principal_box(
            node,
            self.source.label(node),
            semantics,
            kind,
            style,
            metrics,
        );
        if is_control {
            layout_box.text_selection = self.source.text_selection(node);
            // Anonymous editor rows are prepared after box construction.
            // Retain their slots only for the same text and selection inputs.
            if let Some(id) = previous
                && layout_box.is_replaced()
                && listbox_style.is_none()
                && let old = &world.boxes[id]
                && old.element_semantics == layout_box.element_semantics
                && old.style.text_transform() == layout_box.style.text_transform()
                && old.text_selection == layout_box.text_selection
                && !old.children.is_empty()
                && old.children.iter().all(|&child| {
                    world.boxes[child].anonymous_reason
                        == Some(LayoutAnonymousReason::FormControlContent)
                })
            {
                world.replace_retained_box(id, layout_box);
                world.map_source(node, id);
                self.retained
                    .as_mut()
                    .expect("retained editor")
                    .rebuilt_in_place
                    .insert(id);
                children.reattach = true;
                children.boxes.push(id);
                return Ok(());
            }
        }
        let previous_leaf = previous.filter(|id| world.boxes[*id].children.is_empty());
        if previous_leaf.is_none() {
            // A new principal retires the old numeric order before inserting.
            crate::taffy_tree::NumericTree::invalidate(&mut world.numeric_tree);
        }
        let first_new = world.boxes.len();
        let id = world.allocate(layout_box);
        world.map_source(node, id);

        let roots = if let Some(style) = listbox_style {
            self.build_listbox(world, id, node, &style)?;
            vec![id]
        } else if let Some(fallback) = fallback {
            let style = world.boxes[id].style.clone();
            self.populate_image_fallback(world, id, node, &style, fallback, (before, after))?;
            vec![id]
        } else if policy == ChildBoxPolicy::None {
            vec![id]
        } else {
            let mut descendants = ChildBoxes::default();
            self.build_element_child_stream(
                world,
                node,
                ChildStream {
                    listbox_children,
                    ..ChildStream::principal(id)
                },
                before,
                after,
                &mut descendants,
            )?;
            let style = world.boxes[id].style.clone();
            self.attach_children(world, id, node, &style, descendants.boxes, true)?
        };
        if let Some(previous) = previous_leaf
            && roots.as_slice() == [id]
            && world.boxes.len() == first_new + 1
            && world.boxes[id].children.is_empty()
        {
            world.replace_retained_leaf(previous, node);
            self.retained
                .as_mut()
                .expect("retained leaf")
                .rebuilt_in_place
                .insert(previous);
            children.reattach = true;
            children.boxes.push(previous);
        } else {
            children.boxes.extend(roots);
        }
        Ok(())
    }

    fn record_viewport_body_candidate(
        &mut self,
        node: S::NodeId,
        semantics: &LayoutElementSemantics,
        style: &ResolvedLayoutStyle,
    ) {
        if self.viewport_body_candidate.is_none()
            && self.root_is_html
            && semantics.is_html_element("body")
            && self
                .source_root
                .is_some_and(|root| self.source.flat_parent(node) == Some(root))
        {
            self.viewport_body_candidate = Some(ViewportBodyCandidate {
                source: node,
                overflow: style.overflow_modes(),
                blocks_propagation: style.applies_any_viewport_containment(),
            });
        }
    }

    /// Converts the construction-only body candidate into the final viewport
    /// policy before the world crosses into numeric layout. No body computed
    /// style is retained by `LayoutWorld`.
    fn finalize_viewport_scroll_policy(&self, world: &mut LayoutWorld<S::NodeId>) {
        let root = world.root;
        let root_style = &world.boxes[root].style;
        let body_box = self
            .viewport_body_candidate
            .as_ref()
            .and_then(|body| world.source_box(body.source));
        let body_can_define_viewport = self.root_is_html
            && root_style.overflow_is_visible_along_both_axes()
            && !root_style.applies_any_viewport_containment()
            && body_box.is_some()
            && self
                .viewport_body_candidate
                .as_ref()
                .is_some_and(|body| !body.blocks_propagation);
        let (defining_box, overflow) = if body_can_define_viewport {
            let body = self
                .viewport_body_candidate
                .as_ref()
                .expect("body viewport policy requires a candidate");
            (
                ViewportDefiningBox::Body(
                    body_box.expect("body viewport policy requires a principal box"),
                ),
                body.overflow,
            )
        } else {
            (ViewportDefiningBox::Root, root_style.overflow_modes())
        };
        world.viewport_scroll_policy = ViewportScrollPolicy::new(
            defining_box,
            overflow.map(LayoutOverflowMode::for_viewport),
            root_style.viewport_scrollbar_width(),
            root_style.scrollbar_colors(),
            self.source.disables_viewport_user_scrolling(),
        );
    }

    fn principal_box(
        &mut self,
        source_node: S::NodeId,
        source_label: String,
        semantics: LayoutElementSemantics,
        kind: LayoutBoxKind,
        mut style: ResolvedLayoutStyle,
        metrics: Option<crate::ReplacedMetrics>,
    ) -> crate::LayoutBox<S::NodeId> {
        if semantics.is_select_listbox() {
            style.set_listbox_scrollport();
        }
        let replaced_context = build_replaced_context(&semantics, metrics, &style);
        let mut layout_box = LayoutWorld::new_box(
            Some(source_node),
            None,
            None,
            source_label,
            None,
            Some(semantics.clone()),
            None,
            kind,
            style.clone(),
            None,
        );
        layout_box.replaced_context = replaced_context;
        if semantics.replaced.is_none_or(|kind| {
            kind != crate::LayoutReplacedKind::Svg && !kind.is_live_paint_image()
        }) {
            layout_box.replaced_image = self
                .source
                .replaced_image(source_node)
                .map(std::borrow::Cow::Owned);
        }
        if !matches!(
            style.display(),
            LayoutDisplay::None | LayoutDisplay::Contents
        ) {
            self.collect_css_images(source_node, &style);
        }
        layout_box
    }

    fn build_element_child_stream(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        node: S::NodeId,
        stream: ChildStream<'_>,
        before: Option<ResolvedLayoutPseudoStyle>,
        after: Option<ResolvedLayoutPseudoStyle>,
        children: &mut ChildBoxes,
    ) -> Result<(), LayoutError> {
        if let Some((_, category)) = stream.listbox_children {
            match category {
                LayoutElementCategory::FormControl(LayoutFormControlKind::Option) => {
                    let style = stream.inherited_style(world).clone();
                    children
                        .boxes
                        .extend(self.build_listbox_text(world, node, &style));
                    return Ok(());
                }
                LayoutElementCategory::FormControl(LayoutFormControlKind::OptionGroup) => {
                    let style = stream.inherited_style(world).clone();
                    children
                        .boxes
                        .push(self.build_optgroup_heading(world, node, &style)?);
                }
                _ => {}
            }
        } else {
            if stream.inherited_style(world).display().is_list_item() {
                // Numbering is finalized later using the current list order.
                children
                    .boxes
                    .extend(self.build_list_marker(world, node, Some(stream.parent))?);
            }
            children
                .boxes
                .extend(self.build_pseudo(world, node, LayoutPseudo::Before, before)?);
        }
        let nodes = self.checked_flat_children(node)?;
        if !nodes.is_empty()
            && let Some(slots) = self.styles.details_slots(node)
        {
            self.build_details_children(world, node, stream, children, nodes, slots)?;
        } else {
            for child in nodes {
                self.build_source_node(world, child, stream, children)?;
            }
        }
        if stream.listbox_children.is_none() {
            children
                .boxes
                .extend(self.build_pseudo(world, node, LayoutPseudo::After, after)?);
        }
        Ok(())
    }

    fn build_details_children(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        stream: ChildStream<'_>,
        children: &mut ChildBoxes,
        mut nodes: Vec<S::NodeId>,
        slots: crate::LayoutDetailsSlots<S::NodeId>,
    ) -> Result<(), LayoutError> {
        // Only the first direct summary is outside ::details-content.
        if let Some(summary) = slots.summary
            && let Some(index) = nodes.iter().position(|&child| child == summary)
        {
            self.build_source_node(world, nodes.remove(index), stream, children)?;
        }
        let style = slots.content.into_style();
        match style.display() {
            LayoutDisplay::None => return Ok(()),
            LayoutDisplay::Contents => {
                for child in nodes {
                    self.build_source_node(world, child, stream, children)?;
                }
                return Ok(());
            }
            _ => {}
        }
        let previous = self.retained.as_ref().and_then(|_| {
            world.boxes[stream.parent]
                .children
                .iter()
                .copied()
                .find(|&id| {
                    let item = &world.boxes[id];
                    item.owner == Some(owner)
                        && item.pseudo == Some(LayoutPseudo::DetailsContent)
                        && item.structural_parent == Some(stream.parent)
                        && item.style.display() == style.display()
                })
        });
        let content = self.pseudo_box(owner, LayoutPseudo::DetailsContent, &style);
        let id = if let Some(id) = previous {
            world.replace_retained_box(id, content);
            self.retained
                .as_mut()
                .expect("retained details")
                .rebuilt_in_place
                .insert(id);
            id
        } else {
            world.allocate(content)
        };
        let mut contents = ChildBoxes::default();
        for child in nodes {
            self.build_source_node(world, child, ChildStream::principal(id), &mut contents)?;
        }
        if previous.is_some() {
            let (roots, changed) =
                self.reattach_children(world, id, owner, contents.boxes, false)?;
            if changed || contents.changed {
                world.invalidate_retained_inline(id);
            }
            children.changed = true;
            children.boxes.extend(roots);
        } else {
            children.boxes.extend(self.attach_children(
                world,
                id,
                owner,
                &style,
                contents.boxes,
                false,
            )?);
        }
        Ok(())
    }

    fn build_list_marker(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        source_node: S::NodeId,
        retained_item: Option<LayoutBoxId>,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        let Some(marker) = self.styles.marker_style(source_node)? else {
            return Ok(Vec::new());
        };
        let style = marker.into_style();
        if let Some(item) = retained_item
            && let Some(id) = world.boxes[item].children.iter().copied().find(|id| {
                let child = &world.boxes[*id];
                child.kind == LayoutBoxKind::PseudoMarker && child.owner == Some(source_node)
            })
        {
            let previous = &world.boxes[id];
            let item_style = &world.boxes[item].style;
            let outside =
                item_style.list_marker_position() == crate::LayoutListMarkerPosition::Outside;
            let default_text = item_style.list_marker_type() != &crate::LayoutListMarkerType::None;
            if previous.outside_list_marker == outside
                && (!style.has_normal_generated_content()
                    || previous.children.len() == usize::from(default_text))
                && self.styles.can_reuse_marker_style(&previous.style, &style)
            {
                self.collect_css_images(source_node, &style);
                return Ok(vec![id]);
            }
        }
        self.build_generated_pseudo(world, source_node, LayoutPseudo::Marker, style)
    }

    fn build_pseudo(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        pseudo: LayoutPseudo,
        style: Option<ResolvedLayoutPseudoStyle>,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        let Some(style) = style else {
            return Ok(Vec::new());
        };
        let style = style.into_style();
        if style.display() == LayoutDisplay::None || !style.has_explicit_generated_content() {
            return Ok(Vec::new());
        }
        self.build_generated_pseudo(world, owner, pseudo, style)
    }

    fn build_generated_pseudo(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        pseudo: LayoutPseudo,
        style: ResolvedLayoutStyle,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        let generated_text = style.generated_text();
        // A pseudo can precede its surviving parent or sibling in dense
        // storage. Its formatting identity also survives changes to the
        // parent's insets that require rebuilding numeric connections.
        if let Some(text) = generated_text
            && let Some((id, child)) =
                self.retained_generated_run(world, owner, pseudo, &style, text)
        {
            world.replace_retained_box(id, self.pseudo_box(owner, pseudo, &style));
            if let Some(child) = child {
                world.replace_retained_box(
                    child,
                    self.generated_text_box(owner, pseudo, &style, text),
                );
            }
            let rebuilt = &mut self
                .retained
                .as_mut()
                .expect("retained pseudo")
                .rebuilt_in_place;
            rebuilt.insert(id);
            rebuilt.extend(child);
            return Ok(vec![id]);
        }
        if generated_text.is_some() || style.display() != LayoutDisplay::Contents {
            crate::taffy_tree::NumericTree::invalidate(&mut world.numeric_tree);
        }
        let generated_child = generated_text
            .map(|text| world.allocate(self.generated_text_box(owner, pseudo, &style, text)));

        // `display: contents` suppresses the pseudo's own principal box, but
        // its generated content still participates directly in the parent's
        // child stream. Keep pseudo ownership on that derived text box.
        if style.display() == LayoutDisplay::Contents {
            let Some(child) = generated_child else {
                return Ok(Vec::new());
            };
            if style.has_unsupported_generated_content()
                && let Some(layout_box) = world.box_by_id_mut(child)
            {
                push_diagnostic(
                    &mut layout_box.capability_diagnostics,
                    LayoutCapabilityDiagnostic::GeneratedContentUnsupported,
                );
            }
            return Ok(vec![child]);
        }

        let id = world.allocate(self.pseudo_box(owner, pseudo, &style));
        let children = generated_child.into_iter().collect();
        self.attach_children(world, id, owner, &style, children, false)
    }

    fn pseudo_box(
        &mut self,
        owner: S::NodeId,
        pseudo: LayoutPseudo,
        style: &ResolvedLayoutStyle,
    ) -> crate::LayoutBox<S::NodeId> {
        let kind = match pseudo {
            LayoutPseudo::Marker => LayoutBoxKind::PseudoMarker,
            LayoutPseudo::Before => LayoutBoxKind::PseudoBefore,
            LayoutPseudo::After => LayoutBoxKind::PseudoAfter,
            LayoutPseudo::DetailsContent => box_kind_for_display(style.display()),
        };
        let mut layout_box = LayoutWorld::new_box(
            None,
            Some(owner),
            Some(pseudo),
            format!("{}{}", self.source.label(owner), pseudo.label()),
            Some(self.source.label(owner)),
            None,
            None,
            kind,
            style.clone(),
            None,
        );
        self.collect_css_images(owner, style);
        if style.has_unsupported_generated_content() {
            push_diagnostic(
                &mut layout_box.capability_diagnostics,
                LayoutCapabilityDiagnostic::GeneratedContentUnsupported,
            );
        }
        layout_box
    }

    fn generated_text_box(
        &self,
        owner: S::NodeId,
        pseudo: LayoutPseudo,
        pseudo_style: &ResolvedLayoutStyle,
        text: &str,
    ) -> crate::LayoutBox<S::NodeId> {
        LayoutWorld::new_box(
            None,
            Some(owner),
            Some(pseudo),
            format!("{}{}::text", self.source.label(owner), pseudo.label()),
            Some(self.source.label(owner)),
            None,
            None,
            LayoutBoxKind::Text,
            ResolvedLayoutStyle::text_leaf_from(pseudo_style),
            Some(Arc::from(text)),
        )
    }

    fn attach_children(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        box_id: LayoutBoxId,
        owner: S::NodeId,
        parent_style: &ResolvedLayoutStyle,
        children: Vec<LayoutBoxId>,
        allow_inline_split: bool,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        // Preserve the LayoutObject/source ownership before table repair,
        // anonymous block wrapping, or block-in-inline splitting rewrites the
        // formatting tree. A promoted block must still see its inline source
        // parent for containing-block and CSSOM ancestry.
        world.record_structural_children(box_id, &children)?;
        let table_role = self.table_role(world, box_id)?;
        let children = match LayoutElementCategory::Generic
            .child_box_policy(false, parent_style.display())
        {
            ChildBoxPolicy::None => Vec::new(),
            ChildBoxPolicy::ColumnsOnly => self.normalize_table_column_group(world, children)?,
            ChildBoxPolicy::All
                if matches!(
                    table_role,
                    Some(TableBoxRole::Root | TableBoxRole::RowGroup | TableBoxRole::Row)
                ) =>
            {
                self.normalize_structural_table_children(
                    world,
                    owner,
                    parent_style,
                    table_role.expect("matched structural table role"),
                    children,
                )?
            }
            ChildBoxPolicy::All => {
                self.normalize_missing_table_parents(world, owner, parent_style, children)?
            }
        };

        if allow_inline_split
            && parent_style.display().is_inline_flow()
            && children
                .iter()
                .copied()
                .any(|child| self.is_block_in_flow(world, child))
        {
            return self.split_inline_box(world, box_id, owner, parent_style, children);
        }

        let children = if matches!(
            table_role,
            Some(
                TableBoxRole::Root
                    | TableBoxRole::RowGroup
                    | TableBoxRole::Row
                    | TableBoxRole::ColumnGroup
                    | TableBoxRole::Column
            )
        ) {
            children
        } else if parent_style.display().is_flex_container() {
            self.normalize_item_children(
                world,
                owner,
                parent_style,
                children,
                AnonymousInlineRunRole::FlexItem,
            )?
        } else if parent_style.display().is_grid_container() {
            self.normalize_item_children(
                world,
                owner,
                parent_style,
                children,
                AnonymousInlineRunRole::GridItem,
            )?
        } else {
            self.normalize_flow_children(world, owner, parent_style, children)?
        };

        self.replace_children_and_mark_context(world, box_id, children)?;
        Ok(vec![box_id])
    }

    fn split_inline_box(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        principal: LayoutBoxId,
        owner: S::NodeId,
        style: &ResolvedLayoutStyle,
        children: Vec<LayoutBoxId>,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        let semantics = world
            .box_by_id(principal)
            .and_then(|layout_box| layout_box.element_semantics.clone());
        let mut output = Vec::new();
        let mut current = Some(principal);
        let mut run = Vec::new();

        for child in children {
            if self.is_block_in_flow(world, child) {
                if let Some(fragment) = current.take() {
                    self.replace_children_and_mark_context(
                        world,
                        fragment,
                        std::mem::take(&mut run),
                    )?;
                    output.push(fragment);
                }
                output.push(child);
                continue;
            }

            if current.is_none() {
                current =
                    Some(self.allocate_inline_continuation(world, owner, style, semantics.clone()));
            }
            run.push(child);
        }

        if let Some(fragment) = current {
            self.replace_children_and_mark_context(world, fragment, run)?;
            output.push(fragment);
        } else {
            let continuation = self.allocate_inline_continuation(world, owner, style, semantics);
            self.replace_children_and_mark_context(world, continuation, Vec::new())?;
            output.push(continuation);
        }
        Ok(output)
    }

    fn allocate_inline_continuation(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        style: &ResolvedLayoutStyle,
        semantics: Option<LayoutElementSemantics>,
    ) -> LayoutBoxId {
        let continuation = LayoutWorld::new_box(
            None,
            Some(owner),
            None,
            format!("continuation({})", self.source.label(owner)),
            Some(self.source.label(owner)),
            semantics,
            Some(LayoutAnonymousReason::InlineSplitContinuation),
            LayoutBoxKind::InlineContinuation,
            style.clone(),
            None,
        );
        self.collect_css_images(owner, style);
        world.allocate(continuation)
    }

    fn collect_css_images(&mut self, source: S::NodeId, style: &ResolvedLayoutStyle) {
        let Some(computed) = style.stylo_computed_values() else {
            return;
        };
        use crate::LayoutCssImagePurpose::{Background, Border, Mask};
        for image in computed.get_background().background_image.0.iter() {
            self.note_css_image(source, image, Background);
        }
        self.note_css_image(source, &computed.get_border().border_image_source, Border);
        for image in computed.get_svg().mask_image.0.iter() {
            self.note_css_image(source, image, Mask);
        }
    }

    fn note_css_image(
        &mut self,
        source: S::NodeId,
        image: &style::values::computed::Image,
        purpose: crate::LayoutCssImagePurpose,
    ) {
        let Some(url) = crate::source::css_image_url(image) else {
            return;
        };
        let resolved_url = url.to_owned();
        if self
            .seen_css_images
            .insert((source, resolved_url.clone(), purpose))
        {
            self.css_image_references
                .push(crate::LayoutCssImageReference {
                    purpose,
                    source,
                    resolved_url,
                });
        }
    }

    fn normalize_flow_children(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        parent_style: &ResolvedLayoutStyle,
        children: Vec<LayoutBoxId>,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        let has_inline = children
            .iter()
            .copied()
            .any(|id| self.is_meaningful_inline_in_flow(world, id));
        let has_block = children
            .iter()
            .copied()
            .any(|id| self.is_block_in_flow(world, id));

        if !has_block {
            if has_inline {
                return Ok(children);
            }
            // A structural inline shares its parent's formatting context.
            // Its nonempty whitespace can survive between outside siblings;
            // leave collapsing to the complete inline normalization pass.
            // Empty generated text still does not create a text child.
            let preserve_whitespace = parent_style.display().is_inline_flow();
            return Ok(children
                .into_iter()
                .filter(|id| {
                    !self.is_ignorable_whitespace_text(world, *id)
                        || (preserve_whitespace
                            && world.boxes[*id]
                                .text
                                .as_deref()
                                .is_some_and(|text| !text.is_empty()))
                })
                .collect());
        }
        if !has_inline {
            return Ok(children
                .into_iter()
                .filter(|id| !self.is_ignorable_whitespace_text(world, *id))
                .collect());
        }

        let mut output = Vec::new();
        let mut inline_run = Vec::new();
        for child in children {
            if self.is_block_in_flow(world, child) {
                self.flush_inline_run(
                    world,
                    owner,
                    parent_style,
                    AnonymousInlineRunRole::MixedFlow,
                    &mut output,
                    &mut inline_run,
                )?;
                output.push(child);
            } else if self.is_inline_in_flow(world, child) {
                inline_run.push(child);
            } else {
                // Floated and absolutely/fixed-positioned children do not vote
                // in flow classification, but they remain direct children and
                // terminate the current anonymous inline run. This matches
                // Blitz's LayoutChildren::push boundary and Blink's anonymous
                // block construction around out-of-flow layout objects.
                self.flush_inline_run(
                    world,
                    owner,
                    parent_style,
                    AnonymousInlineRunRole::MixedFlow,
                    &mut output,
                    &mut inline_run,
                )?;
                output.push(child);
            }
        }
        self.flush_inline_run(
            world,
            owner,
            parent_style,
            AnonymousInlineRunRole::MixedFlow,
            &mut output,
            &mut inline_run,
        )?;
        Ok(output)
    }

    fn normalize_item_children(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        parent_style: &ResolvedLayoutStyle,
        children: Vec<LayoutBoxId>,
        run_role: AnonymousInlineRunRole,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        let mut output = Vec::new();
        let mut text_run = Vec::new();
        for child in children {
            if world
                .box_by_id(child)
                .is_some_and(|layout_box| layout_box.kind.is_text())
            {
                text_run.push(child);
                continue;
            }
            self.flush_inline_run(
                world,
                owner,
                parent_style,
                run_role,
                &mut output,
                &mut text_run,
            )?;
            if let Some(layout_box) = world.box_by_id_mut(child)
                && !layout_box.style.is_out_of_flow()
            {
                layout_box.style.blockify_for_item();
            }
            output.push(child);
        }
        self.flush_inline_run(
            world,
            owner,
            parent_style,
            run_role,
            &mut output,
            &mut text_run,
        )?;
        Ok(output)
    }

    fn flush_inline_run(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        parent_style: &ResolvedLayoutStyle,
        run_role: AnonymousInlineRunRole,
        output: &mut Vec<LayoutBoxId>,
        run: &mut Vec<LayoutBoxId>,
    ) -> Result<(), LayoutError> {
        if run.is_empty() {
            return Ok(());
        }
        if run
            .iter()
            .all(|id| self.is_ignorable_text_for_anonymous_run(world, *id, run_role))
        {
            run.clear();
            return Ok(());
        }
        let style = self.styles.anonymous_style(
            LayoutAnonymousStyleContext::new(owner, parent_style),
            LayoutDisplay::Block,
        )?;
        let mut anonymous = LayoutWorld::new_box(
            None,
            Some(owner),
            None,
            format!("anonymous({})", self.source.label(owner)),
            Some(self.source.label(owner)),
            None,
            Some(run_role.reason()),
            run_role.box_kind(),
            style,
            None,
        );
        anonymous.inline_formatting_context = true;
        // An anonymous text run has no DOM handle of its own.
        // Its first leaf still points to the old wrapper. Keep the slot only
        // for the same container and exact run, never the old shaped text.
        let id = if let Some(retained) = &mut self.retained
            && let Some(id) = world.boxes[run[0]].parent
            && let old = &world.boxes[id]
            && old.kind == run_role.box_kind()
            && old.anonymous_reason == Some(run_role.reason())
            && old.owner == Some(owner)
            && old.parent.is_some()
            && old.parent == world.source_box(owner)
            && old.children == *run
            && retained.rebuilt_in_place.insert(id)
        {
            world.invalidate_retained_inline(id);
            world.replace_retained_box(id, anonymous);
            run.clear();
            id
        } else {
            let id = world.allocate(anonymous);
            world.replace_children(id, std::mem::take(run))?;
            id
        };
        output.push(id);
        Ok(())
    }

    fn normalize_missing_table_parents(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        parent_style: &ResolvedLayoutStyle,
        children: Vec<LayoutBoxId>,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        let table_display = if parent_style.display().is_inline_flow() {
            LayoutDisplay::InlineTable
        } else {
            LayoutDisplay::Table
        };
        let mut output = Vec::new();
        let mut next = 0;
        while let Some(&child) = children.get(next) {
            next += 1;
            if !self
                .table_role(world, child)?
                .is_some_and(TableBoxRole::requires_parent)
            {
                output.push(child);
                continue;
            }

            // Table parts separated only by collapsible whitespace share an
            // anonymous table. Leave any trailing whitespace to normal flow.
            let mut run = vec![child];
            for (index, candidate) in children.iter().copied().enumerate().skip(next) {
                if self.is_ignorable_whitespace_text(world, candidate) {
                    continue;
                }
                if !self
                    .table_role(world, candidate)?
                    .is_some_and(TableBoxRole::requires_parent)
                {
                    break;
                }
                run.push(candidate);
                next = index + 1;
            }
            output.push(self.build_anonymous_table_box(
                world,
                owner,
                parent_style,
                table_display,
                run,
            )?);
        }
        Ok(output)
    }

    fn normalize_structural_table_children(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        parent_style: &ResolvedLayoutStyle,
        parent_role: TableBoxRole,
        children: Vec<LayoutBoxId>,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        let wrapper = match parent_role {
            TableBoxRole::Root => LayoutDisplay::TableRowGroup,
            TableBoxRole::RowGroup => LayoutDisplay::TableRow,
            TableBoxRole::Row => LayoutDisplay::TableCell,
            _ => unreachable!("only structural table containers need anonymous children"),
        };
        let fits = |role: Option<TableBoxRole>| match parent_role {
            TableBoxRole::Root => role.is_some_and(TableBoxRole::is_direct_table_child),
            TableBoxRole::RowGroup => role == Some(TableBoxRole::Row),
            TableBoxRole::Row => role == Some(TableBoxRole::Cell),
            _ => unreachable!("only structural table containers need anonymous children"),
        };
        let mut output = Vec::new();
        let mut children = children.into_iter().peekable();
        while let Some(child) = children.next() {
            if self.is_ignorable_whitespace_text(world, child) {
                continue;
            }
            if fits(self.table_role(world, child)?) {
                output.push(child);
                continue;
            }
            let mut run = vec![child];
            while let Some(&candidate) = children.peek() {
                if self.is_ignorable_whitespace_text(world, candidate) {
                    children.next();
                } else if fits(self.table_role(world, candidate)?) {
                    break;
                } else {
                    children.next();
                    run.push(candidate);
                }
            }
            output.push(self.build_anonymous_table_box(
                world,
                owner,
                parent_style,
                wrapper,
                run,
            )?);
        }
        Ok(output)
    }

    fn normalize_table_column_group(
        &self,
        world: &LayoutWorld<S::NodeId>,
        children: Vec<LayoutBoxId>,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        children
            .into_iter()
            .filter_map(|child| match self.table_role(world, child) {
                Ok(Some(TableBoxRole::Column)) => Some(Ok(child)),
                Ok(_) => None,
                Err(error) => Some(Err(error)),
            })
            .collect()
    }

    fn build_anonymous_table_box(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        parent_style: &ResolvedLayoutStyle,
        display: LayoutDisplay,
        children: Vec<LayoutBoxId>,
    ) -> Result<LayoutBoxId, LayoutError> {
        let (kind, reason, role) = match display {
            LayoutDisplay::Table | LayoutDisplay::InlineTable => (
                LayoutBoxKind::AnonymousTableWrapper,
                LayoutAnonymousReason::MissingTableParent,
                TableBoxRole::Root,
            ),
            LayoutDisplay::TableRowGroup => (
                LayoutBoxKind::AnonymousTableRowGroup,
                LayoutAnonymousReason::MissingTableRowGroup,
                TableBoxRole::RowGroup,
            ),
            LayoutDisplay::TableRow => (
                LayoutBoxKind::AnonymousTableRow,
                LayoutAnonymousReason::MissingTableRow,
                TableBoxRole::Row,
            ),
            LayoutDisplay::TableCell => (
                LayoutBoxKind::AnonymousTableCell,
                LayoutAnonymousReason::MissingTableCell,
                TableBoxRole::Cell,
            ),
            _ => unreachable!("an anonymous table box must have a table display"),
        };
        let style = self.styles.anonymous_style(
            LayoutAnonymousStyleContext::new(owner, parent_style),
            display,
        )?;
        let id = world.allocate(LayoutWorld::new_box(
            None,
            Some(owner),
            None,
            format!("{}({})", kind.debug_name(), self.source.label(owner)),
            Some(self.source.label(owner)),
            None,
            Some(reason),
            kind,
            style.clone(),
            None,
        ));
        if role == TableBoxRole::Cell {
            let children = self.normalize_missing_table_parents(world, owner, &style, children)?;
            let children = self.normalize_flow_children(world, owner, &style, children)?;
            self.replace_children_and_mark_context(world, id, children)?;
        } else {
            let children =
                self.normalize_structural_table_children(world, owner, &style, role, children)?;
            world.replace_children(id, children)?;
        }
        Ok(id)
    }

    fn replace_children_and_mark_context(
        &self,
        world: &mut LayoutWorld<S::NodeId>,
        parent: LayoutBoxId,
        children: Vec<LayoutBoxId>,
    ) -> Result<(), LayoutError> {
        let establishes_inline_context = children
            .iter()
            .copied()
            .any(|child| self.is_meaningful_inline_in_flow(world, child))
            && !children
                .iter()
                .copied()
                .any(|child| self.is_block_in_flow(world, child));
        world.replace_children(parent, children)?;
        world
            .box_by_id_mut(parent)
            .ok_or(LayoutError::InvalidBoxHandle { id: parent })?
            .inline_formatting_context = establishes_inline_context;
        Ok(())
    }

    fn table_role(
        &self,
        world: &LayoutWorld<S::NodeId>,
        id: LayoutBoxId,
    ) -> Result<Option<TableBoxRole>, LayoutError> {
        let layout_box = world
            .box_by_id(id)
            .ok_or(LayoutError::InvalidBoxHandle { id })?;
        Ok(TableBoxRole::from_display(layout_box.style.display()))
    }

    fn is_inline_in_flow(&self, world: &LayoutWorld<S::NodeId>, id: LayoutBoxId) -> bool {
        world.box_by_id(id).is_some_and(|layout_box| {
            !layout_box.style.is_out_of_flow()
                && (layout_box.kind.is_text() || layout_box.style.display().is_inline_level())
        })
    }

    fn is_meaningful_inline_in_flow(
        &self,
        world: &LayoutWorld<S::NodeId>,
        id: LayoutBoxId,
    ) -> bool {
        self.is_inline_in_flow(world, id) && !self.is_ignorable_whitespace_text(world, id)
    }

    fn is_block_in_flow(&self, world: &LayoutWorld<S::NodeId>, id: LayoutBoxId) -> bool {
        world
            .box_by_id(id)
            .is_some_and(|layout_box| layout_box.is_block_in_flow())
    }

    fn is_ignorable_whitespace_text(
        &self,
        world: &LayoutWorld<S::NodeId>,
        id: LayoutBoxId,
    ) -> bool {
        self.is_ignorable_text_for_anonymous_run(world, id, AnonymousInlineRunRole::MixedFlow)
    }

    fn is_ignorable_text_for_anonymous_run(
        &self,
        world: &LayoutWorld<S::NodeId>,
        id: LayoutBoxId,
        run_role: AnonymousInlineRunRole,
    ) -> bool {
        world.box_by_id(id).is_some_and(|layout_box| {
            layout_box.kind.is_text()
                && !layout_box
                    .capability_diagnostics
                    .contains(&LayoutCapabilityDiagnostic::GeneratedContentUnsupported)
                && layout_box.text.as_deref().is_none_or(|text| {
                    text_is_ignorable_in_anonymous_run(
                        text,
                        layout_box.style.white_space_collapse(),
                        run_role,
                    )
                })
        })
    }

    fn checked_flat_children(&mut self, parent: S::NodeId) -> Result<Vec<S::NodeId>, LayoutError> {
        let children = self.source.flat_children(parent).collect::<Vec<_>>();
        for child in &children {
            if self.active_sources.contains(child) {
                return Err(LayoutError::SourceCycle {
                    source_label: self.source.label(*child),
                });
            }
            let actual_parent = self.source.flat_parent(*child);
            if actual_parent != Some(parent) {
                let actual = actual_parent
                    .map(|node| self.source.label(node))
                    .unwrap_or_else(|| "<none>".to_owned());
                return Err(LayoutError::source_contract(
                    self.source.label(*child),
                    format!(
                        "flat_children({}) disagrees with flat_parent; got {actual}",
                        self.source.label(parent)
                    ),
                ));
            }
            if let Some(first_parent) = self.seen_sources.get(child) {
                return Err(LayoutError::source_contract(
                    self.source.label(*child),
                    format!(
                        "flat-tree node appears more than once; first parent was {}, second parent is {}",
                        self.source.label(*first_parent),
                        self.source.label(parent),
                    ),
                ));
            }
            self.seen_sources.insert(*child, parent);
        }
        Ok(children)
    }

    fn validated_element_semantics(
        &self,
        node: S::NodeId,
        kind: LayoutSourceKind,
    ) -> Result<LayoutElementSemantics, LayoutError> {
        if kind != LayoutSourceKind::Element {
            return Err(LayoutError::source_contract(
                self.source.label(node),
                format!("element semantics requested for {kind:?} source"),
            ));
        }
        let Some(semantics) = self.source.element_semantics(node) else {
            return Err(LayoutError::source_contract(
                self.source.label(node),
                "element source has no element semantics",
            ));
        };
        if semantics.local_name.is_empty() {
            return Err(LayoutError::source_contract(
                self.source.label(node),
                "element local name must not be empty",
            ));
        }
        if semantics.replaced.is_none() && self.source.replaced_metrics(node).is_some() {
            return Err(LayoutError::source_contract(
                self.source.label(node),
                "non-replaced element exposed replaced metrics",
            ));
        }
        Ok(semantics)
    }

    fn validate_non_element_semantics(
        &self,
        node: S::NodeId,
        kind: LayoutSourceKind,
    ) -> Result<(), LayoutError> {
        if self.source.element_semantics(node).is_some() {
            return Err(LayoutError::source_contract(
                self.source.label(node),
                format!("{kind:?} source exposed element semantics"),
            ));
        }
        if self.source.replaced_metrics(node).is_some() {
            return Err(LayoutError::source_contract(
                self.source.label(node),
                format!("{kind:?} source exposed replaced metrics"),
            ));
        }
        Ok(())
    }
}

/// Minimal construction-time snapshot for the first HTML body child.
struct ViewportBodyCandidate<N> {
    source: N,
    overflow: [LayoutOverflowMode; 2],
    blocks_propagation: bool,
}

fn build_replaced_context(
    semantics: &LayoutElementSemantics,
    metrics: Option<crate::ReplacedMetrics>,
    style: &ResolvedLayoutStyle,
) -> Option<ReplacedContext> {
    // Listbox natural dimensions are measured from its internal layout tree.
    if !semantics.is_replaced() || semantics.is_select_listbox() {
        return None;
    }
    if semantics.is_image_input() {
        return Some(ReplacedContext::for_element(
            crate::LayoutReplacedKind::Image,
            metrics,
        ));
    }
    form_control_context(semantics, style.font_size(), style.line_height()).or_else(|| {
        semantics
            .replaced
            .map(|kind| ReplacedContext::for_element(kind, metrics))
    })
}

fn principal_kind(
    semantics: &LayoutElementSemantics,
    style: &ResolvedLayoutStyle,
) -> LayoutBoxKind {
    match semantics.category {
        LayoutElementCategory::LineBreak => return LayoutBoxKind::LineBreak,
        // The table solver groups boxes by kind. The element category still
        // identifies the option or group for native label and sizing rules.
        LayoutElementCategory::FormControl(
            LayoutFormControlKind::Option | LayoutFormControlKind::OptionGroup,
        ) if matches!(
            style.display(),
            LayoutDisplay::TableCell | LayoutDisplay::TableCaption
        ) => {}
        LayoutElementCategory::FormControl(_) => return LayoutBoxKind::FormControl,
        LayoutElementCategory::Generic
        | LayoutElementCategory::Table(_)
        | LayoutElementCategory::List(_) => {}
    }
    if semantics.is_replaced() {
        return LayoutBoxKind::Replaced;
    }
    box_kind_for_display(style.display())
}

fn box_kind_for_display(display: LayoutDisplay) -> LayoutBoxKind {
    match display {
        LayoutDisplay::None | LayoutDisplay::Contents | LayoutDisplay::Block => {
            LayoutBoxKind::PrincipalBlock
        }
        LayoutDisplay::FlowRoot => LayoutBoxKind::PrincipalFlowRoot,
        LayoutDisplay::Inline => LayoutBoxKind::PrincipalInline,
        LayoutDisplay::InlineBlock => LayoutBoxKind::PrincipalInlineBlock,
        LayoutDisplay::Flex => LayoutBoxKind::PrincipalFlex,
        LayoutDisplay::InlineFlex => LayoutBoxKind::PrincipalInlineFlex,
        LayoutDisplay::Grid => LayoutBoxKind::PrincipalGrid,
        LayoutDisplay::InlineGrid => LayoutBoxKind::PrincipalInlineGrid,
        LayoutDisplay::BlockListItem => LayoutBoxKind::ListItem,
        LayoutDisplay::InlineListItem => LayoutBoxKind::InlineListItem,
        LayoutDisplay::Table => LayoutBoxKind::TableWrapper,
        LayoutDisplay::InlineTable => LayoutBoxKind::InlineTableWrapper,
        LayoutDisplay::TableCaption => LayoutBoxKind::TableCaption,
        LayoutDisplay::TableRowGroup => LayoutBoxKind::TableRowGroup,
        LayoutDisplay::TableHeaderGroup => LayoutBoxKind::TableHeaderGroup,
        LayoutDisplay::TableFooterGroup => LayoutBoxKind::TableFooterGroup,
        LayoutDisplay::TableColumnGroup => LayoutBoxKind::TableColumnGroup,
        LayoutDisplay::TableColumn => LayoutBoxKind::TableColumn,
        LayoutDisplay::TableRow => LayoutBoxKind::TableRow,
        LayoutDisplay::TableCell => LayoutBoxKind::TableCell,
    }
}

use crate::table_role::TableRole as TableBoxRole;

fn push_diagnostic(
    diagnostics: &mut Vec<LayoutCapabilityDiagnostic>,
    diagnostic: LayoutCapabilityDiagnostic,
) {
    if !diagnostics.contains(&diagnostic) {
        diagnostics.push(diagnostic);
    }
}
