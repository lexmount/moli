use crate::CssDirection;
use app_units::Au;
use dom::ElementState;
use euclid::default::Size2D;
use selectors::{
    Element as SelectorsElement, OpaqueElement,
    attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint},
    bloom::BloomFilter,
    matching::{ElementSelectorFlags, MatchingContext, VisitedHandlingMode},
};
use style::{
    Atom, LocalName, Namespace,
    context::{QuirksMode, SharedStyleContext},
    data::{ElementDataMut, ElementDataRef},
    dom::{DomChildren, LayoutIterator, TElement, TNode},
    properties::{PropertyDeclarationBlock, longhands::display::computed_value::T as Display},
    selector_parser::{
        AttrValue as SelectorAttrValue, HorizontalDirection, Lang, NonTSPseudoClass, PseudoElement,
        SelectorImpl,
    },
    servo_arc::{Arc, ArcBorrow},
    shared_lock::{Locked, SharedRwLock},
    values::AtomIdent,
};

use crate::{
    dom::{
        NodeId,
        custom_elements::is_valid_custom_element_name,
        native::{CustomElementState, DomHost, Element, NodeData},
    },
    stylo::{
        StyloElementDataStore,
        atoms::{QueryAtomCache, lang_matches},
    },
};

use super::{QueryElement, QueryNode, QueryShadowRoot};

impl<'a> QueryElement<'a> {
    pub(in crate::stylo) fn new(
        host: &'a DomHost,
        handle: NodeId,
        shared_lock: &'a SharedRwLock,
        style_data: Option<&'a StyloElementDataStore>,
        atom_cache: &'a QueryAtomCache,
    ) -> Self {
        let position = host
            .dom()
            .node_ref(handle)
            .expect("style element should exist");
        Self(QueryNode::new(
            host,
            position,
            shared_lock,
            style_data,
            atom_cache,
        ))
    }

    pub(in crate::stylo) fn position(self) -> crate::dom::native::NodeRef<'a> {
        self.0.position
    }

    pub fn handle(self) -> NodeId {
        self.0.handle()
    }

    pub(in crate::stylo) fn host(self) -> &'a DomHost {
        self.0.host
    }

    pub(in crate::stylo) fn shared_lock(self) -> &'a SharedRwLock {
        self.0.shared_lock
    }

    pub(in crate::stylo) fn author_styles_enabled(self) -> bool {
        self.0
            .style_data
            .is_none_or(StyloElementDataStore::author_styles_enabled)
    }

    pub(crate) fn read_quirks_mode(self) -> QuirksMode {
        self.0
            .position
            .owner_document()
            .and_then(|node| node.data().as_document())
            .map(|document| document.quirks_mode())
            .unwrap_or(QuirksMode::NoQuirks)
    }

    pub(in crate::stylo) fn element(self) -> &'a Element {
        self.0
            .position
            .data()
            .as_element()
            .expect("query element should wrap an element node")
    }

    pub(super) fn matches_defined_pseudo(self) -> bool {
        let element = self.element();
        if element.namespace() != "http://www.w3.org/1999/xhtml" {
            return true;
        }
        match element.custom_element_state() {
            CustomElementState::Custom => true,
            CustomElementState::Undefined | CustomElementState::Failed => false,
            CustomElementState::Uncustomized => !is_valid_custom_element_name(element.local_name()),
        }
    }
}

impl<'a> TElement for QueryElement<'a> {
    type ConcreteNode = QueryNode<'a>;
    type TraversalChildrenIterator = DomChildren<QueryNode<'a>>;

    fn get_attr(&self, attr: &LocalName, namespace: &Namespace) -> Option<String> {
        let local_name: &str = attr.as_ref();
        let lowercase;
        let local_name = if self.is_html_element_in_html_document()
            && local_name.bytes().any(|byte| byte.is_ascii_uppercase())
        {
            lowercase = local_name.to_ascii_lowercase();
            lowercase.as_str()
        } else {
            local_name
        };
        self.element()
            .attribute_ns(namespace, local_name)
            .map(str::to_owned)
    }

    fn as_node(&self) -> Self::ConcreteNode {
        self.0
    }

    fn traversal_children(&self) -> LayoutIterator<Self::TraversalChildrenIterator> {
        LayoutIterator(self.0.dom_children())
    }

