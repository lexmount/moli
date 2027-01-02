use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use super::super::editing_caret::{InlineWhitespaceNeighbors, is_collapsible_space};
use super::block_selection::{
    is_inline_node, node_edges, ordered_selection, outward_boundary, selection_overlap,
};
use super::bookmarks::{
    SelectionBookmark, move_children_preserving_ranges, restore_editing_selection,
    split_bookmarked_element, split_bookmarked_text,
};
use super::line_break::{
    allows_inline_editing_content, collapses_white_space, is_inline_container,
};
use super::{
    boundary_at_ancestor_edge, copy_editing_element, create_editing_element,
    editing_boundary_length, fragment_insertion_point, is_prohibited_paragraph_child, is_text,
    lift_editing_boundary, range_insert_node_at_boundary, unwrap_editing_element,
};
use crate::context_bootstrap::{selection::selection_range, selection_value_for_window};
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::{
    ContentEditableState, DomHost, DomStringValue, Element, Node, parse_html_legacy_font_size,
};
use crate::native_bridge::document::{XHTML_NS, node_has_rich_editing_host};
use crate::native_bridge::element::{
    StyleObservation, raw_inline_style_property_value, set_style_property_from_object,
    style_for_element_handle,
};
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};
use crate::style_engine::{ComputedDisplayKind, ComputedWhiteSpaceCollapseKind};
use crate::util::node_wrapper_from_handle;
use style::color::{ColorFlags, ColorSpace};
use style::computed_values::text_decoration_style::T as TextDecorationStyle;
use style::properties::{ComputedValues, LonghandId, PropertyDeclaration, PropertyDeclarationId};
use style::servo_arc::Arc as ServoArc;
use style::values::computed::{
    Image, Length,
    font::{FontStyle, FontWeight},
    text::TextDecorationLine,
};
use style::values::generics::text::GenericTextDecorationLength;
use style::values::specified::font::{FontSize, FontSizeKeyword};
use style_traits::ToCss;

const TEXT_DECORATION: &str = "text-decoration";
const TEXT_DECORATION_LINE: &str = "text-decoration-line";
const DECORATION_APPEARANCE: [&str; 3] = [
    "text-decoration-style",
    "text-decoration-color",
    "text-decoration-thickness",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditingInlineStyle {
    Bold,
    Italic,
    Underline,
    StrikeThrough,
    Subscript,
    Superscript,
}

impl EditingInlineStyle {
    const INDEPENDENT_TOGGLES: [Self; 4] = [
        Self::Bold,
        Self::Italic,
        Self::Underline,
        Self::StrikeThrough,
    ];

    fn property(self) -> &'static str {
        match self {
            Self::Bold => "font-weight",
            Self::Italic => "font-style",
            Self::Underline | Self::StrikeThrough => TEXT_DECORATION,
            Self::Subscript | Self::Superscript => "vertical-align",
        }
    }

    fn value(self, enabled: bool) -> &'static str {
        match (self, enabled) {
            (Self::Bold, true) => "bold",
            (Self::Italic, true) => "italic",
            (Self::Underline, true) => "underline",
            (Self::StrikeThrough, true) => "line-through",
            (Self::Underline | Self::StrikeThrough, false) => "none",
            (Self::Subscript, true) => "sub",
            (Self::Superscript, true) => "super",
            (Self::Subscript | Self::Superscript, false) => "baseline",
            (_, false) => "normal",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Bold => "b",
            Self::Italic => "i",
            Self::Underline => "u",
            Self::StrikeThrough => "strike",
            Self::Subscript => "sub",
            Self::Superscript => "sup",
        }
    }

    fn semantic_tag(self, node: &Node) -> Option<&'static str> {
        if node.is_html_element_named(self.tag()) {
            return Some(self.tag());
        }
        let alias = match self {
            Self::Bold => "strong",
            Self::Italic => "em",
            Self::StrikeThrough => "s",
            _ => return None,
        };
        node.is_html_element_named(alias).then_some(alias)
    }

    fn is_semantic(self, node: &Node) -> bool {
        self.semantic_tag(node).is_some()
    }

    fn decoration_line(self) -> Option<TextDecorationLine> {
        match self {
            Self::Underline => Some(TextDecorationLine::UNDERLINE),
            Self::StrikeThrough => Some(TextDecorationLine::LINE_THROUGH),
            _ => None,
        }
    }

    fn script_position(self) -> Option<ScriptPosition> {
        match self {
            Self::Subscript => Some(ScriptPosition::Subscript),
            Self::Superscript => Some(ScriptPosition::Superscript),
            _ => None,
        }
    }

    fn is_active(self, observation: &mut StyleObservation<'_>, node: DomHandle) -> bool {
        if let Some(position) = self.script_position() {
            return ScriptPosition::effective(observation, node) == position;
        }
        let runtime = observation.runtime();
        let dom = runtime.dom_host();
        let element = if is_text(runtime, node) {
            dom.parent_node(node)
        } else {
            Some(node)
        };
        if let Some(line) = self.decoration_line() {
            // The editing command checks decorations contributed by ancestor
            // elements as well as the selected text's immediate parent.
            return std::iter::successors(element, |&element| dom.parent_node(element))
                .take_while(|&element| dom.node(element).and_then(Node::as_element).is_some())
                .any(|element| computed_decoration_lines(observation, element).contains(line));
        }
        element
            .and_then(|element| observation.read(element).computed_values())
            .is_some_and(|style| {
                let font = style.get_font();
                match self {
                    Self::Bold => font.font_weight.is_bold(),
                    Self::Italic => font.font_style != FontStyle::NORMAL,
                    _ => unreachable!(),
                }
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptPosition {
    Baseline,
    Subscript,
    Superscript,
    Mixed,
}

impl ScriptPosition {
    fn specified(node: &Node) -> Option<Self> {
        if node.is_html_element_named("sub") {
            Some(Self::Subscript)
        } else if node.is_html_element_named("sup") {
            Some(Self::Superscript)
        } else {
            None
        }
    }

    fn effective(observation: &mut StyleObservation<'_>, node: DomHandle) -> Self {
        let runtime = observation.runtime();
        let dom = runtime.dom_host();
        let mut position = Self::Baseline;
        // Only the semantic wrappers contribute to the command state.
        for element in std::iter::successors(inline_style_element(runtime, node), |&element| {
            dom.parent_node(element)
        }) {
            if !observation
                .read(element)
                .rendered_style_facts()
                .is_some_and(|style| is_inline_container(style.display))
            {
                break;
            }
            let Some(specified) = dom.node(element).and_then(Self::specified) else {
                continue;
            };
            if position != Self::Baseline && position != specified {
                return Self::Mixed;
            }
            position = specified;
        }
        position
    }

    fn change(self) -> InlineStyleChange<'static> {
        match self {
            Self::Baseline => InlineStyleChange::Toggle(EditingInlineStyle::Subscript, false),
            Self::Subscript => InlineStyleChange::Toggle(EditingInlineStyle::Subscript, true),
            Self::Superscript => InlineStyleChange::Toggle(EditingInlineStyle::Superscript, true),
            Self::Mixed => unreachable!("a typing override has one script position"),
        }
    }
}

fn computed_decoration_lines(
    observation: &mut StyleObservation<'_>,
    node: DomHandle,
) -> TextDecorationLine {
    observation
        .read(node)
        .computed_values()
        .map_or(TextDecorationLine::NONE, |style| {
            style.clone_text_decoration_line()
        })
}

fn has_default_decoration_appearance(style: &ComputedValues) -> bool {
    style.clone_text_decoration_color().is_currentcolor()
        && style.clone_text_decoration_style() == TextDecorationStyle::Solid
        && matches!(
            style.clone_text_decoration_thickness(),
            GenericTextDecorationLength::Auto
        )
}

struct DeclaredDecoration {
    lines: TextDecorationLine,
    important: bool,
    simple_shorthand: bool,
    standalone_line: bool,
    appearance: String,
}

impl DeclaredDecoration {
    fn read(runtime: &PageScriptHost, node: DomHandle) -> Option<Self> {
        let attribute = runtime
            .dom_host()
            .dom()
            .find_attribute_ns(node, None, "style")?;
        let cssom = runtime.element_inline_style_declaration_state(node);
        let parsed;
        let declaration = if let Some(state) = &cssom {
            &state.block
        } else {
            parsed = moli_css_parse::parse_declaration_block(attribute.value());
            &parsed
        };
        let line_block = declaration
            .select_properties([TEXT_DECORATION_LINE])?
            .into_inner();
        let (PropertyDeclaration::TextDecorationLine(lines), priority) = line_block.get(
            PropertyDeclarationId::Longhand(LonghandId::TextDecorationLine),
        )?
        else {
            return None;
        };
        let simple_shorthand = declaration
            .property_value(TEXT_DECORATION)
            .is_some_and(|value| value == lines.to_css_string());
        let appearance = if simple_shorthand {
            String::new()
        } else {
            let properties = DECORATION_APPEARANCE
                .into_iter()
                .filter(|name| declaration.property_is_declared(name));
            declaration
                .select_properties(properties)
                .map_or_else(String::new, |block| block.css_text())
        };
        // A bare shorthand expands to the line and the initial appearance
        // longhands. Extending a span must not carry other declarations along.
        let standalone_line = !priority.important()
            && (declaration.len() == 1
                || simple_shorthand && declaration.len() == 1 + DECORATION_APPEARANCE.len());
        Some(Self {
            lines: *lines,
            important: priority.important(),
            simple_shorthand,
            standalone_line,
            appearance,
        })
    }

    fn retained_declaration(&self, line: TextDecorationLine) -> Option<String> {
        if self.appearance.is_empty() && !self.important {
            return None;
        }
        let priority = if self.important { " !important" } else { "" };
        Some(format!(
            "{TEXT_DECORATION_LINE}: {}{priority}; {}",
            line.to_css_string(),
            self.appearance,
        ))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditingInlineProperty {
    FontFamily,
    FontSize,
    Color,
    BackgroundColor,
}

impl EditingInlineProperty {
    const ALL: [Self; 4] = [
        Self::FontFamily,
        Self::FontSize,
        Self::Color,
        Self::BackgroundColor,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::FontFamily => "font-family",
            Self::FontSize => "font-size",
            Self::Color => "color",
            Self::BackgroundColor => "background-color",
        }
    }

    fn font_attribute(self) -> Option<&'static str> {
        match self {
            Self::FontFamily => Some("face"),
            Self::FontSize => Some("size"),
            Self::Color => Some("color"),
            Self::BackgroundColor => None,
        }
    }

    fn parse(self, input: &str) -> Option<EditingPropertyValue> {
        if self == Self::FontSize {
            let input = input.trim_ascii();
            // The command requires a number before interpreting its integer prefix.
            input.parse::<f64>().ok()?;
            if input.split(['e', 'E']).next()?.ends_with('.') {
                return None;
            }
            let size = parse_html_legacy_font_size(input)?;
            return Some(EditingPropertyValue {
                css_value: Arc::from(FontSize::from_html_size(size).to_css_string()),
                attribute_value: Some(Arc::from(size.to_string())),
                compare_specified: false,
                clears_background: false,
            });
        }
        let parse = |input: &str| {
            style::moli_declaration_block::with_detached_style_context(|context| {
                moli_css_parse::ParsedCssomProperty::parse(self.name(), input, false, context)
            })
        };
        let property = parse(input).or_else(|| {
            let bare = input.trim_ascii();
            if self == Self::FontFamily
                || !matches!(bare.len(), 3 | 6)
                || !bare.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return None;
            }
            parse(&format!("#{bare}"))
        })?;
        let mut css_value = property.value()?;
        if css_value.is_empty() {
            return None;
        }
        let (attribute_value, compare_specified, clears_background) = if self == Self::FontFamily {
            let compare_specified = property.has_unresolved_value()
                || matches!(
                    css_value.as_str(),
                    "inherit" | "initial" | "unset" | "revert" | "revert-layer"
                );
            (
                (!compare_specified).then(|| Arc::<str>::from(css_value.as_str())),
                compare_specified,
                false,
            )
        } else if let Some(color) = moli_css_parse::parse_absolute_css_color(&css_value) {
            let attribute_value = if self == Self::Color
                && color.color_space == ColorSpace::Srgb
                && color.flags.contains(ColorFlags::IS_LEGACY_SRGB)
                && color.alpha() == Some(1.0)
            {
                moli_css_parse::parse_css_color_to_opaque_srgb_hex(&css_value).map(Arc::from)
            } else {
                None
            };
            css_value = color.to_css_string();
            (
                attribute_value,
                false,
                self == Self::BackgroundColor && color.alpha() == Some(0.0),
            )
        } else {
            (None, true, false)
        };
        Some(EditingPropertyValue {
            css_value: Arc::from(css_value),
            attribute_value,
            compare_specified,
            clears_background,
        })
    }

    fn typing_value(
        self,
        observation: &mut StyleObservation<'_>,
        node: DomHandle,
        parent: DomHandle,
        value: String,
    ) -> Option<EditingPropertyValue> {
        if self != Self::FontSize {
            return self.parse(&value);
        }
        // Switching to monospace can change the pixel size of an inherited
        // keyword. Restoring the family already restores that size.
        let keyword = observation
            .read(node)
            .computed_values()?
            .clone_font_size()
            .keyword_info;
        if keyword.kw != FontSizeKeyword::None
            && observation
                .read(parent)
                .computed_values()
                .is_some_and(|style| style.clone_font_size().keyword_info == keyword)
        {
            return None;
        }
        let size = self.parse(&self.query_value(observation, node, value.clone()))?;
        if InlineStyleChange::Value(self, &size).matches(observation, node) {
            return Some(size);
        }
        // An arbitrary CSS size cannot be represented by a legacy font size.
        Some(EditingPropertyValue {
            css_value: value.into(),
            attribute_value: None,
            ..size
        })
    }

    fn equivalent(self, earlier: &str, later: &str) -> bool {
        if self == Self::FontFamily {
            earlier.eq_ignore_ascii_case(later)
        } else {
            earlier == later
        }
    }

    fn query_value(
        self,
        observation: &mut StyleObservation<'_>,
        node: DomHandle,
        value: String,
    ) -> String {
        if self != Self::FontSize {
            return value;
        }
        let Some(pixels) = value
            .strip_suffix("px")
            .and_then(|value| value.parse::<f32>().ok())
        else {
            return String::new();
        };
        let Some(element) = inline_style_element(observation.runtime(), node) else {
            return String::new();
        };
        let read = observation.read(element);
        let mut lower = read.font_size_keyword_px(font_size_keyword(1));
        for size in 1..7 {
            let upper = read.font_size_keyword_px(font_size_keyword(size + 1));
            if pixels.floor() < f32::midpoint(lower, upper) {
                return size.to_string();
            }
            lower = upper;
        }
        String::from("7")
    }

    fn effective_value(
        self,
        observation: &mut StyleObservation<'_>,
        node: DomHandle,
    ) -> Option<String> {
        let element = inline_style_element(observation.runtime(), node)?;
        let style = observation.read(element).computed_values()?;
        match self {
            Self::FontFamily => Some(style.clone_font_family().to_css_string()),
            Self::FontSize => {
                let pixels = style.clone_font_size().computed_size().px();
                Some(Length::new(style.effective_zoom.unzoom(pixels)).to_css_string())
            }
            Self::Color => Some(style.clone_color().to_css_string()),
            Self::BackgroundColor => effective_background_color(observation, element, style, false),
        }
    }
}

fn effective_background_color(
    observation: &mut StyleObservation<'_>,
    mut element: DomHandle,
    mut style: ServoArc<ComputedValues>,
    color_only: bool,
) -> Option<String> {
    let dom = observation.runtime().dom_host();
    loop {
        // A background image can cover the color that the editing command sees.
        if color_only && has_background_image(&style) {
            return None;
        }
        let color = style
            .clone_background_color()
            .resolve_to_absolute(&style.clone_color());
        if color.alpha() != Some(0.0) {
            return Some(color.to_css_string());
        }
        let Some(parent) = dom
            .parent_node(element)
            .filter(|&parent| dom.node(parent).and_then(Node::as_element).is_some())
        else {
            return Some(color.to_css_string());
        };
        element = parent;
        style = observation.read(element).computed_values()?;
    }
}

fn has_background_image(style: &ComputedValues) -> bool {
    style
        .get_background()
        .background_image
        .0
        .iter()
        .any(|image| !matches!(image, Image::None))
}

fn inline_style_element(runtime: &PageScriptHost, node: DomHandle) -> Option<DomHandle> {
    if is_text(runtime, node) {
        runtime.dom_host().parent_node(node)
    } else {
        Some(node)
    }
}

fn font_size_keyword(size: u8) -> FontSizeKeyword {
    let FontSize::Keyword(info) = FontSize::from_html_size(size) else {
        unreachable!("legacy font size must map to a keyword");
    };
    info.kw
}

#[derive(Clone)]
struct EditingPropertyValue {
    css_value: Arc<str>,
    attribute_value: Option<Arc<str>>,
    compare_specified: bool,
    clears_background: bool,
}

#[derive(Clone, Copy)]
enum InlineStyleChange<'a> {
    Toggle(EditingInlineStyle, bool),
    Value(EditingInlineProperty, &'a EditingPropertyValue),
}

impl<'a> InlineStyleChange<'a> {
    fn is_font_size(self) -> bool {
        matches!(self, Self::Value(EditingInlineProperty::FontSize, _))
    }

    fn font_toggle(self) -> Option<(EditingInlineStyle, bool)> {
        match self {
            Self::Toggle(
                style @ (EditingInlineStyle::Bold | EditingInlineStyle::Italic),
                enabled,
            ) => Some((style, enabled)),
            _ => None,
        }
    }

    fn script_position(self) -> Option<ScriptPosition> {
        let Self::Toggle(style, enabled) = self else {
            return None;
        };
        let position = style.script_position()?;
        Some(if enabled {
            position
        } else {
            ScriptPosition::Baseline
        })
    }

    fn removed_decoration(self) -> Option<EditingInlineStyle> {
        match self {
            Self::Toggle(style, false) if style.decoration_line().is_some() => Some(style),
            _ => None,
        }
    }

    fn property(self) -> &'static str {
        match self {
            Self::Toggle(font, _) => font.property(),
            Self::Value(property, _) => property.name(),
        }
    }

    fn css_value(self) -> &'a str {
        match self {
            Self::Toggle(font, enabled) => font.value(enabled),
            Self::Value(_, value) => &value.css_value,
        }
    }

    fn font_attribute(self) -> Option<(&'static str, &'a str)> {
        let Self::Value(property, value) = self else {
            return None;
        };
        Some((
            property.font_attribute()?,
            value.attribute_value.as_deref()?,
        ))
    }

    fn legacy_tag(self, css: bool) -> Option<&'static str> {
        // Script elements also reduce the font size.
        if let Self::Toggle(style, true) = self
            && style.script_position().is_some()
        {
            return Some(style.tag());
        }
        // The legacy editing algorithm uses a font element for size 7 in
        // both modes.
        if matches!(self, Self::Value(EditingInlineProperty::FontSize, value) if &*value.css_value == "xxx-large")
        {
            return Some("font");
        }
        if css {
            return None;
        }
        match self {
            Self::Toggle(font, true) => Some(font.tag()),
            Self::Value(_, _) if self.font_attribute().is_some() => Some("font"),
            _ => None,
        }
    }

    fn clears_background(self) -> bool {
        matches!(self, Self::Value(EditingInlineProperty::BackgroundColor, value) if value.clears_background)
    }

    fn paints_background(self) -> bool {
        matches!(self, Self::Value(EditingInlineProperty::BackgroundColor, value) if !value.clears_background)
    }

    fn clears_font_style(self) -> bool {
        matches!(self.font_toggle(), Some((_, false)))
    }

    fn needs_source_edit(self) -> bool {
        self.clears_font_style()
            || self.removed_decoration().is_some()
            || self.clears_background()
            || self.script_position().is_some()
    }

    fn declaration(self) -> String {
        format!("{}: {};", self.property(), self.css_value())
    }

    fn matches_declaration(self, value: &str) -> bool {
        if value == self.declaration()
            || self.property() == TEXT_DECORATION
                && value == format!("{TEXT_DECORATION_LINE}: {};", self.css_value())
        {
            return true;
        }
        // A neighboring color span can use a different spelling of the same
        // color. Never extend unrelated styles or a context-dependent color.
        let Self::Value(EditingInlineProperty::Color, color) = self else {
            return false;
        };
        let block = moli_css_parse::parse_declaration_block(value);
        block.len() == 1
            && !block.property_priority("color")
            && block.property_value("color").is_some_and(|specified| {
                moli_css_parse::parse_absolute_css_color(&specified)
                    .is_some_and(|parsed| parsed.to_css_string() == *color.css_value)
            })
    }

    fn matches(self, observation: &mut StyleObservation<'_>, node: DomHandle) -> bool {
        if let Some(position) = self.script_position() {
            return ScriptPosition::effective(observation, node) == position;
        }
        // A mixed selection needs the requested value even on runs that
        // activate the command, such as weight 600 or oblique text.
        if let Some((font, true)) = self.font_toggle() {
            return inline_style_element(observation.runtime(), node)
                .and_then(|element| observation.read(element).computed_values())
                .is_some_and(|style| match font {
                    EditingInlineStyle::Bold => style.get_font().font_weight == FontWeight::BOLD,
                    EditingInlineStyle::Italic => style.get_font().font_style == FontStyle::ITALIC,
                    _ => unreachable!(),
                });
        }
        match self {
            Self::Toggle(font, enabled) => font.is_active(observation, node) == enabled,
            Self::Value(EditingInlineProperty::FontSize, value)
                if value.attribute_value.is_some() =>
            {
                let Some(element) = inline_style_element(observation.runtime(), node) else {
                    return false;
                };
                let read = observation.read(element);
                let size = value
                    .attribute_value
                    .as_deref()
                    .and_then(|value| value.parse::<u8>().ok())
                    .expect("font size value must have a legacy size");
                let reference = read.font_size_keyword_px(font_size_keyword(size));
                read.computed_values().is_some_and(|style| {
                    style.clone_font_size().computed_size().px()
                        == style.effective_zoom.zoom(reference)
                })
            }
            Self::Value(property, value) => {
                if value.compare_specified {
                    // CSS-wide and context-dependent values cannot be compared
                    // with one fixed computed value.
                    let runtime = observation.runtime();
                    return std::iter::successors(Some(node), |&node| {
                        runtime.dom_host().parent_node(node)
                    })
                    .find(|&node| self.specified(runtime, node))
                    .and_then(|node| {
                        raw_inline_style_property_value(runtime, node, property.name())
                    })
                    .is_some_and(|specified| specified == *value.css_value);
                }
                property
                    .effective_value(observation, node)
                    .is_some_and(|effective| property.equivalent(&effective, &value.css_value))
            }
        }
    }

    fn specified(self, runtime: &PageScriptHost, node: DomHandle) -> bool {
        let Some(element) = runtime.dom_host().node(node) else {
            return false;
        };
        if self.script_position().is_some() {
            return is_inline_node(runtime, node)
                && (ScriptPosition::specified(element).is_some()
                    || self.has_inline_declaration(runtime, node));
        }
        let presentation = match self {
            Self::Toggle(style, _) if style.decoration_line().is_some() => {
                // An explicit line replaces the default supplied by the tag.
                return raw_inline_style_property_value(runtime, node, TEXT_DECORATION_LINE)
                    .map_or_else(
                        || style.is_semantic(element),
                        |lines| {
                            lines
                                .split_ascii_whitespace()
                                .any(|line| line == style.value(true))
                        },
                    );
            }
            Self::Toggle(font, _) => font.is_semantic(element),
            Self::Value(property, _) => property.font_attribute().is_some_and(|name| {
                element.is_html_element_named("font")
                    && runtime
                        .dom_host()
                        .get_attribute_ns(node, None, name)
                        .is_some()
            }),
        };
        presentation
            || (self.has_inline_declaration(runtime, node)
                && (!matches!(self, Self::Value(EditingInlineProperty::BackgroundColor, _))
                    || StyleObservation::new(runtime)
                        .read(node)
                        .rendered_style_facts()
                        .is_some_and(|style| style.display == ComputedDisplayKind::Inline)))
    }

    fn has_inline_declaration(self, runtime: &PageScriptHost, node: DomHandle) -> bool {
        let property = self.property();
        if self.script_position().is_none() {
            return raw_inline_style_property_value(runtime, node, property).is_some();
        }
        // Vertical alignment may be stored as the expanded CSS longhands.
        runtime
            .element_inline_style_declaration_state(node)
            .map_or_else(
                || {
                    runtime
                        .dom_host()
                        .dom()
                        .find_attribute_ns(node, None, "style")
                        .is_some_and(|attribute| {
                            moli_css_parse::parse_declaration_block(attribute.value())
                                .property_is_declared(property)
                        })
                },
                |state| state.block.property_is_declared(property),
            )
    }

    fn preserves_other_wrapper(self, runtime: &PageScriptHost, node: DomHandle, css: bool) -> bool {
        let Some(element) = runtime.dom_host().node(node) else {
            return false;
        };
        let styles = match self {
            Self::Toggle(style, true)
                if style.decoration_line().is_some()
                    && (is_modification_element(element)
                        || !css
                            && element.is_html_element_named("span")
                            && DeclaredDecoration::read(runtime, node).is_none()) =>
            {
                return true;
            }
            Self::Toggle(style, _)
                if style.decoration_line().is_some() || style.script_position().is_some() =>
            {
                &EditingInlineStyle::INDEPENDENT_TOGGLES[..]
            }
            _ => &[EditingInlineStyle::Bold, EditingInlineStyle::Italic],
        };
        styles.iter().copied().any(|style| {
            style.is_semantic(element)
                && !matches!(self, Self::Toggle(command, _) if style == command)
                && (style.decoration_line().is_none()
                    || self.script_position().is_some()
                    || Self::Toggle(style, true).specified(runtime, node))
        })
    }

    fn can_inherit_through(self, observation: &mut StyleObservation<'_>, node: DomHandle) -> bool {
        let dom = observation.runtime().dom_host();
        let Some(parent) = dom.parent_node(node) else {
            return false;
        };
        match self {
            Self::Value(property, _) => {
                property.effective_value(observation, node)
                    == property.effective_value(observation, parent)
            }
            Self::Toggle(style @ (EditingInlineStyle::Bold | EditingInlineStyle::Italic), _) => {
                let Some(font) = observation.read(node).computed_values() else {
                    return false;
                };
                let Some(inherited_font) = observation.read(parent).computed_values() else {
                    return false;
                };
                let font = font.get_font();
                let inherited_font = inherited_font.get_font();
                if style == EditingInlineStyle::Bold {
                    font.font_weight == inherited_font.font_weight
                } else {
                    font.font_style == inherited_font.font_style
                }
            }
            _ => true,
        }
    }
}

