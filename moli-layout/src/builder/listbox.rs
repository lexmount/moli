use super::*;
use crate::{LayoutFormControlKind, LayoutListboxScope};

impl<S, R> BoxBuilder<'_, S, R>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    pub(super) fn build_listbox(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        select_box: LayoutBoxId,
        select: S::NodeId,
        select_style: &ResolvedLayoutStyle,
    ) -> Result<(), LayoutError> {
        let mut style = self.styles.anonymous_style(
            LayoutAnonymousStyleContext::new(select, select_style),
            LayoutDisplay::FlowRoot,
        )?;
        if !select_style.uses_horizontal_writing_mode() {
            style.set_vertical_listbox_column(true);
        }
        let contents = self.allocate_listbox_box(
            world,
            select,
            LayoutAnonymousReason::ListboxContent,
            style.clone(),
        );
        let items = self.build_listbox_items(world, select, LayoutListboxScope::Select)?;
        self.attach_children(world, contents, select, &style, items, false)?;
        world.record_structural_children(select_box, &[contents])?;
        world.replace_children(select_box, vec![contents])
    }

    fn build_listbox_items(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        parent: S::NodeId,
        scope: LayoutListboxScope,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        let mut items = Vec::new();
        for node in self.checked_flat_children(parent)? {
            if self.source.node_kind(node) == LayoutSourceKind::Element {
                items.extend(self.build_element(world, node, false, Some(scope))?);
            }
        }
        Ok(items)
    }

    pub(super) fn build_listbox_item_children(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        node: S::NodeId,
        style: &ResolvedLayoutStyle,
        category: LayoutElementCategory,
        scope: LayoutListboxScope,
    ) -> Result<Vec<LayoutBoxId>, LayoutError> {
        if category == LayoutElementCategory::FormControl(LayoutFormControlKind::Option) {
            // The label replaces the option's raw DOM child stream. The
            // option itself was allocated through the ordinary principal path.
            return Ok(self.build_listbox_text(world, node, style));
        }
        if category != LayoutElementCategory::FormControl(LayoutFormControlKind::OptionGroup) {
            return self.build_listbox_items(world, node, scope.descendants(category));
        }

        let mut heading_style = self.styles.anonymous_style(
            LayoutAnonymousStyleContext::new(node, style),
            LayoutDisplay::Block,
        )?;
        heading_style.set_optgroup_label_box_model();
        let heading = self.allocate_listbox_box(
            world,
            node,
            LayoutAnonymousReason::OptgroupLabel,
            heading_style.clone(),
        );
        let text = self.build_listbox_text(world, node, &heading_style);
        self.attach_children(world, heading, node, &heading_style, text, false)?;
        let mut children = vec![heading];
        children.extend(self.build_listbox_items(world, node, scope.descendants(category))?);
        Ok(children)
    }

    fn allocate_listbox_box(
        &self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        reason: LayoutAnonymousReason,
        style: ResolvedLayoutStyle,
    ) -> LayoutBoxId {
        let owner_label = self.source.label(owner);
        world.allocate(LayoutWorld::new_box(
            None,
            Some(owner),
            None,
            format!("{}({owner_label})", reason.debug_name()),
            Some(owner_label),
            None,
            Some(reason),
            LayoutBoxKind::AnonymousBlock,
            style,
            None,
        ))
    }

    fn build_listbox_text(
        &self,
        world: &mut LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        style: &ResolvedLayoutStyle,
    ) -> Vec<LayoutBoxId> {
        let label = self.source.listbox_item_label(owner);
        if label.is_empty() {
            return Vec::new();
        }
        let owner_label = self.source.label(owner);
        vec![world.allocate(LayoutWorld::new_box(
            None,
            Some(owner),
            None,
            format!("listbox-label({owner_label})"),
            Some(owner_label),
            None,
            Some(LayoutAnonymousReason::FormControlContent),
            LayoutBoxKind::Text,
            ResolvedLayoutStyle::text_leaf_from(style),
            Some(label),
        ))]
    }
}
