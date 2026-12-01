use std::{
    collections::VecDeque,
    fmt,
    ops::{Deref, DerefMut},
    rc::Rc,
};

use style::{Atom, properties::ComputedValues, servo_arc::Arc as ServoArc};
use taffy::{Display, Style};

use super::{NumericStyleStorage, ResolvedLayoutStyle};

/// Taffy's projection owns a reference to any Stylo calc allocation that its
/// compact length values point into. Box-local adjustments use copy on write.
#[derive(Clone)]
pub(crate) struct NumericLayoutStyle(Rc<NumericLayoutStyleData>);

#[derive(Clone)]
struct NumericLayoutStyleData {
    style: Style<Atom>,
    _computed: Option<ServoArc<ComputedValues>>,
}

impl NumericLayoutStyle {
    pub(super) fn new(style: Style<Atom>, computed: Option<ServoArc<ComputedValues>>) -> Self {
        Self(Rc::new(NumericLayoutStyleData {
            style,
            _computed: computed,
        }))
    }

    pub(crate) fn text_leaf() -> Self {
        thread_local! {
            static TEXT_LEAF: NumericLayoutStyle = NumericLayoutStyle::new(
                Style {
                    display: Display::Block,
                    ..Style::default()
                },
                None,
            );
        }
        TEXT_LEAF.with(Clone::clone)
    }

    pub(super) fn matches_values(&self, style: &Style<Atom>) -> bool {
        let previous = self.as_ref();
        previous == style
            && previous.scrollbar_width.to_bits() == style.scrollbar_width.to_bits()
            && previous.flex_grow.to_bits() == style.flex_grow.to_bits()
            && previous.flex_shrink.to_bits() == style.flex_shrink.to_bits()
            && previous.aspect_ratio.map(f32::to_bits) == style.aspect_ratio.map(f32::to_bits)
    }

    pub(super) fn is_shared(&self) -> bool {
        // A private projection can release its old computed backing on repaint.
        Rc::strong_count(&self.0) > 1
    }
}

impl fmt::Debug for NumericLayoutStyle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.deref().fmt(formatter)
    }
}

impl Deref for NumericLayoutStyle {
    type Target = Style<Atom>;

    fn deref(&self) -> &Self::Target {
        &self.0.style
    }
}

impl DerefMut for NumericLayoutStyle {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut Rc::make_mut(&mut self.0).style
    }
}

impl AsRef<Style<Atom>> for NumericLayoutStyle {
    fn as_ref(&self) -> &Style<Atom> {
        self.deref()
    }
}

/// Reuses equivalent Taffy values during a layout style pass. The full Stylo
/// style remains attached to each box for inherited values, CSSOM, and paint.
#[derive(Default)]
pub struct LayoutNumericStyleCache {
    styles: VecDeque<NumericLayoutStyle>,
    hits: usize,
}

impl LayoutNumericStyleCache {
    pub fn project(&mut self, computed: ServoArc<ComputedValues>) -> ResolvedLayoutStyle {
        ResolvedLayoutStyle::from_stylo_with_storage(computed, NumericStyleStorage::Intern(self))
    }

    pub fn hits(&self) -> usize {
        self.hits
    }

    pub(super) fn intern(
        &mut self,
        style: Style<Atom>,
        computed: Option<ServoArc<ComputedValues>>,
    ) -> NumericLayoutStyle {
        // Keep only a bounded window. When styles are unique, the projection
        // still has only the storage needed by the boxes that use it.
        const CAPACITY: usize = 32;
        if let Some(index) = self
            .styles
            .iter()
            .rposition(|previous| previous.matches_values(&style))
        {
            let shared = self.styles.remove(index).expect("matched numeric style");
            self.styles.push_back(shared.clone());
            self.hits += 1;
            return shared;
        }
        let value = NumericLayoutStyle::new(style, computed);
        if self.styles.len() == CAPACITY {
            self.styles.pop_front();
        }
        self.styles.push_back(value.clone());
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repaint_replaces_a_private_numeric_projection() {
        use style::{properties::style_structs::Font, values::computed::Color};

        let computed = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let mut painted = (*computed).clone();
        painted
            .mutate_background()
            .set_background_color(Color::BLACK);
        let old = ResolvedLayoutStyle::from_stylo(computed);
        let mut next = ResolvedLayoutStyle::from_stylo_for_repaint(ServoArc::new(painted), &old);

        assert!(old.prepare_repaint_style(&mut next));
        assert!(!Rc::ptr_eq(&old.taffy.0, &next.taffy.0));
    }

    #[test]
    fn an_equivalent_projection_can_be_shared_and_modified_independently() {
        let mut cache = LayoutNumericStyleCache::default();
        let baseline = cache.intern(Style::default(), None);
        let mut reused = cache.intern(Style::default(), None);
        assert!(Rc::ptr_eq(&baseline.0, &reused.0));
        reused.display = Display::None;
        assert_ne!(reused.display, baseline.display);
        assert!(Rc::ptr_eq(
            &baseline.0,
            &cache.intern(Style::default(), None).0
        ));
    }
}
