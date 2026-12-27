use super::*;

#[tokio::test]
async fn audio_worklet_modules_share_one_scope_and_keep_their_own_load_options() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, server) = spawn_shared_worker_script_capture_http_server_for_request_count(
            r#"
            if (new URL(import.meta.url).pathname === "/first.js") {
                globalThis.sharedPort = port;
                globalThis.sharedValue = 41;
                port.onmessage = event => port.postMessage(event.data + 1);
            } else {
                if (port !== globalThis.sharedPort) throw Error("The shared port changed");
                const value = globalThis.sharedValue + 1;
                registerProcessor("derived", class extends AudioWorkletProcessor {
                    static get parameterDescriptors() {
                        return [{ name: "value", defaultValue: value }];
                    }
                    process() {
                        return false;
                    }
                });
            }
            "#,
            2,
        )
        .await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();
        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (async () => {
                        document.cookie = "worklet_fixture=present; Path=/";
                        const context = new AudioContext();
                        const worklet = context.audioWorklet;
                        const port = worklet.port;
                        if (!(port instanceof MessagePort)) throw Error("Missing shared port");
                        const echo = new Promise(resolve => { port.onmessage = resolve; });
                        port.postMessage(40);
                        await worklet.addModule("/first.js", { credentials: "omit" });
                        if ((await echo).data !== 41) throw Error("Queued message was not delivered");
                        await worklet.addModule("/second.js");
                        const node = new AudioWorkletNode(context, "derived");
                        if (port !== worklet.port || node.parameters.get("value").value !== 42) {
                            throw Error("Modules did not share the worklet global");
                        }
                        await context.close();
                        globalThis.sharedWorkletResult = "ok";
                    })().catch(error => { globalThis.sharedWorkletResult = String(error); })
                    "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(typeof globalThis.sharedWorkletResult === 'string')",
                    "AudioWorklet modules should load in the same scope as the shared port",
                )
                .await?;
                page_vm.vm_mut().eval("globalThis.sharedWorkletResult")
            })
            .await
            .expect("shared AudioWorklet test should run on owner lane");
        assert_eq!(result, "ok");
        let requests = request_rx.await.expect("worklet module requests");
        server.await.expect("worklet module server");
        let [first, second] = requests.as_slice() else {
            panic!("expected requests for both worklet modules")
        };
        assert!(first.starts_with("GET /first.js "));
        assert!(second.starts_with("GET /second.js "));
        assert!(!first.contains("worklet_fixture=present"));
        assert!(second.contains("worklet_fixture=present"));
    })
    .await;
}

#[tokio::test]
async fn realtime_worklet_publishes_pcm_and_retains_its_clock_when_suspended() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, server) = spawn_shared_worker_script_capture_http_server(
            r#"
            class Processor extends AudioWorkletProcessor {
                static get parameterDescriptors() {
                    return [{ name: "gain", defaultValue: 2, automationRate: "k-rate" }];
                }
                constructor() {
                    super();
                    this.port.onmessage = () => this.port.postMessage({ kind: "clock", frame: currentFrame });
                }
                process(inputs, outputs, parameters) {
                    const input = inputs[0][0];
                    if (input === undefined) return false;
                    const output = outputs[0][0];
                    const gain = parameters.gain[0];
                    for (let frame = 0; frame < output.length; frame++) {
                        output[frame] = gain * input[frame];
                    }
                    if (this.lastGain !== gain) {
                        this.lastGain = gain;
                        this.port.postMessage({
                            kind: "samples", value: output[0], quantum: renderQuantumSize,
                            input: input.length, output: output.length, frame: currentFrame
                        });
                    }
                    return false;
                }
            }
            registerProcessor("realtime", Processor);
            "#,
        )
        .await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();
        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (async () => {
                        const context = new AudioContext({ renderSizeHint: 129 });
                        await context.suspend();
                        await context.audioWorklet.addModule("/processor.js");
                        const worklet = new AudioWorkletNode(context, "realtime");
                        const analyser = new AnalyserNode(context, { fftSize: 32 });
                        const source = new ConstantSourceNode(context, { offset: 0.25 });
                        source.connect(worklet).connect(analyser);
                        source.start();
                        const message = kind => new Promise(resolve => {
                            const listener = event => {
                                if (event.data.kind === kind) {
                                    worklet.port.removeEventListener("message", listener);
                                    resolve(event.data);
                                }
                            };
                            worklet.port.addEventListener("message", listener);
                        });
                        worklet.port.start();
                        async function renderAndSuspend(gain, expected) {
                            worklet.parameters.get("gain").value = gain;
                            const samples = message("samples");
                            await context.resume();
                            const block = await samples;
                            if (block.quantum !== 129 || block.input !== 129 ||
                                block.output !== 129 || block.frame % 129 !== 0) {
                                throw new Error("Incorrect Worklet render quantum");
                            }
                            if (block.value !== expected) {
                                throw new Error("Incorrect PCM in the Worklet");
                            }
                            await context.suspend();
                            const output = new Float32Array(analyser.fftSize);
                            analyser.getFloatTimeDomainData(output);
                            if (output.some(sample => sample !== expected)) {
                                throw new Error("Incorrect analyser PCM");
                            }
                            const clock = message("clock");
                            worklet.port.postMessage(null);
                            const { frame } = await clock;
                            if (frame % 129 !== 0 || frame !== Math.round(context.currentTime * context.sampleRate)) {
                                throw new Error("Suspended context and Worklet frames differ");
                            }
                            return frame;
                        }
                        const first = await renderAndSuspend(2, 0.5);
                        const resumed = await renderAndSuspend(3, 0.75);
                        if (resumed <= first) throw new Error("Worklet timeline did not advance");
                        await context.close();
                        globalThis.realtimeWorkletResult = "ok";
                    })().catch(error => { globalThis.realtimeWorkletResult = String(error); })
                    "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(typeof globalThis.realtimeWorkletResult === 'string')",
                    "Realtime AudioWorklet should publish its PCM and drain the in-flight block before suspending",
                )
                .await?;
                page_vm.vm_mut().eval("globalThis.realtimeWorkletResult")
            })
            .await
            .expect("Realtime AudioWorklet test should run on owner lane");
        assert_eq!(result, "ok");
        request_rx.await.expect("worklet module request");
        server.await.expect("worklet module server");
    })
    .await;
}

#[tokio::test]
async fn offline_worklet_renders_separate_ports_across_suspension() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, server) = spawn_shared_worker_script_capture_http_server(
            r#"
            class Mixer extends AudioWorkletProcessor {
                static get parameterDescriptors() {
                    return [{ name: "\ud800", defaultValue: 0.25, automationRate: "k-rate" }];
                }
                quanta = 0;
                process(inputs, outputs, parameters) {
                    const gain = parameters["\ud800"];
                    if (currentFrame !== this.quanta * 128 ||
                        inputs.length !== 2 || inputs[0].length !== 0 || inputs[1].length !== 1 ||
                        outputs.length !== 2 || outputs[0].length !== 1 || outputs[1].length !== 2 ||
                        gain.length !== 1) {
                        throw new Error("Incorrect worklet render arguments");
                    }
                    Promise.resolve().then(() => { this.quanta++; });
                    outputs[0][0].fill(777);
                    outputs[1][0].set(inputs[1][0].map(sample => sample * gain[0]));
                    outputs[1][1].set(inputs[1][0].map(sample => sample * gain[0] * 2));
                    return false;
                }
            }
            class Faulty extends AudioWorkletProcessor {
                process(_inputs, outputs) {
                    outputs[0][0].fill(777);
                    throw new Error("Process failed");
                }
            }
            registerProcessor("mixer", Mixer);
            registerProcessor("faulty", Faulty);
            "#,
        )
        .await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();
        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (async () => {
                        const context = new OfflineAudioContext(2, 384, 16384);
                        await context.audioWorklet.addModule("/processor.js");
                        const mixer = new AudioWorkletNode(context, "mixer", {
                            numberOfInputs: 2, numberOfOutputs: 2, outputChannelCount: [1, 2]
                        });
                        const faulty = new AudioWorkletNode(context, "faulty");
                        const failures = [];
                        mixer.onprocessorerror = faulty.onprocessorerror = event => failures.push(event);
                        faulty.connect(context.destination);
                        const source = new ConstantSourceNode(context);
                        source.connect(mixer, 0, 1);
                        mixer.connect(context.destination, 1);
                        source.start();
                        const change = context.suspend(128 / context.sampleRate).then(() => {
                            mixer.parameters.get("\ud800").value = 0.5;
                            return context.resume();
                        });
                        const disconnect = context.suspend(256 / context.sampleRate).then(() => {
                            source.disconnect(mixer);
                            return context.resume();
                        });
                        const [audio] = await Promise.all([context.startRendering(), change, disconnect]);
                        if (failures.length !== 1 || failures[0].target !== faulty ||
                            !failures[0].message.includes("Process failed")) {
                            throw new Error("Incorrect processor errors: " + failures.map(e => e.message).join(", "));
                        }
                        const { filename, lineno, colno } = failures[0];
                        if (!filename.endsWith("/processor.js") || lineno <= 0 || colno <= 0) {
                            throw new Error("Incorrect process() error location: " + [filename, lineno, colno]);
                        }
                        for (const [channel, expected] of [[0, [0.25, 0.5, 0]], [1, [0.5, 1, 0]]]) {
                            const samples = audio.getChannelData(channel);
                            const wrong = samples.findIndex((sample, frame) => sample !== expected[frame >> 7]);
                            if (wrong !== -1) {
                                throw new Error(`Channel ${channel} frame ${wrong}: ${samples[wrong]}`);
                            }
                        }
                        globalThis.offlineWorkletResult = "ok";
                    })().catch(error => { globalThis.offlineWorkletResult = String(error); })
                    "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(typeof globalThis.offlineWorkletResult === 'string')",
                    "AudioWorklet should render the connected input and output ports",
                )
                .await?;
                page_vm.vm_mut().eval("globalThis.offlineWorkletResult")
            })
            .await
            .expect("Offline AudioWorklet test should run on owner lane");
        request_rx.await.expect("worklet module request");
        server.await.expect("worklet module server");
        assert_eq!(result, "ok");
    })
    .await;
}

