use super::{DomHost, Element, FocusTarget, NativeNodeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinearFocusGroupBehavior {
    Toolbar,
    TabList,
    RadioGroup,
    ListBox,
    Menu,
    MenuBar,
    Feed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusGroup {
    OptOut,
    Grid,
    NativeMenu,
    Linear {
        behavior: LinearFocusGroupBehavior,
        inline: bool,
        block: bool,
        wrap: bool,
        nomemory: bool,
    },
}

impl Element {
    /// The first recognized behavior supplies the defaults. Modifiers can
    /// occur on either side, and an explicit opt-out takes precedence.
    pub fn focusgroup(&self) -> Option<FocusGroup> {
        use LinearFocusGroupBehavior::*;
        let value = self.attribute_ns("", "focusgroup")?.to_ascii_lowercase();
        let tokens = value.split_ascii_whitespace();
        let has = |needle: &str| tokens.clone().any(|token| token == needle);
        if has("none") {
            return Some(FocusGroup::OptOut);
        }
        let mut inline = has("inline");
        let mut block = has("block");
        for token in tokens.clone() {
            let (behavior, default_inline, default_block, default_wrap) = match token {
                "toolbar" => (Toolbar, true, false, false),
                "tablist" => (TabList, true, false, true),
                "radiogroup" => (RadioGroup, true, true, true),
                "listbox" => (ListBox, false, true, false),
                "menu" => (Menu, false, true, true),
                "menubar" => (MenuBar, true, false, true),
                "feed" => (Feed, false, true, false),
                "grid" => return Some(FocusGroup::Grid),
                _ => continue,
            };
            if !inline && !block {
                inline = default_inline;
                block = default_block;
            }
            return Some(FocusGroup::Linear {
                behavior,
                inline,
                block,
                wrap: !has("nowrap") && (has("wrap") || default_wrap),
                nomemory: has("nomemory"),
            });
        }
        None
    }
}

impl DomHost {
    /// A nested owner can itself be an outer item. An opt-out excludes
    /// the element and its descendants. The flat-tree walk stops at a
    /// top-layer element, which may own a group of its own.
    pub fn focusgroup_owner(&self, target: FocusTarget) -> Option<(NativeNodeId, FocusGroup)> {
        self.find_focusgroup_owner(target, None)
    }

    /// A menu supplies directional navigation for its own items without
    /// implicitly adding a focusgroup for Tab order or role inference.
    pub fn directional_focusgroup_owner(
        &self,
        target: FocusTarget,
    ) -> Option<(NativeNodeId, FocusGroup)> {
        self.find_focusgroup_owner(target, self.dom().menu_item_owner(target.anchor()))
    }

    fn find_focusgroup_owner(
        &self,
        target: FocusTarget,
        menu: Option<NativeNodeId>,
    ) -> Option<(NativeNodeId, FocusGroup)> {
        for node in self.focus_within_ancestors(Some(target.anchor())) {
            let Some(group) = self
                .element(node)?
                .focusgroup()
                .or((menu == Some(node)).then_some(FocusGroup::NativeMenu))
            else {
                continue;
            };
            if group == FocusGroup::OptOut {
                return None;
            }
            if target != FocusTarget::Element(node) {
                return Some((node, group));
            }
        }
        None
    }
}
