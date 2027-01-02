use crate::NodeId;

/// Final computed facts needed by AX. The renderer owns style observation;
/// accessibility never reads CSS declarations or published layout boxes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessibilityStyle {
    pub display_none: bool,
    pub visibility_visible: bool,
    pub hides_contents: bool,
    pub block_level: bool,
    pub atomic_inline: bool,
}

/// Generated text in logical order, before accessible name whitespace folding.
#[derive(Default)]
pub struct AccessibilityGeneratedText {
    pub before: String,
    pub after: String,
}

/// Reads from one synchronous style observation. A missing required style
/// makes the AX request unavailable; it must not become a visible default.
pub trait AccessibilityStyleSource {
    fn element_style(&mut self, node_id: NodeId) -> Option<AccessibilityStyle>;

    fn element_style_with_generated_text(
        &mut self,
        node_id: NodeId,
    ) -> Option<(AccessibilityStyle, AccessibilityGeneratedText)> {
        Some((
            self.element_style(node_id)?,
            AccessibilityGeneratedText::default(),
        ))
    }
}

pub struct AccessibilityInput<'a> {
    pub(super) styles: &'a mut dyn AccessibilityStyleSource,
    pub(super) frame_state: AccessibilityFrameState,
    pub(super) is_form_associated_custom_element: &'a dyn Fn(NodeId) -> bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessibilityFrameState {
    Active,
    Inert,
}

impl<'a> AccessibilityInput<'a> {
    pub fn new(
        styles: &'a mut dyn AccessibilityStyleSource,
        frame_state: AccessibilityFrameState,
    ) -> Self {
        Self {
            styles,
            frame_state,
            is_form_associated_custom_element: &|_| false,
        }
    }

    /// Custom element definitions are owned by the renderer's document registry.
    pub fn with_form_associated_custom_elements(
        mut self,
        matches: &'a dyn Fn(NodeId) -> bool,
    ) -> Self {
        self.is_form_associated_custom_element = matches;
        self
    }
}