#[tokio::test]
async fn audio_worklet_constructor_errors_reach_their_own_nodes() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, server) = spawn_shared_worker_script_capture_http_server(
            r#"
            class FailingProcessor extends AudioWorkletProcessor {
                constructor(options) {
                    throw options.processorOptions.message;
                }
            }
            class ReadyProcessor extends AudioWorkletProcessor {
                constructor() {
                    super();
                    const visible = ["Blob", "File", "FileList"].filter(key => key in globalThis);
                    this.port.postMessage(visible.length ? visible.join(",") : "ready");
                }
            }
            registerProcessor("failing", FailingProcessor);
            registerProcessor("ready", ReadyProcessor);
            "#,
        )
        .await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();
        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (async function () {
                        const context = new OfflineAudioContext(1, 128, 48000);
                        await context.audioWorklet.addModule("/throwing-processor.js");
                        const errors = ["first exception", "second exception"].map(message => {
                            const node = new AudioWorkletNode(context, "failing", {
                                processorOptions: { message }
                            });
                            const handler = new Promise(resolve => {
                                node.onprocessorerror = resolve;
                            });
                            const listener = new Promise(resolve => {
                                node.addEventListener("processorerror", resolve, { once: true });
                            });
                            return Promise.all([handler, listener]).then(([event, other]) => {
                                if (event !== other || event.target !== node ||
                                    !(event instanceof ErrorEvent) || !event.isTrusted ||
                                    event.type !== "processorerror" ||
                                    !event.message.includes(message) ||
                                    !event.filename.endsWith("/throwing-processor.js") ||
                                    event.lineno <= 0 || event.colno <= 0) {
                                    throw new Error("Incorrect processor error for " + message);
                                }
                            });
                        });
                        const input = document.createElement("input");
                        input.type = "file";
                        for (const item of [new Blob(["x"]), new File(["x"], "a.txt"), input.files]) {
                            const node = new AudioWorkletNode(context, "ready", {
                                processorOptions: { item }
                            });
                            errors.push(new Promise((resolve, reject) => {
                                node.port.onmessage = () => reject(new Error("Processor ran with File API data"));
                                node.onprocessorerror = event => {
                                    if (!(event instanceof ErrorEvent) || event.target !== node) {
                                        reject(new Error("Wrong processor error for invalid options"));
                                    }
                                    resolve();
                                };
                            }));
                        }
                        const healthy = new AudioWorkletNode(context, "ready");
                        const reply = new Promise(resolve => {
                            healthy.port.onmessage = event => resolve(event.data);
                        });
                        const [status] = await Promise.all([reply, ...errors]);
                        healthy.port.close();
                        globalThis.workletConstructorErrorResult = status;
                    })().catch(error => {
                        globalThis.workletConstructorErrorResult = String(error);
                    })
                    "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(typeof globalThis.workletConstructorErrorResult === 'string')",
                    "AudioWorklet constructor errors should reach each failing node",
                )
                .await?;
                page_vm
                    .vm_mut()
                    .eval("globalThis.workletConstructorErrorResult")
            })
            .await
            .expect("AudioWorklet error test should run on owner lane");
        request_rx.await.expect("worklet module request");
        server.await.expect("worklet module server");
        assert_eq!(result, "ready");
    })
    .await;
}

#[tokio::test]
async fn audio_worklet_dynamic_registrations_precede_the_processor_port_reply() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, server) = spawn_shared_worker_script_capture_http_server(
            r#"
            class LateProcessor extends AudioWorkletProcessor {
                static get parameterDescriptors() {
                    return [{ name: "gain", defaultValue: 0.5 }];
                }
            }
            class Registrar extends AudioWorkletProcessor {
                constructor() {
                    super();
                    this.port.onmessage = () => {
                        registerProcessor("late-a", LateProcessor);
                        registerProcessor("late-b", LateProcessor);
                        this.port.postMessage("registered");
                    };
                }
            }
            registerProcessor("registrar", Registrar);
            "#,
        )
        .await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();
        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (async function () {
                        const context = new OfflineAudioContext(1, 128, 48000);
                        await context.audioWorklet.addModule("/processor.js");
                        const registrar = new AudioWorkletNode(context, "registrar");
                        registrar.port.onmessage = () => {
                            try {
                                const values = ["late-a", "late-b"].map(name => {
                                    const node = new AudioWorkletNode(context, name);
                                    return node.parameters.get("gain").value;
                                });
                                globalThis.registrationOrderResult = values.join(",");
                            } catch (error) {
                                globalThis.registrationOrderResult = String(error);
                            }
                            registrar.port.close();
                        };
                        registrar.port.postMessage(null);
                    })().catch(error => { globalThis.registrationOrderResult = String(error); })
                    "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(typeof globalThis.registrationOrderResult === 'string')",
                    "dynamic registrations must be visible to the port reply callback",
                )
                .await?;
                page_vm.vm_mut().eval("globalThis.registrationOrderResult")
            })
            .await
            .expect("AudioWorklet registration test should run on owner lane");
        request_rx.await.expect("worklet module request");
        server.await.expect("worklet module server");
        assert_eq!(result, "0.5,0.5");
    })
    .await;
}

