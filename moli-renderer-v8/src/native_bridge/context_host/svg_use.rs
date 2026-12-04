use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

use indexmap::IndexSet;
use moli_image::SvgUseDocument;
use url::Url;

use super::{
    OwnerDispatchScope, PageScriptHost, PendingImageLoadEventOwner, WindowDocumentOwner,
    WindowDocumentTaskTarget,
};
use crate::{
    context_bootstrap::construct_original_event,
    document_runtime::{DomHandle, EventTargetHandle},
    frame_owner_model::FrameDocumentTaskOwner,
    page_task_queue::RendererPageSvgUseEvent,
    types::SubresourceRequestInitiatorType,
};

const MAX_USE_DOCUMENTS: usize = 2_048;
const MAX_RETAINED_SVG_BYTES: usize = moli_image::MAX_ENCODED_SVG_BYTES;

struct SvgUseSource {
    document: DomHandle,
    encoded: Arc<[u8]>,
    // Shared only by roots that still need the old renderer during migration.
    legacy: OnceLock<Option<Arc<SvgUseDocument>>>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct SvgUseResourceKey {
    document: DomHandle,
    url: Url,
}

#[derive(Clone, Debug)]
pub(crate) struct SvgUseLoad {
    key: SvgUseResourceKey,
    owner: FrameDocumentTaskOwner,
}

impl SvgUseLoad {
    pub(crate) fn url(&self) -> &Url {
        &self.key.url
    }

    pub(crate) fn owner(&self) -> FrameDocumentTaskOwner {
        self.owner
    }
}

pub(crate) struct SvgUseRequest {
    pub(crate) load: SvgUseLoad,
    pub(crate) dispatch_scope: OwnerDispatchScope,
    element: DomHandle,
    sequence: u64,
}

enum SvgUseResource {
    Pending {
        owner: FrameDocumentTaskOwner,
        elements: IndexSet<DomHandle>,
    },
    Ready(SvgUseSource),
    Failed,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum SvgUseTerminal {
    Load,
    Error,
}

enum SvgUseClientState {
    Checking,
    WaitingForResource,
    EventQueued(SvgUseTerminal),
    Finished(SvgUseTerminal),
}

struct SvgUseClient {
    key: SvgUseResourceKey,
    href: String,
    fragment: String,
    target: WindowDocumentTaskTarget,
    sequence: u64,
    delay: Option<PendingImageLoadEventOwner>,
    state: SvgUseClientState,
}

#[derive(Default)]
pub(super) struct SvgUseResources {
    slots: HashMap<SvgUseResourceKey, SvgUseResource>,
    clients: HashMap<DomHandle, SvgUseClient>,
    next_sequence: u64,
    retained_bytes: usize,
}

impl PageScriptHost {
    fn connected_svg_use_href(&self, element: DomHandle) -> Option<(DomHandle, &str)> {
        let node = self.dom_host().node(element)?;
        let tag = node.as_element()?;
        if !node.is_connected()
            || !tag.is_svg_element("use")
            || self.dom_host().is_svg_use_instance_member(element)
        {
            return None;
        }
        Some((node.owner_document()?, tag.svg_href()?))
    }

    fn resolve_svg_use_reference(
        &self,
        document: DomHandle,
        href: &str,
    ) -> Option<(SvgUseResourceKey, String)> {
        let href = href.trim();
        if href.starts_with('#') {
            return None;
        }
        let mut url = self
            .document_base_url_for_handle(document)
            .join(href)
            .ok()?;
        let fragment = url.fragment().filter(|fragment| !fragment.is_empty())?;
        let fragment = percent_encoding::percent_decode_str(fragment)
            .decode_utf8()
            .ok()?
            .into_owned();
        url.set_fragment(None);
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let mut document_url = self.document_url_for_handle(document);
        document_url.set_fragment(None);
        (url != document_url).then_some((SvgUseResourceKey { document, url }, fragment))
    }

    fn svg_use_target(&self, element: DomHandle) -> Option<WindowDocumentTaskTarget> {
        self.current_window_document_task_target_for_dispatch_scope(
            self.owner_dispatch_scope_for_node(element)?,
        )
    }