#[derive(Clone)]
pub(crate) struct EditingInlineStyleOverrides {
    pub(crate) host: DomHandle,
    run_tags: Vec<(EditingInlineStyle, &'static str)>,
    toggles: [Option<bool>; EditingInlineStyle::INDEPENDENT_TOGGLES.len()],
    script_position: Option<ScriptPosition>,
    values: [Option<Arc<EditingPropertyValue>>; EditingInlineProperty::ALL.len()],
}

impl EditingInlineStyleOverrides {
    fn new(host: DomHandle) -> Self {
        Self {
            host,
            run_tags: Vec::new(),
            toggles: [None; EditingInlineStyle::INDEPENDENT_TOGGLES.len()],
            script_position: None,
            values: std::array::from_fn(|_| None),
        }
    }

    pub(super) fn for_replacement(
        runtime: &PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        bounds: [Boundary; 2],
        preserve_run: Option<DomHandle>,
    ) -> Option<Self> {
        // Equivalent selections can start before a wrapper, at the end of
        // the preceding text, or inside the wrapper. Use the first selected
        // leaf, stopping at an image or break.
        let text = first_formattable_leaf(runtime, document, host, bounds)?;
        if !is_text(runtime, text) {
            return None;
        }
        let dom = runtime.dom_host();
        let end = lift_editing_boundary(dom, host, bounds[1], true);
        let mut styles = Self::new(host);
        // A wrapper that still contains the end boundary has a surviving
        // suffix. Let the new caret decide whether to inherit that wrapper.
        let mut observation = StyleObservation::new(runtime);
        styles.collect_wrappers(&mut observation, text, end.container)?;
        if let Some(run) = preserve_run.filter(|&run| dom.dom().contains(run, text)) {
            styles.preserve_run_markup(&mut observation, text, run);
        }
        styles.changes().next()?;
        Some(styles)
    }

    pub(super) fn for_inserted_inline(
        runtime: &PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        last: DomHandle,
    ) -> Option<Self> {
        // The range ends after the inserted wrapper. Keep that DOM position
        // while taking the typing style from its final text run.
        let dom = runtime.dom_host();
        let mut text = last;
        while super::is_inline_formatting(dom.node(text)?) {
            text = dom.child_handles_reversed(text).next()?;
        }
        if text == last
            || !is_text(runtime, text)
            || !node_has_rich_editing_host(runtime, document, host, text)
        {
            return None;
        }
        Self::for_inline_context(runtime, host, text, dom.parent_node(last)?)
    }

