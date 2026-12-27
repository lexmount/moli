mod support;

use moli_v8_test_util::ensure_v8;
use moli_v8_util::v8_string;
use moli_webapi::{
    audio_data, css_values, dom_exception, dom_string_list, geolocation, interfaces,
    queuing_strategy, rtc, video_frame,
};
use std::pin::pin;
use support::{eval, finish_template, illegal_constructor, install_errors, publish};

fn install_values(scope: &mut v8::PinScope<'_, '_>) {
    install_errors(scope);
    let pcm = v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
        interfaces::AudioData,
        audio_data::constructor
    ))
    .length(1)
    .build(scope);
    audio_data::install_template(scope, pcm);
    finish_template(scope, interfaces::AudioData::DESCRIPTOR, pcm);
    let color_space = v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
        interfaces::VideoColorSpace,
        video_frame::color_space::constructor
    ))
    .build(scope);
    video_frame::color_space::install_template(scope, color_space);
    finish_template(scope, interfaces::VideoColorSpace::DESCRIPTOR, color_space);
    let frame = v8::FunctionTemplate::builder(moli_webapi_declare::web_api_constructor!(
        interfaces::VideoFrame,
        video_frame::constructor
    ))
    .length(1)
    .build(scope);
    video_frame::install_template(scope, frame);
    finish_template(scope, interfaces::VideoFrame::DESCRIPTOR, frame);
    let target = v8::FunctionTemplate::new(scope, illegal_constructor);
    finish_template(scope, interfaces::EventTarget::DESCRIPTOR, target);
    for (interface, template) in [
        (
            interfaces::RTCPeerConnection::DESCRIPTOR,
            v8::FunctionTemplate::new(scope, rtc::rtc_peer_connection_constructor_callback),
        ),
        (
            interfaces::RTCDataChannel::DESCRIPTOR,
            v8::FunctionTemplate::new(scope, illegal_constructor),
        ),
        (
            interfaces::RTCRtpReceiver::DESCRIPTOR,
            v8::FunctionTemplate::new(scope, illegal_constructor),
        ),
    ] {
        if interface.name() != "RTCRtpReceiver" {
            template.inherit(target);
        }
        rtc::install_template_bindings(scope, template, interface.name());
        finish_template(scope, interface, template);
    }
    let description = v8::FunctionTemplate::new(
        scope,
        rtc::session_description::rtc_session_description_constructor_callback,
    );
    let candidate = v8::FunctionTemplate::new(
        scope,
        rtc::ice_candidate::rtc_ice_candidate_constructor_callback,
    );
    let audio = v8::FunctionTemplate::new(scope, rtc::encoded_frames::audio_constructor);
    let video = v8::FunctionTemplate::new(scope, rtc::encoded_frames::video_constructor);
    let style = v8::FunctionTemplate::new(scope, illegal_constructor);
    let numeric = v8::FunctionTemplate::new(scope, illegal_constructor);
    numeric.inherit(style);
    let keyword =
        v8::FunctionTemplate::new(scope, css_values::css_keyword_value_constructor_callback);
    keyword.inherit(style);
    let unit = v8::FunctionTemplate::new(scope, css_values::css_unit_value_constructor_callback);
    unit.inherit(numeric);
    let count = v8::FunctionTemplate::new(
        scope,
        queuing_strategy::count_queuing_strategy_constructor_callback,
    );
    let bytes = v8::FunctionTemplate::new(
        scope,
        queuing_strategy::byte_length_queuing_strategy_constructor_callback,
    );
    let names = v8::FunctionTemplate::new(scope, illegal_constructor);
    let coordinates = v8::FunctionTemplate::new(scope, illegal_constructor);
    let position = v8::FunctionTemplate::new(scope, illegal_constructor);
    let geo_error = v8::FunctionTemplate::new(scope, illegal_constructor);
    for (interface, template) in [
        (interfaces::RTCSessionDescription::DESCRIPTOR, description),
        (interfaces::RTCIceCandidate::DESCRIPTOR, candidate),
        (interfaces::RTCEncodedAudioFrame::DESCRIPTOR, audio),
        (interfaces::RTCEncodedVideoFrame::DESCRIPTOR, video),
        (interfaces::CSSStyleValue::DESCRIPTOR, style),
        (interfaces::CSSNumericValue::DESCRIPTOR, numeric),
        (interfaces::CSSKeywordValue::DESCRIPTOR, keyword),
        (interfaces::CSSUnitValue::DESCRIPTOR, unit),
        (interfaces::CountQueuingStrategy::DESCRIPTOR, count),
        (interfaces::ByteLengthQueuingStrategy::DESCRIPTOR, bytes),
        (interfaces::DOMStringList::DESCRIPTOR, names),
        (interfaces::GeolocationCoordinates::DESCRIPTOR, coordinates),
        (interfaces::GeolocationPosition::DESCRIPTOR, position),
        (interfaces::GeolocationPositionError::DESCRIPTOR, geo_error),
    ] {
        let prototype = template.prototype_template(scope);
        match interface.name() {
            "RTCSessionDescription" => {
                rtc::session_description::install_session_description_template_bindings(
                    scope, template,
                )
            }
            "RTCIceCandidate" => {
                rtc::ice_candidate::install_ice_candidate_template_bindings(scope, template)
            }
            "RTCEncodedAudioFrame" | "RTCEncodedVideoFrame" => {
                rtc::encoded_frames::install(scope, prototype, interface.name())
            }
            _ => {}
        }
        css_values::install_typed_value_template_bindings(scope, template, interface.name());
        queuing_strategy::install_queuing_strategy_template_bindings(
            scope,
            prototype,
            interface.name(),
        );
        dom_string_list::install_dom_string_list_template_bindings(
            scope,
            prototype,
            interface.name(),
        );
        geolocation::install(scope, template, interface.name());
        finish_template(scope, interface, template);
    }
    eval(
        scope,
        "function check(value, message) { if (!value) throw new Error(message || 'check failed'); }",
    );
}

