use crate::matrix::{DOM_MATRIX_COMPONENT_COUNT, DomMatrixComponents};

pub fn dom_matrix_components_from_values(values: &[f64]) -> Option<DomMatrixComponents> {
    match values.len() {
        6 => Some(DomMatrixComponents {
            m11: values[0],
            m12: values[1],
            m21: values[2],
            m22: values[3],
            m41: values[4],
            m42: values[5],
            ..DomMatrixComponents::identity()
        }),
        DOM_MATRIX_COMPONENT_COUNT => Some(DomMatrixComponents {
            m11: values[0],
            m12: values[1],
            m13: values[2],
            m14: values[3],
            m21: values[4],
            m22: values[5],
            m23: values[6],
            m24: values[7],
            m31: values[8],
            m32: values[9],
            m33: values[10],
            m34: values[11],
            m41: values[12],
            m42: values[13],
            m43: values[14],
            m44: values[15],
        }),
        _ => None,
    }
}

pub fn parse_dom_matrix_value(text: &str) -> Option<DomMatrixComponents> {
    parse_dom_matrix_value_with_dimension(text).map(|(components, _)| components)
}

pub fn parse_dom_matrix_value_with_dimension(text: &str) -> Option<(DomMatrixComponents, bool)> {
    if text.is_empty() {
        return Some((DomMatrixComponents::identity(), true));
    }
    let (values, is_2d) = moli_css_parse::parse_dom_transform_matrix(text)?;
    Some((dom_matrix_components_from_values(&values)?, is_2d))
}