    pub(crate) fn legacy_svg_use_reference(
        &self,
        element: DomHandle,
    ) -> Option<(Arc<SvgUseDocument>, String)> {
        let client = self.svg_use_resources.clients.get(&element)?;
        if !matches!(
            client.state,
            SvgUseClientState::EventQueued(SvgUseTerminal::Load)
                | SvgUseClientState::Finished(SvgUseTerminal::Load)
        ) {
            return None;
        }
        if !self.svg_use_client_is_current(element, client) {
            return None;
        }
        match self.svg_use_resources.slots.get(&client.key)? {
            SvgUseResource::Ready(source) => {
                let document = source
                    .legacy
                    .get_or_init(|| SvgUseDocument::from_bytes(&source.encoded).map(Arc::new))
                    .as_ref()?;
                Some((document.clone(), client.fragment.clone()))
            }
            SvgUseResource::Pending { .. } | SvgUseResource::Failed => None,
        }
    }

    /// A change of fragment in the same fetched document keeps the element's
    /// existing admission and resource notification.
    pub(crate) fn begin_svg_use_request(&mut self, element: DomHandle) -> Option<SvgUseRequest> {
        let Some((document, href)) = self.connected_svg_use_href(element) else {
            self.retire_svg_use_client(element);
            return None;
        };
        let Some(target) = self.svg_use_target(element) else {
            self.retire_svg_use_client(element);
            return None;
        };
        let WindowDocumentOwner::Frame(owner) = target.owner() else {
            self.retire_svg_use_client(element);
            return None;
        };
        // The admitted URL belongs to this attribute value and Document. A
        // same-document navigation can change the base for future references.
        if self
            .svg_use_resources
            .clients
            .get(&element)
            .is_some_and(|client| {
                client.key.document == document && client.target == target && client.href == href
            })
        {
            return None;
        }
        let Some((key, fragment)) = self.resolve_svg_use_reference(document, href) else {
            self.retire_svg_use_client(element);
            return None;
        };
        let href = href.to_owned();
        if let Some(client) = self.svg_use_resources.clients.get_mut(&element)
            && client.key == key
            && client.target == target
        {
            client.href = href;
            client.fragment = fragment;
            self.install_ready_svg_use(element);
            return None;
        }
        self.retire_svg_use_client(element);
        let delay = self.accept_image_load_delay(element, key.document, true)?;
        self.svg_use_resources.next_sequence += 1;
        let sequence = self.svg_use_resources.next_sequence;
        self.svg_use_resources.clients.insert(
            element,
            SvgUseClient {
                key: key.clone(),
                href,
                fragment,
                target,
                sequence,
                delay: Some(delay),
                state: SvgUseClientState::Checking,
            },
        );
        Some(SvgUseRequest {
            load: SvgUseLoad { key, owner },
            dispatch_scope: target.dispatch_scope(),
            element,
            sequence,
        })
    }

    /// Admit the exact element after checking policy. Only the first admitted
    /// reference starts a network request.
    pub(crate) fn admit_svg_use_request(&mut self, request: &SvgUseRequest, allowed: bool) -> bool {
        let Some(client) = self.svg_use_resources.clients.get(&request.element) else {
            return false;
        };
        if client.sequence != request.sequence
            || !matches!(client.state, SvgUseClientState::Checking)
        {
            return false;
        }
        if !self.svg_use_client_is_current(request.element, client) {
            self.retire_svg_use_client(request.element);
            return false;
        }
        if !allowed {
            self.queue_svg_use_terminal(request.element, SvgUseTerminal::Error);
            return false;
        }
        let has_capacity = self.svg_use_resources.slots.len() < MAX_USE_DOCUMENTS;
        let key = &request.load.key;
        let start = match self.svg_use_resources.slots.get_mut(key) {
            Some(SvgUseResource::Pending { elements, .. }) => {
                elements.insert(request.element);
                false
            }
            Some(SvgUseResource::Ready(_)) => {
                self.install_ready_svg_use(request.element);
                self.queue_svg_use_terminal(request.element, SvgUseTerminal::Load);
                return false;
            }
            Some(SvgUseResource::Failed) => {
                self.queue_svg_use_terminal(request.element, SvgUseTerminal::Error);
                return false;
            }
            None if has_capacity => {
                self.svg_use_resources.slots.insert(
                    key.clone(),
                    SvgUseResource::Pending {
                        owner: request.load.owner,
                        elements: IndexSet::from([request.element]),
                    },
                );
                true
            }
            None => {
                self.queue_svg_use_terminal(request.element, SvgUseTerminal::Error);
                return false;
            }
        };
        self.svg_use_resources
            .clients
            .get_mut(&request.element)
            .unwrap()
            .state = SvgUseClientState::WaitingForResource;
        start
    }