    pub(super) fn for_inline_context(
        runtime: &PageScriptHost,
        host: DomHandle,
        context: DomHandle,
        limit: DomHandle,
    ) -> Option<Self> {
        if context == limit {
            return None;
        }
        let mut styles = Self::new(host);
        let mut observation = StyleObservation::new(runtime);
        styles.collect_wrappers(&mut observation, context, limit)?;
        let position = ScriptPosition::effective(&mut observation, context);
        if matches!(
            position,
            ScriptPosition::Subscript | ScriptPosition::Superscript
        ) {
            styles.script_position = Some(position);
        }
        styles.changes().next()?;
        Some(styles)
    }

    fn collect_wrappers(
        &mut self,
        observation: &mut StyleObservation<'_>,
        context: DomHandle,
        limit: DomHandle,
    ) -> Option<()> {
        let dom = observation.runtime().dom_host();
        let mut node = inline_style_element(observation.runtime(), context)?;
        while node != self.host && !dom.dom().contains(node, limit) {
            let element = dom.node(node)?;
            let link = super::link::is_editing_link(element);
            // Deletion also removes plain inline containers. Capture their
            // typing style before removing them, including UA styles on kbd.
            if !link
                && !super::is_inline_formatting(element)
                && !super::deletion::is_plain_inline_container(observation.runtime(), node)
            {
                break;
            }
            let parent = dom.parent_node(node)?;
            // Link appearance belongs to the removed anchor.
            if !link {
                for style in EditingInlineStyle::INDEPENDENT_TOGGLES {
                    if self.get(style).is_some() {
                        continue;
                    }
                    if let Some(line) = style.decoration_line() {
                        if computed_decoration_lines(observation, node).contains(line) {
                            self.set(InlineStyleChange::Toggle(style, true));
                        }
                        continue;
                    }
                    let active = style.is_active(observation, node);
                    if active != style.is_active(observation, parent) {
                        self.set(InlineStyleChange::Toggle(style, active));
                    }
                }
                for property in EditingInlineProperty::ALL {
                    let slot = &mut self.values[property as usize];
                    if slot.is_some() {
                        continue;
                    }
                    let Some(value) = property.effective_value(observation, node) else {
                        continue;
                    };
                    if property.effective_value(observation, parent).as_ref() != Some(&value) {
                        *slot = property
                            .typing_value(observation, node, parent, value)
                            .map(Arc::new);
                    }
                }
            }
            node = parent;
        }
        Some(())
    }

    // Keep the deleted run's semantic tags in nesting order. A table header
    // can supply bold by itself, but an explicit <b> still belongs to the run.
    fn preserve_run_markup(
        &mut self,
        observation: &mut StyleObservation<'_>,
        mut text: DomHandle,
        run: DomHandle,
    ) {
        let dom = observation.runtime().dom_host();
        while text != run {
            let Some(parent) = dom.parent_node(text) else {
                break;
            };
            let Some(element) = dom.node(parent) else {
                break;
            };
            if let Some(position) = ScriptPosition::specified(element) {
                self.script_position.get_or_insert(position);
                // The script element supplies its own reduced font size.
                self.values[EditingInlineProperty::FontSize as usize] = None;
            } else if let Some((style, tag)) = EditingInlineStyle::INDEPENDENT_TOGGLES
                .into_iter()
                .find_map(|style| style.semantic_tag(element).map(|tag| (style, tag)))
                && self
                    .get(style)
                    .unwrap_or_else(|| style.is_active(observation, parent))
                && !self.run_tags.iter().any(|&(existing, _)| existing == style)
            {
                self.toggles[style as usize] = Some(true);
                self.run_tags.push((style, tag));
            }
            text = parent;
        }
    }

    pub(super) fn restore_at_caret(
        mut self,
        runtime: &mut PageScriptHost,
        document: DomHandle,
        caret: Boundary,
    ) {
        if !runtime
            .document_editing_selection(document)
            .is_some_and(|s| s.start == caret && s.end == caret)
            || !node_has_rich_editing_host(runtime, document, self.host, caret.container)
        {
            return;
        }
        self.retain_changes_for_node(runtime, caret.container);
        if self.changes().next().is_some() {
            runtime.set_document_editing_style_overrides(document, self);
        }
    }

    fn get(&self, style: EditingInlineStyle) -> Option<bool> {
        if let Some(position) = style.script_position() {
            self.script_position.map(|pending| pending == position)
        } else {
            self.toggles[style as usize]
        }
    }

    fn set(&mut self, value: InlineStyleChange<'_>) {
        if let Some(position) = value.script_position() {
            self.script_position = Some(position);
            return;
        }
        match value {
            InlineStyleChange::Toggle(style, enabled) => {
                self.run_tags.retain(|&(source, _)| source != style);
                self.toggles[style as usize] = Some(enabled)
            }
            InlineStyleChange::Value(property, value) => {
                self.values[property as usize] = Some(Arc::new(value.clone()))
            }
        }
    }

    fn changes(&self) -> impl DoubleEndedIterator<Item = InlineStyleChange<'_>> + '_ {
        EditingInlineProperty::ALL
            .into_iter()
            .filter_map(|property| {
                self.values[property as usize]
                    .as_deref()
                    .map(|value| InlineStyleChange::Value(property, value))
            })
            .chain(
                EditingInlineStyle::INDEPENDENT_TOGGLES
                    .into_iter()
                    .filter_map(|style| {
                        self.get(style)
                            .map(|value| InlineStyleChange::Toggle(style, value))
                    }),
            )
            .chain(self.script_position.map(ScriptPosition::change))
    }

    fn typing_insertion_point(
        &mut self,
        runtime: &PageScriptHost,
        document: DomHandle,
        point: Boundary,
    ) -> (DomHandle, u32) {
        let (mut parent, mut offset) =
            fragment_insertion_point(runtime, point.container, point.offset);
        if css_styling_enabled(runtime, document)
            || !self.run_tags.is_empty()
            || self.values.iter().any(Option::is_some)
        {
            return (parent, offset);
        }

        // Match the outermost legacy tags in the order wrap_typing_text builds
        // them. Prepend the new run without moving the existing text or tags.
        let dom = runtime.dom_host();
        for style in EditingInlineStyle::INDEPENDENT_TOGGLES {
            let Some(enabled) = self.get(style) else {
                continue;
            };
            let Some(next) = dom.child_handles(parent).nth(offset as usize) else {
                break;
            };
            let Some(element) = dom.node(next).and_then(Node::as_element) else {
                break;
            };
            if !enabled
                || !element.is_html_element(style.tag())
                || !element.attributes().is_empty()
                || !node_has_rich_editing_host(runtime, document, self.host, next)
                || !is_inline_node(runtime, next)
                || !style.is_active(&mut StyleObservation::new(runtime), next)
            {
                break;
            }
            self.toggles[style as usize] = None;
            parent = next;
            offset = 0;
        }
        (parent, offset)
    }

    // A wrapper emptied by removing its padding break can carry the new
    // text's formatting. Never restyle the host or any existing content.
    pub(super) fn reuse_placeholder_wrapper(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        node: DomHandle,
    ) -> Option<()> {
        let runtime = unsafe { &*runtime_ptr };
        let dom = runtime.dom_host();
        let css = css_styling_enabled(runtime, document);
        if node == self.host
            || !dom.is_html_element_named(node, if css { "span" } else { "font" })
            || dom.first_child(node).is_some()
            || !is_inline_node(runtime, node)
        {
            return Some(());
        }
        for change in self.changes().filter(|change| !change.needs_source_edit()) {
            if css {
                // Decorations can share a property. Keep their separate lines
                // and any explicit tags restored from the preceding run.
                if change.legacy_tag(css).is_some()
                    || change.property() == TEXT_DECORATION
                    || self
                        .run_tags
                        .iter()
                        .any(|&(style, _)| change.font_toggle() == Some((style, true)))
                {
                    continue;
                }
                write_editing_style(
                    scope,
                    runtime_ptr,
                    node,
                    change.property(),
                    change.css_value(),
                    false,
                )?;
            } else if let Some((name, value)) = change.font_attribute() {
                if change.has_inline_declaration(unsafe { &*runtime_ptr }, node) {
                    // Keep the style attribute in place so undo can restore
                    // the declaration without reordering the attributes.
                    let style = style_for_element_handle(scope, runtime_ptr, node)?;
                    set_style_property_from_object(scope, style, change.property(), "", false);
                }
                unsafe { &mut *runtime_ptr }
                    .set_attribute_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        node,
                        name,
                        value,
                    )
                    .then_some(())?;
            }
        }
        self.retain_changes_for_node(unsafe { &*runtime_ptr }, node);
        Some(())
    }

    fn retain_changes_for_node(&mut self, runtime: &PageScriptHost, node: DomHandle) {
        let mut observation = StyleObservation::new(runtime);
        for style in EditingInlineStyle::INDEPENDENT_TOGGLES {
            if self
                .get(style)
                .is_some_and(|enabled| enabled == style.is_active(&mut observation, node))
            {
                // An inherited value doesn't replace an explicit tag. Once
                // typing is inside that tag, continue it without nesting a copy.
                let dom = runtime.dom_host();
                if let Some(&(_, tag)) = self.run_tags.iter().find(|&&(source, _)| source == style)
                    && !std::iter::successors(Some(node), |&n| dom.parent_node(n))
                        .take_while(|&n| n != self.host)
                        .any(|n| dom.is_html_element_named(n, tag))
                {
                    continue;
                }
                self.toggles[style as usize] = None;
            }
        }
        if self
            .script_position
            .is_some_and(|position| position == ScriptPosition::effective(&mut observation, node))
        {
            self.script_position = None;
        }
        for property in EditingInlineProperty::ALL {
            let value = &mut self.values[property as usize];
            if value.as_ref().is_some_and(|value| {
                InlineStyleChange::Value(property, value).matches(&mut observation, node)
            }) {
                *value = None;
            }
        }
    }
}

pub(super) fn editing_styles_at_caret(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
) -> Option<EditingInlineStyleOverrides> {
    let overrides = runtime.document_editing_style_overrides(document)?;
    let point = runtime.document_editing_selection(document)?;
    (overrides.host == host
        && point.start == point.end
        && node_has_rich_editing_host(runtime, document, host, point.start.container))
    .then_some(overrides)
}

pub(crate) struct EditingInlineStyleState {
    pub(crate) active: bool,
    pub(crate) indeterminate: bool,
}

pub(crate) struct EditingInlineValueState {
    pub(crate) value: String,
    pub(crate) indeterminate: bool,
}

pub(crate) fn editable_selection_inline_style_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: Option<DomHandle>,
    font: EditingInlineStyle,
) -> Option<EditingInlineStyleState> {
    let bounds = ordered_selection(runtime, document)?;
    let selected = InlineStyleSelection::for_query(runtime, document, host, bounds)?;
    Some(selected.state(runtime, document, host, bounds[0], font))
}

pub(crate) fn toggle_editable_selection_inline_style(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    font: EditingInlineStyle,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let bounds = ordered_selection(runtime, document)?;
    let selected = InlineStyleSelection::new(runtime, document, host, bounds)?;
    let enabled = !selected
        .state(runtime, document, Some(host), bounds[0], font)
        .active;
    selected.apply(
        scope,
        runtime_ptr,
        document,
        host,
        bounds,
        InlineStyleChange::Toggle(font, enabled),
    )
}

pub(crate) struct InlineValueCommandResult {
    pub(crate) accepted: bool,
    // None means no input event. An empty argument still delivers an event.
    pub(crate) input: Option<String>,
}

pub(crate) fn set_editable_selection_inline_value(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    property: EditingInlineProperty,
    input: &str,
) -> Option<InlineValueCommandResult> {
    let runtime = unsafe { &*runtime_ptr };
    let bounds = ordered_selection(runtime, document)?;
    let value = property.parse(input);
    if property == EditingInlineProperty::FontSize && value.is_none() {
        return None;
    }
    let selected = InlineStyleSelection::new(runtime, document, host, bounds)?;
    // A command on a formattable range reports its value even if the style
    // already matches or the argument cannot produce a declaration. A caret
    // only updates the pending typing style.
    let event_data = (!selected.leaves.is_empty()).then(|| match (property, &value) {
        (EditingInlineProperty::FontFamily, _) => input.to_owned(),
        (_, Some(value)) => value.css_value.to_string(),
        // The input event serializes Reset in lowercase even though CSS rejects it.
        (_, None) if input.eq_ignore_ascii_case("reset") => "reset".to_owned(),
        (_, None) => input.to_owned(),
    });
    let current_color = matches!(
        property,
        EditingInlineProperty::Color | EditingInlineProperty::BackgroundColor
    ) && value
        .as_ref()
        .is_some_and(|v| v.css_value.eq_ignore_ascii_case("currentcolor"));
    if let Some(value) = &value
        && !current_color
    {
        selected.apply(
            scope,
            runtime_ptr,
            document,
            host,
            bounds,
            InlineStyleChange::Value(property, value),
        )?;
    }
    Some(InlineValueCommandResult {
        accepted: !current_color,
        input: event_data,
    })
}

pub(crate) fn editable_selection_inline_value_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: Option<DomHandle>,
    property: EditingInlineProperty,
) -> Option<EditingInlineValueState> {
    let bounds = ordered_selection(runtime, document)?;
    let mut observation = StyleObservation::new(runtime);
    let selection = InlineStyleSelection::for_query(runtime, document, host, bounds)?;
    let mut values = selection
        .leaves
        .iter()
        .filter_map(|&node| Some((node, property.effective_value(&mut observation, node)?)));
    if let Some((node, value)) = values.next() {
        let indeterminate = values.any(|(_, other)| !property.equivalent(&other, &value));
        return Some(EditingInlineValueState {
            value: property.query_value(&mut observation, node, value),
            indeterminate,
        });
    }
    let value = runtime
        .document_editing_style_overrides(document)
        .filter(|overrides| Some(overrides.host) == host)
        .and_then(|overrides| {
            overrides.values[property as usize].as_ref().map(|value| {
                if property == EditingInlineProperty::FontSize {
                    value
                        .attribute_value
                        .as_deref()
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            property.query_value(
                                &mut observation,
                                bounds[0].container,
                                value.css_value.to_string(),
                            )
                        })
                } else {
                    value.css_value.to_string()
                }
            })
        })
        .or_else(|| {
            let node = bounds[0].container;
            let value = property.effective_value(&mut observation, node)?;
            Some(property.query_value(&mut observation, node, value))
        })
        .unwrap_or_default();
    Some(EditingInlineValueState {
        value,
        indeterminate: false,
    })
}

