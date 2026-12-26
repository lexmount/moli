//! An immutable source-over layer for texture consumers. Each pixel has a
//! circular list in submission order. Keeping its tail allows O(1) append
//! without a second image-sized index. Zero denotes an untouched pixel.
use crate::pixel::composite_pixel_over;

const MASK: u32 = 0x00ff_ffff;

/// Index and sample images use R32UI and RG32UI respectively. The high byte
/// stores the list length in the index and coverage in each sample's link.
#[derive(Debug)]
pub struct CanvasLayer {
    tails: Vec<u32>,
    samples: Vec<[u32; 2]>,
}

impl CanvasLayer {
    pub fn tails(&self) -> &[u32] {
        &self.tails
    }

    pub fn samples(&self) -> &[[u32; 2]] {
        &self.samples
    }

    pub fn size_bytes(&self) -> usize {
        size_of_val(self.tails()) + size_of_val(self.samples())
    }

    /// CPU reads and unsupported texture formats use the same frozen layer.
    pub fn composite(&self, pixels: &mut [u8]) {
        assert_eq!(pixels.len(), self.tails.len() * 4);
        for (dst, &tail) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(&self.tails) {
            let mut index = tail & MASK;
            for _ in 0..tail >> 24 {
                index = self.samples[index as usize][1] & MASK;
                let [color, link] = self.samples[index as usize];
                let src = covered(color.to_le_bytes(), (link >> 24) as u8);
                composite_pixel_over(dst, &src);
            }
        }
    }
}

#[cfg(feature = "raster")]
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(feature = "raster")]
static LIVE_LAYERS: AtomicUsize = AtomicUsize::new(0);

#[cfg(feature = "raster")]
impl Drop for CanvasLayer {
    fn drop(&mut self) {
        LIVE_LAYERS.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(feature = "raster")]
impl CanvasLayer {
    pub(crate) fn try_new(area: usize) -> Option<Self> {
        // At most 4 MiB for the index and 16 MiB for samples per layer.
        // Keep the aggregate bound even if many idle canvases or WebGL
        // clients still own snapshots. Budget pressure uses CPU playback.
        LIVE_LAYERS
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 3).then_some(n + 1)
            })
            .ok()?;
        Some(Self {
            tails: vec![0; area],
            samples: vec![[0; 2]],
        })
    }

    /// Return false before modifying the layer when either the transfer
    /// budget or the shader's maximum per-pixel loop count would be exceeded.
    pub(crate) fn push(&mut self, i: usize, color: [u8; 4], coverage: u8) -> bool {
        let tail = self.tails[i];
        let n = self.samples.len() as u32;
        if n >= 2 * 1024 * 1024 || tail >> 24 == 255 {
            return false;
        }
        let first = if tail == 0 {
            n
        } else {
            let link = &mut self.samples[(tail & MASK) as usize][1];
            let first = *link & MASK;
            *link = (*link & !MASK) | n;
            first
        };
        self.samples.push([
            u32::from_le_bytes(color),
            (u32::from(coverage) << 24) | first,
        ]);
        self.tails[i] = (((tail >> 24) + 1) << 24) | n;
        true
    }
}

// Match the low-precision Vello pipeline on transparent black, including
// its division by 256 rounded up. The destination uses straight alpha.
#[inline]
pub(crate) fn covered(color: [u8; 4], coverage: u8) -> [u8; 4] {
    let mut source = color.map(|c| ((u16::from(c) * u16::from(coverage) + 255) >> 8) as u8);
    let alpha = u16::from(source[3]);
    if alpha != 0 && alpha != 255 {
        for channel in &mut source[..3] {
            *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha) as u8;
        }
    }
    source
}