fn with_values(test: impl for<'s, 'i> FnOnce(&mut v8::PinScope<'s, 'i>)) {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    install_values(scope);
    test(scope);
}

#[test]
fn native_error_values_keep_utf16_inheritance_constants_and_dictionary_conversions() {
    with_values(|scope| {
        let socket = dom_exception::new_websocket_error_value(scope, "closed", Some(1001), "away")
            .to_object(scope)
            .unwrap();
        publish(scope, "socketError", socket);
        let error = dom_exception::new_dom_error_value(scope, "ReadError", "failed")
            .to_object(scope)
            .unwrap();
        publish(scope, "legacyError", error);
        eval(
            scope,
            r#"(() => {
            const error = new DOMException('\ud800', 'SyntaxError');
            check(error instanceof Error && error instanceof DOMException);
            check(error.message.charCodeAt(0) === 0xd800 && error.code === 12);
            check(DOMException.SYNTAX_ERR === 12 && DOMException.prototype.SYNTAX_ERR === 12);
            check(!Object.getOwnPropertyDescriptor(DOMException, 'SYNTAX_ERR').writable);
            check(legacyError.name === 'ReadError' && legacyError.message === 'failed');
            check(socketError instanceof DOMException && socketError instanceof WebSocketError);
            check(socketError.name === 'WebSocketError' && socketError.closeCode === 1001 && socketError.reason === 'away');
            const reads = [];
            const quota = new QuotaExceededError('full', {
                get requested() { reads.push('requested'); return 20; },
                get quota() { reads.push('quota'); return 10; }
            });
            check(reads.join(',') === 'quota,requested');
            check(quota instanceof DOMException && quota.quota === 10 && quota.requested === 20 && quota.code === 22);
            const rtc = new RTCError({errorDetail:'sdp-syntax-error', sdpLineNumber:7}, 'bad SDP');
            check(rtc instanceof DOMException && rtc.name === 'OperationError' && rtc.code === 0);
            check(rtc.sdpLineNumber === 7 && rtc.errorDetail === 'sdp-syntax-error' && rtc.sentAlert === null);
            const transport = new WebTransportError('bad transport', {source:'session', streamErrorCode:12.5});
            check(transport instanceof DOMException && transport.source === 'session' && transport.streamErrorCode === 12);
            try { new RTCError({errorDetail:'not-an-error'}); throw new Error('invalid enum accepted'); }
            catch (error) { check(error instanceof TypeError); }
            try { Object.getOwnPropertyDescriptor(DOMException.prototype,'name').get.call(Object.create(DOMException.prototype));
                throw new Error('forged exception accepted'); }
            catch (error) { check(error instanceof TypeError); }
        })()"#,
        );
    });
}

#[test]
fn rtc_descriptions_and_candidates_preserve_dictionary_order_and_utf16() {
    with_values(|scope| {
        eval(
            scope,
            r#"(() => {
            const reads = [];
            const description = new RTCSessionDescription({
                get type() { reads.push('type'); return 'offer'; },
                get sdp() { reads.push('sdp'); return '\ud800'; }
            });
            check(reads.join(',') === 'sdp,type');
            check(description.type === 'offer' && description.sdp.charCodeAt(0) === 0xd800);
            check(description.toJSON().sdp === '\ud800' && new RTCSessionDescription().type === null);
            const candidate = new RTCIceCandidate({
                candidate:'candidate:abc 1 UDP 2122260223 192.0.2.1 5000 typ host',
                sdpMid:'\ud800', sdpMLineIndex:1
            });
            check(candidate.foundation === 'abc' && candidate.component === 'rtp' && candidate.protocol === 'udp');
            check(candidate.address === '192.0.2.1' && candidate.port === 5000 && candidate.type === 'host');
            check(candidate.sdpMid.charCodeAt(0) === 0xd800 && candidate.toJSON().sdpMid === '\ud800');
            let converted = false;
            try { RTCIceCandidate.prototype.toJSON.call({toString(){converted=true;}}); throw new Error('forged candidate accepted'); }
            catch (error) { check(error instanceof TypeError && !converted); }
        })()"#,
        );
    });
}