    fn is_html_element(&self) -> bool {
        self.element().namespace() == "http://www.w3.org/1999/xhtml"
    }

    fn is_mathml_element(&self) -> bool {
        self.element().namespace() == "http://www.w3.org/1998/Math/MathML"
    }

    fn is_svg_element(&self) -> bool {
        self.element().namespace() == "http://www.w3.org/2000/svg"
    }

    fn style_attribute(&self) -> Option<ArcBorrow<'_, Locked<PropertyDeclarationBlock>>> {
        self.0.style_data.and_then(|style_data| {
            style_data.borrow_inline_style_for_host(self.host(), self.handle())
        })
    }

    fn animation_rule(
        &self,
        _: &SharedStyleContext,
    ) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        None
    }

    fn transition_rule(
        &self,
        _: &SharedStyleContext,
    ) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        None
    }

    fn state(&self) -> ElementState {
        self.state_for_selector(ElementState::all())
    }

    fn state_for_selector(&self, mask: ElementState) -> ElementState {
        self.computed_state(mask)
    }

    fn has_part_attr(&self) -> bool {
        self.element().has_attribute("part")
    }

    fn exports_any_part(&self) -> bool {
        self.element().has_attribute("exportparts")
    }

    fn id(&self) -> Option<&Atom> {
        self.element().id().map(|id| self.0.atom_cache.atom(id))
    }

    fn each_class<F>(&self, mut callback: F)
    where
        F: FnMut(&AtomIdent),
    {
        let Some(classes) = self.element().attribute("class") else {
            return;
        };
        for class in classes.split_ascii_whitespace() {
            callback(self.0.atom_cache.atom_ident(class));
        }
    }

    fn each_part<F>(&self, mut callback: F)
    where
        F: FnMut(&AtomIdent),
    {
        let Some(parts) = self.element().attribute("part") else {
            return;
        };
        for part in parts.split_ascii_whitespace() {
            callback(self.0.atom_cache.atom_ident(part));
        }
    }

    fn each_exported_part<F>(&self, name: &AtomIdent, mut callback: F)
    where
        F: FnMut(&AtomIdent),
    {
        let Some(exportparts) = self.element().attribute("exportparts") else {
            return;
        };
        for (_, outer) in exported_part_mappings(exportparts).filter(|(inner, _)| *inner == &**name)
        {
            callback(self.0.atom_cache.atom_ident(outer));
        }
    }

    fn each_custom_state<F>(&self, mut callback: F)
    where
        F: FnMut(&AtomIdent),
    {
        for state in self.element().custom_states() {
            callback(self.0.atom_cache.atom_ident(state));
        }
    }

    fn each_attr_name<F>(&self, mut callback: F)
    where
        F: FnMut(&LocalName),
    {
        for attribute in self.element().attributes() {
            callback(self.0.atom_cache.local_name(attribute.local_name()));
        }
    }

    fn has_dirty_descendants(&self) -> bool {
        false
    }

    fn has_snapshot(&self) -> bool {
        false
    }

    fn handled_snapshot(&self) -> bool {
        true
    }

    unsafe fn set_handled_snapshot(&self) {}

    unsafe fn set_dirty_descendants(&self) {}

    unsafe fn unset_dirty_descendants(&self) {}

    fn store_children_to_process(&self, _n: isize) {}

    fn did_process_child(&self) -> isize {
        0
    }

    unsafe fn ensure_data(&self) -> ElementDataMut<'_> {
        self.0
            .style_data
            .expect("style traversal requires StyloDomStyleAdapter")
            .ensure_for_host(self.host(), self.handle())
    }

    unsafe fn clear_data(&self) {
        if let Some(style_data) = self.0.style_data {
            style_data.clear_for_host(self.host(), self.handle());
        }
    }

    fn has_data(&self) -> bool {
        self.0
            .style_data
            .is_some_and(|style_data| style_data.has_for_host(self.host(), self.handle()))
    }

    fn borrow_data(&self) -> Option<ElementDataRef<'_>> {
        self.0
            .style_data
            .and_then(|style_data| style_data.borrow_for_host(self.host(), self.handle()))
    }

    fn mutate_data(&self) -> Option<ElementDataMut<'_>> {
        self.0
            .style_data
            .and_then(|style_data| style_data.mutate_for_host(self.host(), self.handle()))
    }

    fn skip_item_display_fixup(&self) -> bool {
        false
    }

    fn may_have_animations(&self) -> bool {
        false
    }

    fn has_animations(&self, _: &SharedStyleContext) -> bool {
        false
    }

    fn has_css_animations(&self, _: &SharedStyleContext, _: Option<PseudoElement>) -> bool {
        false
    }

    fn has_css_transitions(&self, _: &SharedStyleContext, _: Option<PseudoElement>) -> bool {
        false
    }

    fn shadow_root(&self) -> Option<<Self::ConcreteNode as TNode>::ConcreteShadowRoot> {
        let root = self
            .host()
            .author_shadow_root_handle(self.position().existing_id()?)?;
        self.0.lookup(root).map(QueryShadowRoot)
    }

    fn containing_shadow(&self) -> Option<<Self::ConcreteNode as TNode>::ConcreteShadowRoot> {
        let root = self.host().containing_shadow_root(self.handle())?;
        self.0.lookup(root).map(QueryShadowRoot)
    }

    fn lang_attr(&self) -> Option<SelectorAttrValue> {
        self.element()
            .language_attribute()
            .map(SelectorAttrValue::from)
    }

    fn match_element_lang(
        &self,
        override_lang: Option<Option<SelectorAttrValue>>,
        value: &Lang,
    ) -> bool {
        if let Some(lang) = override_lang {
            return lang
                .as_deref()
                .is_some_and(|lang| lang_matches(lang, value.as_ref()));
        }

        let mut current = Some(self.as_node());
        while let Some(node) = current {
            if let Some(element) = node.as_element()
                && let Some(lang) = element.lang_attr()
            {
                return lang_matches(lang.as_ref(), value.as_ref());
            }
            current = node.parent_node().or_else(|| {
                self.host()
                    .shadow_root_host(node.handle())
                    .and_then(|host| node.lookup(host))
            });
        }
        self.host()
            .document_default_language_for_node(self.handle())
            .is_some_and(|lang| lang_matches(&lang, value.as_ref()))
    }

    fn is_html_document_body_element(&self) -> bool {
        self.host().document_body_handle() == Some(self.handle())
    }

    fn synthesize_presentational_hints_for_legacy_attributes<V>(
        &self,
        _: VisitedHandlingMode,
        hints: &mut V,
    ) where
        V: selectors::sink::Push<style::applicable_declarations::ApplicableDeclarationBlock>,
    {
        self.synthesize_presentational_hints(hints);
    }

    fn local_name(&self) -> &<SelectorImpl as selectors::parser::SelectorImpl>::BorrowedLocalName {
        self.0.atom_cache.local_name(self.element().local_name())
    }

    fn namespace(
        &self,
    ) -> &<SelectorImpl as selectors::parser::SelectorImpl>::BorrowedNamespaceUrl {
        self.0.atom_cache.namespace(self.element().namespace())
    }

    fn query_container_size(&self, _: &Display) -> Size2D<Option<Au>> {
        Size2D::new(None, None)
    }

    fn has_selector_flags(&self, _: ElementSelectorFlags) -> bool {
        false
    }

    fn relative_selector_search_direction(&self) -> ElementSelectorFlags {
        ElementSelectorFlags::empty()
    }
}

