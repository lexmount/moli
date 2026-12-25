use super::*;
use style::moli_declaration_block::{Expression, TransformInput as Op};
use style::typed_om::TransformValue;

/// Snapshot only the active axes, just as toMatrix() does. No public
/// getters or stringifiers run while the declaration is being prepared.
pub(in crate::context_bootstrap::css_runtime::typed_om) fn snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Vec<Op>> {
    let list = components(scope, object)?;
    let mut result = Vec::with_capacity(list.length() as usize);
    for i in 0..list.length() {
        let component = item(scope, list, i)?;
        let kind = kind(scope, component)?;
        let flat = is_2d(scope, component);
        let args = operands(scope, component)?;
        let mut read = |index| {
            let v = item(scope, args, index)?;
            math::snapshot(scope, v)
        };
        result.push(match kind {
            Kind::Translate => {
                Op::Translate(read(0)?, read(1)?, if flat { None } else { Some(read(2)?) })
            }
            Kind::Scale => Op::Scale(read(0)?, read(1)?, if flat { None } else { Some(read(2)?) }),
            Kind::Rotate => Op::Rotate(
                if flat {
                    None
                } else {
                    Some([read(0)?, read(1)?, read(2)?].into())
                },
                read(3)?,
            ),
            Kind::Skew => Op::Skew(read(0)?, read(1)?),
            Kind::SkewX => Op::SkewX(read(0)?),
            Kind::SkewY => Op::SkewY(read(0)?),
            Kind::Perspective => {
                let v = item(scope, args, 0)?;
                if let Some(keyword) = moli_webapi::css_values::css_keyword_value(scope, v) {
                    if !keyword.eq_ignore_ascii_case("none") {
                        throw_type_error(scope, "Invalid perspective keyword");
                        return None;
                    }
                    Op::Perspective(None)
                } else {
                    Op::Perspective(Some(math::snapshot(scope, v)?))
                }
            }
            Kind::Matrix => {
                let (matrix, _) = matrix::component(scope, component)?;
                let data = matrix.to_array();
                if !data.iter().all(|v| v.is_finite()) {
                    webidl::throw_dom_exception(
                        scope,
                        "InvalidStateError",
                        "Matrix contains non-finite values",
                    );
                    return None;
                }
                Op::Matrix(data.into(), flat)
            }
        });
    }
    Some(result)
}

pub(in crate::context_bootstrap::css_runtime::typed_om) fn from_native<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &TransformValue,
) -> Option<v8::Local<'s, v8::Object>> {
    let ops = value
        .iter()
        .map(Op::from_component)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| crate::util::throw_range_error(scope, "CSS transform is too large"))
        .ok()?;
    from_specified(scope, &ops)
}

pub(in crate::context_bootstrap::css_runtime::typed_om) fn from_specified<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &[Op],
) -> Option<v8::Local<'s, v8::Object>> {
    let mut components = Vec::with_capacity(value.len());
    for op in value {
        let mut read = |v: &Expression| math::from_expression(scope, v, false);
        let (kind, is_2d, items) = match op {
            Op::Translate(x, y, z) | Op::Scale(x, y, z) => {
                let translate = matches!(op, Op::Translate(..));
                let kind = if translate {
                    Kind::Translate
                } else {
                    Kind::Scale
                };
                let items = vec![
                    read(x)?,
                    read(y)?,
                    match z {
                        Some(z) => read(z)?,
                        None if translate => values::unit_value(scope, 0., "px".into()),
                        None => values::unit_value(scope, 1., "number".into()),
                    },
                ];
                (kind, z.is_none(), items)
            }
            Op::Rotate(axis, angle) => {
                let angle = read(angle)?;
                let args = match axis {
                    Some(axis) => vec![read(&axis[0])?, read(&axis[1])?, read(&axis[2])?, angle],
                    None => vec![
                        values::unit_value(scope, 0., "number".into()),
                        values::unit_value(scope, 0., "number".into()),
                        values::unit_value(scope, 1., "number".into()),
                        angle,
                    ],
                };
                (Kind::Rotate, axis.is_none(), args)
            }
            Op::Skew(x, y) => (Kind::Skew, true, vec![read(x)?, read(y)?]),
            Op::SkewX(x) => (Kind::SkewX, true, vec![read(x)?]),
            Op::SkewY(y) => (Kind::SkewY, true, vec![read(y)?]),
            Op::Perspective(v) => (
                Kind::Perspective,
                false,
                vec![match v {
                    Some(v) => read(v)?,
                    None => values::keyword_value(scope, "none".into()),
                }],
            ),
            Op::Matrix(data, flat) => (
                Kind::Matrix,
                *flat,
                vec![geometry_runtime::build_dom_matrix_clone_object(
                    scope, true, *flat, **data,
                )],
            ),
        };
        let items = items.into_iter().map(Into::into).collect::<Vec<_>>();
        let items = v8::Array::new_with_elements(scope, &items);
        macro_rules! bind {
            ($declaration:ident) => {
                $declaration::new(items, is_2d, kind as u32)
                    .bind(scope)
                    .expect("CSS transform should bind")
            };
        }
        let object = match kind {
            Kind::Translate => bind!(TranslateDeclaration),
            Kind::Rotate => bind!(RotateDeclaration),
            Kind::Scale => bind!(ScaleDeclaration),
            Kind::Skew => bind!(SkewDeclaration),
            Kind::SkewX => bind!(SkewXDeclaration),
            Kind::SkewY => bind!(SkewYDeclaration),
            Kind::Perspective => bind!(PerspectiveDeclaration),
            Kind::Matrix => bind!(MatrixDeclaration),
        };
        components.push(object.into());
    }
    let components = v8::Array::new_with_elements(scope, &components);
    let template = v8::ObjectTemplate::new(scope);
    indexed::install(template);
    let object = template.new_instance(scope)?;
    TransformValueDeclaration::new(components)
        .bind_into(scope, object)
        .expect("CSSTransformValue should bind");
    Some(object)
}
