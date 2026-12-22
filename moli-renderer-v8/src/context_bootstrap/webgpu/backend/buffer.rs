use super::*;
use moli_v8_util::{array_buffer_from_bytes, buffer_source_bytes_from_value};
use std::ops::Range;

const RANGES: &str = "moli.webgpu.ranges";
pub(crate) const DETACH_KEY: &str = "moli.webgpu.detachKey";

pub(super) struct Buffer {
    size: u64,
    // MAP_WRITE is only compatible with COPY_SRC. The CPU is its only
    // writer, and native write mappings cannot be read back. Preserve just
    // the pages actually written so a subsequent JS mapping sees them.
    uploads: Option<RefCell<UploadPages>>,
    mapping: RefCell<Option<Mapping>>,
    next: Cell<u64>,
    destroyed: Cell<bool>,
}

#[derive(Default)]
struct UploadPages(std::collections::BTreeMap<u64, Box<[u8; 4096]>>);

impl UploadPages {
    fn write(&mut self, mut offset: u64, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let page = self
                .0
                .entry(offset / 4096)
                .or_insert_with(|| Box::new([0; 4096]));
            let start = (offset % 4096) as usize;
            let n = (4096 - start).min(bytes.len());
            page[start..start + n].copy_from_slice(&bytes[..n]);
            offset += n as u64;
            bytes = &bytes[n..];
        }
    }

    fn read(&self, offset: u64, bytes: &mut [u8]) {
        let end = offset + bytes.len() as u64;
        for (&index, page) in self.0.range(offset / 4096..end.div_ceil(4096)) {
            let pos = index * 4096;
            let src = offset.saturating_sub(pos) as usize;
            let dst = pos.saturating_sub(offset) as usize;
            let n = (4096 - src).min(bytes.len() - dst);
            bytes[dst..dst + n].copy_from_slice(&page[src..src + n]);
        }
    }
}

struct Mapping {
    serial: u64,
    span: Range<u64>,
    write: bool,
    pending: bool,
    data: Vec<u8>,
    ranges: Vec<Range<u64>>,
}

impl Buffer {
    pub(super) fn map_state(&self) -> &'static str {
        match self.mapping.borrow().as_ref() {
            Some(m) if m.pending => "pending",
            Some(_) => "mapped",
            None => "unmapped",
        }
    }

    pub(super) fn complete(
        &self,
        serial: u64,
        result: Result<Vec<u8>, rt::BufferMapError>,
    ) -> Result<(), (&'static str, String)> {
        let mut current = self.mapping.borrow_mut();
        let Some(m) = current.as_mut().filter(|m| m.serial == serial) else {
            return Err(("AbortError", "Mapping cancelled".into()));
        };
        match result {
            Ok(data) => {
                m.data = data;
                m.pending = false;
                Ok(())
            }
            Err(error) => {
                *current = None;
                Err(match error {
                    rt::BufferMapError::Aborted(message) => ("AbortError", message),
                    rt::BufferMapError::Operation(message) => ("OperationError", message),
                })
            }
        }
    }
}

pub(super) fn create<'s>(
    scope: &mut Scope<'s, '_>,
    dev: &Arc<Device>,
    desc: Obj<'s>,
) -> Option<Obj<'s>> {
    let size = uint(scope, desc, "size", 0u64)?;
    let bits = uint(scope, desc, "usage", 0u32)?;
    let mapped = flag(scope, desc, "mappedAtCreation")?;
    if mapped && (!size.is_multiple_of(4) || size > 256 * 1024 * 1024) {
        crate::util::throw_range_error(scope, "Invalid mapped buffer size");
        return None;
    }
    let id = dev.client.allocate(|ids| ids.buffers.process());
    let device = dev.id;
    let usage = t::BufferUsagesWebGPU::from_bits_truncate(bits);
    let descriptor = rt::BufferDescriptor {
        label: None,
        size,
        usage,
        mapped_at_creation: mapped,
    };
    dev.client
        .send(move |g| g.device_create_buffer(device, &descriptor, id));
    let mapping = mapped.then_some(Mapping {
        serial: 0,
        span: 0..size,
        write: true,
        pending: false,
        data: vec![],
        ranges: vec![],
    });
    let state = Buffer {
        size,
        uploads: usage
            .contains(t::BufferUsagesWebGPU::MAP_WRITE)
            .then(RefCell::default),
        mapping: RefCell::new(mapping),
        next: Cell::new(1),
        destroyed: Cell::new(false),
    };
    let obj = wrap(
        scope,
        "GPUBuffer",
        dev,
        Key::Buffer(id),
        State::Buffer(state),
    )?;
    attr_num(scope, obj, "usage", bits);
    attr_num(scope, obj, "size", size as f64);
    Some(obj)
}

