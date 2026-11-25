use std::{cell::RefCell, collections::HashMap, sync::Arc};

use crate::context_bootstrap::CanvasPixels;

use crate::document_runtime::DomHandle;
use crate::native_bridge::context_host::visual_resource_generation::VisualResourceGeneration;

const MAX_RETAINED_CANVAS_PAINT_BYTES: usize = 256 * 1024 * 1024;

enum Storage {
    Canvas(CanvasPixels),
    #[cfg(feature = "webgl")]
    WebGl(
        u32,
        u32,
        std::rc::Weak<crate::context_bootstrap::native_webgl::State>,
    ),
}
impl Storage {
    fn len(&self) -> usize {
        match self {
            Self::Canvas(p) => p.len(),
            #[cfg(feature = "webgl")]
            Self::WebGl(w, h, _) => moli_canvas::byte_len(*w, *h).unwrap_or(usize::MAX),
        }
    }
    fn image(&self) -> Option<moli_image::RgbaImage> {
        let (w, h, pixels) = match self {
            Self::Canvas(p) => (p.width, p.height, p.pixels_copy()?),
            #[cfg(feature = "webgl")]
            Self::WebGl(w, h, state) => (*w, *h, state.upgrade()?.display()?),
        };
        moli_image::RgbaImage::try_new(w, h, pixels).ok()
    }
}
struct CanvasResource {
    storage: Storage,
    snapshot: RefCell<Option<Arc<moli_image::RgbaImage>>>,
}

pub(super) struct CanvasResourceStore {
    pixels_by_element: HashMap<DomHandle, CanvasResource>,
    #[cfg(feature = "webgpu")]
    gpu: HashMap<DomHandle, crate::context_bootstrap::webgpu::canvas::Surface>,
    retained_bytes: usize,
    visual_generation: VisualResourceGeneration,
}

impl CanvasResourceStore {
    pub(super) fn transfer_from(
        &mut self,
        source: &mut Self,
        handles: &HashMap<DomHandle, DomHandle>,
    ) {
        let mut changed = false;
        for (&old, &new) in handles {
            if let Some(pixels) = source.pixels_by_element.remove(&old) {
                source.retained_bytes -= pixels.storage.len();
                self.retained_bytes = self
                    .retained_bytes
                    .checked_add(pixels.storage.len())
                    .expect("retained canvas byte accounting fits usize");
                assert!(self.pixels_by_element.insert(new, pixels).is_none());
                changed = true;
            }
        }
        if changed {
            source.visual_generation.bump();
            self.visual_generation.bump();
        }
    }

    pub(super) fn new(visual_generation: VisualResourceGeneration) -> Self {
        Self {
            pixels_by_element: HashMap::new(),
            #[cfg(feature = "webgpu")]
            gpu: HashMap::new(),
            retained_bytes: 0,
            visual_generation,
        }
    }

    fn replace(&mut self, element: DomHandle, storage: CanvasPixels) -> bool {
        self.set(element, Storage::Canvas(storage))
    }

    fn set(&mut self, element: DomHandle, storage: Storage) -> bool {
        if let Some(resource) = self.pixels_by_element.get_mut(&element)
            && matches!((&resource.storage,&storage),(Storage::Canvas(old),Storage::Canvas(new)) if old.same_storage(new))
        {
            resource.snapshot.get_mut().take();
            self.visual_generation.bump();
            return true;
        }
        let previous_bytes = self
            .pixels_by_element
            .get(&element)
            .map_or(0, |resource| resource.storage.len());
        let Some(next_retained_bytes) = self
            .retained_bytes
            .checked_sub(previous_bytes)
            .and_then(|bytes| bytes.checked_add(storage.len()))
        else {
            return false;
        };
        if next_retained_bytes > MAX_RETAINED_CANVAS_PAINT_BYTES {
            return false;
        }
        self.pixels_by_element.insert(
            element,
            CanvasResource {
                storage,
                snapshot: RefCell::new(None),
            },
        );
        self.retained_bytes = next_retained_bytes;
        self.visual_generation.bump();
        true
    }

    fn remove(&mut self, element: DomHandle) -> bool {
        #[cfg(feature = "webgpu")]
        if self.gpu.remove(&element).is_some() {
            self.visual_generation.bump();
            return true;
        }
        let Some(pixels) = self.pixels_by_element.remove(&element) else {
            return false;
        };
        self.retained_bytes = self.retained_bytes.saturating_sub(pixels.storage.len());
        self.visual_generation.bump();
        true
    }

    fn get(&self, element: DomHandle) -> Option<Arc<moli_image::RgbaImage>> {
        #[cfg(feature = "webgpu")]
        if let Some(surface) = self.gpu.get(&element) {
            return surface.image();
        }
        let resource = self.pixels_by_element.get(&element)?;
        let mut snapshot = resource.snapshot.borrow_mut();
        if snapshot.is_none() {
            let pixels = resource.storage.image()?;
            *snapshot = Some(Arc::new(pixels));
        }
        snapshot.clone()
    }

    fn elements(&self) -> impl Iterator<Item = DomHandle> + '_ {
        let elements = self.pixels_by_element.keys().copied();
        #[cfg(feature = "webgpu")]
        let elements = elements.chain(self.gpu.keys().copied());
        elements
    }
}