#[test]
fn rtc_encoded_frame_copies_keep_bytes_metadata_and_native_brands() {
    with_values(|scope| {
        let metadata = eval(scope, "({rtpTimestamp:123, contributingSources:[1,2], payloadType:96, width:2, height:3, spatialIndex:0, temporalIndex:0})").to_object(scope).unwrap();
        let frame_type = Some(moli_v8_util::v8str(scope, "key"));
        let audio = rtc::encoded_frames::build_native_frame(
            scope,
            rtc::encoded_frames::FrameKind::Audio,
            &[1, 2, 3],
            metadata,
            None,
        )
        .unwrap();
        let video = rtc::encoded_frames::build_native_frame(
            scope,
            rtc::encoded_frames::FrameKind::Video,
            &[4, 5],
            metadata,
            frame_type,
        )
        .unwrap();
        publish(scope, "audioFrame", audio);
        publish(scope, "videoFrame", video);
        eval(
            scope,
            r#"(() => {
            const copy = new RTCEncodedAudioFrame(audioFrame);
            check(copy instanceof RTCEncodedAudioFrame && copy.getMetadata().rtpTimestamp === 123);
            check(new Uint8Array(copy.data).join() === '1,2,3' && copy.data !== audioFrame.data);
            const metadata = copy.getMetadata(); metadata.contributingSources.push(7);
            check(copy.getMetadata().contributingSources.join() === '1,2');
            new Uint8Array(copy.data)[0] = 9;
            check(new Uint8Array(audioFrame.data)[0] === 1);
            const video = new RTCEncodedVideoFrame(videoFrame);
            check(video.type === 'key' && video.getMetadata().rtpTimestamp === 123 && video.getMetadata().width === 2);
            video.data = new Uint8Array([8,9,10]).buffer;
            check(new Uint8Array(video.data).join() === '8,9,10' && videoFrame.data.byteLength === 2);
            try { new RTCEncodedAudioFrame(Object.create(RTCEncodedAudioFrame.prototype)); throw new Error('forged frame accepted'); }
            catch (error) { check(error instanceof TypeError); }
        })()"#,
        );
    });
}

#[test]
fn css_values_parse_and_mutate_without_a_document_or_style_host() {
    with_values(|scope| {
        let numeric = css_values::new_unit_value(scope, 25., "px".into());
        let values = v8::Array::new_with_elements(scope, &[numeric.into()]);
        let list = css_values::new_numeric_array(scope, values);
        assert!(
            list.get_index(scope, 0)
                .unwrap()
                .strict_equals(numeric.into())
        );
        assert!(list.get_index(scope, 1).unwrap().is_undefined());
        let keyword = css_values::new_keyword_value(scope, "block".into());
        let base = interfaces::CSSStyleValue::DESCRIPTOR
            .new_instance(scope)
            .unwrap();
        publish(scope, "parsedNumeric", numeric);
        publish(scope, "parsedKeyword", keyword);
        publish(scope, "baseValue", base);
        eval(
            scope,
            r#"(() => {
            check(parsedNumeric instanceof CSSUnitValue && parsedNumeric instanceof CSSStyleValue);
            check(parsedNumeric.value === 25 && parsedNumeric.unit === 'px' && String(parsedNumeric) === '25px');
            check(parsedKeyword instanceof CSSKeywordValue && parsedKeyword.value === 'block');
            check(Object.getPrototypeOf(baseValue) === CSSStyleValue.prototype);
            const unit = new CSSUnitValue(2, 'PX'); unit.value = 7;
            check(unit.unit === 'px' && String(unit) === '7px');
            const keyword = new CSSKeywordValue('auto'); keyword.value = 'none';
            check(String(keyword) === 'none');
            try { new CSSKeywordValue(''); throw new Error('empty keyword accepted'); }
            catch (error) { check(error instanceof TypeError); }
            try { new CSSUnitValue(1, 'no-such-unit'); throw new Error('invalid unit accepted'); }
            catch (error) { check(error instanceof TypeError); }
            let converted = false;
            try { Object.getOwnPropertyDescriptor(CSSUnitValue.prototype,'value').set.call({}, {valueOf(){converted=true; return 1;}}); throw new Error('forged unit accepted'); }
            catch (error) { check(error instanceof TypeError); }
            check(!converted, 'receiver must be checked before conversion');
        })()"#,
        );
    });
}

