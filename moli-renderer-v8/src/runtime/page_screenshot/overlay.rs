use anyhow::Result;
use moli_layout::{
    PaintBrush, PaintColor, PaintFillRule, PaintFragment, PaintPath, PaintPathElement, PaintPoint,
    PaintRect, PaintShape, PaintSnapshot,
};
use moli_page_types::DevToolsSessionKey;

use super::super::{
    PageVm, PendingRendererOutputRecord, RendererDocumentNodeGeometry, RendererDomNodeReference,
    RendererGeometryQuad, RendererProtocolObservation, RendererRuntimeInspectorMessage,
    RendererRuntimeInspectorMessageBatch,
};

#[derive(Clone)]
pub enum RendererOverlayNode {
    Node(RendererDomNodeReference),
    RuntimeObject(String),
}

#[derive(Clone)]
pub enum RendererOverlayHighlight {
    Rect {
        rect: [i32; 4],
        fill: [u8; 4],
        outline: [u8; 4],
    },
    Node {
        target: RendererOverlayNode,
        /// Content, padding, border, and margin colors, from inside to outside.
        box_colors: [[u8; 4]; 4],
    },
}

impl RendererOverlayHighlight {
    pub(crate) fn runtime_object_id(&self) -> Option<&str> {
        match self {
            Self::Node {
                target: RendererOverlayNode::RuntimeObject(object_id),
                ..
            } => Some(object_id),
            _ => None,
        }
    }
}

struct PickSession {
    session: DevToolsSessionKey,
    colors: [[u8; 4]; 4],
}

#[derive(Default)]
enum Picker {
    #[default]
    Idle,
    Search(Box<PickSession>),
    // Picking ends on press. The matching release must not activate the page.
    AwaitRelease,
}

#[derive(Default)]
pub(in crate::runtime) struct OverlayState {
    highlight: Option<(DevToolsSessionKey, RendererOverlayHighlight)>,
    picker: Picker,
    generation: u64,
}

impl OverlayState {
    #[inline]
    pub(in crate::runtime) fn captures_pointer(&self) -> bool {
        !matches!(self.picker, Picker::Idle)
    }

    #[inline]
    pub(in crate::runtime) fn inspecting(&self) -> bool {
        matches!(self.picker, Picker::Search(_))
    }

    pub(in crate::runtime) fn generation(&self) -> u64 {
        self.generation
    }
}

impl PageVm {
    pub(in crate::runtime) fn set_overlay_inspect_mode(
        &mut self,
        session_id: Option<&str>,
        colors: Option<[[u8; 4]; 4]>,
    ) {
        let session = DevToolsSessionKey::from_wire_session_id(session_id);
        if let Some(colors) = colors {
            if let Picker::Search(previous) = std::mem::take(&mut self.devtools.overlay.picker)
                && previous.session != session
            {
                self.send_overlay_event(
                    previous.session,
                    "Overlay.inspectModeCanceled",
                    serde_json::json!({}),
                );
            }
            self.devtools.overlay.picker =
                Picker::Search(Box::new(PickSession { session, colors }));
            self.devtools.overlay.highlight = None;
            self.overlay_changed();
        } else {
            self.remove_overlay_session(&session);
        }
    }

    pub(in crate::runtime) fn remove_overlay_session(&mut self, session: &DevToolsSessionKey) {
        if matches!(&self.devtools.overlay.picker, Picker::Search(current) if &current.session == session)
        {
            self.devtools.overlay.picker = Picker::Idle;
            self.overlay_changed();
        }
        self.clear_overlay_highlight(session);
    }

    // Browser revokes the session before acknowledging detach. The renderer
    // finalizer runs asynchronously, so another session can already send
    // input or capture a frame before remove_overlay_session runs.
    fn overlay_owner_retiring(&self, session: &DevToolsSessionKey) -> bool {
        self.devtools_target()
            .io_ref()
            .session_is_detaching(self.devtools_agent_token(), session)
    }

    pub(in crate::runtime) fn cancel_overlay_inspection(&mut self) -> bool {
        let Picker::Search(current) = &self.devtools.overlay.picker else {
            return false;
        };
        let session = current.session.clone();
        if self.overlay_owner_retiring(&session) {
            return false;
        }
        self.remove_overlay_session(&session);
        self.send_overlay_event(
            session,
            "Overlay.inspectModeCanceled",
            serde_json::json!({}),
        );
        true
    }

    fn send_overlay_event(
        &self,
        session: DevToolsSessionKey,
        method: &'static str,
        params: serde_json::Value,
    ) {
        let message = RendererRuntimeInspectorMessage::protocol(
            serde_json::json!({"method": method, "params": params}),
        );
        let batch = RendererRuntimeInspectorMessageBatch::new(
            self.devtools_agent_token(),
            session,
            vec![message],
        );
        self.append_renderer_output_records(vec![PendingRendererOutputRecord::observation(
            None,
            RendererProtocolObservation::RuntimeInspector(batch),
        )]);
    }