    pub(crate) fn finish_svg_use_load(
        &mut self,
        load: &SvgUseLoad,
        response: Option<(&Url, &[u8])>,
    ) {
        let Some(SvgUseResource::Pending { owner, elements }) =
            self.svg_use_resources.slots.get_mut(&load.key)
        else {
            return;
        };
        if *owner != load.owner {
            return;
        }
        let elements = std::mem::take(elements);
        let source = response.and_then(|(url, bytes)| self.parse_svg_use_source(url, bytes));
        let terminal = if let Some(source) = source {
            self.svg_use_resources.retained_bytes += source.encoded.len();
            self.svg_use_resources
                .slots
                .insert(load.key.clone(), SvgUseResource::Ready(source));
            SvgUseTerminal::Load
        } else {
            self.svg_use_resources
                .slots
                .insert(load.key.clone(), SvgUseResource::Failed);
            SvgUseTerminal::Error
        };
        for element in elements {
            if terminal == SvgUseTerminal::Load {
                self.install_ready_svg_use(element);
            }
            self.queue_svg_use_terminal(element, terminal);
        }
    }

    fn parse_svg_use_source(&mut self, url: &Url, bytes: &[u8]) -> Option<SvgUseSource> {
        if bytes.len() > MAX_RETAINED_SVG_BYTES - self.svg_use_resources.retained_bytes {
            return None;
        }
        let text = std::str::from_utf8(bytes)
            .ok()?
            .trim_start_matches('\u{feff}');
        let runtime = unsafe { &mut *self.document_runtime };
        let document = runtime.dom_host_mut().install_svg_use_resource_document(
            url.clone(),
            |host, document| {
                moli_parser::XmlParser.parse_inert_tree_into_document(host, document, text)
            },
        )?;
        Some(SvgUseSource {
            document,
            encoded: Arc::from(bytes),
            legacy: OnceLock::new(),
        })
    }

    fn install_ready_svg_use(&mut self, element: DomHandle) {
        let Some(client) = self.svg_use_resources.clients.get(&element) else {
            return;
        };
        if !self.svg_use_client_is_current(element, client)
            || !matches!(
                client.state,
                SvgUseClientState::Checking
                    | SvgUseClientState::WaitingForResource
                    | SvgUseClientState::EventQueued(SvgUseTerminal::Load)
                    | SvgUseClientState::Finished(SvgUseTerminal::Load)
            )
        {
            return;
        }
        let Some(SvgUseResource::Ready(source)) = self.svg_use_resources.slots.get(&client.key)
        else {
            return;
        };
        let document = client.key.document;
        let target = self
            .dom_host()
            .svg_use_resource_target(source.document, &client.fragment)
            .filter(|&target| self.dom_host().svg_element(target).is_some());
        if self
            .dom_host()
            .svg_use_instance(element)
            .is_some_and(|(_, instance)| Some(instance.source_root()) == target)
        {
            return;
        }
        self.retire_external_use_instance(element);
        let runtime = unsafe { &mut *self.document_runtime };
        if let Some(target) = target {
            for node in runtime.materialize_svg_use_reference(element, target) {
                self.retire_computed_style_for_inactive_handle(node);
            }
        }
        self.note_realtime_document_layout_input_change(document);
        self.image_resources.bump_visual_generation();
    }

    fn retire_external_use_instance(&mut self, element: DomHandle) {
        let Some((_, instance)) = self.dom_host().svg_use_instance(element) else {
            return;
        };
        if !self
            .dom_host()
            .is_svg_use_resource_document(instance.source_document())
        {
            return;
        }
        let runtime = unsafe { &mut *self.document_runtime };
        for node in runtime.dom_host_mut().retire_svg_use_instance_root(element) {
            self.retire_computed_style_for_inactive_handle(node);
        }
    }

    fn queue_svg_use_terminal(&mut self, element: DomHandle, terminal: SvgUseTerminal) {
        let Some(client) = self.svg_use_resources.clients.get(&element) else {
            return;
        };
        if !self.svg_use_client_is_current(element, client) {
            self.retire_svg_use_client(element);
            return;
        }
        let client = self.svg_use_resources.clients.get_mut(&element).unwrap();
        client.state = SvgUseClientState::EventQueued(terminal);
        let sequence = client.sequence;
        if !self
            .page_dom_manipulation_sender()
            .is_some_and(|sender| sender.send_svg_use_event(element, sequence).is_ok())
        {
            self.retire_svg_use_client(element);
        }
    }

    fn svg_use_client_is_current(&self, element: DomHandle, client: &SvgUseClient) -> bool {
        self.connected_svg_use_href(element) == Some((client.key.document, client.href.as_str()))
            && self.svg_use_target(element) == Some(client.target)
    }