#[tokio::test]
async fn audio_worklet_node_binds_parameters_and_clones_constructor_options() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, server) = spawn_shared_worker_script_capture_http_server(
            r#"
            class Processor extends AudioWorkletProcessor {
                static get parameterDescriptors() {
                    return [{ name: "\ud800", defaultValue: 0.25, minValue: 0, maxValue: 1,
                              automationRate: "k-rate" }];
                }

                constructor(options) {
                    super();
                    this.port.postMessage({
                        options,
                        sampleRate,
                        frame: currentFrame,
                        time: currentTime,
                        quantum: renderQuantumSize
                    });
                }
            }
            registerProcessor("test\ud800", Processor);
            "#,
        )
        .await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();
        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (async function () {
                        const context = new OfflineAudioContext(1, 128, 48000);
                        const name = "test\ud800";
                        await context.audioWorklet.addModule("/processor.js");
                        try {
                            new AudioWorkletNode(context, name, { processorOptions: { callback() {} } });
                            throw new Error("Uncloneable options were accepted");
                        } catch (error) {
                            if (error.name !== "DataCloneError") throw error;
                        }
                        const options = {
                            numberOfInputs: 2,
                            numberOfOutputs: 2,
                            outputChannelCount: new Set([1, 2]),
                            channelCount: 1,
                            channelCountMode: "explicit",
                            channelInterpretation: "discrete",
                            parameterData: { "\ud800": 4, unknown: 9 },
                            processorOptions: { nested: { value: 5 } }
                        };
                        const node = new AudioWorkletNode(context, name, options);
                        options.processorOptions.nested.value = 99;
                        const parameters = node.parameters;
                        const parameter = parameters.get("\ud800");
                        if (!(parameters instanceof AudioParamMap) || !(parameter instanceof AudioParam) ||
                            node.parameters !== parameters || parameters.size !== 1 ||
                            Array.from(parameters.keys())[0] !== "\ud800" ||
                            parameters.get("\ufffd") !== undefined || parameters.has("unknown") ||
                            Reflect.set(node, "parameters", null) ||
                            Reflect.set(node, "port", null) ||
                            parameter.defaultValue !== 0.25 || parameter.value !== 1 ||
                            parameter.automationRate !== "k-rate") {
                            throw new Error("AudioParamMap was not initialized from the descriptor");
                        }
                        if (node.numberOfInputs !== 2 || node.numberOfOutputs !== 2 ||
                            node.channelCount !== 1 || node.channelCountMode !== "explicit" ||
                            node.channelInterpretation !== "discrete") {
                            throw new Error("AudioNode channel options were not applied");
                        }
                        const { data } = await new Promise(resolve => { node.port.onmessage = resolve; });
                        const received = data.options;
                        if (received.channelCount !== 1 || received.channelCountMode !== "explicit" ||
                            received.channelInterpretation !== "discrete" ||
                            received.outputChannelCount.join() !== "1,2" ||
                            received.processorOptions.nested.value !== 5 ||
                            received.parameterData["\ud800"] !== 4 ||
                            data.sampleRate !== 48000 || data.frame !== 0 || data.time !== 0 ||
                            data.quantum !== 128) {
                            throw new Error("Processor constructor received incorrect options or clock");
                        }
                        node.port.close();

                        const defaults = new AudioWorkletNode(context, name);
                        const message = await new Promise(resolve => { defaults.port.onmessage = resolve; });
                        defaults.port.close();
                        const optionsCopy = message.data.options;
                        if (Object.keys(optionsCopy).length !== 2 ||
                            optionsCopy.numberOfInputs !== 1 || optionsCopy.numberOfOutputs !== 1) {
                            throw new Error("Processor received extra options for default node channels");
                        }
                        globalThis.workletConstructionResult = "ok";
                    })().catch(error => { globalThis.workletConstructionResult = String(error); })
                    "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(typeof globalThis.workletConstructionResult === 'string')",
                    "AudioWorklet processor should receive its constructor options",
                )
                .await?;
                page_vm.vm_mut().eval("globalThis.workletConstructionResult")
            })
            .await
            .expect("AudioWorklet constructor test should run on owner lane");
        request_rx.await.expect("worklet module request");
        server.await.expect("worklet module server");
        assert_eq!(result, "ok");
    })
    .await;
}

#[tokio::test]
async fn audio_worklet_joined_add_module_resolves_after_top_level_throw() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, server) = spawn_shared_worker_script_capture_http_server(
            "registerProcessor('joined-before-throw', class extends AudioWorkletProcessor {}); throw new Error('top-level boom');",
        )
        .await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document url");
        let module_url = format!("{base_url}/worklet/joined-throw.js");
        let module_url_literal =
            serde_json::to_string(&module_url).expect("serialize worklet module URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(&format!(
                    r#"
                    (() => {{
                        globalThis.__audioWorkletJoinedThrowResult = null;
                        globalThis.__audioWorkletJoinedThrowDone = false;
                        const context = new AudioContext();
                        Promise.all([
                            context.audioWorklet.addModule({module_url_literal}),
                            context.audioWorklet.addModule({module_url_literal})
                        ]).then(
                            () => {{
                                try {{
                                    new AudioWorkletNode(context, "joined-before-throw");
                                    globalThis.__audioWorkletJoinedThrowResult = "loaded";
                                }} catch (error) {{
                                    globalThis.__audioWorkletJoinedThrowResult =
                                        "node-error:" + (error && error.message ? error.message : String(error));
                                }}
                                globalThis.__audioWorkletJoinedThrowDone = true;
                            }},
                            (error) => {{
                                globalThis.__audioWorkletJoinedThrowResult =
                                    "error:" + (error && error.message ? error.message : String(error));
                                globalThis.__audioWorkletJoinedThrowDone = true;
                            }}
                        );
                    }})()
                    "#
                ))?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(globalThis.__audioWorkletJoinedThrowDone === true)",
                    "joined AudioWorklet addModule should resolve after top-level evaluation throw",
                )
                .await?;
                page_vm
                    .vm_mut()
                    .eval("globalThis.__audioWorkletJoinedThrowResult")
            })
            .await
            .expect("joined AudioWorklet top-level throw test should run on owner lane");

        let _request = request_rx
            .await
            .expect("joined AudioWorklet top-level throw request should be captured");
        server
            .await
            .expect("joined AudioWorklet top-level throw server should finish");
        assert_eq!(result, "loaded");
    })
    .await;
}

#[tokio::test]
async fn audio_worklet_add_module_reuses_repeated_module_response() {
    run_page_vm_async_test(async move {
        let (base_url, request_count_rx, server) =
            spawn_audio_worklet_repeated_add_module_server().await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document url");
        let module_url = format!("{base_url}/worklet/entry.js");
        let module_url_literal =
            serde_json::to_string(&module_url).expect("serialize worklet module URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(&format!(
                    r#"
                    (() => {{
                        globalThis.__audioWorkletResult = null;
                        globalThis.__audioWorkletDone = false;
                        const context = new AudioContext();
                        Promise.all([
                            context.audioWorklet.addModule({module_url_literal}),
                            context.audioWorklet.addModule({module_url_literal})
                        ]).then(
                            () => {{
                                try {{
                                    new AudioWorkletNode(context, "cached");
                                    globalThis.__audioWorkletResult = "loaded";
                                }} catch (error) {{
                                    globalThis.__audioWorkletResult =
                                        "node-error:" + (error && error.message ? error.message : String(error));
                                }}
                                globalThis.__audioWorkletDone = true;
                            }},
                            (error) => {{
                                globalThis.__audioWorkletResult =
                                    "error:" + (error && error.message ? error.message : String(error));
                                globalThis.__audioWorkletDone = true;
                            }}
                        );
                    }})()
                    "#
                ))?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(globalThis.__audioWorkletDone === true)",
                    "repeated AudioWorklet addModule calls should join one module response",
                )
                .await?;
                page_vm.vm_mut().eval("globalThis.__audioWorkletResult")
            })
            .await
            .expect("repeated AudioWorklet addModule test should run on owner lane");

        let request_count = request_count_rx
            .await
            .expect("AudioWorklet repeated module request count");
        server
            .await
            .expect("AudioWorklet repeated module server should finish");
        assert_eq!(result, "loaded");
        assert_eq!(
            request_count, 1,
            "repeated AudioWorklet addModule calls should reuse the same module response"
        );
    })
    .await;
}

#[tokio::test]
async fn audio_worklet_add_module_reuses_failed_module_response() {
    run_page_vm_async_test(async move {
        let (base_url, request_count_rx, server) =
            spawn_audio_worklet_failed_repeated_add_module_server().await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document url");
        let module_url = format!("{base_url}/worklet/entry.js");
        let module_url_literal =
            serde_json::to_string(&module_url).expect("serialize worklet module URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(&format!(
                    r#"
                    (() => {{
                        globalThis.__audioWorkletFailedReuseResult = null;
                        globalThis.__audioWorkletFailedReuseDone = false;
                        const context = new AudioContext();
                        const observe = promise => promise.then(
                            () => "resolved",
                            error => "rejected:" + (error && error.name ? error.name : String(error))
                        );
                        (async () => {{
                            const first = await observe(context.audioWorklet.addModule({module_url_literal}));
                            const second = await observe(context.audioWorklet.addModule({module_url_literal}));
                            globalThis.__audioWorkletFailedReuseResult = `${{first}}|${{second}}`;
                            globalThis.__audioWorkletFailedReuseDone = true;
                        }})();
                    }})()
                    "#
                ))?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(globalThis.__audioWorkletFailedReuseDone === true)",
                    "failed AudioWorklet addModule calls should reuse failed module response",
                )
                .await?;
                page_vm
                    .vm_mut()
                    .eval("globalThis.__audioWorkletFailedReuseResult")
            })
            .await
            .expect("failed AudioWorklet addModule reuse test should run on owner lane");

        let request_count = request_count_rx
            .await
            .expect("AudioWorklet failed repeated module request count");
        server
            .await
            .expect("AudioWorklet failed repeated module server should finish");
        assert!(
            result.starts_with("rejected:"),
            "first failed AudioWorklet addModule should reject: {result}"
        );
        assert!(
            result.contains("|rejected:"),
            "second failed AudioWorklet addModule should reuse rejected response: {result}"
        );
        assert_eq!(
            request_count, 1,
            "failed AudioWorklet addModule calls should reuse the failed module response"
        );
    })
    .await;
}

