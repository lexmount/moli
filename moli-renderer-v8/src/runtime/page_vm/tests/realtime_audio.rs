use super::*;
use moli_audio::dsp::realtime::{Device, Output, install_output};
use std::cell::RefCell;

thread_local! {
    static STREAM: RefCell<Option<Output>> = const { RefCell::new(None) };
}

struct TestDevice;

impl Device for TestDevice {
    fn set_playing(&self, _: bool) {}
}

impl Drop for TestDevice {
    fn drop(&mut self) {
        STREAM.with(|stream| stream.borrow_mut().take());
    }
}

fn render() -> Vec<f32> {
    let mut frames = vec![0.0; 2048];
    STREAM.with(|stream| stream.borrow_mut().as_mut().unwrap().render(&mut frames));
    frames
}

fn install_test_output() {
    // Pull real output blocks deterministically without opening the CI machine's speakers.
    install_output(|_, output| {
        STREAM.with(|stream| stream.replace(Some(output)));
        Some(Box::new(TestDevice))
    });
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_audio_decodes_mixes_and_retires_buffer_sources() {
    install_test_output();
    run_page_vm_async_test(async {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let (mut page, _resources, _wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://web-audio.test/")?,
        );
        page.vm_mut().eval(
            r#"
            globalThis.ready = false;
            globalThis.ended = 0;
            const ctx = new AudioContext();
            (async () => {
                const header = "524946462408000057415645666d74201000000001000100"
                             + "44ac000088580100020010006461746100080000";
                const bytes = new Uint8Array(44 + 2048);
                bytes.set(header.match(/../g).map(s => parseInt(s, 16)));
                new Int16Array(bytes.buffer, 44).fill(16384, 512);
                let success;
                const decoded = ctx.decodeAudioData(bytes.buffer, result => { success = result; });
                if (bytes.byteLength !== 0) throw Error("input not transferred");
                const clip = await decoded;
                if (clip !== success || clip.length !== 1024 || clip.numberOfChannels !== 1)
                    throw Error("invalid buffer");
                const bad = await ctx.decodeAudioData(new ArrayBuffer(10)).catch(e => e.name);
                if (bad !== "EncodingError") throw Error("invalid input did not reject");
                const gain = ctx.createGain();
                gain.gain.value = 0;
                gain.connect(ctx.destination);
                const music = ctx.createBufferSource();
                music.buffer = clip;
                music.loop = true;
                music.loopStart = 512 / ctx.sampleRate;
                music.loopEnd = clip.duration;
                music.connect(gain);
                music.start(0, music.loopStart);
                gain.gain.setValueAtTime(0.25, ctx.currentTime);
                const voice = ctx.createBufferSource();
                voice.buffer = clip;
                voice.playbackRate.value = 2;
                voice.connect(ctx.destination);
                voice.addEventListener("ended", () => ended++);
                voice.start(0, 512 / ctx.sampleRate, 256 / ctx.sampleRate);
                // Existing sources keep their acquired samples across a JS write.
                clip.getChannelData(0).fill(0);
                await ctx.suspend();
                ready = true;
            })().catch(e => { ready = String(e); });
        "#,
        )?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while page.vm_mut().eval("String(ready)")? == "false" {
            let _ = page
                .run_one_oldest_ready_page_task_on_owner_lane_for_test(&loader)
                .await?;
            anyhow::ensure!(Instant::now() < deadline, "decode did not settle");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(page.vm_mut().eval("String(ready)")?, "true");
        assert_eq!(page.vm_mut().eval("ctx.state")?, "suspended");
        assert!(render().iter().all(|&s| s == 0.0));
        page.vm_mut().eval("ctx.resume(); void 0")?;
        let frames = render();
        assert!(frames.contains(&0.625), "voice should mix over the loop");
        assert_eq!(&frames[frames.len() - 2..], &[0.125; 2]);
        while page.vm_mut().eval("String(ended)")? == "0" {
            let _ = page
                .run_one_oldest_ready_page_task_on_owner_lane_for_test(&loader)
                .await?;
            anyhow::ensure!(Instant::now() < deadline, "ended did not fire");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(page.vm_mut().eval("String(ended)")?, "1");
        assert!(render().iter().all(|&s| s == 0.125));
        assert_eq!(page.vm_mut().eval("ctx.close(); ctx.state")?, "closed");
        STREAM.with(|stream| assert!(stream.borrow().is_none()));
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("realtime Web Audio owner tasks");
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_audio_drains_reverb_after_the_source_has_ended() {
    install_test_output();
    run_page_vm_async_test(async {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let (mut page, _resources, _wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://web-audio.test/")?,
        );
        page.vm_mut().eval(
            r#"
            globalThis.ended = 0;
            const ctx = new AudioContext();
            const compressor = ctx.createDynamicsCompressor();
            compressor.connect(ctx.destination);
            const reverb = ctx.createConvolver();
            const response = ctx.createBuffer(2, 2048, ctx.sampleRate);
            response.getChannelData(0)[1400] = 0.5;
            response.getChannelData(1)[1600] = 0.5;
            reverb.normalize = false;
            reverb.buffer = response;
            reverb.connect(compressor);
            const source = ctx.createBufferSource();
            source.buffer = ctx.createBuffer(1, 4096, ctx.sampleRate);
            source.buffer.getChannelData(0).fill(0.25);
            source.connect(compressor);
            source.connect(reverb);
            source.addEventListener("ended", () => ended++);
            source.start();
            source.stop(ctx.currentTime + 32 / ctx.sampleRate);
        "#,
        )?;
        let dry = render();
        assert!(dry.iter().any(|&s| s > 0.01));
        assert!(dry[1500..].iter().all(|s| s.abs() < 0.0001));
        let deadline = Instant::now() + Duration::from_secs(15);
        while page.vm_mut().eval("String(ended)")? == "0" {
            let _ = page
                .run_one_oldest_ready_page_task_on_owner_lane_for_test(&loader)
                .await?;
            anyhow::ensure!(Instant::now() < deadline, "source did not end");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let wet = render();
        assert!(
            wet.as_chunks::<2>()
                .0
                .iter()
                .any(|s| s[0] > 0.01 && s[1].abs() < 0.0001)
        );
        assert!(
            wet.as_chunks::<2>()
                .0
                .iter()
                .any(|s| s[1] > 0.01 && s[0].abs() < 0.0001)
        );
        render();
        render();
        while STREAM.with(|stream| stream.borrow().is_some()) {
            let _ = page
                .run_one_oldest_ready_page_task_on_owner_lane_for_test(&loader)
                .await?;
            anyhow::ensure!(Instant::now() < deadline, "device still open after reverb");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(page.vm_mut().eval("String(ended)")?, "1");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("realtime Web Audio tail");
}