impl Default for CanvasResourceStore {
    fn default() -> Self {
        Self::new(VisualResourceGeneration::default())
    }
}

impl super::PageScriptHost {
    #[cfg(feature = "webgpu")]
    pub(crate) fn register_gpu_canvas(
        &mut self,
        handle: DomHandle,
        surface: crate::context_bootstrap::webgpu::canvas::Surface,
    ) {
        let generation = self.canvas_resources.visual_generation.clone();
        surface.set_wake(move || generation.bump());
        self.canvas_resources.remove(handle);
        self.canvas_resources.gpu.insert(handle, surface);
    }

    #[cfg(feature = "webgpu")]
    pub(crate) fn canvas_surface(
        &self,
        handle: DomHandle,
    ) -> Option<crate::context_bootstrap::webgpu::canvas::Surface> {
        self.canvas_resources.gpu.get(&handle).cloned()
    }

    pub(crate) fn replace_canvas_pixels(
        &mut self,
        element: DomHandle,
        storage: CanvasPixels,
    ) -> bool {
        if self.canvas_resources.replace(element, storage) {
            return true;
        }
        // Never let a previous frame survive a failed resize or an
        // over-budget surface admission.
        self.canvas_resources.remove(element);
        false
    }

    #[cfg(feature = "webgl")]
    pub(crate) fn replace_webgl_pixels(
        &mut self,
        element: DomHandle,
        w: u32,
        h: u32,
        state: std::rc::Weak<crate::context_bootstrap::native_webgl::State>,
    ) {
        if !self
            .canvas_resources
            .set(element, Storage::WebGl(w, h, state))
        {
            self.canvas_resources.remove(element);
        }
    }
    pub(crate) fn remove_canvas_pixels(&mut self, element: DomHandle) -> bool {
        self.canvas_resources.remove(element)
    }

    pub(crate) fn canvas_pixels_for_layout(
        &self,
        element: DomHandle,
    ) -> Option<Arc<moli_image::RgbaImage>> {
        self.canvas_resources.get(element)
    }

    pub(in crate::native_bridge::context_host) fn retire_canvas_resources_for_document(
        &mut self,
        document: DomHandle,
    ) -> usize {
        // Resolve ownership at retirement time so an adopted canvas keeps its
        // bitmap with the new Document.
        let retired = self
            .canvas_resources
            .elements()
            .filter(|element| self.dom_host().owner_document_handle(*element) == Some(document))
            .collect::<Vec<_>>();
        for element in &retired {
            self.canvas_resources.remove(*element);
        }
        retired.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_transfer_preserves_canvas_pixels_and_both_hosts_accounting() {
        let mut source = CanvasResourceStore::default();
        let mut target = CanvasResourceStore::default();
        let source_node = DomHandle::new(7);
        let unmoved_source = DomHandle::new(8);
        let target_node = DomHandle::new(12);
        let unmoved_target = DomHandle::new(7);
        assert!(source.replace(
            source_node,
            CanvasPixels::from_owned(1, 1, vec![1, 2, 3, 4])
        ));
        assert!(source.replace(
            unmoved_source,
            CanvasPixels::from_owned(1, 1, vec![5, 6, 7, 8])
        ));
        assert!(target.replace(
            unmoved_target,
            CanvasPixels::from_owned(1, 1, vec![9, 10, 11, 12])
        ));
        let retained = source.get(source_node).unwrap();
        target.transfer_from(&mut source, &HashMap::from([(source_node, target_node)]));
        assert!(source.get(source_node).is_none());
        assert!(Arc::ptr_eq(&retained, &target.get(target_node).unwrap()));
        assert_eq!(source.retained_bytes, 4);
        assert_eq!(target.retained_bytes, 8);
        assert_eq!(source.get(unmoved_source).unwrap().rgba, [5, 6, 7, 8]);
        assert_eq!(target.get(unmoved_target).unwrap().rgba, [9, 10, 11, 12]);
        source.transfer_from(
            &mut target,
            &HashMap::from([(target_node, DomHandle::new(20))]),
        );
        assert!(Arc::ptr_eq(
            &retained,
            &source.get(DomHandle::new(20)).unwrap()
        ));
        assert_eq!(source.retained_bytes, 8);
        assert_eq!(target.retained_bytes, 4);
    }

    #[test]
    fn replacing_a_canvas_resource_preserves_old_snapshot_arcs_and_exact_accounting() {
        let mut store = CanvasResourceStore::default();
        let element = DomHandle::new(7);
        assert!(store.replace(
            element,
            CanvasPixels::from_owned(2, 1, vec![255, 0, 0, 255, 255, 0, 0, 255])
        ));
        assert_eq!(store.retained_bytes, 8);
        let old_snapshot = store.get(element).expect("first canvas frame");

        assert!(store.replace(
            element,
            CanvasPixels::from_owned(1, 1, vec![0, 0, 255, 255])
        ));
        assert_eq!(store.retained_bytes, 4);
        assert_eq!(old_snapshot.rgba, [255, 0, 0, 255, 255, 0, 0, 255]);
        assert_eq!(store.get(element).unwrap().rgba, [0, 0, 255, 255]);

        assert!(store.remove(element));
        assert_eq!(store.retained_bytes, 0);
        assert!(!store.remove(element));
    }
}