#[tokio::test]
async fn audio_worklet_close_rejects_pending_add_module_response() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, release_tx, server) =
            spawn_audio_worklet_hanging_add_module_server().await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document url");
        let module_url = format!("{base_url}/worklet/entry.js");
        let module_url_literal =
            serde_json::to_string(&module_url).expect("serialize worklet module URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(&format!(
                    r#"
                    (() => {{
                        globalThis.__audioWorkletCloseResult = null;
                        globalThis.__audioWorkletCloseDone = false;
                        const context = new AudioContext();
                        globalThis.__audioWorkletCloseContext = context;
                        const first = context.audioWorklet.addModule({module_url_literal});
                        const second = context.audioWorklet.addModule({module_url_literal});
                        Promise.allSettled([first, second]).then(results => {{
                            if (first === second || results.some(result => result.status !== "rejected" || result.reason.name !== "AbortError")) {{
                                throw new Error("Every pending caller must independently reject on close");
                            }}
                            throw results[0].reason;
                        }}).then(
                            () => {{
                                globalThis.__audioWorkletCloseResult = "resolved";
                                globalThis.__audioWorkletCloseDone = true;
                            }},
                            (error) => {{
                                globalThis.__audioWorkletCloseResult = [
                                    error && error.name ? error.name : "",
                                    error && error.message ? error.message : String(error)
                                ].join(":");
                                globalThis.__audioWorkletCloseDone = true;
                            }}
                        );
                    }})()
                    "#
                ))?;
                let request_path = tokio::time::timeout(Duration::from_secs(2), request_rx)
                    .await
                    .expect("pending AudioWorklet module request should start before timeout")
                    .expect("pending AudioWorklet module request path should be sent");
                assert_eq!(request_path, "/worklet/entry.js");
                page_vm
                    .vm_mut()
                    .eval("void globalThis.__audioWorkletCloseContext.close()")?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(globalThis.__audioWorkletCloseDone === true)",
                    "AudioContext close should reject pending AudioWorklet addModule",
                )
                .await?;
                page_vm
                    .vm_mut()
                    .eval("globalThis.__audioWorkletCloseResult")
            })
            .await
            .expect("AudioWorklet close pending addModule test should run on owner lane");

        let _ = release_tx.send(());
        server
            .await
            .expect("AudioWorklet hanging module server should finish");
        assert!(
            result.starts_with("AbortError:"),
            "AudioContext close should reject pending addModule with AbortError: {result}"
        );
    })
    .await;
}

#[tokio::test]
async fn audio_worklet_add_module_credentials_omit_omits_script_cookies() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, server) = spawn_shared_worker_script_capture_http_server(
            "registerProcessor('credentials', class extends AudioWorkletProcessor {});",
        )
        .await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document url");
        let module_url = format!("{base_url}/worklet/credentials.js");
        let module_url_literal =
            serde_json::to_string(&module_url).expect("serialize worklet module URL");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(&format!(
                    r#"
                    (() => {{
                        document.cookie = "aw_module_cookie=sent; Path=/";
                        globalThis.__audioWorkletCredentialsResult = null;
                        globalThis.__audioWorkletCredentialsDone = false;
                        const context = new AudioContext();
                        context.audioWorklet.addModule({module_url_literal}, {{
                            credentials: "omit"
                        }}).then(
                            () => {{
                                globalThis.__audioWorkletCredentialsResult = "loaded";
                                globalThis.__audioWorkletCredentialsDone = true;
                            }},
                            (error) => {{
                                globalThis.__audioWorkletCredentialsResult =
                                    "error:" + (error && error.message ? error.message : String(error));
                                globalThis.__audioWorkletCredentialsDone = true;
                            }}
                        );
                    }})()
                    "#
                ))?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(globalThis.__audioWorkletCredentialsDone === true)",
                    "AudioWorklet addModule credentials=omit should settle",
                )
                .await?;
                page_vm
                    .vm_mut()
                    .eval("globalThis.__audioWorkletCredentialsResult")
            })
            .await
            .expect("AudioWorklet credentials test should run on owner lane");
        assert_eq!(result, "loaded");

        let request = request_rx
            .await
            .expect("AudioWorklet credentials test should capture request");
        server
            .await
            .expect("AudioWorklet credentials server should finish");
        assert!(
            !request.contains("aw_module_cookie=sent"),
            "credentials=omit must not send document cookie on AudioWorklet module fetch, request was:\n{request}"
        );
        assert!(
            request.to_ascii_lowercase().contains("sec-fetch-dest: audioworklet\r\n"),
            "AudioWorklet addModule must use the audioworklet fetch destination, request was:\n{request}"
        );
    })
    .await;
}

#[tokio::test]
async fn busy_worker_terminate_interrupts_execution_and_drops_queued_messages() {
    run_page_vm_async_test(async move {
        let mut page_vm = test_page_vm();
        let local_executor = page_vm.local_executor.clone();

        local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (() => {
                        globalThis.__busyWorkerDone = false;
                        globalThis.__busyWorkerLast = -1;
                        globalThis.__busyWorkerUnexpected = false;
                        const errors = globalThis.__busyWorkerErrors = [];
                        addEventListener("error", (event) => errors.push(event.message));
                        const source = `
                            onmessage = function() {
                                for (let i = 0; true; i++) {
                                    if (i % 1000 === 0) {
                                        postMessage(i);
                                    }
                                }
                            };
                        `;
                        const worker = new Worker("data:text/javascript," + encodeURIComponent(source));
                        worker.onerror = (event) => errors.push(event.message);
                        worker.onmessage = (event) => {
                            globalThis.__busyWorkerLast = event.data;
                            if (event.data >= 10000) {
                                worker.terminate();
                                worker.onmessage = () => {
                                    globalThis.__busyWorkerUnexpected = true;
                                };
                                setTimeout(() => {
                                    globalThis.__busyWorkerDone = true;
                                }, 100);
                            }
                        };
                        worker.postMessage("go");
                    })()
                    "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(globalThis.__busyWorkerDone === true)",
                    "busy worker terminate should complete",
                )
                .await?;
                let result = page_vm.vm_mut().eval(
                    "JSON.stringify({last: globalThis.__busyWorkerLast, unexpected: globalThis.__busyWorkerUnexpected, errors: globalThis.__busyWorkerErrors})",
                )?;
                assert_eq!(result, r#"{"last":10000,"unexpected":false,"errors":[]}"#);
                anyhow::Ok(())
            })
            .await
            .expect("busy worker terminate test should run on owner lane");
    })
    .await;
}

#[tokio::test]
async fn dedicated_worker_websocket_stays_off_page_network_output() {
    assert_worker_websocket_stays_off_page_network_output(false).await;
}

#[tokio::test]
async fn shared_worker_websocket_stays_off_page_network_output() {
    assert_worker_websocket_stays_off_page_network_output(true).await;
}