#[derive(Default)]
struct InlineStyleSelection {
    leaves: Vec<DomHandle>,
    elements: Vec<DomHandle>,
    // Each hidden subtree and the number of formattable leaves preceding it.
    // Trailing hidden content lies beyond the last visible edit position.
    hidden: Vec<(DomHandle, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InlineSelectionMode {
    FirstLeaf,
    EditingHost,
    FontSources,
    QueryAcrossHosts,
}

pub(super) fn first_formattable_leaf(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    bounds: [Boundary; 2],
) -> Option<DomHandle> {
    InlineStyleSelection::collect(
        runtime,
        document,
        host,
        bounds,
        InlineSelectionMode::FirstLeaf,
    )?
    .leaves
    .first()
    .copied()
}

fn selected_text_is_formattable(
    observation: &mut StyleObservation<'_>,
    neighbors: &mut InlineWhitespaceNeighbors,
    node: DomHandle,
    units: &[u16],
    range: Range<usize>,
) -> bool {
    let Some(selected) = units.get(range.clone()).filter(|units| !units.is_empty()) else {
        return false;
    };
    if selected
        .iter()
        .copied()
        .any(|unit| !is_collapsible_space(unit))
    {
        return true;
    }
    let runtime = observation.runtime();
    let Some(parent) = runtime.dom_host().parent_node(node) else {
        return false;
    };
    let collapse = observation
        .read(parent)
        .rendered_style_facts()
        .map_or(ComputedWhiteSpaceCollapseKind::Collapse, |style| {
            style.white_space_collapse
        });
    let is_content = |&unit: &u16| !collapses_white_space(collapse, unit);
    if selected.iter().any(is_content) {
        return true;
    }

    // A collapsed space separates inline content on the same line. A
    // block boundary, a br, or a preserved newline ends that line.
    let mut has_content = |nearest, forward| match nearest {
        Some(0x0a | 0x0d) if collapse == ComputedWhiteSpaceCollapseKind::PreserveBreaks => false,
        Some(_) => true,
        None => neighbors.has_content(runtime, node, forward),
    };
    has_content(
        units[..range.start].iter().rev().copied().find(is_content),
        false,
    ) && has_content(units[range.end..].iter().copied().find(is_content), true)
}

impl InlineStyleSelection {
    fn apply(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        bounds: [Boundary; 2],
        change: InlineStyleChange<'_>,
    ) -> Option<bool> {
        let runtime = unsafe { &*runtime_ptr };
        if self.leaves.is_empty() {
            let mut overrides = runtime
                .document_editing_style_overrides(document)
                .filter(|overrides| overrides.host == host)
                .unwrap_or_else(|| EditingInlineStyleOverrides::new(host));
            overrides.set(change);
            unsafe { &mut *runtime_ptr }.set_document_editing_style_overrides(document, overrides);
            return Some(false);
        }
        if matches!(change, InlineStyleChange::Value(_, _)) {
            let mut observation = StyleObservation::new(runtime);
            if self
                .leaves
                .iter()
                .all(|&node| change.matches(&mut observation, node))
                && !self
                    .elements
                    .iter()
                    .any(|&node| change.specified(runtime, node))
            {
                return Some(false);
            }
        }

        let dom = runtime.dom_host();
        let hidden_endpoints = bounds.map(|point| {
            self.hidden
                .iter()
                .any(|&(node, _)| dom.dom().contains(node, point.container))
        });
        let mut bookmarks = [
            SelectionBookmark::new(dom, bounds[0], false),
            SelectionBookmark::new(dom, bounds[1], true),
        ];
        let backward = runtime.document_selection_is_backward(document);
        let css = css_styling_enabled(runtime, document);
        let window = scope.get_current_context().global(scope);
        let selection = selection_value_for_window(scope, window)?;
        let range = selection_range(scope, selection)?;
        with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            let mut edit = InlineStyleEdit {
                scope,
                runtime_ptr,
                document,
                host,
                change,
                css,
                hidden_endpoints,
                bookmarks: &mut bookmarks,
            };
            let mut changed = false;
            if change.font_toggle().is_some() {
                // Font toggles clear the old declaration up to the last visible
                // leaf, without wrapping or splitting text in hidden subtrees.
                for (node, preceding) in self.hidden {
                    if preceding == self.leaves.len() {
                        break;
                    }
                    if change.has_inline_declaration(edit.runtime(), node)
                        && edit.subtree_is_editable(node)
                    {
                        edit.write_property(node, "")?;
                        changed = true;
                    }
                }
            }
            changed |= edit.apply()?;
            if changed {
                restore_editing_selection(
                    scope,
                    unsafe { &*runtime_ptr }.dom_host(),
                    selection,
                    range,
                    &bookmarks,
                    backward,
                )?;
            }
            Some(changed)
        })
    }

    fn new(
        runtime: &PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        bounds: [Boundary; 2],
    ) -> Option<Self> {
        Self::collect(
            runtime,
            document,
            host,
            bounds,
            InlineSelectionMode::EditingHost,
        )
    }

    fn for_query(
        runtime: &PageScriptHost,
        document: DomHandle,
        host: Option<DomHandle>,
        bounds: [Boundary; 2],
    ) -> Option<Self> {
        if let Some(host) = host {
            return Self::new(runtime, document, host, bounds);
        }
        if !runtime.document_is_fully_active(document)
            || runtime.document_selected_text_control(document).is_some()
        {
            return None;
        }
        // A selection can contain formattable text even when its endpoints
        // do not share an editing host. Only queries can use this wider scope.
        let root = runtime.dom_host().root_node_handle(bounds[0].container)?;
        Self::collect(
            runtime,
            document,
            root,
            bounds,
            InlineSelectionMode::QueryAcrossHosts,
        )
    }

    fn collect(
        runtime: &PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        [start, end]: [Boundary; 2],
        mode: InlineSelectionMode,
    ) -> Option<Self> {
        let mut selected = Self::default();
        if start == end {
            return Some(selected);
        }
        let dom = runtime.dom_host();
        let start = lift_editing_boundary(dom, host, start, false);
        let end = lift_editing_boundary(dom, host, end, true);
        let mut observation = StyleObservation::new(runtime);
        let mut whitespace_neighbors = InlineWhitespaceNeighbors::default();
        let mut pending = dom.child_handles_reversed(host).collect::<Vec<_>>();
        while let Some(handle) = pending.pop() {
            if mode == InlineSelectionMode::FirstLeaf && !selected.leaves.is_empty() {
                break;
            }
            let Some([first, last]) = selection_overlap(dom, handle, [start, end])? else {
                continue;
            };
            let fully_selected = first.is_none() && last.is_none();
            let node = dom.node(handle)?;
            if mode == InlineSelectionMode::FontSources && !node.is_element() {
                continue;
            }
            // A fully selected non-editable subtree can contain another rich
            // editor. Clear formatting inside it, leaving the host itself and
            // any protected ancestors intact. A query without a shared host
            // also descends through partially selected protected elements.
            let scan_nested = mode == InlineSelectionMode::QueryAcrossHosts
                || (mode == InlineSelectionMode::FontSources && fully_selected);
            let editing_host = if scan_nested {
                dom.dom().contenteditable_editing_host(handle)
            } else {
                Some(host)
            };
            let editable = editing_host.is_some_and(|editor| {
                editor != handle && node_has_rich_editing_host(runtime, document, editor, handle)
            });
            if !(editable || scan_nested && node.is_element()) {
                continue;
            }
            if is_text(runtime, handle) {
                let units = node.character_data_value()?.utf16_units();
                let from = first.map_or(0, |point| point.offset as usize);
                let to = last.map_or(units.len(), |point| point.offset as usize);
                if selected_text_is_formattable(
                    &mut observation,
                    &mut whitespace_neighbors,
                    handle,
                    &units,
                    from..to,
                ) {
                    selected.leaves.push(handle);
                }
                continue;
            }
            let Some(element) = node.as_element() else {
                continue;
            };
            if element.namespace() != XHTML_NS
                || matches!(element.local_name(), "script" | "style" | "template")
            {
                continue;
            }
            if observation
                .read(handle)
                .rendered_style_facts()
                .is_some_and(|style| style.display == ComputedDisplayKind::None)
            {
                if editable && mode == InlineSelectionMode::EditingHost {
                    selected.hidden.push((handle, selected.leaves.len()));
                }
                continue;
            }
            if editable && fully_selected {
                selected.elements.push(handle);
                if matches!(element.local_name(), "img" | "br") {
                    selected.leaves.push(handle);
                }
            }
            pending.extend(dom.child_handles_reversed(handle));
        }
        Some(selected)
    }

    fn state(
        &self,
        runtime: &PageScriptHost,
        document: DomHandle,
        host: Option<DomHandle>,
        start: Boundary,
        font: EditingInlineStyle,
    ) -> EditingInlineStyleState {
        let mut observation = StyleObservation::new(runtime);
        if self.leaves.is_empty() {
            let active = host.is_some_and(|host| {
                runtime
                    .document_editing_style_overrides(document)
                    .filter(|overrides| overrides.host == host)
                    .and_then(|overrides| overrides.get(font))
                    .unwrap_or_else(|| font.is_active(&mut observation, start.container))
            });
            return EditingInlineStyleState {
                active,
                indeterminate: false,
            };
        }
        let mut active = 0;
        for &leaf in &self.leaves {
            let enabled = if let Some(position) = font.script_position() {
                let effective = ScriptPosition::effective(&mut observation, leaf);
                if effective == ScriptPosition::Mixed {
                    return EditingInlineStyleState {
                        active: false,
                        indeterminate: true,
                    };
                }
                effective == position
            } else {
                font.is_active(&mut observation, leaf)
            };
            active += usize::from(enabled);
        }
        EditingInlineStyleState {
            active: active == self.leaves.len(),
            indeterminate: active != 0 && active != self.leaves.len(),
        }
    }
}

struct InlineStyleEdit<'a, 's, 'p> {
    scope: &'a mut v8::PinScope<'s, 'p>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    change: InlineStyleChange<'a>,
    css: bool,
    hidden_endpoints: [bool; 2],
    bookmarks: &'a mut [SelectionBookmark; 2],
}