impl SelectorsElement for QueryElement<'_> {
    type Impl = SelectorImpl;

    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::from_non_null_ptr(self.0.opaque_ptr())
    }

    fn parent_element(&self) -> Option<Self> {
        self.0.parent_node()?.as_element()
    }

    fn parent_node_is_shadow_root(&self) -> bool {
        self.0
            .position
            .parent()
            .and_then(|parent| parent.existing_id())
            .is_some_and(|parent| self.host().is_shadow_root(parent))
    }

    fn containing_shadow_host(&self) -> Option<Self> {
        let root = self.host().containing_shadow_root(self.handle())?;
        let host = self.host().author_shadow_root_host(root)?;
        self.0.lookup(host)?.as_element()
    }

    fn is_pseudo_element(&self) -> bool {
        false
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        Some(Self(self.0.at(self.0.position.previous_element_sibling()?)))
    }

    fn next_sibling_element(&self) -> Option<Self> {
        Some(Self(self.0.at(self.0.position.next_element_sibling()?)))
    }

    fn first_element_child(&self) -> Option<Self> {
        Some(Self(self.0.at(self.0.position.first_element_child()?)))
    }

    fn first_element_child_for_featureless_host_has(&self) -> Option<Self> {
        let shadow_root = self
            .host()
            .shadow_root_handle(self.position().existing_id()?)?;
        let first = self.0.lookup(shadow_root)?.position.first_element_child()?;
        Some(Self(self.0.at(first)))
    }

    fn is_html_element_in_html_document(&self) -> bool {
        self.is_html_element()
            && self
                .0
                .position
                .owner_document()
                .and_then(|document| document.data().as_document())
                .is_some_and(|document| document.is_html_document())
    }

    fn has_local_name(
        &self,
        local_name: &<Self::Impl as selectors::parser::SelectorImpl>::BorrowedLocalName,
    ) -> bool {
        self.element().local_name() == &**local_name
    }

    fn has_namespace(
        &self,
        ns: &<Self::Impl as selectors::parser::SelectorImpl>::BorrowedNamespaceUrl,
    ) -> bool {
        self.element().namespace() == &**ns
    }

    fn is_same_type(&self, other: &Self) -> bool {
        self.element().local_name() == other.element().local_name()
            && self.element().namespace() == other.element().namespace()
    }

    fn attr_matches(
        &self,
        ns: &NamespaceConstraint<&<Self::Impl as selectors::parser::SelectorImpl>::NamespaceUrl>,
        local_name: &<Self::Impl as selectors::parser::SelectorImpl>::LocalName,
        operation: &AttrSelectorOperation<
            &<Self::Impl as selectors::parser::SelectorImpl>::AttrValue,
        >,
    ) -> bool {
        let wanted_name = &**local_name;
        self.element().attributes().iter().any(|attribute| {
            if attribute.local_name() != wanted_name {
                return false;
            }
            let namespace_matches = match ns {
                NamespaceConstraint::Any => true,
                NamespaceConstraint::Specific(namespace) => {
                    attribute.namespace() == AsRef::<str>::as_ref(&namespace.0)
                }
            };
            namespace_matches
                && (matches!(operation, AttrSelectorOperation::Exists)
                    || operation.eval_str(attribute.value()))
        })
    }

    fn match_non_ts_pseudo_class(
        &self,
        pc: &<Self::Impl as selectors::parser::SelectorImpl>::NonTSPseudoClass,
        _context: &mut MatchingContext<Self::Impl>,
    ) -> bool {
        match pc {
            NonTSPseudoClass::Link | NonTSPseudoClass::AnyLink => self.is_link(),
            NonTSPseudoClass::Visited => false,
            NonTSPseudoClass::Hover => self.host().element_matches_hover(self.handle()),
            NonTSPseudoClass::Active
            | NonTSPseudoClass::Fullscreen
            | NonTSPseudoClass::Open
            | NonTSPseudoClass::SearchTextCurrent
            | NonTSPseudoClass::ServoNonZeroBorder
            | NonTSPseudoClass::MozMeterOptimum
            | NonTSPseudoClass::MozMeterSubOptimum
            | NonTSPseudoClass::MozMeterSubSubOptimum => false,
            NonTSPseudoClass::Autofill => self.element().autofilled(),
            NonTSPseudoClass::HasSlotted => self.matches_has_slotted(),
            NonTSPseudoClass::Modal => self.matches_modal_pseudo(),
            NonTSPseudoClass::Muted => {
                self.element().is_html_media() && self.element().media_muted()
            }
            // Media volume is page-controlled on Moli's supported platforms.
            NonTSPseudoClass::VolumeLocked => false,
            NonTSPseudoClass::Paused => {
                self.element().is_html_media() && self.element().media_paused()
            }
            NonTSPseudoClass::Playing => {
                self.element().is_html_media() && !self.element().media_paused()
            }
            NonTSPseudoClass::Seeking => {
                self.element().is_html_media() && self.element().media_seeking()
            }
            NonTSPseudoClass::Heading(levels) => levels.matches_state(self.heading_state()),
            NonTSPseudoClass::Target => self.matches_target_pseudo(),
            NonTSPseudoClass::PopoverOpen => {
                self.element().popover_open() && self.host().is_connected(self.handle())
            }
            NonTSPseudoClass::Focus | NonTSPseudoClass::FocusVisible => {
                self.host().element_matches_focus(self.handle())
            }
            NonTSPseudoClass::FocusWithin => {
                self.host().element_matches_focus_within(self.handle())
            }
            NonTSPseudoClass::Defined => self.matches_defined_pseudo(),
            NonTSPseudoClass::Checked => self.matches_checked_pseudo(),
            NonTSPseudoClass::Disabled => self.matches_disabled_pseudo(),
            NonTSPseudoClass::Enabled => {
                self.is_disableable_element() && !self.matches_disabled_pseudo()
            }
            NonTSPseudoClass::Required => self.matches_required_pseudo(),
            NonTSPseudoClass::Optional => self.matches_optional_pseudo(),
            NonTSPseudoClass::ReadOnly => self.matches_read_only_pseudo(),
            NonTSPseudoClass::ReadWrite => self.matches_read_write_pseudo(),
            NonTSPseudoClass::PlaceholderShown => self.matches_placeholder_shown_pseudo(),
            NonTSPseudoClass::ToolFormActive => self.element().web_mcp_form_active(),
            NonTSPseudoClass::ToolSubmitActive => self.element().web_mcp_submit_active(),
            NonTSPseudoClass::InRange => self.matches_in_range_pseudo(),
            NonTSPseudoClass::OutOfRange => self.matches_out_of_range_pseudo(),
            NonTSPseudoClass::Valid => {
                !self.is_barred_from_constraint_validation() && !self.is_invalid()
            }
            NonTSPseudoClass::Invalid => {
                !self.is_barred_from_constraint_validation() && self.is_invalid()
            }
            NonTSPseudoClass::UserInvalid | NonTSPseudoClass::UserValid => {
                self.matches_user_validity_pseudo()
                    && self.is_invalid() == matches!(pc, NonTSPseudoClass::UserInvalid)
            }
            NonTSPseudoClass::Indeterminate => self.matches_indeterminate_pseudo(),
            NonTSPseudoClass::Default => self.matches_default_pseudo(),
            NonTSPseudoClass::Lang(lang) => self.match_element_lang(None, lang),
            NonTSPseudoClass::Dir(direction) => match direction.as_horizontal_direction() {
                Some(HorizontalDirection::Ltr) => self.resolved_direction() == CssDirection::Ltr,
                Some(HorizontalDirection::Rtl) => self.resolved_direction() == CssDirection::Rtl,
                None => false,
            },
            NonTSPseudoClass::CustomState(state) => self.has_custom_state(&state.0),
        }
    }

    fn match_pseudo_element(
        &self,
        _: &<Self::Impl as selectors::parser::SelectorImpl>::PseudoElement,
        _: &mut MatchingContext<Self::Impl>,
    ) -> bool {
        false
    }

    fn apply_selector_flags(&self, _: ElementSelectorFlags) {}

    fn is_link(&self) -> bool {
        self.element().hyperlink_href().is_some()
    }

    fn is_html_slot_element(&self) -> bool {
        self.element().is_html_element("slot")
    }

    fn has_id(
        &self,
        id: &<Self::Impl as selectors::parser::SelectorImpl>::Identifier,
        case_sensitivity: CaseSensitivity,
    ) -> bool {
        self.element()
            .id()
            .is_some_and(|actual| case_sensitivity.eq(actual.as_bytes(), id.as_bytes()))
    }

    fn has_class(
        &self,
        name: &<Self::Impl as selectors::parser::SelectorImpl>::Identifier,
        case_sensitivity: CaseSensitivity,
    ) -> bool {
        self.element().attribute("class").is_some_and(|classes| {
            classes
                .split_ascii_whitespace()
                .any(|class| case_sensitivity.eq(class.as_bytes(), name.as_bytes()))
        })
    }

    fn has_custom_state(
        &self,
        state: &<Self::Impl as selectors::parser::SelectorImpl>::Identifier,
    ) -> bool {
        self.element().has_custom_state(state.as_ref())
    }

    fn imported_part(
        &self,
        name: &<Self::Impl as selectors::parser::SelectorImpl>::Identifier,
    ) -> Option<<Self::Impl as selectors::parser::SelectorImpl>::Identifier> {
        let inner = exported_part_inner_name(self.element().attribute("exportparts")?, name)?;
        Some(self.0.atom_cache.atom_ident(inner).clone())
    }

    fn is_part(&self, name: &<Self::Impl as selectors::parser::SelectorImpl>::Identifier) -> bool {
        self.element()
            .attribute("part")
            .is_some_and(|parts| parts.split_ascii_whitespace().any(|part| part == &**name))
    }

    fn is_empty(&self) -> bool {
        self.0.position.children().all(|child| match child.data() {
            NodeData::Element(_) => false,
            NodeData::Text(text) => text.data().is_empty(),
            _ => true,
        })
    }

    fn is_root(&self) -> bool {
        self.0
            .position
            .parent()
            .is_some_and(|parent| parent.data().as_document().is_some())
    }

    fn add_element_unique_hashes(&self, _: &mut BloomFilter) -> bool {
        false
    }
}

