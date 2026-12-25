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
// Opt in on the helper command line so either end can still be an older
// external helper/client. Old helpers ignore the additional argument.
const RAW_REPLIES: &str = "--webgl-raw-replies";
// Valid postcard frames are much smaller than 2 GiB.
const RAW_BYTES: u32 = 1 << 31;
static HOST: OnceLock<Option<PathBuf>> = OnceLock::new();
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// Call before initializing the VM or the asynchronous runtime. Only the
/// helper initializes the graphics driver. It receives no script, URL or JS handles.
pub fn initialize_executable() -> Option<bool> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == MODE) {
        let raw_replies = args.next().is_some_and(|arg| arg == RAW_REPLIES);
        return Some(serve(raw_replies).is_ok());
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
    write_frame(w, &bytes, false)
}

fn write_frame(w: &mut impl Write, bytes: &[u8], raw: bool) -> io::Result<()> {
    let tag = if raw { RAW_BYTES } else { 0 };
    w.write_all(&(bytes.len() as u32 | tag).to_le_bytes())?;
    w.write_all(bytes)?;
    w.flush()
}

fn receive<T: DeserializeOwned>(
    r: &mut impl Read,
    raw_reply: Option<fn(Vec<u8>) -> T>,
) -> io::Result<T> {
    let mut len = [0; 4];
    r.read_exact(&mut len)?;
    let header = u32::from_le_bytes(len);
    let len = (header & !RAW_BYTES) as usize;
    let raw = if header & RAW_BYTES != 0 {
        if len > MAX_TRANSFER {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Some(raw_reply.ok_or(io::ErrorKind::InvalidData)?)
    } else {
        if len > MAX_TRANSFER + 4 * 1024 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        None
    };
    let mut bytes = vec![0; len];
    r.read_exact(&mut bytes)?;
    match raw {
        Some(wrap) => Ok(wrap(bytes)),
        None => postcard::from_bytes(&bytes).map_err(|_| io::ErrorKind::InvalidData.into()),
    }
}

// A full-size snapshot used to need a second allocation and a full copy
// both when serializing in the helper and when deserializing in the host.
fn send_reply(w: &mut impl Write, value: &Value, raw_replies: bool) -> io::Result<()> {
    if raw_replies && let Value::Bytes(bytes) = value {
        write_frame(w, bytes, true)
    } else {
        send(w, value)
    }
}

fn serve(raw_replies: bool) -> io::Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    let Request::Create(mut cfg) = receive(&mut input, None)? else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let mut device = Device::new(&mut cfg).ok_or(io::ErrorKind::Unsupported)?;
    send(&mut output, &Value::Created(cfg))?;
    while let Ok(request) = receive(&mut input, None) {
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
        send_reply(&mut output, &reply, raw_replies)?;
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
            .arg(RAW_REPLIES)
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
                    let Ok(value) = receive(&mut from, Some(Value::Bytes)) else {
                        break;
                    };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn receive_reply(r: &mut impl Read) -> io::Result<Value> {
        receive(r, Some(Value::Bytes))
    }

    #[test]
    fn byte_replies_round_trip_alongside_postcard_replies() {
        for raw in [false, true] {
            let mut wire = Vec::new();
            let bytes = vec![0, b'\n', 255, 42];
            send_reply(&mut wire, &Value::Bytes(bytes.clone()), raw).unwrap();
            if raw {
                assert_eq!(&wire[4..], bytes);
            }
            send_reply(&mut wire, &Value::Bytes(Vec::new()), raw).unwrap();
            send_reply(&mut wire, &Value::Number(7.), raw).unwrap();

            let mut reader = wire.as_slice();
            assert!(matches!(receive_reply(&mut reader).unwrap(), Value::Bytes(v) if v == bytes));
            assert!(matches!(receive_reply(&mut reader).unwrap(), Value::Bytes(v) if v.is_empty()));
            assert!(matches!(
                receive_reply(&mut reader).unwrap(),
                Value::Number(7.)
            ));
            assert!(reader.is_empty());
        }
    }

    #[test]
    fn rejects_invalid_frame_headers_before_reading_the_payload() {
        for header in [
            RAW_BYTES | (MAX_TRANSFER as u32 + 1),
            (MAX_TRANSFER + 4 * 1024 * 1024 + 1) as u32,
        ] {
            assert_eq!(
                receive_reply(&mut header.to_le_bytes().as_slice())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        // A raw byte frame cannot stand in for a command.
        assert!(
            matches!(receive::<Request>(&mut RAW_BYTES.to_le_bytes().as_slice(), None), Err(e) if e.kind() == io::ErrorKind::InvalidData)
        );
        assert_eq!(
            receive_reply(&mut (RAW_BYTES | 8).to_le_bytes().as_slice())
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
