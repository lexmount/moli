//! Desktop Web Audio output. miniaudio converts the context's stereo float
//! stream to the default device's hardware rate, format and channel layout.
use miniaudio::{Device, DeviceConfig, DeviceType, Format};
use moli_audio::dsp::realtime::{self, Output};

struct Playback(Device);

impl realtime::Device for Playback {
    fn set_playing(&self, playing: bool) {
        let result = if playing {
            self.0.start()
        } else {
            self.0.stop()
        };
        if let Err(error) = result {
            eprintln!("Molio audio stream failed: {error}");
        }
    }
}

pub(super) fn open(rate: u32, mut output: Output) -> Option<Box<dyn realtime::Device>> {
    let mut config = DeviceConfig::new(DeviceType::Playback);
    config.playback_mut().set_format(Format::F32);
    config.playback_mut().set_channels(2);
    config.set_sample_rate(rate);
    let mut device = Device::new(None, &config)
        .inspect_err(|error| eprintln!("Molio could not open audio output: {error}"))
        .ok()?;
    device.set_data_callback(move |_, frames, _| output.render(frames.as_samples_mut()));
    Some(Box::new(Playback(device)))
}
