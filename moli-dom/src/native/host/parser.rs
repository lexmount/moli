use super::super::Document;
use super::*;
use crate::native::oilpan::FragmentCursor;
use crate::native::{Attribute, DomWriteStamp, NodeFlags, NodeRef, ParsedFragmentChildren, Text};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ParserFragmentContent {
    Flow,
    Phrasing,
    List,
    Void,
}

// Both the source and its context must use ordinary HTML insertion rules.
// A list resets list-item scope. Phrasing containers cannot open blocks that
// would implicitly close a paragraph or disrupt an active formatting element.
impl ParserFragmentContent {
    /// Source tokens fold ASCII case. A DOM context's local name must still
    /// match exactly, so context validation continues to use `for_tag`.
    #[inline]
    pub fn for_start_tag<'a>(name: &'a str, scratch: &'a mut [u8; 16]) -> Option<(&'a str, Self)> {
        let (lower, content, _) = Self::start(name, scratch)?;
        Some((lower, content))
    }

    #[inline]
    fn start<'a>(
        name: &'a str,
        scratch: &'a mut [u8; 16],
    ) -> Option<(&'a str, Self, html5ever::LocalName)> {
        if let Some((content, atom)) = Self::classify(name) {
            return Some((name, content, atom));
        }
        // All supported names fit in this buffer. Longer or non-ASCII
        // spellings are left to the ordinary tokenizer.
        let folded = scratch.get_mut(..name.len())?;
        folded.copy_from_slice(name.as_bytes());
        folded.make_ascii_lowercase();
        let lower = std::str::from_utf8(folded).ok()?;
        let (content, atom) = Self::classify(lower)?;
        Some((lower, content, atom))
    }

    pub fn for_tag(name: &str) -> Option<Self> {
        Self::classify(name).map(|(content, _)| content)
    }
}

/// Classify a literal once and use its static HTML atom when building
/// the element. Keep validation and construction on the same allowlist.
macro_rules! fragment_tags {
    ($($kind:ident => [$($tag:tt),+ $(,)?]),+ $(,)?) => {
        impl ParserFragmentContent {
            #[inline]
            fn classify(name: &str) -> Option<(Self, html5ever::LocalName)> {
                match name {
                    $($($tag => Some((Self::$kind, html5ever::local_name!($tag))),)+)+
                    _ => None,
                }
            }

            #[cfg(test)]
            pub(in crate::native) const TAGS: &[&str] = &[$($($tag,)+)+];
        }
    }
}

fragment_tags! {
    Flow => [
        "address", "article", "aside", "blockquote", "div", "figcaption", "figure",
        "footer", "header", "li", "main", "nav", "section",
    ],
    List => ["ol", "ul"],
    Phrasing => [
        "abbr", "b", "bdi", "bdo", "cite", "code", "data", "dfn", "em", "i", "kbd",
        "label", "mark", "output", "q", "s", "samp", "small", "span", "strong", "sub",
        "sup", "time", "u", "var", "p", "h1", "h2", "h3", "h4", "h5", "h6",
    ],
    Void => ["br", "wbr", "hr"],
}

/// The last directly parsed, connected subtree. Keep no heap references.
/// The proof expires on writes and does not transfer to snapshots.
#[derive(Debug, Clone, Copy)]
pub(super) struct InitialChildren {
    stamp: DomWriteStamp,
    parent: DomHandle,
    first: DomHandle,
    count: u32,
}

impl DomHost {
    pub(super) fn initial_child_range(&self, parent: DomHandle) -> Option<std::ops::Range<usize>> {
        let parsed = self.initial_children?;
        if parsed.parent != parent || !parsed.stamp.is_current(self) {
            return None;
        }
        let start = parsed.first.index();
        Some(start..start + parsed.count as usize)
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn initial_child_count_for_test(&self, parent: DomHandle) -> Option<usize> {
        self.initial_child_range(parent).map(|range| range.len())
    }
}

/// A single synchronous build into a validated empty container. Only this
/// builder can modify the tree until it drops. The open element chain
/// itself serves as the parser stack in both storage implementations.
pub struct ParserFragment<'a> {
    host: &'a mut DomHost,
    document: DomHandle,
    connected: bool,
    cursor: InsertionPoint<'a>,
    children: &'a mut ParsedFragmentChildren,
}

enum InsertionPoint<'a> {
    Local(DomHandle),
    Traced {
        cursor: &'a mut dyn FragmentCursor,
        root: DomHandle,
        first: usize,
    },
}

