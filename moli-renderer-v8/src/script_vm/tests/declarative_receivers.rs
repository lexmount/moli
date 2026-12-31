use super::*;

fn receiver_test_vm() -> crate::runtime::PageVmTaskExecutorTestHarness {
    let mut vm = new_storage_page_task_executor_test_vm("https://declarative-receivers.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("declarative_receivers.js")).unwrap();
    vm
}

fn finish_receiver_checks(vm: &mut crate::runtime::PageVmTaskExecutorTestHarness) {
    vm.eval("receiverChecks.finish()").unwrap();
    vm.eval("0").unwrap();
    assert_eq!(vm.eval("receiverChecks.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(receiverChecks.failures)").unwrap(),
        "[]"
    );
}

#[test]
fn window_signatures_are_limited_to_native_template_hierarchies() {
    use crate::context_bootstrap::IntrinsicInterface;
    use crate::web_api_interfaces as api;

    let mut vm = new_storage_html_test_vm("https://window-signatures.test/");
    vm.with_default_context_scope(|scope, _| {
        for (owner, signed) in [
            (api::CSSFontFaceDescriptors::DESCRIPTOR, true),
            (api::CSSPageDescriptors::DESCRIPTOR, true),
            (api::CSSStyleDeclaration::DESCRIPTOR, true),
            (api::CSSStyleProperties::DESCRIPTOR, true),
            (api::DOMPointReadOnly::DESCRIPTOR, true),
            (api::MediaSource::DESCRIPTOR, true),
            (api::SourceBuffer::DESCRIPTOR, true),
            (api::SourceBufferList::DESCRIPTOR, true),
            (api::DOMPoint::DESCRIPTOR, true),
            (api::DOMTokenList::DESCRIPTOR, true),
            (api::CSSRGB::DESCRIPTOR, true),
            (api::CSSColor::DESCRIPTOR, true),
            (api::CSSKeywordValue::DESCRIPTOR, true),
            (api::CSSNumericValue::DESCRIPTOR, true),
            (api::CSSStyleValue::DESCRIPTOR, true),
            (api::CSSUnitValue::DESCRIPTOR, true),
            (api::DOMMatrix::DESCRIPTOR, true),
            (api::DOMMatrixReadOnly::DESCRIPTOR, true),
            (api::DOMQuad::DESCRIPTOR, true),
            (api::DOMRect::DESCRIPTOR, true),
            (api::DOMRectReadOnly::DESCRIPTOR, true),
            (api::TextMetrics::DESCRIPTOR, true),
            (api::BarProp::DESCRIPTOR, true),
            (api::IdleDeadline::DESCRIPTOR, true),
            (api::IntersectionObserver::DESCRIPTOR, true),
            (api::IntersectionObserverEntry::DESCRIPTOR, true),
            (api::MutationObserver::DESCRIPTOR, true),
            (api::MutationRecord::DESCRIPTOR, true),
            (api::Navigation::DESCRIPTOR, true),
            (api::PerformanceNavigation::DESCRIPTOR, true),
            (api::PerformanceNavigationTiming::DESCRIPTOR, true),
            (api::PerformanceTiming::DESCRIPTOR, true),
            (api::ResizeObserver::DESCRIPTOR, true),
            (api::ResizeObserverEntry::DESCRIPTOR, true),
            (api::ResizeObserverSize::DESCRIPTOR, true),
            (api::CSPViolationReportBody::DESCRIPTOR, true),
            (api::Performance::DESCRIPTOR, true),
            (api::PerformanceEntry::DESCRIPTOR, true),
            (api::PerformanceMark::DESCRIPTOR, true),
            (api::PerformanceMeasure::DESCRIPTOR, true),
            (api::PerformanceObserver::DESCRIPTOR, true),
            (api::PerformanceObserverEntryList::DESCRIPTOR, true),
            (api::PerformanceResourceTiming::DESCRIPTOR, true),
            (api::ReportBody::DESCRIPTOR, true),
            (api::ReportingObserver::DESCRIPTOR, true),
            (api::EventCounts::DESCRIPTOR, true),
            (api::ReadableStream::DESCRIPTOR, true),
            (api::TransformStream::DESCRIPTOR, true),
            (api::WritableStream::DESCRIPTOR, true),
            (api::CompressionStream::DESCRIPTOR, true),
            (api::ReadableByteStreamController::DESCRIPTOR, true),
            (api::WebGLRenderingContext::DESCRIPTOR, true),
            (api::WEBGLLoseContext::DESCRIPTOR, true),
            (api::WebGL2RenderingContext::DESCRIPTOR, true),
            (api::GPUDevice::DESCRIPTOR, true),
            (api::History::DESCRIPTOR, true),
            (api::Headers::DESCRIPTOR, true),
            (api::FormData::DESCRIPTOR, true),
            (api::Request::DESCRIPTOR, true),
            (api::Response::DESCRIPTOR, true),
            (api::URL::DESCRIPTOR, true),
            (api::URLSearchParams::DESCRIPTOR, true),
            (api::URLPattern::DESCRIPTOR, true),
            (api::TextDecoder::DESCRIPTOR, true),
            (api::TextEncoder::DESCRIPTOR, true),
            (api::WebSocket::DESCRIPTOR, true),
            (api::XMLHttpRequest::DESCRIPTOR, true),
            (api::XMLHttpRequestEventTarget::DESCRIPTOR, true),
            (api::Blob::DESCRIPTOR, true),
            (api::DOMException::DESCRIPTOR, true),
            (api::File::DESCRIPTOR, true),
            (api::FileList::DESCRIPTOR, true),
            (api::FileReader::DESCRIPTOR, true),
            (api::QuotaExceededError::DESCRIPTOR, true),
            (api::WebTransportError::DESCRIPTOR, true),
            (api::FileSystem::DESCRIPTOR, true),
            (api::FileSystemDirectoryEntry::DESCRIPTOR, true),
            (api::FileSystemDirectoryReader::DESCRIPTOR, true),
            (api::FileSystemEntry::DESCRIPTOR, true),
            (api::PluginArray::DESCRIPTOR, true),
            (api::DOMParser::DESCRIPTOR, true),
            (api::SVGAngle::DESCRIPTOR, true),
            (api::SVGAnimatedEnumeration::DESCRIPTOR, true),
            (api::SVGAnimatedNumber::DESCRIPTOR, true),
            (api::SVGAnimatedRect::DESCRIPTOR, true),
            (api::SVGAnimatedString::DESCRIPTOR, true),
            (api::SVGAnimationElement::DESCRIPTOR, true),
            (api::SVGCircleElement::DESCRIPTOR, true),
            (api::SVGClipPathElement::DESCRIPTOR, true),
            (api::SVGComponentTransferFunctionElement::DESCRIPTOR, true),
            (api::SVGEllipseElement::DESCRIPTOR, true),
            (api::SVGFEBlendElement::DESCRIPTOR, true),
            (api::SVGFEColorMatrixElement::DESCRIPTOR, true),
            (api::SVGFEComponentTransferElement::DESCRIPTOR, true),
            (api::SVGFECompositeElement::DESCRIPTOR, true),
            (api::SVGFEConvolveMatrixElement::DESCRIPTOR, true),
            (api::SVGFEDiffuseLightingElement::DESCRIPTOR, true),
            (api::SVGFEDisplacementMapElement::DESCRIPTOR, true),
            (api::SVGFEDistantLightElement::DESCRIPTOR, true),
            (api::SVGFEDropShadowElement::DESCRIPTOR, true),
            (api::SVGFEFloodElement::DESCRIPTOR, true),
            (api::SVGFEGaussianBlurElement::DESCRIPTOR, true),
            (api::SVGFEImageElement::DESCRIPTOR, true),
            (api::SVGFEMergeElement::DESCRIPTOR, true),
            (api::SVGFEMergeNodeElement::DESCRIPTOR, true),
            (api::SVGFEMorphologyElement::DESCRIPTOR, true),
            (api::SVGFEOffsetElement::DESCRIPTOR, true),
            (api::SVGFEPointLightElement::DESCRIPTOR, true),
            (api::SVGFESpecularLightingElement::DESCRIPTOR, true),
            (api::SVGFESpotLightElement::DESCRIPTOR, true),
            (api::SVGFETileElement::DESCRIPTOR, true),
            (api::SVGFETurbulenceElement::DESCRIPTOR, true),
            (api::SVGFilterElement::DESCRIPTOR, true),
            (api::SVGForeignObjectElement::DESCRIPTOR, true),
            (api::SVGGeometryElement::DESCRIPTOR, true),
            (api::SVGGradientElement::DESCRIPTOR, true),
            (api::SVGGraphicsElement::DESCRIPTOR, true),
            (api::SVGImageElement::DESCRIPTOR, true),
            (api::SVGLength::DESCRIPTOR, true),
            (api::SVGLineElement::DESCRIPTOR, true),
            (api::SVGLinearGradientElement::DESCRIPTOR, true),
            (api::SVGMPathElement::DESCRIPTOR, true),
            (api::SVGMarkerElement::DESCRIPTOR, true),
            (api::SVGMaskElement::DESCRIPTOR, true),
            (api::SVGMatrix::DESCRIPTOR, true),
            (api::SVGPatternElement::DESCRIPTOR, true),
            (api::SVGPolygonElement::DESCRIPTOR, true),
            (api::SVGPolylineElement::DESCRIPTOR, true),
            (api::SVGRadialGradientElement::DESCRIPTOR, true),
            (api::SVGRect::DESCRIPTOR, true),
            (api::SVGRectElement::DESCRIPTOR, true),
            (api::SVGSVGElement::DESCRIPTOR, true),
            (api::SVGStopElement::DESCRIPTOR, true),
            (api::SVGSymbolElement::DESCRIPTOR, true),
            (api::SVGTextContentElement::DESCRIPTOR, true),
            (api::SVGTextPathElement::DESCRIPTOR, true),
            (api::SVGTextPositioningElement::DESCRIPTOR, true),
            (api::SVGUseElement::DESCRIPTOR, true),
            (api::SVGViewElement::DESCRIPTOR, true),
            (api::SVGTransform::DESCRIPTOR, true),
            (api::SVGAnimatedLength::DESCRIPTOR, true),
            (api::VTTRegion::DESCRIPTOR, true),
            (api::Navigator::DESCRIPTOR, false),
            (api::IDBOpenDBRequest::DESCRIPTOR, false),
            (api::EventTarget::DESCRIPTOR, false),
            (api::Event::DESCRIPTOR, true),
            (api::CloseEvent::DESCRIPTOR, true),
            (api::ErrorEvent::DESCRIPTOR, true),
            (api::MessageEvent::DESCRIPTOR, true),
            (api::ProgressEvent::DESCRIPTOR, true),
            (api::HTMLInputElement::DESCRIPTOR, true),
            (api::HTMLTextAreaElement::DESCRIPTOR, true),
            (api::HTMLAnchorElement::DESCRIPTOR, true),
            (api::HTMLElement::DESCRIPTOR, false),
            (api::HTMLButtonElement::DESCRIPTOR, false),
            (api::HTMLFormElement::DESCRIPTOR, false),
            (api::HTMLSelectElement::DESCRIPTOR, false),
        ] {
            let (template, _) = IntrinsicInterface::constructor_template(scope, owner.name())?;
            let prototype = template.prototype_template(scope);
            assert_eq!(
                moli_webapi_declare::__private::prototype_signature(scope, owner, prototype)
                    .is_some(),
                signed,
                "{}",
                owner.name()
            );
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn window_svg_values_support_created_and_attribute_backed_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = other.document.createElementNS(ns, 'svg');
        svg.setAttribute("width", "10");
        const transform = svg.createSVGTransform();
        const matrix = transform.matrix;
        const rect = svg.createSVGRect();
        const angle = svg.createSVGAngle();
        getters(realm, 'SVGTransform', transform, ['type', 'angle']);
        getters(realm, 'SVGMatrix', matrix, ['a', 'd']);
        getters(realm, 'SVGRect', rect, ['x', 'height']);
        getters(realm, 'SVGAngle', angle, ['value', 'unitType']);
        getters(realm, 'SVGAnimatedString', svg.className, ['baseVal']);
        getters(realm, 'SVGAnimatedRect', svg.viewBox, ['baseVal']);
        const {get, set} = Object.getOwnPropertyDescriptor(realm.SVGLength.prototype, 'value');
        for (const length of [svg.createSVGLength(), svg.width.baseVal]) {
          check(realm, length, get);
          check(realm, length, set);
          Object.setPrototypeOf(length, null);
          set.call(length, 25);
          assert(get.call(length) === 25, 'SVG length');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_svg_mixins_validate_geometry_and_filter_owners() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const create = tag => other.document.createElementNS('http://www.w3.org/2000/svg', tag);
        for (const tag of ['polygon', 'polyline']) {
          const element = create(tag);
          getters(realm, 'SVG' + (tag === 'polygon' ? 'Polygon' : 'Polyline') + 'Element', element,
                  ['points', 'animatedPoints']);
        }
        for (const tag of ['svg', 'symbol', 'marker', 'pattern', 'view']) {
          const target = create(tag);
          const name = tag === 'svg' ? 'SVG' : tag[0].toUpperCase() + tag.slice(1);
          getters(realm, 'SVG' + name + 'Element', target, ['viewBox', 'preserveAspectRatio']);
        }
        getters(realm, 'SVGForeignObjectElement', create('foreignObject'), ['x', 'height']);
        getters(realm, 'SVGImageElement', create('image'), ['width']);
        getters(realm, 'SVGUseElement', create('use'), ['y']);
        for (const kind of ['Blend', 'ColorMatrix', 'ComponentTransfer', 'Composite', 'ConvolveMatrix',
                            'DiffuseLighting', 'DisplacementMap', 'DropShadow', 'Flood', 'GaussianBlur',
                            'Image', 'Merge', 'Morphology', 'Offset', 'SpecularLighting', 'Tile', 'Turbulence']) {
          getters(realm, 'SVGFE' + kind + 'Element', create('fe' + kind), ['x', 'result']);
        }
        getters(realm, 'SVGComponentTransferFunctionElement', create('feFuncR'), ['slope']);
        getters(realm, 'SVGFEDistantLightElement', create('feDistantLight'), ['azimuth']);
        getters(realm, 'SVGFEPointLightElement', create('fePointLight'), ['x']);
        getters(realm, 'SVGFESpotLightElement', create('feSpotLight'), ['x']);
        getters(realm, 'SVGStopElement', create('stop'), ['offset']);
        const getter = Object.getOwnPropertyDescriptor(realm.SVGFEFloodElement.prototype, 'result').get;
        const flood = create('feFlood');
        const result = flood.result;
        Object.setPrototypeOf(flood, null);
        assert(getter.call(flood) === result, 'detached filter');
        let error;
        try { getter.call(create('feTile')); } catch (e) { error = e; }
        assert(error instanceof realm.TypeError, 'other filter type');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_svg_members_accept_live_and_parsed_native_descendants() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const ns = 'http://www.w3.org/2000/svg';
        const doc = new other.DOMParser().parseFromString(
          '<svg xmlns="' + ns + '"><rect width="13"/><linearGradient/></svg>', 'image/svg+xml');
        for (const svg of [doc.documentElement, other.document.createElementNS(ns, 'svg')]) {
          const create = realm.SVGSVGElement.prototype.createSVGLength;
          check(realm, svg, create);
          assert(create.call(svg).value === 0, 'new SVG length');
        }
        const rect = doc.querySelector('rect');
        const gradient = doc.querySelector('linearGradient');
        getters(realm, 'SVGGraphicsElement', rect, ['transform']);
        getters(realm, 'SVGRectElement', rect, ['width', 'height']);
        getters(realm, 'SVGGradientElement', gradient, ['gradientTransform']);
        getters(realm, 'SVGLinearGradientElement', gradient, ['x1']);
        const read = Object.getOwnPropertyDescriptor(realm.SVGRectElement.prototype, 'width').get;
        const width = rect.width;
        Object.setPrototypeOf(rect, null);
        assert(read.call(rect) === width && width.baseVal.value === 13, 'live SVG width');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_signatures_accept_cross_realm_factories_before_and_after_prototype_changes() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const rect = other.document.createElementNS('http://www.w3.org/2000/svg', 'rect');
        getters(realm, 'SVGAnimatedLength', rect.x, ['baseVal', 'animVal']);
        getters(realm, 'PluginArray', other.navigator.plugins, ['length']);
        getters(realm, 'History', other.history, ['length']);
        const parser = new other.DOMParser();
        const parse = realm.DOMParser.prototype.parseFromString;
        check(realm, parser, parse);
        Object.setPrototypeOf(parser, null);
        const doc = parse.call(parser, '<i>outside</i>', 'text/html');
        assert(doc.body.textContent === 'outside', 'parse with a detached prototype');

        const region = new other.VTTRegion();
        const width = Object.getOwnPropertyDescriptor(realm.VTTRegion.prototype, 'width');
        check(realm, region, width.set);
        Object.setPrototypeOf(region, null);
        width.set.call(region, 42);
        assert(width.get.call(region) === 42, 're-read the native region');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn set_matrix_value_checks_mutable_receivers_before_string_conversion() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const set = realm.DOMMatrix.prototype.setMatrixValue;
        const matrix = new other.DOMMatrix();
        check(realm, matrix, set);
        let error, conversions = 0;
        try {
          set.call(new other.DOMMatrixReadOnly(), {toString() { conversions++; return ''; }});
        } catch (e) { error = e; }
        assert(error instanceof realm.TypeError && conversions === 0, 'read-only receiver');

        const get = Object.getOwnPropertyDescriptor(other.DOMMatrix.prototype, 'e').get;
        Object.setPrototypeOf(matrix, null);
        const returned = set.call(matrix, 'matrix(1, 0, 0, 1, 4, 6)');
        assert(returned === matrix && get.call(matrix) === 4, 'detached mutable receiver');
        assert(set.call(matrix, '') === matrix && get.call(matrix) === 0, 'reset');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_file_and_exception_receivers_keep_inherited_brands_after_cloning() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const input = other.document.createElement('input');
        input.type = 'file';
        const file = new other.File(['hi'], 'file.txt');
        const quota = new other.QuotaExceededError('limit', {quota: 3, requested: 5});
        for (const [name, property, value] of [
            ['Blob', 'size', file],
            ['File', 'name', other.structuredClone(file)],
            ['FileList', 'length', input.files],
            ['FileReader', 'readyState', new other.FileReader()],
            ['DOMException', 'name', quota],
            ['QuotaExceededError', 'requested', other.structuredClone(quota)],
            ['WebTransportError', 'source', new other.WebTransportError()],
        ]) {
          const get = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, get);
          Object.setPrototypeOf(value, null);
          assert(get.call(value) === expected, name + '.' + property);
        }
        check(realm, file, realm.Blob.prototype.text, true);
        assert(realm.Blob.prototype.slice.call(file, 1).size === 1, 'foreign file slice');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_fetch_and_url_members_accept_only_their_native_receiver() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const xhr = new other.XMLHttpRequest();
        const response = new other.Response('abc', {headers: {x: 'foreign'}});
        const url = new other.URL('https://example.test:8080/?a=one&b=two');
        for (const [name, property, value] of [
            ['Request', 'method', new other.Request(url.href)],
            ['Response', 'status', response],
            ['URL', 'port', url],
            ['URLSearchParams', 'size', url.searchParams],
            ['URLPattern', 'pathname', new other.URLPattern({pathname: '/a'})],
            ['TextEncoder', 'encoding', new other.TextEncoder()],
            ['TextDecoder', 'encoding', new other.TextDecoder()],
            ['XMLHttpRequestEventTarget', 'onload', xhr.upload],
            ['XMLHttpRequest', 'readyState', xhr],
        ]) {
          const get = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, get);
          Object.setPrototypeOf(value, null);
          assert(get.call(value) === expected, name + '.' + property);
        }
        const headers = Object.getOwnPropertyDescriptor(realm.Response.prototype, 'headers').get.call(response);
        const data = new other.FormData();
        data.append('x', 'body');
        for (const [type, instance, expected] of [
            [realm.Headers, headers, 'foreign'], [realm.FormData, data, 'body'],
        ]) {
          check(realm, instance, type.prototype.get);
          Object.setPrototypeOf(instance, null);
          assert(type.prototype.get.call(instance, 'x') === expected, type.name);
        }
        check(realm, response, realm.Response.prototype.text, true);
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn webrtc_declarations_validate_foreign_receivers_before_converting_arguments() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const pc = new other.RTCPeerConnection();
        const channel = pc.createDataChannel('foreign');
        getters(realm, 'RTCPeerConnection', pc, ['signalingState', 'iceGatheringState', 'iceConnectionState',
          'connectionState', 'localDescription', 'currentLocalDescription', 'pendingLocalDescription']);
        for (const name of ['getConfiguration', 'setConfiguration', 'createDataChannel', 'close']) {
          check(realm, pc, realm.RTCPeerConnection.prototype[name]);
        }
        for (const name of ['createOffer', 'setLocalDescription']) {
          check(realm, pc, realm.RTCPeerConnection.prototype[name], true);
        }
        assert(realm.RTCPeerConnection.prototype.createDataChannel.call(pc, 'borrowed').label === 'borrowed', 'foreign peer method');
        getters(realm, 'RTCDataChannel', channel, ['label', 'ordered', 'maxPacketLifeTime', 'maxRetransmits',
          'protocol', 'negotiated', 'id', 'readyState', 'bufferedAmount', 'binaryType']);
        for (const name of ['send', 'close']) check(realm, channel, realm.RTCDataChannel.prototype[name]);
        const candidate = new other.RTCIceCandidate({candidate: 'candidate:1 1 UDP 1 127.0.0.1 9 typ host', sdpMid: '0'});
        getters(realm, 'RTCIceCandidate', candidate, ['candidate', 'sdpMid', 'sdpMLineIndex', 'foundation',
          'component', 'priority', 'address', 'protocol', 'port', 'type', 'tcpType', 'relatedAddress',
          'relatedPort', 'usernameFragment', 'relayProtocol', 'url']);
        check(realm, candidate, realm.RTCIceCandidate.prototype.toJSON);
        assert(realm.RTCIceCandidate.prototype.toJSON.call(candidate).candidate === candidate.candidate, 'foreign ICE method');
        const description = new other.RTCSessionDescription({type: 'offer', sdp: 'foreign'});
        getters(realm, 'RTCSessionDescription', description, ['type', 'sdp']);
        check(realm, description, realm.RTCSessionDescription.prototype.toJSON);
        assert(realm.RTCSessionDescription.prototype.toJSON.call(description).sdp === 'foreign', 'foreign description method');
        realm.RTCPeerConnection.prototype.close.call(pc);
      }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[tokio::test]
async fn navigator_declarations_preserve_receiver_checks_and_promise_identity_across_realms() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://declarative-receivers.test/",
        &loader,
    );
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("declarative_receivers.js")).unwrap();
    vm.eval(r#"(async () => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const nav = other.navigator;
        for (const name of ['getGamepads', 'javaEnabled', 'sendBeacon', 'vibrate', 'getAutoplayPolicy']) {
          check(realm, nav, realm.Navigator.prototype[name]);
        }
        check(realm, nav, realm.Navigator.prototype.getBattery, true);
        getters(realm, 'Navigator', nav, ['cookieEnabled']);
        assert(realm.Navigator.prototype.javaEnabled.call(nav) === false, 'foreign Navigator method');
        const localConnection = realm.navigator.connection;
        const saveData = Object.getOwnPropertyDescriptor(localConnection, 'saveData').get;
        check(realm, nav.connection, saveData);
        assert(saveData.call(nav.connection) === nav.connection.saveData, 'foreign connection getter');
        for (const name of ['addEventListener', 'removeEventListener']) check(realm, nav.connection, localConnection[name]);
        const battery = await nav.getBattery();
        const localBattery = await realm.navigator.getBattery();
        for (const name of ['addEventListener', 'removeEventListener', 'dispatchEvent']) check(realm, battery, localBattery[name]);
        check(realm, nav.permissions, realm.Permissions.prototype.query, true);
        check(realm, nav.userAgentData, realm.NavigatorUAData.prototype.toJSON);
        check(realm, nav.userAgentData, realm.NavigatorUAData.prototype.getHighEntropyValues, true);
        assert(realm.NavigatorUAData.prototype.toJSON.call(nav.userAgentData).platform === nav.userAgentData.platform, 'foreign UAData method');
        for (const name of ['getCurrentPosition', 'watchPosition', 'clearWatch']) check(realm, nav.geolocation, realm.Geolocation.prototype[name]);
        realm.Geolocation.prototype.clearWatch.call(nav.geolocation, 0);
        for (const name of ['decodingInfo', 'encodingInfo']) check(realm, nav.mediaCapabilities, realm.MediaCapabilities.prototype[name], true);
        for (const name of ['read', 'readText', 'write', 'writeText']) check(realm, nav.clipboard, realm.Clipboard.prototype[name], true);
        check(realm, nav.mediaDevices, realm.MediaDevices.prototype.getUserMedia, true);
        const item = new other.ClipboardItem({'text/plain': new other.Blob(['foreign'])});
        getters(realm, 'ClipboardItem', item, ['types', 'presentationStyle']);
        check(realm, item, realm.ClipboardItem.prototype.getType, true);
        const originalPromise = other.ClipboardItem.prototype.getType.call(item, 'text/plain');
        assert(realm.ClipboardItem.prototype.getType.call(item, 'text/plain') === originalPromise, 'getType preserves stored Promise identity');
        assert(realm.ClipboardItem.supports.call({}, 'text/plain'), 'static method has no receiver guard');
        const bucket = await nav.storageBuckets.open('receiver-bucket');
        getters(realm, 'StorageBucket', bucket, ['name', 'caches']);
        const factoryGetter = Object.getOwnPropertyDescriptor(realm.StorageBucket.prototype, 'indexedDB').get;
        check(realm, bucket, factoryGetter);
        assert(typeof factoryGetter.call(bucket).open === 'function', 'foreign bucket factory getter');
      }
      return 'ok';
    })().then(result => {globalThis.receiverSetup = result;}, error => {globalThis.receiverSetup = String(error);})"#).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(typeof receiverSetup !== 'undefined')",
        "true",
        "receiver setup should settle through storage tasks",
    )
    .await;
    assert_eq!(vm.eval("receiverSetup").unwrap(), "ok");
    finish_receiver_checks(&mut vm);
}