fn mapped_range<'s>(
    scope: &mut Scope<'s, '_>,
    buffer: &Buffer,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    let offset = integer(scope, args.get(0), 0u64)?;
    let size = integer(scope, args.get(1), buffer.size.saturating_sub(offset))?;
    let end = offset.checked_add(size)?;
    let mut current = buffer.mapping.borrow_mut();
    let Some(m) = current.as_mut().filter(|m| {
        !m.pending
            && offset >= m.span.start
            && end <= m.span.end
            && offset.is_multiple_of(8)
            && size.is_multiple_of(4)
            && size <= 256 * 1024 * 1024
            && !m.ranges.iter().any(|r| offset < r.end && end > r.start)
    }) else {
        moli_webapi::dom_exception::throw_dom_exception_value(
            scope,
            "Invalid or overlapping mapped range",
            "OperationError",
        );
        return None;
    };
    let bytes = if m.write {
        let mut bytes = vec![0; size as usize];
        if let Some(uploads) = &buffer.uploads {
            uploads.borrow().read(offset, &mut bytes);
        }
        bytes
    } else {
        let start = (offset - m.span.start) as usize;
        m.data.get(start..start + size as usize)?.to_vec()
    };
    let data = array_buffer_from_bytes(scope, bytes)?;
    let key = v8::Object::new(scope);
    data.set_detach_key(key.into());
    attr(scope, data.into(), DETACH_KEY, key.into());
    // An outstanding range keeps its buffer reachable for device.destroy().
    attr(scope, data.into(), "moli.webgpu.buffer", args.this().into());
    // Use private edges on the buffer so the GC can reclaim the entire graph.
    let ranges = get_private_object(scope, args.this(), RANGES).unwrap_or_else(|| {
        let obj = v8::Object::new(scope);
        attr(scope, args.this(), RANGES, obj.into());
        obj
    });
    attr(scope, ranges, &m.ranges.len().to_string(), data.into());
    m.ranges.push(offset..end);
    Some(data.into())
}

fn unmap<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Obj<'s>,
    buffer: &Buffer,
    client: &Client,
    id: id::BufferId,
    destroy: bool,
) {
    if let Some(mapping) = buffer.mapping.take() {
        let mut writes = Vec::new();
        if let Some(ranges) = get_private_object(scope, obj, RANGES) {
            for (i, range) in mapping.ranges.into_iter().enumerate() {
                if let Some(v) = get_private_value(scope, ranges, &i.to_string())
                    && let Ok(data) = v8::Local::<v8::ArrayBuffer>::try_from(v)
                    && let Some(key) = get_private_value(scope, data.into(), DETACH_KEY)
                {
                    if mapping.write
                        && !destroy
                        && let Some(bytes) = buffer_source_bytes_from_value(scope, v)
                    {
                        if let Some(uploads) = &buffer.uploads {
                            uploads.borrow_mut().write(range.start, &bytes);
                        }
                        writes.push((range.start, bytes));
                    }
                    let _ = data.detach(Some(key));
                }
            }
            attr(scope, obj, RANGES, v8::undefined(scope).into());
        }
        client.send(move |gpu| {
            for (offset, bytes) in writes {
                if let Ok(mapped) =
                    gpu.buffer_get_mapped_range(id, offset, Some(bytes.len() as u64))
                {
                    mapped.write_slice().copy_from_slice(&bytes);
                }
            }
            gpu.buffer_unmap(id);
        });
    }
    if destroy && !buffer.destroyed.replace(true) {
        if let Some(uploads) = &buffer.uploads {
            uploads.take();
        }
        client.send(move |gpu| gpu.buffer_destroy(id));
    }
}

