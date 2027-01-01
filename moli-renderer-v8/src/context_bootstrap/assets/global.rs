use super::super::{
    exposed_interfaces::{
        ExposedInterfaceTemplateRegistry, TemplateBuildProfile, install_window_exposed_interfaces,
    },
    specs::constructor_specs,
    window_events::install_window_event_handler_templates,
    window_template::install_window_own_template_bindings,
};
use anyhow::{Result, anyhow};

pub(crate) struct ContextBootstrapAssets {
    global_template: v8::Global<v8::ObjectTemplate>,
    cross_origin_window_global_template: v8::Global<v8::ObjectTemplate>,
}

impl ContextBootstrapAssets {
    pub(crate) fn build(scope: &mut v8::PinScope<'_, '_, ()>) -> Result<Self> {
        let timing_enabled = moli_trace::cdp_nav_timing_enabled();
        let total_start = timing_enabled.then(std::time::Instant::now);

        let specs_start = timing_enabled.then(std::time::Instant::now);
        let constructor_specs = constructor_specs();
        if let Some(specs_start) = specs_start {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                stage = "constructor_specs_count",
                elapsed_ms = specs_start.elapsed().as_secs_f64() * 1000.0,
                count = constructor_specs.len(),
                "constructor_specs() returned"
            );
        }

        let registry = ExposedInterfaceTemplateRegistry::install(
            scope,
            constructor_specs,
            TemplateBuildProfile::Window,
        )?;

        moli_webapi_declare::enable_web_api_signatures_for(scope, window_signature_owner);

        let global_template_start = timing_enabled.then(std::time::Instant::now);
        let window_id = registry
            .id_by_name("Window")
            .ok_or_else(|| anyhow!("missing constructor template metadata `Window`"))?;
        let window_template = registry.get_or_build_template(scope, window_id)?;
        // WindowProxy's [[SetPrototypeOf]] only succeeds when the requested
        // prototype is already its current prototype. Set the invariant on
        // Window's instance template before deriving the same- and
        // cross-origin global templates so it remains attached to V8's global
        // proxy rather than only to the inner global object.
        window_template
            .instance_template(scope)
            .set_immutable_proto();
        // A cross-origin WindowProxy shell must retain Window's V8 wrapper
        // identity so that detaching and reusing it for the committed child
        // realm discards the facade's temporary own properties. It must not,
        // however, inherit the same-origin [Global] members installed below:
        // non-configurable Window.location would collide with the restricted
        // cross-origin Location surface before the child realm exists.
        let cross_origin_window_global_template =
            v8::ObjectTemplate::new_from_template(scope, window_template);
        // V8's global proxy uses a separate ObjectTemplate and does not
        // inherit the field count of Window's ordinary instance template.
        assert!(cross_origin_window_global_template.set_internal_field_count(1));
        crate::native_bridge::install_child_window_proxy_access_check_handlers(
            cross_origin_window_global_template,
        );
        let global_template = v8::ObjectTemplate::new_from_template(scope, window_template);
        assert!(global_template.set_internal_field_count(1));
        crate::native_bridge::install_child_window_proxy_access_check_handlers(global_template);
        install_window_own_template_bindings(scope, global_template);
        // Only full same-origin globals use these callbacks. Lightweight
        // Window wrappers manage their own event handlers.
        install_window_event_handler_templates(scope, global_template);

        install_window_exposed_interfaces(scope, global_template, &registry);
        if timing_enabled {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                stage = "define_global_template",
                elapsed_ms = global_template_start.unwrap().elapsed().as_secs_f64() * 1000.0,
                "Define global template with lazy constructor metadata"
            );
            tracing::info!(
                target: "moli_cdp_nav_timing",
                stage = "context_bootstrap_assets_build_total",
                elapsed_ms = total_start.unwrap().elapsed().as_secs_f64() * 1000.0,
                "ContextBootstrapAssets::build total"
            );
        }

        Ok(Self {
            global_template: v8::Global::new(scope, global_template),
            cross_origin_window_global_template: v8::Global::new(
                scope,
                cross_origin_window_global_template,
            ),
        })
    }

    pub(crate) fn global_template<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_, ()>,
    ) -> v8::Local<'s, v8::ObjectTemplate> {
        v8::Local::new(scope, &self.global_template)
    }

    pub(crate) fn cross_origin_window_global_template<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_, ()>,
    ) -> v8::Local<'s, v8::ObjectTemplate> {
        v8::Local::new(scope, &self.cross_origin_window_global_template)
    }
}

