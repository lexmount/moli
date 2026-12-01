use std::{cell::OnceCell, collections::HashMap};

use std::rc::Rc;
use style::{properties::ComputedValues, servo_arc::Arc as ServoArc};
use taffy::{
    AlignContent, AlignItems, AlignSelf, BoxSizing, Contain, Dimension, Direction, FlexDirection,
    FlexWrap, GridAutoFlow, JustifyContent, LengthPercentage, LengthPercentageAuto, Rect, Size,
    TextAlign,
};

use crate::ResolvedLayoutStyle;

/// Reuse converted getters within one layout style pass.
#[derive(Default)]
pub struct LayoutNumericConversionCache {
    entries: HashMap<*const ComputedValues, ConversionEntry>,
    hits: usize,
}

struct ConversionEntry {
    // Keep the identity valid until the cache is dropped, including when
    // the constructing layout discards a temporary style.
    _computed: ServoArc<ComputedValues>,
    values: Rc<CachedConversions>,
}

impl LayoutNumericConversionCache {
    pub fn project(&mut self, computed: ServoArc<ComputedValues>) -> ResolvedLayoutStyle {
        use std::collections::hash_map::Entry;

        let values = match self.entries.entry(&*computed) {
            Entry::Occupied(entry) => {
                self.hits += 1;
                entry.get().values.clone()
            }
            Entry::Vacant(entry) => {
                let values = Rc::default();
                entry.insert(ConversionEntry {
                    _computed: computed.clone(),
                    values: Rc::clone(&values),
                });
                values
            }
        };
        ResolvedLayoutStyle::from_stylo_with_conversions(computed, Some(values))
    }

    pub fn cached_styles(&self) -> usize {
        self.entries.len()
    }

    pub fn hits(&self) -> usize {
        self.hits
    }
}

#[derive(Default)]
pub(in crate::style) struct CachedConversions {
    pub(super) size: OnceCell<Size<Dimension>>,
    pub(super) min_size: OnceCell<Size<LengthPercentageAuto>>,
    pub(super) max_size: OnceCell<Size<LengthPercentageAuto>>,
    pub(super) inset: OnceCell<Rect<LengthPercentageAuto>>,
    pub(super) margin: OnceCell<Rect<LengthPercentageAuto>>,
    pub(super) padding: OnceCell<Rect<LengthPercentage>>,
    pub(super) border: OnceCell<Rect<LengthPercentage>>,
    pub(super) box_sizing: OnceCell<BoxSizing>,
    pub(super) direction: OnceCell<Direction>,
    pub(super) contain: OnceCell<Contain>,
    pub(super) align_content: OnceCell<AlignContent>,
    pub(super) align_items: OnceCell<AlignItems>,
    pub(super) justify_content: OnceCell<JustifyContent>,
    pub(super) align_self: OnceCell<Option<AlignSelf>>,
    pub(super) justify_self: OnceCell<Option<AlignSelf>>,
    pub(super) justify_items: OnceCell<AlignItems>,
    pub(super) text_align: OnceCell<TextAlign>,
    pub(super) flex_direction: OnceCell<FlexDirection>,
    pub(super) flex_wrap: OnceCell<FlexWrap>,
    pub(super) flex_basis: OnceCell<Dimension>,
    pub(super) flex_grow: OnceCell<f32>,
    pub(super) flex_shrink: OnceCell<f32>,
    pub(super) flex_line_count: OnceCell<u16>,
    pub(super) gap: OnceCell<Size<LengthPercentage>>,
    pub(super) grid_auto_flow: OnceCell<GridAutoFlow>,
}