#[test]
fn css_value_accessors_use_the_registered_target_and_keep_primitive_slots() {
    with_values(|scope| {
        let unit = css_values::new_unit_value(scope, 25., "px".into());
        let keyword = css_values::new_keyword_value(scope, "block".into());
        for (name, target) in [("unitAlias", unit), ("keywordAlias", keyword)] {
            let proxy = v8::Proxy::new(scope, target, v8::Object::new(scope)).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
            publish(scope, name, proxy.into());
        }
        eval(
            scope,
            r#"(() => {
            const marker = {};
            let calls = 0;
            unitAlias.value = {valueOf() { calls++; return -0; }};
            keywordAlias.value = {toString() { calls++; return '雪🌊'; }};
            check(calls === 2 && keywordAlias.value === '雪🌊' && String(keywordAlias) === '雪🌊');
            check(unitAlias.unit === 'px' && Object.is(unitAlias.value, -0) && String(unitAlias) === '0px');
            try { keywordAlias.value = {toString() { throw marker; }}; throw Error('missing throw'); }
            catch (error) { check(error === marker); }
            check(keywordAlias.value === '雪🌊');
            const {get, set} = Object.getOwnPropertyDescriptor(CSSKeywordValue.prototype, 'value');
            for (const fake of [Object.create(keywordAlias), new Proxy(keywordAlias, {}), unitAlias]) {
                try { get.call(fake); throw Error('accepted getter receiver'); }
                catch (error) { check(error instanceof TypeError); }
                try { set.call(fake, {toString() { throw marker; }}); throw Error('accepted setter receiver'); }
                catch (error) { check(error instanceof TypeError); }
            }
        })()"#,
        );
    });
}

#[test]
fn dom_string_list_keeps_utf16_indexed_descriptors_and_iteration() {
    with_values(|scope| {
        let values =
            v8::Local::<v8::Array>::try_from(eval(scope, "['a', '\\ud800', 'z']")).unwrap();
        let list = dom_string_list::new_dom_string_list(scope, values);
        publish(scope, "names", list);
        eval(
            scope,
            r#"(() => {
            check(names instanceof DOMStringList && names.length === 3);
            check(names.contains('\ud800') && !names.contains('\ufffd'));
            check(names.item(1).charCodeAt(0) === 0xd800 && names.item(9) === null && names[9] === undefined);
            check([...names].join('|') === 'a|\ud800|z');
            const desc = Object.getOwnPropertyDescriptor(names, '0');
            check(!desc.writable && desc.enumerable && desc.value === 'a');
            check(Reflect.set(names, '0', 'changed') === false && names[0] === 'a');
            check(Reflect.deleteProperty(names, '1') === false && names.length === 3);
            let converted = false;
            try { DOMStringList.prototype.contains.call(Object.create(DOMStringList.prototype), {toString(){converted=true; return 'a';}}); throw new Error('forged list accepted'); }
            catch (error) { check(error instanceof TypeError); }
            check(!converted, 'forged list converted an argument');
        })()"#,
        );
    });
}

#[test]
fn geolocation_values_keep_realm_prototypes_nulls_and_json_snapshots() {
    with_values(|scope| {
        let position = geolocation::build_position(
            scope,
            &geolocation::Coordinates {
                latitude: 10.,
                longitude: 20.,
                altitude: None,
                accuracy: 3.,
                altitude_accuracy: None,
                heading: Some(90.),
                speed: Some(2.),
            },
            1234.,
        );
        let error = geolocation::build_error(scope, 2, "unavailable").unwrap();
        publish(scope, "position", position);
        publish(scope, "positionError", error);
        eval(
            scope,
            r#"(() => {
            check(position instanceof GeolocationPosition && position.coords instanceof GeolocationCoordinates);
            check(position.coords === position.coords && position.timestamp === 1234 && position.coords.latitude === 10);
            check(position.coords.altitude === null && position.coords.altitudeAccuracy === null && position.coords.heading === 90);
            const json = position.toJSON();
            check(Object.getPrototypeOf(json) === Object.prototype && json.coords !== position.coords && json.coords.longitude === 20);
            check(Object.keys(json.coords).join() === 'accuracy,latitude,longitude,altitude,altitudeAccuracy,heading,speed');
            check(positionError instanceof GeolocationPositionError && positionError.code === 2 && positionError.message === 'unavailable');
            check(GeolocationPositionError.POSITION_UNAVAILABLE === 2 && positionError.TIMEOUT === 3);
            check(!Object.getOwnPropertyDescriptor(GeolocationPositionError, 'TIMEOUT').writable);
            try { Object.getOwnPropertyDescriptor(GeolocationCoordinates.prototype,'latitude').get.call({}); throw new Error('forged coordinates accepted'); }
            catch (error) { check(error instanceof TypeError); }
        })()"#,
        );
    });
}