impl ParserFragment<'_> {
    pub fn build(
        host: &mut DomHost,
        root: DomHandle,
        document: DomHandle,
        build: impl FnOnce(&mut ParserFragment<'_>),
    ) -> bool {
        if Self::validate(host, root, document).is_none() {
            return false;
        }
        let mut children = ParsedFragmentChildren::default();
        if let Some(owner) = host.dom.edit_owner() {
            let first = host.dom.len();
            let mut build = Some(build);
            owner.build_fragment(root, &mut |cursor| {
                let build = build.take().expect("single fragment construction");
                build(&mut ParserFragment {
                    host,
                    document,
                    connected: false,
                    cursor: InsertionPoint::Traced {
                        cursor,
                        root,
                        first,
                    },
                    children: &mut children,
                });
            });
            debug_assert!(build.is_none());
        } else {
            build(&mut ParserFragment {
                host,
                document,
                connected: false,
                cursor: InsertionPoint::Local(root),
                children: &mut children,
            });
        }
        if children.node_count != 0 {
            host.dom.finish_parser_fragment(root, children);
        }
        true
    }

    /// Build the initial children of an empty HTML element. The parser
    /// validates the entire attribute-free input first. Connected elements
    /// publish the inserted roots for style and layout in document order.
    /// A rejected precondition leaves the parent untouched.
    pub fn build_initial_contents(
        host: &mut DomHost,
        root: DomHandle,
        build: impl FnOnce(&mut ParserFragment<'_>),
    ) -> Option<DomMutationEffects> {
        let document = host.document_handle();
        if host.mutation_records_enabled() || host.has_shadow_roots() {
            return None;
        }
        let cursor = host.dom.node_ref(root)?;
        let node = cursor.value();
        let element = node.as_element()?;
        let connected = node.is_connected();
        if node.owner_document() != Some(document)
            || node.flags().in_document_tree() != connected
            || cursor.first_child().is_some()
            || element.custom_element_is_name().is_some()
            || (!connected
                && (cursor.parent().is_some()
                    || host
                        .dom
                        .stylesheet_candidate_registries
                        .tree_scope_for_ref(cursor)
                        .is_some()))
            || !cursor
                .owner_document()?
                .value()
                .as_document()?
                .is_html_document()
        {
            return None;
        }
        let owner = host.dom.edit_owner()?;
        let first = host.dom.len();
        let mut children = ParsedFragmentChildren::default();
        let mut build = Some(build);
        owner.build_fragment(root, &mut |cursor| {
            let build = build.take().expect("one initial construction");
            build(&mut ParserFragment {
                host,
                document,
                connected,
                cursor: InsertionPoint::Traced {
                    cursor,
                    root,
                    first,
                },
                children: &mut children,
            });
        });
        debug_assert!(build.is_none());
        debug_assert!(children.node_count > 0);
        debug_assert!(!children.has_ids && !children.has_nonce && !children.has_style);
        // Every child can remain unnumbered when we reuse an existing
        // element. In that case a previous tag scan may now miss new names.
        if host.dom.len() == first {
            host.element_query_index.get_mut().invalidate_name_scan();
        }
        // The grammar excludes scripts, stylesheet owners, custom elements,
        // frame owners and attributes. The initial connection flags already
        // match the parent, so no second traversal is required.
        host.record_mutation(MutationScope::QueryState, [root]);
        let roots = if connected {
            let roots = host.child_handles(root).collect::<Vec<_>>();
            for &child in &roots {
                host.note_tracked_layout_subtree(child);
            }
            host.update_document_target_from_url(document);
            // Target maintenance writes the Document, so capture the stamp
            // afterwards. The connected cursor assigns IDs eagerly. Only
            // reuse an interval fully accounted for by this parse.
            if roots.len() > 1 && host.dom.len() - first == children.node_count as usize {
                host.initial_children = Some(InitialChildren {
                    stamp: DomWriteStamp::capture(&mut host.dom),
                    parent: root,
                    first: DomHandle::new(first),
                    count: children.node_count,
                });
            }
            roots
        } else {
            Vec::new()
        };
        Some(DomMutationEffects::initial_contents(
            &mut host.dom,
            root,
            roots,
        ))
    }

    /// Capture only owned values while a test still has an open element.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn snapshot_for_test(&self) -> crate::native::NativeDom {
        if let InsertionPoint::Traced { cursor, .. } = &self.cursor {
            cursor.prepare_snapshot();
        }
        self.host.dom.clone()
    }

    fn validate(host: &DomHost, root: DomHandle, document: DomHandle) -> Option<()> {
        let cursor = host.dom.node_ref(root)?;
        let node = cursor.value();
        if node.as_document_fragment()?.host().is_some()
            || node.owner_document() != Some(document)
            || node.is_connected()
            || node.flags().in_document_tree()
            || cursor.parent().is_some()
            || cursor.first_child().is_some()
            || host.is_shadow_root(root)
            || host
                .dom
                .stylesheet_candidate_registries
                .tree_scope_for_ref(cursor)
                .is_some()
            || !cursor
                .owner_document()?
                .value()
                .as_document()?
                .is_html_document()
        {
            return None;
        }
        Some(())
    }

    fn append_new(&mut self, data: NodeData, parser_created: bool, descend: bool, indexed: bool) {
        let mut flags = NodeFlags::new(self.connected);
        flags.set_parser_created(parser_created);
        match &mut self.cursor {
            InsertionPoint::Traced {
                cursor,
                root,
                first,
            } => {
                cursor.append_new(self.document, flags, data, descend, indexed);
                self.host.dom.record_fragment_append(*root, *first);
            }
            InsertionPoint::Local(parent) => {
                let id = NativeNodeId::new(self.host.dom.len());
                let child = Node::new(id, None, Some(self.document), flags, data);
                self.host.dom.nodes.push(child);
                self.host.dom.link_child_before(*parent, id, None);
                if descend {
                    *parent = id;
                }
            }
        }
    }

    /// For ordinary HTML tokens only. The full parser owns templates,
    /// scripts, stylesheet completion, form association and callbacks.
    pub fn start(&mut self, name: &str, attrs: &[(&str, &str)]) {
        assert!(
            !self.connected || attrs.is_empty(),
            "preflighted initial HTML"
        );
        let mut scratch = [0; 16];
        let (_, content, local_name) =
            ParserFragmentContent::start(name, &mut scratch).expect("preflighted HTML tag");
        let void = content == ParserFragmentContent::Void;
        self.children.node_count += 1;
        for &(name, _) in attrs {
            self.children.has_ids |= name == "id";
            self.children.has_nonce |= name == "nonce";
            self.children.has_style |= name.eq_ignore_ascii_case("style");
        }
        let mut element = Element::fragment_token(local_name);
        assert!(!element.begin_parsing_children() && !element.is_html_element("template"));
        debug_assert!(!is_html_frame_owner_candidate(
            element.local_name(),
            element.namespace()
        ));

        // The checked grammar excludes frame owners, base, meta, scripts
        // and templates. Finish the same parser attribute repair on the
        // owned value so even indexed tokens use the fresh-node splice.
        let changes = if attrs.is_empty() {
            ParserAttributeChanges::default()
        } else {
            ParserAttributeChanges::apply(
                &mut element,
                attrs
                    .iter()
                    .map(|&(name, value)| Attribute::html_token(name, value)),
            )
        };
        debug_assert!(!changes.base && !changes.referrer && !changes.csp);
        let indexed = !attrs.is_empty()
            || self
                .host
                .element_query_index
                .get_mut()
                .records_element(&element);
        if indexed {
            let child = NativeNodeId::new(self.host.dom.len());
            self.host
                .record_parser_fragment_element(child, &element, changes.named);
        }
        self.append_new(NodeData::Element(element), true, !void, indexed);
        if changes.changed {
            // Attribute repair invalidates live queries once per token.
            // This tree is disconnected, so there is no layout target.
            self.host.record_mutation(MutationScope::QueryState, []);
        }
    }

    pub fn end(&mut self) {
        match &mut self.cursor {
            InsertionPoint::Traced { cursor, .. } => cursor.ascend(),
            InsertionPoint::Local(parent) => {
                *parent = self.host.dom.parent_node(*parent).expect("open element");
            }
        }
    }

    /// The scanner emits a single run per insertion point.
    pub fn text(&mut self, data: &str) {
        self.children.node_count += 1;
        self.append_new(NodeData::Text(Text::from(data)), false, false, false);
    }
}