impl InlineStyleEdit<'_, '_, '_> {
    fn apply(&mut self) -> Option<bool> {
        if let Some(style) = self.change.removed_decoration() {
            return self.remove_decoration(style, style.decoration_line()?);
        }
        let mut changed = self.split_endpoints()?;
        let added_decoration = match self.change {
            InlineStyleChange::Toggle(style, true) => {
                style.decoration_line().map(|line| (style, line))
            }
            _ => None,
        };
        let mut blocked_wrappers = Vec::new();
        let sources = if self.change.clears_font_style() {
            InlineStyleSelection::collect(
                self.runtime(),
                self.document,
                self.host,
                self.bounds()?,
                InlineSelectionMode::FontSources,
            )?
        } else {
            self.selection()?
        };
        for node in sources.elements {
            if let Some((style, line)) = added_decoration {
                if self.css || self.is_strike_alias(node) {
                    changed |= self.combine_decorations(node, style, line)?;
                }
            } else if self.blocked_font_wrapper(node) {
                // Keep the font difference visible until wrapping_targets has
                // located the descendant that resets the inherited style.
                blocked_wrappers.push(node);
            } else {
                changed |= self.clear_conflicting_style(node)?;
            }
        }
        let script_position = self.change.script_position();
        if self.change.clears_background() || script_position == Some(ScriptPosition::Baseline) {
            return Some(changed);
        }
        let selection = self.selection()?;
        let targets = self.wrapping_targets(&selection);
        for node in blocked_wrappers {
            unwrap_editing_element(self.scope, self.runtime_ptr, node, self.bookmarks)?;
            changed = true;
        }
        let single_target = targets.len() == 1;
        let mut previous_parent = None;
        for (index, &(target, reuse_only)) in targets.iter().enumerate() {
            if self.css
                && let Some((_, line)) = added_decoration
            {
                // Siblings share one wrapper. A span covering a run by itself
                // can carry the decoration without introducing another span.
                let parent = self.dom().parent_node(target);
                let joined = parent == previous_parent
                    || targets
                        .get(index + 1)
                        .is_some_and(|&(next, _)| self.dom().parent_node(next) == parent);
                previous_parent = parent;
                if !joined && self.decorate_existing_span(target, line)? {
                    changed = true;
                    continue;
                }
            }
            if reuse_only {
                changed |= self.reuse_sibling_wrapper(target, self.change, self.css, None)?;
            } else {
                if !single_target || !self.apply_to_existing_wrapper(target)? {
                    self.wrap(target, self.change, self.css, None)?;
                }
                changed = true;
            }
        }
        if script_position.is_some() {
            return Some(changed);
        }
        // An inline wrapper cannot override a descendant's own CSS rule.
        // Apply the value directly to the remaining leaves in that case.
        for leaf in selection.leaves {
            if self.applied_to(leaf) {
                continue;
            }
            if is_text(self.runtime(), leaf) {
                if self.can_wrap(leaf) {
                    // A reset inside a longer run needs its own formatting.
                    // Honor legacy markup unless the tag itself is overridden.
                    if !self.css
                        && let Some((font, true)) = self.change.font_toggle()
                        && !self
                            .dom()
                            .is_html_element_named(self.dom().parent_node(leaf)?, font.tag())
                    {
                        self.wrap(leaf, self.change, false, None)?;
                        changed = true;
                        if self.applied_to(leaf) {
                            continue;
                        }
                    }
                    let declaration = self.change.declaration();
                    self.wrap(leaf, self.change, true, Some(&declaration))?;
                    changed = true;
                }
            } else {
                self.write_property(leaf, self.change.css_value())?;
                changed = true;
            }
        }
        Some(changed)
    }

    fn applied_to(&self, leaf: DomHandle) -> bool {
        // A legacy <b> uses relative weight and can resolve to 900.
        // Once it has made the text bold, keep the requested markup.
        match self.change {
            InlineStyleChange::Toggle(EditingInlineStyle::Bold, true) if !self.css => {
                EditingInlineStyle::Bold.is_active(&mut StyleObservation::new(self.runtime()), leaf)
            }
            _ => self.matches(leaf),
        }
    }

    fn blocked_font_wrapper(&self, node: DomHandle) -> bool {
        let Some((font, true)) = self.change.font_toggle() else {
            return false;
        };
        let Some(child) = self.dom().first_child(node) else {
            return false;
        };
        // Only a fully selected, simple wrapper with no other content is
        // redundant. Inline declarations are handled by clear_conflicting_style.
        self.dom().next_sibling(child).is_none()
            && self.dom().node(child).is_some_and(Node::is_element)
            && self.compatible_wrapper(node, self.change, false, None)
            && is_inline_node(self.runtime(), child)
            && !self.change.specified(self.runtime(), child)
            && !font.is_active(&mut StyleObservation::new(self.runtime()), child)
    }

    fn selection(&self) -> Option<InlineStyleSelection> {
        InlineStyleSelection::new(self.runtime(), self.document, self.host, self.bounds()?)
    }

    fn bounds(&self) -> Option<[Boundary; 2]> {
        Some([
            self.bookmarks[0].resolve(self.dom())?,
            self.bookmarks[1].resolve(self.dom())?,
        ])
    }

    fn split_endpoints(&mut self) -> Option<bool> {
        let mut split_sizes = Vec::new();
        let mut changed = self.split_endpoint(true, &mut split_sizes)?;
        changed |= self.split_endpoint(false, &mut split_sizes)?;
        if let Some((font, false)) = self.change.font_toggle() {
            changed |= self.push_down_font(font)?;
        } else if self.change.is_font_size() {
            changed |= self.push_down_font_size(&split_sizes)?;
        }
        Some(changed)
    }

    fn split_endpoint(&mut self, end: bool, split_sizes: &mut Vec<DomHandle>) -> Option<bool> {
        if self.hidden_endpoints[usize::from(end)] {
            return Some(false);
        }
        let mut point = self.bookmarks[usize::from(end)].resolve(self.dom())?;
        let node = self.dom().node(point.container)?;
        let split_text = is_text(self.runtime(), point.container)
            && point.offset != 0
            && (point.offset as usize) < editing_boundary_length(self.dom(), node, point.container);
        if split_text {
            point =
                split_bookmarked_text(self.scope, self.runtime_ptr, point, end, self.bookmarks)?;
        }
        // Enabling a font style can override a partially selected ancestor
        // inside its existing wrapper. Decoration removal edits its sources.
        if self.change.removed_decoration().is_some()
            || matches!(self.change.font_toggle(), Some((_, true)))
        {
            return Some(split_text);
        }
        if !split_text {
            point = lift_editing_boundary(self.dom(), self.host, point, end);
        }
        let ancestor =
            std::iter::successors(Some(point.container), |&node| self.dom().parent_node(node))
                .take_while(|&node| {
                    node != self.host
                        && self.is_editable(node)
                        && is_inline_node(self.runtime(), node)
                        && (!self.change.clears_font_style() || self.can_split_font_ancestor(node))
                })
                .filter(|&node| {
                    // The strikeThrough command normalizes the selected part
                    // of an <s> alias even when it specifies a different line.
                    (self.change.specified(self.runtime(), node) || self.is_strike_alias(node))
                        && boundary_at_ancestor_edge(self.dom(), point, node).is_none()
                        && (self.change.script_position().is_some()
                            || !self.matches(node)
                            || self.should_split_color_run(node))
                        // When the parent supplies the requested size, restore
                        // the old size on the unselected runs after both cuts.
                        && !(self.change.is_font_size() && self.font_size_to_push_down(node).is_some())
                        && (!self.change.paints_background()
                            || (self.parent_supplies_background(node)
                                && self.subtree_is_editable(node)))
                })
                .last();
        let Some(ancestor) = ancestor else {
            return Some(split_text);
        };
        let script_command = self.change.script_position().is_some();
        let size_command = self.change.is_font_size();
        let cleared_font = self.change.font_toggle().filter(|&(_, enabled)| !enabled);
        let legacy_color = !self.css
            && matches!(
                self.change,
                InlineStyleChange::Value(EditingInlineProperty::Color, _)
            );
        loop {
            let element = point.container;
            let splits_wrapper =
                (script_command || cleared_font.is_some() || size_command || legacy_color)
                    && point.offset > 0
                    && (point.offset as usize) < self.dom().child_handles(element).count();
            let color = if splits_wrapper && legacy_color {
                self.split_color_override(element)
            } else {
                None
            };
            point = split_bookmarked_element(self.scope, self.runtime_ptr, point, self.bookmarks)?;
            if splits_wrapper {
                let outside = if end {
                    self.dom()
                        .child_handles(point.container)
                        .nth(point.offset as usize)?
                } else {
                    element
                };
                if size_command && self.change.specified(self.runtime(), outside) {
                    split_sizes.push(outside);
                } else if let Some((font, _)) = cleared_font {
                    self.normalize_split_font_wrapper(outside, font)?;
                } else if let Some(original) = color {
                    self.replace_split_wrapper(
                        outside,
                        InlineStyleChange::Value(EditingInlineProperty::Color, &original),
                    )?;
                } else if script_command
                    && self
                        .dom()
                        .node(element)
                        .and_then(ScriptPosition::specified)
                        .is_some()
                {
                    self.simplify_split_script_wrapper(outside)?;
                }
            }
            if element == ancestor {
                return Some(true);
            }
        }
    }

    // When the selection inherits the requested color, restore the override
    // on the unselected text in legacy markup. Inspect the original span
    // before splitting, since its clone may have lost identifying attributes.
    fn split_color_override(&self, node: DomHandle) -> Option<EditingPropertyValue> {
        let element = self.dom().element(node)?;
        if !element.is_html_element("span") || element.attributes().len() != 1 {
            return None;
        }
        let style = self
            .runtime()
            .element_inline_style_declaration_state(node)?;
        if style.block.len() != 1 || style.block.property_priority("color") {
            return None;
        }
        let property = EditingInlineProperty::Color;
        let original = property.parse(&style.block.property_value("color")?)?;
        (original.attribute_value.is_some()
            && self.parent_supplies_font_value(node)
            && !self.matches(node)
            && InlineStyleChange::Value(property, &original)
                .matches(&mut StyleObservation::new(self.runtime()), node)
            && self.subtree_is_editable(node))
        .then_some(original)
    }

    // Isolate text crossing into a run in the other styling mode so it can
    // join the new wrapper.
    fn should_split_color_run(&self, node: DomHandle) -> bool {
        if !matches!(
            self.change,
            InlineStyleChange::Value(EditingInlineProperty::Color, _)
        ) {
            return false;
        }
        let Some(element) = self.dom().element(node) else {
            return false;
        };
        if element.attributes().len() != 1 {
            return false;
        }
        let other_mode = if self.change.legacy_tag(self.css) == Some("font") {
            element.is_html_element("span")
                && element
                    .attribute_ns("", "style")
                    .is_some_and(|style| self.change.matches_declaration(style))
        } else {
            element.is_html_element("font") && element.has_attribute("color")
        };
        if !other_mode || !self.subtree_is_editable(node) {
            return false;
        }
        let Some([start, end]) = self.bounds() else {
            return false;
        };
        let dom = self.dom();
        if !dom.dom().contains(node, start.container) || !dom.dom().contains(node, end.container) {
            return true;
        }
        // CSS mode also replaces a legacy font color around whole selected
        // children. Otherwise clearing a nested color would leave the text
        // inheriting the outer <font> instead of applying an explicit style.
        self.css
            && lift_editing_boundary(dom, node, start, false).container == node
            && lift_editing_boundary(dom, node, end, true).container == node
    }

    fn can_split_font_ancestor(&self, node: DomHandle) -> bool {
        let Some(element) = self.dom().node(node).and_then(Node::as_element) else {
            return true;
        };
        // A reset ends the inherited run. Never clone a container's identity
        // or split a wrapper around whole paragraphs.
        !self.matches(node)
            && is_modifiable_inline_element(element)
            && !self.dom().child_handles(node).any(|child| {
                self.dom()
                    .node(child)
                    .is_some_and(is_prohibited_paragraph_child)
            })
    }

    fn push_down_font(&mut self, font: EditingInlineStyle) -> Option<bool> {
        // Only ancestors of a boundary can have both selected and unselected
        // content. Clear their style once, then restore it on the untouched
        // inline runs inside each paragraph.
        let mut sources = Vec::new();
        let mut observation = StyleObservation::new(self.runtime());
        for point in self.bounds()? {
            for node in std::iter::successors(Some(point.container), |&n| self.dom().parent_node(n))
                .take_while(|&n| n != self.host && self.is_editable(n))
            {
                let Some(element) = self.dom().node(node)?.as_element() else {
                    continue;
                };
                if !font.is_active(&mut observation, node) {
                    break;
                }
                let declared =
                    raw_inline_style_property_value(self.runtime(), node, font.property());
                let simple = declared.as_deref().map_or_else(
                    || element.is_html_element(font.tag()),
                    |value| {
                        value == font.value(true)
                            || (font == EditingInlineStyle::Bold && value == "700")
                    },
                );
                if simple
                    && !sources.contains(&node)
                    && !element.has_attribute("is")
                    && !self
                        .runtime()
                        .element_inline_style_declaration_state(node)
                        .is_some_and(|style| style.block.property_priority(font.property()))
                {
                    sources.push(node);
                }
            }
        }
        let mut changed = false;
        for node in sources {
            let mut outside = self.unselected_children(node)?;
            // Restoring formatting on unselected children must never add a
            // wrapper around protected content.
            if outside.is_empty() || !self.subtree_is_editable(node) {
                continue;
            }
            outside.retain(|&child| {
                !self.matches(child) && !self.change.specified(self.runtime(), child)
            });
            if !self.clear_conflicting_style(node)? {
                continue;
            }
            changed = true;
            for child in outside {
                if self.matches(child) {
                    self.wrap(child, InlineStyleChange::Toggle(font, true), self.css, None)?;
                }
            }
        }
        Some(changed)
    }

    fn font_size_to_push_down(&self, node: DomHandle) -> Option<EditingPropertyValue> {
        let element = self.dom().node(node)?.as_element()?;
        let legacy = element.is_html_element("font");
        if !(legacy || element.is_html_element("p") || element.is_html_element("div"))
            || self.matches(node)
            || !self.parent_supplies_font_value(node)
            || self.dom().child_handles(node).any(|child| {
                self.dom()
                    .node(child)
                    .is_some_and(is_prohibited_paragraph_child)
            })
        {
            return None;
        }
        if legacy {
            // Only a plain size wrapper can be redistributed. Preserve other
            // attributes and let author CSS take precedence over the hint.
            if element.attributes().len() != 1 || !self.subtree_is_editable(node) {
                return None;
            }
            let size = self.dom().get_attribute_ns(node, None, "size")?;
            let property = EditingInlineProperty::FontSize;
            let original = property.parse(&size)?;
            return InlineStyleChange::Value(property, &original)
                .matches(&mut StyleObservation::new(self.runtime()), node)
                .then_some(original);
        }
        let style = self
            .runtime()
            .element_inline_style_declaration_state(node)?;
        if style.block.property_priority("font-size") {
            return None;
        }
        let size = style.block.property_value("font-size")?;
        // Only exact keyword matches have a legacy representation. Keep
        // lengths and percentages as specified, even when their computed
        // pixel size happens to equal a keyword.
        Some(EditingPropertyValue {
            attribute_value: (1..=7)
                .find(|&n| FontSize::from_html_size(n).to_css_string() == size)
                .map(|n| Arc::from(n.to_string())),
            css_value: size.into(),
            compare_specified: false,
            clears_background: false,
        })
    }

    fn push_down_font_size(&mut self, split_sizes: &[DomHandle]) -> Option<bool> {
        let mut changed = false;
        let property = EditingInlineProperty::FontSize;
        for end in [false, true] {
            // The selected part of a split wrapper will be cleared below.
            // Look outside it for the size the selection would still inherit.
            let point = self.bookmarks[usize::from(end)].resolve(self.dom())?;
            let point = outward_boundary(self.dom(), self.host, point, end);
            let Some(node) =
                std::iter::successors(Some(point.container), |&n| self.dom().parent_node(n))
                    .take_while(|&n| n != self.host && self.is_editable(n))
                    .find(|&n| self.change.specified(self.runtime(), n))
            else {
                continue;
            };
            let Some(original) = self.font_size_to_push_down(node) else {
                continue;
            };
            let mut outside = self.unselected_children(node)?;
            if outside.is_empty() {
                continue;
            }
            // Split runs keep their own declared size. Reapplying the outer
            // size around them would nest the two overrides again.
            outside.retain(|child| !split_sizes.contains(child));
            // An unselected child may have a size of its own. Relative sizes
            // still depend on this parent, absolute ones need no extra tag.
            let sizes = {
                let mut observation = StyleObservation::new(self.runtime());
                outside
                    .iter()
                    .map(|&child| property.effective_value(&mut observation, child))
                    .collect::<Vec<_>>()
            };
            if !self.clear_conflicting_style(node)? {
                continue;
            }
            changed = true;
            for (child, before) in outside.into_iter().zip(sizes) {
                if property.effective_value(&mut StyleObservation::new(self.runtime()), child)
                    != before
                {
                    self.wrap(
                        child,
                        InlineStyleChange::Value(property, &original),
                        self.css,
                        None,
                    )?;
                }
            }
        }
        Some(changed)
    }

    fn normalize_split_font_wrapper(
        &mut self,
        node: DomHandle,
        font: EditingInlineStyle,
    ) -> Option<()> {
        let element = self.dom().node(node)?.as_element()?;
        let change = InlineStyleChange::Toggle(font, true);
        // Only the simple presentation wrappers are interchangeable. Keep
        // strong/em, other weights, priorities and unrelated attributes.
        let replace = if self.css {
            element.is_html_element(font.tag()) && element.attributes().is_empty()
        } else {
            Self::is_css_font_wrapper(element, change)
        };
        if replace && self.subtree_is_editable(node) {
            self.replace_split_wrapper(node, change)?;
        }
        Some(())
    }

    fn replace_split_wrapper(
        &mut self,
        node: DomHandle,
        change: InlineStyleChange<'_>,
    ) -> Option<()> {
        let replacement = create_inline_style_wrapper(
            unsafe { &mut *self.runtime_ptr },
            self.document,
            change,
            self.css,
            None,
        );
        self.replace_inline_element(node, replacement)
    }

    fn simplify_split_script_wrapper(&mut self, node: DomHandle) -> Option<()> {
        let wrapper = self.dom().node(node)?.as_element()?;
        let Some(child) = self
            .dom()
            .first_child(node)
            .filter(|&child| self.dom().next_sibling(child).is_none())
        else {
            return Some(());
        };
        // A nested script keeps its own position. A lone placeholder after
        // text has no content left to format, unlike a break between lines.
        let nested_script = self
            .dom()
            .node(child)
            .and_then(ScriptPosition::specified)
            .is_some();
        let trailing_placeholder = self.dom().is_html_element_named(child, "br")
            && super::deletion::terminal_break(self.runtime(), self.host, child)
            && !super::line_break::starts_line(self.runtime(), self.host, child);
        if wrapper.attributes().is_empty()
            && (nested_script || trailing_placeholder)
            && is_inline_node(self.runtime(), child)
            && self.subtree_is_editable(node)
        {
            unwrap_editing_element(self.scope, self.runtime_ptr, node, self.bookmarks)?;
        }
        Some(())
    }

    fn remove_decoration(
        &mut self,
        style: EditingInlineStyle,
        line: TextDecorationLine,
    ) -> Option<bool> {
        let mut seen = HashSet::new();
        let mut sources = Vec::new();
        let mut observation = StyleObservation::new(self.runtime());
        for leaf in self.selection()?.leaves {
            for node in std::iter::successors(Some(leaf), |&node| self.dom().parent_node(node))
                .take_while(|&node| node != self.host && self.is_editable(node))
            {
                if seen.insert(node)
                    && self.dom().node(node).and_then(Node::as_element).is_some()
                    && computed_decoration_lines(&mut observation, node).contains(line)
                    && self.subtree_is_editable(node)
                {
                    let declared = DeclaredDecoration::read(self.runtime(), node);
                    if style.is_semantic(self.dom().node(node)?)
                        || declared
                            .as_ref()
                            .is_some_and(|declared| declared.lines.contains(line))
                    {
                        sources.push((node, declared));
                    }
                }
            }
        }
        if sources.is_empty() {
            return Some(false);
        }
        self.split_endpoints()?;
        for (node, declared) in sources {
            let source = self.dom().node(node)?.as_element()?;
            let preserve_tag = source.attributes().is_empty()
                && style.is_semantic(self.dom().node(node)?)
                && is_inline_node(self.runtime(), node)
                && match style {
                    EditingInlineStyle::Underline => {
                        // Only the tail is removed. Keep the existing <u> on the
                        // prefix, including when the range ends at offset zero
                        // of the following text instead of inside the wrapper.
                        let [start, end] = self.bounds()?;
                        let dom = self.dom();
                        dom.dom().contains(node, start.container)
                            && outward_boundary(dom, self.host, end, true)
                                == lift_editing_boundary(
                                    dom,
                                    self.host,
                                    node_edges(dom, node)?.1,
                                    true,
                                )
                    }
                    // A single <strike> redistributes its line using the current
                    // styling mode. A crossed boundary preserves each source.
                    EditingInlineStyle::StrikeThrough => {
                        source.is_html_element("s")
                            || self
                                .bounds()?
                                .iter()
                                .any(|point| !self.dom().dom().contains(node, point.container))
                    }
                    _ => false,
                };
            let node = if preserve_tag {
                self.isolate_decorated_content(node)?
            } else {
                node
            };
            let outside = self.unselected_children(node)?;
            let originally_presentational = is_decoration_element(self.dom().node(node)?);
            let element = self.dom().node(node)?.as_element()?;
            let remaining = declared
                .as_ref()
                .map_or(TextDecorationLine::NONE, |declared| declared.lines - line);
            let remove_tag = originally_presentational
                && !element.has_attribute("is")
                && (style.is_semantic(self.dom().node(node)?) || remaining.is_empty());
            if let Some(declared) = &declared
                && self.css
                && element.is_html_element("span")
                && outside.is_empty()
            {
                self.rewrite_span_decoration(node, remaining, declared)?;
            } else if let Some(declared) = &declared {
                let property = if declared.simple_shorthand {
                    TEXT_DECORATION
                } else {
                    TEXT_DECORATION_LINE
                };
                let value = if remaining.is_empty() && (!originally_presentational || remove_tag) {
                    String::new()
                } else {
                    remaining.to_css_string()
                };
                self.write_style(node, property, &value, declared.important)?;
            } else if !remove_tag {
                // Preserve a customized built-in element while clearing its
                // own decoration directly on that element.
                self.write_style(node, TEXT_DECORATION_LINE, "none", false)?;
            }
            let element = self.dom().node(node)?.as_element()?;
            if (remove_tag || element.is_html_element("span")) && element.attributes().is_empty() {
                unwrap_editing_element(self.scope, self.runtime_ptr, node, self.bookmarks)?;
            } else if remove_tag {
                self.replace_inline_tag(node, "span")?;
            }
            let declaration = declared
                .as_ref()
                .and_then(|declared| declared.retained_declaration(line))
                .or_else(|| {
                    (preserve_tag && self.css && !outside.is_empty())
                        .then(|| format!("{TEXT_DECORATION_LINE}: {};", line.to_css_string()))
                });
            for child in outside {
                self.wrap(
                    child,
                    InlineStyleChange::Toggle(style, true),
                    self.css,
                    declaration.as_deref(),
                )?;
            }
        }
        Some(true)
    }

    // Keep the source tag around each untouched run. If a boundary falls
    // inside another inline element, leave that element intact and handle
    // its unselected descendants when redistributing the decoration.
    fn isolate_decorated_content(&mut self, node: DomHandle) -> Option<DomHandle> {
        let [start, end] = selection_overlap(self.dom(), node, self.bounds()?)??;
        for (boundary, after) in [(end, true), (start, false)] {
            let Some(point) = boundary else { continue };
            let mut point = lift_editing_boundary(self.dom(), node, point, after);
            while point.container != node {
                let (before, past) = node_edges(self.dom(), point.container)?;
                point = if after { past } else { before };
            }
            split_bookmarked_element(self.scope, self.runtime_ptr, point, self.bookmarks)?;
            if !after && point.offset != 0 {
                return self.dom().next_sibling(node);
            }
        }
        Some(node)
    }

    fn unselected_children(&self, node: DomHandle) -> Option<Vec<DomHandle>> {
        let dom = self.dom();
        let [start, end] = self.bounds()?;
        let bounds = [
            outward_boundary(dom, self.host, start, false),
            outward_boundary(dom, self.host, end, true),
        ];
        let mut outside = Vec::new();
        let mut pending = dom.child_handles_reversed(node).collect::<Vec<_>>();
        while let Some(child) = pending.pop() {
            match selection_overlap(dom, child, bounds)? {
                Some([None, None]) => {}
                None if self.can_wrap(child) && is_inline_node(self.runtime(), child) => {
                    outside.push(child);
                }
                _ => pending.extend(dom.child_handles_reversed(child)),
            }
        }
        Some(outside)
    }

    fn is_strike_alias(&self, node: DomHandle) -> bool {
        matches!(
            self.change,
            InlineStyleChange::Toggle(EditingInlineStyle::StrikeThrough, true)
        ) && self.dom().is_html_element_named(node, "s")
    }

    fn replace_strike_alias(
        &mut self,
        node: DomHandle,
        declared: &DeclaredDecoration,
    ) -> Option<()> {
        // The selected <s> has already been split from its unselected siblings.
        // Carry the original line on the outer element in legacy mode.
        let use_u = !self.css
            && declared.lines == TextDecorationLine::UNDERLINE
            && declared.appearance.is_empty()
            && !declared.important;
        let wrapper = self.replace_inline_tag(node, if use_u { "u" } else { "span" })?;
        if use_u {
            let property = if declared.simple_shorthand {
                TEXT_DECORATION
            } else {
                TEXT_DECORATION_LINE
            };
            self.write_style(wrapper, property, "", false)?;
        } else if self.css || declared.simple_shorthand {
            if declared.simple_shorthand {
                self.write_style(wrapper, TEXT_DECORATION, "", false)?;
            }
            let mut lines = declared.lines;
            if self.css {
                lines |= TextDecorationLine::LINE_THROUGH;
            }
            self.write_style(
                wrapper,
                TEXT_DECORATION_LINE,
                &lines.to_css_string(),
                declared.important,
            )?;
        }
        if !self.css {
            let children = self.dom().child_handles(wrapper).collect::<Vec<_>>();
            for child in children {
                if self.can_wrap(child) && !self.matches(child) {
                    self.wrap(child, self.change, false, None)?;
                }
            }
        }
        Some(())
    }

    fn combine_decorations(
        &mut self,
        node: DomHandle,
        command: EditingInlineStyle,
        line: TextDecorationLine,
    ) -> Option<bool> {
        let dom_node = self.dom().node(node)?;
        let element = dom_node.as_element()?;
        let presentation = is_decoration_element(dom_node);
        let declared = DeclaredDecoration::read(self.runtime(), node);
        // An insertion or deletion carries meaning beyond its default line.
        // Add the new decoration in place without replacing the element.
        if !(presentation
            || element.is_html_element("span") && declared.is_some()
            || is_modification_element(dom_node) && is_inline_node(self.runtime(), node))
            || !self.subtree_is_editable(node)
        {
            return Some(false);
        }
        let Some(style) = StyleObservation::new(self.runtime())
            .read(node)
            .computed_values()
        else {
            return Some(false);
        };
        let lines = style.clone_text_decoration_line();
        // A fully selected plain tag can join the neighboring text. As for
        // other selected <s> aliases, use the line longhand in CSS mode.
        if lines == line
            && command.is_semantic(dom_node)
            && element.attributes().is_empty()
            && has_default_decoration_appearance(&style)
            && is_inline_node(self.runtime(), node)
        {
            if self.css && self.is_strike_alias(node) {
                let wrapper = self.replace_inline_tag(node, "span")?;
                self.write_style(wrapper, TEXT_DECORATION_LINE, command.value(true), false)?;
            } else {
                unwrap_editing_element(self.scope, self.runtime_ptr, node, self.bookmarks)?;
            }
            return Some(true);
        }
        // If this tag's own decoration was suppressed, keep the tag and
        // apply the requested line in a separate wrapper.
        if lines.is_empty() || lines.contains(line) || element.is_html_element(command.tag()) {
            return Some(false);
        }
        let replace = presentation
            && (element.attributes().is_empty()
                || element.attributes().len() == 1 && element.has_attribute("style"));
        if replace
            && self.is_strike_alias(node)
            && let Some(declared) = &declared
            && declared.lines == lines
            && is_inline_node(self.runtime(), node)
        {
            self.replace_strike_alias(node, declared)?;
            return Some(true);
        }
        if !self.css {
            return Some(false);
        }
        if element.is_html_element("span")
            && let Some(declared) = &declared
        {
            self.rewrite_span_decoration(node, lines | line, declared)?;
            return Some(true);
        }
        let node = if replace {
            self.replace_inline_tag(node, "span")?
        } else {
            node
        };
        self.write_decoration_lines(node, lines | line, &style, declared)?;
        Some(true)
    }

    fn rewrite_span_decoration(
        &mut self,
        node: DomHandle,
        lines: TextDecorationLine,
        declared: &DeclaredDecoration,
    ) -> Option<()> {
        // CSS editing rebuilds a fully selected span's explicit decoration from
        // its visible lines. Reset the old appearance only on that run.
        let lines = lines - TextDecorationLine::BLINK;
        let property = if declared.simple_shorthand || !declared.appearance.is_empty() {
            TEXT_DECORATION
        } else {
            TEXT_DECORATION_LINE
        };
        let value = if lines.is_empty() {
            String::new()
        } else {
            lines.to_css_string()
        };
        self.write_style(node, property, &value, declared.important)
    }

    fn decorate_existing_span(
        &mut self,
        node: DomHandle,
        line: TextDecorationLine,
    ) -> Option<bool> {
        // Explicit lines are handled by combine_decorations before wrapping.
        if !self.dom().is_html_element_named(node, "span")
            || DeclaredDecoration::read(self.runtime(), node).is_some()
        {
            return Some(false);
        }
        let Some(style) = StyleObservation::new(self.runtime())
            .read(node)
            .computed_values()
        else {
            return Some(false);
        };
        self.write_decoration_lines(node, line, &style, None)?;
        Some(true)
    }

    fn write_decoration_lines(
        &mut self,
        node: DomHandle,
        lines: TextDecorationLine,
        style: &ComputedValues,
        declared: Option<DeclaredDecoration>,
    ) -> Option<()> {
        // Using the shorthand also resets the color, style and thickness.
        let property = if declared.as_ref().is_none_or(|d| d.simple_shorthand)
            && has_default_decoration_appearance(style)
        {
            TEXT_DECORATION
        } else {
            TEXT_DECORATION_LINE
        };
        let important = declared.is_some_and(|d| d.important);
        self.write_style(node, property, &lines.to_css_string(), important)
    }

    fn clear_conflicting_style(&mut self, node: DomHandle) -> Option<bool> {
        let dom_node = self.dom().node(node)?;
        let element = dom_node.as_element()?;
        let has_property = self.change.has_inline_declaration(self.runtime(), node);
        if self.change.legacy_tag(self.css) == Some("font")
            && element.is_html_element("font")
            && let Some((name @ ("color" | "size"), value)) = self.change.font_attribute()
            && !self.parent_supplies_font_value(node)
            && self.subtree_is_editable(node)
        {
            let replace_attribute =
                self.dom().get_attribute_ns(node, None, name).as_deref() != Some(value);
            if has_property {
                self.write_property(node, "")?;
            }
            if replace_attribute {
                self.write_font_attribute(node, name, value)?;
            }
            return Some(has_property || replace_attribute);
        }
        let value_command = matches!(self.change, InlineStyleChange::Value(_, _));
        let script_command = self.change.script_position().is_some();
        let replace_font_wrapper =
            self.should_replace_font_wrapper(dom_node) && is_inline_node(self.runtime(), node);
        // A selected font wrapper can be removed by moving its children
        // intact, including children which are not themselves editable.
        let clear_wrapper =
            self.change.clears_font_style() && is_modifiable_inline_element(element);
        if !self.change.specified(self.runtime(), node)
            || (!value_command && !script_command && !replace_font_wrapper && self.matches(node))
            || (!clear_wrapper && !self.subtree_is_editable(node))
        {
            return Some(false);
        }
        let remove_tag = (if script_command {
            ScriptPosition::specified(dom_node).is_some()
        } else {
            matches!(self.change, InlineStyleChange::Toggle(font, enabled) if (!enabled || replace_font_wrapper) && font.is_semantic(dom_node))
        }) && !element.has_attribute("is");
        if has_property && self.change.paints_background() {
            if self.matches(node) {
                return Some(false);
            }
            if !self.parent_supplies_background(node) {
                self.write_property(node, self.change.css_value())?;
                return Some(true);
            }
        }
        let remove_font_attribute = match self.change {
            InlineStyleChange::Value(property, _) if element.is_html_element("font") => property
                .font_attribute()
                .filter(|name| self.dom().get_attribute_ns(node, None, name).is_some()),
            _ => None,
        };
        if has_property {
            self.write_property(node, "")?;
        }
        if let Some(name) = remove_font_attribute {
            unsafe { &mut *self.runtime_ptr }
                .remove_attribute_ns_appending_to_current_reaction_queue(
                    self.scope,
                    self.runtime_ptr,
                    node,
                    None,
                    name,
                );
        }
        let element = self.dom().node(node)?.as_element()?;
        let empty_style_wrapper = (has_property && element.is_html_element("span")
            || remove_font_attribute.is_some())
            && element.attributes().is_empty()
            && is_inline_node(self.runtime(), node);
        if (remove_tag && element.attributes().is_empty()) || empty_style_wrapper {
            unwrap_editing_element(self.scope, self.runtime_ptr, node, self.bookmarks)?;
        } else if remove_tag {
            self.replace_inline_tag(node, "span")?;
        }
        Some(has_property || remove_tag || remove_font_attribute.is_some())
    }

    fn parent_supplies_font_value(&self, node: DomHandle) -> bool {
        matches!(self.change, InlineStyleChange::Value(_, value) if !value.compare_specified)
            && self
                .dom()
                .parent_node(node)
                .is_some_and(|parent| self.matches(parent))
    }

    fn parent_supplies_background(&self, node: DomHandle) -> bool {
        let InlineStyleChange::Value(EditingInlineProperty::BackgroundColor, value) = self.change
        else {
            return false;
        };
        if value.compare_specified {
            return false;
        }
        let Some(parent) = self.dom().parent_node(node) else {
            return false;
        };
        let mut observation = StyleObservation::new(self.runtime());
        if observation
            .read(node)
            .computed_values()
            .is_none_or(|style| has_background_image(&style))
        {
            return false;
        }
        observation
            .read(parent)
            .computed_values()
            .and_then(|style| effective_background_color(&mut observation, parent, style, true))
            .is_some_and(|color| color == *value.css_value)
    }

    fn can_paint_existing_wrapper(&self, node: DomHandle) -> bool {
        self.change.paints_background()
            && self
                .dom()
                .node(node)
                .and_then(Node::as_element)
                .is_some_and(|element| {
                    element.is_html_element("font")
                        || element.is_html_element("span") && element.has_attribute("style")
                })
            && StyleObservation::new(self.runtime())
                .read(node)
                .rendered_style_facts()
                .is_some_and(|style| style.display == ComputedDisplayKind::Inline)
    }

    fn apply_to_existing_wrapper(&mut self, node: DomHandle) -> Option<bool> {
        if self.can_paint_existing_wrapper(node) {
            self.write_property(node, self.change.css_value())?;
        } else if self.change.legacy_tag(self.css) == Some("font")
            && self.dom().is_html_element_named(node, "font")
            && let Some((name, value)) = self.change.font_attribute()
        {
            self.write_font_attribute(node, name, value)?;
        } else {
            return Some(false);
        }
        Some(true)
    }

    fn should_replace_font_wrapper(&self, node: &Node) -> bool {
        let Some((style, enabled)) = self.change.font_toggle() else {
            return false;
        };
        let Some(element) = node.as_element() else {
            return false;
        };
        if !enabled {
            // Removing the inner formatting can leave a redundant reset.
            // Keep it when it still shields the text from an inherited style.
            return Self::is_css_font_wrapper(element, self.change)
                && self
                    .change
                    .can_inherit_through(&mut StyleObservation::new(self.runtime()), node.id());
        }
        if element.attributes().is_empty() && style.is_semantic(node) {
            return self.css || !node.is_html_element_named(style.tag());
        }
        !self.css && Self::is_css_font_wrapper(element, self.change)
    }

    fn replace_inline_tag(&mut self, node: DomHandle, tag: &str) -> Option<DomHandle> {
        let runtime = unsafe { &mut *self.runtime_ptr };
        let replacement = copy_editing_element(runtime, self.document, node, tag, false)?;
        self.replace_inline_element(node, replacement)?;
        Some(replacement)
    }

    fn replace_inline_element(&mut self, node: DomHandle, replacement: DomHandle) -> Option<()> {
        super::replace_editing_element(
            self.scope,
            self.runtime_ptr,
            node,
            Some(replacement),
            self.bookmarks,
        )
    }

    fn wrapping_targets(&self, selection: &InlineStyleSelection) -> Vec<(DomHandle, bool)> {
        let contained: HashSet<_> = selection.elements.iter().copied().collect();
        let mut observation = StyleObservation::new(self.runtime());
        let mut seen = HashMap::new();
        let mut targets = Vec::new();
        let bounds = self.bounds();
        let reuse_existing_style = matches!(self.change.font_toggle(), Some((_, true)));
        let keeps_existing_wrapper = |node| {
            self.change
                .preserves_other_wrapper(self.runtime(), node, self.css)
                && selection
                    .leaves
                    .first()
                    .zip(selection.leaves.last())
                    .is_some_and(|(&first, &last)| {
                        let dom = self.dom().dom();
                        dom.is_ancestor(node, first) && dom.is_ancestor(node, last)
                    })
                && (self.change.font_toggle().is_none()
                    || !bounds.is_some_and(|bounds| {
                        matches!(
                            selection_overlap(self.dom(), node, bounds),
                            Some(Some([None, None]))
                        )
                    }))
        };
        for &leaf in &selection.leaves {
            // Visit already styled content in document order too. It may
            // join a wrapper that exists when this part of the range is edited.
            let reuse_only = self.change.matches(&mut observation, leaf);
            if reuse_only && !reuse_existing_style {
                continue;
            }
            if !self.can_wrap(leaf) {
                continue;
            }
            let mut target = leaf;
            while let Some(node) = self.dom().parent_node(target) {
                if !contained.contains(&node)
                    || !self.can_wrap(node)
                    || self.change.specified(self.runtime(), node)
                    || keeps_existing_wrapper(node)
                    || !is_inline_node(self.runtime(), node)
                    || !self.subtree_is_editable(node)
                    || self.change.matches(&mut observation, node) != reuse_only
                {
                    break;
                }
                if !reuse_only && !self.change.can_inherit_through(&mut observation, node) {
                    // A fully selected element with its own font (e.g. code)
                    // can join a neighboring font run. Its contents still
                    // need their own wrapper inside the element.
                    if matches!(
                        self.change,
                        InlineStyleChange::Value(EditingInlineProperty::FontFamily, _)
                    ) && seen.insert(node, true).is_none()
                    {
                        targets.push((node, true));
                    }
                    break;
                }
                target = node;
            }
            if seen.insert(target, reuse_only).is_none() {
                targets.push((target, reuse_only));
            }
        }
        targets.retain(|&(target, reuse_only)| {
            std::iter::successors(self.dom().parent_node(target), |&parent| {
                self.dom().parent_node(parent)
            })
            .take_while(|&parent| parent != self.host)
            // A neighbor reuse can move an ancestor without changing a
            // descendant that still needs its own formatting.
            .all(|parent| {
                !seen
                    .get(&parent)
                    .is_some_and(|&parent_reuse_only| reuse_only || !parent_reuse_only)
            })
        });
        targets
    }

    fn wrap(
        &mut self,
        node: DomHandle,
        change: InlineStyleChange<'_>,
        css: bool,
        declaration: Option<&str>,
    ) -> Option<()> {
        if self.reuse_sibling_wrapper(node, change, css, declaration)? {
            return Some(());
        }
        let parent = self.dom().parent_node(node)?;
        let runtime = unsafe { &mut *self.runtime_ptr };
        let wrapper = create_inline_style_wrapper(runtime, self.document, change, css, declaration);
        runtime
            .insert_before_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                parent,
                wrapper,
                Some(node),
            )
            .then_some(())?;
        self.move_into_wrapper(node, wrapper, None)
    }

    fn move_into_wrapper(
        &mut self,
        node: DomHandle,
        wrapper: DomHandle,
        before: Option<DomHandle>,
    ) -> Option<()> {
        let parent = self.dom().parent_node(node)?;
        move_children_preserving_ranges(
            self.scope,
            self.runtime_ptr,
            parent,
            (wrapper, before),
            &[node],
            false,
        )
    }

    fn nested_font_wrapper(
        &self,
        mut node: DomHandle,
        change: InlineStyleChange<'_>,
    ) -> Option<DomHandle> {
        let dom = self.dom();
        let mut observation = StyleObservation::new(self.runtime());
        loop {
            let element = dom.node(node)?.as_element()?;
            let child = dom.first_child(node)?;
            if dom.next_sibling(child).is_some() || !dom.node(child)?.is_element() {
                return None;
            }
            // Only reorder a chain of modifiable inline elements through
            // which the requested font style can be inherited.
            if !is_modifiable_inline_element(element)
                || !self.is_editable(node)
                || !matches!(
                    observation.read(node).rendered_style_facts()?.display,
                    ComputedDisplayKind::Inline | ComputedDisplayKind::Contents
                )
                || change.specified(self.runtime(), node)
                || !change.can_inherit_through(&mut observation, node)
            {
                return None;
            }
            if self.compatible_wrapper(child, change, false, None) {
                return Some(child);
            }
            node = child;
        }
    }

    fn lift_font_wrapper(&mut self, outer: DomHandle, wrapper: DomHandle) -> Option<()> {
        // Move the existing nodes, keeping ranges in the wrapper's old
        // contents with those contents as the wrapper changes position.
        let parent = self.dom().parent_node(wrapper)?;
        let children = self.dom().child_handles(wrapper).collect::<Vec<_>>();
        move_children_preserving_ranges(
            self.scope,
            self.runtime_ptr,
            wrapper,
            (parent, Some(wrapper)),
            &children,
            true,
        )?;
        let parent = self.dom().parent_node(outer)?;
        let next = self.dom().next_sibling(outer);
        self.move_into_wrapper(wrapper, parent, next)?;
        self.move_into_wrapper(outer, wrapper, None)
    }

    fn reuse_sibling_wrapper(
        &mut self,
        node: DomHandle,
        change: InlineStyleChange<'_>,
        mut css: bool,
        declaration: Option<&str>,
    ) -> Option<bool> {
        if declaration.is_none()
            && let Some((font, true)) = change.font_toggle()
        {
            let siblings = [
                self.dom().previous_sibling(node),
                self.dom().next_sibling(node),
            ];
            for outer in siblings.into_iter().flatten() {
                if let Some(wrapper) = self.nested_font_wrapper(outer, change) {
                    // A lifted B or I can also absorb a matching sibling
                    // on the other side, even when new wrappers use CSS.
                    if self.dom().is_html_element_named(wrapper, font.tag()) {
                        css = false;
                    }
                    self.lift_font_wrapper(outer, wrapper)?;
                }
            }
        }
        let previous = self
            .dom()
            .previous_sibling(node)
            .filter(|&sibling| self.compatible_wrapper(sibling, change, css, declaration));
        let next = self
            .dom()
            .next_sibling(node)
            .filter(|&sibling| self.compatible_wrapper(sibling, change, css, declaration));
        if let Some(previous) = previous {
            self.move_into_wrapper(node, previous, None)?;
            if let Some(next) = next {
                self.merge_wrappers(previous, next)?;
            }
        } else if let Some(next) = next {
            let first_child = self.dom().first_child(next);
            self.move_into_wrapper(node, next, first_child)?;
        } else {
            return Some(false);
        }
        Some(true)
    }

    fn is_css_font_wrapper(element: &Element, change: InlineStyleChange<'_>) -> bool {
        if change.font_toggle().is_none()
            || !element.is_html_element("span")
            || element.attributes().len() != 1
        {
            return false;
        }
        let Some(value) = element.attribute_ns("", "style") else {
            return false;
        };
        let property = change.property();
        let block = moli_css_parse::parse_declaration_block(value);
        block.len() == 1
            && !block.property_priority(property)
            && block.property_value(property).is_some_and(|value| {
                value == change.css_value()
                    || matches!(
                        (change.font_toggle(), value.as_str()),
                        (Some((EditingInlineStyle::Bold, true)), "700")
                            | (Some((EditingInlineStyle::Bold, false)), "400")
                    )
            })
    }

    fn compatible_wrapper(
        &self,
        node: DomHandle,
        change: InlineStyleChange<'_>,
        css: bool,
        declaration: Option<&str>,
    ) -> bool {
        let Some(element) = self.dom().node(node).and_then(Node::as_element) else {
            return false;
        };
        let legacy_tag = declaration
            .is_none()
            .then(|| change.legacy_tag(css))
            .flatten();
        let mut observation = StyleObservation::new(self.runtime());
        let matches = match (legacy_tag, change) {
            // styleWithCSS only chooses the markup for a new run. An adjacent
            // span can already provide the line in either editing mode.
            (_, InlineStyleChange::Toggle(style, true))
                if declaration.is_none()
                    && element.is_html_element("span")
                    && let Some(line) = style.decoration_line() =>
            {
                element.attributes().len() == 1
                    && DeclaredDecoration::read(self.runtime(), node)
                        .is_some_and(|declared| declared.standalone_line && declared.lines == line)
                    && is_inline_node(self.runtime(), node)
                    && observation
                        .read(node)
                        .computed_values()
                        .is_some_and(|computed| {
                            computed.clone_text_decoration_line() == line
                                && has_default_decoration_appearance(&computed)
                        })
            }
            (Some(tag), InlineStyleChange::Toggle(_, _)) => {
                // styleWithCSS chooses the new wrapper. An existing simple
                // span can already express the requested font style.
                element.attributes().is_empty() && element.is_html_element(tag)
                    || Self::is_css_font_wrapper(element, change)
            }
            (Some("font"), InlineStyleChange::Value(_, _)) => {
                element.is_html_element("font")
                    && element.attributes().len() == 1
                    && change.font_attribute().is_some_and(|(name, value)| {
                        self.dom().get_attribute_ns(node, None, name).as_deref() == Some(value)
                    })
            }
            _ if declaration.is_none() && change.font_toggle().is_some() => {
                Self::is_css_font_wrapper(element, change)
            }
            _ => {
                element.is_html_element("span")
                    && element.attributes().len() == 1
                    && element.attribute("style").is_some_and(|value| {
                        declaration.map_or_else(
                            || change.matches_declaration(value),
                            |style| value == style,
                        )
                    })
            }
        };
        matches
            && self.is_editable(node)
            && self.subtree_is_editable(node)
            && (change.font_toggle().is_none() || is_inline_node(self.runtime(), node))
            && change.matches(&mut observation, node)
    }

    fn merge_wrappers(&mut self, first: DomHandle, second: DomHandle) -> Option<()> {
        let parent = self.dom().parent_node(second)?;
        let offset = self.dom().child_handles(first).count() as u32;
        let children = self.dom().child_handles(second).collect::<Vec<_>>();
        let count = children.len() as u32;
        move_children_preserving_ranges(
            self.scope,
            self.runtime_ptr,
            second,
            (first, None),
            &children,
            true,
        )?;
        unsafe { &mut *self.runtime_ptr }
            .remove_child_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                parent,
                second,
            )
            .then_some(())?;
        let dom = unsafe { &*self.runtime_ptr }.dom_host();
        for (bookmark, end) in self.bookmarks.iter_mut().zip([false, true]) {
            bookmark.follow_removed_container(
                dom,
                second,
                Boundary {
                    container: first,
                    offset,
                },
                count,
                end,
            );
        }
        Some(())
    }

    fn write_property(&mut self, node: DomHandle, value: &str) -> Option<()> {
        self.write_style(node, self.change.property(), value, false)
    }

    fn write_font_attribute(&mut self, node: DomHandle, name: &str, value: &str) -> Option<()> {
        unsafe { &mut *self.runtime_ptr }
            .set_attribute_ns_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                node,
                None,
                None,
                name,
                name,
                value,
            )
            .then_some(())
    }

    fn write_style(
        &mut self,
        node: DomHandle,
        property: &str,
        value: &str,
        important: bool,
    ) -> Option<()> {
        write_editing_style(
            self.scope,
            self.runtime_ptr,
            node,
            property,
            value,
            important,
        )
    }

    fn can_wrap(&self, node: DomHandle) -> bool {
        let dom = self.dom();
        node != self.host
            && dom
                .node(node)
                .is_some_and(|node| !is_prohibited_paragraph_child(node))
            && dom
                .parent_node(node)
                .and_then(|parent| dom.node(parent))
                .and_then(Node::as_element)
                .is_some_and(|parent| {
                    parent.namespace() == XHTML_NS
                        && !matches!(
                            parent.local_name(),
                            "table"
                                | "colgroup"
                                | "thead"
                                | "tbody"
                                | "tfoot"
                                | "tr"
                                | "ol"
                                | "ul"
                                | "dl"
                                | "select"
                                | "optgroup"
                                | "option"
                        )
                })
    }

    fn subtree_is_editable(&self, node: DomHandle) -> bool {
        let mut pending = self.dom().child_handles_reversed(node).collect::<Vec<_>>();
        while let Some(child) = pending.pop() {
            if !self.is_editable(child) {
                return false;
            }
            pending.extend(self.dom().child_handles_reversed(child));
        }
        true
    }

    fn is_editable(&self, node: DomHandle) -> bool {
        node_has_rich_editing_host(self.runtime(), self.document, self.host, node)
    }

    fn matches(&self, node: DomHandle) -> bool {
        self.change
            .matches(&mut StyleObservation::new(self.runtime()), node)
    }

    fn runtime(&self) -> &PageScriptHost {
        unsafe { &*self.runtime_ptr }
    }

    fn dom(&self) -> &DomHost {
        self.runtime().dom_host()
    }
}