    pub(crate) fn dispatch_svg_use_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        task: RendererPageSvgUseEvent,
    ) -> bool {
        let Some(client) = self.svg_use_resources.clients.get(&task.element) else {
            return false;
        };
        if client.sequence != task.sequence {
            return false;
        }
        let SvgUseClientState::EventQueued(terminal) = client.state else {
            return false;
        };
        if !self.svg_use_client_is_current(task.element, client) {
            self.retire_svg_use_client(task.element);
            return false;
        }

        let client = self
            .svg_use_resources
            .clients
            .get_mut(&task.element)
            .unwrap();
        client.state = SvgUseClientState::Finished(terminal);
        let target = client.target;
        let delay = client.delay.take();
        let dispatched = self.dispatch_svg_use_terminal(scope, target, task.element, terminal);
        if let Some(delay) = delay {
            self.settle_pending_image_load_owner(delay, true);
        }
        dispatched
    }

    fn dispatch_svg_use_terminal(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        target: WindowDocumentTaskTarget,
        element: DomHandle,
        terminal: SvgUseTerminal,
    ) -> bool {
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let dispatch_scope = target.dispatch_scope();
        let previous = dispatch_scope.enter(scope);
        let event_name = match terminal {
            SvgUseTerminal::Load => "load",
            SvgUseTerminal::Error => "error",
        };
        let dispatched = construct_original_event(scope, event_name).is_some_and(|event| {
            let host_ptr = self as *mut PageScriptHost;
            let runtime = unsafe { &mut *self.document_runtime };
            let _ = runtime.dispatch_public_event_best_effort(
                scope,
                host_ptr,
                EventTargetHandle::Node(element),
                event,
                "SVG use event",
            );
            true
        });
        dispatch_scope.restore(scope, previous);
        dispatched
    }

    fn retire_svg_use_client(&mut self, element: DomHandle) {
        let Some(client) = self.svg_use_resources.clients.remove(&element) else {
            return;
        };
        self.retire_external_use_instance(element);
        if let Some(SvgUseResource::Pending { elements, .. }) =
            self.svg_use_resources.slots.get_mut(&client.key)
        {
            elements.shift_remove(&element);
        }
        if let Some(delay) = client.delay {
            self.settle_pending_image_load_owner(delay, true);
        }
    }

    pub(crate) fn retire_disconnected_svg_use_clients(&mut self, roots: Vec<DomHandle>) {
        if self.svg_use_resources.clients.is_empty() {
            return;
        }
        let clients = roots
            .into_iter()
            .filter(|&root| !self.dom_host().is_connected(root))
            .flat_map(|root| self.dom_host().shadow_including_subtree(root))
            .filter(|element| self.svg_use_resources.clients.contains_key(element))
            .collect::<Vec<_>>();
        for element in clients {
            self.retire_svg_use_client(element);
        }
    }

    pub(super) fn retire_svg_use_resources_for_document(&mut self, document: DomHandle) {
        let clients = self
            .svg_use_resources
            .clients
            .extract_if(|_, client| client.key.document == document)
            .collect::<Vec<_>>();
        for (element, client) in clients {
            self.retire_external_use_instance(element);
            if let Some(delay) = client.delay {
                self.settle_pending_image_load_owner(delay, false);
            }
        }
        let sources = self
            .svg_use_resources
            .slots
            .extract_if(|key, _| key.document == document)
            .filter_map(|(_, resource)| match resource {
                SvgUseResource::Ready(source) => Some(source),
                _ => None,
            })
            .collect::<Vec<_>>();
        for source in sources {
            self.svg_use_resources.retained_bytes -= source.encoded.len();
            self.style_engine
                .retire_document_style_world(source.document);
            let runtime = unsafe { &mut *self.document_runtime };
            runtime
                .dom_host_mut()
                .retire_svg_use_resource_document(source.document);
        }
    }

    pub(crate) fn queue_document_svg_use_loads(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        document: DomHandle,
    ) {
        let runtime = unsafe { &mut *self.document_runtime };
        for handle in runtime.reconcile_local_svg_uses(&[document], None) {
            self.retire_computed_style_for_inactive_handle(handle);
        }
        for element in self.dom_host().svg_use_candidate_handles() {
            if self.dom_host().owner_document_handle(element) != Some(document) {
                continue;
            }
            crate::network_host::queue_svg_use_resource(
                scope,
                self,
                element,
                SubresourceRequestInitiatorType::Parser,
            );
        }
    }
}