async fn assert_worker_websocket_stays_off_page_network_output(shared: bool) {
    run_page_vm_async_test(async move {
        let (url, server) = spawn_text_echo_websocket_server().await;
        let url_literal = serde_json::to_string(&url).expect("serialize WebSocket URL");
        let mut page_vm = test_page_vm();
        let local_executor = page_vm.local_executor.clone();

        local_executor
            .run(async move {
                let constructor = if shared { "SharedWorker" } else { "Worker" };
                let port = if shared { "worker.port" } else { "worker" };
                page_vm.vm_mut().eval(&format!(
                    r#"
                    (() => {{
                        globalThis.workerSocketResult = null;
                        const source = `
                            function roundTrip(reply) {{
                                const socket = new WebSocket({url_literal});
                                let echo;
                                socket.onopen = () => socket.send("worker-frame");
                                socket.onmessage = (event) => {{
                                    echo = event.data;
                                    socket.close(1000, "done");
                                }};
                                socket.onclose = (event) => reply({{
                                    echo, code: event.code, reason: event.reason, wasClean: event.wasClean
                                }});
                                socket.onerror = () => reply("socket error");
                            }}
                            if ({shared}) {{
                                onconnect = (event) => roundTrip((data) => event.ports[0].postMessage(data));
                            }} else {{
                                roundTrip((data) => postMessage(data));
                            }}
                        `;
                        const worker = new {constructor}("data:text/javascript," + encodeURIComponent(source));
                        const port = {port};
                        port.onmessage = (event) => {{ globalThis.workerSocketResult = event.data; }};
                        if ({shared}) port.start();
                    }})()
                    "#
                ))?;

                let done = "String(globalThis.workerSocketResult !== null)";
                let context = "Worker WebSocket round trip should complete";
                if shared {
                    drive_shared_worker_until_done(&mut page_vm, done, context).await?;
                } else {
                    drive_websocket_until_done(&mut page_vm, done, context).await?;
                }
                assert_eq!(
                    page_vm.vm_mut().eval("JSON.stringify(workerSocketResult)")?,
                    r#"{"echo":"worker-frame","code":1000,"reason":"done","wasClean":true}"#
                );

                let loader = page_vm.main_document_resource_loader();
                while page_vm
                    .run_one_oldest_ready_page_task_on_owner_lane_for_test(loader.request_client())
                    .await?
                {}
                let (records, frames, lifecycle) =
                    split_network_output_items(page_vm.vm_mut().take_network_output());
                assert!(records.iter().all(|record| record.resource_type() != SubresourceResourceType::WebSocket));
                assert!(frames.is_empty());
                assert!(lifecycle.is_empty());
                anyhow::Ok(())
            })
            .await
            .expect("Worker WebSocket test should run on owner lane");
        server.await.expect("Worker WebSocket server should finish");
    })
    .await;
}

#[tokio::test]
async fn shared_worker_indexed_db_roundtrips_opfs_handle() {
    run_page_vm_async_test(async move {
        let mut page_vm = test_page_vm();
        let indexed_db_manager = crate::new_test_indexed_db_manager();
        page_vm.vm_mut().set_indexed_db_manager(Some(
            crate::downgrade_indexed_db_manager(&indexed_db_manager),
        ));
        page_vm
            .vm_mut()
            .set_storage_bucket_store(
                moli_storage_service::new_test_storage_bucket_store(Some(&indexed_db_manager)),
            );
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (() => {
                        globalThis.__sharedWorkerMessages = [];
                        globalThis.__sharedWorkerDone = false;
                        const source = `
                            const request = request => new Promise((resolve, reject) => {
                                request.onsuccess = () => resolve(request.result);
                                request.onerror = () => reject(request.error);
                            });
                            const transaction = transaction => new Promise((resolve, reject) => {
                                transaction.oncomplete = () => resolve();
                                transaction.onabort = transaction.onerror = () => reject(transaction.error);
                            });
                            onconnect = event => {
                                const port = event.ports[0];
                                (async () => {
                                    const root = await navigator.storage.getDirectory();
                                    const file = await root.getFileHandle("shared-worker.txt", {
                                        create: true
                                    });
                                    const writer = await file.createWritable();
                                    await writer.write("shared durable bytes");
                                    await writer.close();

                                    const open = indexedDB.open("shared-worker-opfs-handles", 1);
                                    open.onupgradeneeded = () => open.result.createObjectStore("values");
                                    const db = await request(open);
                                    const writeTx = db.transaction("values", "readwrite");
                                    const writeDone = transaction(writeTx);
                                    await request(writeTx.objectStore("values").put(file, "handle"));
                                    await writeDone;
                                    const clone = await request(
                                        db.transaction("values").objectStore("values").get("handle")
                                    );
                                    port.postMessage(JSON.stringify({
                                        brand: clone instanceof FileSystemFileHandle,
                                        name: clone.name,
                                        distinct: clone !== file,
                                        syncAccessHandleConstructor:
                                          typeof FileSystemSyncAccessHandle,
                                        syncAccessHandleMethod:
                                          typeof FileSystemFileHandle.prototype
                                            .createSyncAccessHandle,
                                        sameEntry: await clone.isSameEntry(file),
                                        resolved: await root.resolve(clone),
                                        text: await (await clone.getFile()).text()
                                    }));
                                    db.close();
                                })().catch(error => {
                                    port.postMessage(
                                        "error:" + (error && error.name) + ":" +
                                            (error && error.message)
                                    );
                                });
                            };
                        `;
                        const scriptUrl = URL.createObjectURL(new Blob([source], {
                            type: "application/javascript"
                        }));
                        const worker = new SharedWorker(
                            scriptUrl,
                            "shared-worker-indexeddb-opfs-handle",
                        );
                        worker.port.onmessage = event => {
                            URL.revokeObjectURL(scriptUrl);
                            globalThis.__sharedWorkerMessages.push(event.data);
                            globalThis.__sharedWorkerDone = true;
                        };
                        worker.port.start();
                    })()
                    "#,
                )?;
                drive_shared_worker_probe(
                    &mut page_vm,
                    "SharedWorker IndexedDB OPFS handle round-trip should complete",
                )
                .await?;
                shared_worker_probe_messages(&mut page_vm)
            })
            .await
            .expect("SharedWorker IndexedDB OPFS test should run on owner lane");

        assert_eq!(
            result,
            r#"{"brand":true,"name":"shared-worker.txt","distinct":true,"syncAccessHandleConstructor":"undefined","syncAccessHandleMethod":"undefined","sameEntry":true,"resolved":["shared-worker.txt"],"text":"shared durable bytes"}"#
        );
    })
    .await;
}

#[tokio::test]
async fn shared_worker_websocket_connect_src_self_allows_same_host_ws() {
    run_page_vm_async_test(async move {
        let (base_url, server) = spawn_shared_worker_self_csp_websocket_server().await;
        let document_url = Url::parse(&format!("{base_url}/page.html")).expect("document url");
        let mut page_vm = test_page_vm_with_document_url(document_url);
        let local_executor = page_vm.local_executor.clone();

        local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (() => {
                        globalThis.__sharedWorkerWsSelfCspDone = false;
                        globalThis.__sharedWorkerWsSelfCspResult = null;
                        const worker = new SharedWorker(
                            "/sw.js",
                            "shared-worker-websocket-self-csp",
                        );
                        worker.onerror = (event) => {
                            globalThis.__sharedWorkerWsSelfCspResult = "worker-error:" + event.message;
                            globalThis.__sharedWorkerWsSelfCspDone = true;
                        };
                        worker.port.onmessage = (event) => {
                            globalThis.__sharedWorkerWsSelfCspResult = event.data;
                            globalThis.__sharedWorkerWsSelfCspDone = true;
                        };
                        worker.port.start();
                    })()
                    "#,
                )?;
                drive_shared_worker_until_done(
                    &mut page_vm,
                    "String(globalThis.__sharedWorkerWsSelfCspDone === true)",
                    "SharedWorker WebSocket connect-src self message should arrive",
                )
                .await?;
                assert_eq!(
                    page_vm
                        .vm_mut()
                        .eval("globalThis.__sharedWorkerWsSelfCspResult")?,
                    "shared-worker-self-csp"
                );
                anyhow::Ok(())
            })
            .await
            .expect("shared worker websocket self CSP test should run on owner lane");

        server
            .await
            .expect("shared worker websocket self CSP server should finish");
    })
    .await;
}

#[tokio::test]
async fn shared_worker_message_port_wasm_module_cross_agent_cluster_fires_messageerror() {
    run_page_vm_async_test(async move {
        let mut page_vm = test_page_vm();
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (() => {
                        const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
                        const workerSource = `
                            const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
                            const module = new WebAssembly.Module(bytes);
                            onconnect = (event) => {
                                const port = event.ports[0];
                                port.onmessage = (event) => {
                                    if (event.data === "send-module-to-page") {
                                        port.postMessage(module);
                                    } else {
                                        port.postMessage(
                                            "unexpected-message:" + (event.data instanceof WebAssembly.Module)
                                        );
                                    }
                                };
                                port.onmessageerror = (event) => {
                                    port.postMessage("shared-messageerror:" + (event.data === null));
                                };
                                port.start();
                                port.postMessage("ready");
                            };
                        `;
                        const worker = new SharedWorker(
                            "data:text/javascript," + encodeURIComponent(workerSource),
                            "wasm-agent-cluster-messageerror",
                        );
                        const module = new WebAssembly.Module(bytes);
                        globalThis.__sharedWorkerMessages = [];
                        globalThis.__sharedWorkerDone = false;
                        worker.port.onmessage = (event) => {
                            globalThis.__sharedWorkerMessages.push("message:" + event.data);
                            if (event.data === "ready") {
                                worker.port.postMessage(module);
                            } else if (event.data === "shared-messageerror:true") {
                                worker.port.postMessage("send-module-to-page");
                            } else {
                                globalThis.__sharedWorkerDone = true;
                            }
                        };
                        worker.port.onmessageerror = (event) => {
                            globalThis.__sharedWorkerMessages.push("messageerror:" + (event.data === null));
                            globalThis.__sharedWorkerDone = true;
                        };
                        worker.port.start();
                    })()
                    "#,
                )?;
                drive_shared_worker_probe(
                    &mut page_vm,
                    "SharedWorker WebAssembly.Module cross-agent messageerror should complete",
                )
                .await?;
                shared_worker_probe_messages(&mut page_vm)
            })
            .await
            .expect("SharedWorker wasm module messageerror test should run on owner lane");

        assert_eq!(
            result,
            "message:ready|message:shared-messageerror:true|messageerror:true"
        );
    })
    .await;
}