fn exported_part_inner_name<'a>(exportparts: &'a str, outer_name: &str) -> Option<&'a str> {
    for (inner, outer) in exported_part_mappings(exportparts) {
        if outer == outer_name {
            return Some(inner);
        }
    }
    None
}

fn exported_part_mappings(exportparts: &str) -> impl Iterator<Item = (&str, &str)> {
    exportparts.split(',').filter_map(parse_part_mapping)
}

fn is_css_ascii_whitespace(character: char) -> bool {
    matches!(character, '\t' | '\n' | '\x0C' | '\r' | ' ')
}

fn parse_part_mapping(input: &str) -> Option<(&str, &str)> {
    let input = input.trim_start_matches(is_css_ascii_whitespace);
    let first_end = input
        .char_indices()
        .find(|(_, character)| *character == ':' || is_css_ascii_whitespace(*character))
        .map(|(index, _)| index)
        .unwrap_or(input.len());
    let (first, input) = input.split_at(first_end);
    if first.is_empty() {
        return None;
    }

    let input = input.trim_start_matches(is_css_ascii_whitespace);
    if input.is_empty() {
        return Some((first, first));
    }
    let input = input.strip_prefix(':')?;
    let input = input.trim_start_matches(is_css_ascii_whitespace);
    let second_end = input
        .char_indices()
        .find(|(_, character)| *character == ':' || is_css_ascii_whitespace(*character))
        .map(|(index, _)| index)
        .unwrap_or(input.len());
    let (second, input) = input.split_at(second_end);
    if second.is_empty() {
        return None;
    }

    let input = input.trim_start_matches(is_css_ascii_whitespace);
    input.is_empty().then_some((first, second))
}