#[test]
fn queuing_strategies_cache_size_per_realm_and_preserve_getter_effects() {
    with_values(|scope| {
        eval(
            scope,
            r#"(() => {
            const reads = [];
            const count = new CountQueuingStrategy({get highWaterMark(){ reads.push('hwm'); return 2; }});
            check(reads.join() === 'hwm' && count.highWaterMark === 2 && count.size() === 1);
            check(count.size === new CountQueuingStrategy({highWaterMark:9}).size);
            const bytes = new ByteLengthQueuingStrategy({highWaterMark:3});
            check(bytes.size === new ByteLengthQueuingStrategy({highWaterMark:4}).size && bytes.size !== count.size);
            check(count.size.length === 0 && bytes.size.length === 1);
            check(bytes.size({get byteLength(){ reads.push('bytes'); return 17; }}) === 17 && reads.join() === 'hwm,bytes');
            check(new CountQueuingStrategy({highWaterMark:NaN}).highWaterMark.toString() === 'NaN');
            try { new CountQueuingStrategy({}); throw new Error('missing hwm accepted'); }
            catch (error) { check(error instanceof TypeError); }
            try { Object.getOwnPropertyDescriptor(CountQueuingStrategy.prototype,'size').get.call({}); throw new Error('forged strategy accepted'); }
            catch (error) { check(error instanceof TypeError); }
        })()"#,
        );
    });
}

#[test]
fn queuing_strategy_size_stays_in_its_realm_after_window_proxy_reuse() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let original = v8::Context::new(scope, Default::default());
    let retained = {
        let scope = &mut v8::ContextScope::new(scope, original);
        install_values(scope);
        eval(
            scope,
            r#"(() => {
            const count = new CountQueuingStrategy({highWaterMark:1});
            const bytes = new ByteLengthQueuingStrategy({highWaterMark:1});
            return {count, bytes, cachedCount: count.size, prototype: Function.prototype};
        })()"#,
        )
        .to_object(scope)
        .unwrap()
    };
    let window_proxy = original.global(scope);
    original.detach_global();
    let replacement = v8::Context::new(
        scope,
        v8::ContextOptions {
            global_object: Some(window_proxy.into()),
            ..Default::default()
        },
    );
    let scope = &mut v8::ContextScope::new(scope, replacement);
    install_values(scope);
    publish(scope, "retained", retained);
    eval(
        scope,
        r#"(() => {
        const getSize = type => Object.getOwnPropertyDescriptor(type.prototype, 'size').get;
        const count = getSize(CountQueuingStrategy).call(retained.count);
        const bytes = getSize(ByteLengthQueuingStrategy).call(retained.bytes);
        check(count === retained.cachedCount && count() === 1);
        check(Object.getPrototypeOf(count) === retained.prototype);
        check(Object.getPrototypeOf(bytes) === retained.prototype && bytes({byteLength:17}) === 17);
        check(Object.getPrototypeOf(new CountQueuingStrategy({highWaterMark:1}).size) === Function.prototype);
        check(Object.getPrototypeOf(new ByteLengthQueuingStrategy({highWaterMark:1}).size) === Function.prototype);
    })()"#,
    );
}

#[test]
fn shared_new_target_fallback_uses_the_target_realm_without_repeating_proxy_getters() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let source = v8::Context::new(scope, Default::default());
    let destination = v8::Context::new(scope, Default::default());
    let (target, prototype, size) = {
        let scope = &mut v8::ContextScope::new(scope, destination);
        install_values(scope);
        let target = eval(scope, "(function Target() {}).bind(null)")
            .to_object(scope)
            .unwrap();
        let prototype = eval(scope, "RTCSessionDescription.prototype")
            .to_object(scope)
            .unwrap();
        let size = eval(scope, "new CountQueuingStrategy({highWaterMark:1}).size")
            .to_object(scope)
            .unwrap();
        (
            v8::Global::new(scope, target),
            v8::Global::new(scope, prototype),
            v8::Global::new(scope, size),
        )
    };
    let scope = &mut v8::ContextScope::new(scope, source);
    install_values(scope);
    let target = v8::Local::new(scope, &target);
    let prototype = v8::Local::new(scope, &prototype);
    let size = v8::Local::new(scope, &size);
    publish(scope, "foreignTarget", target);
    publish(scope, "foreignPrototype", prototype);
    publish(scope, "foreignSize", size);
    eval(
        scope,
        r#"(() => {
        let reads = 0;
        const target = new Proxy(foreignTarget, {get(object, key, receiver) { if(key === 'prototype') { reads++; return null; } return Reflect.get(object,key,receiver); }});
        const description = Reflect.construct(RTCSessionDescription, [{type:'answer',sdp:'ok'}], target);
        check(reads === 1, 'NewTarget.prototype was read more than once');
        check(Object.getPrototypeOf(description) === foreignPrototype && description.sdp === 'ok');
        check(new CountQueuingStrategy({highWaterMark:1}).size !== foreignSize, 'size cache leaked across realms');
    })()"#,
    );
}

