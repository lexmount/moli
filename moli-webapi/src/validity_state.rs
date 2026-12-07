//! ValidityState values shared by native form controls and ElementInternals.

use crate::interfaces as web_api_interfaces;
use moli_webapi_declare::WebApiObject;
use moli_webidl as webidl;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ValidityState, data_properties, enumerable)]
pub struct ValidityStateDeclaration {
    pub value_missing: bool,
    pub type_mismatch: bool,
    pub pattern_mismatch: bool,
    pub too_long: bool,
    pub too_short: bool,
    pub range_underflow: bool,
    pub range_overflow: bool,
    pub step_mismatch: bool,
    pub bad_input: bool,
    pub custom_error: bool,
    pub valid: bool,
}

#[derive(Default, WebApiObject, webidl::WebIdlDictionary)]
#[webidl(prefix = "ValidityStateFlags")]
#[webapi(interface = web_api_interfaces::ValidityState, data_properties, enumerable)]
pub struct ValidityStateFlagsUpdateDeclaration {
    #[webidl(default = false)]
    pub value_missing: bool,
    #[webidl(default = false)]
    pub type_mismatch: bool,
    #[webidl(default = false)]
    pub pattern_mismatch: bool,
    #[webidl(default = false)]
    pub too_long: bool,
    #[webidl(default = false)]
    pub too_short: bool,
    #[webidl(default = false)]
    pub range_underflow: bool,
    #[webidl(default = false)]
    pub range_overflow: bool,
    #[webidl(default = false)]
    pub step_mismatch: bool,
    #[webidl(default = false)]
    pub bad_input: bool,
    #[webidl(default = false)]
    pub custom_error: bool,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ValidityState, data_properties, enumerable)]
pub struct ValidityStateValidUpdateDeclaration {
    pub valid: bool,
}
