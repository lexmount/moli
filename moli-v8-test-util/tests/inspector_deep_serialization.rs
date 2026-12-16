use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};
use v8::inspector::{
    Channel, ChannelImpl, DeepSerializationResult, StringBuffer, StringView, V8Inspector,
    V8InspectorClient, V8InspectorClientImpl, V8InspectorClientTrustLevel,
};

struct Client;

impl V8InspectorClientImpl for Client {
    fn deep_serialize<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        max_depth: i32,
        parameters: Option<v8::Local<'s, v8::Object>>,
    ) -> Option<DeepSerializationResult<'s>> {
        if !value.is_date() {
            return None;
        }
        let key = v8::String::new(scope, "probe").unwrap();
        let mode = parameters?.get(scope, key.into())?;
        let buffer = |text: &str| {
            StringBuffer::create(StringView::from(text.as_bytes()))
                .take()
                .unwrap()
        };
        Some(match mode.to_rust_string_lossy(scope).as_str() {
            "error" => DeepSerializationResult::Error(buffer("serialization probe error")),
            "depth" => DeepSerializationResult::Value {
                kind: buffer("number"),
                value: Some(v8::Integer::new(scope, max_depth).into()),
            },
            _ => DeepSerializationResult::Value {
                kind: buffer("object"),
                value: None,
            },
        })
    }
}

#[derive(Clone, Default)]
struct Output(Rc<RefCell<Option<Value>>>);

impl ChannelImpl for Output {
    fn send_response(&self, _: i32, message: v8::UniquePtr<StringBuffer>) {
        *self.0.borrow_mut() =
            Some(serde_json::from_str(&message.as_ref().unwrap().string().to_string()).unwrap());
    }

    fn send_notification(&self, _: v8::UniquePtr<StringBuffer>) {}
    fn flush_protocol_notifications(&self) {}
}

#[test]
fn inspector_session_state_round_trips_through_the_linked_archive() {
    moli_v8_test_util::ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let inspector = V8Inspector::create(&mut isolate, V8InspectorClient::new(Box::new(Client)));
    v8::scope!(let scope, &mut isolate);
    let context = v8::Context::new(scope, Default::default());
    let _scope = &mut v8::ContextScope::new(scope, context);
    inspector.context_created(
        context,
        1,
        StringView::empty(),
        StringView::empty(),
        StringView::empty(),
    );
    let connect = |state: &[u8]| {
        inspector.connect(
            1,
            Channel::new(Box::new(Output::default())),
            StringView::from(state),
            V8InspectorClientTrustLevel::FullyTrusted,
        )
    };
    let enabled = |state: &[u8]| {
        let json = v8::crdtp::cbor_to_json(state).expect("Inspector CBOR state");
        let state: Value = serde_json::from_slice(&json).unwrap();
        state["Runtime"]["runtimeEnabled"] == true
    };
    let session = connect(&[]);
    assert!(!enabled(&session.state()));
    session.dispatch_protocol_message(StringView::from(
        br#"{"id":1,"method":"Runtime.enable"}"#.as_slice(),
    ));
    let state = session.state();
    assert!(enabled(&state));
    drop(session);
    let restored = connect(&state);
    assert!(enabled(&restored.state()));
}

#[test]
fn inspector_archive_calls_deep_serializer_and_keeps_original_handles() {
    moli_v8_test_util::ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let inspector = V8Inspector::create(&mut isolate, V8InspectorClient::new(Box::new(Client)));
    v8::scope!(let scope, &mut isolate);
    let context = v8::Context::new(scope, Default::default());
    let _scope = &mut v8::ContextScope::new(scope, context);
    inspector.context_created(
        context,
        1,
        StringView::empty(),
        StringView::empty(),
        StringView::empty(),
    );

    let output = Output::default();
    let session = inspector.connect(
        1,
        Channel::new(Box::new(output.clone())),
        StringView::empty(),
        V8InspectorClientTrustLevel::FullyTrusted,
    );
    let call = |method: &str, params: Value| {
        let request = json!({ "id": 1, "method": method, "params": params }).to_string();
        session.dispatch_protocol_message(StringView::from(request.as_bytes()));
        output.0.borrow_mut().take().expect("Inspector response")
    };
    let evaluate = |expression: &str, probe: &str| {
        call(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "contextId": V8Inspector::execution_context_id(context),
                "objectGroup": "deep-serializer-test",
                "serializationOptions": {
                    "serialization": "deep",
                    "maxDepth": 3,
                    "additionalParameters": { "probe": probe }
                },
            }),
        )
    };

    let root = evaluate("globalThis.example = new Date(0)", "depth");
    let result = &root["result"]["result"];
    assert_eq!(
        result["deepSerializedValue"],
        json!({ "type": "number", "value": 3 })
    );
    let original = call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": result["objectId"],
            "functionDeclaration": "function() { return this === globalThis.example; }",
            "returnByValue": true,
        }),
    );
    assert_eq!(original["result"]["result"]["value"], true, "{original}");

    let nested = evaluate("({nested: [globalThis.example]})", "depth");
    assert_eq!(
        nested["result"]["result"]["deepSerializedValue"],
        json!({
            "type": "object", "value": [["nested", {
                "type": "array", "value": [{"type": "number", "value": 1 }]
            }]]
        })
    );
    let no_payload = evaluate("globalThis.example", "no-payload");
    assert_eq!(
        no_payload["result"]["result"]["deepSerializedValue"],
        json!({ "type": "object" })
    );
    let failure = evaluate("globalThis.example", "error");
    assert_eq!(
        failure["error"]["message"], "serialization probe error",
        "{failure}"
    );
}