#[test]
fn exception_conversions_read_the_same_native_target_as_the_accessors() {
    with_values(|scope| {
        let object = eval(
            scope,
            "new WebTransportError('native message', {source:'session', streamErrorCode:7})",
        )
        .to_object(scope)
        .unwrap();
        let handler = v8::Object::new(scope);
        let proxy = v8::Proxy::new(scope, object, handler).unwrap();
        assert!(dom_exception::dom_exception_clone_fields(scope, proxy.into()).is_none());
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        publish(scope, "transportProxy", proxy.into());
        assert!(eval(scope, "transportProxy.message === 'native message' && transportProxy.streamErrorCode === 7").is_true());
        let (message, _) = dom_exception::dom_exception_clone_fields(scope, proxy.into()).unwrap();
        assert_eq!(message, "native message");
        let payload =
            dom_exception::web_transport_error_clone_payload_from_object(scope, proxy.into())
                .unwrap();
        assert_eq!(payload.stream_error_code, Some(7));
        proxy.revoke();
        assert!(
            dom_exception::web_transport_error_clone_payload_from_object(scope, proxy.into())
                .is_none()
        );
    });
}

#[test]
fn native_error_and_transport_clone_builders_use_destination_intrinsics_after_global_replacement() {
    ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let source = v8::Context::new(scope, Default::default());
    let destination = v8::Context::new(scope, Default::default());
    let payload = {
        let scope = &mut v8::ContextScope::new(scope, source);
        install_values(scope);
        let object = eval(
            scope,
            "new WebTransportError('\\ud800', {source:'session',streamErrorCode:42})",
        )
        .to_object(scope)
        .unwrap();
        dom_exception::web_transport_error_clone_payload_from_object(scope, object).unwrap()
    };
    let scope = &mut v8::ContextScope::new(scope, destination);
    install_values(scope);
    eval(
        scope,
        "globalThis.nativeException = DOMException; globalThis.nativeTransport = WebTransportError; globalThis.DOMException = globalThis.WebTransportError = function(){throw new Error('public constructor called');};",
    );
    let object =
        dom_exception::build_web_transport_error_from_clone_payload(scope, &payload).unwrap();
    let native = dom_exception::new_dom_exception_value(scope, "native", "SyntaxError")
        .to_object(scope)
        .unwrap();
    publish(scope, "transportClone", object);
    publish(scope, "nativeError", native);
    eval(
        scope,
        r#"check(transportClone instanceof nativeTransport && transportClone instanceof nativeException);
        check(transportClone.message.charCodeAt(0) === 0xd800 && transportClone.source === 'session' && transportClone.streamErrorCode === 42);
        check(nativeError instanceof nativeException && nativeError.name === 'SyntaxError' && nativeError.code === 12);"#,
    );
    // Shared builders must not instantiate an author-provided constructor.
    assert!(dom_exception::dom_exception_clone_fields(scope, native).is_some());
    let not_an_error = v8_string(scope, "not a native error").unwrap();
    assert!(dom_exception::websocket_error_close_info(scope, not_an_error.into()).is_none());
    assert!(eval(scope, "!Object.hasOwn(transportClone, 'stack')").is_true());
    assert!(eval(scope, "Object.hasOwn(nativeError, 'stack')").is_true());
}

