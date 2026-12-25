mod ax_dom;
mod ax_menu;
mod ax_node;
mod ax_projection;
mod ax_properties;
mod ax_roles;
mod ax_styles;
mod ax_tree;

pub use ax_node::{AccessibilityNode, AccessibilityNodeId, AccessibilityValue};
pub use ax_styles::{
    AccessibilityFrameState, AccessibilityGeneratedText, AccessibilityInput, AccessibilityStyle,
    AccessibilityStyleSource,
};

pub use ax_tree::{
    AccessibilityRequest, accessibility_nodes_for_document, accessibility_payloads_for_document,
    computed_accessible_name, computed_accessible_role,
};

#[cfg(test)]
mod tests;
