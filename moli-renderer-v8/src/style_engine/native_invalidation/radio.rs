use super::{
    DomHandle, DomHost, ElementState, IndexSet, PendingNativeInvalidation, StyleMutationEffect,
};
use crate::dom::forms::InputType;

type Group<'a> = (DomHandle, Option<DomHandle>, &'a str);

/// An unchecked radio can change its own state by moving between groups.
/// A checked one can also change :indeterminate on every member it leaves
/// behind or joins, including controls outside the edited subtree.
#[derive(Default)]
struct RadioChanges<'a> {
    radios: IndexSet<DomHandle>,
    groups: IndexSet<Group<'a>>,
    form_ids: IndexSet<&'a str>,
}

impl<'a> RadioChanges<'a> {
    fn attribute(
        &mut self,
        host: &'a DomHost,
        handle: DomHandle,
        name: &str,
        old: Option<&'a str>,
        new: Option<&'a str>,
    ) {
        if name == "id" {
            self.form_ids
                .extend(old.into_iter().chain(new).filter(|id| !id.is_empty()));
            return;
        }
        if !matches!(name, "name" | "form" | "type") {
            return;
        }
        let Some(input) = host.element(handle).filter(|e| e.is_html_input()) else {
            return;
        };
        let radio = input.input_type() == InputType::Radio;
        let was_radio = name == "type" && old.is_some_and(|ty| ty.eq_ignore_ascii_case("radio"));
        if !radio && !was_radio {
            return;
        }
        if radio {
            self.radios.insert(handle);
        }
        if !input.checked() && !was_radio {
            return;
        }
        self.groups.extend(host.radio_group_key(handle));
        let old_name = if name == "name" {
            old
        } else {
            input.attribute_ns("", "name")
        };
        if let Some(key) = old_name.filter(|s| !s.is_empty())
            && let Some(root) = host.root_node_handle(handle)
        {
            let owner = if name == "form" {
                host.parent_node(handle)
                    .and_then(|parent| host.form_owner_at(parent, old))
            } else {
                host.form_control_owner(handle)
            };
            self.groups.insert((root, owner, key));
        }
    }

    fn subtree(&mut self, host: &'a DomHost, parent: DomHandle, root: DomHandle, added: bool) {
        for node in host.shadow_including_subtree(root) {
            let Some(element) = host.element(node) else {
                continue;
            };
            self.form_ids.extend(element.id());
            if !element.is_html_input()
                || element.input_type() != InputType::Radio
                || !element.checked()
            {
                continue;
            }
            if added {
                self.groups.extend(host.radio_group_key(node));
            } else if let Some(name) = element.attribute_ns("", "name").filter(|s| !s.is_empty())
                && let Some(tree) = host.root_node_handle(parent)
            {
                self.groups.insert((
                    tree,
                    host.form_owner_at(parent, element.attribute_ns("", "form")),
                    name,
                ));
            }
        }
    }

    fn affected(mut self, host: &'a DomHost, document: DomHandle) -> IndexSet<DomHandle> {
        if self.groups.is_empty() && self.form_ids.is_empty() {
            return self.radios;
        }
        let inputs =
            host.html_elements_by_local_name_in_shadow_including_subtree(document, "input");
        // Resolving a form ID can move an external radio between owners.
        // The old owner may already have left the tree.
        let mut reassociated = IndexSet::new();
        if !self.form_ids.is_empty() {
            for &radio in &inputs {
                if let Some(input) = host.element(radio)
                    && input.input_type() == InputType::Radio
                    && let Some(id) = input.attribute_ns("", "form")
                    && self.form_ids.contains(id)
                {
                    self.radios.insert(radio);
                    if input.checked()
                        && let Some((tree, _, name)) = host.radio_group_key(radio)
                    {
                        reassociated.insert((tree, name));
                    }
                }
            }
        }
        if !self.groups.is_empty() || !reassociated.is_empty() {
            for radio in inputs {
                if let Some(key) = host.radio_group_key(radio)
                    && (self.groups.contains(&key) || reassociated.contains(&(key.0, key.2)))
                {
                    self.radios.insert(radio);
                }
            }
        }
        self.radios
    }
}

impl PendingNativeInvalidation {
    pub(super) fn record_radio_mutations(
        &mut self,
        host: &DomHost,
        document: DomHandle,
        effects: &[StyleMutationEffect],
    ) {
        let mut changes = RadioChanges::default();
        for effect in effects {
            match effect {
                StyleMutationEffect::Attribute {
                    element,
                    namespace: None,
                    name,
                    old_value,
                    new_value,
                } if old_value != new_value => {
                    changes.attribute(
                        host,
                        *element,
                        name,
                        old_value.as_deref(),
                        new_value.as_deref(),
                    );
                }
                StyleMutationEffect::ChildList {
                    parent,
                    removed_nodes,
                    added_nodes,
                    ..
                } => {
                    for &root in removed_nodes {
                        changes.subtree(host, *parent, root, false);
                    }
                    for &root in added_nodes {
                        changes.subtree(host, *parent, root, true);
                    }
                }
                _ => {}
            }
        }
        for radio in changes.affected(host, document) {
            self.record_state_without_snapshot(host, radio, ElementState::INDETERMINATE);
        }
    }
}
