//! Weakly held native resources for Canvas 2D contexts, Path2D and CanvasPattern.
//!
//! The isolate owns the table. Weak context handles remove entries on GC;
//! dropping the isolate also drops every remaining entry without needing GC.

use moli_canvas::{BitmapFont, CompositeOperation, DEFAULT_FONT, TextBaseline};
use moli_layout::{LayoutTransform2D, PaintLineCap, PaintLineJoin};
use moli_webapi_declare::WebApiInstance;
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use style::color::AbsoluteColor;

use super::backing_store::{canvas_owner_from_context, set_canvas_like_origin_clean};
use super::path::Canvas2dPathState;
use super::pattern::PatternState;
use crate::util::{get_private_object, get_private_value, set_private_value};

const CANVAS_STATE_SLOT: &str = "__moliCanvasState";
type StateStore = Rc<RefCell<CanvasStates>>;
pub(super) type Surface = Rc<RefCell<moli_canvas::surface::CanvasSurface>>;

#[derive(Default)]
struct CanvasStates {
    next_id: u64,
    entries: HashMap<u64, CanvasStateEntry>,
}

struct CanvasStateEntry {
    _owner: v8::Weak<v8::Object>,
    resource: CanvasResource,
}

enum CanvasResource {
    Drawing(DrawingState),
    Pattern(Rc<PatternState>),
}

#[derive(Clone, Copy)]
pub(super) enum StyleSlot {
    Fill,
    Stroke,
}

#[derive(Clone)]
pub(super) enum CanvasStyle {
    Color(AbsoluteColor),
    Pattern(Rc<PatternState>),
}

#[derive(Clone, Copy, Default, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
enum FontKerning {
    #[default]
    Auto,
    Normal,
    None,
}

#[derive(Clone, Copy, Default, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "camelCase")]
enum TextRendering {
    #[default]
    Auto,
    OptimizeSpeed,
    OptimizeLegibility,
    GeometricPrecision,
}

#[derive(Clone, Copy, Default, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
enum FontStretch {
    UltraCondensed,
    ExtraCondensed,
    Condensed,
    SemiCondensed,
    #[default]
    Normal,
    SemiExpanded,
    Expanded,
    ExtraExpanded,
    UltraExpanded,
}

#[derive(Clone, Copy, Default, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
enum FontVariantCaps {
    #[default]
    Normal,
    SmallCaps,
    AllSmallCaps,
    PetiteCaps,
    AllPetiteCaps,
    Unicase,
    TitlingCaps,
}

struct CanvasFont {
    source: String,
    bitmap: BitmapFont,
}

#[derive(Clone, Default)]
struct TextState {
    font: Option<Rc<CanvasFont>>,
    baseline: TextBaseline,
    stretch: FontStretch,
    caps: FontVariantCaps,
    kerning: FontKerning,
    rendering: TextRendering,
}

// Save and restore the parsed paint values as a unit. Keep Web IDL
// doubles intact until a draw needs an f32 representation.
#[derive(Clone)]
pub(super) struct PaintState {
    fill: CanvasStyle,
    stroke: CanvasStyle,
    pub(super) alpha: f64,
    pub(super) operation: CompositeOperation,
    pub(super) line_width: f64,
    pub(super) line_cap: PaintLineCap,
    pub(super) line_join: PaintLineJoin,
    pub(super) miter_limit: f64,
    pub(super) dash_offset: f64,
    pub(super) dash: Option<Rc<[f64]>>,
}

impl Default for PaintState {
    fn default() -> Self {
        Self {
            fill: CanvasStyle::Color(AbsoluteColor::BLACK),
            stroke: CanvasStyle::Color(AbsoluteColor::BLACK),
            alpha: 1.0,
            operation: CompositeOperation::SourceOver,
            line_width: 1.0,
            line_cap: PaintLineCap::Butt,
            line_join: PaintLineJoin::Miter,
            miter_limit: 10.0,
            dash_offset: 0.0,
            dash: None,
        }
    }
}

