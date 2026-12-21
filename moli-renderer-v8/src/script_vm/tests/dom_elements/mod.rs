use super::*;

mod ping_namespaces;
mod reflected_attribute_collisions;
mod reflection_namespace;

mod attribute_lookup;
mod custom_elements;
mod detached;
mod dom_string_reflection;
mod dom_surface;
mod focus;
#[cfg(feature = "devtools")]
mod focusgroup;
mod form_data_brands;
mod input_value_modes;
mod live_document;
mod mathml_anchor;
mod option_select_values;
mod text_control_values;
mod text_controls;
#[cfg(feature = "devtools")]
mod viewport_input;
mod wrapper_identity;
mod zhihu_probe;

mod form_data_native_state;
