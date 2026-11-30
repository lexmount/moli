use super::*;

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
        let stream = ChildStream {
            listbox_children: Some((
                LayoutListboxScope::Select,
                LayoutElementCategory::FormControl(LayoutFormControlKind::Select),
            )),
            ..ChildStream::principal(contents)
        };
        let mut items = ChildBoxes::default();
        self.build_element_child_stream(world, select, stream, None, None, &mut items)?;
        self.attach_children(world, contents, select, &style, items.boxes, false)?;
        world.record_structural_children(select_box, &[contents])?;
        world.replace_children(select_box, vec![contents])
    }

    pub(super) fn build_optgroup_heading(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        node: S::NodeId,
        style: &ResolvedLayoutStyle,
    ) -> Result<LayoutBoxId, LayoutError> {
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
        Ok(heading)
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

    pub(super) fn build_listbox_text(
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