struct DrawingState {
    surface: Option<Surface>,
    path: Rc<RefCell<Canvas2dPathState>>,
    saved: Vec<SavedDrawingState>,
    // Alternate labels often switch between two fonts. The absolute bitmap
    // size depends only on the shorthand, so the last font is safe to reuse.
    previous_font: Option<Rc<CanvasFont>>,
    paint: PaintState,
    text: TextState,
}

struct SavedDrawingState {
    transform: LayoutTransform2D,
    paint: PaintState,
    text: TextState,
}

macro_rules! text_hint {
    ($field:ident, $ty:ty, $get:ident, $set:ident) => {
        pub(in crate::context_bootstrap) fn $get<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            instance: WebApiInstance<'s>,
            _args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            let token: &'static str =
                with_canvas_state(scope, instance.target(), |state| state.text.$field.into());
            rv.set(crate::util::v8str(scope, token).into());
        }

        pub(in crate::context_bootstrap) fn $set<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            instance: WebApiInstance<'s>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            if let Some(value) = args.get(0).to_string(scope)
                && let Ok(hint) = value.to_rust_string_lossy(scope).parse::<$ty>()
            {
                with_canvas_state(scope, instance.target(), |state| state.text.$field = hint);
            }
        }
    };
}

text_hint!(
    kerning,
    FontKerning,
    font_kerning_getter,
    font_kerning_setter
);
text_hint!(
    rendering,
    TextRendering,
    text_rendering_getter,
    text_rendering_setter
);

text_hint!(
    stretch,
    FontStretch,
    font_stretch_getter,
    font_stretch_setter
);
text_hint!(
    caps,
    FontVariantCaps,
    font_variant_caps_getter,
    font_variant_caps_setter
);

impl PaintState {
    pub(super) fn style(&self, slot: StyleSlot) -> &CanvasStyle {
        match slot {
            StyleSlot::Fill => &self.fill,
            StyleSlot::Stroke => &self.stroke,
        }
    }

    fn style_mut(&mut self, slot: StyleSlot) -> &mut CanvasStyle {
        match slot {
            StyleSlot::Fill => &mut self.fill,
            StyleSlot::Stroke => &mut self.stroke,
        }
    }
}

fn state_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    get_private_value(scope, object, CANVAS_STATE_SLOT)
        .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
        .map(|value| value.u64_value().0)
}

fn register<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    resource: CanvasResource,
) -> u64 {
    let store = if let Some(store) = scope.get_slot::<StateStore>() {
        store.clone()
    } else {
        let store = StateStore::default();
        scope.set_slot(store.clone());
        store
    };
    let id = {
        let mut store = store.borrow_mut();
        store.next_id = store
            .next_id
            .checked_add(1)
            .expect("canvas state identity exhausted");
        store.next_id
    };
    let weak_store = Rc::downgrade(&store);
    let owner = v8::Weak::with_finalizer(
        scope,
        object,
        Box::new(move |_| {
            if let Some(store) = weak_store.upgrade() {
                store.borrow_mut().entries.remove(&id);
            }
        }),
    );
    store.borrow_mut().entries.insert(
        id,
        CanvasStateEntry {
            _owner: owner,
            resource,
        },
    );
    set_private_value(
        scope,
        object,
        CANVAS_STATE_SLOT,
        v8::BigInt::new_from_u64(scope, id).into(),
    );
    id
}

fn with_canvas_state<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    update: impl FnOnce(&mut DrawingState) -> T,
) -> T {
    let id = state_id(scope, object).unwrap_or_else(|| {
        register(
            scope,
            object,
            CanvasResource::Drawing(DrawingState {
                surface: None,
                path: Rc::default(),
                saved: Vec::new(),
                previous_font: None,
                paint: PaintState::default(),
                text: TextState::default(),
            }),
        )
    });
    let mut store = scope.get_slot::<StateStore>().unwrap().borrow_mut();
    let entry = store.entries.get_mut(&id).expect("live canvas object");
    let CanvasResource::Drawing(state) = &mut entry.resource else {
        unreachable!("only contexts and paths have drawing state")
    };
    update(state)
}

#[cfg(feature = "webgl")]
pub(super) fn gpu_canvas_enabled() -> bool {
    static REQUESTED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("MOLI_CANVAS_2D_BACKEND").as_deref() == Ok("gpu")
    });
    moli_webgl::enabled() && *REQUESTED
}