    /// Picking uses the inspected document's own hit test and backend node ids.
    /// No inspector markup or synthetic pointer events enter the document.
    pub(in crate::runtime) fn inspect_overlay_pointer(
        &mut self,
        event: &str,
        x: f64,
        y: f64,
    ) -> Result<bool> {
        let current = match &self.devtools.overlay.picker {
            Picker::Idle => return Ok(false),
            Picker::AwaitRelease => {
                if matches!(event, "mouseup" | "mousedown") {
                    self.devtools.overlay.picker = Picker::Idle;
                    // A release at the picked point won't trigger a position update.
                    #[cfg(feature = "molio")]
                    self.wake_viewport_frames();
                }
                return Ok(event == "mouseup");
            }
            Picker::Search(current) if self.overlay_owner_retiring(&current.session) => {
                return Ok(false);
            }
            Picker::Search(current) => current,
        };
        if !matches!(event, "mousemove" | "mousedown") {
            return Ok(event == "mouseup");
        }
        let session = current.session.clone();
        let colors = current.colors;
        let hit = self.document_hit_test(session.wire_session_id(), x, y, false, false)?;
        let Some(hit) = hit else {
            self.clear_overlay_highlight(&session);
            return Ok(true);
        };
        let backend_id = hit.node.backend_node_id;
        if event == "mousedown" {
            self.devtools.overlay.picker = Picker::AwaitRelease;
            self.clear_overlay_highlight(&session);
            self.send_overlay_event(
                session,
                "Overlay.inspectNodeRequested",
                serde_json::json!({"backendNodeId": backend_id}),
            );
        } else {
            if matches!(&self.devtools.overlay.highlight,
                Some((owner, RendererOverlayHighlight::Node {
                    target: RendererOverlayNode::Node(RendererDomNodeReference::BackendNodeId(id)), ..
                })) if owner == &session && *id == backend_id)
            {
                return Ok(true);
            }
            self.devtools.overlay.highlight = Some((
                session.clone(),
                RendererOverlayHighlight::Node {
                    target: RendererOverlayNode::Node(RendererDomNodeReference::BackendNodeId(
                        backend_id,
                    )),
                    box_colors: colors,
                },
            ));
            self.overlay_changed();
            if hit.node.node_id != 0 {
                self.send_overlay_event(
                    session,
                    "Overlay.nodeHighlightRequested",
                    serde_json::json!({"nodeId":hit.node.node_id}),
                );
            }
        }
        Ok(true)
    }

    #[cfg(feature = "molio")]
    pub(in crate::runtime) fn clear_inspection_highlight(&mut self) {
        if let Picker::Search(current) = &self.devtools.overlay.picker {
            let session = current.session.clone();
            self.clear_overlay_highlight(&session);
        }
    }

    fn clear_overlay_highlight(&mut self, session: &DevToolsSessionKey) {
        if self
            .devtools
            .overlay
            .highlight
            .as_ref()
            .is_some_and(|(owner, _)| owner == session)
        {
            self.devtools.overlay.highlight = None;
            self.overlay_changed();
        }
    }

    fn overlay_changed(&mut self) {
        self.devtools.overlay.generation = self.devtools.overlay.generation.wrapping_add(1);
        #[cfg(feature = "molio")]
        self.wake_viewport_frames();
    }

    pub(in crate::runtime) fn set_overlay_highlight(
        &mut self,
        session_id: Option<&str>,
        highlight: Option<RendererOverlayHighlight>,
    ) -> Result<()> {
        let session = DevToolsSessionKey::from_wire_session_id(session_id);
        let Some(mut highlight) = highlight else {
            self.clear_overlay_highlight(&session);
            return Ok(());
        };
        if let RendererOverlayHighlight::Node { target, .. } = &mut highlight {
            let handle = match target {
                RendererOverlayNode::Node(reference) => {
                    self.live_handle_for_document_node_reference(reference.clone())
                }
                RendererOverlayNode::RuntimeObject(object_id) => self
                    .vm_mut()
                    .live_node_handle_for_runtime_object_id(session_id, object_id)?,
            };
            let id = handle
                .and_then(|handle| self.renderer_backend_node_id_for_live_handle(handle))
                .ok_or_else(|| anyhow::anyhow!("Could not find node with given id"))?;
            *target = RendererOverlayNode::Node(RendererDomNodeReference::BackendNodeId(id));
        }
        self.devtools.overlay.highlight = Some((session, highlight));
        self.overlay_changed();
        Ok(())
    }

