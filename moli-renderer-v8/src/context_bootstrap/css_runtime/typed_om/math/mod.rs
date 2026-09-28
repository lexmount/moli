use super::*;
use crate::web_api_interfaces;

mod conversion;
mod graph;
mod operations;
mod parsing;
mod reification;
mod serialization;

pub(super) use graph::{read as snapshot, read_unit};
pub(super) use parsing::{from_declared, parse_numeric};
pub(super) use serialization::{serialize, serialize_transform_argument};
use style::typed_om::numeric_type::{ALL_NUMERIC_BASE_TYPES, NUMERIC_BASE_TYPE_COUNT, NumericType};
use style::values::generics::Optional;

const BASE_NAMES: [&str; NUMERIC_BASE_TYPE_COUNT] = [
    "length",
    "angle",
    "time",
    "frequency",
    "resolution",
    "flex",
    "percent",
];

const VALUES_SLOT: &str = "__moliCssMathValues";
const KIND_SLOT: &str = "__moliCssMathKind";
const TYPE_SLOT: &str = "__moliCssNumericType";
const ARRAY_SLOT: &str = "__moliCssNumericArray";

use style::typed_om::expression::{MathOperator as Kind, NumericNode as Node, NumericUnit as Unit};

macro_rules! math_classes {
    ($($spec:ident: $kind:ident, $interface:ident, $object:ident, $prototype:ident,
        { $($name:ident => $getter:ident),+ });+ $(;)?) => {
        class_templates!(stored CssMath, $($spec: $kind, $interface, $object, $prototype,
            Kind::$kind.arity().unwrap_or(0) as i32);+);
        $(
            #[derive(WebApiObject)]
            #[webapi(interface = web_api_interfaces::$interface)]
            struct $object<'s> {
                #[webapi(slot = VALUES_SLOT)]
                values: v8::Local<'s, v8::Array>,
                #[webapi(slot = KIND_SLOT)]
                kind: u32,
                #[webapi(slot = TYPE_SLOT)]
                numeric_type: v8::Local<'s, v8::Value>,
            }

            impl $object<'_> {
                fn construct<'s>(
                    scope: &mut v8::PinScope<'s, '_>,
                    args: v8::FunctionCallbackArguments<'s>,
                    mut rv: v8::ReturnValue<'_, v8::Value>,
                ) {
                    let Some((values, numeric_type)) = constructor_arguments(scope, &args, Kind::$kind) else { return; };
                    $object::new(values, Kind::$kind as u32, numeric_type)
                        .initialize(scope, args.this()).expect("CSS math object should initialize");
                    rv.set(args.this().into());
                }
            }

            #[derive(WebApiFunctionTemplate)]
            #[webapi(interface = web_api_interfaces::$interface, enumerable, signature)]
            struct $prototype {
                $(#[webapi(accessor_property, getter = $getter)] $name: (),)+
            }
        )+

        fn bind_math<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            kind: Kind,
            values: v8::Local<'s, v8::Array>,
            numeric_type: v8::Local<'s, v8::Value>,
        ) -> v8::Local<'s, v8::Object> {
            match kind {
                $(Kind::$kind => $object::new(values, kind as u32, numeric_type).bind(scope),)+
            }.expect("CSS math object should bind")
        }
    };
}

math_classes! {
    SUM: Sum, CSSMathSum, SumDeclaration, SumPrototype, { values => values_getter };
    PRODUCT: Product, CSSMathProduct, ProductDeclaration, ProductPrototype, { values => values_getter };
    MIN: Min, CSSMathMin, MinDeclaration, MinPrototype, { values => values_getter };
    MAX: Max, CSSMathMax, MaxDeclaration, MaxPrototype, { values => values_getter };
    NEGATE: Negate, CSSMathNegate, NegateDeclaration, NegatePrototype, { value => first_getter };
    INVERT: Invert, CSSMathInvert, InvertDeclaration, InvertPrototype, { value => first_getter };
    CLAMP: Clamp, CSSMathClamp, ClampDeclaration, ClampPrototype, {
        lower => first_getter, value => middle_getter, upper => last_getter
    };
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSNumericValue, enumerable, signature)]
struct NumericPrototype {
    #[webapi(method, callback = operations::add_callback, length = 0)]
    add: (),
    #[webapi(method, callback = operations::sub_callback, length = 0)]
    sub: (),
    #[webapi(method, callback = operations::mul_callback, length = 0)]
    mul: (),
    #[webapi(method, callback = operations::div_callback, length = 0)]
    div: (),
    #[webapi(method, callback = operations::min_callback, length = 0)]
    min: (),
    #[webapi(method, callback = operations::max_callback, length = 0)]
    max: (),
    #[webapi(method, callback = operations::equals_callback, length = 0)]
    equals: (),
    #[webapi(method, callback = conversion::to_callback, length = 1)]
    to: (),
    #[webapi(method = "toSum", callback = conversion::to_sum_callback, length = 0)]
    to_sum: (),
    #[webapi(method = "type", callback = type_callback, length = 0)]
    numeric_type: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSMathValue, enumerable, signature)]