#[test]
fn peer_configuration_snapshots_and_channels_work_without_a_renderer() {
    with_values(|scope| {
        assert!(eval(scope, r#"(() => {
            const input = {iceServers: [{urls: ['stun:example.test:3478']}], iceCandidatePoolSize: 2};
            class Peer extends RTCPeerConnection {}
            const peer = new Peer(input);
            check(peer instanceof Peer && peer instanceof EventTarget);
            input.iceServers[0].urls[0] = 'stun:changed.test';
            const config = peer.getConfiguration();
            check(config.iceServers[0].urls[0] === 'stun:example.test:3478');
            config.iceServers[0].urls.push('stun:other.test');
            check(peer.getConfiguration().iceServers[0].urls.length === 1);
            peer.setConfiguration({iceServers: [{urls: 'stun:new.test'}], iceCandidatePoolSize: 2});
            check(peer.getConfiguration().iceServers[0].urls[0] === 'stun:new.test');
            const channel = peer.createDataChannel('label\ud800', {ordered: false, maxRetransmits: 3, protocol: 'test'});
            check(channel instanceof RTCDataChannel && channel instanceof EventTarget);
            check(channel.label === 'label\ufffd' && channel.ordered === false && channel.maxRetransmits === 3);
            check(channel.protocol === 'test' && channel.maxPacketLifeTime === null && channel.id === null);
            check(channel.binaryType === 'arraybuffer' && channel.readyState === 'connecting' && channel.bufferedAmount === 0);
            channel.close(); check(channel.readyState === 'closed');
            peer.close();
            check(peer.signalingState === 'closed' && peer.iceConnectionState === 'closed' && peer.connectionState === 'closed');
            return true;
        })()"#).is_true());
    });
}

#[test]
fn peer_and_channel_conversions_validate_before_state_and_preserve_exceptions() {
    with_values(|scope| {
        assert!(eval(scope, r#"(() => {
            function fails(name, body) {
                let caught; try {body();} catch (error) {caught = error;}
                check(caught && caught.name === name, 'expected ' + name + ', got ' + caught);
            }
            for (const url of ['https://example.test', 'stun:example.test/path', 'stun:example.test#x', 'stun:example.test?transport=udp']) {
                fails('SyntaxError', () => new RTCPeerConnection({iceServers: [{urls: url}]}));
            }
            fails('InvalidAccessError', () => new RTCPeerConnection({iceServers: [{urls: 'turn:example.test'}]}));
            fails('TypeError', () => new RTCPeerConnection({iceCandidatePoolSize: 256}));
            const peer = new RTCPeerConnection();
            fails('TypeError', () => peer.createDataChannel('c', {maxRetransmits: 1, maxPacketLifeTime: 1}));
            fails('TypeError', () => peer.createDataChannel('c', {negotiated: true}));
            fails('TypeError', () => peer.createDataChannel('c', {id: 65535}));
            fails('TypeError', () => RTCPeerConnection.prototype.close.call(Object.create(RTCPeerConnection.prototype)));
            fails('TypeError', () => RTCDataChannel.prototype.close.call(Object.create(RTCDataChannel.prototype)));
            const sentinel = {}, order = [];
            peer.close();
            let caught;
            try {peer.createDataChannel({toString() {order.push('label'); return 'c';}}, {
                get id() {order.push('id'); throw sentinel;}
            });} catch (error) {caught = error;}
            check(caught === sentinel && order.join(',') === 'label,id');
            fails('InvalidStateError', () => peer.createDataChannel('c'));
            return true;
        })()"#).is_true());
    });
}

#[test]
fn signaling_promises_keep_descriptions_and_report_closed_errors() {
    with_values(|scope| {
        eval(
            scope,
            r#"
            globalThis.peerDone = false;
            globalThis.peerFailure = null;
            (async () => {
                const peer = new RTCPeerConnection();
                peer.createDataChannel('data');
                const offer = await peer.createOffer({offerToReceiveAudio: 1});
                check(offer.type === 'offer' && offer.sdp.includes('m=audio') && offer.sdp.includes('m=application'));
                await peer.setLocalDescription(offer);
                check(peer.localDescription instanceof RTCSessionDescription);
                check(peer.localDescription.type === 'offer' && peer.localDescription.sdp === offer.sdp);
                check(peer.pendingLocalDescription === peer.localDescription && peer.currentLocalDescription === null);
                check(peer.signalingState === 'have-local-offer' && peer.iceGatheringState === 'new');
                peer.close();
                const failed = peer.createOffer();
                check(failed instanceof Promise);
                let caught; try {await failed;} catch (error) {caught = error;}
                check(caught && caught.name === 'InvalidStateError');
                peerDone = true;
            })().catch(error => peerFailure = String(error));
        "#,
        );
        scope.perform_microtask_checkpoint();
        assert!(eval(scope, "peerFailure === null && peerDone").is_true());
    });
}

#[test]
fn rtc_native_values_use_canonical_intrinsics_and_fresh_capability_objects() {
    with_values(|scope| {
        assert!(eval(scope, r#"(() => {
            const OriginalChannel = RTCDataChannel;
            const peer = new RTCPeerConnection();
            Object.defineProperty(globalThis, 'RTCDataChannel', {configurable: true, get() {throw new Error('public constructor');}});
            const channel = peer.createDataChannel('canonical');
            check(channel instanceof OriginalChannel && Object.getPrototypeOf(channel) === OriginalChannel.prototype);
            const caps = RTCRtpReceiver.getCapabilities('audio');
            check(Array.isArray(caps.codecs) && caps.codecs.length > 0 && Array.isArray(caps.headerExtensions));
            caps.codecs.length = 0;
            check(RTCRtpReceiver.getCapabilities('audio').codecs.length > 0);
            check(RTCRtpReceiver.getCapabilities('unknown') === null);
            check(RTCRtpReceiver.getCapabilities('video').codecs.length > 0);
            peer.close();
            return true;
        })()"#).is_true());
    });
}