pub(super) fn canvas_surface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    size: Option<(u32, u32)>,
) -> Option<Surface> {
    with_canvas_state(scope, context, |state| {
        if let Some((width, height)) = size {
            state.surface.get_or_insert_with(|| {
                use moli_canvas::surface::CanvasSurface;
                #[cfg(feature = "webgl")]
                if gpu_canvas_enabled() {
                    return Rc::new(RefCell::new(CanvasSurface::for_texture(width, height)));
                }
                Rc::new(RefCell::new(CanvasSurface::new(width, height)))
            });
        }
        state.surface.clone()
    })
}

pub(super) fn canvas_path_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Rc<RefCell<Canvas2dPathState>> {
    with_canvas_state(scope, object, |state| state.path.clone())
}

pub(super) fn register_pattern<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    pattern: PatternState,
) {
    register(scope, object, CanvasResource::Pattern(Rc::new(pattern)));
}

pub(super) fn pattern_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Rc<PatternState>> {
    let id = state_id(scope, object)?;
    let store = scope.get_slot::<StateStore>()?.borrow();
    match &store.entries.get(&id)?.resource {
        CanvasResource::Pattern(pattern) => Some(pattern.clone()),
        CanvasResource::Drawing(_) => None,
    }
}

// Coerce JS arguments before entering this closure. Coercion can run
// script that changes the same context, including restoring saved state.
pub(super) fn with_paint_state<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    update: impl FnOnce(&mut PaintState) -> T,
) -> T {
    with_canvas_state(scope, context, |state| update(&mut state.paint))
}

impl StyleSlot {
    const fn pattern_key(self) -> &'static str {
        match self {
            Self::Fill => "__moliFillPattern",
            Self::Stroke => "__moliStrokePattern",
        }
    }

    pub(super) fn pattern_object<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        get_private_object(scope, context, self.pattern_key())
    }

    // Only the V8 context keeps the wrapper alive. Drawing uses the native
    // style directly, including any subsequent changes to its transform.
    pub(super) fn set_pattern<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
        object: v8::Local<'s, v8::Object>,
    ) {
        let Some(pattern) = pattern_state(scope, object) else {
            return;
        };
        if !pattern.origin_clean
            && let Some(canvas) = canvas_owner_from_context(scope, context)
        {
            set_canvas_like_origin_clean(scope, canvas, false);
        }
        set_private_value(scope, context, self.pattern_key(), object.into());
        with_canvas_state(scope, context, |state| {
            *state.paint.style_mut(self) = CanvasStyle::Pattern(pattern)
        });
    }

    pub(super) fn set_color<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
        color: AbsoluteColor,
    ) {
        let old = with_canvas_state(scope, context, |state| {
            std::mem::replace(state.paint.style_mut(self), CanvasStyle::Color(color))
        });
        if matches!(old, CanvasStyle::Pattern(_)) {
            set_private_value(scope, context, self.pattern_key(), v8::null(scope).into());
        }
    }
}

pub(super) fn canvas_font<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::String>> {
    let font = with_canvas_state(scope, context, |state| state.text.font.clone());
    super::v8_string(
        scope,
        font.as_ref().map_or(DEFAULT_FONT, |font| &font.source),
    )
}

pub(super) fn canvas_font_and_baseline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> (BitmapFont, TextBaseline) {
    with_canvas_state(scope, context, |state| {
        let bitmap = state
            .text
            .font
            .as_ref()
            .map(|font| font.bitmap)
            .unwrap_or_default();
        (bitmap, state.text.baseline)
    })
}

pub(super) fn set_canvas_font<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    source: String,
) {
    with_canvas_state(scope, context, |state| {
        let matches = |font: &Rc<CanvasFont>| font.source == source;
        if state.text.font.as_ref().is_some_and(matches) {
            return;
        }
        if state.previous_font.as_ref().is_some_and(matches) {
            std::mem::swap(&mut state.text.font, &mut state.previous_font);
            return;
        }
        let bitmap = moli_css_parse::absolute_font_size_px(&source)
            .map(BitmapFont::from_size_px)
            .unwrap_or_default();
        state.previous_font = state
            .text
            .font
            .replace(Rc::new(CanvasFont { source, bitmap }));
    });
}