    pub(in crate::runtime) fn paint_overlay_highlight(
        &mut self,
        mut snapshot: PaintSnapshot,
    ) -> PaintSnapshot {
        let Some((owner, highlight)) = self.devtools.overlay.highlight.as_ref() else {
            return snapshot;
        };
        if self.overlay_owner_retiring(owner) {
            return snapshot;
        }
        match highlight.clone() {
            RendererOverlayHighlight::Rect {
                rect,
                fill,
                outline,
            } => {
                let [x, y, width, height] = rect.map(f64::from);
                let rect = rect_quad(x, y, width, height);
                fill_quad(&mut snapshot, rect, None, fill);
                let edge = rect_quad(x - 0.5, y - 0.5, width + 1.0, height + 1.0);
                let interior = rect_quad(
                    x + 0.5,
                    y + 0.5,
                    (width - 1.0).max(0.0),
                    (height - 1.0).max(0.0),
                );
                fill_quad(&mut snapshot, edge, Some(interior), outline);
            }
            RendererOverlayHighlight::Node {
                target: RendererOverlayNode::Node(reference),
                box_colors,
            } => {
                if let Ok(Some(geometry)) = self.document_geometry_for_node(reference) {
                    paint_node(&mut snapshot, geometry, box_colors);
                }
            }
            RendererOverlayHighlight::Node {
                target: RendererOverlayNode::RuntimeObject(_),
                ..
            } => {
                unreachable!("overlay node highlights retain their resolved node identity");
            }
        }
        snapshot
    }
}

fn paint_node(
    snapshot: &mut PaintSnapshot,
    geometry: RendererDocumentNodeGeometry,
    colors: [[u8; 4]; 4],
) {
    let [content, padding, border, margin] = colors;
    match geometry {
        RendererDocumentNodeGeometry::FoundElement { box_model, .. } => {
            fill_quad(snapshot, box_model.margin, Some(box_model.border), margin);
            fill_quad(snapshot, box_model.border, Some(box_model.padding), border);
            fill_quad(
                snapshot,
                box_model.padding,
                Some(box_model.content),
                padding,
            );
            fill_quad(snapshot, box_model.content, None, content);
        }
        RendererDocumentNodeGeometry::FoundNonElement { content_quads } => {
            for quad in content_quads {
                fill_quad(snapshot, quad, None, content);
            }
        }
        RendererDocumentNodeGeometry::NoLayoutObject | RendererDocumentNodeGeometry::NotElement => {
        }
    }
}

fn rect_quad(x: f64, y: f64, w: f64, h: f64) -> RendererGeometryQuad {
    RendererGeometryQuad {
        points: [x, y, x + w, y, x + w, y + h, x, y + h],
    }
}

fn fill_quad(
    snapshot: &mut PaintSnapshot,
    outer: RendererGeometryQuad,
    inner: Option<RendererGeometryQuad>,
    color: [u8; 4],
) {
    if color[3] == 0 {
        return;
    }
    let mut path = quad_path(outer);
    let transform = snapshot.viewport_to_surface;
    if let Some(inner) = inner {
        // The clip bounds the ring even when the inner quad crosses its edges.
        snapshot.push_fragment(PaintFragment::PushClip {
            shape: PaintShape::Path(path.clone()),
            transform,
        });
        path.elements.extend(quad_path(inner).elements);
    }
    let [r, g, b, a] = color.map(|channel| f32::from(channel) / 255.0);
    snapshot.push_fragment(PaintFragment::Fill {
        shape: PaintShape::Path(path),
        fill_rule: PaintFillRule::EvenOdd,
        brush: PaintBrush::Solid(PaintColor::new(r, g, b, a)),
        transform,
    });
    if inner.is_some() {
        snapshot.push_fragment(PaintFragment::PopLayer);
    }
}

fn quad_path(quad: RendererGeometryQuad) -> PaintPath {
    let [x1, y1, x2, y2, x3, y3, x4, y4] = quad.points.map(|coordinate| coordinate as f32);
    let min_x = x1.min(x2).min(x3).min(x4);
    let max_x = x1.max(x2).max(x3).max(x4);
    let min_y = y1.min(y2).min(y3).min(y4);
    let max_y = y1.max(y2).max(y3).max(y4);
    PaintPath {
        elements: vec![
            PaintPathElement::MoveTo(PaintPoint::new(x1, y1)),
            PaintPathElement::LineTo(PaintPoint::new(x2, y2)),
            PaintPathElement::LineTo(PaintPoint::new(x3, y3)),
            PaintPathElement::LineTo(PaintPoint::new(x4, y4)),
            PaintPathElement::Close,
        ],
        bounds: PaintRect::new(min_x, min_y, max_x - min_x, max_y - min_y),
    }
}