struct MathPrototype {
    #[webapi(accessor_property, getter = operator_getter)]
    operator: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "CSSNumericValue" => NumericPrototype::initialize_prototype_template(scope, prototype),
        "CSSMathValue" => MathPrototype::initialize_prototype_template(scope, prototype),
        _ => install_class(scope, prototype, name),
    }
}

pub(super) fn numberish_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    context: webidl::Context,
    realm: v8::Local<'s, v8::Context>,
) -> Result<v8::Local<'s, v8::Object>, webidl::WebIdlError> {
    if let Ok(object) = v8::Local::<v8::Object>::try_from(value)
        && web_api_interfaces::CSSNumericValue::is_instance(scope, object)
    {
        return Ok(object);
    }
    // The union's numeric branch performs ToNumber, including user conversion
    // and its exceptions; an author Proxy does not inherit the target's brand.
    let number = f64::from(webidl::convert::<webidl::Double>(scope, value, context)?);
    let scope = &mut v8::ContextScope::new(scope, realm);
    Ok(values::unit_value(scope, number, "number"))
}

fn numberish_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    count: usize,
    operation: &'static str,
    realm: v8::Local<'s, v8::Context>,
) -> Option<Vec<v8::Local<'s, v8::Object>>> {
    (0..count)
        .map(|i| {
            numberish_in_realm(
                scope,
                args.get(i as i32),
                webidl::Context::argument(operation, i + 1),
                realm,
            )
            .map_err(|error| webidl::throw_error(scope, &error))
            .ok()
        })
        .collect()
}

fn constructor_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    kind: Kind,
) -> Option<(v8::Local<'s, v8::Array>, v8::Local<'s, v8::Value>)> {
    if !args.is_construct_call() {
        throw_type_error(scope, "CSS math constructors require new");
        return None;
    }
    let length = args.length() as usize;
    if kind.arity().is_some_and(|arity| length < arity) {
        throw_type_error(scope, "Missing CSS math constructor argument");
        return None;
    }
    let count = kind.arity().unwrap_or(length);
    // Complete Web IDL conversion before checking the combined type.
    let realm = scope.get_current_context();
    let items = numberish_arguments(scope, args, count, "CSS math constructor", realm)?;
    if items.is_empty() {
        webidl::throw_dom_exception(scope, "SyntaxError", "CSS math requires at least one value");
        return None;
    }
    let numeric_type = combined_type(scope, kind, &items).or_else(|| {
        throw_type_error(scope, "Incompatible CSS numeric types");
        None
    })?;
    let items = items.into_iter().map(Into::into).collect::<Vec<_>>();
    Some((
        v8::Array::new_with_elements(scope, &items),
        type_slot(scope, numeric_type),
    ))
}

fn combined_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: Kind,
    items: &[v8::Local<'s, v8::Object>],
) -> Option<NumericType> {
    let mut result = numeric_type(scope, *items.first()?)?;
    if kind == Kind::Invert {
        result.invert();
        return Some(result);
    }
    for &item in &items[1..] {
        let next = numeric_type(scope, item)?;
        result = if kind == Kind::Product {
            NumericType::multiply_two_types(&result, &next).ok()?
        } else {
            NumericType::add_two_types(&result, &next).ok()?
        };
    }
    Some(result)
}

pub(super) fn unit_calculation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let realm = scope.get_current_context();
    math_value(scope, Kind::Sum, &[value], realm)
}

fn math_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: Kind,
    items: &[v8::Local<'s, v8::Object>],
    realm: v8::Local<'s, v8::Context>,
) -> Option<v8::Local<'s, v8::Object>> {
    let Some(numeric_type) = combined_type(scope, kind, items) else {
        throw_type_error(scope, "Incompatible CSS numeric types");
        return None;
    };
    // Validate in the callee realm, then allocate in the receiver realm.
    let scope = &mut v8::ContextScope::new(scope, realm);
    let numeric_type = type_slot(scope, numeric_type);
    let elements = items.iter().copied().map(Into::into).collect::<Vec<_>>();
    let values = v8::Array::new_with_elements(scope, &elements);
    // Bind intrinsic objects in the receiver's realm without calling an
    // author-replaceable constructor or reparsing the public serialization.
    Some(bind_math(scope, kind, values, numeric_type))
}

