use super::*;

pub(super) fn option_text_or_attribute_utf16(
    runtime: &PageScriptHost,
    handle: DomHandle,
    attribute: &str,
) -> Option<Vec<u16>> {
    let node = runtime.dom_host().node(handle)?;
    let element = node
        .as_element()
        .filter(|element| element.is_html_option())?;
    Some(match element.attribute_ns("", attribute) {
        Some(value) => value.encode_utf16().collect(),
        None => option_text_utf16(runtime, handle),
    })
}

pub(super) fn option_text_utf16(runtime: &PageScriptHost, handle: DomHandle) -> Vec<u16> {
    let host = runtime.dom_host();
    let Some(element) = host.node(handle).and_then(Node::as_element) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    let mut space = false;
    element.visit_option_text_content(host.dom(), handle, |text, value| {
        if let Some(units) = runtime.character_data_utf16_override(text) {
            append_option_text_units(units.iter().copied(), &mut result, &mut space);
        } else {
            append_option_text_units(value.encode_utf16(), &mut result, &mut space);
        }
    });
    result
}

fn append_option_text_units(
    units: impl Iterator<Item = u16>,
    text: &mut Vec<u16>,
    space: &mut bool,
) {
    for unit in units {
        if u8::try_from(unit).is_ok_and(|unit| unit.is_ascii_whitespace()) {
            *space = !text.is_empty();
        } else {
            if std::mem::take(space) {
                text.push(u16::from(b' '));
            }
            text.push(unit);
        }
    }
}

pub(super) fn select_option_handles(runtime: &PageScriptHost, handle: DomHandle) -> Vec<DomHandle> {
    runtime.dom_host().select_option_elements(handle)
}

pub(super) fn select_is_multiple(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .has_attribute_ns(handle, None, "multiple")
}

pub(super) fn effective_option_selected(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return false;
    };
    if !element.is_html_option() {
        return false;
    }

    if let Some(select) = runtime.dom_host().option_nearest_ancestor_select(handle) {
        return runtime
            .dom_host()
            .select_selected_option_elements(select)
            .contains(&handle);
    }
    element.selected()
}

pub(super) fn selected_index_for_select(runtime: &PageScriptHost, handle: DomHandle) -> i32 {
    for (index, option) in select_option_handles(runtime, handle)
        .into_iter()
        .enumerate()
    {
        if effective_option_selected(runtime, option) {
            return index as i32;
        }
    }
    -1
}
