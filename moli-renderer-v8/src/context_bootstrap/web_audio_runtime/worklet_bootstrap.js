const registerProcessorEntry = globalThis.__moliAudioWorkletRegister;
const lookupProcessorEntry = globalThis.__moliAudioWorkletLookup;
const send = globalThis.__moliAudioWorkletPublish;
delete globalThis.__moliAudioWorkletRegister;
delete globalThis.__moliAudioWorkletLookup;
delete globalThis.__moliAudioWorkletPublish;

const apply = Reflect.apply;
const AudioWorkletTypeError = TypeError;
const stringifyAudioWorkletError = String;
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

onmessage = (event) => {
  const message = event.data;
  if (message?.__moliAudioWorkletType !== "construct") {
    return;
  }
  const Processor = lookupProcessorEntry(message.name);
  const port = event.ports[0];
  if (!Processor || !port) {
    send({
      __moliAudioWorkletType: "processor-error",
      name: message.name,
      message: "AudioWorklet processor is not registered."
    });
    return;
  }
  workletTime = message.currentTime;
  workletFrame = message.currentFrame;
  pendingPort = port;
  try {
    retainLiveProcessor(new Processor(message.options));
    port.start();
  } catch (error) {
    send({
      __moliAudioWorkletType: "processor-error",
      name: message.name,
      message: stringifyAudioWorkletError(error && error.message || error)
    });
  } finally {
    pendingPort = null;
  }
};

await import(workletModuleURL);
send({ __moliAudioWorkletType: "module-loaded" });