fn is_modifiable_inline_element(element: &Element) -> bool {
    if element.namespace() != XHTML_NS {
        return false;
    }
    let allowed: &[&str] = match element.local_name() {
        "a" => &["href", "style"],
        "font" => &["color", "face", "size", "style"],
        "b" | "em" | "i" | "s" | "span" | "strike" | "strong" | "sub" | "sup" | "u" => &["style"],
        _ => return false,
    };
    element
        .attributes()
        .iter()
        .all(|attr| attr.namespace().is_empty() && allowed.contains(&attr.local_name()))
}

fn css_styling_enabled(runtime: &PageScriptHost, document: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(document)
        .and_then(Node::as_document)
        .is_some_and(|document| document.css_styling_enabled())
}

pub(super) fn write_editing_style(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    node: DomHandle,
    property: &str,
    value: &str,
    important: bool,
) -> Option<()> {
    let style = style_for_element_handle(scope, runtime_ptr, node)?;
    set_style_property_from_object(scope, style, property, value, important);
    let runtime = unsafe { &mut *runtime_ptr };
    if value.is_empty()
        && runtime
            .dom_host()
            .get_attribute_ns(node, None, "style")
            .as_deref()
            == Some("")
    {
        runtime.remove_attribute_ns_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            node,
            None,
            "style",
        );
    }
    Some(())
}

