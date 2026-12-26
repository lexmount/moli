//! DOM text and attribute projections shared by resource discovery and rendering.
//! These helpers do not build layout boxes or query geometry.

use std::borrow::Cow;

use moli_dom::forms::{
    InputType, MeterGaugeRegion, meter_element_values, progress_element_values,
    range_input_position,
};
use moli_layout::{
    ChildBoxPolicy, LayoutDisplay, LayoutElementCategory, LayoutFormControlData,
    LayoutFormControlKind, LayoutGauge, LayoutGaugePosition, LayoutGaugeRegion,
    LayoutInputControlKind, LayoutListData, LayoutListRole, LayoutNamespace, LayoutReplacedKind,
    LayoutTableRole, html_display_contents_is_none,
};

use crate::{
    document_runtime::DomHandle,
    dom::native::{DomHost, Element, Node},
};

pub(crate) fn suppresses_noscript_box(
    host: &DomHost,
    node: DomHandle,
    scripting_enabled: bool,
) -> bool {
    scripting_enabled && host.is_html_element_named(node, "noscript")
}

pub(crate) fn layout_element_classification(
    element: &Element,
) -> (LayoutElementCategory, Option<LayoutReplacedKind>) {
    let local_name = element.local_name();
    match element.namespace() {
        LayoutNamespace::HTML_URI if local_name == "input" => (
            LayoutElementCategory::FormControl(LayoutFormControlKind::Input(
                html_input_control_kind(element.attribute("type")),
            )),
            Some(LayoutReplacedKind::FormControl),
        ),
        LayoutNamespace::HTML_URI => html_element_semantics(local_name),
        LayoutNamespace::SVG_URI if local_name == "svg" => (
            LayoutElementCategory::Generic,
            Some(LayoutReplacedKind::Svg),
        ),
        _ => (LayoutElementCategory::Generic, None),
    }
}

/// Mirrors source-box child construction without allocating layout metadata.
pub(crate) fn element_child_box_policy(
    element: &Element,
    category: LayoutElementCategory,
    replaced: bool,
    display: LayoutDisplay,
) -> ChildBoxPolicy {
    if display == LayoutDisplay::Contents
        && element.namespace() == LayoutNamespace::HTML_URI
        && html_display_contents_is_none(element.local_name())
    {
        ChildBoxPolicy::None
    } else {
        category.child_box_policy(replaced, display)
    }
}

pub(crate) fn html_element_semantics(
    local_name: &str,
) -> (LayoutElementCategory, Option<LayoutReplacedKind>) {
    use LayoutElementCategory::{FormControl, Generic, LineBreak, List, Table};
    use LayoutFormControlKind::{
        Button, FieldSet, Input, Legend, Meter, Option as FormOption, OptionGroup, Output,
        Progress, Select, TextArea,
    };
    use LayoutListRole::{Container, Item};
    use LayoutTableRole::{
        BodyGroup, Caption, Cell, Column, ColumnGroup, FooterGroup, HeaderGroup, Row,
        Table as TableRoot,
    };

    match local_name {
        "br" => (LineBreak, None),
        "table" => (Table(TableRoot), None),
        "caption" => (Table(Caption), None),
        "colgroup" => (Table(ColumnGroup), None),
        "col" => (Table(Column), None),
        "thead" => (Table(HeaderGroup), None),
        "tbody" => (Table(BodyGroup), None),
        "tfoot" => (Table(FooterGroup), None),
        "tr" => (Table(Row), None),
        "td" | "th" => (Table(Cell), None),
        "ol" | "ul" | "menu" => (List(Container), None),
        "li" => (List(Item), None),
        "button" => (FormControl(Button), None),
        "input" => (
            FormControl(Input(LayoutInputControlKind::Text)),
            Some(LayoutReplacedKind::FormControl),
        ),
        "textarea" => (FormControl(TextArea), Some(LayoutReplacedKind::FormControl)),
        "select" => (FormControl(Select), Some(LayoutReplacedKind::FormControl)),
        "option" => (FormControl(FormOption), None),
        "optgroup" => (FormControl(OptionGroup), None),
        "fieldset" => (FormControl(FieldSet), None),
        "legend" => (FormControl(Legend), None),
        "output" => (FormControl(Output), None),
        "progress" => (FormControl(Progress), Some(LayoutReplacedKind::FormControl)),
        "meter" => (FormControl(Meter), Some(LayoutReplacedKind::FormControl)),
        "img" => (Generic, Some(LayoutReplacedKind::Image)),
        "canvas" => (Generic, Some(LayoutReplacedKind::Canvas)),
        // `<object>` keeps fallback DOM children when its resource is unavailable.
        "embed" => (Generic, Some(LayoutReplacedKind::Embedded)),
        "frame" | "iframe" => (Generic, Some(LayoutReplacedKind::Frame)),
        "audio" | "video" => (Generic, Some(LayoutReplacedKind::Media)),
        _ => (Generic, None),
    }
}

