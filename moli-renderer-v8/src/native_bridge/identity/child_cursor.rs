use super::DomHandle;
use crate::dom::native::NativeDom;

/// A child collection only keeps a position and a count for the current DOM
/// query version. Both fit in u32 because native node IDs are u32.
#[derive(Clone, Debug)]
pub(super) struct ChildCursor {
    root: DomHandle,
    elements_only: bool,
    position: Option<(u32, DomHandle)>,
    length: Option<u32>,
}

impl ChildCursor {
    pub(super) fn new(root: DomHandle, elements_only: bool) -> Self {
        Self {
            root,
            elements_only,
            position: None,
            length: None,
        }
    }

    pub(super) fn resume(&mut self, index: u32, node: Option<DomHandle>) {
        self.position = node.map(|node| (index, node));
    }

    pub(super) fn len(&mut self, dom: &NativeDom) -> usize {
        if let Some(length) = self.length {
            return length as usize;
        }
        let length = dom
            .node_ref(self.root)
            .into_iter()
            .flat_map(|root| root.children())
            .filter(|node| !self.elements_only || node.is_element())
            .count();
        self.length = Some(length as u32);
        length
    }

    pub(super) fn item(&mut self, dom: &NativeDom, index: u32) -> Option<DomHandle> {
        if self.length.is_some_and(|len| index >= len) {
            return None;
        }
        if let Some((at, node)) = self.position
            && at == index
        {
            return Some(node);
        }

        // Start at the nearest known position. Don't count just to use the tail.
        let distance = self.position.map_or(u32::MAX, |(at, _)| at.abs_diff(index));
        let (mut at, mut current, backwards) = match (self.length, self.position) {
            (Some(len), _) if len - 1 - index < distance.min(index) => {
                (len - 1, dom.node_ref(self.root)?.last_child(), true)
            }
            (_, Some((at, node))) if distance <= index => (at, dom.node_ref(node), at > index),
            _ => (0, dom.node_ref(self.root)?.first_child(), false),
        };
        while let Some(node) = current {
            if !self.elements_only || node.is_element() {
                if at == index {
                    let handle = node.id();
                    self.position = Some((at, handle));
                    return Some(handle);
                }
                at = if backwards { at - 1 } else { at + 1 };
            }
            current = if backwards {
                node.previous_sibling()
            } else {
                node.next_sibling()
            };
        }
        // Only a forward search can miss, and it has just counted the list.
        debug_assert!(!backwards);
        self.length = Some(at);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::native::DomHost;

    #[test]
    fn child_cursor_counts_on_miss_and_keeps_its_position_on_length_reads() {
        let mut dom = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://children.test/").unwrap(),
        ));
        let root = dom.create_element("div");
        for _ in 0..8 {
            let comment = dom.create_comment("gap");
            let element = dom.create_element("i");
            assert!(dom.append_child(root, comment));
            assert!(dom.append_child(root, element));
        }
        let tail = dom.create_text_node("tail");
        assert!(dom.append_child(root, tail));

        for elements_only in [false, true] {
            let mut cursor = ChildCursor::new(root, elements_only);
            let expected: Vec<_> = dom
                .child_handles(root)
                .filter(|&id| !elements_only || dom.element(id).is_some())
                .collect();
            assert_eq!(cursor.item(&dom, 2), Some(expected[2]));
            assert_eq!(cursor.length, None);
            assert_eq!(cursor.item(&dom, u32::MAX), None);
            assert_eq!(cursor.length, Some(expected.len() as u32));

            for index in (0..expected.len()).rev().chain(0..expected.len()) {
                assert_eq!(cursor.item(&dom, index as u32), Some(expected[index]));
                assert_eq!(cursor.len(&dom), expected.len());
                assert_eq!(cursor.position, Some((index as u32, expected[index])));
            }
        }
    }
}