#[tokio::test]
async fn worker_arraybuffer_round_trip_supports_dataview_in_page_vm() {
    run_page_vm_async_test(async move {
            let mut page_vm = test_page_vm();
            let local_executor = page_vm.local_executor.clone();

            let result = local_executor
                .run(async move {
                    page_vm.vm_mut().eval(
                        r#"
                        (() => {
                            globalThis.__workerResult = null;
                            globalThis.__workerDone = false;
                            const worker = new Worker(
                                "data:text/javascript;base64,b25tZXNzYWdlID0gZnVuY3Rpb24oZXZlbnQpIHsgY29uc3QgdmlldyA9IG5ldyBEYXRhVmlldyhldmVudC5kYXRhKTsgcG9zdE1lc3NhZ2UobmV3IFVpbnQ4QXJyYXkoW3ZpZXcuZ2V0VWludDgoMCkgKyAxLCB2aWV3LmdldFVpbnQ4KDEpICsgMV0pKTsgfTs="
                            );
                            worker.onmessage = (event) => {
                                globalThis.__workerResult = [
                                    event.data.constructor.name,
                                    event.data.length,
                                    Array.from(event.data).join(','),
                                    String(event.data.buffer instanceof ArrayBuffer)
                                ].join('|');
                                globalThis.__workerDone = true;
                            };
                            worker.postMessage(new Uint8Array([40, 41]).buffer);
                        })()
                        "#,
                    )?;
                    drive_websocket_until_done(
                        &mut page_vm,
                        "String(globalThis.__workerDone === true)",
                        "worker ArrayBuffer round-trip should complete",
                    )
                    .await?;
                    page_vm.vm_mut().eval("globalThis.__workerResult")
                })
                .await
                .expect("worker ArrayBuffer round-trip test should run on owner lane");

            assert_eq!(result, "Uint8Array|2|41,42|true");
        })
        .await;
}

#[tokio::test]
async fn worker_resizable_arraybuffer_transfers_preserve_tracking_views() {
    run_page_vm_async_test(async move {
        let mut page_vm = test_page_vm();
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (() => {
                        globalThis.__workerResizableTransferResult = null;
                        globalThis.__workerResizableTransferDone = false;
                        const worker = new Worker(
                            "data:text/javascript,onmessage = (event) => postMessage(event.data, event.data.transfer);"
                        );
                        const direct = new ArrayBuffer(16, { maxByteLength: 1024 });
                        const fixed = new Uint8Array([17]).buffer;
                        const typedBuffer = new ArrayBuffer(16, { maxByteLength: 1024 });
                        const dataViewBuffer = new ArrayBuffer(16, { maxByteLength: 1024 });
                        new Uint8Array(direct)[0] = 7;
                        const typed = new Uint8Array(typedBuffer);
                        typed[0] = 11;
                        const dataView = new DataView(dataViewBuffer);
                        dataView.setUint8(0, 13);
                        worker.onmessage = (event) => {
                            const directCopy = event.data.direct;
                            const fixedCopy = event.data.fixed;
                            const typedCopy = event.data.typed;
                            const dataViewCopy = event.data.dataView;
                            const detached = [
                                direct.byteLength,
                                fixed.byteLength,
                                typedBuffer.byteLength,
                                dataViewBuffer.byteLength,
                            ].join(',');
                            const directBefore = [
                                directCopy.byteLength,
                                directCopy.maxByteLength,
                                directCopy.resizable,
                                new Uint8Array(directCopy)[0],
                            ].join(',');
                            const typedBefore = [
                                typedCopy.byteLength,
                                typedCopy.buffer.maxByteLength,
                                typedCopy.buffer.resizable,
                                typedCopy[0],
                            ].join(',');
                            const dataViewBefore = [
                                dataViewCopy.byteLength,
                                dataViewCopy.buffer.maxByteLength,
                                dataViewCopy.buffer.resizable,
                                dataViewCopy.getUint8(0),
                            ].join(',');
                            directCopy.resize(32);
                            typedCopy.buffer.resize(32);
                            dataViewCopy.buffer.resize(32);
                            globalThis.__workerResizableTransferResult = [
                                detached,
                                `${directBefore},${directCopy.byteLength}`,
                                `${fixedCopy.byteLength},${new Uint8Array(fixedCopy)[0]}`,
                                `${typedBefore},${typedCopy.byteLength}`,
                                `${dataViewBefore},${dataViewCopy.byteLength}`,
                            ].join('|');
                            worker.terminate();
                            globalThis.__workerResizableTransferDone = true;
                        };
                        const transfer = [direct, fixed, typedBuffer, dataViewBuffer];
                        worker.postMessage(
                            { direct, fixed, typed, dataView, transfer },
                            transfer,
                        );
                    })()
                    "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(globalThis.__workerResizableTransferDone === true)",
                    "worker resizable ArrayBuffer transfer should complete",
                )
                .await?;
                page_vm
                    .vm_mut()
                    .eval("globalThis.__workerResizableTransferResult")
            })
            .await
            .expect("worker resizable ArrayBuffer transfer test should run on owner lane");

        assert_eq!(
            result,
            "0,0,0,0|16,1024,true,7,32|1,17|16,1024,true,11,32|16,1024,true,13,32"
        );
    })
    .await;
}

#[tokio::test]
async fn worker_arraybuffer_from_worker_arrives_as_arraybuffer_in_page_vm() {
    run_page_vm_async_test(async move {
            let mut page_vm = test_page_vm();
            let local_executor = page_vm.local_executor.clone();

            let result = local_executor
                .run(async move {
                    page_vm.vm_mut().eval(
                        r#"
                        (() => {
                            globalThis.__workerResult = null;
                            globalThis.__workerDone = false;
                            const worker = new Worker(
                                "data:text/javascript;base64,cG9zdE1lc3NhZ2UobmV3IFVpbnQ4QXJyYXkoWzcsIDgsIDldKS5idWZmZXIpOw=="
                            );
                            worker.onmessage = (event) => {
                                globalThis.__workerResult = [
                                    event.data.constructor.name,
                                    event.data.byteLength,
                                    Array.from(new Uint8Array(event.data)).join(',')
                                ].join('|');
                                globalThis.__workerDone = true;
                            };
                        })()
                        "#,
                    )?;
                    drive_websocket_until_done(
                        &mut page_vm,
                        "String(globalThis.__workerDone === true)",
                        "worker ArrayBuffer delivery should complete",
                    )
                    .await?;
                    page_vm.vm_mut().eval("globalThis.__workerResult")
                })
                .await
                .expect("worker ArrayBuffer delivery test should run on owner lane");

            assert_eq!(result, "ArrayBuffer|3|7,8,9");
        })
        .await;
}

#[tokio::test]
async fn worker_messageport_transfer_from_window_to_worker_round_trips_messages() {
    run_page_vm_async_test(async move {
            let mut page_vm = test_page_vm();
            let local_executor = page_vm.local_executor.clone();

            let result = local_executor
                .run(async move {
                    page_vm.vm_mut().eval(
                        r#"
                        (() => {
                            globalThis.__messagePortResult = null;
                            globalThis.__messagePortDone = false;
                            const worker = new Worker(
                                "data:text/javascript,onmessage = (event) => { if (event.data === 'connect') { const port = event.ports[0]; port.onmessage = (messageEvent) => { port.postMessage(`pong:${messageEvent.data}`); }; postMessage('worker-ready'); } };"
                            );
                            const channel = new MessageChannel();
                            channel.port1.onmessage = (event) => {
                                globalThis.__messagePortResult = [
                                    event.data,
                                    String(worker !== null),
                                ].join('|');
                                globalThis.__messagePortDone = true;
                            };
                            worker.onmessage = (event) => {
                                if (event.data === 'worker-ready') {
                                    channel.port1.postMessage('ping');
                                }
                            };
                            worker.postMessage('connect', [channel.port2]);
                        })()
                        "#,
                    )?;
                    drive_websocket_until_done(
                        &mut page_vm,
                        "String(globalThis.__messagePortDone === true)",
                        "worker MessagePort transfer from window should complete",
                    )
                    .await?;
                    page_vm.vm_mut().eval("globalThis.__messagePortResult")
                })
                .await
                .expect("worker MessagePort transfer test should run on owner lane");

            assert_eq!(result, "pong:ping|true");
        })
        .await;
}

