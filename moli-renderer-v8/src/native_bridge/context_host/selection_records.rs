use super::range_records::RangeRecordRegistry;
use super::*;
use crate::context_bootstrap::EditingInlineStyleOverrides;
use crate::dom::native::{DomHost, NodeType};
use crate::native_bridge::element::{StyleObservation, selection_text_style};
use crate::range_boundary::{RangeBoundaryPoint, point_order_in_dom};

mod text_control;
use text_control::{ControlHistory, SelectedTextControl};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct SelectionRecordHandle(u64);

impl SelectionRecordHandle {
    pub(crate) fn new(raw: u64) -> Option<Self> {
        (raw != 0).then_some(Self(raw))
    }

    pub(crate) fn raw(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SelectionBoundaryRole {
    Anchor,
    Focus,
    ComposedStart,
    ComposedEnd,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SelectionBoundarySnapshot {
    pub(crate) container: DomHandle,
    pub(crate) offset: u32,
}

impl SelectionBoundarySnapshot {
    fn new(dom: &DomHost, container: DomHandle, offset: u32) -> Option<Self> {
        RangeBoundaryPoint::new(dom, container, offset)?;
        Some(Self { container, offset })
    }

    fn update_text_boundary(
        &mut self,
        dom: &DomHost,
        update: impl FnOnce(&mut RangeBoundaryPoint),
    ) {
        let Some(mut point) = RangeBoundaryPoint::new(dom, self.container, self.offset) else {
            return;
        };
        update(&mut point);
        if let Some(offset) = point.offset(dom) {
            self.container = point.container();
            self.offset = offset;
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DocumentSelectionSnapshot {
    pub(crate) start: SelectionBoundarySnapshot,
    pub(crate) end: SelectionBoundarySnapshot,
}

impl DocumentSelectionSnapshot {
    pub(crate) fn ordered_in_dom(
        self,
        dom: &DomHost,
    ) -> Option<(SelectionBoundarySnapshot, SelectionBoundarySnapshot)> {
        let order = point_order_in_dom(
            dom,
            self.start.container,
            self.start.offset,
            self.end.container,
            self.end.offset,
        )?;
        Some(if order.is_gt() {
            (self.end, self.start)
        } else {
            (self.start, self.end)
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SelectionDirection {
    None,
    Forward,
    Backward,
}

impl SelectionDirection {
    fn from_str(value: &str) -> Self {
        match value {
            "forward" => Self::Forward,
            "backward" => Self::Backward,
            _ => Self::None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Forward => "forward",
            Self::Backward => "backward",
        }
    }
}

pub(super) struct SelectionRecordRegistry {
    next_id: u64,
    records: HashMap<SelectionRecordHandle, SelectionRecord>,
    // A text control's selection survives focus moving to another document.
    // Explicit DOM Selection changes supersede it in its own document.
    text_controls: HashMap<DomHandle, SelectedTextControl>,
    control_history: HashMap<DomHandle, ControlHistory>,
}

struct SelectionRecord {
    owner_document: Option<DomHandle>,
    revision: u64,
    associated_range: Option<RangeRecordHandle>,
    anchor: Option<RangeBoundaryPoint>,
    focus: Option<RangeBoundaryPoint>,
    direction: SelectionDirection,
    // Raw composed positions preserve their child offsets across insertions;
    // they do not share the associated Range's child-before anchors. Text
    // edits, text splits and removals adjust these positions explicitly.
    composed_start: Option<SelectionBoundarySnapshot>,
    composed_end: Option<SelectionBoundarySnapshot>,
    editing_style_overrides: Option<EditingInlineStyleOverrides>,
    // A replacement ending at the link's edge continues the link until the
    // user or script moves the selection.
    typing_link: Option<DomHandle>,
}

pub(super) struct SelectionRangeBoundaryLink {
    selection: SelectionRecordHandle,
    range: RangeRecordHandle,
    role: SelectionBoundaryRole,
    side: RangeBoundarySide,
}

fn same_boundary_position(dom: &DomHost, a: RangeBoundaryPoint, b: RangeBoundaryPoint) -> bool {
    if a.container() != b.container() {
        return false;
    }
    if dom.node(a.container()).is_some_and(|node| {
        matches!(
            node.node_type(),
            NodeType::Text
                | NodeType::CDataSection
                | NodeType::ProcessingInstruction
                | NodeType::Comment
        )
    }) {
        let (mut a, mut b) = (a, b);
        a.offset(dom) == b.offset(dom)
    } else {
        // The child may already have left its parent when a removal hook
        // runs. Compare stable child anchors, not a now-unresolvable offset.
        a.child_before() == b.child_before()
    }
}

fn shadow_including_descendant_or_self(
    dom: &DomHost,
    node: DomHandle,
    ancestor: DomHandle,
) -> bool {
    let mut current = Some(node);
    while let Some(node) = current {
        if node == ancestor {
            return true;
        }
        current = dom.parent_node(node).or_else(|| {
            dom.is_shadow_root(node)
                .then(|| dom.shadow_root_host(node))
                .flatten()
        });
    }
    false
}

impl SelectionRecordRegistry {
    pub(super) fn linked_range_boundaries(
        &self,
        dom: &DomHost,
        ranges: &RangeRecordRegistry,
    ) -> Vec<SelectionRangeBoundaryLink> {
        let mut links = Vec::new();
        for (&selection, record) in &self.records {
            let Some(range) = record.associated_range else {
                continue;
            };
            let start = ranges.boundary_point(range, RangeBoundarySide::Start);
            let end = ranges.boundary_point(range, RangeBoundarySide::End);
            for (role, point) in [
                (SelectionBoundaryRole::Anchor, record.anchor),
                (SelectionBoundaryRole::Focus, record.focus),
            ] {
                let Some(point) = point else { continue };
                let side = if start.is_some_and(|start| same_boundary_position(dom, point, start)) {
                    RangeBoundarySide::Start
                } else if end.is_some_and(|end| same_boundary_position(dom, point, end)) {
                    RangeBoundarySide::End
                } else {
                    continue;
                };
                links.push(SelectionRangeBoundaryLink {
                    selection,
                    range,
                    role,
                    side,
                });
            }
        }
        links
    }

    pub(super) fn sync_linked_range_boundaries(
        &mut self,
        dom: &DomHost,
        ranges: &RangeRecordRegistry,
        links: Vec<SelectionRangeBoundaryLink>,
    ) {
        for link in links {
            if let Some(point) = ranges.boundary_point(link.range, link.side)
                && let Some(record) = self.records.get_mut(&link.selection)
            {
                record.set_boundary(dom, link.role, point);
            }
        }
    }

    pub(super) fn update_composed_for_character_data_edit(
        &mut self,
        dom: &DomHost,
        target: DomHandle,
        edit_offset: u32,
        removed_count: u32,
        inserted_count: u32,
    ) {
        for record in self.records.values_mut() {
            for point in [&mut record.composed_start, &mut record.composed_end]
                .into_iter()
                .flatten()
            {
                if point.container == target {
                    record.typing_link = None;
                    point.update_text_boundary(dom, |boundary| {
                        boundary.update_for_character_data_edit(
                            dom,
                            target,
                            edit_offset,
                            removed_count,
                            inserted_count,
                        );
                    });
                }
            }
        }
    }

    pub(super) fn update_composed_for_text_split(
        &mut self,
        dom: &DomHost,
        original: DomHandle,
        new_text: DomHandle,
        offset: u32,
    ) {
        for record in self.records.values_mut() {
            for point in [&mut record.composed_start, &mut record.composed_end]
                .into_iter()
                .flatten()
            {
                if point.container == original {
                    point.update_text_boundary(dom, |boundary| {
                        boundary.update_for_text_split(dom, original, new_text, offset);
                    });
                }
            }
        }
    }

    pub(super) fn update_composed_for_text_merge(
        &mut self,
        dom: &DomHost,
        target: DomHandle,
        removed_text: DomHandle,
        offset: u32,
    ) {
        for record in self.records.values_mut() {
            for point in [&mut record.composed_start, &mut record.composed_end]
                .into_iter()
                .flatten()
            {
                point.update_text_boundary(dom, |boundary| {
                    boundary.update_for_text_merge(dom, target, removed_text, offset);
                });
            }
        }
    }

    pub(super) fn update_for_child_removal(
        &mut self,
        dom: &DomHost,
        parent: DomHandle,
        removed_child: DomHandle,
        index: u32,
        previous_sibling: Option<DomHandle>,
        state_preserving_move: bool,
    ) -> Vec<SelectionRecordHandle> {
        let mut detached_carets = Vec::new();
        let removed_offset = previous_sibling
            .and_then(|previous| dom.child_index(parent, previous))
            .and_then(|previous_index| u32::try_from(previous_index + 1).ok())
            .unwrap_or(index);
        if !state_preserving_move {
            self.control_history.retain(|&control, _| {
                !shadow_including_descendant_or_self(dom, control, removed_child)
            });
            self.text_controls.retain(|_, selected| {
                !shadow_including_descendant_or_self(dom, selected.control, removed_child)
            });
        }
        for (&handle, record) in &mut self.records {
            // A live Range inside a shadow tree stays in that tree when its
            // host leaves the document. Drop the document's caret without
            // moving that Range. A cross-tree selection can also have a
            // collapsed DOM projection, so check its composed extent too.
            if let (Some(anchor), Some(focus)) = (record.anchor, record.focus)
                && record.composed_start == record.composed_end
                && same_boundary_position(dom, anchor, focus)
                && let Some(root) = dom.containing_shadow_root(anchor.container())
                && shadow_including_descendant_or_self(dom, root, removed_child)
            {
                if !state_preserving_move {
                    detached_carets.push(handle);
                }
                continue;
            }
            // Preserve the editing-host caret projection when its host is
            // removed across a shadow boundary. Ordinary observable endpoints
            // have already followed their associated live Range.
            if let (Some(anchor), Some(focus)) = (record.anchor, record.focus)
                && same_boundary_position(dom, anchor, focus)
                && shadow_including_descendant_or_self(dom, anchor.container(), removed_child)
                && dom.dom().contenteditable_editing_host(anchor.container())
                    == Some(anchor.container())
                && let Some(point) = RangeBoundaryPoint::new(dom, parent, removed_offset)
            {
                record.anchor = Some(point);
                record.focus = Some(point);
            }
            // All document selections share this native registry, including
            // child realms mutated through a borrowed parent-realm method.
            for point in [&mut record.composed_start, &mut record.composed_end]
                .into_iter()
                .flatten()
            {
                if shadow_including_descendant_or_self(dom, point.container, removed_child) {
                    *point = SelectionBoundarySnapshot {
                        container: parent,
                        offset: removed_offset,
                    };
                } else if point.container == parent && point.offset > index {
                    point.offset -= 1;
                }
            }
        }
        detached_carets
    }

    pub(super) fn new() -> Self {
        Self {
            next_id: 1,
            records: HashMap::new(),
            text_controls: HashMap::new(),
            control_history: HashMap::new(),
        }
    }

    fn create_record(&mut self) -> Option<SelectionRecordHandle> {
        let handle = self.allocate_record_id()?;
        self.records.insert(handle, SelectionRecord::empty());
        Some(handle)
    }

    fn allocate_record_id(&mut self) -> Option<SelectionRecordHandle> {
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let first_candidate = self.next_id;
        loop {
            let handle = SelectionRecordHandle::new(self.next_id)?;
            self.next_id = if self.next_id == u64::MAX {
                1
            } else {
                self.next_id + 1
            };
            if !self.records.contains_key(&handle) {
                return Some(handle);
            }
            if self.next_id == first_candidate {
                return None;
            }
        }
    }

    fn clear_record(&mut self, handle: SelectionRecordHandle) -> bool {
        let record = self.record_mut(handle);
        let had_selection = record.owner_document.is_some() && record.has_range();
        *record = SelectionRecord {
            owner_document: record.owner_document,
            revision: record.revision.wrapping_add(u64::from(had_selection)),
            ..SelectionRecord::empty()
        };
        if let Some(document) = record.owner_document {
            self.text_controls.remove(&document);
        }
        had_selection
    }

    fn set_owner_document(&mut self, handle: SelectionRecordHandle, owner_document: DomHandle) {
        self.record_mut(handle).owner_document = Some(owner_document);
    }

    fn owner_document(&self, handle: SelectionRecordHandle) -> Option<DomHandle> {
        self.records
            .get(&handle)
            .and_then(|record| record.owner_document)
    }

    #[allow(clippy::too_many_arguments)]
    fn store(
        &mut self,
        dom_host: &crate::dom::native::DomHost,
        handle: SelectionRecordHandle,
        associated_range: Option<RangeRecordHandle>,
        anchor: (DomHandle, u32),
        focus: (DomHandle, u32),
        direction: &str,
        composed_start: (DomHandle, u32),
        composed_end: (DomHandle, u32),
    ) -> bool {
        let Some(anchor) = RangeBoundaryPoint::new(dom_host, anchor.0, anchor.1) else {
            return false;
        };
        let Some(focus) = RangeBoundaryPoint::new(dom_host, focus.0, focus.1) else {
            return false;
        };
        let Some(composed_start) =
            SelectionBoundarySnapshot::new(dom_host, composed_start.0, composed_start.1)
        else {
            return false;
        };
        let Some(composed_end) =
            SelectionBoundarySnapshot::new(dom_host, composed_end.0, composed_end.1)
        else {
            return false;
        };
        let record = self.record_mut(handle);
        if record.associated_range != associated_range
            || record.composed_start != Some(composed_start)
            || record.composed_end != Some(composed_end)
        {
            record.editing_style_overrides = None;
            record.typing_link = None;
        }
        record.associated_range = associated_range;
        record.set_boundary(dom_host, SelectionBoundaryRole::Anchor, anchor);
        record.set_boundary(dom_host, SelectionBoundaryRole::Focus, focus);
        record.direction = SelectionDirection::from_str(direction);
        if record.composed_start != Some(composed_start)
            || record.composed_end != Some(composed_end)
        {
            record.revision = record.revision.wrapping_add(1);
        }
        record.composed_start = Some(composed_start);
        record.composed_end = Some(composed_end);
        if let Some(document) = record.owner_document {
            self.text_controls.remove(&document);
        }
        true
    }

    fn has_range(&self, handle: SelectionRecordHandle) -> bool {
        self.records
            .get(&handle)
            .is_some_and(SelectionRecord::has_range)
    }

    fn direction(&self, handle: SelectionRecordHandle) -> Option<&'static str> {
        let record = self.records.get(&handle)?;
        // getRangeAt() and the observable endpoints can be collapsed while a
        // composed selection still spans shadow trees. Its direction belongs
        // to the composed selection, independently of that DOM projection.
        if let (Some(start), Some(end)) = (record.composed_start, record.composed_end)
            && start == end
        {
            return Some("none");
        }
        Some(record.direction.as_str())
    }

    fn boundary(
        &mut self,
        dom_host: &crate::dom::native::DomHost,
        handle: SelectionRecordHandle,
        role: SelectionBoundaryRole,
    ) -> Option<SelectionBoundarySnapshot> {
        let record = self.records.get_mut(&handle)?;
        match role {
            SelectionBoundaryRole::ComposedStart => return record.composed_start,
            SelectionBoundaryRole::ComposedEnd => return record.composed_end,
            _ => {}
        }
        let boundary = record.range_boundary_slot_mut(role)?.as_mut()?;
        Some(SelectionBoundarySnapshot {
            container: boundary.container(),
            offset: boundary.offset(dom_host)?,
        })
    }

    fn is_collapsed(
        &mut self,
        dom_host: &crate::dom::native::DomHost,
        handle: SelectionRecordHandle,
    ) -> bool {
        let Some(record) = self.records.get_mut(&handle) else {
            return true;
        };
        let (Some(anchor), Some(focus)) = (&mut record.anchor, &mut record.focus) else {
            return true;
        };
        anchor.container() == focus.container()
            && anchor.offset(dom_host).unwrap_or(0) == focus.offset(dom_host).unwrap_or(0)
    }

    fn document_snapshot(&self, document: DomHandle) -> Option<DocumentSelectionSnapshot> {
        self.document_record(document)?.paint_snapshot()
    }

    fn document_record(&self, document: DomHandle) -> Option<&SelectionRecord> {
        self.records.get(&self.document_record_handle(document)?)
    }

    fn document_record_handle(&self, document: DomHandle) -> Option<SelectionRecordHandle> {
        self.records
            .iter()
            .filter(|(_, record)| record.owner_document == Some(document) && record.has_range())
            .min_by_key(|(handle, _)| handle.raw())
            .map(|(&handle, _)| handle)
    }

    fn record_mut(&mut self, handle: SelectionRecordHandle) -> &mut SelectionRecord {
        self.records
            .entry(handle)
            .or_insert_with(SelectionRecord::empty)
    }
}

impl SelectionRecord {
    fn empty() -> Self {
        Self {
            owner_document: None,
            revision: 0,
            associated_range: None,
            anchor: None,
            focus: None,
            direction: SelectionDirection::None,
            composed_start: None,
            composed_end: None,
            editing_style_overrides: None,
            typing_link: None,
        }
    }

    fn has_range(&self) -> bool {
        self.associated_range.is_some()
            && self.anchor.is_some()
            && self.focus.is_some()
            && self.composed_start.is_some()
            && self.composed_end.is_some()
    }

    fn paint_snapshot(&self) -> Option<DocumentSelectionSnapshot> {
        if self.owner_document.is_none() || !self.has_range() {
            return None;
        }
        Some(DocumentSelectionSnapshot {
            start: self.composed_start?,
            end: self.composed_end?,
        })
    }

    fn set_boundary(
        &mut self,
        dom: &DomHost,
        role: SelectionBoundaryRole,
        point: RangeBoundaryPoint,
    ) {
        let Some(slot) = self.range_boundary_slot_mut(role) else {
            return;
        };
        let changed = slot.is_none_or(|old| !same_boundary_position(dom, old, point));
        *slot = Some(point);
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn range_boundary_slot_mut(
        &mut self,
        role: SelectionBoundaryRole,
    ) -> Option<&mut Option<RangeBoundaryPoint>> {
        match role {
            SelectionBoundaryRole::Anchor => Some(&mut self.anchor),
            SelectionBoundaryRole::Focus => Some(&mut self.focus),
            SelectionBoundaryRole::ComposedStart | SelectionBoundaryRole::ComposedEnd => None,
        }
    }
}

impl PageScriptHost {
    pub(crate) fn create_selection_record(&mut self) -> Option<SelectionRecordHandle> {
        self.selection_record_registry.create_record()
    }

    pub(crate) fn clear_selection_record(&mut self, handle: SelectionRecordHandle) {
        if self.selection_record_registry.clear_record(handle) {
            self.note_selection_paint_change();
        }
    }

    pub(crate) fn set_selection_record_owner_document(
        &mut self,
        handle: SelectionRecordHandle,
        owner_document: DomHandle,
    ) {
        self.selection_record_registry
            .set_owner_document(handle, owner_document);
    }

    pub(crate) fn selection_record_owner_document(
        &self,
        handle: SelectionRecordHandle,
    ) -> Option<DomHandle> {
        self.selection_record_registry.owner_document(handle)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn store_selection_record(
        &mut self,
        handle: SelectionRecordHandle,
        associated_range: Option<RangeRecordHandle>,
        anchor: (DomHandle, u32),
        focus: (DomHandle, u32),
        direction: &str,
        composed_start: (DomHandle, u32),
        composed_end: (DomHandle, u32),
    ) -> bool {
        let runtime = self.document_runtime;
        let dom_host = unsafe { &*runtime }.dom_host();
        // Selection methods and edits to their associated Range both store
        // the composed endpoints here. Only those endpoints affect paint.
        let track_paint = cfg!(feature = "devtools") && self.layout_policy().is_realtime();
        let previous_paint = track_paint
            .then(|| self.selection_paint_snapshot(handle))
            .flatten();
        let stored = self.selection_record_registry.store(
            dom_host,
            handle,
            associated_range,
            anchor,
            focus,
            direction,
            composed_start,
            composed_end,
        );
        if track_paint && stored && previous_paint != self.selection_paint_snapshot(handle) {
            self.note_selection_paint_change();
        }
        stored
    }

    fn selection_paint_snapshot(
        &self,
        handle: SelectionRecordHandle,
    ) -> Option<DocumentSelectionSnapshot> {
        self.selection_record_registry
            .records
            .get(&handle)?
            .paint_snapshot()
    }

    pub(crate) fn selection_record_has_range(&self, handle: SelectionRecordHandle) -> bool {
        self.selection_record_registry.has_range(handle)
    }

    pub(crate) fn selection_record_direction(
        &self,
        handle: SelectionRecordHandle,
    ) -> Option<&'static str> {
        if let Some(selection) = self.selection_record_text_control(handle) {
            // An undirected control range still has an anchor and a focus
            // in the document Selection.
            return Some(if selection.start == selection.end {
                "none"
            } else if selection.direction == "backward" {
                "backward"
            } else {
                "forward"
            });
        }
        self.selection_record_registry.direction(handle)
    }

    pub(crate) fn selection_record_type(&mut self, handle: SelectionRecordHandle) -> &'static str {
        if !self.selection_record_registry.has_range(handle) {
            "None"
        } else if let Some(selection) = self.selection_record_text_control(handle) {
            if selection.start == selection.end {
                "Caret"
            } else {
                "Range"
            }
        } else if self.selection_record_is_collapsed(handle)
            && !self.selection_record_spans_dom_roots(handle)
        {
            "Caret"
        } else {
            "Range"
        }
    }

    pub(crate) fn selection_record_boundary(
        &mut self,
        handle: SelectionRecordHandle,
        role: SelectionBoundaryRole,
    ) -> Option<SelectionBoundarySnapshot> {
        let runtime = self.document_runtime;
        let dom_host = unsafe { &*runtime }.dom_host();
        self.selection_record_registry
            .boundary(dom_host, handle, role)
    }

    pub(crate) fn selection_record_is_collapsed(&mut self, handle: SelectionRecordHandle) -> bool {
        let runtime = self.document_runtime;
        let dom_host = unsafe { &*runtime }.dom_host();
        self.selection_record_registry
            .is_collapsed(dom_host, handle)
    }

    pub(crate) fn selection_records_for_range(
        &self,
        range: RangeRecordHandle,
    ) -> Vec<SelectionRecordHandle> {
        self.selection_record_registry
            .records
            .iter()
            .filter_map(|(&handle, record)| {
                (record.associated_range == Some(range)).then_some(handle)
            })
            .collect()
    }

    // Mouse defaults must distinguish an untouched range from one that
    // script cleared or moved and then restored to the same endpoints.
    #[cfg(feature = "devtools")]
    pub(crate) fn mouse_selection_snapshot(
        &self,
        document: DomHandle,
    ) -> Option<(DocumentSelectionSnapshot, u64)> {
        let record = self.selection_record_registry.document_record(document)?;
        Some((record.paint_snapshot()?, record.revision))
    }

    pub(crate) fn document_selection_snapshot(
        &self,
        document: DomHandle,
    ) -> Option<DocumentSelectionSnapshot> {
        self.selection_record_registry.document_snapshot(document)
    }

    pub(crate) fn document_typing_link(&self, document: DomHandle) -> Option<DomHandle> {
        self.selection_record_registry
            .document_record(document)?
            .typing_link
    }

    pub(crate) fn set_document_typing_link(&mut self, document: DomHandle, link: DomHandle) {
        let registry = &mut self.selection_record_registry;
        if let Some(handle) = registry.document_record_handle(document) {
            registry.record_mut(handle).typing_link = Some(link);
        }
    }

    pub(crate) fn document_editing_style_overrides(
        &self,
        document: DomHandle,
    ) -> Option<EditingInlineStyleOverrides> {
        self.selection_record_registry
            .document_record(document)?
            .editing_style_overrides
            .clone()
    }

    pub(crate) fn set_document_editing_style_overrides(
        &mut self,
        document: DomHandle,
        overrides: EditingInlineStyleOverrides,
    ) {
        let registry = &mut self.selection_record_registry;
        if let Some(handle) = registry.document_record_handle(document) {
            registry.record_mut(handle).editing_style_overrides = Some(overrides);
        }
    }

    pub(crate) fn document_selection_is_backward(&self, document: DomHandle) -> bool {
        self.selection_record_registry
            .document_record(document)
            .is_some_and(|record| record.direction == SelectionDirection::Backward)
    }

    pub(crate) fn document_editing_selection(
        &self,
        document: DomHandle,
    ) -> Option<DocumentSelectionSnapshot> {
        let selection = self.document_selection_range(document)?;
        let dom = self.dom_host();
        let DocumentSelectionSnapshot { mut start, mut end } = selection;
        if start == end
            || !(dom.is_html_element_named(start.container, "html")
                || dom.is_html_element_named(end.container, "html"))
        {
            return Some(selection);
        }
        let Some(body) = dom.document_body_handle_for_document(document) else {
            return Some(selection);
        };
        let root = dom.parent_node(body)?;
        if (start.container != root && end.container != root)
            || dom.dom().contenteditable_editing_host(root) != Some(root)
        {
            return Some(selection);
        }
        // Selecting the editable document element includes the head and the
        // body nodes. Edit the contents of the body, keeping a partial text
        // boundary inside it and leaving the associated DOM Range untouched.
        let index = dom.child_index(root, body)? as u32;
        let before = start.container == root && start.offset <= index;
        let after = end.container == root && end.offset > index;
        if (!before && !dom.dom().contains(body, start.container))
            || (!after && !dom.dom().contains(body, end.container))
        {
            return Some(selection);
        }
        if dom.is_inert_in_document(body) {
            return None;
        }
        selection_text_style(&mut StyleObservation::new(self), body)?;
        if before {
            start = SelectionBoundarySnapshot {
                container: body,
                offset: 0,
            };
        }
        if after {
            end = SelectionBoundarySnapshot {
                container: body,
                offset: dom.child_handles(body).count() as u32,
            };
        }
        Some(DocumentSelectionSnapshot { start, end })
    }

    pub(crate) fn document_selection_range(
        &self,
        document: DomHandle,
    ) -> Option<DocumentSelectionSnapshot> {
        let dom = self.dom_host();
        let record = self.selection_record_registry.document_record(document)?;
        let start = record.composed_start?;
        let end = record.composed_end?;
        let root = dom.root_node_handle(start.container)?;
        if dom.root_node_handle(end.container) != Some(root) {
            return None;
        }
        let range = record.associated_range?;
        let mut range_start = self.range_record_boundary_point(range, RangeBoundarySide::Start)?;
        let mut range_end = self.range_record_boundary_point(range, RangeBoundarySide::End)?;
        if dom.root_node_handle(range_start.container()) != Some(root)
            || dom.root_node_handle(range_end.container()) != Some(root)
        {
            // Selection can project its associated Range out of a shadow tree.
            return Some(DocumentSelectionSnapshot { start, end });
        }

        // A focused host's composed selection can point at the host's start
        // while the editable caret in its associated Range is inside a child.
        Some(DocumentSelectionSnapshot {
            start: SelectionBoundarySnapshot {
                container: range_start.container(),
                offset: range_start.offset(dom)?,
            },
            end: SelectionBoundarySnapshot {
                container: range_end.container(),
                offset: range_end.offset(dom)?,
            },
        })
    }

    // Script can place either endpoint inside a select, including on the
    // element itself. Editing its contents would rewrite the option list.
    // Selecting the control as a unit leaves both endpoints in its parent.
    pub(crate) fn selection_has_select_boundary(&self, document: DomHandle) -> bool {
        let Some(selection) = self.document_editing_selection(document) else {
            return false;
        };
        let dom = self.dom_host();
        let in_select = |node| {
            std::iter::successors(Some(node), |&node| dom.parent_node(node)).any(|node| {
                dom.element(node).is_some_and(|element| {
                    element.is_html_select()
                        || element.is_html_option()
                        || element.is_html_element("optgroup")
                })
            })
        };
        let (start, end) = (selection.start.container, selection.end.container);
        in_select(start) || (start != end && in_select(end))
    }

    pub(crate) fn selection_record_spans_dom_roots(&self, handle: SelectionRecordHandle) -> bool {
        let Some(record) = self.selection_record_registry.records.get(&handle) else {
            return false;
        };
        let (Some(start), Some(end)) = (record.composed_start, record.composed_end) else {
            return false;
        };
        let dom = self.dom_host();
        dom.root_node_handle(start.container)
            .zip(dom.root_node_handle(end.container))
            .is_some_and(|(start, end)| start != end)
    }
}
