//! The native interface catalog, independent of which constructors a realm exposes.
//! Constructor specs and bridge installation add behavior to these identities;
//! they do not repeat interface names or inheritance.

use moli_webapi_declare::{BindError, WebApiInterfaceDescriptor};

/// Look up a native interface by its JavaScript name.
pub fn descriptor(name: &str) -> std::option::Option<WebApiInterfaceDescriptor> {
    CATALOG.descriptor(name)
}

moli_webapi_declare::declare_web_api_catalog! {
    GPU;
    WGSLLanguageFeatures;
    GPUSupportedFeatures;
    GPUAdapter;
    GPUAdapterInfo;
    GPUSupportedLimits;
    GPUDevice: EventTarget;
    GPUQueue;
    GPUBuffer;
    GPUTexture;
    GPUTextureView;
    GPUExternalTexture;
    GPUQuerySet;
    GPURenderBundle;
    GPURenderBundleEncoder;
    GPUSampler;
    GPUShaderModule;
    GPUCompilationInfo;
    GPUCompilationMessage;
    GPUBindGroupLayout;
    GPUPipelineLayout;
    GPUBindGroup;
    GPUComputePipeline;
    GPURenderPipeline;
    GPUCommandEncoder;
    GPUComputePassEncoder;
    GPURenderPassEncoder;
    GPUCommandBuffer;
    GPUCanvasContext;
    GPUDeviceLostInfo;
    GPUPipelineError: DOMException;
    GPUError;
    GPUValidationError: GPUError;
    GPUOutOfMemoryError: GPUError;
    GPUInternalError: GPUError;
    GPUUncapturedErrorEvent: Event;
    WGSLLanguageFeaturesIterator = "WGSLLanguageFeatures Iterator";
    GPUSupportedFeaturesIterator = "GPUSupportedFeatures Iterator";

    AuthenticatorAssertionResponse: AuthenticatorResponse;
    AuthenticatorAttestationResponse: AuthenticatorResponse;
    AuthenticatorResponse;
    PublicKeyCredential: Credential;
    Credential;
    CredentialsContainer;
    Lock;
    LockManager;
    MIDIAccess: EventTarget;
    MIDIConnectionEvent: Event;
    MIDIInput: MIDIPort;
    MIDIInputMap;
    MIDIMessageEvent: Event;
    MIDIOutput: MIDIPort;
    MIDIOutputMap;
    MIDIPort: EventTarget;
    MediaKeyMessageEvent: Event;
    MediaKeySession: EventTarget;
    MediaKeyStatusMap;
    MediaKeyStatusMapIterator = "MediaKeyStatusMap Iterator";
    MediaKeySystemAccess;
    MediaKeys;
    PaymentMethodChangeEvent: PaymentRequestUpdateEvent;
    PaymentRequest: EventTarget;
    PaymentRequestUpdateEvent: Event;
    PaymentResponse: EventTarget;
    VideoDecoder: EventTarget;
    VideoEncoder: EventTarget;
    CSSAnimation: Animation;
    CSSTransition: Animation;
    ImageBitmapRenderingContext;
    MediaEncryptedEvent: Event;
    MediaMetadata;
    MediaRecorder: EventTarget;
    ChapterInformation;
    MediaSourceHandle;
    MediaStream: EventTarget;
    MediaStreamTrack: EventTarget;
    CanvasCaptureMediaStreamTrack: MediaStreamTrack;
    ImageCapture;
    MediaSession;
    TimeRanges;
    VideoPlaybackQuality;
    MediaStreamTrackEvent: Event;
    OverconstrainedError: DOMException;
    PictureInPictureEvent: Event;
    PictureInPictureWindow: EventTarget;
    RemotePlayback: EventTarget;
    SourceBuffer: EventTarget;
    SourceBufferList: EventTarget;
    VideoColorSpace;
    VideoFrame;
    AudioData;
    AudioListener;
    AudioParamMap;
    MediaStreamAudioDestinationNode: AudioNode;
    MediaStreamAudioSourceNode: AudioNode;
    PannerNode: AudioNode;
    ScriptProcessorNode: AudioNode;
    RTCCertificate;
    RTCDTMFSender: EventTarget;
    RTCDTMFToneChangeEvent: Event;
    RTCDtlsTransport: EventTarget;
    RTCEncodedAudioFrame;
    RTCEncodedVideoFrame;
    RTCError: DOMException;
    RTCErrorEvent: Event;
    RTCIceTransport: EventTarget;
    RTCPeerConnectionIceErrorEvent: Event;
    RTCRtpScriptTransform;
    RTCRtpScriptTransformer: EventTarget;
    RTCTransformEvent: Event;
    KeyFrameRequestEvent: Event;
    RTCRtpSender;
    RTCRtpTransceiver;
    RTCSctpTransport: EventTarget;
    RTCStatsReport;
    RTCTrackEvent: Event;
    EncodedAudioChunk;
    EncodedVideoChunk;
    LargestContentfulPaint: PerformanceEntry;
    PerformanceEventTiming: PerformanceEntry;
    PerformancePaintTiming: PerformanceEntry;
    PerformanceServerTiming;
    Report;
    ReportBody;
    CSPViolationReportBody: ReportBody;
    PermissionsPolicyViolationReportBody: ReportBody;
    ReportingObserver;
    CrashReportContext;
    SpeechSynthesisErrorEvent: SpeechSynthesisEvent;
    SpeechSynthesisEvent: Event;
    WebTransport;
    WebTransportSendGroup;
    WebTransportDatagramsWritable: WritableStream;
    WebTransportBidirectionalStream;
    WebTransportDatagramDuplexStream;
    WebTransportError: DOMException;
    AbortController;
    AbortSignal: EventTarget;
    Scheduler;
    TaskController: AbortController;
    TaskSignal: AbortSignal;
    TaskPriorityChangeEvent: Event;
    AbstractRange;
    AnalyserNode: AudioNode;
    Animation: EventTarget;
    AnimationEffect;
    AnimationEvent: Event;
    AnimationPlaybackEvent: Event;
    AnimationTimeline;
    Attr: Node;
    Audio;
    AudioBuffer;
    AudioBufferSourceNode: AudioScheduledSourceNode;
    AudioContext: BaseAudioContext;
    AudioDestinationNode: AudioNode;


    AudioNode: EventTarget;
    AudioScheduledSourceNode: AudioNode;
    AudioParam;
    Worklet;
    AudioWorklet: Worklet;
    AudioWorkletNode: AudioNode;
    BaseAudioContext: EventTarget;
    BarProp;
    BatteryManager: EventTarget;
    BeforeUnloadEvent: Event;
    BiquadFilterNode: AudioNode;
    ChannelMergerNode: AudioNode;
    ChannelSplitterNode: AudioNode;
    ConstantSourceNode: AudioScheduledSourceNode;
    DelayNode: AudioNode;
    GainNode: AudioNode;
    IIRFilterNode: AudioNode;
    PeriodicWave;
    StereoPannerNode: AudioNode;
    WaveShaperNode: AudioNode;
    ConvolverNode: AudioNode;
    Blob;
    BlobEvent: Event;


    BroadcastChannel: EventTarget;
    ByteLengthQueuingStrategy;
    CDATASection: Text;
    CSSColor: CSSColorValue;
    CSSColorValue: CSSStyleValue;

    CSSConditionRule: CSSGroupingRule;
    CSSContainerRule: CSSConditionRule;
    CSSCounterStyleRule: CSSRule;
    CSSFontFaceDescriptors: CSSStyleDeclaration;
    CSSFontFaceRule: CSSRule;
    CSSFontFeatureValuesMap;
    CSSFontFeatureValuesMapIterator = "CSSFontFeatureValuesMap Iterator";
    CSSFontFeatureValuesRule: CSSRule;
    CSSFontPaletteValuesRule: CSSRule;
    CSSGroupingRule: CSSRule;
    CSSHSL: CSSColorValue;
    CSSHWB: CSSColorValue;
    CSSImportRule: CSSRule;
    CSSKeyframeRule: CSSRule;
    CSSKeyframesRule: CSSRule;
    CSSKeywordValue: CSSStyleValue;
    CSSLab: CSSColorValue;
    CSSLayerBlockRule: CSSGroupingRule;
    CSSLayerStatementRule: CSSRule;
    CSSLCH: CSSColorValue;
    CSSMarginRule: CSSRule;
    CSSMediaRule: CSSConditionRule;
    CSSCustomMediaRule: CSSRule;
    CSSNamespaceRule: CSSRule;
    CSSNestedDeclarations: CSSRule;
    CSSNumericValue: CSSStyleValue;
    CSSOKLab: CSSColorValue;
    CSSOKLCH: CSSColorValue;
    CSSPageDescriptors: CSSStyleDeclaration;
    CSSPageRule: CSSGroupingRule;
    CSSParserRule;
    CSSParserAtRule: CSSParserRule;
    CSSParserQualifiedRule: CSSParserRule;
    CSSParserDeclaration: CSSParserRule;
    CSSParserValue;
    CSSParserBlock: CSSParserValue;
    CSSParserFunction: CSSParserValue;
    CSSPropertyRule: CSSRule;
    CSSRGB: CSSColorValue;
    CSSRule;
    CSSRuleList;
    CSSScopeRule: CSSGroupingRule;
    CSSStartingStyleRule: CSSGroupingRule;
    CSSStyleDeclaration;
    CSSStyleProperties: CSSStyleDeclaration;
    CSSStyleRule: CSSGroupingRule;
    CSSStyleSheet: StyleSheet;
    CSSStyleValue;
    CSSSupportsRule: CSSConditionRule;
    CSSSupportsConditionRule: CSSGroupingRule;

    CSSUnparsedValue: CSSStyleValue;
    CSSVariableReferenceValue;
    CSSMathValue: CSSNumericValue;
    CSSNumericArray;
    CSSMathSum: CSSMathValue;
    CSSMathProduct: CSSMathValue;
    CSSMathMin: CSSMathValue;
    CSSMathMax: CSSMathValue;
    CSSMathClamp: CSSMathValue;
    CSSMathNegate: CSSMathValue;
    CSSMathInvert: CSSMathValue;
    CSSImageValue: CSSStyleValue;
    CSSTransformComponent;
    CSSTransformValue: CSSStyleValue;
    CSSTranslate: CSSTransformComponent;
    CSSRotate: CSSTransformComponent;
    CSSScale: CSSTransformComponent;
    CSSSkew: CSSTransformComponent;
    CSSSkewX: CSSTransformComponent;
    CSSSkewY: CSSTransformComponent;
    CSSPerspective: CSSTransformComponent;
    CSSMatrixComponent: CSSTransformComponent;
    StylePropertyMap: StylePropertyMapReadOnly;
    CSSUnitValue: CSSNumericValue;
    Cache;
    CacheStorage;
    CanvasGradient;
    CanvasPattern;
    CanvasRenderingContext2D;
    CapturedMouseEvent: Event;
    CaretPosition;
    CharacterData: Node;
    Client;
    Clients;
    Clipboard: EventTarget;
    CloseWatcher: EventTarget;
    ClipboardEvent: Event;
    ClipboardChangeEvent: Event;
    ClipboardItem;
    CloseEvent: Event;
    CommandEvent: Event;
    Comment: CharacterData;
    CompositionEvent: UIEvent;
    CompressionStream;
    ContentVisibilityAutoStateChangeEvent: Event;
    CountQueuingStrategy;
    Crypto;
    CryptoKey;
    CustomElementRegistry;
    CustomEvent: Event;
    CustomStateSet;
    CustomStateSetIterator = "CustomStateSet Iterator";
    DOMError;
    DOMException;
    DOMImplementation;
    DOMMatrix: DOMMatrixReadOnly;
    DOMMatrixReadOnly;
    DOMParser;
    DOMPoint: DOMPointReadOnly;
    DOMPointReadOnly;
    DOMQuad;
    DOMRect: DOMRectReadOnly;
    DOMRectList;
    DOMRectReadOnly;
    DOMStringList;
    DOMStringMap;
    DOMTokenList;
    DataTransfer;
    DataTransferItem;
    DataTransferItemList;
    DecompressionStream;
    DedicatedWorkerGlobalScope: WorkerGlobalScope;
    DeprecatedStorageInfo;
    DeprecatedStorageQuota;
    DeviceMotionEvent: Event;
    DeviceMotionEventAcceleration;
    DeviceMotionEventRotationRate;
    DeviceOrientationEvent: Event;
    Document: Node;
    DocumentFragment: Node;
    DocumentTimeline: AnimationTimeline;
    DocumentType: Node;
    DragEvent: MouseEvent;
    DynamicsCompressorNode: AudioNode;
    Element: Node;
    ElementInternals;

    ErrorEvent: Event;
    Event;
    EventCounts;
    EventCountsIterator = "EventCounts Iterator";
    EventSource: EventTarget;
    EventTarget;
    External;
    ExtendableEvent: Event;
    ExtendableMessageEvent: ExtendableEvent;
    FetchEvent: ExtendableEvent;
    File: Blob;
    FileList;
    FileReader: EventTarget;
    FileReaderSync;
    FileSystem;
    FileSystemDirectoryEntry: FileSystemEntry;
    FileSystemDirectoryHandle: FileSystemHandle;
    FileSystemDirectoryHandleAsyncIterator = "FileSystemDirectoryHandle AsyncIterator";
    FileSystemDirectoryReader;
    FileSystemEntry;
    FileSystemFileEntry: FileSystemEntry;
    FileSystemFileHandle: FileSystemHandle;
    FileSystemHandle;
    FileSystemSyncAccessHandle;
    FileSystemWritableFileStream: WritableStream;
    FocusEvent: UIEvent;
    FontFace;
    FontFaceSet: EventTarget;
    FontFaceSetIterator = "FontFaceSet Iterator";
    FontFaceSetLoadEvent: Event;
    FormData;
    FormDataIterator = "FormData Iterator";
    FormDataEvent: Event;
    Geolocation;
    GeolocationCoordinates;
    GeolocationPosition;
    GeolocationPositionError;
    Gamepad;
    GamepadButton;
    GamepadEvent: Event;




    GamepadHapticActuator;
    HTMLAllCollection;
    HTMLAnchorElement: HTMLElement;
    HTMLAreaElement: HTMLElement;
    HTMLAudioElement: HTMLMediaElement;
    HTMLBRElement: HTMLElement;
    HTMLBaseElement: HTMLElement;
    HTMLBodyElement: HTMLElement;
    HTMLButtonElement: HTMLElement;
    HTMLCanvasElement: HTMLElement;
    HTMLCollection;
    HTMLDListElement: HTMLElement;
    HTMLDataElement: HTMLElement;
    HTMLDataListElement: HTMLElement;
    HTMLDetailsElement: HTMLElement;
    HTMLDialogElement: HTMLElement;
    HTMLDirectoryElement: HTMLElement;
    HTMLDivElement: HTMLElement;
    HTMLDocument: Document;
    HTMLElement: Element;
    HTMLEmbedElement: HTMLElement;
    HTMLFieldSetElement: HTMLElement;
    HTMLFontElement: HTMLElement;
    HTMLFormControlsCollection: HTMLCollection;
    HTMLFormElement: HTMLElement;
    HTMLFrameElement: HTMLElement;
    HTMLFrameSetElement: HTMLElement;
    HTMLHRElement: HTMLElement;
    HTMLHeadElement: HTMLElement;
    HTMLHeadingElement: HTMLElement;
    HTMLHtmlElement: HTMLElement;
    HTMLIFrameElement: HTMLElement;
    HTMLImageElement: HTMLElement;
    HTMLInputElement: HTMLElement;
    HTMLLIElement: HTMLElement;
    HTMLLabelElement: HTMLElement;
    HTMLLegendElement: HTMLElement;
    HTMLLinkElement: HTMLElement;
    HTMLMapElement: HTMLElement;
    HTMLMarqueeElement: HTMLElement;
    HTMLMediaElement: HTMLElement;
    HTMLMenuBarElement: HTMLElement;
    HTMLMenuElement: HTMLElement;
    HTMLMenuListElement: HTMLElement;
    HTMLMetaElement: HTMLElement;
    HTMLMeterElement: HTMLElement;
    HTMLModElement: HTMLElement;
    HTMLOListElement: HTMLElement;
    HTMLObjectElement: HTMLElement;
    HTMLOptGroupElement: HTMLElement;
    HTMLOptionElement: HTMLElement;
    HTMLOptionsCollection: HTMLCollection;
    HTMLOutputElement: HTMLElement;
    HTMLParagraphElement: HTMLElement;
    HTMLParamElement: HTMLElement;
    HTMLPictureElement: HTMLElement;
    HTMLPreElement: HTMLElement;
    HTMLProgressElement: HTMLElement;
    HTMLQuoteElement: HTMLElement;
    HTMLScriptElement: HTMLElement;
    HTMLSelectElement: HTMLElement;
    HTMLSelectedContentElement: HTMLElement;
    HTMLSlotElement: HTMLElement;
    HTMLSourceElement: HTMLElement;
    HTMLSpanElement: HTMLElement;
    HTMLStyleElement: HTMLElement;
    HTMLSubMenuElement: HTMLElement;
    HTMLTableCaptionElement: HTMLElement;
    HTMLTableCellElement: HTMLElement;
    HTMLTableColElement: HTMLElement;
    HTMLTableElement: HTMLElement;
    HTMLTableRowElement: HTMLElement;
    HTMLTableSectionElement: HTMLElement;
    HTMLTemplateElement: HTMLElement;
    HTMLTextAreaElement: HTMLElement;
    HTMLTimeElement: HTMLElement;
    HTMLTitleElement: HTMLElement;
    HTMLTrackElement: HTMLElement;
    HTMLUListElement: HTMLElement;
    HTMLUnknownElement: HTMLElement;
    HTMLVideoElement: HTMLMediaElement;
    HashChangeEvent: Event;
    Headers;
    HeadersIterator = "Headers Iterator";
    Highlight;
    HighlightIterator = "Highlight Iterator";
    HighlightRegistry;
    HighlightRegistryIterator = "HighlightRegistry Iterator";
    History;
    IDBCursor;
    IDBCursorWithValue: IDBCursor;
    IDBDatabase: EventTarget;
    IDBFactory;
    IDBIndex;
    IDBKeyRange;
    IDBRecord;
    IDBObjectStore;
    IDBOpenDBRequest: IDBRequest;
    IDBRequest: EventTarget;
    IDBTransaction: EventTarget;
    IDBVersionChangeEvent: Event;
    IdleDeadline;
    IdleDetector: EventTarget;
    Image;

    ImageBitmap;
    ImageData;
    InputEvent: UIEvent;
    InterestEvent: Event;
    IntersectionObserver;
    IntersectionObserverEntry;
    KeyboardEvent: UIEvent;
    KeyframeEffect: AnimationEffect;


    Location;
    MathMLElement: Element;
    MathMLAnchorElement: MathMLElement;
    MediaCapabilities;
    MediaDeviceInfo;
    InputDeviceCapabilities;
    InputDeviceInfo: MediaDeviceInfo;


    MediaDevices: EventTarget;
    MediaElementAudioSourceNode: AudioNode;
    MediaError;




    MediaList;
    MediaQueryList: EventTarget;
    MediaQueryListEvent: Event;





    MediaSource: EventTarget;
    MemoryInfo;






    MessageChannel;
    MessageEvent: Event;
    MessagePort: EventTarget;
    ModelContext: EventTarget;
    MimeType;
    MimeTypeArray;
    MouseEvent: UIEvent;
    MutationObserver;
    MutationRecord;
    NamedNodeMap;
    NavigateEvent: Event;
    Navigation: EventTarget;
    NavigationActivation;
    NavigationCurrentEntryChangeEvent: Event;
    NavigationDestination;
    NavigationHistoryEntry: EventTarget;
    NavigationPrecommitController;
    NavigationPreloadManager;
    NavigationTransition;
    Navigator;
    NavigatorUAData;
    NetworkInformation: EventTarget;
    Node: EventTarget;
    NodeIterator;
    NodeList;
    Notification: EventTarget;
    NotificationEvent: ExtendableEvent;
    OfflineAudioCompletionEvent: Event;
    AudioProcessingEvent: Event;
    OfflineAudioContext: BaseAudioContext;
    OffscreenCanvas: EventTarget;
    OffscreenCanvasRenderingContext2D;
    Option;
    OscillatorNode: AudioScheduledSourceNode;
    PageRevealEvent: Event;
    PageSwapEvent: Event;
    PageTransitionEvent: Event;
    Path2D;





    Performance: EventTarget;
    PerformanceEntry;
    PerformanceMark: PerformanceEntry;
    PerformanceMeasure: PerformanceEntry;
    PerformanceNavigation;
    PerformanceNavigationTiming: PerformanceResourceTiming;
    PerformanceObserver;
    PerformanceObserverEntryList;
    PerformanceResourceTiming: PerformanceEntry;
    PerformanceTiming;
    PeriodicSyncEvent: ExtendableEvent;
    PeriodicSyncManager;
    PermissionStatus: EventTarget;
    Permissions;
    Plugin;
    PluginArray;
    PointerEvent: MouseEvent;
    PopStateEvent: Event;
    ProcessingInstruction: CharacterData;
    ProgressEvent: Event;
    PromiseRejectionEvent: Event;
    PushEvent: ExtendableEvent;
    PushManager;
    PushMessageData;
    PushSubscription;
    PushSubscriptionOptions;
    QuotaExceededError: DOMException;

    RTCDataChannel: EventTarget;




    RTCIceCandidate;



    RTCPeerConnection: EventTarget;
    RTCPeerConnectionIceEvent: Event;
    RTCDataChannelEvent: Event;

    RTCRtpReceiver;



    RTCSessionDescription;

    RadioNodeList: NodeList;
    OpaqueRange: AbstractRange;
    Range: AbstractRange;
    ReadableByteStreamController;
    ReadableStream;
    ReadableStreamAsyncIterator = "ReadableStream AsyncIterator";
    ReadableStreamBYOBReader;
    ReadableStreamBYOBRequest;
    ReadableStreamDefaultController;
    ReadableStreamDefaultReader;

    Request;

    ResizeObserver;
    ResizeObserverEntry;
    ResizeObserverSize;
    Response;
    SVGAElement: SVGGraphicsElement;
    SVGAnimationElement: SVGElement;
    SVGAnimateElement: SVGAnimationElement;
    SVGAnimateMotionElement: SVGAnimationElement;
    SVGAnimateTransformElement: SVGAnimationElement;
    SVGSetElement: SVGAnimationElement;
    SVGAnimatedEnumeration;
    SVGUnitTypes;
    SVGAnimatedString;
    SVGAnimatedLength;
    SVGAnimatedLengthList;
    SVGAnimatedBoolean;
    SVGFEConvolveMatrixElement: SVGElement;
    SVGAngle;
    SVGAnimatedAngle;
    SVGMarkerElement: SVGElement;
    SVGAnimatedInteger;
    SVGAnimatedRect;
    SVGPreserveAspectRatio;
    SVGAnimatedPreserveAspectRatio;
    SVGAnimatedNumber;
    SVGAnimatedNumberList;
    SVGAnimatedTransformList;
    SVGCircleElement: SVGGeometryElement;
    SVGClipPathElement: SVGElement;
    SVGFilterElement: SVGElement;
    SVGMaskElement: SVGElement;
    SVGViewElement: SVGElement;
    SVGDefsElement: SVGGraphicsElement;
    SVGDescElement: SVGElement;
    SVGComponentTransferFunctionElement: SVGElement;
    SVGFEFuncAElement: SVGComponentTransferFunctionElement;
    SVGFEFuncBElement: SVGComponentTransferFunctionElement;
    SVGFEFuncGElement: SVGComponentTransferFunctionElement;
    SVGFEFuncRElement: SVGComponentTransferFunctionElement;
    SVGFEBlendElement: SVGElement;
    SVGFEColorMatrixElement: SVGElement;
    SVGFECompositeElement: SVGElement;
    SVGFEDisplacementMapElement: SVGElement;
    SVGFEMorphologyElement: SVGElement;
    SVGFETurbulenceElement: SVGElement;
    SVGTextPathElement: SVGTextContentElement;
    SVGFEDiffuseLightingElement: SVGElement;
    SVGFEDistantLightElement: SVGElement;
    SVGFEDropShadowElement: SVGElement;
    SVGFEGaussianBlurElement: SVGElement;
    SVGFEOffsetElement: SVGElement;
    SVGFEPointLightElement: SVGElement;
    SVGFESpecularLightingElement: SVGElement;
    SVGFESpotLightElement: SVGElement;
    SVGStopElement: SVGElement;
    SVGElement: Element;
    SVGEllipseElement: SVGGeometryElement;
    SVGFEComponentTransferElement: SVGElement;
    SVGFEFloodElement: SVGElement;
    SVGFEImageElement: SVGElement;
    SVGFEMergeElement: SVGElement;
    SVGFEMergeNodeElement: SVGElement;
    SVGFETileElement: SVGElement;
    SVGForeignObjectElement: SVGGraphicsElement;
    SVGGElement: SVGGraphicsElement;
    SVGGeometryElement: SVGGraphicsElement;
    SVGGradientElement: SVGElement;
    SVGGraphicsElement: SVGElement;
    SVGImageElement: SVGGraphicsElement;
    SVGLength;
    SVGLengthList;
    SVGLineElement: SVGGeometryElement;
    SVGLinearGradientElement: SVGGradientElement;
    SVGMatrix: DOMMatrix;
    SVGMetadataElement: SVGElement;
    SVGMPathElement: SVGElement;
    SVGNumber;
    SVGNumberList;
    SVGPathElement: SVGGeometryElement;
    SVGPatternElement: SVGElement;
    SVGPolygonElement: SVGGeometryElement;
    SVGPolylineElement: SVGGeometryElement;
    SVGRadialGradientElement: SVGGradientElement;
    SVGRect;
    SVGRectElement: SVGGeometryElement;
    SVGSVGElement: SVGGraphicsElement;
    SVGScriptElement: SVGElement;
    SVGStyleElement: SVGElement;
    SVGSwitchElement: SVGGraphicsElement;
    SVGSymbolElement: SVGGraphicsElement;
    SVGTSpanElement: SVGTextPositioningElement;
    SVGTextContentElement: SVGGraphicsElement;
    SVGTextElement: SVGTextPositioningElement;
    SVGTextPositioningElement: SVGTextContentElement;
    SVGTitleElement: SVGElement;
    SVGPointList;
    SVGStringList;
    SVGTransform;
    SVGTransformList;
    SVGUseElement: SVGGraphicsElement;
    Screen: EventTarget;
    ScreenOrientation: EventTarget;
    SecurityPolicyViolationEvent: Event;
    Selection;
    ServiceWorker: EventTarget;
    ServiceWorkerContainer: EventTarget;
    ServiceWorkerGlobalScope: WorkerGlobalScope;
    ServiceWorkerRegistration: EventTarget;
    ShadowRoot: DocumentFragment;
    SharedWorker: EventTarget;
    SharedWorkerGlobalScope: WorkerGlobalScope;
    SpeechSynthesis: EventTarget;


    SpeechSynthesisUtterance: EventTarget;
    SpeechSynthesisVoice;
    StaticRange: AbstractRange;
    Storage;
    StorageAccessHandle;
    StorageBucket;
    StorageBucketManager;
    StorageEstimate;
    StorageEvent: Event;
    StorageManager;
    StylePropertyMapReadOnly;
    StylePropertyMapReadOnlyIterator = "StylePropertyMapReadOnly Iterator";
    StyleSheet;
    StyleSheetList;
    SubmitEvent: Event;
    SubtleCrypto;
    SyncEvent: ExtendableEvent;
    SyncManager;
    Text: CharacterData;
    TextDecoder;
    TextDecoderStream;
    TextEncoder;
    TextEncoderStream;
    TextEvent: UIEvent;
    TextMetrics;
    TextTrack: EventTarget;
    TextTrackCue: EventTarget;
    TextTrackCueList;
    TextTrackList: EventTarget;
    ToggleEvent: Event;


    ToolActivatedEvent: Event;
    ToolCancelEvent: Event;
    Touch;
    TouchEvent: UIEvent;
    TouchList;
    TrackEvent: Event;
    TransformStream;
    TransitionEvent: Event;
    TransformStreamDefaultController;
    TreeWalker;
    TrustedHTML;
    TrustedScript;
    TrustedScriptURL;
    TrustedTypePolicy;
    TrustedTypePolicyFactory;
    UIEvent: Event;
    URL;
    URLPattern;
    URLSearchParams;
    URLSearchParamsIterator = "URLSearchParams Iterator";
    UserActivation;


    VTTCue: TextTrackCue;
    VTTRegion;
    ValidityState;
    ViewTransition;
    ViewTransitionTypeSet;
    ViewTransitionTypeSetIterator = "ViewTransitionTypeSet Iterator";
    Viewport;
    VisualViewport: EventTarget;
    WEBGLDebugRendererInfo = "WEBGL_debug_renderer_info";
    WEBGLLoseContext = "WEBGL_lose_context";
    WebGL2RenderingContext;
    WebGLBuffer: WebGLObject;
    WebGLFramebuffer: WebGLObject;
    WebGLObject;
    WebGLProgram: WebGLObject;
    WebGLRenderbuffer: WebGLObject;
    WebGLRenderingContext;
    WebGLShader: WebGLObject;
    WebGLShaderPrecisionFormat;
    WebGLActiveInfo;
    WebGLContextEvent: Event;
    WebGLTexture: WebGLObject;
    WebGLQuery: WebGLObject;
    WebGLSampler: WebGLObject;
    WebGLSync: WebGLObject;
    WebGLTransformFeedback: WebGLObject;
    WebGLVertexArrayObject: WebGLObject;
    WebGLUniformLocation;



    WebSocket: EventTarget;
    WebSocketError: DOMException;
    WebSocketStream;
    WheelEvent: MouseEvent;
    Window: EventTarget;
    WindowClient: Client;
    Worker: EventTarget;
    WorkerGlobalScope: EventTarget;
    WorkerLocation;
    WorkerNavigator;
    WritableStream;
    WritableStreamDefaultController;
    WritableStreamDefaultWriter;
    XMLDocument: Document;
    XMLHttpRequest: XMLHttpRequestEventTarget;
    XMLHttpRequestEventTarget: EventTarget;
    XMLHttpRequestUpload: XMLHttpRequestEventTarget;
    XMLSerializer;
    XPathEvaluator;
    XPathExpression;
    XPathResult;
}

