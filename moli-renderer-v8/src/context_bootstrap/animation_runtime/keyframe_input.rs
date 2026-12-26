use super::*;
use crate::{
    animation_model::{Easing, KeyframeDeclarations, KeyframeProperty, KeyframeTrackBuilder},
    webidl,
};

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "BaseKeyframe")]
struct KeyframeMetadata {
    composite: Option<String>,
    easing: Option<String>,
    #[webidl(nullable, converter = "double")]
    offset: Option<f64>,
}

pub(super) fn keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    target: Option<v8::Local<'s, v8::Object>>,
) -> Option<Vec<crate::animation_model::SpecifiedKeyframes>> {
    if value.is_null_or_undefined() {
        return Some(Vec::new());
    }
    let object = match v8::Local::<v8::Object>::try_from(value) {
        Ok(object) => object,
        Err(_) => {
            throw_type_error(scope, "Keyframes must be an object");
            return None;
        }
    };
    let base_url = target
        .or_else(|| timeline::current_document(scope))
        .and_then(|target| {
            let (runtime, node) = node_runtime_and_handle_from_object(scope, target).ok()?;
            let runtime = unsafe { &*runtime };
            let document = runtime.dom_host().owner_document_handle(node)?;
            Some(style::stylesheets::UrlExtraData::from(
                runtime.document_base_url_for_handle(document),
            ))
        });
    let mut result = KeyframeTrackBuilder::default();
    if let Ok(array) = v8::Local::<v8::Array>::try_from(object) {
        let count = array.length();
        let mut inputs = Vec::with_capacity(count as usize);
        for index in 0..count {
            let frame = match v8::Local::<v8::Object>::try_from(array.get_index(scope, index)?) {
                Ok(frame) => frame,
                Err(_) => {
                    throw_type_error(scope, "Keyframes must be objects");
                    return None;
                }
            };
            let metadata = match webidl::convert::<webidl::Dictionary<KeyframeMetadata>>(
                scope,
                frame.into(),
                webidl::Context::argument("KeyframeEffect", 2),
            ) {
                Ok(value) => value.0,
                Err(error) => {
                    webidl::throw_error(scope, &error);
                    return None;
                }
            };
            if metadata
                .composite
                .as_deref()
                .is_some_and(|v| !matches!(v, "auto" | "replace" | "add" | "accumulate"))
            {
                throw_type_error(scope, "Invalid keyframe composite operation");
                return None;
            }
            let easing = match metadata.easing.as_deref() {
                None | Some("linear") => None,
                Some(css) => {
                    let Some(easing) = Easing::parse(css) else {
                        throw_type_error(scope, "Invalid keyframe easing");
                        return None;
                    };
                    Some(std::rc::Rc::new(easing))
                }
            };
            let names = frame.get_own_property_names(scope, Default::default())?;
            let mut properties = Vec::new();
            for j in 0..names.length() {
                let key = names.get_index(scope, j)?;
                let property = key.to_string(scope)?.to_rust_string_lossy(scope);
                if matches!(property.as_str(), "offset" | "easing" | "composite") {
                    continue;
                }
                let property = KeyframeProperty::from(property.as_str());
                let text = frame
                    .get(scope, key)?
                    .to_string(scope)?
                    .to_rust_string_lossy(scope);
                properties.push((property, text));
            }
            inputs.push((metadata.offset, easing, properties));
        }
        let offsets = match moli_animation::resolve_keyframe_offsets(
            &inputs.iter().map(|i| i.0).collect::<Vec<_>>(),
        ) {
            Some(offsets) => offsets,
            None => {
                throw_type_error(
                    scope,
                    "Keyframe offsets must be ordered and lie between 0 and 1",
                );
                return None;
            }
        };
        for ((_, easing, properties), offset) in inputs.into_iter().zip(offsets) {
            result.push_frame(
                offset,
                easing,
                KeyframeDeclarations::from_script(properties, base_url.as_ref()),
            );
        }
    } else {
        fn list<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            value: v8::Local<'s, v8::Value>,
        ) -> Option<Vec<v8::Local<'s, v8::Value>>> {
            if value.is_undefined() {
                return Some(Vec::new());
            }
            if let Ok(array) = v8::Local::<v8::Array>::try_from(value) {
                (0..array.length())
                    .map(|i| array.get_index(scope, i))
                    .collect()
            } else {
                Some(vec![value])
            }
        }
        let raw_easing = object.get(scope, v8str(scope, "easing").into())?;
        let mut easings = Vec::new();
        for value in list(scope, raw_easing)? {
            let css = value.to_string(scope)?.to_rust_string_lossy(scope);
            let Some(easing) = Easing::parse(&css) else {
                throw_type_error(scope, "Invalid keyframe easing");
                return None;
            };
            easings.push((css != "linear").then(|| std::rc::Rc::new(easing)));
        }
        let raw_offsets = object.get(scope, v8str(scope, "offset").into())?;
        let mut offsets = Vec::new();
        for value in list(scope, raw_offsets)? {
            if value.is_null_or_undefined() {
                offsets.push(None);
            } else {
                let value = match webidl::convert::<webidl::Double>(
                    scope,
                    value,
                    webidl::Context::member("PropertyIndexedKeyframe", "offset"),
                ) {
                    Ok(value) => value.0,
                    Err(error) => {
                        webidl::throw_error(scope, &error);
                        return None;
                    }
                };
                offsets.push(Some(value));
            }
        }
        let mut raw_values = Vec::new();
        let names = object.get_own_property_names(scope, Default::default())?;
        for i in 0..names.length() {
            let key = names.get_index(scope, i)?;
            let property = key.to_string(scope)?.to_rust_string_lossy(scope);
            if matches!(property.as_str(), "offset" | "easing" | "composite") {
                continue;
            }
            let property = KeyframeProperty::from(property.as_str());
            let values = object.get(scope, key)?;
            if let Ok(values) = v8::Local::<v8::Array>::try_from(values) {
                let count = values.length();
                for j in 0..count {
                    let text = values
                        .get_index(scope, j)?
                        .to_string(scope)?
                        .to_rust_string_lossy(scope);
                    raw_values.push((
                        property.clone(),
                        if count <= 1 {
                            1.0
                        } else {
                            f64::from(j) / f64::from(count - 1)
                        },
                        text,
                    ));
                }
            } else {
                raw_values.push((
                    property,
                    1.0,
                    values.to_string(scope)?.to_rust_string_lossy(scope),
                ));
            }
        }
        let mut merged = raw_values
            .iter()
            .map(|(_, offset, _)| *offset)
            .collect::<Vec<_>>();
        merged.sort_by(f64::total_cmp);
        merged.dedup();
        let mut input_offsets = if offsets.is_empty() {
            merged.iter().copied().map(Some).collect::<Vec<_>>()
        } else {
            // Supplied metadata replaces the merged offsets. An omitted tail
            // remains unspecified and is distributed between its new bounds.
            vec![None; merged.len()]
        };
        for (target, value) in input_offsets.iter_mut().zip(offsets) {
            *target = value;
        }
        let Some(resolved) = moli_animation::resolve_keyframe_offsets(&input_offsets) else {
            throw_type_error(
                scope,
                "Keyframe offsets must be ordered and lie between 0 and 1",
            );
            return None;
        };
        let mut frames = vec![Vec::new(); merged.len()];
        for (property, offset, value) in raw_values {
            let index = merged.binary_search_by(|v| v.total_cmp(&offset)).ok()?;
            frames[index].push((property, value));
        }
        for (index, (properties, offset)) in frames.into_iter().zip(resolved).enumerate() {
            let easing = (!easings.is_empty())
                .then(|| easings[index % easings.len()].clone())
                .flatten();
            result.push_frame(
                offset,
                easing,
                KeyframeDeclarations::from_script(properties, base_url.as_ref()),
            );
        }
    }
    Some(result.finish())
}