impl DomHost {
    /// Build an unpublished document synchronously. During the callback the
    /// parser has exclusive access to the host and allocates only for this
    /// document. Its diagnostics must never become errors of the live page.
    pub fn parse_inert_document(
        &mut self,
        document: Document,
        parse: impl FnOnce(&mut Self, DomHandle) -> Option<()>,
    ) -> Option<DomHandle> {
        let document = self.create_detached_document(document);
        let page_errors = std::mem::take(&mut self.dom.parse_errors);
        let result = parse(self, document);
        self.dom.parse_errors = page_errors;
        if result.is_none() {
            self.retire_private_document(document, self.dom.len());
            return None;
        }
        Some(document)
    }

    /// Append to a parser staging tree. Creation and parser attribute repair
    /// already register these nodes in the host's materialized query indexes.
    pub fn append_detached_parser_child(&mut self, parent: DomHandle, child: DomHandle) -> bool {
        self.try_append_detached_parser_child(parent, child)
            || self.append_child_without_mutation_effects(parent, child)
    }

    /// Only append a fresh leaf into an unexposed staging tree. A successful
    /// return proves the child exists and is disconnected. On failure the
    /// parser must respect any parent installed by an attribute reaction.
    pub fn try_append_detached_parser_child(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> bool {
        let hosted = self.dom.may_have_fragment_hosts;
        if parent == child || (hosted && self.shadow_root_handle(child).is_some()) {
            return false;
        }
        let document = self.document_handle();
        let scopes = &self.dom.stylesheet_candidate_registries;
        let check = |target: NodeRef<'_>, leaf: NodeRef<'_>| {
            let node = leaf.value();
            let owner = node.owner_document();
            if leaf.parent().is_some()
                || target.value().is_connected()
                || node.is_connected()
                || target.value().owner_document() != owner
            {
                return false;
            }
            // Inert documents and detached shadow trees can still be scopes.
            if (hosted || owner != Some(document)) && scopes.tree_scope_for_ref(target).is_some() {
                return false;
            }
            let target = target.value();
            let plain_fragment = target
                .as_document_fragment()
                .is_some_and(|f| f.host().is_none());
            // A parser leaf cannot contain its proposed parent, even through
            // template contents or a shadow root.
            (target.is_element() || plain_fragment)
                && (node.is_text() || (node.is_element() && node.flags().parser_created()))
                && leaf.first_child().is_none()
                && node
                    .as_element()
                    .and_then(Element::template_contents)
                    .is_none()
        };
        if let Some(owner) = self.dom.edit_owner() {
            let Some(changes) = owner.try_append(parent, child, &check) else {
                return false;
            };
            self.dom.record_live_splice(child, changes);
        } else {
            let Some((target, leaf)) = self.dom.node_ref(parent).zip(self.dom.node_ref(child))
            else {
                return false;
            };
            if !check(target, leaf) {
                return false;
            }
            self.dom.link_child_before(parent, child, None);
        }
        true
    }

    pub fn push_parse_error(&mut self, error: String) {
        self.dom.push_parse_error(error);
    }

    pub fn set_html_quirks_mode_for_parser(
        &mut self,
        quirks_mode: html5ever::tree_builder::QuirksMode,
    ) {
        self.set_html_quirks_mode_for_parser_document(self.document_handle(), quirks_mode);
    }

    pub fn set_html_quirks_mode_for_parser_document(
        &mut self,
        document_handle: DomHandle,
        quirks_mode: html5ever::tree_builder::QuirksMode,
    ) {
        if let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        {
            document.set_html_quirks_mode(quirks_mode);
        }
    }

    /// Allocate parser provenance without starting child construction. Active
    /// parsers allocate through `ParserConstruction` instead.
    pub fn create_parser_element_without_attributes(
        &mut self,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> DomHandle {
        self.create_parser_element_without_attributes_for_document(
            self.document_handle(),
            local_name,
            namespace,
            prefix,
        )
    }

    /// Allocate an element with parser provenance only. An active parser must
    /// use `ParserConstruction::create_element` to also own child completion.
    pub fn create_parser_element_without_attributes_for_document(
        &mut self,
        document_handle: DomHandle,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> DomHandle {
        self.allocate_element_for_document(
            document_handle,
            Element::new_parser_created(local_name, namespace, prefix, Vec::new()),
            true,
        )
    }

    pub fn parser_template_contents_handle(&self, node_id: DomHandle) -> Option<DomHandle> {
        self.node(node_id)
            .and_then(Node::as_element)
            .and_then(Element::template_contents)
    }

    pub fn associate_parser_form_owner(&mut self, target: DomHandle, form: DomHandle) -> bool {
        if !self.is_html_element_named(form, "form") {
            return false;
        }
        let Some(element) = self
            .node_mut(target)
            .and_then(|node| node.data_mut().as_element_mut())
        else {
            return false;
        };
        if !is_parser_form_association_candidate(element) {
            return false;
        }
        element.set_parser_associated_form_owner(Some(form))
    }

    pub fn attach_declarative_shadow_for_parser(
        &mut self,
        host_id: DomHandle,
        template_id: DomHandle,
        attrs: &[crate::dom::native::Attribute],
    ) -> bool {
        self.attach_declarative_shadow_for_parser_effects(host_id, template_id, attrs)
            .did_change()
    }

    pub fn attach_declarative_shadow_for_parser_effects(
        &mut self,
        host_id: DomHandle,
        template_id: DomHandle,
        attrs: &[crate::dom::native::Attribute],
    ) -> DomMutationEffects {
        let focus_before = self.focus_before_tree_change(host_id, std::slice::from_ref(&host_id));
        if !self.attach_declarative_shadow(host_id, template_id, attrs) {
            return DomMutationEffects::default();
        }
        let mut effects = DomMutationEffects::changed();
        self.finish_focus_tree_change(focus_before, false, &mut effects);
        effects
    }

    fn attach_declarative_shadow(
        &mut self,
        host_id: DomHandle,
        template_id: DomHandle,
        attrs: &[crate::dom::native::Attribute],
    ) -> bool {
        let Some(mode) = attrs
            .iter()
            .find(|attr| attr.local_name() == "shadowrootmode")
            .map(crate::dom::native::Attribute::value)
            .filter(|value| matches!(*value, "open" | "closed"))
        else {
            return false;
        };
        if !self
            .node(template_id)
            .and_then(Node::as_element)
            .is_some_and(|element| element.is_html_element("template"))
        {
            return false;
        }
        if self
            .node(host_id)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.local_name().contains('-')
                    && self.custom_element_definition_disables_shadow(element.local_name())
            })
        {
            return false;
        }
        let mut init = ShadowRootInit::new(mode);
        init.set_delegates_focus(
            attrs
                .iter()
                .any(|attr| attr.local_name() == "shadowrootdelegatesfocus"),
        );
        init.set_clonable(
            attrs
                .iter()
                .any(|attr| attr.local_name() == "shadowrootclonable"),
        );
        init.set_serializable(
            attrs
                .iter()
                .any(|attr| attr.local_name() == "shadowrootserializable"),
        );
        init.set_null_custom_element_registry(
            attrs
                .iter()
                .any(|attr| attr.local_name() == "shadowrootcustomelementregistry"),
        );
        if let Some(slot_assignment) = attrs
            .iter()
            .find(|attr| attr.local_name() == "shadowrootslotassignment")
            .map(crate::dom::native::Attribute::value)
            .filter(|value| {
                value.eq_ignore_ascii_case("named") || value.eq_ignore_ascii_case("manual")
            })
        {
            init.set_slot_assignment(&slot_assignment.to_ascii_lowercase());
        }
        if let Some(reference_target) = attrs
            .iter()
            .find(|attr| attr.local_name() == "shadowrootreferencetarget")
            .map(crate::dom::native::Attribute::value)
        {
            init.set_reference_target(Some(reference_target.to_owned()));
        }
        if let Some(adopted_style_sheets) = attrs
            .iter()
            .find(|attr| attr.local_name() == "shadowrootadoptedstylesheets")
            .map(crate::dom::native::Attribute::value)
        {
            init.set_adopted_style_sheets(Some(adopted_style_sheets.to_owned()));
        }
        let Some(shadow_root) = self.attach_declarative_shadow_root_with_init(host_id, init) else {
            return false;
        };
        if let Some(element) = self
            .node_mut(template_id)
            .and_then(|node| node.data_mut().as_element_mut())
        {
            element.set_template_contents(Some(shadow_root));
            // Parser redirection changes just this outgoing edge. The
            // ShadowRoot retains its real host, not the parser's template.
            if let Some(owner) = self.dom.edit_owner() {
                owner.associate(template_id, shadow_root);
            }
        }
        if let Some(parent) = self.node(template_id).and_then(Node::parent_node) {
            let _ = self.remove_child(parent, template_id);
        }
        true
    }

    pub fn add_attrs_if_missing_for_parser(&mut self, node_id: DomHandle, attrs: Vec<Attribute>) {
        self.add_parser_attributes(node_id, attrs.into_iter());
    }

    fn add_parser_attributes(
        &mut self,
        node_id: DomHandle,
        attrs: impl ExactSizeIterator<Item = Attribute>,
    ) {
        let Some(element) = self
            .node_mut(node_id)
            .and_then(|node| node.data_mut().as_element_mut())
        else {
            return;
        };

        let changes = ParserAttributeChanges::apply(element, attrs);
        if changes.changed {
            if element.is_html_form() {
                self.refresh_tool_form_candidate(node_id);
            }
            if changes.named {
                // Parser attribute repair bypasses the public setAttribute
                // helpers, so publish any newly introduced named candidate here.
                self.record_named_index_candidate(node_id);
            }
            if changes.base {
                self.dom.process_base_element_for_node(node_id);
            }
            if changes.referrer {
                self.dom.process_meta_referrer(node_id);
            }
            if changes.csp {
                self.dom.note_meta_csp_candidate(node_id);
            }
            self.record_mutation(MutationScope::QueryState, [node_id]);
        }
    }
}

#[derive(Default)]
struct ParserAttributeChanges {
    changed: bool,
    named: bool,
    base: bool,
    referrer: bool,
    csp: bool,
}

impl ParserAttributeChanges {
    fn apply(element: &mut Element, attrs: impl ExactSizeIterator<Item = Attribute>) -> Self {
        let mut changes = Self::default();
        let is_base = element.is_html_element("base");
        let is_meta = element.is_html_element("meta");
        let count = attrs.len();
        for attribute in attrs {
            let Some(attribute) = element.add_parser_attribute_if_missing(attribute, count) else {
                continue;
            };
            changes.changed = true;
            changes.named |= attribute.local_name().eq_ignore_ascii_case("id")
                || attribute.local_name().eq_ignore_ascii_case("name");
            changes.base |= is_base
                && attribute.namespace().is_empty()
                && matches!(attribute.local_name(), "href" | "target");
            changes.csp |= is_meta
                && attribute.namespace().is_empty()
                && attribute.local_name() == "http-equiv";
            changes.referrer |= is_meta
                && attribute.namespace().is_empty()
                && matches!(attribute.local_name(), "name" | "content");
        }
        changes.changed |= element.resanitize_input_value_after_parser_attributes();
        changes.changed |= element.mark_undefined_custom_element_candidate_from_identity();
        changes
    }
}

#[cfg(test)]
mod tests {
    use crate::native::{Attribute, CustomElementState};