/// Resolve dynamic native factory choices through the same catalog as derives.
/// `name` must come from native metadata, never a JavaScript prototype or tag.
pub fn initialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &str,
) -> Result<(), BindError> {
    descriptor(name)
        .ok_or_else(|| BindError::new(format!("unknown native interface `{name}`")))?
        .initialize(scope, object)
}

#[test]
fn catalog_ranges_match_declared_inheritance_for_every_receiver_pair() {
    moli_v8_test_util::ensure_v8();
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    CATALOG.install(scope, []).unwrap();
    for (id, actual) in CATALOG.interfaces().enumerate() {
        let object = moli_webapi_declare::web_api_object(scope);
        actual.initialize(scope, object).unwrap();
        let field = object.get_internal_field(scope, 0).unwrap();
        let stored = v8::Local::<v8::Uint32>::try_from(field).unwrap().value();
        assert_eq!(stored as usize, id, "type field for {}", actual.name());
        let receiver = moli_webapi_declare::WebApiInstance::from_object(scope, object).unwrap();
        assert_eq!(receiver.ty().name(), actual.name());
        let parents = std::iter::successors(Some(actual), |d| d.parent_name().and_then(descriptor))
            .map(WebApiInterfaceDescriptor::name)
            .collect::<Vec<_>>();
        for expected in CATALOG.interfaces() {
            assert_eq!(
                receiver.implements(scope, expected),
                parents.contains(&expected.name()),
                "{} as {}",
                actual.name(),
                expected.name()
            );
        }
    }
}
