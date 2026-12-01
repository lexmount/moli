use cssparser::Parser;
use moli_css_parse::{CssDeclarationBlock, canonical_style_property_identifier};
use moli_v8_util::{new_null_prototype_object, v8_string, v8str};
use moli_webidl::{
    self as webidl, Context, DomString, EnumValue, WebIdlConverter, WebIdlEnum, WebIdlEnumSnapshot,
    WebIdlError,
};
use style::{
    moli_declaration_block::with_detached_style_context,
    parser::Parse,
    properties::PropertyId,
    values::{
        computed::easing::TimingFunction,
        specified::{Number, animation::AnimationComposition},
    },
};
use style_traits::ToCss;

use super::{effect_timing::parse_easing, style_composition};

#[derive(Clone, Copy, Default, WebIdlEnum)]
#[webidl(rename_all = "kebab-case")]
enum CompositeOperationOrAuto {
    Replace,
    Add,
    Accumulate,
    #[default]
    Auto,
}

struct Offset(Option<f64>);

impl<'s> WebIdlConverter<'s> for Offset {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: Context,
        _: &(),
    ) -> Result<Self, WebIdlError> {
        if value.is_null_or_undefined() {
            return Ok(Self(None));
        }
        if let Ok(text) = v8::Local::<v8::String>::try_from(value) {
            let text = text.to_rust_string_lossy(scope);
            // Preserve double precision for ordinary numbers and use the CSS
            // numeric parser for unitless math expressions.
            if text.trim().parse::<f64>().is_err()
                && let Some(number) = with_detached_style_context(|context| {
                    Parser::new(&text)
                        .parse_entirely(|input| Number::parse(context, input))
                        .ok()?
                        .resolve()
                })
                .filter(|number| number.is_finite())
            {
                return Ok(Self(Some(f64::from(number))));
            }
        }
        webidl::convert::<webidl::Double>(scope, value, context).map(|number| Self(Some(number.0)))
    }
}

struct SequenceOrValue<T>(Vec<T>);

impl<'s, T: WebIdlConverter<'s>> WebIdlConverter<'s> for SequenceOrValue<T> {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: Context,
        _: &(),
    ) -> Result<Self, WebIdlError> {
        if let Some(sequence) =
            webidl::convert_optional_sequence::<T>(scope, value, context, &T::Options::default())?
        {
            return Ok(Self(sequence.0));
        }
        webidl::convert::<T>(scope, value, context).map(|item| Self(vec![item]))
    }
}

#[derive(Clone)]
struct StyleProperty {
    idl_name: String,
    css_name: String,
}

impl StyleProperty {
    fn from_idl(idl_name: String) -> Option<Self> {
        let css_name = match idl_name.as_str() {
            "cssFloat" => "float".to_owned(),
            "cssOffset" => "offset".to_owned(),
            "float" | "offset" => return None,
            name if name.starts_with("--") => {
                let mut input = Parser::new(name);
                let name = input.expect_ident_cloned().ok()?;
                input.expect_exhausted().ok()?;
                name.to_string()
            }
            name if name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && name.bytes().all(|byte| byte.is_ascii_alphanumeric()) =>
            {
                canonical_style_property_identifier(name)
            }
            _ => return None,
        };
        if let PropertyId::NonCustom(id) =
            PropertyId::parse_enabled_for_all_content(&css_name).ok()?
            && !id.is_animatable()
        {
            return None;
        }
        Some(Self { idl_name, css_name })
    }

    fn serialize(&self, value: &str) -> Option<String> {
        let mut block = CssDeclarationBlock::default();
        block.set_property(&self.css_name, value, false);
        block
            .property_value(&self.css_name)
            .filter(|value| !value.is_empty())
    }
}

type CompositeValue = EnumValue<CompositeOperationOrAuto>;

struct Keyframe {
    offset: Option<f64>,
    computed_offset: f64,
    easing: String,
    composite: CompositeOperationOrAuto,
    properties: Vec<(StyleProperty, String)>,
}

impl Default for Keyframe {
    fn default() -> Self {
        Self {
            offset: None,
            computed_offset: 0.0,
            easing: "linear".to_owned(),
            composite: CompositeOperationOrAuto::Auto,
            properties: Vec::new(),
        }
    }
}

