use super::range_records::RangeRecordRegistry;
use super::*;
use crate::context_bootstrap::EditingInlineStyleOverrides;
use crate::dom::native::{DomHost, NodeType};
use crate::range_boundary::{RangeBoundaryPoint, point_order_in_dom};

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DocumentSelectionSnapshot {
    pub(crate) start: SelectionBoundarySnapshot,
    pub(crate) end: SelectionBoundarySnapshot,
    // Mouse defaults must distinguish an untouched range from one that
    // script cleared or moved and then restored to the same endpoints.
    revision: u64,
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
}

struct SelectionRecord {
    owner_document: Option<DomHandle>,
    revision: u64,
    associated_range: Option<RangeRecordHandle>,
    anchor: Option<RangeBoundaryPoint>,
    focus: Option<RangeBoundaryPoint>,
    direction: SelectionDirection,
    composed_start: Option<RangeBoundaryPoint>,
    composed_end: Option<RangeBoundaryPoint>,
    editing_style_overrides: Option<EditingInlineStyleOverrides>,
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

impl SelectionRecordRegistry {
    pub(super) fn linked_range_boundaries(
        &self,
        dom: &DomHost,
        ranges: &RangeRecordRegistry,
        include_composed: bool,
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
                (SelectionBoundaryRole::ComposedStart, record.composed_start),
                (SelectionBoundaryRole::ComposedEnd, record.composed_end),
            ] {
                if !include_composed
                    && matches!(
                        role,
                        SelectionBoundaryRole::ComposedStart | SelectionBoundaryRole::ComposedEnd
                    )
                {
                    continue;
                }
                let Some(point) = point else { continue };
                let side = if start.is_some_and(|start| same_boundary_position(dom, point, start)) {
                    RangeBoundarySide::Start
                } else if end.is_some_and(|end| same_boundary_position(dom, point, end)) {
                    RangeBoundarySide::End
                } else {
                    // Focus and cross-tree selections may retain separate
                    // composed boundaries. Do not overwrite their projection.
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
        for record in self.records.values_mut() {
            if let (Some(anchor), Some(focus)) = (record.anchor, record.focus)
                && same_boundary_position(dom, anchor, focus)
            {
                record.direction = SelectionDirection::None;
            }
        }
    }

    pub(super) fn new() -> Self {
        Self {
            next_id: 1,
            records: HashMap::new(),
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
            RangeBoundaryPoint::new(dom_host, composed_start.0, composed_start.1)
        else {
            return false;
        };
        let Some(composed_end) = RangeBoundaryPoint::new(dom_host, composed_end.0, composed_end.1)
        else {
            return false;
        };
        let record = self.record_mut(handle);
        if record.associated_range != associated_range
            || record.composed_start != Some(composed_start)
            || record.composed_end != Some(composed_end)
        {
            record.editing_style_overrides = None;
        }
        record.associated_range = associated_range;
        record.set_boundary(dom_host, SelectionBoundaryRole::Anchor, anchor);
        record.set_boundary(dom_host, SelectionBoundaryRole::Focus, focus);
        record.direction = SelectionDirection::from_str(direction);
        record.set_boundary(
            dom_host,
            SelectionBoundaryRole::ComposedStart,
            composed_start,
        );
        record.set_boundary(dom_host, SelectionBoundaryRole::ComposedEnd, composed_end);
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
        let boundary = self.records.get_mut(&handle)?.boundary_mut(role)?;
        Some(SelectionBoundarySnapshot {
            container: boundary.container(),
            offset: boundary.offset(dom_host)?,
        })
    }

    fn set_boundary(
        &mut self,
        dom_host: &crate::dom::native::DomHost,
        handle: SelectionRecordHandle,
        role: SelectionBoundaryRole,
        container: DomHandle,
        offset: u32,
    ) -> bool {
        let Some(point) = RangeBoundaryPoint::new(dom_host, container, offset) else {
            return false;
        };
        self.record_mut(handle).set_boundary(dom_host, role, point);
        true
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

    fn document_snapshot(
        &self,
        dom_host: &crate::dom::native::DomHost,
        document: DomHandle,
    ) -> Option<DocumentSelectionSnapshot> {
        self.records
            .iter()
            .filter(|(_, record)| record.owner_document == Some(document) && record.has_range())
            .min_by_key(|(handle, _)| handle.raw())?
            .1
            .snapshot(dom_host)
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
        }
    }

    fn has_range(&self) -> bool {
        self.associated_range.is_some()
            && self.anchor.is_some()
            && self.focus.is_some()
            && self.composed_start.is_some()
            && self.composed_end.is_some()
    }

    fn snapshot(&self, dom: &DomHost) -> Option<DocumentSelectionSnapshot> {
        if self.owner_document.is_none() || !self.has_range() {
            return None;
        }
        let mut start = self.composed_start?;
        let mut end = self.composed_end?;
        Some(DocumentSelectionSnapshot {
            revision: self.revision,
            start: SelectionBoundarySnapshot {
                container: start.container(),
                offset: start.offset(dom)?,
            },
            end: SelectionBoundarySnapshot {
                container: end.container(),
                offset: end.offset(dom)?,
            },
        })
    }

    fn boundary_mut(&mut self, role: SelectionBoundaryRole) -> Option<&mut RangeBoundaryPoint> {
        self.boundary_slot_mut(role).as_mut()
    }

    fn set_boundary(
        &mut self,
        dom: &DomHost,
        role: SelectionBoundaryRole,
        point: RangeBoundaryPoint,
    ) {
        let slot = self.boundary_slot_mut(role);
        let changed = slot.is_none_or(|old| !same_boundary_position(dom, old, point));
        *slot = Some(point);
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn boundary_slot_mut(
        &mut self,
        role: SelectionBoundaryRole,
    ) -> &mut Option<RangeBoundaryPoint> {
        match role {
            SelectionBoundaryRole::Anchor => &mut self.anchor,
            SelectionBoundaryRole::Focus => &mut self.focus,
            SelectionBoundaryRole::ComposedStart => &mut self.composed_start,
            SelectionBoundaryRole::ComposedEnd => &mut self.composed_end,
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
    ) -> Option<(SelectionBoundarySnapshot, SelectionBoundarySnapshot)> {
        let selection = self
            .selection_record_registry
            .records
            .get(&handle)?
            .snapshot(self.dom_host())?;
        Some((selection.start, selection.end))
    }

    pub(crate) fn selection_record_has_range(&self, handle: SelectionRecordHandle) -> bool {
        self.selection_record_registry.has_range(handle)
    }

    pub(crate) fn selection_record_direction(
        &self,
        handle: SelectionRecordHandle,
    ) -> Option<&'static str> {
        self.selection_record_registry.direction(handle)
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

    pub(crate) fn set_selection_record_boundary(
        &mut self,
        handle: SelectionRecordHandle,
        role: SelectionBoundaryRole,
        container: DomHandle,
        offset: u32,
    ) -> bool {
        let runtime = self.document_runtime;
        let dom_host = unsafe { &*runtime }.dom_host();
        self.selection_record_registry
            .set_boundary(dom_host, handle, role, container, offset)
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

    pub(crate) fn document_selection_snapshot(
        &self,
        document: DomHandle,
    ) -> Option<DocumentSelectionSnapshot> {
        self.selection_record_registry
            .document_snapshot(self.dom_host(), document)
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
        let dom = self.dom_host();
        let record = self.selection_record_registry.document_record(document)?;
        let DocumentSelectionSnapshot {
            revision,
            start,
            end,
        } = record.snapshot(dom)?;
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
            return Some(DocumentSelectionSnapshot {
                revision,
                start,
                end,
            });
        }

        // A focused host's composed selection can point at the host's start
        // while the editable caret in its associated Range is inside a child.
        Some(DocumentSelectionSnapshot {
            revision,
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

    pub(crate) fn selection_record_spans_dom_roots(&self, handle: SelectionRecordHandle) -> bool {
        let Some(record) = self.selection_record_registry.records.get(&handle) else {
            return false;
        };
        let (Some(start), Some(end)) = (record.composed_start, record.composed_end) else {
            return false;
        };
        let dom = self.dom_host();
        dom.root_node_handle(start.container())
            .zip(dom.root_node_handle(end.container()))
            .is_some_and(|(start, end)| start != end)
    }
}