#[test]
fn canvas_declarations_check_setters_before_conversion_and_keep_foreign_backing_state() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(async () => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const canvas = new other.OffscreenCanvas(2, 3);
        getters(realm, 'OffscreenCanvas', canvas, ['width', 'height']);
        for (const name of ['width', 'height']) {
          const setter = Object.getOwnPropertyDescriptor(realm.OffscreenCanvas.prototype, name).set;
          check(realm, canvas, setter);
          setter.call(canvas, 4);
          assert(canvas[name] === 4, 'foreign canvas setter updates receiver');
        }
        for (const name of ['getContext', 'transferToImageBitmap']) check(realm, canvas, realm.OffscreenCanvas.prototype[name]);
        check(realm, canvas, realm.OffscreenCanvas.prototype.convertToBlob, true);
        assert(realm.OffscreenCanvas.prototype.getContext.call(canvas, '2d') === canvas.getContext('2d'), 'foreign canvas context identity');
        const bitmap = await other.createImageBitmap(canvas);
        getters(realm, 'ImageBitmap', bitmap, ['width', 'height']);
        check(realm, bitmap, realm.ImageBitmap.prototype.close);
        realm.ImageBitmap.prototype.close.call(bitmap);
        assert(bitmap.width === 0 && bitmap.height === 0, 'foreign bitmap close updates receiver');
        const data = new other.ImageData(2, 3);
        getters(realm, 'ImageData', data, ['width', 'height', 'colorSpace', 'pixelFormat', 'data']);
        let error;
        const invalidSource = realm.createImageBitmap(new Proxy(canvas, {}));
        assert(Object.getPrototypeOf(invalidSource) === realm.Promise.prototype, 'image source rejection Promise realm');
        try {await invalidSource;} catch (caught) {error = caught;}
        assert(Object.getPrototypeOf(error) === realm.TypeError.prototype, 'image source parameter keeps native interface check');
      }
      return 'ok';
    })().then(result => {globalThis.receiverSetup = result;}, error => {globalThis.receiverSetup = String(error);})"#).unwrap();
    assert_eq!(vm.eval("receiverSetup").unwrap(), "ok");
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_event_getters_work_on_constructed_and_dispatched_wrappers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const target = new other.EventTarget();
        const legacy = other.document.createEvent('Event');
        legacy.initEvent('legacy', false, true);
        const stop = realm.Event.prototype.stopImmediatePropagation;
        check(realm, legacy, stop);
        for (const [name, property, event] of [
            ['Event', 'type', legacy],
            ['Event', 'type', new other.MouseEvent('inherited')],
            ['CloseEvent', 'code', new other.CloseEvent('closed', {code: 1000})],
            ['ErrorEvent', 'message', new other.ErrorEvent('problem', {message: 'error'})],
            ['MessageEvent', 'data', new other.MessageEvent('message', {data: 'payload'})],
            ['ProgressEvent', 'loaded', new other.ProgressEvent('progress', {loaded: 7})],
        ]) {
          const kind = event.type;
          const read = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = event[property];
          check(realm, event, read);
          const called = [];
          target.addEventListener(kind, e => {
            called.push(read.call(e));
            if (called.length === 2) stop.call(e);
          });
          target.dispatchEvent(event);
          target.addEventListener(kind, () => called.push('extra'));
          Object.setPrototypeOf(event, null);
          target.dispatchEvent(event);
          assert(called.length === 2 && called.every(value => value === expected), name + '.' + property);
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_page_timing_navigation_and_browser_bars_accept_foreign_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const perf = other.performance;
        getters(realm, 'PerformanceTiming', perf.timing, ['navigationStart', 'domComplete']);
        getters(realm, 'PerformanceNavigation', perf.navigation, ['type', 'redirectCount']);
        getters(realm, 'BarProp', other.menubar, ['visible']);
        getters(realm, 'Navigation', other.navigation, ['canGoBack', 'canGoForward']);
        const entry = perf.getEntriesByType('navigation')[0];
        getters(realm, 'PerformanceNavigationTiming', entry, ['domComplete', 'type']);
        const read = Object.getOwnPropertyDescriptor(realm.PerformanceNavigationTiming.prototype, 'type').get;
        const expected = entry.type;
        Object.setPrototypeOf(entry, null);
        assert(read.call(entry) === expected, 'navigation type');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_dom_observers_and_records_check_real_receivers_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const node = other.document.createElement('div');
        const observer = new other.MutationObserver(() => {});
        const observe = realm.MutationObserver.prototype.observe;
        const take = realm.MutationObserver.prototype.takeRecords;
        check(realm, observer, observe);
        check(realm, observer, take);
        observe.call(observer, node, {attributes: true});
        node.setAttribute('title', 'changed');
        Object.setPrototypeOf(observer, null);
        const [record] = take.call(observer);
        getters(realm, 'MutationRecord', record, ['target', 'type', 'attributeName']);
        assert(record.target === node && record.attributeName === 'title', 'observed attribute');
        realm.MutationObserver.prototype.disconnect.call(observer);
        const intersection = new other.IntersectionObserver(() => {});
        getters(realm, 'IntersectionObserver', intersection, ['root', 'rootMargin']);
        for (const [type, object] of [
          ['IntersectionObserver', intersection], ['ResizeObserver', new other.ResizeObserver(() => {})],
        ]) {
          const disconnect = realm[type].prototype.disconnect;
          check(realm, object, realm[type].prototype.observe);
          check(realm, object, disconnect);
          Object.setPrototypeOf(object, null);
          disconnect.call(object);
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_performance_entries_and_observers_use_their_creation_templates() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const clock = other.performance;
        const mark = clock.mark('example', {detail: 17});
        const measure = clock.measure('span', {start: 'example', detail: 12});
        for (const [name, property, value] of [
            ['Performance', 'timeOrigin', clock],
            ['PerformanceEntry', 'name', mark],
            ['PerformanceEntry', 'entryType', measure],
            ['PerformanceMark', 'detail', mark],
            ['PerformanceMeasure', 'detail', measure],
        ]) {
          const getter = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, getter);
          const proto = Object.getPrototypeOf(value);
          try {
            Object.setPrototypeOf(value, null);
            assert(getter.call(value) === expected, name + '.' + property);
          } finally {
            Object.setPrototypeOf(value, proto);
          }
        }
        for (const name of ['PerformanceObserver', 'ReportingObserver']) {
          const observer = new other[name](() => {});
          const disconnect = realm[name].prototype.disconnect;
          check(realm, observer, disconnect);
          Object.setPrototypeOf(observer, null);
          assert(disconnect.call(observer) === undefined, name);
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn shared_value_and_event_declarations_keep_native_brands_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const channel = new other.BroadcastChannel('receiver-check');
        getters(realm, 'BroadcastChannel', channel, ['name', 'onmessage', 'onmessageerror']);
        for (const name of ['postMessage', 'close']) check(realm, channel, realm.BroadcastChannel.prototype[name]);
        const localChannel = new realm.BroadcastChannel('receiver-check');
        for (const name of ['addEventListener', 'removeEventListener', 'dispatchEvent']) check(realm, channel, localChannel[name]);
        for (const name of ['onmessage', 'onmessageerror']) {
          const setter = Object.getOwnPropertyDescriptor(realm.BroadcastChannel.prototype, name).set;
          check(realm, channel, setter);
          const handler = () => {};
          setter.call(channel, handler);
          assert(channel[name] === handler, 'foreign channel handler identity');
        }
        let events = 0;
        const listener = () => events++;
        localChannel.addEventListener.call(channel, 'probe', listener);
        localChannel.dispatchEvent.call(channel, new other.Event('probe'));
        localChannel.removeEventListener.call(channel, 'probe', listener);
        assert(events === 1, 'foreign channel listener state');
        channel.close(); localChannel.close();
        const notification = new other.Notification('foreign');
        getters(realm, 'Notification', notification, ['title', 'data', 'tag', 'dir', 'lang', 'body', 'icon',
          'image', 'badge', 'vibrate', 'timestamp', 'renotify', 'silent', 'requireInteraction', 'actions']);
        getters(realm, 'Notification', notification, ['onclick', 'onerror', 'onshow', 'onclose']);
        for (const name of ['onclick', 'onerror', 'onshow', 'onclose']) {
          const setter = Object.getOwnPropertyDescriptor(realm.Notification.prototype, name).set;
          check(realm, notification, setter);
          const handler = () => {};
          setter.call(notification, handler);
          assert(notification[name] === handler, 'foreign notification handler identity');
        }
        const localNotification = new realm.Notification('local');
        for (const name of ['addEventListener', 'removeEventListener', 'dispatchEvent', 'close']) check(realm, notification, localNotification[name]);
        const encoder = new other.TextEncoder();
        const decoder = new other.TextDecoder();
        getters(realm, 'TextEncoder', encoder, ['encoding']);
        getters(realm, 'TextDecoder', decoder, ['encoding', 'fatal', 'ignoreBOM']);
        for (const name of ['encode', 'encodeInto']) check(realm, encoder, realm.TextEncoder.prototype[name]);
        check(realm, decoder, realm.TextDecoder.prototype.decode);
        const encoded = realm.TextEncoder.prototype.encode.call(encoder, 'foreign');
        assert(realm.TextDecoder.prototype.decode.call(decoder, encoded) === 'foreign', 'foreign codec backing state');
        const point = new other.DOMPoint(1, 2, 3, 4);
        getters(realm, 'DOMPoint', point, ['x', 'y', 'z', 'w']);
        for (const name of ['x', 'y', 'z', 'w']) check(realm, point, Object.getOwnPropertyDescriptor(realm.DOMPoint.prototype, name).set);
        check(realm, point, realm.DOMPoint.prototype.toJSON);
        const setter = Object.getOwnPropertyDescriptor(realm.DOMPoint.prototype, 'x').set;
        Object.setPrototypeOf(point, null);
        setter.call(point, 9);
        assert(realm.DOMPoint.prototype.toJSON.call(point).x === 9, 'native brand survives prototype mutation');
        class Encoder extends other.TextEncoder {}
        assert(realm.TextEncoder.prototype.encode.call(new Encoder(), 'subclass').length === 8, 'native subclass receiver');
        const keyword = new other.CSSKeywordValue('auto');
        check(realm, keyword, realm.CSSStyleValue.prototype.toString);
        assert(realm.CSSStyleValue.prototype.toString.call(keyword) === 'auto', 'foreign Typed OM value');
      }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_geometry_and_text_getters_accept_real_objects_after_prototype_removal() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const canvas = other.document.createElement('canvas');
        const context = canvas.getContext('2d');
        for (const [name, property, value] of [
            ['TextMetrics', 'width', context.measureText('width')],
            ['CSSUnitValue', 'value', other.CSS.px(4)],
            ['CSSKeywordValue', 'value', new other.CSSKeywordValue('auto')],
            ['CSSColor', 'colorSpace', new other.CSSColor('srgb', [1, 0, 0])],
            ['DOMRect', 'x', new other.DOMRect(4, 3, 2, 1)],
            ['DOMRectReadOnly', 'right', other.structuredClone(new other.DOMRect(2, 3, 4, 5))],
            ['DOMQuad', 'p1', new other.DOMQuad()],
            ['DOMMatrix', 'm11', new other.DOMMatrix()],
            ['DOMMatrixReadOnly', 'is2D', new other.DOMMatrix()],
        ]) {
          const get = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, get);
          Object.setPrototypeOf(value, null);
          assert(get.call(value) === expected, name + '.' + property);
        }
        const px = other.CSS.px(12);
        const equals = realm.CSSNumericValue.prototype.equals;
        check(realm, px, equals);
        Object.setPrototypeOf(px, null);
        assert(equals.call(px, realm.CSS.px(12)), 'foreign numeric value');
        assert(realm.CSSStyleValue.prototype.toString.call(px) === '12px', 'foreign style value');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_node_signatures_accept_detached_controls_and_check_before_conversion() {
    let mut vm = new_storage_html_test_vm("https://node-signature.test/");
    let result = vm
        .eval(
            r#"(() => {
        const other = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const parsed = new other.DOMParser().parseFromString('<body><input>', 'text/html');
        const inert = other.document.implementation.createHTMLDocument('');
        const value = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
        const control = parsed.querySelector('input');
        for (const input of [control, inert.createElement('input'), inert.importNode(control),
                            control.cloneNode(), document.createElement('input')]) {
            value.set.call(input, 'ok');
            if (value.get.call(input) !== 'ok') return 'read';
            document.adoptNode(input);
            Object.setPrototypeOf(input, null);
            if (value.get.call(input) !== 'ok') return 'adopted';
        }
        let effects = 0;
        const proxy = new Proxy(control, {get(){ effects++; }});
        for (const target of [proxy, Object.create(control), inert.createElement('textarea')]) {
            let error;
            try { value.set.call(target, {toString(){ effects++; return 'changed'; }}); }
            catch (e) { error = e; }
            if (!(error instanceof TypeError) || effects) return 'receiver';
        }
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn window_streams_use_native_receivers_and_preserve_promise_getters() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        let rc, tc, wc, bytes;
        const readable = new other.ReadableStream({start(c) { rc = c; }});
        const writable = new other.WritableStream({start(c) { wc = c; }});
        const transform = new other.TransformStream({start(c) { tc = c; }});
        const byob = new other.ReadableStream({type: 'bytes', start(c) { bytes = c; }});
        const reader = readable.getReader(), writer = writable.getWriter();
        const byteReader = byob.getReader({mode: 'byob'});
        const pending = byteReader.read(new other.Uint8Array(4));
        const request = bytes.byobRequest;
        const respond = realm.ReadableStreamBYOBRequest.prototype.respond;
        check(realm, request, respond);
        check(realm, byteReader, realm.ReadableStreamBYOBReader.prototype.read, true);
        for (const [name, property, value] of [
            ['ReadableStream', 'locked', readable],
            ['WritableStream', 'locked', writable],
            ['TransformStream', 'readable', transform],
            ['ReadableStreamDefaultController', 'desiredSize', rc],
            ['ReadableByteStreamController', 'desiredSize', bytes],
            ['ReadableStreamBYOBRequest', 'view', request],
            ['WritableStreamDefaultController', 'signal', wc],
            ['TransformStreamDefaultController', 'desiredSize', tc],
            ['ByteLengthQueuingStrategy', 'highWaterMark', new other.ByteLengthQueuingStrategy({highWaterMark: 3})],
            ['CountQueuingStrategy', 'highWaterMark', new other.CountQueuingStrategy({highWaterMark: 5})],
            ['CompressionStream', 'writable', new other.CompressionStream('gzip')],
            ['DecompressionStream', 'readable', new other.DecompressionStream('gzip')],
            ['ReadableStreamDefaultReader', 'closed', reader],
            ['ReadableStreamBYOBReader', 'closed', byteReader],
            ['WritableStreamDefaultWriter', 'closed', writer],
        ]) {
          const getter = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, getter, property === 'closed');
          Object.setPrototypeOf(value, null);
          assert(getter.call(value) === expected, name + '.' + property);
        }
        respond.call(request, 1);
        assert(pending instanceof other.Promise, 'BYOB read realm');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}