impl<'s> WebIdlConverter<'s> for Keyframe {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        input: v8::Local<'s, v8::Value>,
        context: Context,
        _: &(),
    ) -> Result<Self, WebIdlError> {
        let Some(input) = webidl::dictionary_value(input, context)? else {
            return Ok(Self::default());
        };
        let composite = member::<CompositeValue>(scope, input, "composite")?;
        let easing = member::<DomString>(scope, input, "easing")?;
        let offset = member::<Offset>(scope, input, "offset")?.and_then(|offset| offset.0);
        let properties = read_properties::<DomString>(scope, input, context)?
            .into_iter()
            .map(|(name, value)| (name, value.0))
            .collect();
        Ok(Self {
            offset,
            computed_offset: 0.0,
            easing: easing.map_or_else(|| "linear".to_owned(), |value| value.0),
            composite: composite.map(|value| value.0).unwrap_or_default(),
            properties,
        })
    }
}

fn member<'s, T: WebIdlConverter<'s>>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<'s, v8::Object>,
    name: &'static str,
) -> Result<Option<T>, WebIdlError> {
    webidl::optional_member(scope, input, name, Context::member("KeyframeEffect", name))
}

fn own_names_args() -> v8::GetPropertyNamesArgs {
    v8::GetPropertyNamesArgsBuilder::new()
        .property_filter(v8::PropertyFilter::ONLY_ENUMERABLE | v8::PropertyFilter::SKIP_SYMBOLS)
        .key_conversion(v8::KeyConversionMode::ConvertToString)
        .build()
}

fn read_properties<'s, T: WebIdlConverter<'s>>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<'s, v8::Object>,
    context: Context,
) -> Result<Vec<(StyleProperty, T)>, WebIdlError> {
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let mut scope = try_catch.init();
    let result = (|| {
        let names = input
            .get_own_property_names(&scope, own_names_args())
            .ok_or_else(|| WebIdlError::cannot_convert(context, "keyframe properties"))?;
        let mut properties: Vec<_> = (0..names.length())
            .filter_map(|index| {
                let key =
                    v8::Local::<v8::String>::try_from(names.get_index(&scope, index)?).ok()?;
                StyleProperty::from_idl(key.to_rust_string_lossy(&scope)).map(|name| (key, name))
            })
            .collect();
        properties.sort_by(|(_, a), (_, b)| a.idl_name.cmp(&b.idl_name));
        properties
            .into_iter()
            .map(|(key, name)| {
                let value = input
                    .get(&scope, key.into())
                    .ok_or_else(|| WebIdlError::cannot_convert(context, "keyframe property"))?;
                webidl::convert::<T>(&mut scope, value, context).map(|value| (name, value))
            })
            .collect()
    })();
    if scope.has_caught() {
        let _ = scope.rethrow();
        return Err(WebIdlError::pending_exception(context));
    }
    result
}

fn property_indexed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<'s, v8::Object>,
    context: Context,
) -> Result<(Vec<Keyframe>, Vec<DomString>), WebIdlError> {
    let modes = member::<SequenceOrValue<CompositeValue>>(scope, input, "composite")?
        .map(|value| value.0)
        .unwrap_or_default();
    let easings = member::<SequenceOrValue<DomString>>(scope, input, "easing")?
        .map(|value| value.0)
        .unwrap_or_default();
    let offsets = member::<SequenceOrValue<Offset>>(scope, input, "offset")?
        .map(|value| value.0)
        .unwrap_or_default();
    let mut entries = Vec::new();
    for (property, values) in read_properties::<SequenceOrValue<DomString>>(scope, input, context)?
    {
        let count = values.0.len();
        for (index, value) in values.0.into_iter().enumerate() {
            let offset = if count == 1 {
                1.0
            } else {
                index as f64 / (count - 1) as f64
            };
            entries.push((offset, property.clone(), value.0));
        }
    }
    entries.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut frames: Vec<Keyframe> = Vec::new();
    for (offset, property, value) in entries {
        if frames
            .last()
            .is_none_or(|frame| frame.computed_offset != offset)
        {
            frames.push(Keyframe {
                computed_offset: offset,
                ..Keyframe::default()
            });
        }
        let frame = frames.last_mut().expect("keyframe was inserted");
        frame.properties.push((property, value));
    }
    for (frame, offset) in frames.iter_mut().zip(offsets) {
        frame.offset = offset.0;
    }
    for (frame, easing) in frames.iter_mut().zip(easings.iter().cycle()) {
        frame.easing.clone_from(&easing.0);
    }
    for (frame, mode) in frames.iter_mut().zip(modes.iter().cycle()) {
        frame.composite = mode.0;
    }
    let len = frames.len();
    Ok((frames, easings.into_iter().skip(len).collect()))
}

