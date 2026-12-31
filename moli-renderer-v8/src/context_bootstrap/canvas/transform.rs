//! Transform access to the canvas drawing state.

use moli_geometry::DomMatrixComponents;
use moli_webapi_declare::WebApiInstance;

pub(crate) fn canvas_context_get_transform_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let context = instance.target();
    let [a, b, c, d, e, f] = super::state::canvas_path_state(scope, context)
        .borrow()
        .transform()
        .coefficients;
    let matrix = super::super::geometry_runtime::build_dom_matrix_object(
        scope,
        DomMatrixComponents {
            m11: a,
            m12: b,
            m21: c,
            m22: d,
            m41: e,
            m42: f,
            ..DomMatrixComponents::identity()
        },
    );
    rv.set(matrix.into());
}

pub(super) use moli_webapi::canvas_context_values::transform::{
    set_transform_arguments, transform_arguments,
};
