use super::DomHandle;

// A world may expose only a few subtrees of a large document. Allocate
// wrapper slots in small pages, only for the ranges visited by that world.
const PAGE_SIZE: usize = 32;
type Page<V> = [Option<V>; PAGE_SIZE];

#[derive(Debug)]
pub(super) struct NodeWrappers<V> {
    pages: Vec<Option<Box<Page<V>>>>,
}

impl<V> Default for NodeWrappers<V> {
    fn default() -> Self {
        Self { pages: Vec::new() }
    }
}

impl<V> NodeWrappers<V> {
    pub(super) fn get(&self, node: DomHandle) -> Option<&V> {
        let page = self.pages.get(node.index() / PAGE_SIZE)?.as_ref()?;
        page[node.index() % PAGE_SIZE].as_ref()
    }

    pub(super) fn insert(&mut self, node: DomHandle, value: V) {
        let index = node.index() / PAGE_SIZE;
        if index >= self.pages.len() {
            self.pages.resize_with(index + 1, || None);
        }
        let page = self.pages[index].get_or_insert_with(|| Box::new([const { None }; PAGE_SIZE]));
        page[node.index() % PAGE_SIZE] = Some(value);
    }

    #[cfg(test)]
    pub(super) fn values(&self) -> impl Iterator<Item = &V> {
        self.pages
            .iter()
            .flatten()
            .flat_map(|page| page.iter().flatten())
    }

    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.pages
            .iter_mut()
            .flatten()
            .flat_map(|page| page.iter_mut().flatten())
    }

    pub(super) fn retain(&mut self, keep: impl Fn(&V) -> bool) {
        for page in &mut self.pages {
            if let Some(slots) = page {
                for slot in slots.iter_mut() {
                    if slot.as_ref().is_some_and(|value| !keep(value)) {
                        *slot = None;
                    }
                }
                if slots.iter().all(Option::is_none) {
                    *page = None;
                }
            }
        }
        while self.pages.last().is_some_and(Option::is_none) {
            self.pages.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DomHandle, NodeWrappers, PAGE_SIZE};

    #[test]
    fn sparse_node_slots_are_reusable_and_empty_pages_retire() {
        let mut nodes = NodeWrappers::default();
        let high = DomHandle::new(400_000);
        let low = DomHandle::new(0);
        let adjacent = DomHandle::new(PAGE_SIZE - 1);
        nodes.insert(high, 1);
        nodes.insert(low, 2);
        nodes.insert(adjacent, 3);
        assert_eq!(nodes.pages.iter().flatten().count(), 2);
        assert_eq!(nodes.get(DomHandle::new(PAGE_SIZE)), None);
        assert_eq!(nodes.get(high), Some(&1));
        nodes.retain(|value| *value == 3);
        assert_eq!(nodes.pages.len(), 1);
        assert_eq!(nodes.get(high), None);
        assert_eq!(nodes.get(low), None);
        assert_eq!(nodes.get(adjacent), Some(&3));
        nodes.insert(adjacent, 4);
        assert_eq!(nodes.get(adjacent), Some(&4));
        nodes.retain(|_| false);
        assert!(nodes.pages.is_empty());
    }
}