fn compute_offsets(frames: &mut [Keyframe]) -> Result<(), WebIdlError> {
    let mut previous = 0.0;
    for offset in frames.iter().filter_map(|frame| frame.offset) {
        if !(0.0..=1.0).contains(&offset) || offset < previous {
            return Err(WebIdlError::custom_message(
                "Keyframe offsets must be between 0 and 1 in nondecreasing order.",
            ));
        }
        previous = offset;
    }
    let Some(end) = frames.len().checked_sub(1) else {
        return Ok(());
    };
    let start = if end == 0 { 1.0 } else { 0.0 };
    frames[0].computed_offset = frames[0].offset.unwrap_or(start);
    let mut anchor = 0;
    for index in 1..=end {
        let offset = if index == end {
            frames[index].offset.unwrap_or(1.0)
        } else if let Some(offset) = frames[index].offset {
            offset
        } else {
            continue;
        };
        let start = frames[anchor].computed_offset;
        let distance = (index - anchor) as f64;
        for (step, frame) in frames[anchor + 1..index].iter_mut().enumerate() {
            frame.computed_offset = start + (offset - start) * ((step + 1) as f64 / distance);
        }
        frames[index].computed_offset = offset;
        anchor = index;
    }
    Ok(())
}

fn normalize_easing(easing: &str) -> Result<String, WebIdlError> {
    parse_easing(easing)
        .map(|easing| easing.to_css_string())
        .ok_or_else(|| WebIdlError::custom_message("Invalid keyframe easing."))
}

pub(super) fn parse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<'s, v8::Value>,
    context: Context,
) -> Result<v8::Local<'s, v8::Array>, WebIdlError> {
    let Some(object) = webidl::dictionary_value(input, context)? else {
        return Ok(v8::Array::new(scope, 0));
    };
    let (mut frames, unused_easings) = if let Some(sequence) =
        webidl::convert_optional_sequence::<Keyframe>(scope, input, context, &())?
    {
        (sequence.0, Vec::new())
    } else {
        property_indexed(scope, object, context)?
    };
    compute_offsets(&mut frames)?;
    for frame in &mut frames {
        frame.properties.retain_mut(|(name, value)| {
            let Some(serialized) = name.serialize(value) else {
                return false;
            };
            *value = serialized;
            true
        });
        frame.easing = normalize_easing(&frame.easing)?;
    }
    for easing in unused_easings {
        normalize_easing(&easing.0)?;
    }
    let values: Vec<_> = frames
        .into_iter()
        .map(|frame| store_frame(scope, frame, context).map(Into::into))
        .collect::<Result<_, _>>()?;
    Ok(v8::Array::new_with_elements(scope, &values))
}

fn store_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: Keyframe,
    context: Context,
) -> Result<v8::Local<'s, v8::Object>, WebIdlError> {
    let record = new_null_prototype_object(scope);
    let offset = match frame.offset {
        Some(offset) => v8::Number::new(scope, offset).into(),
        None => v8::null(scope).into(),
    };
    let computed_offset = v8::Number::new(scope, frame.computed_offset);
    let easing = v8_string(scope, &frame.easing)
        .ok_or_else(|| WebIdlError::cannot_convert(context, "easing"))?;
    let composite = v8str(scope, frame.composite.snapshot_token());
    for (key, value) in [
        ("offset", offset),
        ("computedOffset", computed_offset.into()),
        ("easing", easing.into()),
        ("composite", composite.into()),
    ] {
        let _ = record.create_data_property(scope, v8str(scope, key).into(), value);
    }
    for (property, value) in frame.properties {
        let key = v8_string(scope, &property.idl_name)
            .ok_or_else(|| WebIdlError::cannot_convert(context, "keyframe property name"))?;
        let value = v8_string(scope, &value)
            .ok_or_else(|| WebIdlError::cannot_convert(context, "keyframe property value"))?;
        let _ = record.create_data_property(scope, key.into(), value.into());
    }
    Ok(record)
}