pub(crate) fn html_input_control_kind(value: Option<&str>) -> LayoutInputControlKind {
    LayoutInputControlKind::from_type_attribute(value)
}

pub(crate) fn textarea_value_from_dom(
    host: &DomHost,
    node: DomHandle,
    element: &Element,
) -> String {
    let value = if element.input_value_dirty() {
        element.input_value()
    } else {
        host.dom().direct_text_content(node).unwrap_or_default()
    };
    normalize_textarea_api_value(value).into_owned()
}

pub(crate) fn normalize_textarea_api_value<'a>(value: impl Into<Cow<'a, str>>) -> Cow<'a, str> {
    let value = value.into();
    if !value.as_bytes().contains(&b'\r') {
        return value;
    }
    Cow::Owned(moli_dom::forms::normalize_textarea_api_value(&value))
}

pub(crate) fn form_control_data(
    host: &DomHost,
    node: DomHandle,
    element: &Element,
) -> LayoutFormControlData {
    let value = if element.is_html_input() {
        element.input_value()
    } else if element.is_html_textarea() {
        textarea_value_from_dom(host, node, element)
    } else {
        element.attribute("value").unwrap_or("").to_owned()
    };
    LayoutFormControlData {
        value: value.into(),
        placeholder: element.attribute("placeholder").unwrap_or("").into(),
        size: optional_positive_u16_attribute(element, "size", 1, 65_535),
        columns: optional_positive_u16_attribute(element, "cols", 1, 65_535).unwrap_or(20),
        rows: optional_positive_u16_attribute(element, "rows", 1, 65_535).unwrap_or(2),
        checked: element.checked(),
        disabled: host.dom().is_disabled_form_control(node),
        multiple: element.attribute("multiple").is_some(),
        gauge: control_gauge(element),
        ..LayoutFormControlData::default()
    }
}

/// What a range input, a `<progress>` or a `<meter>` shows.
fn control_gauge(element: &Element) -> Option<LayoutGauge> {
    if element.is_html_input() {
        if element.input_type() != InputType::Range {
            return None;
        }
        let position = range_input_position(
            &element.input_value(),
            element.attribute("min"),
            element.attribute("max"),
        );
        return Some(LayoutGauge {
            position: Some(LayoutGaugePosition::new(position)),
            ..LayoutGauge::default()
        });
    }
    if element.is_html_element("progress") {
        let values = progress_element_values(element.attribute("value"), element.attribute("max"));
        return Some(LayoutGauge {
            // Without a value the position is negative.
            position: (values.position >= 0.0).then(|| LayoutGaugePosition::new(values.position)),
            ..LayoutGauge::default()
        });
    }
    if !element.is_html_element("meter") {
        return None;
    }

    let values = meter_element_values(
        element.attribute("value"),
        element.attribute("min"),
        element.attribute("max"),
        element.attribute("low"),
        element.attribute("high"),
        element.attribute("optimum"),
    );
    Some(LayoutGauge {
        position: Some(LayoutGaugePosition::new(values.position)),
        region: match values.gauge_region {
            MeterGaugeRegion::Optimum => LayoutGaugeRegion::Optimum,
            MeterGaugeRegion::Suboptimum => LayoutGaugeRegion::Suboptimum,
            MeterGaugeRegion::EvenLessGood => LayoutGaugeRegion::EvenLessGood,
        },
    })
}

