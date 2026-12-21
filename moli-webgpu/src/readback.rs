use crate::{Client, Resource, id, remote as rt, types as t};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// One immutable copy, scheduled once for all consumers of this frame.
pub struct Readback(mpsc::Receiver<Option<Vec<u8>>>);

impl Readback {
    pub fn wait(self) -> Option<Vec<u8>> {
        self.0.recv_timeout(Duration::from_secs(8)).ok().flatten()
    }
}

impl Client {
    pub fn read_texture(
        self: &Arc<Self>,
        device: id::DeviceId,
        queue: id::QueueId,
        texture: id::TextureId,
        width: u32,
        height: u32,
        bgra: bool,
        opaque: bool,
    ) -> Option<Readback> {
        let row = width.checked_mul(4)?;
        let pitch = row.checked_next_multiple_of(t::COPY_BYTES_PER_ROW_ALIGNMENT)?;
        let len = u64::from(pitch) * u64::from(height);
        if len == 0 || len > 256 * 1024 * 1024 {
            return None;
        }
        let (buf, encoder, cmd) = self.allocate(|ids| {
            (
                ids.buffers.process(),
                ids.command_encoders.process(),
                ids.command_buffers.process(),
            )
        });
        let (tx, rx) = mpsc::channel();
        self.send(move |gpu| {
            gpu.device_create_buffer(
                device,
                &rt::BufferDescriptor {
                    label: None,
                    size: len,
                    usage: t::BufferUsagesWebGPU::MAP_READ | t::BufferUsagesWebGPU::COPY_DST,
                    mapped_at_creation: false,
                },
                buf,
            );
            gpu.device_create_command_encoder(device, &Default::default(), encoder);
            gpu.command_encoder_copy_texture_to_buffer(
                encoder,
                &rt::encoders::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: Default::default(),
                    aspect: t::TextureAspect::All,
                },
                &rt::encoders::TexelCopyBufferInfo {
                    buffer: buf,
                    layout: t::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(pitch),
                        rows_per_image: None,
                    },
                },
                &t::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            gpu.command_encoder_finish(encoder, &Default::default(), cmd);
            if gpu.queue_submit(queue, &[cmd]).is_none() {
                return;
            }
            let buffer = gpu.resolve_buffer_id(buf);
            gpu.buffer_map_async(
                buf,
                rt::MapMode::READ,
                0,
                None,
                Some(Box::new(move |result| {
                    let pixels = result.ok().and_then(|_| {
                        let mapped = buffer.get_mapped_range(0, None).ok()?;
                        let mut pixels = Vec::with_capacity(row as usize * height as usize);
                        for bytes in mapped.read_slice().chunks_exact(pitch as usize) {
                            pixels.extend_from_slice(&bytes[..row as usize]);
                        }
                        convert_rgba(&mut pixels, bgra, opaque);
                        Some(pixels)
                    });
                    let _ = tx.send(pixels);
                })),
            );
        });
        // The map callback retains the native buffer independently of its ID.
        for key in [
            Resource::Buffer(buf),
            Resource::Encoder(encoder),
            Resource::Command(cmd),
        ] {
            drop(self.lease(key));
        }
        Some(Readback(rx))
    }
}

fn convert_rgba(pixels: &mut [u8], bgra: bool, opaque: bool) {
    for p in pixels.as_chunks_mut::<4>().0 {
        if bgra {
            p.swap(0, 2);
        }
        if opaque {
            p[3] = 255;
        } else if p[3] != 255 {
            let alpha = u32::from(p[3]);
            for channel in &mut p[..3] {
                *channel = (u32::from(*channel) * 255 + alpha / 2)
                    .checked_div(alpha)
                    .unwrap_or(0)
                    .min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_canvas_formats_and_unpremultiplies_exactly_once() {
        let mut pixels = [0, 64, 128, 128, 16, 16, 0, 0];
        convert_rgba(&mut pixels, true, false);
        assert_eq!(pixels, [255, 128, 0, 128, 0, 0, 0, 0]);
        convert_rgba(&mut pixels, false, true);
        assert_eq!(pixels[7], 255);
    }
}
