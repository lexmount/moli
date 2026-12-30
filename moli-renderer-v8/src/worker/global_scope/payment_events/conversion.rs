use crate::webidl;
use moli_webapi_declare::WebApiValue;

#[derive(Clone)]
struct Text(webidl::DomString16);

impl<'s> webidl::WebIdlConverter<'s> for Text {
    type Options = ();
    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        webidl::convert::<webidl::DomString16>(scope, value, context).map(Self)
    }
}

impl<'s> WebApiValue<'s> for Text {
    fn to_v8_value(&self, scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Value>> {
        v8::String::new_from_two_byte(scope, &self.0.0, v8::NewStringType::Normal).map(Into::into)
    }
}

impl webidl::WebIdlSnapshotValue for Text {
    const SNAPSHOT_KIND: webidl::SnapshotKind = webidl::SnapshotKind::Scalar;
}

#[derive(Clone, Copy, webidl::WebIdlEnum)]
#[webidl(name = "PaymentShippingType", rename_all = "kebab-case")]
pub(super) enum ShippingType {
    Shipping,
    Delivery,
    Pickup,
}

impl<'s> WebApiValue<'s> for ShippingType {
    fn to_v8_value(&self, scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Value>> {
        match self {
            Self::Shipping => "shipping",
            Self::Delivery => "delivery",
            Self::Pickup => "pickup",
        }
        .to_v8_value(scope)
    }
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentMethodData", snapshot)]
pub(super) struct MethodData<'s> {
    #[webidl(converter = "raw")]
    data: Option<v8::Local<'s, v8::Object>>,
    #[webidl(required, converter = "raw")]
    supported_methods: Text,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentCurrencyAmount", snapshot)]
pub(super) struct Amount {
    #[webidl(required, converter = "raw")]
    currency: Text,
    #[webidl(required, converter = "raw")]
    value: Text,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentItem", snapshot)]
pub(super) struct Item {
    #[webidl(required, dictionary)]
    amount: Amount,
    #[webidl(required, converter = "raw")]
    label: Text,
    #[webidl(default = false)]
    pending: bool,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentShippingOption", snapshot)]
pub(super) struct ShippingOption {
    #[webidl(required, dictionary)]
    amount: Amount,
    #[webidl(required, converter = "raw")]
    id: Text,
    #[webidl(required, converter = "raw")]
    label: Text,
    #[webidl(default = false)]
    selected: bool,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentDetailsModifier", snapshot)]
pub(super) struct Modifier<'s> {
    #[webidl(sequence, converter = "dictionary")]
    additional_display_items: Option<Vec<Item>>,
    #[webidl(converter = "raw")]
    data: Option<v8::Local<'s, v8::Object>>,
    #[webidl(required, converter = "raw")]
    supported_methods: Text,
    #[webidl(dictionary)]
    total: Option<Item>,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "PaymentOptions", snapshot)]
pub(super) struct Options {
    #[webidl(default = false)]
    request_billing_address: bool,
    #[webidl(default = false)]
    request_payer_email: bool,
    #[webidl(default = false)]
    request_payer_name: bool,
    #[webidl(default = false)]
    request_payer_phone: bool,
    #[webidl(default = false)]
    request_shipping: bool,
    #[webidl(converter = "enum", default = ShippingType::Shipping)]
    shipping_type: ShippingType,
}