#[test]
fn audio_data_copies_native_ranges_after_conversion_and_detaches_only_valid_transfers() {
    with_values(|scope| {
        eval(
            scope,
            r#"
            function throws(name, fn) {
                let caught;
                try { fn(); } catch (e) { caught = e; }
                check(caught?.name === name, 'Expected ' + name + ', got ' + caught);
            }
            const bytes = new Uint8Array([99, 0, 255, 128, 64, 192, 16, 99]);
            const init = {
                format: 'u8', sampleRate: 2, numberOfFrames: 3, numberOfChannels: 2,
                timestamp: -12, data: bytes.subarray(1),
                get transfer() {
                    bytes[4] = 96;
                    return [bytes.buffer];
                }
            };
            const original = new AudioData(init);
            check(bytes.buffer.byteLength === 0);
            check(original.duration === 1500000);

            const clone = original.clone();
            original.close();
            check(original.format === null && original.duration === 0);
            check(original.timestamp === -12 && clone.timestamp === -12);
            const options = {planeIndex: 1, frameOffset: 1, frameCount: 2, format: 'f32-planar'};
            check(clone.allocationSize(options) === 8);
            const out = new Float32Array([123, 123, 123, 123]);
            clone.copyTo(out.subarray(1, 3), options);
            check(out.join() === '123,-0.25,-0.875,123');
            throws('RangeError', () => clone.copyTo(out.subarray(0, 1), options));
            throws('RangeError', () => clone.allocationSize({planeIndex: 0, frameOffset: 3}));

            const buffer = new Uint8Array(1);
            const one = {format: 'u8', sampleRate: 2, numberOfFrames: 1, numberOfChannels: 1,
                         timestamp: 0, data: buffer};
            throws('DataCloneError', () => new AudioData({...one, transfer: [buffer.buffer, buffer.buffer]}));
            throws('TypeError', () => new AudioData({...one, numberOfFrames: 2, transfer: [buffer.buffer]}));
            check(buffer.byteLength === 1);

            const shared = new Uint8Array(new SharedArrayBuffer(8));
            shared.set([99, 99, 17, 34, 51, 99, 99, 99]);
            const pcm = new AudioData({...one, numberOfFrames: 2, data: shared.subarray(2)});
            shared.fill(0);
            const copied = new Uint8Array(2);
            pcm.copyTo(copied, {planeIndex: 0});
            check(copied.join() === '17,34');

            throws('InvalidStateError', () => clone.copyTo(out, {
                get planeIndex() { clone.close(); return 0; }
            }));
            check(out.join() === '123,-0.25,-0.875,123');
            "#,
        );
    });
}

#[test]
fn raw_video_frame_conversion_and_clone_without_a_renderer() {
    with_values(|scope| {
        let frame = eval(
            scope,
            r#"
          const frame = new VideoFrame(new Uint8Array([20, 30, 40, 50]), {
            format: 'I444A', codedWidth: 1, codedHeight: 1, timestamp: 9,
            colorSpace: {matrix: 'rgb', fullRange: true, transfer: 'iec61966-2-1'}
          });
          frame
        "#,
        );
        let object = v8::Local::<v8::Object>::try_from(frame).unwrap();
        let payload = video_frame::clone_payload_from_object(scope, object).unwrap();
        video_frame::close_object(scope, object);
        let clone = video_frame::build_from_clone_payload(scope, payload).unwrap();
        publish(scope, "cloned", clone);
        eval(
            scope,
            r#"
          check(frame.format === null && cloned.format === 'I444A', 'independent lifetime');
          check(cloned.colorSpace.matrix === 'rgb' && cloned.colorSpace.primaries === null, 'color metadata');
          const output = new Uint8Array(4);
          cloned.copyTo(output, {format: 'RGBA'});
          check(output.join() === '40,20,30,50', 'identity color and alpha');
          const victim = cloned.clone();
          let error;
          try {
            victim.allocationSize({get format() { victim.close(); return 'RGBA'; }});
          } catch (e) { error = e; }
          check(error?.name === 'InvalidStateError', 'frame closed during conversion');
          check(victim.codedWidth === 0 && victim.timestamp === 9 && cloned.codedWidth === 1,
                'resource state must be read after argument conversion');
        "#,
        );
    });
}
