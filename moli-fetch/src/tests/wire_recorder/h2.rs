//! Raw HTTP/2 connection-preface recording for wire-fingerprint tests.
//!
//! The `h2` server hides the peer's SETTINGS order and pseudo-header order, so
//! the recorder reads client frames itself up to the first complete request
//! HEADERS block, decodes HPACK with nghttp2's standalone inflater, and then
//! replays the consumed bytes into `h2::server` to answer the request.

use anyhow::{Result, bail, ensure};
use tokio::io::{AsyncRead, AsyncReadExt};

const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const FRAME_HEADERS: u8 = 0x1;
const FRAME_PRIORITY: u8 = 0x2;
const FRAME_SETTINGS: u8 = 0x4;
const FRAME_WINDOW_UPDATE: u8 = 0x8;
const FRAME_CONTINUATION: u8 = 0x9;
pub(crate) const FLAG_END_STREAM: u8 = 0x1;
const FLAG_ACK: u8 = 0x1;
pub(crate) const FLAG_END_HEADERS: u8 = 0x4;
const FLAG_PADDED: u8 = 0x8;
pub(crate) const FLAG_PRIORITY: u8 = 0x20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct H2Priority {
    pub(crate) exclusive: bool,
    pub(crate) depends_on: u32,
    /// The RFC 9113 weight, 1..=256 (wire byte + 1).
    pub(crate) weight: u16,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct H2Preface {
    pub(crate) settings: Vec<(u16, u32)>,
    pub(crate) connection_window_increment: Option<u32>,
    /// PRIORITY frames before the first HEADERS, as `stream:exclusive:dep:weight`.
    pub(crate) priority_frames: Vec<String>,
    pub(crate) headers_flags: u8,
    pub(crate) headers_priority: Option<H2Priority>,
    /// Every field of the first request HEADERS block, in wire order.
    pub(crate) fields: Vec<(String, String)>,
}

impl H2Preface {
    pub(crate) fn pseudo_order(&self) -> Vec<&str> {
        self.fields
            .iter()
            .map(|(name, _)| name.as_str())
            .filter(|name| name.starts_with(':'))
            .collect()
    }

    pub(crate) fn header_names(&self) -> Vec<&str> {
        self.fields
            .iter()
            .map(|(name, _)| name.as_str())
            .filter(|name| !name.starts_with(':'))
            .collect()
    }

    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }

    /// Akamai HTTP/2 fingerprint as printed by tls.peet.ws.
    pub(crate) fn akamai(&self) -> String {
        let settings = self
            .settings
            .iter()
            .map(|(id, value)| format!("{id}:{value}"))
            .collect::<Vec<_>>()
            .join(";");
        let priority = if self.priority_frames.is_empty() {
            "0".to_owned()
        } else {
            self.priority_frames.join(",")
        };
        let pseudo = self
            .pseudo_order()
            .iter()
            .map(|name| &name[1..2])
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{settings}|{}|{priority}|{pseudo}",
            self.connection_window_increment.unwrap_or(0)
        )
    }
}