#[tokio::test]
async fn worker_messageport_transfer_uses_intrinsic_prototype_after_global_deletion() {
    run_page_vm_async_test(async move {
        let mut page_vm = test_page_vm();
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                    (() => {
                        globalThis.__messagePortIntrinsicResult = null;
                        globalThis.__messagePortIntrinsicDone = false;
                        const worker = new Worker(
                            "data:text/javascript,onmessage = (event) => postMessage(event.data, event.data.transfer);"
                        );
                        const { port1 } = new MessageChannel();
                        const messagePortInterface = globalThis.MessagePort;
                        delete globalThis.MessagePort;
                        worker.onmessage = (event) => {
                            const transferred = event.data.data;
                            globalThis.__messagePortIntrinsicResult = [
                                transferred instanceof messagePortInterface,
                                Object.getPrototypeOf(transferred) === messagePortInterface.prototype,
                                typeof globalThis.MessagePort,
                            ].join('|');
                            globalThis.MessagePort = messagePortInterface;
                            transferred.close();
                            worker.terminate();
                            globalThis.__messagePortIntrinsicDone = true;
                        };
                        worker.postMessage({ data: port1, transfer: [port1] }, [port1]);
                    })()
                    "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(globalThis.__messagePortIntrinsicDone === true)",
                    "worker MessagePort transfer should not depend on the global constructor",
                )
                .await?;
                page_vm
                    .vm_mut()
                    .eval("globalThis.__messagePortIntrinsicResult")
            })
            .await
            .expect("worker MessagePort intrinsic prototype test should run on owner lane");

        assert_eq!(result, "true|true|undefined");
    })
    .await;
}

#[tokio::test]
async fn worker_messageport_close_cancels_same_task_queued_messages() {
    run_page_vm_async_test(async move {
        let mut page_vm = test_page_vm();
        let local_executor = page_vm.local_executor.clone();

        let result = local_executor
            .run(async move {
                page_vm.vm_mut().eval(
                    r#"
                        (() => {
                            globalThis.__messagePortCloseRaceResult = null;
                            globalThis.__messagePortCloseRaceDone = false;
                            const worker = new Worker(
                                "data:text/javascript," + encodeURIComponent(`
                                onmessage = (event) => {
                                  if (event.data !== 'connect') {
                                    return;
                                  }
                                  const port = event.ports[0];
                                  const messages = [];
                                  port.onmessage = (messageEvent) => {
                                    messages.push(messageEvent.data);
                                    if (messageEvent.data === 'first') {
                                      port.close();
                                      setTimeout(() => postMessage(messages.join('|')), 150);
                                    }
                                  };
                                };
                                `)
                            );
                            const channel = new MessageChannel();
                            worker.onmessage = (event) => {
                                globalThis.__messagePortCloseRaceResult = event.data;
                                worker.terminate();
                                channel.port1.close();
                                globalThis.__messagePortCloseRaceDone = true;
                            };
                            // Queue both messages before transferring the receiving
                            // port. One task on this agent does not stop the worker
                            // from handling 'first' and closing an already-transferred
                            // port before 'second' is enqueued.
                            channel.port1.postMessage('first');
                            channel.port1.postMessage('second');
                            worker.postMessage('connect', [channel.port2]);
                        })()
                        "#,
                )?;
                drive_websocket_until_done(
                    &mut page_vm,
                    "String(globalThis.__messagePortCloseRaceDone === true)",
                    "worker MessagePort close cancellation test should complete",
                )
                .await?;
                page_vm
                    .vm_mut()
                    .eval("globalThis.__messagePortCloseRaceResult")
            })
            .await
            .expect("worker MessagePort close queue test should run on owner lane");

        assert_eq!(result, "first");
    })
    .await;
}

#[tokio::test]
async fn worker_owned_messageport_start_and_onmessage_activation_work() {
    run_page_vm_async_test(async move {
            let mut page_vm = test_page_vm();
            let local_executor = page_vm.local_executor.clone();

            let result = local_executor
                .run(async move {
                    page_vm.vm_mut().eval(
                        r#"
                        (() => {
                            globalThis.__messagePortStartResult = [];
                            globalThis.__messagePortStartDone = false;
                            const worker = new Worker(
                                "data:text/javascript," + encodeURIComponent(`
                                let listenerPort = null;
                                const listenerMessages = [];
                                onmessage = (event) => {
                                  if (event.data === 'listener-connect') {
                                    listenerPort = event.ports[0];
                                    listenerPort.addEventListener('message', (messageEvent) => {
                                      listenerMessages.push(messageEvent.data);
                                      postMessage({
                                        kind: 'listener-result',
                                        beforeStart,
                                        data: listenerMessages.join('|')
                                      });
                                    });
                                    postMessage({ kind: 'listener-ready' });
                                    return;
                                  }
                                  if (event.data === 'start-listener') {
                                    beforeStart = listenerMessages.length;
                                    listenerPort.start();
                                    return;
                                  }
                                  if (event.data === 'onmessage-connect') {
                                    const port = event.ports[0];
                                    port.onmessage = (messageEvent) => {
                                      postMessage({
                                        kind: 'onmessage-result',
                                        data: messageEvent.data
                                      });
                                    };
                                    postMessage({ kind: 'onmessage-ready' });
                                  }
                                };
                                let beforeStart = -1;
                                `)
                            );
                            const listenerChannel = new MessageChannel();
                            const onmessageChannel = new MessageChannel();
                            worker.onmessage = (event) => {
                                if (event.data.kind === 'listener-ready') {
                                    listenerChannel.port1.postMessage('queued');
                                    setTimeout(() => {
                                        worker.postMessage('start-listener');
                                    }, 0);
                                    return;
                                }
                                if (event.data.kind === 'listener-result') {
                                    globalThis.__messagePortStartResult.push(
                                        `listener:${event.data.beforeStart}:${event.data.data}`
                                    );
                                    worker.postMessage('onmessage-connect', [onmessageChannel.port2]);
                                    return;
                                }
                                if (event.data.kind === 'onmessage-ready') {
                                    onmessageChannel.port1.postMessage('auto');
                                    return;
                                }
                                if (event.data.kind === 'onmessage-result') {
                                    globalThis.__messagePortStartResult.push(
                                        `onmessage:${event.data.data}`
                                    );
                                    worker.terminate();
                                    listenerChannel.port1.close();
                                    onmessageChannel.port1.close();
                                    globalThis.__messagePortStartDone = true;
                                }
                            };
                            worker.postMessage('listener-connect', [listenerChannel.port2]);
                        })()
                        "#,
                    )?;
                    drive_websocket_until_done(
                        &mut page_vm,
                        "String(globalThis.__messagePortStartDone === true)",
                        "worker MessagePort start/onmessage activation should complete",
                    )
                    .await?;
                    page_vm.vm_mut().eval("globalThis.__messagePortStartResult.join('|')")
                })
                .await
                .expect("worker MessagePort activation test should run on owner lane");

            assert_eq!(result, "listener:0:queued|onmessage:auto");
        })
        .await;
}

