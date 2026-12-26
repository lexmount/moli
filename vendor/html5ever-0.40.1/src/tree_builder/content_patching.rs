use super::tag_sets::{mathml_text_integration_point, svg_html_integration_point};
use super::{InsertionMode, InsertionPoint, TreeBuilder, TreeSink};
use crate::tokenizer::Tag;
use crate::{ExpandedName, Namespace, QualName};
use markup5ever::interface::tree_builder::{create_element_with_flags, AppendNode};
use markup5ever::{expanded_name, local_name, ns};

/// Resolve the parser context for a patch before committing any DOM changes.
/// https://html.spec.whatwg.org/multipage/scripting.html#prepare-content-patching
pub fn content_patch_namespace(target: ExpandedName<'_>) -> Option<Namespace> {
    if mathml_text_integration_point(target) || target == expanded_name!(mathml "annotation-xml") {
        return None;
    }
    if svg_html_integration_point(target) {
        return Some(ns!(html));
    }
    Some(match *target.ns {
        ns!(svg) | ns!(mathml) => target.ns.clone(),
        _ => ns!(html),
    })
}

/// The content namespace stays fixed when a template switches insertion modes.
pub(super) struct TemplateMode {
    pub(super) mode: InsertionMode,
    pub(super) namespace: Namespace,
}

impl TemplateMode {
    pub(super) fn new(namespace: Namespace) -> Self {
        let mode = if namespace == ns!(html) {
            InsertionMode::InTemplate
        } else {
            InsertionMode::InBody
        };
        Self { mode, namespace }
    }
}

/// Optional DOM operations for the HTML parser's <template for> handling.
/// The sink owns patch state for each template until the template is popped.
pub struct ContentPatching<Handle, Sink> {
    /// The current parent of a DOM node, if any.
    pub parent_node: fn(&Sink, node: &Handle) -> Option<Handle>,
    /// Whether a DOM node found through parent lookup is an HTML template.
    pub is_html_template: fn(&Sink, node: &Handle) -> bool,
    /// Find the first matching range and prepare the template's insertion
    /// target. Return its content namespace, or None to insert an ordinary template.
    pub prepare: fn(
        &Sink,
        template: &Handle,
        scope: &Handle,
        scope_is_open: bool,
        marker_name: &str,
        fragment_context: Option<&Handle>,
    ) -> Option<Namespace>,
    /// The active patch's destination and current reference child, if any.
    pub insertion_location: fn(&Sink, template: &Handle) -> Option<(Handle, Option<Handle>)>,
    /// Remove the active patch's markers when its template is closed.
    pub finish: fn(&Sink, template: &Handle),
}

impl<Handle: Clone, Sink: TreeSink<Handle = Handle>> TreeBuilder<Handle, Sink> {
    /// Enable parser-time template patching using this sink's DOM operations.
    pub fn with_content_patching(mut self, hooks: ContentPatching<Handle, Sink>) -> Self {
        self.content_patching = Some(hooks);
        self
    }

    pub(super) fn sibling_still_under_parent(&self, sibling: &Handle, parent: &Handle) -> bool {
        self.content_patching
            .as_ref()
            .and_then(|hooks| (hooks.parent_node)(&self.sink, sibling))
            .is_some_and(|actual| self.sink.same_node(&actual, parent))
    }

    pub(super) fn template_insertion_point(&self, template: &Handle) -> InsertionPoint<Handle> {
        if let Some((parent, reference)) = self
            .content_patching
            .as_ref()
            .and_then(|hooks| (hooks.insertion_location)(&self.sink, template))
        {
            match reference {
                Some(sibling) => InsertionPoint::BeforeSibling { parent, sibling },
                None => InsertionPoint::LastChild(parent),
            }
        } else {
            InsertionPoint::LastChild(self.sink.get_template_contents(template))
        }
    }

    pub(super) fn insert_template(&self, tag: Tag) -> Namespace {
        let location = self.appropriate_place_for_insertion(None);
        let shadow = self
            .declarative_shadow_host(&tag, &location)
            .map(|host| (host, tag.attrs.clone()));
        // Capture the insertion point before creating the template can run script.
        let patch = self.content_patching.as_ref().and_then(|hooks| {
            let name = tag.attrs.iter().find_map(|attribute| {
                (attribute.name.expanded() == expanded_name!("", "for")
                    && !attribute.value.is_empty())
                .then(|| attribute.value.clone())
            })?;
            let (scope, reference) = match &location {
                InsertionPoint::LastChild(scope) => (scope.clone(), None),
                InsertionPoint::BeforeSibling { parent, sibling } => {
                    (parent.clone(), Some(sibling.clone()))
                }
                InsertionPoint::TableFosterParenting {
                    element,
                    prev_element,
                } => match (hooks.parent_node)(&self.sink, element) {
                    Some(parent) => (parent, Some(element.clone())),
                    None => (prev_element.clone(), None),
                },
            };
            Some((hooks, name, scope, reference))
        });

        self.prepare_element_insertion(&location);
        let template = create_element_with_flags(
            &self.sink,
            QualName::new(None, ns!(html), tag.name),
            tag.attrs,
            tag.had_duplicate_attributes,
        );
        self.push(&template);

        // Only an attached shadow root takes precedence over a content patch.
        // Reuse this template on failure so its constructor runs just once.
        // https://github.com/whatwg/html/issues/13075
        if shadow.is_some_and(|(host, attrs)| {
            self.sink
                .attach_declarative_shadow(&host, &template, &attrs)
        }) {
            return ns!(html);
        }
        if let Some((hooks, name, scope, reference)) = patch {
            if reference
                .as_ref()
                .is_some_and(|child| !self.sibling_still_under_parent(child, &scope))
            {
                return ns!(html);
            }
            let scope_is_open = self
                .open_elems
                .borrow()
                .iter()
                .any(|open| self.sink.same_node(open, &scope));
            let context = self.context_elem.borrow().clone();
            if let Some(namespace) = (hooks.prepare)(
                &self.sink,
                &template,
                &scope,
                scope_is_open,
                &name,
                context.as_ref(),
            ) {
                return namespace;
            }
        }
        self.insert_at(location, AppendNode(template));
        ns!(html)
    }

    pub(super) fn finish_content_patch(&self) {
        if let Some(hooks) = &self.content_patching {
            let template = self
                .open_elems
                .borrow()
                .iter()
                .rev()
                .find(|element| self.html_elem_named(element, local_name!("template")))
                .cloned();
            if let Some(template) = template {
                (hooks.finish)(&self.sink, &template);
            }
        }
    }
}
