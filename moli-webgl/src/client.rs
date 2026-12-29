//! ANGLE's Metal command queue belongs to the display. Keep all contexts on
//! one thread so that switching the current context submits earlier work
//! before another context waits for a readback.
use super::{Call, Config, MAX_TRANSFER, METHODS, Op, Value, device::Device, egl::Display};
use std::{
    rc::Weak,
    sync::{LazyLock, mpsc},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Renderer {
    display: Weak<Display>,
    devices: [Option<Device>; 16],
}

type Job = Box<dyn FnOnce(&mut Renderer) + Send>;

static RENDERER: LazyLock<Option<mpsc::Sender<Job>>> = LazyLock::new(|| {
    let (tx, jobs) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("webgl".into())
        .spawn(move || {
            let mut renderer = Renderer::default();
            for job in jobs {
                job(&mut renderer);
            }
        })
        .ok()?;
    Some(tx)
});

fn run<T: Send + 'static>(
    job: impl FnOnce(&mut Renderer, mpsc::SyncSender<T>) + Send + 'static,
) -> Option<T> {
    let (reply, rx) = mpsc::sync_channel(0);
    RENDERER
        .as_ref()?
        .send(Box::new(move |renderer| job(renderer, reply)))
        .ok()?;
    rx.recv_timeout(TIMEOUT).ok()
}

pub struct Client {
    slot: Option<usize>,
    pending: Vec<Call>,
    bytes: usize,
}

impl Client {
    pub fn open(cfg: &mut Config) -> Option<Self> {
        if !Config::valid_size(cfg.width, cfg.height) {
            return None;
        }
        let mut actual = *cfg;
        let (slot, actual) = run(move |renderer, reply| {
            let Some(slot) = renderer.devices.iter().position(Option::is_none) else {
                return;
            };
            let Some(device) = Device::new(&mut actual, &mut renderer.display) else {
                return;
            };
            // A rendezvous only succeeds if the caller accepted ownership.
            if reply.send((slot, actual)).is_ok() {
                renderer.devices[slot] = Some(device);
            }
        })?;
        *cfg = actual;
        Some(Self {
            slot: Some(slot),
            pending: Vec::new(),
            bytes: 0,
        })
    }

    pub fn lost(&self) -> bool {
        self.slot.is_none()
    }

    pub fn lose(&mut self) {
        self.pending.clear();
        if let Some(slot) = self.slot.take() {
            // Wait for EGL teardown before the host can unload the driver.
            run(move |renderer, reply| {
                renderer.devices[slot] = None;
                let _ = reply.send(());
            });
        }
    }

    // Send pending state changes and the operation that needs their result
    // together. Pixel buffers move directly between the two threads.
    fn submit<T: Send + 'static>(
        &mut self,
        finish: impl FnOnce(&mut Device, Value) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        let slot = self.slot?;
        self.bytes = 0;
        let calls = std::mem::take(&mut self.pending);
        let result = run(move |renderer, reply| {
            let entry = &mut renderer.devices[slot];
            if let Some(device) = entry.as_mut()
                && device.make_current()
            {
                let mut last = Value::Void;
                for call in calls {
                    last = device.execute(call);
                    if device.lost {
                        *entry = None;
                        return;
                    }
                }
                if let Some(value) = finish(device, last)
                    && reply.send(value).is_ok()
                {
                    return;
                }
            }
            // A failed operation or an abandoned reply retires this context
            // before the renderer can reuse its slot for another client.
            *entry = None;
        });
        if result.is_none() {
            self.slot = None;
        }
        result
    }

    pub fn call(&mut self, call: Call) -> Value {
        if self.lost() {
            return Value::Null;
        }
        let sync = METHODS[call.op as usize].query
            || matches!(
                call.op,
                Op::ReadPixels | Op::GetBufferSubData | Op::Finish | Op::Flush
            );
        let bytes = call.bytes.len()
            + call.canvas.as_ref().map_or(0, |image| image.size_bytes())
            + call.strings.iter().map(String::len).sum::<usize>();
        if bytes > MAX_TRANSFER {
            self.lose();
            return Value::Null;
        }
        self.bytes += bytes;
        self.pending.push(call);
        if sync || self.bytes >= 512 * 1024 || self.pending.len() >= 1024 {
            let result = self.submit(|_, last| Some(last));
            if sync {
                return result.unwrap_or(Value::Null);
            }
        }
        Value::Void
    }

    pub fn snapshot(&mut self) -> Option<Vec<u8>> {
        self.submit(|device, _| Some(device.snapshot()))
    }

    pub fn present(&mut self) -> Option<Vec<u8>> {
        self.submit(|device, _| Some(device.present()))
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.submit(move |device, _| device.resize(width, height).then_some(()));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.lose();
    }
}