pub(crate) fn is_list_container(element: &Element) -> bool {
    ["ol", "ul", "menu"]
        .iter()
        .any(|name| element.is_html_element(name))
}

pub(crate) fn list_data(element: &Element) -> Option<LayoutListData> {
    let container = is_list_container(element);
    let item = element.is_html_element("li");
    (container || item).then(|| LayoutListData {
        ordered: element.is_html_element("ol"),
        start: container
            .then(|| signed_i32_attribute(element, "start"))
            .flatten(),
        reversed: container && element.attribute("reversed").is_some(),
        value: item
            .then(|| signed_i32_attribute(element, "value"))
            .flatten(),
    })
}

fn signed_i32_attribute(element: &Element, name: &str) -> Option<i32> {
    element.attribute(name)?.trim().parse::<i32>().ok()
}

pub(crate) fn select_control_data(
    host: &DomHost,
    node: DomHandle,
    element: &Element,
) -> LayoutFormControlData {
    let mut data = form_control_data(host, node, element);
    if data.select_rows() > 1 {
        // The listbox derives its size and labels from its internal layout tree.
        return data;
    }
    let option_text = |option| {
        host.node(option)
            .and_then(Node::as_element)
            .map(|element| listbox_item_label(host, option, element))
            .unwrap_or_default()
    };
    let maximum = host
        .select_option_elements(node)
        .into_iter()
        .map(|option| option_text(option).chars().count())
        .max()
        .unwrap_or_default();
    data.value = host
        .select_selected_option_elements(node)
        .first()
        .copied()
        .map(option_text)
        .unwrap_or_default()
        .into();
    data.maximum_option_characters = u16::try_from(maximum).unwrap_or(u16::MAX);
    data
}

/// Native labels used by layout and font discovery. The DOM `label` getter
/// preserves an explicitly empty attribute, while the displayed option falls
/// back to its normalized text.
pub(crate) fn listbox_item_label(host: &DomHost, node: DomHandle, element: &Element) -> String {
    let label = element.attribute("label").unwrap_or("");
    if element.is_html_option() {
        if label.is_empty() {
            element.option_text(host.dom(), node)
        } else {
            label.to_owned()
        }
    } else {
        label.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
    }
}

pub(crate) fn optional_positive_u16_attribute(
    element: &Element,
    name: &str,
    minimum: u16,
    maximum: u16,
) -> Option<u16> {
    element
        .attribute(name)?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|value| *value > 0)
        .map(|value| value.clamp(u32::from(minimum), u32::from(maximum)) as u16)
}

pub(crate) fn is_details_content_child(
    host: &DomHost,
    parent: DomHandle,
    child: DomHandle,
) -> bool {
    host.is_html_element_named(parent, "details")
        && host.dom().main_summary_child(parent) != Some(child)
}

pub(crate) fn flat_children(host: &DomHost, root: DomHandle, node: DomHandle) -> Vec<DomHandle> {
    let candidates = if let Some(shadow_root) = host.shadow_root_handle(node) {
        host.child_handles(shadow_root).collect::<Vec<_>>()
    } else if host.is_html_element_named(node, "slot") {
        let assigned = host.assigned_nodes_for_slot_with_options(node, false);
        if assigned.is_empty() {
            host.child_handles(node).collect::<Vec<_>>()
        } else {
            assigned
        }
    } else {
        host.child_handles(node).collect::<Vec<_>>()
    };
    candidates
        .into_iter()
        .filter(|child| flat_parent(host, root, *child) == Some(node))
        .collect()
}

pub(crate) fn flat_parent(host: &DomHost, root: DomHandle, node: DomHandle) -> Option<DomHandle> {
    // The source view omits ShadowRoot nodes and distributes their children
    // directly under the host.
    if node == root || host.is_shadow_root(node) {
        return None;
    }
    host.flat_tree_parent(node)
}