pub(super) fn set_canvas_text_baseline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    baseline: TextBaseline,
) {
    with_canvas_state(scope, context, |state| state.text.baseline = baseline);
}

// Keep JS objects (including pattern wrappers) reachable only through the
// context. Each private frame links to its predecessor via the final slot.
const SAVED_STATE: &str = "__moliCanvasSavedState";
const DRAWING_SLOTS: [&str; 5] = [
    super::CANVAS_CONTEXT_IMAGE_SMOOTHING_ENABLED_SLOT,
    super::CANVAS_CONTEXT_IMAGE_SMOOTHING_QUALITY_SLOT,
    StyleSlot::Fill.pattern_key(),
    StyleSlot::Stroke.pattern_key(),
    SAVED_STATE,
];

pub(super) fn save_canvas_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    let values = DRAWING_SLOTS.map(|slot| {
        get_private_value(scope, context, slot).unwrap_or_else(|| v8::undefined(scope).into())
    });
    let frame = v8::Array::new_with_elements(scope, &values);
    set_private_value(scope, context, SAVED_STATE, frame.into());
    with_canvas_state(scope, context, |state| {
        // The default path and the bitmap survive restore(). Only the
        // transform used when adding future segments belongs to the stack.
        state.saved.push(SavedDrawingState {
            transform: state.path.borrow().transform(),
            paint: state.paint.clone(),
            text: state.text.clone(),
        });
    });
}

pub(super) fn restore_canvas_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    let Some(frame) = get_private_object(scope, context, SAVED_STATE) else {
        return;
    };
    for (index, slot) in DRAWING_SLOTS.iter().enumerate() {
        let value = frame
            .get_index(scope, index as u32)
            .expect("private canvas state slot");
        set_private_value(scope, context, slot, value);
    }
    with_canvas_state(scope, context, |state| {
        let saved = state.saved.pop().expect("matching native canvas frame");
        let [a, b, c, d, e, f] = saved.transform.coefficients;
        state.path.borrow_mut().set_transform(a, b, c, d, e, f);
        state.paint = saved.paint;
        state.text = saved.text;
    });
}

pub(super) fn reset_canvas_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    if get_private_value(scope, context, CANVAS_STATE_SLOT).is_some() {
        set_private_value(scope, context, SAVED_STATE, v8::undefined(scope).into());
        for style in [StyleSlot::Fill, StyleSlot::Stroke] {
            set_private_value(scope, context, style.pattern_key(), v8::null(scope).into());
        }
        with_canvas_state(scope, context, |state| {
            state.surface = None;
            state.saved.clear();
            state.previous_font = None;
            *state.path.borrow_mut() = Canvas2dPathState::default();
            state.paint = PaintState::default();
            state.text = TextState::default();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_state_is_reclaimed_with_context_gc_and_isolate_destruction() {
        moli_v8_test_util::ensure_v8();
        let state = {
            let mut isolate = v8::Isolate::new(Default::default());
            let state = {
                let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
                let scope = &mut scope.init();
                let context = v8::Context::new(scope, Default::default());
                let scope = &mut v8::ContextScope::new(scope, context);
                let object = v8::Object::new(scope);
                let state = canvas_path_state(scope, object);
                state.borrow_mut().rect(0.0, 0.0, 10.0, 10.0);
                assert!(Rc::ptr_eq(&state, &canvas_path_state(scope, object)));
                Rc::downgrade(&state)
            };
            isolate.low_memory_notification();
            assert!(state.upgrade().is_none(), "GC must drop native path data");
            assert!(
                isolate
                    .get_slot::<StateStore>()
                    .unwrap()
                    .borrow()
                    .entries
                    .is_empty()
            );

            let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let object = v8::Object::new(scope);
            Rc::downgrade(&canvas_path_state(scope, object))
        };
        assert!(
            state.upgrade().is_none(),
            "isolate teardown must not depend on GC"
        );
    }
}
