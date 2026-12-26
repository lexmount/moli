use std::borrow::Cow;
use style::{custom_properties::Name, properties::PropertyId};

use crate::{
    document_runtime::DomHandle,
    native_bridge::PageScriptHost,
    style_engine::{computed_longhand_count, computed_longhand_name_at, computed_longhands},
};

use super::declaration::{ComputedStyleRead, StyleComputationContext, computed_style_applies};

pub(super) fn computed_property_count(
    runtime: &PageScriptHost,
    handle: DomHandle,
    context: StyleComputationContext,
) -> usize {
    if !computed_style_applies(runtime, handle) {
        return 0;
    }
    let read = ComputedStyleRead::new_with_context(runtime, handle, context);
    computed_longhand_count() + read.custom_property_names().len()
}

pub(super) fn computed_property_name_at(
    runtime: &PageScriptHost,
    handle: DomHandle,
    context: StyleComputationContext,
    index: usize,
) -> Option<String> {
    if !computed_style_applies(runtime, handle) {
        return None;
    }

    let longhand_count = computed_longhand_count();
    if index < longhand_count {
        return computed_longhand_name_at(index).map(str::to_owned);
    }

    let read = ComputedStyleRead::new_with_context(runtime, handle, context);
    let custom_names = sorted_custom_property_names(read.custom_property_names());
    custom_names
        .get(index - longhand_count)
        .map(|name| format!("--{name}"))
}

pub(super) fn computed_property_names(
    runtime: &PageScriptHost,
    handle: DomHandle,
    context: StyleComputationContext,
) -> Vec<String> {
    if !computed_style_applies(runtime, handle) {
        return Vec::new();
    }
    let read = ComputedStyleRead::new_with_context(runtime, handle, context);
    computed_property_names_with_custom(read.custom_property_names())
}

pub(super) fn computed_property_names_with_custom(custom_names: Vec<Name>) -> Vec<String> {
    computed_properties_with_custom(custom_names)
        .map(|(name, _)| name.into_owned())
        .collect()
}

pub(super) fn computed_properties_with_custom(
    custom_names: Vec<Name>,
) -> impl Iterator<Item = (Cow<'static, str>, PropertyId)> {
    computed_longhands()
        .iter()
        .map(|&(name, id)| (Cow::Borrowed(name), PropertyId::NonCustom(id)))
        .chain(
            sorted_custom_property_names(custom_names)
                .into_iter()
                .map(|name| (Cow::Owned(format!("--{name}")), PropertyId::Custom(name))),
        )
}

fn sorted_custom_property_names(mut names: Vec<Name>) -> Vec<Name> {
    // Compare the underlying strings in code point order, not the atom IDs.
    names.sort_unstable();
    names
}