// A signed node interface must cover live nodes, detached nodes, clones
// and any private named or indexed templates used by its descendants.
fn window_node_signature_owner(owner: moli_webapi_declare::WebApiInterfaceDescriptor) -> bool {
    use crate::web_api_interfaces as api;
    matches!(
        owner.name(),
        api::HTMLAnchorElement::NAME
            | api::HTMLAreaElement::NAME
            | api::HTMLBRElement::NAME
            | api::HTMLBaseElement::NAME
            | api::HTMLBodyElement::NAME
            | api::HTMLButtonElement::NAME
            | api::HTMLCanvasElement::NAME
            | api::HTMLDListElement::NAME
            | api::HTMLDataElement::NAME
            | api::HTMLDataListElement::NAME
            | api::HTMLDetailsElement::NAME
            | api::HTMLDialogElement::NAME
            | api::HTMLDirectoryElement::NAME
            | api::HTMLDivElement::NAME
            | api::HTMLElement::NAME
            | api::HTMLEmbedElement::NAME
            | api::HTMLFieldSetElement::NAME
            | api::HTMLFontElement::NAME
            | api::HTMLFormElement::NAME
            | api::HTMLFrameElement::NAME
            | api::HTMLFrameSetElement::NAME
            | api::HTMLHRElement::NAME
            | api::HTMLHeadingElement::NAME
            | api::HTMLHtmlElement::NAME
            | api::HTMLIFrameElement::NAME
            | api::HTMLImageElement::NAME
            | api::HTMLInputElement::NAME
            | api::HTMLLIElement::NAME
            | api::HTMLLabelElement::NAME
            | api::HTMLLegendElement::NAME
            | api::HTMLLinkElement::NAME
            | api::HTMLMapElement::NAME
            | api::HTMLMarqueeElement::NAME
            | api::HTMLMediaElement::NAME
            | api::HTMLMenuElement::NAME
            | api::HTMLMetaElement::NAME
            | api::HTMLMeterElement::NAME
            | api::HTMLModElement::NAME
            | api::HTMLOListElement::NAME
            | api::HTMLObjectElement::NAME
            | api::HTMLOptGroupElement::NAME
            | api::HTMLOptionElement::NAME
            | api::HTMLOutputElement::NAME
            | api::HTMLParagraphElement::NAME
            | api::HTMLParamElement::NAME
            | api::HTMLPreElement::NAME
            | api::HTMLProgressElement::NAME
            | api::HTMLQuoteElement::NAME
            | api::HTMLScriptElement::NAME
            | api::HTMLSelectElement::NAME
            | api::HTMLSlotElement::NAME
            | api::HTMLSourceElement::NAME
            | api::HTMLStyleElement::NAME
            | api::HTMLTableCaptionElement::NAME
            | api::HTMLTableCellElement::NAME
            | api::HTMLTableColElement::NAME
            | api::HTMLTableElement::NAME
            | api::HTMLTableRowElement::NAME
            | api::HTMLTableSectionElement::NAME
            | api::HTMLTemplateElement::NAME
            | api::HTMLTextAreaElement::NAME
            | api::HTMLTimeElement::NAME
            | api::HTMLTitleElement::NAME
            | api::HTMLTrackElement::NAME
            | api::HTMLUListElement::NAME
            | api::MathMLAnchorElement::NAME
            | api::MathMLElement::NAME
            | api::ProcessingInstruction::NAME
            | api::SVGAElement::NAME
            | api::HTMLVideoElement::NAME
            | api::SVGElement::NAME
            | api::SVGScriptElement::NAME
            | api::SVGStyleElement::NAME
    )
}