fn operands<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Vec<v8::Local<'s, v8::Object>>> {
    let children = children(scope, object)?;
    (0..children.length())
        .map(|index| v8::Local::<v8::Object>::try_from(children.get_index(scope, index)?).ok())
        .collect()
}

fn type_slot<'s>(scope: &mut v8::PinScope<'s, '_>, value: NumericType) -> v8::Local<'s, v8::Value> {
    // Most expressions have no percent hint and only zeroth or first
    // powers. One bit per base type also covers dimensionless numbers.
    if matches!(value.percent_hint(), Optional::None)
        && value
            .exponents()
            .iter()
            .all(|&power| matches!(power, 0 | 1))
    {
        let mask = value
            .exponents()
            .iter()
            .rev()
            .fold(0, |bits, power| (bits << 1) | power);
        return v8::Integer::new(scope, mask).into();
    }
    let hint = match value.percent_hint() {
        Optional::None => -1,
        Optional::Some(base) => base as i32,
    };
    let entries = value
        .exponents()
        .iter()
        .copied()
        .chain([hint])
        .map(|i| v8::Integer::new(scope, i).into())
        .collect::<Vec<_>>();
    v8::Array::new_with_elements(scope, &entries).into()
}

pub(super) fn numeric_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<NumericType> {
    if let Some(unit) = values::css_unit_value_unit(scope, object) {
        return NumericType::try_from_unit(&unit).ok();
    }
    // Children and units are immutable, so the type is immutable even when a
    // descendant CSSUnitValue.value changes. Caching also bounds DAG traversal.
    let slot = get_private_value(scope, object, TYPE_SLOT)?;
    if slot.is_int32() {
        let mask = slot.int32_value(scope)?;
        return NumericType::from_exponents(std::array::from_fn(|i| (mask >> i) & 1), None);
    }
    let array = v8::Local::<v8::Array>::try_from(slot).ok()?;
    let mut powers = [0; NUMERIC_BASE_TYPE_COUNT];
    for (i, power) in powers.iter_mut().enumerate() {
        *power = array.get_index(scope, i as u32)?.int32_value(scope)?;
    }
    let hint = array
        .get_index(scope, NUMERIC_BASE_TYPE_COUNT as u32)?
        .int32_value(scope)?;
    let hint = usize::try_from(hint)
        .ok()
        .and_then(|index| ALL_NUMERIC_BASE_TYPES.get(index).copied());
    NumericType::from_exponents(powers, hint)
}

pub(super) use conversion::to_unit_number;
pub(super) use graph::equals as equal_values;

fn type_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(numeric_type) = numeric_type(scope, args.this()) else {
        return;
    };
    let result = v8::Object::new(scope);
    let mut members: Vec<(&str, v8::Local<'s, v8::Value>)> = Vec::new();
    for (name, power) in BASE_NAMES.into_iter().zip(*numeric_type.exponents()) {
        if power != 0 {
            members.push((name, v8::Integer::new(scope, power).into()));
        }
    }
    if let Optional::Some(hint) = numeric_type.percent_hint() {
        let value = v8_string(scope, BASE_NAMES[hint as usize]).expect("CSS numeric hint");
        members.push(("percentHint", value.into()));
    }
    // WebIDL dictionary conversion defines own data properties in
    // lexicographic member order, including percentHint among the exponents.
    members.sort_unstable_by_key(|(name, _)| *name);
    for (name, value) in members {
        let key = v8_string(scope, name).expect("CSS numeric type member");
        result.create_data_property(scope, key.into(), value);
    }
    rv.set(result.into());
}

pub(super) fn children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    get_private_object(scope, object, VALUES_SLOT)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
}

fn operator_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(kind) = kind(scope, args.this()) {
        rv.set(
            v8_string(scope, kind.name())
                .expect("CSS math operator")
                .into(),
        );
    }
}

fn values_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(array) = get_private_object(scope, args.this(), ARRAY_SLOT) {
        rv.set(array.into());
        return;
    }
    let Some(items) = children(scope, args.this()) else {
        return;
    };
    let context = args
        .this()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let scope = &mut v8::ContextScope::new(scope, context);
    let array = moli_webapi::css_values::new_numeric_array(scope, items);
    set_private_value(scope, args.this(), ARRAY_SLOT, array.into());
    rv.set(array.into());
}

macro_rules! child_getter {
    ($name:ident, $index:literal) => {
        fn $name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            if let Some(value) =
                children(scope, args.this()).and_then(|v| v.get_index(scope, $index))
            {
                rv.set(value);
            }
        }
    };
}
child_getter!(first_getter, 0);
child_getter!(middle_getter, 1);
child_getter!(last_getter, 2);
