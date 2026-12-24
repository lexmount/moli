//! Bound the number and lifetime of graphics processes. Buffer state changes
//! locally until a synchronous WebGL operation needs a reply.
use super::{Call, Config, MAX_TRANSFER, METHODS, Op, Value, device::Device};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};
const MODE: &str = "--internal-webgl";
static HOST: OnceLock<Option<PathBuf>> = OnceLock::new();
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// Call before initializing the VM or the asynchronous runtime. Only the
/// helper initializes the graphics driver. It receives no script, URL or JS handles.
pub fn initialize_executable() -> Option<bool> {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == MODE) {
        return Some(serve().is_ok());
    }
    let _ = HOST.set(std::env::current_exe().ok());
    None
}

/// For embedding applications and test harnesses that cannot host the helper
/// themselves. Reading the environment is opt-in, just like self-hosting.
pub fn initialize_external_helper() -> bool {
    HOST.get_or_init(|| {
        std::env::var_os("MOLI_WEBGL_EXECUTABLE")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    })
    .is_some()
}

/// Cargo may build multiple applications with a single renderer. Only a
/// host that installed a graphics helper opts into native WebGL bindings.
pub fn host_configured() -> bool {
    HOST.get().is_some_and(Option::is_some)
}

#[derive(Serialize, Deserialize)]
enum Request {
    Create(Config),
    Batch(Vec<Call>),
    Resize(u32, u32),
    Snapshot,
    Discard,
}

fn send(w: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let bytes = postcard::to_allocvec(value).map_err(|_| io::ErrorKind::InvalidData)?;
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

fn receive<T: DeserializeOwned>(r: &mut impl Read) -> io::Result<T> {
    let mut len = [0; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_TRANSFER + 4 * 1024 * 1024 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    r.read_exact(&mut bytes)?;
    postcard::from_bytes(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn serve() -> io::Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    let Request::Create(mut cfg) = receive(&mut input)? else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let mut device = Device::new(&mut cfg).ok_or(io::ErrorKind::Unsupported)?;
    send(&mut output, &Value::Created(cfg))?;
    while let Ok(request) = receive(&mut input) {
        let reply = match request {
            Request::Create(_) => break,
            Request::Resize(w, h) => {
                if !device.resize(w, h) {
                    break;
                }
                Value::Void
            }
            Request::Snapshot => device.snapshot(),
            Request::Discard => {
                device.discard();
                Value::Void
            }
            Request::Batch(commands) => {
                let mut value = Value::Void;
                for c in commands {
                    value = device.execute(c);
                }
                value
            }
        };
        send(&mut output, &reply)?;
    }
    Ok(())
}

pub struct Client {
    child: Child,
    tx: mpsc::Sender<Request>,
    rx: mpsc::Receiver<Value>,
    pending: Vec<Call>,
    bytes: usize,
    lost: bool,
}

impl Client {
    pub fn open(cfg: &mut Config) -> Option<Self> {
        if !Config::valid_size(cfg.width, cfg.height) {
            return None;
        }
        let exe = HOST.get()?.as_ref()?;
        let mut command = Command::new(exe);
        if std::env::var("MOLI_WEBGL_BACKEND").as_deref() == Ok("vrooom") {
            if !cfg!(target_os = "linux") || cfg.fail_if_major_performance_caveat {
                return None;
            }
            // Pin a single ICD on the helper only. Other Vulkan consumers in
            // the host process keep their own driver selection.
            let icd = PathBuf::from(std::env::var_os("MOLI_VROOOM_ICD")?);
            if !icd.is_file() {
                return None;
            }
            let icd = std::env::join_paths([icd]).ok()?;
            command
                .env("VK_DRIVER_FILES", &icd)
                .env("VK_ICD_FILENAMES", icd);
        }
        LIVE.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            (v < 16).then_some(v + 1)
        })
        .ok()?;
        let Ok(mut child) = command
            .arg(MODE)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
        else {
            LIVE.fetch_sub(1, Ordering::Relaxed);
            return None;
        };
        let mut to = child.stdin.take()?;
        let mut from = child.stdout.take()?;
        let (tx, queue) = mpsc::channel::<Request>();
        let (reply, rx) = mpsc::channel::<Value>();
        let mut client = Self {
            child,
            tx,
            rx,
            pending: Vec::new(),
            bytes: 0,
            lost: false,
        };
        // Both the pipe write and the reply can block if a driver hangs.
        std::thread::Builder::new()
            .name("webgl-io".into())
            .spawn(move || {
                for request in queue {
                    if send(&mut to, &request).is_err() {
                        break;
                    }
                    let Ok(value) = receive(&mut from) else { break };
                    if reply.send(value).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        let Value::Created(actual) = client.sync(Request::Create(*cfg)) else {
            return None;
        };
        *cfg = actual;
        Some(client)
    }

    fn sync(&mut self, req: Request) -> Value {
        if !self.lost
            && self.tx.send(req).is_ok()
            && let Ok(value) = self.rx.recv_timeout(Duration::from_secs(10))
        {
            return value;
        }
        self.lose();
        Value::Null
    }
    pub fn lost(&self) -> bool {
        self.lost
    }
    pub fn lose(&mut self) {
        if !self.lost {
            self.lost = true;
            self.pending.clear();
            let _ = self.child.kill();
            let _ = self.child.wait();
            LIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }
    fn flush(&mut self) -> Value {
        if self.pending.is_empty() {
            return Value::Void;
        }
        let commands = std::mem::take(&mut self.pending);
        self.bytes = 0;
        self.sync(Request::Batch(commands))
    }
    pub fn call(&mut self, call: Call) -> Value {
        if self.lost {
            return Value::Null;
        }
        let sync = METHODS[call.op as usize].query
            || matches!(
                call.op,
                Op::ReadPixels | Op::GetBufferSubData | Op::Finish | Op::Flush
            );
        self.bytes += call.bytes.len() + call.strings.iter().map(String::len).sum::<usize>();
        self.pending.push(call);
        if sync || self.bytes >= 512 * 1024 || self.pending.len() >= 1024 {
            let result = self.flush();
            if sync {
                return result;
            }
        }
        Value::Void
    }
    pub fn snapshot(&mut self) -> Option<Vec<u8>> {
        self.flush();
        if let Value::Bytes(bytes) = self.sync(Request::Snapshot) {
            Some(bytes)
        } else {
            None
        }
    }
    pub fn discard(&mut self) {
        self.flush();
        self.sync(Request::Discard);
    }
    pub fn resize(&mut self, width: u32, height: u32) {
        self.flush();
        self.sync(Request::Resize(width, height));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.lose();
    }
}