pub(super) fn snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: v8::Local<'s, v8::Array>,
) -> Option<v8::Local<'s, v8::Array>> {
    let mut result = Vec::with_capacity(frames.length() as usize);
    for index in 0..frames.length() {
        let frame = v8::Local::<v8::Object>::try_from(frames.get_index(scope, index)?).ok()?;
        let names = frame.get_own_property_names(scope, own_names_args())?;
        let record = v8::Object::new(scope);
        for index in 0..names.length() {
            let key = v8::Local::<v8::Name>::try_from(names.get_index(scope, index)?).ok()?;
            let value = frame.get(scope, key.into())?;
            let _ = record.create_data_property(scope, key, value);
        }
        result.push(record.into());
    }
    Some(v8::Array::new_with_elements(scope, &result))
}

pub struct CssKeyframe {
    pub offset: f64,
    pub easing: String,
    pub composite: Option<AnimationComposition>,
    pub declarations: Vec<(String, String)>,
}

pub(super) fn store_css_frames<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: Vec<CssKeyframe>,
) -> Option<v8::Local<'s, v8::Array>> {
    let mut records = Vec::with_capacity(frames.len());
    let context = Context::member("KeyframeEffect", "getKeyframes");
    for frame in frames {
        let composite = match frame.composite {
            Some(AnimationComposition::Replace) => CompositeOperationOrAuto::Replace,
            Some(AnimationComposition::Add) => CompositeOperationOrAuto::Add,
            Some(AnimationComposition::Accumulate) => CompositeOperationOrAuto::Accumulate,
            None => CompositeOperationOrAuto::Auto,
        };
        let properties = frame
            .declarations
            .into_iter()
            .map(|(css_name, value)| {
                let idl_name = keyframe_idl_name(&css_name);
                (StyleProperty { css_name, idl_name }, value)
            })
            .collect();
        records.push(
            store_frame(
                scope,
                Keyframe {
                    offset: Some(frame.offset),
                    computed_offset: frame.offset,
                    easing: frame.easing,
                    composite,
                    properties,
                },
                context,
            )
            .ok()?
            .into(),
        );
    }
    Some(v8::Array::new_with_elements(scope, &records))
}

fn keyframe_idl_name(property: &str) -> String {
    match property {
        "float" => return "cssFloat".to_owned(),
        "offset" => return "cssOffset".to_owned(),
        name if name.starts_with("--") => return name.to_owned(),
        _ => {}
    }
    let mut name = String::with_capacity(property.len());
    let mut uppercase = false;
    for character in property.chars() {
        if character == '-' {
            uppercase = true;
        } else if uppercase {
            name.push(character.to_ascii_uppercase());
            uppercase = false;
        } else {
            name.push(character);
        }
    }
    name
}

pub struct StyleKeyframe {
    pub offset: f64,
    pub easing: TimingFunction,
    pub composite: AnimationComposition,
    pub declarations: Vec<(PropertyId, String)>,
}

pub(super) fn style_keyframes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frames: v8::Local<'s, v8::Array>,
    composite: AnimationComposition,
) -> Vec<StyleKeyframe> {
    (0..frames.length())
        .filter_map(|index| {
            let frame = v8::Local::<v8::Object>::try_from(frames.get_index(scope, index)?).ok()?;
            let offset = frame.get(scope, v8str(scope, "computedOffset").into())?;
            let offset = v8::Local::<v8::Number>::try_from(offset).ok()?.value();
            let easing = frame.get(scope, v8str(scope, "easing").into())?;
            let easing = parse_easing(&easing.to_rust_string_lossy(scope))?
                .to_computed_value_without_context()?;
            let mode = frame.get(scope, v8str(scope, "composite").into())?;
            let composite =
                style_composition(&mode.to_rust_string_lossy(scope)).unwrap_or(composite);
            let names = frame.get_own_property_names(scope, own_names_args())?;
            let declarations = (0..names.length())
                .filter_map(|index| {
                    let key =
                        v8::Local::<v8::String>::try_from(names.get_index(scope, index)?).ok()?;
                    let property = StyleProperty::from_idl(key.to_rust_string_lossy(scope))?;
                    let property =
                        PropertyId::parse_enabled_for_all_content(&property.css_name).ok()?;
                    let value =
                        v8::Local::<v8::String>::try_from(frame.get(scope, key.into())?).ok()?;
                    Some((property, value.to_rust_string_lossy(scope)))
                })
                .collect::<Vec<_>>();
            (!declarations.is_empty()).then_some(StyleKeyframe {
                offset,
                easing,
                composite,
                declarations,
            })
        })
        .collect()
}
