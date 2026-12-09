//! Translate the live graph on its JS owner. A native graph retains no V8
//! handles. Forward edges keep downstream nodes alive only while needed.

use super::*;
use dsp::realtime::{Completion, Player, Processor, Route};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

const ACTIVE: &str = "__moliAudioLiveSources";
const NODE_ID: &str = "__moliAudioLiveNode";
const GAIN_CONTEXT: &str = "__moliAudioGainContext";
const RESOURCE: &str = "__moliAudioResource";
const MAX_NODES: usize = 512;
const MAX_SOURCES: u32 = 128;

#[derive(Debug)]
pub enum SourceEvent {
    Ended,
    Drained,
}

pub type RegisterEnd = for<'s, 'i> fn(
    &mut v8::PinScope<'s, 'i>,
    v8::Local<'s, v8::Object>,
    SourceEvent,
) -> Option<Completion>;

struct Session {
    player: RefCell<Player>,
    next_node: Cell<u64>,
    register: RegisterEnd,
}

impl Session {
    fn id<'s>(&self, scope: &mut v8::PinScope<'s, '_>, node: v8::Local<'s, v8::Object>) -> u64 {
        if let Some(id) = web_audio_number_slot(scope, node, NODE_ID) {
            return id as u64;
        }
        let id = self.next_node.get();
        self.next_node.set(id + 1);
        set_web_audio_number_slot(scope, node, NODE_ID, id as f64);
        id
    }
}

#[derive(Clone)]
enum Resource {
    Session(Rc<Session>),
    Samples(Arc<[Vec<f32>]>),
}

impl Resource {
    fn pcm_bytes(&self) -> i64 {
        match self {
            Self::Session(_) => 0,
            Self::Samples(pcm) => {
                (pcm.iter().map(Vec::capacity).sum::<usize>() * size_of::<f32>()) as i64
            }
        }
    }
}

#[derive(Default)]
struct Resources {
    next: Cell<u64>,
    entries: RefCell<HashMap<u64, (v8::Weak<v8::Object>, Resource)>>,
}

fn store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    resource: Resource,
) {
    let realm = object
        .get_creation_context(scope)
        .expect("audio object realm");
    let resources = realm.get_slot::<Resources>().unwrap_or_else(|| {
        let resources = Rc::new(Resources::default());
        realm.set_slot(resources.clone());
        resources
    });
    let id = resources.next.get();
    resources.next.set(id + 1);
    set_web_audio_number_slot(scope, object, RESOURCE, id as f64);
    // A small AudioBuffer wrapper can own tens of megabytes. Account for the
    // shared allocation once, until it is collected or copied into JS views.
    let bytes = resource.pcm_bytes();
    if bytes != 0 {
        scope.adjust_amount_of_external_allocated_memory(bytes);
    }
    let registry = resources.clone();
    let handle = v8::Weak::with_finalizer(
        scope,
        object,
        Box::new(move |isolate| {
            if registry.entries.borrow_mut().remove(&id).is_some() && bytes != 0 {
                isolate.adjust_amount_of_external_allocated_memory(-bytes);
            }
        }),
    );
    resources
        .entries
        .borrow_mut()
        .insert(id, (handle, resource));
}

fn resource<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    take: bool,
) -> Option<Resource> {
    let id = web_audio_number_slot(scope, object, RESOURCE)? as u64;
    let resources = object
        .get_creation_context(scope)?
        .get_slot::<Resources>()?;
    if take {
        let resource = resources.entries.borrow_mut().remove(&id)?.1;
        let bytes = resource.pcm_bytes();
        if bytes != 0 {
            scope.adjust_amount_of_external_allocated_memory(-bytes);
        }
        Some(resource)
    } else {
        Some(resources.entries.borrow().get(&id)?.1.clone())
    }
}

pub(in crate::web_audio) fn cache_samples<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    buffer: v8::Local<'s, v8::Object>,
    samples: Arc<[Vec<f32>]>,
) {
    store(scope, buffer, Resource::Samples(samples));
}

pub(in crate::web_audio) fn samples<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    buffer: v8::Local<'s, v8::Object>,
    take: bool,
) -> Option<Arc<[Vec<f32>]>> {
    let Resource::Samples(pcm) = resource(scope, buffer, take)? else {
        return None;
    };
    Some(pcm)
}

pub struct WindowAudio(std::rc::Weak<Resources>);

impl WindowAudio {
    pub fn retire(self) {
        if let Some(resources) = self.0.upgrade() {
            resources
                .entries
                .borrow_mut()
                .retain(|_, (_, item)| matches!(item, Resource::Samples(_)));
        }
    }
}

pub fn initialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    register: RegisterEnd,
) -> WindowAudio {
    let rate = audio_context_sample_rate(scope, context);
    let session = Rc::new(Session {
        player: RefCell::new(Player::new(rate)),
        next_node: Cell::new(1),
        register,
    });
    store(scope, context, Resource::Session(session));
    let realm = context
        .get_creation_context(scope)
        .expect("audio context realm");
    WindowAudio(Rc::downgrade(
        &realm
            .get_slot::<Resources>()
            .expect("installed audio storage"),
    ))
}

fn session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<Rc<Session>> {
    let Resource::Session(session) = resource(scope, context, false)? else {
        return None;
    };
    Some(session)
}

pub fn has_device_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> bool {
    session(scope, context).is_some()
}

pub(in crate::web_audio) fn current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    Some(session(scope, context)?.player.borrow().time())
}

pub fn set_running<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    running: bool,
) -> bool {
    let Some(state) = session(scope, context) else {
        return false;
    };
    if !state.player.borrow_mut().set_running(running) {
        set_private_value(scope, context, ACTIVE, v8::undefined(scope).into());
    }
    true
}

