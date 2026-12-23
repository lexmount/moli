use super::*;
use crate::{
    DocumentLayoutServices, LayoutFlushReason, LayoutPassRequest, LayoutTextSelection,
    LayoutViewport, PaintColor, ResolvedLayoutElementStyles, SystemFontPolicy, build_layout_pass,
};

struct Paragraph {
    text: &'static str,
    selection: LayoutTextSelection,
}

impl LayoutSource for Paragraph {
    type NodeId = u8;
    type ChildIter<'a> = std::option::IntoIter<u8>;

    fn root(&self) -> u8 {
        0
    }

    fn flat_parent(&self, node: u8) -> Option<u8> {
        (node == 1).then_some(0)
    }

    fn flat_children(&self, node: u8) -> Self::ChildIter<'_> {
        (node == 0).then_some(1).into_iter()
    }

    fn node_kind(&self, node: u8) -> LayoutSourceKind {
        if node == 0 {
            LayoutSourceKind::Element
        } else {
            LayoutSourceKind::Text
        }
    }

    fn element_semantics(&self, node: u8) -> Option<LayoutElementSemantics> {
        (node == 0).then(|| {
            LayoutElementSemantics::new(
                LayoutNamespace::Html,
                "div",
                LayoutElementCategory::Generic,
                None,
            )
        })
    }

    fn text(&self, node: u8) -> Option<&str> {
        (node == 1).then_some(self.text)
    }

    fn text_selection(&self, node: u8) -> Option<LayoutTextSelection> {
        (node == 1).then_some(self.selection)
    }

    fn label(&self, node: u8) -> String {
        format!("paragraph-{node}")
    }
}

struct ParagraphStyle;

impl LayoutStyleResolver<u8> for ParagraphStyle {
    fn element_styles(
        &mut self,
        node: u8,
    ) -> Result<Option<ResolvedLayoutElementStyles>, LayoutError> {
        Ok((node == 0).then(|| {
            ResolvedLayoutElementStyles::from_primary(ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Block,
                taffy::Style::default(),
                PaintColor::TRANSPARENT,
            ))
        }))
    }

    fn refresh_element_styles(
        &mut self,
        _node: u8,
        _previous: &ResolvedLayoutStyle,
    ) -> Result<LayoutElementStyleUpdate, LayoutError> {
        Ok(LayoutElementStyleUpdate::Unchanged)
    }
}

#[test]
fn text_edit_preserves_shared_order_and_numeric_tree() {
    let before = Paragraph {
        text: "first paragraph",
        selection: LayoutTextSelection::new(0, 5),
    };
    let after = Paragraph {
        text: "longer paragraph after an edit",
        selection: LayoutTextSelection::new(7, 16),
    };
    let mut styles = ParagraphStyle;
    let mut services = DocumentLayoutServices::with_system_font_policy(SystemFontPolicy::Disabled);
    let request =
        LayoutPassRequest::new(LayoutViewport::new(320, 200, 1.0), LayoutFlushReason::Test)
            .with_retained_layout_world()
            .with_screen_paint(true);
    let mut pass = build_layout_pass(&before, &mut styles, &mut services, request).unwrap();
    let mut retained = pass.take_retained_layout().unwrap();
    retained.discard_paint();
    let world = &mut retained.world;
    let id = world.source_box(1).unwrap();
    let storage_revision = world.boxes.storage_revision();
    assert!(world.numeric_tree.is_some());

    let (_, _, reuse_numeric) = update_layout_world(
        &after,
        &mut styles,
        world,
        Some(&|node| match node {
            0 => Some(LayoutSourceUpdate::Descendants),
            1 => Some(LayoutSourceUpdate::Node),
            _ => None,
        }),
    )
    .unwrap()
    .unwrap();

    assert_eq!(world.source_box(1), Some(id));
    assert_eq!(world.boxes[id].text(), Some(after.text));
    assert_eq!(world.boxes[id].text_selection, Some(after.selection));
    assert_eq!(world.boxes.storage_revision(), storage_revision);
    assert!(matches!(reuse_numeric, DocumentLayoutMode::Retained { .. }));
    assert!(world.numeric_tree.is_some());
    world.validate_invariants().unwrap();
}

struct ContentsSource {
    children: Vec<Vec<u8>>,
    reads: std::cell::RefCell<Vec<u8>>,
}

impl ContentsSource {
    fn nested() -> Self {
        Self {
            children: vec![
                vec![1, 6],
                vec![2],
                vec![3, 4],
                vec![5],
                vec![],
                vec![],
                vec![],
            ],
            reads: Default::default(),
        }
    }

    fn read(&self, node: u8) {
        self.reads.borrow_mut().push(node);
    }
}

impl LayoutSource for ContentsSource {
    type NodeId = u8;
    type ChildIter<'a> = std::iter::Copied<std::slice::Iter<'a, u8>>;

    fn root(&self) -> u8 {
        0
    }

    fn flat_parent(&self, node: u8) -> Option<u8> {
        self.read(node);
        self.children
            .iter()
            .position(|children| children.contains(&node))
            .map(|parent| parent as u8)
    }