    use super::*;

    fn test_host() -> DomHost {
        DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://parser-element.test/").expect("test url"),
        ))
    }

    #[test]
    fn rejected_inert_document_retires_its_nodes_and_restores_page_errors() {
        let mut host = test_host();
        host.push_parse_error("page".to_owned());
        let before = host.dom().len();
        let metadata = Document::new_xml(Url::parse("https://example.test/invalid").unwrap());
        let result = host.parse_inert_document(metadata, |host, document| {
            assert!(host.dom().parse_errors().is_empty());
            let text = host.create_text_node_for_document(document, "unattached");
            assert!(host.node(text).is_some());
            host.push_parse_error("invalid XML".to_owned());
            None
        });
        assert!(result.is_none());
        assert_eq!(host.dom().parse_errors(), ["page"]);
        assert_eq!(host.dom().nodes().count(), before);
        assert!(host.node(host.document_handle()).is_some());
    }

    #[test]
    fn ordinary_fragment_transfer_keeps_early_and_late_indexes() {
        for early in [false, true] {
            let mut host = test_host();
            let document = host.document_handle();
            let target = host.create_element("div");
            let fragment = host.create_document_fragment();
            assert!(host.append_child(document, target));
            let ns = "http://www.w3.org/1999/xhtml";
            let warm = |host: &DomHost| {
                assert_eq!(host.element_handle_by_id("row"), None);
                assert_eq!(host.element_handle_by_name("part"), None);
                assert!(
                    host.elements_by_tag_name_ns(document, Some(ns), "b", false)
                        .is_empty()
                );
            };
            if early {
                warm(&host);
            }
            assert!(ParserFragment::build(
                &mut host,
                fragment,
                document,
                |builder| {
                    builder.start("li", &[("id", "row")]);
                    builder.start("b", &[]);
                    builder.start("i", &[("name", "part")]);
                    builder.end();
                    builder.end();
                    builder.end();
                }
            ));
            let row = host.first_child(fragment).unwrap();
            let bold = host.first_child(row).unwrap();
            let item = host.first_child(bold).unwrap();
            if !early {
                warm(&host);
            }
            assert!(host.dom.parsed_fragment_children(fragment).is_some());
            assert!(host.append_child_effects(target, fragment).did_change());
            assert_eq!(host.element_handle_by_id("row"), Some(row));
            assert_eq!(host.element_handle_by_name("part"), Some(item));
            assert_eq!(
                host.elements_by_tag_name_ns(document, Some(ns), "b", false),
                [bold]
            );
            assert!(host.remove_child(target, row));
            warm(&host);
        }
    }

    #[test]
    fn plain_insertion_requires_every_descendant_to_be_style_free() {
        for tag in ["style", "link", "meta", "span", "b"] {
            let mut host = test_host();
            let target = host.create_element("section");
            let root = host.create_element("div");
            let item = host.create_element(tag);
            if tag == "span" {
                assert!(host.set_attribute(item, "style", "color:red"));
            }
            assert!(host.append_child(root, item));
            let effects = host.append_child_effects(target, root);
            assert_eq!(effects.tree().style_free_insertion().is_some(), tag == "b");
            let roots = effects.tree().inserted_style_and_metadata_roots(&host);
            assert_eq!(roots.is_empty(), tag == "b");
            assert!(host.set_attribute(root, "style", "color:green"));
            assert_eq!(
                effects.tree().inserted_style_and_metadata_roots(&host),
                &[root]
            );
        }
    }

    #[test]
    fn plain_fragment_style_summary_only_covers_the_original_unedited_insertion() {
        let mut host = test_host();
        let document = host.document_handle();
        let target = host.create_element("div");
        let fragment = host.create_document_fragment();
        assert!(host.append_child(document, target));
        for styled in [true, false] {
            assert!(ParserFragment::build(
                &mut host,
                fragment,
                document,
                |builder| {
                    builder.start("li", &[]);
                    let attrs: &[(&str, &str)] = if styled { &[("style", "")] } else { &[] };
                    builder.start("i", attrs);
                    builder.end();
                    builder.end();
                }
            ));
            let root = host.first_child(fragment).unwrap();
            let effects = host.append_child_effects(target, fragment);
            let mut merged = crate::native::DomMutationEffects::default();
            merged.merge(effects.clone());
            assert!(effects.did_change());
            if styled {
                assert!(merged.tree().style_free_insertion().is_none());
                continue;
            }
            let proof = merged.tree().style_free_insertion().unwrap();
            assert!(proof.is_current(&host));
            assert!(!proof.is_current(&host.clone()));
            merged.merge(effects);
            assert!(merged.tree().style_free_insertion().is_none());
            let version = host.dom_version();
            host.node_mut(root).unwrap();
            assert_eq!(host.dom_version(), version);
            assert!(!proof.is_current(&host));
        }
    }

    #[test]
    fn parsed_children_expire_on_node_writes_and_fragment_reuse() {
        let mut host = test_host();
        let document = host.document_handle();
        let fragment = host.create_document_fragment();
        let target = host.create_element("div");
        assert!(ParserFragment::build(
            &mut host,
            fragment,
            document,
            |builder| {
                builder.start("li", &[("id", "first")]);
                builder.start("i", &[("nonce", "n")]);
                builder.text("value");
                builder.end();
                builder.end();
            }
        ));
        let info = host.dom.parsed_fragment_children(fragment).unwrap();
        assert_eq!(info.node_count, 3);
        assert!(info.has_ids && info.has_nonce);
        let first = host.first_child(fragment).unwrap();
        assert!(host.set_attribute(first, "class", "changed"));
        assert!(host.dom.parsed_fragment_children(fragment).is_none());
        assert!(host.append_child(target, fragment));
        assert_eq!(host.first_child(target), Some(first));

        assert!(ParserFragment::build(
            &mut host,
            fragment,
            document,
            |builder| {
                builder.text("another");
            }
        ));
        let info = host.dom.parsed_fragment_children(fragment).unwrap();
        assert_eq!(info.node_count, 1);
        assert!(!info.has_ids && !info.has_nonce);
        assert!(host.append_child(target, fragment));
        assert!(host.dom.parsed_fragment_children(fragment).is_none());
        assert!(host.first_child(fragment).is_none());
    }

    #[test]
    fn silent_splice_invalidates_parsed_children_without_a_host_notification() {
        let mut host = test_host();
        let document = host.document_handle();
        let fragment = host.create_document_fragment();
        let late = host.create_element("img");
        assert!(ParserFragment::build(
            &mut host,
            fragment,
            document,
            |builder| {
                builder.start("div", &[]);
                builder.end();
            }
        ));
        let revision = host.dom_version();
        let first = host.first_child(fragment).unwrap();
        assert!(host.dom.parsed_fragment_children(fragment).is_some());
        assert!(host.append_detached_parser_child(first, late));
        assert_eq!(revision, host.dom_version());
        assert!(host.dom.parsed_fragment_children(fragment).is_none());
    }

    #[test]
    fn parser_fragment_requires_an_empty_unhosted_html_fragment_with_matching_owner() {
        let mut host = test_host();
        let document = host.document_handle();
        let other = host.create_detached_html_document();
        let xml = host.create_detached_xml_document();
        let xml_fragment = host.create_document_fragment_for_document(xml);
        let fragment = host.create_document_fragment();
        let owner = host.create_element("div");
        let shadow = host.attach_shadow_root(owner, "open").unwrap();
        let template = host.create_element("template");
        let contents = host.parser_template_contents_handle(template).unwrap();
        let inert = host.owner_document_handle(contents).unwrap();
        assert!(ParserFragment::validate(&host, owner, document).is_none());
        assert!(ParserFragment::validate(&host, shadow, document).is_none());
        assert!(ParserFragment::validate(&host, contents, inert).is_none());
        assert!(ParserFragment::validate(&host, xml_fragment, xml).is_none());
        assert!(ParserFragment::validate(&host, fragment, other).is_none());
        assert!(ParserFragment::validate(&host, fragment, document).is_some());
        assert!(host.append_child(fragment, owner));
        assert!(ParserFragment::validate(&host, fragment, document).is_none());
    }

    #[test]
    fn parser_fast_append_respects_inert_document_and_detached_shadow_scopes() {
        let mut host = test_host();
        let inert = host.create_detached_html_document();
        let container = host.create_element_without_attributes_for_document(
            inert,
            "section".into(),
            "http://www.w3.org/1999/xhtml".into(),
            None,
        );
        assert!(host.append_child(inert, container));
        let style = host.create_parser_element_without_attributes_for_document(
            inert,
            "style".into(),
            "http://www.w3.org/1999/xhtml".into(),
            None,
        );
        assert!(!host.try_append_detached_parser_child(container, style));
        assert!(host.append_detached_parser_child(container, style));
        assert_eq!(
            host.stylesheet_candidate_handles_for_tree_scope(inert)
                .as_slice(),
            [style]
        );

        let owner = host.create_element("div");
        let shadow = host.attach_shadow_root(owner, "open").unwrap();
        let container = host.create_element("section");
        assert!(host.append_child(shadow, container));
        let style = host.create_parser_element_without_attributes(
            "style".into(),
            "http://www.w3.org/1999/xhtml".into(),
            None,
        );
        assert!(!host.try_append_detached_parser_child(container, style));
        assert!(host.append_detached_parser_child(container, style));
        assert_eq!(
            host.stylesheet_candidate_handles_for_tree_scope(shadow)
                .as_slice(),
            [style]
        );
    }

    #[test]
    fn parser_fragment_links_keep_order_and_materialized_indexes() {
        let mut host = test_host();
        let fragment = host.create_document_fragment();
        let html = host.create_element("html");
        let ns = "http://www.w3.org/1999/xhtml";
        assert!(
            host.elements_by_tag_name_ns(fragment, Some(ns), "b", false)
                .is_empty()
        );
        assert!(host.append_child_without_mutation_effects(fragment, html));
        let b = host.create_parser_element_without_attributes("b".into(), ns.into(), None);
        let text = host.create_text_node("hello");
        let tail = host.create_text_node("tail");
        assert!(host.append_detached_parser_child(html, b));
        assert!(host.append_detached_parser_child(b, text));
        assert!(host.append_detached_parser_child(html, tail));
        assert!(host.append_detached_parser_child(fragment, b));
        assert!(host.append_detached_parser_child(fragment, tail));
        assert!(host.remove_child(fragment, html));
        assert_eq!(host.child_handles(fragment).collect::<Vec<_>>(), [b, tail]);
        assert_eq!(
            host.child_handles_reversed(fragment).collect::<Vec<_>>(),
            [tail, b]
        );
        assert!(host.child_handles(html).next().is_none());
        assert_eq!(host.parent_node(text), Some(b));
        assert_eq!(
            host.elements_by_tag_name_ns(fragment, Some(ns), "b", false),
            [b]
        );
        assert!(!host.append_detached_parser_child(b, fragment));

        let other = host.create_detached_html_document();
        let target = host.create_document_fragment_for_document(other);
        assert!(host.append_detached_parser_child(target, b));
        assert_eq!(host.owner_document_handle(text), Some(other));
    }

    #[test]
    fn parser_attribute_repair_preserves_order_nonce_and_snapshot_values() {
        let mut host = test_host();
        let div = host.create_element("div");
        let attribute = |name: &str, value: &str| {
            Attribute::new(name.into(), String::new(), None, value.into())
        };
        host.add_attrs_if_missing_for_parser(
            div,
            vec![
                attribute("id", "first"),
                attribute("nonce", ""),
                attribute("id", "duplicate"),
                attribute("style", "color:red"),
            ],
        );
        let snapshot = host.snapshot_document();
        host.add_attrs_if_missing_for_parser(
            div,
            vec![attribute("nonce", "ignored"), attribute("class", "row")],
        );
        let current = host.node(div).unwrap().as_element().unwrap();
        assert_eq!(current.attribute_names(), ["id", "nonce", "style", "class"]);
        assert_eq!(current.id(), Some("first"));
        assert_eq!(current.cryptographic_nonce(), Some(""));
        assert!(host.set_attribute(div, "style", "color:blue"));
        let original = snapshot.node(div).unwrap().as_element().unwrap();
        assert_eq!(original.attribute("style"), Some("color:red"));
        assert!(!original.has_attribute("class"));
    }

    #[test]
    fn parser_attribute_merge_preserves_namespace_and_local_name_identity() {
        let mut host = test_host();
        let element = host.create_parser_element_without_attributes(
            "a".to_owned(),
            "http://www.w3.org/2000/svg".to_owned(),
            None,
        );
        let xlink = "http://www.w3.org/1999/xlink";
        let attribute = |namespace: &str, prefix: Option<&str>, value: &str| {
            Attribute::new(
                "href".to_owned(),
                namespace.to_owned(),
                prefix.map(str::to_owned),
                value.to_owned(),
            )
        };
        host.add_attrs_if_missing_for_parser(
            element,
            vec![
                attribute("", None, "/primary"),
                attribute(xlink, Some("xlink"), "/real"),
            ],
        );
        host.add_attrs_if_missing_for_parser(
            element,
            vec![
                attribute(xlink, Some("alias"), "/must-not-replace"),
                attribute("urn:example", None, "/foreign"),
            ],
        );
        for (namespace, expected) in [
            ("", "/primary"),
            (xlink, "/real"),
            ("urn:example", "/foreign"),
        ] {
            assert_eq!(
                host.get_attribute_ns(element, Some(namespace), "href")
                    .as_deref(),
                Some(expected)
            );
        }
        let attributes = host
            .node(element)
            .unwrap()
            .as_element()
            .unwrap()
            .attributes();
        assert_eq!(attributes.len(), 3);
        assert_eq!(
            attributes
                .iter()
                .find(|attr| attr.namespace() == xlink)
                .unwrap()
                .prefix(),
            Some("xlink")
        );
    }

    #[test]
    fn parser_element_without_attributes_keeps_parser_setup_separate_from_token_attrs() {
        let mut host = test_host();

        let element = host.create_parser_element_without_attributes(
            "x-card".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );

        assert!(
            host.node(element)
                .is_some_and(|node| node.flags().parser_created())
        );
        assert_eq!(host.get_attribute(element, "id"), None);

        host.add_attrs_if_missing_for_parser(
            element,
            vec![Attribute::new(
                "id".to_owned(),
                String::new(),
                None,
                "card".to_owned(),
            )],
        );

        assert_eq!(host.get_attribute(element, "id").as_deref(), Some("card"));
    }

    #[test]
    fn parser_input_default_values_do_not_depend_on_attribute_order() {
        for kind in ["hidden", "button", "submit", "reset", "checkbox", "radio"] {
            for value_first in [true, false] {
                let mut host = test_host();
                let input = host.create_parser_element_without_attributes(
                    "input".to_owned(),
                    "http://www.w3.org/1999/xhtml".to_owned(),
                    None,
                );
                let mut attrs = vec![
                    Attribute::new(
                        "value".to_owned(),
                        String::new(),
                        None,
                        " first\nsecond ".to_owned(),
                    ),
                    Attribute::new("type".to_owned(), String::new(), None, kind.to_owned()),
                ];
                if !value_first {
                    attrs.reverse();
                }
                host.add_attrs_if_missing_for_parser(input, attrs);
                let element = host.node(input).and_then(Node::as_element).unwrap();
                assert_eq!(
                    element.input_value(),
                    " first\nsecond ",
                    "{kind}, value_first={value_first}"
                );
                assert!(!element.input_value_dirty());
                assert_eq!(element.attribute("value"), Some(" first\nsecond "));
            }
        }
    }

    #[test]
    fn parser_input_value_sanitization_observes_the_complete_token_attribute_set() {
        let mut host = test_host();
        let input = host.create_parser_element_without_attributes(
            "input".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
        let attribute = |name: &str, value: &str| {
            Attribute::new(name.to_owned(), String::new(), None, value.to_owned())
        };

        host.add_attrs_if_missing_for_parser(
            input,
            vec![
                attribute("type", "range"),
                attribute("id", "range"),
                attribute("min", "2"),
                attribute("max", "6"),
            ],
        );

        assert_eq!(
            host.node(input)
                .and_then(Node::as_element)
                .map(Element::input_value)
                .as_deref(),
            Some("4")
        );
    }

    #[test]
    fn parser_script_prepare_state_survives_parser_attribute_attach() {
        let mut host = test_host();

        let script = host.create_parser_element_without_attributes(
            "script".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );

        assert!(
            host.node(script)
                .and_then(Node::as_element)
                .is_some_and(|element| element.script_parser_inserted_for_prepare())
        );
        assert!(
            !host
                .node(script)
                .and_then(Node::as_element)
                .is_some_and(|element| element.script_async()),
            "parser-created executable script starts with force-async cleared"
        );

        host.add_attrs_if_missing_for_parser(
            script,
            vec![Attribute::new(
                "type".to_owned(),
                String::new(),
                None,
                "text/plain".to_owned(),
            )],
        );

        let element = host
            .node(script)
            .and_then(Node::as_element)
            .expect("parser-created script element");
        assert!(element.script_parser_inserted_for_prepare());
        assert!(
            !element.script_async(),
            "DOM storage does not classify parser-added script attributes"
        );
    }

    #[test]
    fn parser_added_is_attribute_marks_html_customized_builtin_candidate_undefined() {
        let mut host = test_host();

        let element = host.create_parser_element_without_attributes(
            "p".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
        assert_eq!(
            host.node(element)
                .and_then(Node::as_element)
                .map(|element| element.custom_element_state()),
            Some(CustomElementState::Uncustomized)
        );

        host.add_attrs_if_missing_for_parser(
            element,
            vec![Attribute::new(
                "is".to_owned(),
                String::new(),
                None,
                String::new(),
            )],
        );

        assert_eq!(
            host.node(element)
                .and_then(Node::as_element)
                .map(|element| element.custom_element_state()),
            Some(CustomElementState::Undefined)
        );
    }

    #[test]
    fn fragment_tokens_update_materialized_indexes_before_exposure() {
        let mut host = test_host();
        let document = host.document_handle();
        let fragment = host.create_document_fragment();
        let ns = Some("http://www.w3.org/1999/xhtml");
        assert!(host.element_handle_by_id("a").is_none());
        assert!(host.element_handle_by_name("group").is_none());
        assert!(
            host.elements_by_tag_name_ns(fragment, ns, "span", false)
                .is_empty()
        );
        assert!(
            host.cached_elements_by_tag_name_in_html_document(fragment, "span", false, true)
                .is_empty()
        );
        let before = (host.dom_version(), host.query_version());
        assert!(ParserFragment::build(
            &mut host,
            fragment,
            document,
            |builder| {
                for id in ["a", "b"] {
                    builder.start(
                        "span",
                        &[
                            ("id", id),
                            ("name", "group"),
                            ("class", "x y"),
                            ("nonce", "n"),
                        ],
                    );
                    builder.end();
                }
            }
        ));
        assert_eq!(
            (host.dom_version(), host.query_version()),
            (before.0 + 2, before.1 + 2)
        );
        let first = host.first_child(fragment).unwrap();
        let second = host.next_sibling(first).unwrap();
        let expected = [first, second];
        assert!(host.element_handle_by_id("a").is_none());
        assert_eq!(
            host.element_handles_by_id_or_name_matching_in_subtree(fragment, "a", |_| false),
            [first]
        );
        assert_eq!(
            host.element_handles_by_id_or_name_matching_in_subtree(fragment, "group", |_| true),
            expected
        );
        assert_eq!(host.elements_by_class_name(fragment, "y", false), expected);
        assert_eq!(
            host.elements_by_tag_name_ns(fragment, ns, "span", false),
            expected
        );
        assert_eq!(
            host.cached_elements_by_tag_name_in_html_document(fragment, "span", false, true),
            expected
        );
        assert_eq!(host.get_attribute(second, "nonce").as_deref(), Some("n"));
        assert!(host.set_attribute(first, "id", "c"));
        assert!(!host.has_element_with_named_item_key("a"));
        assert_eq!(
            host.element_handles_by_id_or_name_matching_in_subtree(fragment, "c", |_| false),
            [first]
        );
    }

    #[test]
    fn parser_template_without_attributes_still_creates_template_contents() {
        let mut host = test_host();

        let template = host.create_parser_element_without_attributes(
            "template".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );

        assert!(host.parser_template_contents_handle(template).is_some());
    }
}