pub(super) fn unlinked_style_wrapper(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    anchor: DomHandle,
) -> Option<DomHandle> {
    // Only the link's own declarations survive unlinking. In particular,
    // don't turn the link's default color or underline into inline styles.
    let style = runtime.element_inline_style_declaration_state(anchor)?;
    let block = &style.block;
    if block.is_empty() {
        return None;
    }
    if !css_styling_enabled(runtime, document)
        && block.len() == 1
        && let Some(name) = block.item(0)
        && matches!(
            name.as_str(),
            "font-weight" | "font-style" | "font-family" | "color" | TEXT_DECORATION
        )
        && !block.property_priority(&name)
        && let Some(value) = block.property_value(&name)
    {
        drop(style);
        return Some(create_formatting_wrapper(runtime, document, &name, &value));
    }
    let declaration = block.css_text();
    drop(style);
    Some(create_style_span(runtime, document, &declaration))
}

fn create_style_span(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    declaration: &str,
) -> DomHandle {
    let wrapper = create_editing_element(runtime, document, "span");
    runtime
        .dom_host_mut()
        .set_attribute(wrapper, "style", declaration);
    wrapper
}

pub(super) fn create_block_style_wrapper(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    property: &str,
    value: &str,
    declaration: Option<&str>,
) -> DomHandle {
    if let Some(declaration) = declaration {
        return create_style_span(runtime, document, declaration);
    }
    create_formatting_wrapper(runtime, document, property, value)
}

