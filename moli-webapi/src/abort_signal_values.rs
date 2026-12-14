use crate::interfaces as web_api_interfaces;
use moli_webidl as webidl;

pub fn new_signal<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    web_api_interfaces::AbortSignal::DESCRIPTOR
        .new_instance(scope)
        .ok()
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AbortSignal.timeout")]
pub struct TimeoutArgs {
    #[webidl(required, converter = "enforce_range_unsigned_long_long")]
    pub milliseconds: u64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AbortSignal.any")]
pub struct AnyArgs<'scope> {
    #[webidl(required, sequence, interface = web_api_interfaces::AbortSignal)]
    pub signals: Vec<v8::Local<'scope, v8::Object>>,
}