// V8 checks the receiver before entering the callback. Only opt in when
// every Window realm creates the owner and its subtypes from the same
// template hierarchy. A generic shell cannot pass that check.
fn window_signature_owner(owner: moli_webapi_declare::WebApiInterfaceDescriptor) -> bool {
    if window_node_signature_owner(owner) {
        return true;
    }

    use crate::web_api_interfaces as api;
    // These iterators each allocate from a dedicated hidden template.
    if matches!(
        owner.name(),
        api::CSSFontFeatureValuesMapIterator::NAME
            | api::CustomStateSet::NAME
            | api::ViewTransitionTypeSet::NAME
            | api::CustomStateSetIterator::NAME
            | api::EventCountsIterator::NAME
            | api::FontFaceSetIterator::NAME
            | api::FormDataIterator::NAME
            | api::GPUSupportedFeaturesIterator::NAME
            | api::HeadersIterator::NAME
            | api::HighlightIterator::NAME
            | api::HighlightRegistryIterator::NAME
            | api::StylePropertyMapReadOnlyIterator::NAME
            | api::URLSearchParamsIterator::NAME
            | api::ViewTransitionTypeSetIterator::NAME
            | api::WGSLLanguageFeaturesIterator::NAME
    ) {
        return true;
    }

    matches!(
        owner.name(),
        api::AnimationTimeline::NAME
            | api::AbortController::NAME
            | api::AbortSignal::NAME
            | api::AudioData::NAME
            | api::AnalyserNode::NAME
            | api::AudioBuffer::NAME
            | api::AudioBufferSourceNode::NAME
            | api::AudioContext::NAME
            | api::AudioDestinationNode::NAME
            | api::AudioNode::NAME
            | api::AudioParam::NAME
            | api::BaseAudioContext::NAME
            | api::BiquadFilterNode::NAME
            | api::CanvasCaptureMediaStreamTrack::NAME
            | api::ConstantSourceNode::NAME
            | api::ConvolverNode::NAME
            | api::DelayNode::NAME
            | api::GainNode::NAME
            | api::IIRFilterNode::NAME
            | api::MediaDevices::NAME
            | api::MediaElementAudioSourceNode::NAME
            | api::MediaError::NAME
            | api::MediaSession::NAME
            | api::MediaStream::NAME
            | api::MediaStreamTrack::NAME
            | api::OfflineAudioContext::NAME
            | api::OscillatorNode::NAME
            | api::OverconstrainedError::NAME
            | api::PannerNode::NAME
            | api::PictureInPictureWindow::NAME
            | api::RTCDataChannel::NAME
            | api::RTCError::NAME
            | api::RTCIceCandidate::NAME
            | api::RTCPeerConnection::NAME
            | api::RTCSessionDescription::NAME
            | api::SpeechSynthesis::NAME
            | api::SpeechSynthesisUtterance::NAME
            | api::StereoPannerNode::NAME
            | api::TextTrack::NAME
            | api::TextTrackCue::NAME
            | api::TextTrackCueList::NAME
            | api::TextTrackList::NAME
            | api::TimeRanges::NAME
            | api::VTTCue::NAME
            | api::VideoPlaybackQuality::NAME
            | api::WaveShaperNode::NAME
            | api::AudioWorkletNode::NAME
            | api::BatteryManager::NAME
            | api::Blob::NAME
            | api::ByteLengthQueuingStrategy::NAME
            | api::BroadcastChannel::NAME
            | api::CSSColor::NAME
            | api::AbstractRange::NAME
            | api::Animation::NAME
            | api::CSSAnimation::NAME
            | api::CSSTransition::NAME
            | api::CaretPosition::NAME
            | api::KeyframeEffect::NAME
            | api::Range::NAME
            | api::ViewTransition::NAME
            | api::XPathResult::NAME
            | api::CSSHSL::NAME
            | api::CSSHWB::NAME
            | api::CSSKeywordValue::NAME
            | api::CSSLCH::NAME
            | api::CSSLab::NAME
            | api::CSSMathClamp::NAME
            | api::CSSMathInvert::NAME
            | api::CSSMathMax::NAME
            | api::CSSMathMin::NAME
            | api::CSSMathNegate::NAME
            | api::CSSMathProduct::NAME
            | api::CSSMathSum::NAME
            | api::CSSMathValue::NAME
            | api::CSSMatrixComponent::NAME
            | api::CSSNumericValue::NAME
            | api::CSSNumericArray::NAME
            | api::CSSOKLCH::NAME
            | api::CSSOKLab::NAME
            | api::CSSConditionRule::NAME
            | api::CSSContainerRule::NAME
            | api::CSSCounterStyleRule::NAME
            | api::CSSCustomMediaRule::NAME
            | api::CSSFontFaceRule::NAME
            | api::CSSFontPaletteValuesRule::NAME
            | api::CSSGroupingRule::NAME
            | api::CSSImportRule::NAME
            | api::CSSKeyframesRule::NAME
            | api::CSSLayerBlockRule::NAME
            | api::CSSLayerStatementRule::NAME
            | api::CSSMediaRule::NAME
            | api::CSSNamespaceRule::NAME
            | api::CSSPageRule::NAME
            | api::CSSRule::NAME
            | api::CSSScopeRule::NAME
            | api::CSSSupportsRule::NAME
            | api::CSSFontFaceDescriptors::NAME
            | api::CSSPageDescriptors::NAME
            | api::CSSFontFeatureValuesRule::NAME
            | api::CSSKeyframeRule::NAME
            | api::CSSMarginRule::NAME
            | api::CSSNestedDeclarations::NAME
            | api::CSSPropertyRule::NAME
            | api::CSSStyleRule::NAME
            | api::CSSStyleSheet::NAME
            | api::MediaQueryList::NAME
            | api::StyleSheet::NAME
            | api::StyleSheetList::NAME
            | api::CSSStyleDeclaration::NAME
            | api::CSSStyleProperties::NAME
            | api::StylePropertyMapReadOnly::NAME
            | api::CSSPerspective::NAME
            | api::CSSRGB::NAME
            | api::CSSRotate::NAME
            | api::CSSRuleList::NAME
            | api::MediaList::NAME
            | api::CSSScale::NAME
            | api::CSSSkew::NAME
            | api::CSSSkewX::NAME
            | api::CSSSkewY::NAME
            | api::CSSStyleValue::NAME
            | api::CSSTransformComponent::NAME
            | api::CSSTransformValue::NAME
            | api::CSSTranslate::NAME
            | api::CSSUnitValue::NAME
            | api::CSSUnparsedValue::NAME
            | api::CSSVariableReferenceValue::NAME
            | api::CSSFontFeatureValuesMap::NAME
            | api::CanvasGradient::NAME
            | api::CanvasPattern::NAME
            | api::CanvasRenderingContext2D::NAME
            | api::ChapterInformation::NAME
            | api::CloseWatcher::NAME
            | api::CompressionStream::NAME
            | api::CountQueuingStrategy::NAME
            | api::CrashReportContext::NAME
            | api::Crypto::NAME
            | api::CryptoKey::NAME
            | api::CustomElementRegistry::NAME
            | api::CustomEvent::NAME
            | api::DataTransferItemList::NAME
            | api::DOMException::NAME
            | api::DOMImplementation::NAME
            | api::DOMMatrix::NAME
            | api::DOMMatrixReadOnly::NAME
            | api::Attr::NAME
            | api::CharacterData::NAME
            | api::DocumentFragment::NAME
            | api::DocumentType::NAME
            | api::Text::NAME
            | api::DOMParser::NAME
            | api::DOMPoint::NAME
            | api::DOMPointReadOnly::NAME
            | api::DOMStringList::NAME
            | api::DOMTokenList::NAME
            | api::DOMQuad::NAME
            | api::DOMRect::NAME
            | api::DOMRectList::NAME
            | api::DOMRectReadOnly::NAME
            | api::Document::NAME
            | api::SharedWorker::NAME
            | api::ShadowRoot::NAME
            | api::DecompressionStream::NAME
            | api::DeviceMotionEventAcceleration::NAME
            | api::DeviceMotionEventRotationRate::NAME
            | api::DynamicsCompressorNode::NAME
            | api::Element::NAME
            | api::ElementInternals::NAME
            | api::EncodedAudioChunk::NAME
            | api::EncodedVideoChunk::NAME
            | api::Event::NAME
            | api::AnimationEvent::NAME
            | api::AnimationPlaybackEvent::NAME
            | api::AudioProcessingEvent::NAME
            | api::BeforeUnloadEvent::NAME
            | api::BlobEvent::NAME
            | api::ClipboardChangeEvent::NAME
            | api::ClipboardEvent::NAME
            | api::ClipboardItem::NAME
            | api::CommandEvent::NAME
            | api::CompositionEvent::NAME
            | api::ContentVisibilityAutoStateChangeEvent::NAME
            | api::DataTransfer::NAME
            | api::DataTransferItem::NAME
            | api::DeviceMotionEvent::NAME
            | api::DeviceOrientationEvent::NAME
            | api::DragEvent::NAME
            | api::FocusEvent::NAME
            | api::FormDataEvent::NAME
            | api::GamepadEvent::NAME
            | api::HashChangeEvent::NAME
            | api::InputEvent::NAME
            | api::InterestEvent::NAME
            | api::KeyboardEvent::NAME
            | api::MIDIConnectionEvent::NAME
            | api::MIDIMessageEvent::NAME
            | api::MediaQueryListEvent::NAME
            | api::MediaStreamTrackEvent::NAME
            | api::MouseEvent::NAME
            | api::OfflineAudioCompletionEvent::NAME
            | api::PageRevealEvent::NAME
            | api::PageSwapEvent::NAME
            | api::PageTransitionEvent::NAME
            | api::PaymentMethodChangeEvent::NAME
            | api::PaymentRequestUpdateEvent::NAME
            | api::PictureInPictureEvent::NAME
            | api::PointerEvent::NAME
            | api::PopStateEvent::NAME
            | api::RTCDataChannelEvent::NAME
            | api::RTCErrorEvent::NAME
            | api::RTCPeerConnectionIceErrorEvent::NAME
            | api::RTCPeerConnectionIceEvent::NAME
            | api::SpeechSynthesisErrorEvent::NAME
            | api::SpeechSynthesisEvent::NAME
            | api::StorageEvent::NAME
            | api::SubmitEvent::NAME
            | api::TextEvent::NAME
            | api::ToggleEvent::NAME
            | api::ToolActivatedEvent::NAME
            | api::ToolCancelEvent::NAME
            | api::TouchEvent::NAME
            | api::TrackEvent::NAME
            | api::TransitionEvent::NAME
            | api::UIEvent::NAME
            | api::WheelEvent::NAME
            | api::CloseEvent::NAME
            | api::ErrorEvent::NAME
            | api::File::NAME
            | api::FileList::NAME
            | api::FileReader::NAME
            | api::MessageEvent::NAME
            | api::ProgressEvent::NAME
            | api::EventCounts::NAME
            | api::EventSource::NAME
            | api::EventTarget::NAME
            | api::External::NAME
            | api::FileSystem::NAME
            | api::FileSystemDirectoryEntry::NAME
            | api::FileSystemDirectoryHandle::NAME
            | api::FileSystemDirectoryReader::NAME
            | api::FileSystemEntry::NAME
            | api::FileSystemFileEntry::NAME
            | api::FileSystemHandle::NAME
            | api::FileSystemWritableFileStream::NAME
            | api::FontFace::NAME
            | api::FontFaceSet::NAME
            | api::FontFaceSetLoadEvent::NAME
            | api::FormData::NAME
            | api::Headers::NAME
            | api::QuotaExceededError::NAME
            | api::Request::NAME
            | api::Response::NAME
            | api::Geolocation::NAME
            | api::GeolocationCoordinates::NAME
            | api::GeolocationPosition::NAME
            | api::GeolocationPositionError::NAME
            | api::History::NAME
            | api::IDBCursor::NAME
            | api::IDBCursorWithValue::NAME
            | api::IDBDatabase::NAME
            | api::IDBFactory::NAME
            | api::IDBIndex::NAME
            | api::IDBKeyRange::NAME
            | api::IDBObjectStore::NAME
            | api::IDBOpenDBRequest::NAME
            | api::IDBRecord::NAME
            | api::IDBRequest::NAME
            | api::IDBTransaction::NAME
            | api::IDBVersionChangeEvent::NAME
            | api::IdleDetector::NAME
            | api::ImageCapture::NAME
            | api::ImageBitmap::NAME
            | api::ImageData::NAME
            | api::MediaMetadata::NAME
            | api::MediaSource::NAME
            | api::ModelContext::NAME
            | api::MessageChannel::NAME
            | api::MessagePort::NAME
            | api::MimeTypeArray::NAME
            | api::NavigateEvent::NAME
            | api::NavigationDestination::NAME
            | api::NavigationHistoryEntry::NAME
            | api::Navigator::NAME
            | api::NavigatorUAData::NAME
            | api::NetworkInformation::NAME
            | api::Notification::NAME
            | api::OffscreenCanvas::NAME
            | api::OffscreenCanvasRenderingContext2D::NAME
            | api::OpaqueRange::NAME
            | api::NodeIterator::NAME
            | api::TreeWalker::NAME
            | api::Path2D::NAME
            | api::PaymentRequest::NAME
            | api::PermissionStatus::NAME
            | api::AudioListener::NAME
            | api::AudioScheduledSourceNode::NAME
            | api::BarProp::NAME
            | api::IdleDeadline::NAME
            | api::IntersectionObserver::NAME
            | api::IntersectionObserverEntry::NAME
            | api::MutationObserver::NAME
            | api::MutationRecord::NAME
            | api::NamedNodeMap::NAME
            | api::HTMLAllCollection::NAME
            | api::HTMLCollection::NAME
            | api::HTMLFormControlsCollection::NAME
            | api::HTMLOptionsCollection::NAME
            | api::NodeList::NAME
            | api::RadioNodeList::NAME
            | api::Navigation::NAME
            | api::Performance::NAME
            | api::PerformanceEntry::NAME
            | api::PerformanceMark::NAME
            | api::PerformanceMeasure::NAME
            | api::PerformanceNavigation::NAME
            | api::PerformanceNavigationTiming::NAME
            | api::PerformanceObserver::NAME
            | api::PerformanceObserverEntryList::NAME
            | api::PerformanceResourceTiming::NAME
            | api::PerformanceTiming::NAME
            | api::ResizeObserver::NAME
            | api::ResizeObserverEntry::NAME
            | api::ResizeObserverSize::NAME
            | api::PermissionsPolicyViolationReportBody::NAME
            | api::Plugin::NAME
            | api::PluginArray::NAME
            | api::CSPViolationReportBody::NAME
            | api::ReportBody::NAME
            | api::ReportingObserver::NAME
            | api::ReadableByteStreamController::NAME
            | api::ReadableStream::NAME
            | api::ReadableStreamBYOBReader::NAME
            | api::Node::NAME
            | api::ReadableStreamBYOBRequest::NAME
            | api::ReadableStreamDefaultController::NAME
            | api::ReadableStreamDefaultReader::NAME
            | api::RTCEncodedAudioFrame::NAME
            | api::RTCEncodedVideoFrame::NAME
            | api::SVGAnimatedAngle::NAME
            | api::SVGAngle::NAME
            | api::SVGAnimatedEnumeration::NAME
            | api::SVGAnimatedNumber::NAME
            | api::SVGAnimatedRect::NAME
            | api::SVGAnimatedString::NAME
            | api::SVGAnimationElement::NAME
            | api::SVGCircleElement::NAME
            | api::SVGClipPathElement::NAME
            | api::SVGComponentTransferFunctionElement::NAME
            | api::SVGEllipseElement::NAME
            | api::SVGFEBlendElement::NAME
            | api::SVGFEColorMatrixElement::NAME
            | api::SVGFEComponentTransferElement::NAME
            | api::SVGFECompositeElement::NAME
            | api::SVGFEConvolveMatrixElement::NAME
            | api::SVGFEDiffuseLightingElement::NAME
            | api::SVGFEDisplacementMapElement::NAME
            | api::SVGFEDistantLightElement::NAME
            | api::SVGFEDropShadowElement::NAME
            | api::SVGFEFloodElement::NAME
            | api::SVGFEGaussianBlurElement::NAME
            | api::SVGFEImageElement::NAME
            | api::SVGFEMergeElement::NAME
            | api::SVGFEMergeNodeElement::NAME
            | api::SVGFEMorphologyElement::NAME
            | api::SVGFEOffsetElement::NAME
            | api::SVGFEPointLightElement::NAME
            | api::SVGFESpecularLightingElement::NAME
            | api::SVGFESpotLightElement::NAME
            | api::SVGFETileElement::NAME
            | api::SVGFETurbulenceElement::NAME
            | api::SVGFilterElement::NAME
            | api::SVGForeignObjectElement::NAME
            | api::SVGGeometryElement::NAME
            | api::SVGGradientElement::NAME
            | api::SVGGraphicsElement::NAME
            | api::SVGImageElement::NAME
            | api::SVGLength::NAME
            | api::SVGLineElement::NAME
            | api::SVGLinearGradientElement::NAME
            | api::SVGMPathElement::NAME
            | api::SVGMarkerElement::NAME
            | api::SVGMaskElement::NAME
            | api::SVGMatrix::NAME
            | api::SVGPatternElement::NAME
            | api::SVGPolygonElement::NAME
            | api::SVGPolylineElement::NAME
            | api::SVGRadialGradientElement::NAME
            | api::SVGRect::NAME
            | api::SVGRectElement::NAME
            | api::SVGSVGElement::NAME
            | api::SVGStopElement::NAME
            | api::SVGSymbolElement::NAME
            | api::SVGTextContentElement::NAME
            | api::SVGTextPathElement::NAME
            | api::SVGTextPositioningElement::NAME
            | api::SVGUseElement::NAME
            | api::SVGViewElement::NAME
            | api::SVGTransform::NAME
            | api::SVGAnimatedBoolean::NAME
            | api::SVGAnimatedInteger::NAME
            | api::SVGAnimatedLength::NAME
            | api::SVGAnimatedLengthList::NAME
            | api::SVGAnimatedNumberList::NAME
            | api::SVGAnimatedPreserveAspectRatio::NAME
            | api::SVGAnimatedTransformList::NAME
            | api::SVGLengthList::NAME
            | api::SVGNumber::NAME
            | api::SVGNumberList::NAME
            | api::SVGPointList::NAME
            | api::SVGStringList::NAME
            | api::SVGPreserveAspectRatio::NAME
            | api::SVGTransformList::NAME
            | api::SecurityPolicyViolationEvent::NAME
            | api::Screen::NAME
            | api::ScreenOrientation::NAME
            | api::SourceBuffer::NAME
            | api::ServiceWorkerContainer::NAME
            | api::Selection::NAME
            | api::SourceBufferList::NAME
            | api::Storage::NAME
            | api::StorageBucket::NAME
            | api::StylePropertyMap::NAME
            | api::TaskController::NAME
            | api::TaskPriorityChangeEvent::NAME
            | api::TaskSignal::NAME
            | api::TextDecoder::NAME
            | api::TextDecoderStream::NAME
            | api::TextEncoder::NAME
            | api::TextMetrics::NAME
            | api::TextEncoderStream::NAME
            | api::Touch::NAME
            | api::TouchList::NAME
            | api::TransformStream::NAME
            | api::TransformStreamDefaultController::NAME
            | api::TrustedTypePolicy::NAME
            | api::URL::NAME
            | api::URLPattern::NAME
            | api::URLSearchParams::NAME
            | api::VTTRegion::NAME
            | api::VideoColorSpace::NAME
            | api::VideoFrame::NAME
            | api::Viewport::NAME
            | api::VisualViewport::NAME
            | api::WebGL2RenderingContext::NAME
            | api::WebGLActiveInfo::NAME
            | api::WebGLContextEvent::NAME
            | api::WebGLRenderingContext::NAME
            | api::WebGLShaderPrecisionFormat::NAME
            | api::WEBGLLoseContext::NAME
            | api::WebSocket::NAME
            | api::WebSocketError::NAME
            | api::WebSocketStream::NAME
            | api::WebTransportError::NAME
            | api::XMLHttpRequest::NAME
            | api::XMLHttpRequestEventTarget::NAME
            | api::Worker::NAME
            | api::WritableStream::NAME
            | api::WritableStreamDefaultController::NAME
            | api::WritableStreamDefaultWriter::NAME
            | api::XMLSerializer::NAME
            | api::XPathEvaluator::NAME
            | api::XPathExpression::NAME
    ) || moli_webapi::webgpu::INTERFACES
        .iter()
        .any(|api| api.name() == owner.name())
}