#[tokio::test]
async fn worker_owned_messageport_options_transfer_null_clone_path_responds() {
    run_page_vm_async_test(async move {
            let mut page_vm = test_page_vm();
            let local_executor = page_vm.local_executor.clone();

            let result = local_executor
                .run(async move {
                    page_vm.vm_mut().eval(
                        r#"
                        (() => {
                            globalThis.__messagePortOptionsResult = [];
                            globalThis.__messagePortOptionsDone = false;
                            function nextPortMessage(port, predicate) {
                                port.start();
                                return new Promise((resolve) => {
                                    function onmessage(event) {
                                        if (predicate && !predicate(event.data)) {
                                            return;
                                        }
                                        port.removeEventListener('message', onmessage);
                                        resolve(event);
                                    }
                                    port.addEventListener('message', onmessage);
                                });
                            }
                            async function run() {
                            const worker = new Worker(
                                "data:text/javascript," + encodeURIComponent(`
                                onmessage = function (event) {
                                  if (event.data !== 'connect') {
                                    return;
                                  }
                                  const port = event.ports[0];
                                  port.onmessage = function (messageEvent) {
                                    if (messageEvent.data === 'plain') {
                                      port.postMessage({
                                        kind: 'plain',
                                        portsLength: messageEvent.ports.length
                                      });
                                      return;
                                    }
                                    const buffer = messageEvent.data.buffer;
                                    port.postMessage({
                                      kind: 'clone',
                                      isArrayBuffer: buffer instanceof ArrayBuffer,
                                      byteLength: buffer.byteLength,
                                      bytes: Array.from(new Uint8Array(buffer)).join(','),
                                      portsLength: messageEvent.ports.length
                                    });
                                  };
                                  postMessage({ kind: 'ready' });
                                };
                                `)
                            );
                            const channel = new MessageChannel();
                            const ready = new Promise((resolve) => {
                                worker.onmessage = (event) => {
                                    if (event.data.kind === 'ready') {
                                        resolve(event);
                                    }
                                };
                            });
                            worker.postMessage('connect', [channel.port2]);
                            await ready;
                            globalThis.__messagePortOptionsResult.push('ready');
                            const plain = nextPortMessage(channel.port1, (data) => data && data.kind === 'plain');
                            channel.port1.postMessage('plain', {});
                            const plainEvent = await plain;
                            globalThis.__messagePortOptionsResult.push(
                                `plain:${plainEvent.data.portsLength}`
                            );
                            const buffer = new Uint8Array([9, 10]).buffer;
                            const clone = nextPortMessage(channel.port1, (data) => data && data.kind === 'clone');
                            channel.port1.postMessage(
                                { kind: 'clone', buffer },
                                { transfer: null }
                            );
                            globalThis.__messagePortOptionsResult.push(
                                `attached:${buffer.byteLength}`
                            );
                            const event = await clone;
                            globalThis.__messagePortOptionsResult.push(
                                [
                                    'clone',
                                    event.data.isArrayBuffer,
                                    event.data.byteLength,
                                    event.data.bytes,
                                    event.data.portsLength,
                                ].join(':')
                            );
                            worker.terminate();
                            channel.port1.close();
                            globalThis.__messagePortOptionsDone = true;
                            }
                            run().catch((error) => {
                                globalThis.__messagePortOptionsResult.push(`error:${error && error.message}`);
                            });
                        })()
                        "#,
                    )?;
                    drive_websocket_until_done(
                        &mut page_vm,
                        "String(globalThis.__messagePortOptionsDone === true)",
                        "worker MessagePort options transfer:null clone path should complete",
                    )
                    .await?;
                    page_vm
                        .vm_mut()
                        .eval("globalThis.__messagePortOptionsResult.join('|')")
                })
                .await
                .expect("worker MessagePort options transfer:null test should run on owner lane");

            assert_eq!(result, "ready|plain:0|attached:2|clone:true:2:9,10:0");
        })
        .await;
}

#[tokio::test]
async fn worklet_module_promises_preserve_independent_native_waiters() {
    run_page_vm_async_test(async move {
        let mut page_vm = test_page_vm_with_document_url(Url::parse("https://worklet-promises.test/").unwrap());
        let local_executor = page_vm.local_executor.clone();
        let result = local_executor.run(async move {
            page_vm.vm_mut().eval(&format!("({}).then(value => globalThis.__workletDone = value, error => globalThis.__workletDone = String(error));", include_str!("../../../../script_vm/tests/worklet_module_promises.js")))?;
            drive_websocket_until_done(&mut page_vm, "String(globalThis.__workletDone !== undefined)", "Worklet module waiters should settle").await?;
            page_vm.vm_mut().eval("JSON.stringify(__nodeReplacementResults.failures)")
        }).await.expect("Worklet module fixture should complete");
        assert_eq!(result, "[]");
    }).await;
}

#[tokio::test]
async fn borrowed_worklet_add_module_uses_receiver_document_base() {
    run_page_vm_async_test(async move {
        let (base_url, request_rx, server) = spawn_shared_worker_script_capture_http_server(
            "registerProcessor('receiver-base', class extends AudioWorkletProcessor {});",
        ).await;
        let mut page_vm = test_page_vm_with_document_url(Url::parse(&format!("{base_url}/main/page.html")).unwrap());
        let base = serde_json::to_string(&format!("{base_url}/worklet/")).unwrap();
        let local_executor = page_vm.local_executor.clone();
        let result = local_executor.run(async move {
            page_vm.vm_mut().eval(&format!(r#"
                const frame = document.createElement('iframe'); document.body.append(frame);
                const other = frame.contentWindow;
                const base = other.document.createElement('base'); base.href = {base}; other.document.head.append(base);
                const context = new other.AudioContext();
                Worklet.prototype.addModule.call(context.audioWorklet, 'entry.js').then(() => {{
                    globalThis.__receiverBaseResult = String(new other.AudioWorkletNode(context, 'receiver-base') instanceof other.AudioWorkletNode);
                    return context.close();
                }}).catch(error => globalThis.__receiverBaseResult = String(error));
            "#))?;
            drive_websocket_until_done(&mut page_vm, "String(globalThis.__receiverBaseResult !== undefined)", "borrowed addModule should settle").await?;
            page_vm.vm_mut().eval("__receiverBaseResult")
        }).await.expect("receiver base URL test should complete");
        assert_eq!(result, "true");
        let request = request_rx.await.expect("module request");
        assert!(request.starts_with("GET /worklet/entry.js "), "{request}");
        server.await.expect("server should finish");
    }).await;
}

#[tokio::test]
async fn audio_worklet_loading_and_ports_ignore_replaced_global_constructors() {
    run_page_vm_async_test(async move {
        let mut page_vm = test_page_vm_with_document_url(Url::parse("https://worklet-constructors.test/").unwrap());
        let local_executor = page_vm.local_executor.clone();
        let result = local_executor.run(async move {
            page_vm.vm_mut().eval(r#"
                (async () => {
                    const context = new AudioContext();
                    const reads = [];
                    for (const key of ["Worker", "MessageChannel"]) {
                        Object.defineProperty(globalThis, key, { configurable: true, get() {
                            reads.push(key);
                            throw new Error(key);
                        } });
                    }
                    const source = 'registerProcessor("intrinsics", class extends AudioWorkletProcessor {});';
                    await context.audioWorklet.addModule('data:text/javascript,' + encodeURIComponent(source));
                    const node = new AudioWorkletNode(context, 'intrinsics');
                    return [node.port instanceof MessagePort, reads.length].join('|');
                })().then(value => globalThis.workletResult = value,
                          error => globalThis.workletResult = String(error));
            "#)?;
            drive_websocket_until_done(&mut page_vm, "String(globalThis.workletResult !== undefined)", "Worklet construction should settle").await?;
            page_vm.vm_mut().eval("workletResult")
        }).await.expect("Worklet construction fixture should finish");
        assert_eq!(result, "true|0");
    }).await;
}

#[tokio::test]
async fn audio_worklet_equivalent_relative_paths_share_a_module_request() {
    run_page_vm_async_test(async move {
        let (base, requests, server) = spawn_audio_worklet_repeated_add_module_server().await;
        let document = Url::parse(&format!("{base}/pages/test.html")).unwrap();
        let mut page = test_page_vm_with_document_url(document);
        let executor = page.local_executor.clone();
        let result = executor
            .run(async move {
                page.vm_mut().eval(
                    r#"
                const ctx = new AudioContext();
                globalThis.outcome = 'pending';
                Promise.all([
                    ctx.audioWorklet.addModule('../worklet/./entry.js'),
                    ctx.audioWorklet.addModule('/worklet/entry.js')
                ]).then(() => { outcome = 'loaded'; }, e => { outcome = e.name; });
            "#,
                )?;
                drive_websocket_until_done(
                    &mut page,
                    "String(outcome !== 'pending')",
                    "equivalent worklet URLs should settle",
                )
                .await?;
                page.vm_mut().eval("outcome")
            })
            .await
            .unwrap();
        assert_eq!(result, "loaded");
        assert_eq!(requests.await.unwrap(), 1);
        server.await.unwrap();
    })
    .await;
}