/// WebGPU detaches outstanding mappings synchronously on device destruction.
/// Collect handles before touching V8 properties so finalizers can run freely.
pub(super) fn unmap_device<'s>(scope: &mut Scope<'s, '_>, device: &Arc<Device>) {
    let Some(store) = scope.get_slot::<Store>().cloned() else {
        return;
    };
    let buffers = store
        .borrow()
        .wrappers
        .values()
        .filter_map(|(weak, object)| {
            let State::Buffer(buffer) = &object.state else {
                return None;
            };
            if buffer.mapping.borrow().is_none() || !Arc::ptr_eq(object.device()?, device) {
                return None;
            }
            Some((weak.to_local(scope)?, object.clone()))
        })
        .collect::<Vec<_>>();
    for (wrapper, object) in buffers {
        if let State::Buffer(buffer) = &object.state
            && let Some(Key::Buffer(id)) = object.key()
        {
            unmap(scope, wrapper, buffer, &device.client, id, true);
        }
    }
}

pub(super) fn call<'s>(
    scope: &mut Scope<'s, '_>,
    obj: &Object,
    method: &str,
    args: &Args<'s>,
) -> Option<Val<'s>> {
    let State::Buffer(buffer) = &obj.state else {
        return None;
    };
    let Key::Buffer(id) = obj.key()? else {
        return None;
    };
    let client = &obj.device()?.client;
    match method {
        "getMappedRange" => mapped_range(scope, buffer, args),
        "mapAsync" => {
            let mode = integer(scope, args.get(0), 0u32)?;
            let offset = integer(scope, args.get(1), 0u64)?;
            let size = integer(scope, args.get(2), buffer.size.saturating_sub(offset))?;
            // The content timeline already knows if a mapping is active.
            // Reject before the next microtask, leaving the first map intact.
            if buffer.mapping.borrow().is_some() {
                obj.device()?
                    .validation_error("GPUBuffer.mapAsync", "Mapping already active");
                moli_webapi::dom_exception::throw_dom_exception_value(
                    scope,
                    "Mapping already active",
                    "OperationError",
                );
                return None;
            }
            let (promise, reply) = Pending::create(scope, Some(args.this()))?;
            if !matches!(mode, 1 | 2)
                || buffer.destroyed.get()
                || size > 256 * 1024 * 1024
                || offset + size > buffer.size
                || !offset.is_multiple_of(8)
                || !size.is_multiple_of(4)
            {
                obj.device()?
                    .validation_error("GPUBuffer.mapAsync", "Invalid buffer mapping");
                reply.send(Reply::Failed(
                    "OperationError",
                    "Invalid buffer mapping".into(),
                ));
                return Some(promise);
            }
            let serial = buffer.next.get();
            buffer.next.set(serial + 1);
            let write = mode == 2;
            buffer.mapping.replace(Some(Mapping {
                serial,
                span: offset..offset + size,
                write,
                pending: true,
                data: vec![],
                ranges: vec![],
            }));
            client.send(move |gpu| {
                let native = gpu.resolve_buffer_id(id);
                let mode = if write {
                    rt::MapMode::WRITE
                } else {
                    rt::MapMode::READ
                };
                gpu.buffer_map_async(
                    id,
                    mode,
                    offset,
                    Some(size),
                    Some(Box::new(move |result| {
                        let data = result
                            .map_err(moli_webgpu::map_buffer_access_error)
                            .and_then(|_| {
                                if write || size == 0 {
                                    return Ok(vec![]);
                                }
                                native
                                    .get_mapped_range(offset, Some(size))
                                    .map(|mapping| mapping.read_slice().to_vec())
                                    .map_err(moli_webgpu::map_buffer_access_error)
                            });
                        reply.send(Reply::Mapped(serial, data));
                    })),
                );
            });
            Some(promise)
        }
        _ => {
            unmap(scope, args.this(), buffer, client, id, method == "destroy");
            return_void(scope)
        }
    }
}