/// Reads the client preface and frames through the first request's complete
/// header block. Returns the record and every byte consumed, for replay.
pub(crate) async fn read_h2_preface<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<(H2Preface, Vec<u8>)> {
    let mut consumed = vec![0; PREFACE.len()];
    stream.read_exact(&mut consumed).await?;
    ensure!(consumed == PREFACE, "missing HTTP/2 client preface");
    let mut record = H2Preface::default();
    let mut block = Vec::new();
    let mut in_headers = false;
    loop {
        let mut header = [0; 9];
        stream.read_exact(&mut header).await?;
        let length =
            (usize::from(header[0]) << 16) | (usize::from(header[1]) << 8) | usize::from(header[2]);
        let (kind, flags) = (header[3], header[4]);
        let stream_id =
            u32::from_be_bytes([header[5], header[6], header[7], header[8]]) & 0x7fff_ffff;
        let mut payload = vec![0; length];
        stream.read_exact(&mut payload).await?;
        consumed.extend_from_slice(&header);
        consumed.extend_from_slice(&payload);
        match kind {
            FRAME_SETTINGS if flags & FLAG_ACK == 0 && record.settings.is_empty() => {
                for entry in payload.as_chunks::<6>().0 {
                    record.settings.push((
                        u16::from_be_bytes([entry[0], entry[1]]),
                        u32::from_be_bytes([entry[2], entry[3], entry[4], entry[5]]),
                    ));
                }
            }
            FRAME_WINDOW_UPDATE if stream_id == 0 && payload.len() == 4 => {
                record.connection_window_increment = Some(
                    u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
                        & 0x7fff_ffff,
                );
            }
            FRAME_PRIORITY if payload.len() == 5 => {
                let priority = parse_priority(&payload);
                record.priority_frames.push(format!(
                    "{stream_id}:{}:{}:{}",
                    u8::from(priority.exclusive),
                    priority.depends_on,
                    priority.weight
                ));
            }
            FRAME_HEADERS => {
                record.headers_flags = flags;
                let mut fragment = payload.as_slice();
                if flags & FLAG_PADDED != 0 {
                    let pad = usize::from(fragment[0]);
                    fragment = &fragment[1..fragment.len() - pad];
                }
                if flags & FLAG_PRIORITY != 0 {
                    record.headers_priority = Some(parse_priority(&fragment[..5]));
                    fragment = &fragment[5..];
                }
                block.extend_from_slice(fragment);
                in_headers = flags & FLAG_END_HEADERS == 0;
                if !in_headers {
                    break;
                }
            }
            FRAME_CONTINUATION if in_headers => {
                block.extend_from_slice(&payload);
                if flags & FLAG_END_HEADERS != 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    record.fields = hpack_decode(&block)?;
    Ok((record, consumed))
}

fn parse_priority(bytes: &[u8]) -> H2Priority {
    let dependency = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    H2Priority {
        exclusive: dependency & 0x8000_0000 != 0,
        depends_on: dependency & 0x7fff_ffff,
        weight: u16::from(bytes[4]) + 1,
    }
}

/// Decodes one complete header block with a fresh nghttp2 inflater. The first
/// block on a connection never references a prior dynamic table.
fn hpack_decode(block: &[u8]) -> Result<Vec<(String, String)>> {
    use libnghttp2_sys as ng;

    struct Inflater(*mut ng::nghttp2_hd_inflater);
    impl Drop for Inflater {
        fn drop(&mut self) {
            // SAFETY: the pointer came from nghttp2_hd_inflate_new and is freed once.
            unsafe { ng::nghttp2_hd_inflate_del(self.0) };
        }
    }

    let mut raw = std::ptr::null_mut();
    // SAFETY: nghttp2 writes a freshly allocated inflater into `raw`.
    if unsafe { ng::nghttp2_hd_inflate_new(&mut raw) } != 0 {
        bail!("nghttp2_hd_inflate_new failed");
    }
    let inflater = Inflater(raw);
    let mut fields = Vec::new();
    let mut offset = 0;
    loop {
        // SAFETY: nghttp2_nv is a plain C struct; zeroed is a valid initial state.
        let mut nv: ng::nghttp2_nv = unsafe { std::mem::zeroed() };
        let mut flags = 0;
        // SAFETY: `block[offset..]` is a valid readable slice for the given length.
        let read = unsafe {
            ng::nghttp2_hd_inflate_hd2(
                inflater.0,
                &mut nv,
                &mut flags,
                block.as_ptr().add(offset),
                block.len() - offset,
                1,
            )
        };
        ensure!(read >= 0, "HPACK inflate failed: {read}");
        offset += read as usize;
        let flags = flags as u32;
        if flags & ng::NGHTTP2_HD_INFLATE_EMIT != 0 {
            // SAFETY: on EMIT nghttp2 points name/value at buffers valid until
            // the next inflate call.
            let (name, value) = unsafe {
                (
                    std::slice::from_raw_parts(nv.name, nv.namelen),
                    std::slice::from_raw_parts(nv.value, nv.valuelen),
                )
            };
            fields.push((
                String::from_utf8_lossy(name).into_owned(),
                String::from_utf8_lossy(value).into_owned(),
            ));
        }
        if flags & ng::NGHTTP2_HD_INFLATE_FINAL != 0 {
            // SAFETY: the block is complete; end_headers resets per-block state.
            unsafe { ng::nghttp2_hd_inflate_end_headers(inflater.0) };
            return Ok(fields);
        }
        ensure!(
            read > 0 || flags & ng::NGHTTP2_HD_INFLATE_EMIT != 0,
            "HPACK inflate made no progress"
        );
    }
}