fn create_formatting_wrapper(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    property: &str,
    value: &str,
) -> DomHandle {
    let css = css_styling_enabled(runtime, document);
    let command = match property {
        "color" => Some(EditingInlineProperty::Color),
        "font-family" => Some(EditingInlineProperty::FontFamily),
        _ => None,
    };
    if let Some((property, parsed)) =
        command.and_then(|cmd| cmd.parse(value).map(|value| (cmd, value)))
    {
        return create_inline_style_wrapper(
            runtime,
            document,
            InlineStyleChange::Value(property, &parsed),
            css,
            None,
        );
    }
    if !css {
        let tag = match (property, value) {
            ("font-weight", "bold" | "700") => Some("b"),
            ("font-style", "italic") => Some("i"),
            (TEXT_DECORATION, "underline") => Some("u"),
            (TEXT_DECORATION, "line-through") => Some("s"),
            _ => None,
        };
        if let Some(tag) = tag {
            return create_editing_element(runtime, document, tag);
        }
    }
    create_style_span(runtime, document, &format!("{property}: {value};"))
}

pub(super) fn block_decoration_for_join(
    runtime: &PageScriptHost,
    block: DomHandle,
) -> Option<(String, Option<String>)> {
    let decoration = DeclaredDecoration::read(runtime, block)?;
    (!decoration.lines.is_empty()).then(|| {
        (
            decoration.lines.to_css_string(),
            decoration.retained_declaration(decoration.lines),
        )
    })
}

fn is_decoration_element(node: &Node) -> bool {
    EditingInlineStyle::Underline.is_semantic(node)
        || EditingInlineStyle::StrikeThrough.is_semantic(node)
}

fn is_modification_element(node: &Node) -> bool {
    node.is_html_element_named("ins") || node.is_html_element_named("del")
}

fn create_inline_style_wrapper(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    change: InlineStyleChange<'_>,
    css: bool,
    declaration: Option<&str>,
) -> DomHandle {
    if declaration.is_none()
        && let Some(tag) = change.legacy_tag(css)
    {
        let wrapper = create_editing_element(runtime, document, tag);
        if let Some((name, value)) = change.font_attribute() {
            runtime
                .dom_host_mut()
                .set_attribute_ns(wrapper, None, None, name, value);
        }
        return wrapper;
    }
    let span = create_editing_element(runtime, document, "span");
    if let Some(style) = declaration {
        runtime
            .dom_host_mut()
            .set_attribute_ns(span, None, None, "style", style);
    } else {
        runtime
            .dom_host_mut()
            .set_attribute_ns(span, None, None, "style", &change.declaration());
    }
    span
}

pub(super) fn preserve_lifted_block_styles(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    fragment: DomHandle,
    context: DomHandle,
    ancestor: DomHandle,
) -> Option<()> {
    // Lifting a paragraph past an inline wrapper loses the commands it
    // would have inherited at the insertion point. Only restore differences
    // from its new parent, while the pasted nodes are still detached.
    let parent = runtime.dom_host().parent_node(ancestor)?;
    let mut styles = EditingInlineStyleOverrides::new(host);
    styles.collect_wrappers(&mut StyleObservation::new(runtime), context, parent)?;
    styles.retain_changes_for_node(runtime, parent);
    let css = css_styling_enabled(runtime, document);
    for change in styles.changes() {
        let mut blocks = runtime.dom_host().child_nodes(fragment)?;
        while let Some(block) = blocks.pop() {
            let node = runtime.dom_host().node(block)?;
            if !is_prohibited_paragraph_child(node) {
                continue;
            }
            let element = node.as_element()?;
            if element.content_editable_state() != ContentEditableState::Inherit
                || element.has_attribute("inert")
                || change.specified(runtime, block)
            {
                continue;
            }
            let allows_inline = allows_inline_editing_content(element);

            // Wrap each uninterrupted inline run. Leave explicit styles,
            // non-editable islands, and line placeholders intact.
            let mut wrapper = None;
            for child in runtime.dom_host().child_nodes(block)? {
                let node = runtime.dom_host().node(child)?;
                if is_prohibited_paragraph_child(node) {
                    blocks.push(child);
                    wrapper = None;
                    continue;
                }
                let wrap = node.as_text().is_some_and(|text| !text.data().is_empty())
                    || (super::is_inline_formatting(node) && !change.specified(runtime, child));
                if !allows_inline || !wrap {
                    wrapper = None;
                    continue;
                }
                let span = if let Some(span) = wrapper {
                    span
                } else {
                    let span = create_inline_style_wrapper(runtime, document, change, css, None);
                    runtime
                        .dom_host_mut()
                        .insert_before_without_mutation_effects(block, span, Some(child))
                        .then_some(())?;
                    wrapper = Some(span);
                    span
                };
                runtime
                    .dom_host_mut()
                    .append_child_without_mutation_effects(span, child)
                    .then_some(())?;
            }
        }
    }
    Some(())
}

pub(super) fn typing_style_changes(
    runtime: &PageScriptHost,
    document: DomHandle,
    point: Boundary,
) -> Option<EditingInlineStyleOverrides> {
    let overrides = runtime.document_editing_style_overrides(document)?;
    let mut overrides = editing_styles_at_caret(runtime, document, overrides.host)?;
    let (container, _) = fragment_insertion_point(runtime, point.container, point.offset);
    overrides.retain_changes_for_node(runtime, container);
    let has_changes = overrides.changes().next().is_some();
    has_changes.then_some(overrides)
}

pub(super) fn insert_text_with_editing_styles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    range: v8::Local<'s, v8::Object>,
    point: Boundary,
    data: DomStringValue,
    mut styles: EditingInlineStyleOverrides,
) -> Option<DomHandle> {
    let runtime = unsafe { &mut *runtime_ptr };
    let (container, offset) = styles.typing_insertion_point(runtime, document, point);
    let text = runtime.create_text_node_for_document(document, data);
    let root = wrap_typing_text(scope, runtime_ptr, document, text, &styles)?;
    let insertion_node = node_wrapper_from_handle(scope, container)?;
    let root = node_wrapper_from_handle(scope, root)?;
    range_insert_node_at_boundary(scope, range, insertion_node, offset, root)?;
    apply_typing_source_edits(scope, runtime_ptr, document, text, &styles)?;
    Some(text)
}

pub(super) fn format_inserted_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    text: DomHandle,
    mut styles: EditingInlineStyleOverrides,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let parent = runtime.dom_host().parent_node(text)?;
    let next = runtime.dom_host().next_sibling(text);
    // The new parent can supply formatting by itself, as links normally do
    // for color and underline.
    styles.retain_changes_for_node(runtime, parent);
    if styles.changes().next().is_none() {
        return Some(());
    }
    let root = wrap_typing_text(scope, runtime_ptr, document, text, &styles)?;
    if text != root {
        unsafe { &mut *runtime_ptr }
            .insert_before_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                parent,
                root,
                next,
            )
            .then_some(())?;
    }
    apply_typing_source_edits(scope, runtime_ptr, document, text, &styles)
}

fn wrap_typing_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    text: DomHandle,
    styles: &EditingInlineStyleOverrides,
) -> Option<DomHandle> {
    let runtime = unsafe { &mut *runtime_ptr };
    let css = css_styling_enabled(runtime, document);
    let mut root = text;
    let mut wrap = |runtime: &mut PageScriptHost, wrapper| {
        runtime
            .insert_before_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                wrapper,
                root,
                None,
            )
            .then_some(())?;
        root = wrapper;
        Some(())
    };
    for &(style, tag) in &styles.run_tags {
        if styles.get(style) == Some(true) {
            let wrapper = create_editing_element(runtime, document, tag);
            wrap(runtime, wrapper)?;
        }
    }
    let mut font = None;
    for change in styles
        .changes()
        .rev()
        .filter(|change| !change.needs_source_edit())
    {
        if let InlineStyleChange::Toggle(style, true) = change
            && styles.run_tags.iter().any(|&(source, _)| source == style)
        {
            continue;
        }
        // Legacy font commands target the same run. Keep one outer font
        // around its semantic tags and styles that require a CSS span.
        if !css && let Some((name, value)) = change.font_attribute() {
            let wrapper =
                *font.get_or_insert_with(|| create_editing_element(runtime, document, "font"));
            runtime
                .dom_host_mut()
                .set_attribute_ns(wrapper, None, None, name, value);
            continue;
        }
        let wrapper = create_inline_style_wrapper(runtime, document, change, css, None);
        wrap(runtime, wrapper)?;
    }
    if let Some(font) = font {
        wrap(runtime, font)?;
    }
    Some(root)
}

// Keep a real line break with the text being unformatted, without
// extending the edit into the next line. A trailing padding break inside
// the formatting would otherwise leave an empty copy of the wrapper.
fn font_reset_end(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    host: DomHandle,
    change: InlineStyleChange<'_>,
    end: Boundary,
) -> Option<Boundary> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let block = super::deletion::editing_block(runtime, host, end.container);
    let Some(br) = super::adjacent_plain_break(dom, block, end, true) else {
        return Some(end);
    };
    let parent = dom.parent_node(br)?;
    // A break outside the formatting being split belongs to the enclosing
    // run. In particular, keep the BR in <i><b>text|</b><br></i>.
    if parent == block
        || !super::is_inline_formatting(dom.node(parent)?)
        || !is_inline_node(runtime, br)
        || change.matches(&mut StyleObservation::new(runtime), parent)
    {
        return Some(end);
    }
    if matches!(
        super::line_break::after_typing_break(runtime, block, br),
        Some(super::line_break::AfterTypingBreak::End)
    ) && !super::line_break::starts_line(runtime, block, br)
    {
        unsafe { &mut *runtime_ptr }
            .remove_child(scope, runtime_ptr, parent, br)
            .then_some(())?;
    } else if dom.parent_node(end.container) == Some(parent) {
        return Some(node_edges(dom, br)?.1);
    }
    Some(end)
}

fn apply_typing_source_edits(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    text: DomHandle,
    styles: &EditingInlineStyleOverrides,
) -> Option<()> {
    let css = css_styling_enabled(unsafe { &*runtime_ptr }, document);
    // Clearing ancestor formatting and changing script position both
    // require editing the inserted range within its surrounding elements.
    for change in styles.changes().filter(|change| change.needs_source_edit()) {
        let runtime = unsafe { &*runtime_ptr };
        if !node_has_rich_editing_host(runtime, document, styles.host, text) {
            break;
        }
        let dom = runtime.dom_host();
        let mut end = Boundary {
            container: text,
            offset: editing_boundary_length(dom, dom.node(text)?, text) as u32,
        };
        if change.clears_font_style() {
            end = font_reset_end(scope, runtime_ptr, styles.host, change, end)?;
        }
        let dom = unsafe { &*runtime_ptr }.dom_host();
        let mut bookmarks = [
            SelectionBookmark::new(
                dom,
                Boundary {
                    container: text,
                    offset: 0,
                },
                false,
            ),
            SelectionBookmark::new(dom, end, true),
        ];
        with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            InlineStyleEdit {
                scope,
                runtime_ptr,
                document,
                host: styles.host,
                change,
                css,
                hidden_endpoints: [false; 2],
                bookmarks: &mut bookmarks,
            }
            .apply()
        })?;
    }
    Some(())
}