#[cfg(test)]
mod tests {
    use super::{exported_part_inner_name, exported_part_mappings, parse_part_mapping};

    #[test]
    fn exported_part_inner_name_maps_outer_names_to_inner_names() {
        assert_eq!(
            exported_part_inner_name("private: public, passthrough", "public"),
            Some("private")
        );
        assert_eq!(
            exported_part_inner_name("private: public, passthrough", "passthrough"),
            Some("passthrough")
        );
        assert_eq!(
            exported_part_inner_name("private: public, passthrough", "private"),
            None
        );
        assert_eq!(
            exported_part_inner_name("bad inner: public, private: bad outer", "public"),
            None
        );
    }

    #[test]
    fn exported_part_mappings_follow_css_shadow_parts_parsing() {
        assert_eq!(parse_part_mapping("inner"), Some(("inner", "inner")));
        assert_eq!(
            parse_part_mapping(" inner : outer "),
            Some(("inner", "outer"))
        );
        assert_eq!(parse_part_mapping("inner:outer"), Some(("inner", "outer")));
        assert_eq!(parse_part_mapping("inner outer"), None);
        assert_eq!(parse_part_mapping("inner:outer extra"), None);
        assert_eq!(parse_part_mapping("inner::outer"), None);
        assert_eq!(
            parse_part_mapping("inner:\touter"),
            Some(("inner", "outer"))
        );
        assert_eq!(
            parse_part_mapping("\ninner\t:\x0Couter\r"),
            Some(("inner", "outer"))
        );

        let mappings =
            exported_part_mappings("bad mapping, inner: outer, pass, :bad").collect::<Vec<_>>();
        assert_eq!(mappings, vec![("inner", "outer"), ("pass", "pass")]);
    }
}
