const registerProcessorEntry = globalThis.__moliAudioWorkletRegister;
const lookupProcessorEntry = globalThis.__moliAudioWorkletLookup;
const send = globalThis.__moliAudioWorkletPublish;
const setConstructor = globalThis.__moliAudioWorkletSetConstructor;
delete globalThis.__moliAudioWorkletRegister;
delete globalThis.__moliAudioWorkletLookup;
delete globalThis.__moliAudioWorkletPublish;
delete globalThis.__moliAudioWorkletSetConstructor;

const apply = Reflect.apply;
const AudioWorkletTypeError = TypeError;
const liveProcessors = [];
const retainLiveProcessor = liveProcessors.push.bind(liveProcessors);
let pendingPort = null;

class AudioWorkletProcessor {
  #port;

  constructor() {
    if (pendingPort === null) {
      throw new AudioWorkletTypeError("There is no pending AudioWorkletProcessor port.");
    }
    this.#port = pendingPort;
    pendingPort = null;
  }

  get port() {
    return this.#port;
  }
}

Object.defineProperties(globalThis, {
  AudioWorkletProcessor: {
    value: AudioWorkletProcessor,
    configurable: true,
    writable: true
  },
  registerProcessor: {
    value(name, processorCtor) {
      send(apply(registerProcessorEntry, undefined, arguments));
    },
    configurable: true,
    writable: true,
    enumerable: true
  },
  sampleRate: { get: () => workletSampleRate, configurable: true, enumerable: true },
  renderQuantumSize: { get: () => workletRenderQuantum, configurable: true, enumerable: true },
  currentTime: { get: () => workletTime, configurable: true, enumerable: true },
  currentFrame: { get: () => workletFrame, configurable: true, enumerable: true }
});

setConstructor((name, options, port, time, frame) => {
  const Processor = lookupProcessorEntry(name);
  if (!Processor || !port) {
    throw new AudioWorkletTypeError("AudioWorklet processor or port is unavailable.");
  }
  workletTime = time;
  workletFrame = frame;
  pendingPort = port;
  try {
    retainLiveProcessor(new Processor(options));
    port.start();
  } finally {
    pendingPort = null;
  }
});

await import(workletModuleURL);
send({ __moliAudioWorkletType: "module-loaded" });