pub(in crate::web_audio) fn close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    let Resource::Session(state) = resource(scope, context, true)? else {
        return None;
    };
    set_private_value(scope, context, ACTIVE, v8::undefined(scope).into());
    Some(state.player.borrow().time())
}

pub(in crate::web_audio) fn start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    buffer: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(context) = node_context(scope, node) else {
        return false;
    };
    let Some(state) = session(scope, context) else {
        return false;
    };
    if web_audio_array_slot(scope, context, ACTIVE).is_some_and(|a| a.length() >= MAX_SOURCES) {
        return true;
    }
    let samples = if let Some(pcm) = samples(scope, buffer, false) {
        pcm
    } else {
        let acquired = buffer::acquire(scope, buffer);
        let mut budget = dsp::MAX_PCM_BYTES / size_of::<f32>();
        let Ok(channels) = buffer::render_channels(scope, acquired, &mut budget) else {
            return true;
        };
        channels.into()
    };
    let rate = audio_context_sample_rate(scope, context);
    let start = web_audio_number_slot(scope, node, START_TIME)
        .unwrap_or(0.0)
        .max(state.player.borrow().time());
    let stop = web_audio_number_slot(scope, node, STOP_TIME).unwrap_or(f64::INFINITY);
    let parameters = source::buffer_source_parameters(scope, node)
        .map(|parameter| audio_param::render_value(scope, parameter, rate));
    let source = source::buffer_source(
        scope,
        node,
        dsp::BufferSourceSchedule::new(start, stop, rate),
        rate,
        samples,
        true,
        parameters,
    );
    let done = (state.register)(scope, node, SourceEvent::Ended);
    add_edge(scope, context, ACTIVE, node);
    refresh(
        scope,
        context,
        &state,
        Some((node, Processor::Source(Box::new(source), done))),
    );
    true
}

pub(super) fn stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    when: f64,
) {
    if let Some(id) = web_audio_number_slot(scope, node, NODE_ID)
        && let Some(context) = node_context(scope, node)
        && let Some(state) = session(scope, context)
    {
        state.player.borrow().stop(id as u64, when);
    }
}

pub fn finish<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    event: SourceEvent,
) -> bool {
    let Some(context) = node_context(scope, node) else {
        return false;
    };
    let Some(state) = session(scope, context) else {
        return false;
    };
    let ended = matches!(event, SourceEvent::Ended);
    let id = state.id(scope, node);
    if !ended
        || !state
            .player
            .borrow()
            .drain(id, || (state.register)(scope, node, SourceEvent::Drained))
    {
        remove_edge(scope, context, ACTIVE, node);
        refresh(scope, context, &state, None);
    }
    ended
}

pub(in crate::web_audio) fn gain_changed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    param: v8::Local<'s, v8::Object>,
) {
    if let Some(context) = web_audio_object_slot(scope, param, GAIN_CONTEXT) {
        routing_changed(scope, context);
    }
}

pub(super) fn routing_changed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(state) = session(scope, context) else {
        return false;
    };
    if web_audio_array_slot(scope, context, ACTIVE).is_some_and(|a| a.length() != 0) {
        refresh(scope, context, &state, None);
    }
    true
}

fn refresh<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    state: &Session,
    mut new_source: Option<(v8::Local<'s, v8::Object>, Processor)>,
) {
    let mut nodes = objects(scope, context, ACTIVE);
    let mut ids: HashMap<_, _> = nodes
        .iter()
        .enumerate()
        .map(|(i, &node)| (node, i))
        .collect();
    let mut routes = Vec::new();
    let rate = audio_context_sample_rate(scope, context);
    while let Some(&node) = nodes.get(routes.len()) {
        let id = state.id(scope, node);
        let mut outputs = Vec::new();
        for edge in connections(scope, node, OUTPUTS) {
            if nodes.len() >= MAX_NODES && !ids.contains_key(&edge.destination) {
                continue;
            }
            let index = *ids.entry(edge.destination).or_insert_with(|| {
                nodes.push(edge.destination);
                nodes.len() - 1
            });
            outputs.push(index);
        }
        let instance = WebApiInstance::from_object(scope, node);
        let processor = if new_source
            .as_ref()
            .is_some_and(|(object, _)| *object == node)
        {
            new_source.take().map(|(_, source)| source)
        } else if instance
            .is_some_and(|i| i.implements(scope, web_api_interfaces::GainNode::DESCRIPTOR))
        {
            let gain = gain::gain_parameter(scope, node);
            set_private_value(scope, gain, GAIN_CONTEXT, context.into());
            Some(Processor::Gain(Box::new(audio_param::render_value(
                scope, gain, rate,
            ))))
        } else if state.player.borrow().contains(id) {
            None
        } else if instance.is_some_and(|i| {
            i.implements(
                scope,
                web_api_interfaces::DynamicsCompressorNode::DESCRIPTOR,
            )
        }) {
            Some(Processor::Compressor(Box::new(dsp::Compressor::new(
                compressor::render_parameters(scope, node)
                    .map(|param| audio_param::render_value(scope, param, rate)),
            ))))
        } else if web_api_interfaces::ConvolverNode::is_instance(scope, node) {
            Some(convolver::realtime_filter(scope, node, rate))
        } else if instance.is_some_and(|i| {
            i.implements(scope, web_api_interfaces::AudioDestinationNode::DESCRIPTOR)
        }) {
            Some(Processor::Destination)
        } else {
            Some(Processor::Silent)
        };
        routes.push(Route {
            id,
            outputs,
            processor,
        });
    }
    if !state.player.borrow_mut().update(routes) {
        set_private_value(scope, context, ACTIVE, v8::undefined(scope).into());
    }
}