    fn flat_children(&self, node: u8) -> Self::ChildIter<'_> {
        self.read(node);
        self.children[usize::from(node)].iter().copied()
    }

    fn node_kind(&self, node: u8) -> LayoutSourceKind {
        self.read(node);
        LayoutSourceKind::Element
    }

    fn element_semantics(&self, node: u8) -> Option<LayoutElementSemantics> {
        self.read(node);
        Some(LayoutElementSemantics::new(
            LayoutNamespace::Html,
            "div",
            LayoutElementCategory::Generic,
            None,
        ))
    }

    fn text(&self, node: u8) -> Option<&str> {
        self.read(node);
        None
    }

    fn label(&self, node: u8) -> String {
        self.read(node);
        format!("node-{node}")
    }
}

#[derive(Default)]
struct ContentsStyles {
    hide_edit: bool,
    reads: Vec<u8>,
}

impl ContentsStyles {
    fn display(&self, node: u8) -> LayoutDisplay {
        match node {
            2 | 3 => LayoutDisplay::Contents,
            6 if self.hide_edit => LayoutDisplay::None,
            _ => LayoutDisplay::Block,
        }
    }
}

impl LayoutStyleResolver<u8> for ContentsStyles {
    fn element_styles(
        &mut self,
        node: u8,
    ) -> Result<Option<ResolvedLayoutElementStyles>, LayoutError> {
        self.reads.push(node);
        Ok(Some(ResolvedLayoutElementStyles::from_primary(
            ResolvedLayoutStyle::synthetic(
                self.display(node),
                taffy::Style::default(),
                PaintColor::TRANSPARENT,
            ),
        )))
    }

    fn refresh_element_styles(
        &mut self,
        node: u8,
        previous: &ResolvedLayoutStyle,
    ) -> Result<LayoutElementStyleUpdate, LayoutError> {
        if previous.display() == self.display(node) {
            self.reads.push(node);
            return Ok(LayoutElementStyleUpdate::Unchanged);
        }
        self.element_styles(node)
            .map(LayoutElementStyleUpdate::Resolved)
    }
}

#[test]
fn clean_principal_branch_keeps_nested_contents_without_source_or_style_reads() {
    let source = ContentsSource::nested();
    let mut styles = ContentsStyles::default();
    let mut world = build_layout_world(&source, &mut styles).unwrap();
    let leaf = world.source_box(5).unwrap();
    let sibling = world.source_box(4).unwrap();

    source.reads.borrow_mut().clear();
    styles.reads.clear();
    styles.hide_edit = true;
    let (_, pruned, _) = update_layout_world(
        &source,
        &mut styles,
        &mut world,
        Some(&|node| match node {
            0 => Some(LayoutSourceUpdate::Descendants),
            6 => Some(LayoutSourceUpdate::Node),
            _ => None,
        }),
    )
    .unwrap()
    .unwrap();

    assert_eq!(pruned, 3);
    assert!(
        source
            .reads
            .borrow()
            .iter()
            .all(|node| !matches!(node, 2..=5))
    );
    assert_eq!(styles.reads, [0, 6]);
    assert_eq!(world.source_box(5), Some(leaf));
    assert_eq!(world.source_box(6), None);
    assert_eq!(world.display_contents_mapping[&2], [leaf, sibling]);
    assert_eq!(world.display_contents_mapping[&3], [leaf]);
    world.validate_invariants().unwrap();
}

#[test]
fn unwrapping_retires_contents_mappings_even_when_the_child_boxes_survive() {
    let mut source = ContentsSource::nested();
    let mut styles = ContentsStyles::default();
    let mut world = build_layout_world(&source, &mut styles).unwrap();
    let leaf = world.source_box(5).unwrap();
    let sibling = world.source_box(4).unwrap();

    source.children[1] = vec![5, 4];
    source.children[2].clear();
    source.children[3].clear();
    update_layout_world(
        &source,
        &mut styles,
        &mut world,
        Some(&|node| match node {
            0 => Some(LayoutSourceUpdate::Descendants),
            // The stream changed. The surviving children have equal inputs
            // and still belong to the same structural box.
            1 => Some(LayoutSourceUpdate::Node),
            _ => None,
        }),
    )
    .unwrap()
    .unwrap();
    assert_eq!(world.source_box(5), Some(leaf));
    assert_eq!(world.source_box(4), Some(sibling));
    assert!(world.display_contents_mapping.is_empty());

    // The wrapper now participates as contents even though the retained index
    // contains neither a previous principal box nor a contents mapping for it.
    source.children[1] = vec![2];
    source.children[2] = vec![4, 5];
    update_layout_world(&source, &mut styles, &mut world, None)
        .unwrap()
        .unwrap();
    assert_eq!(world.source_box(5), Some(leaf));
    assert_eq!(world.source_box(4), Some(sibling));
    assert_eq!(world.display_contents_mapping[&2], [sibling, leaf]);
    world.validate_invariants().unwrap();
}
