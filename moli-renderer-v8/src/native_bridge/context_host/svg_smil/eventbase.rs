use std::collections::HashMap;

use moli_svg::parse_clock_value;

use super::{PageScriptHost, is_animation_element};
use crate::{document_runtime::DomHandle, event_type::EventType};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SvgEventInstance {
    root: DomHandle,
    animation: DomHandle,
    begin: bool,
    offset_bits: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SvgEventbaseListener {
    pub(crate) target: DomHandle,
    pub(crate) name: EventType,
    pub(crate) instance: SvgEventInstance,
}

#[derive(Default)]
pub(super) struct EventbaseConditions {
    listeners: Vec<SvgEventbaseListener>,
    repeats: HashMap<DomHandle, Vec<(u32, SvgEventInstance)>>,
    watches_references: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Trigger {
    Event(String),
    Repeat(u32),
}

#[derive(Debug, PartialEq)]
struct Eventbase {
    source_id: Option<String>,
    trigger: Trigger,
    offset: f64,
}

impl Eventbase {
    fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value == "indefinite" || parse_clock_value(value).is_some() {
            return None;
        }

        let mut offset = 0.0;
        let mut end = value.len();
        let mut separator = None;
        let mut escaped = false;
        for (index, character) in value.char_indices() {
            if std::mem::take(&mut escaped) {
                continue;
            }
            match character {
                '\\' => escaped = true,
                '.' if separator.is_none() => separator = Some(index),
                '+' | '-' if index != 0 => {
                    let rest = value[index + 1..].trim_start();
                    if !rest.starts_with(['+', '-'])
                        && let Some(time) = parse_clock_value(rest)
                    {
                        offset = if character == '-' { -time } else { time };
                        end = index;
                        break;
                    }
                }
                _ => {}
            }
        }

        fn unescape(name: &str) -> Option<String> {
            let mut result = String::new();
            let mut characters = name.chars();
            while let Some(character) = characters.next() {
                result.push(if character == '\\' {
                    characters.next()?
                } else {
                    character
                });
            }
            (!result.is_empty()).then_some(result)
        }

        fn is_event_name(name: &str) -> bool {
            let mut characters = name.chars();
            characters
                .next()
                .is_some_and(|first| first == '_' || first == ':' || first.is_alphabetic())
                && characters.all(|character| {
                    character.is_alphanumeric() || matches!(character, '_' | ':' | '-' | '.')
                })
        }

        let (source_id, name) = if let Some(separator) = separator {
            let id = unescape(&value[..separator])?;
            if id
                .chars()
                .any(|character| character.is_whitespace() || matches!(character, '(' | ')' | '+'))
            {
                return None;
            }
            (Some(id), value[separator + 1..end].trim_end())
        } else {
            (None, value[..end].trim_end())
        };
        let trigger = if let Some(ordinal) = name
            .strip_prefix("repeat(")
            .and_then(|value| value.strip_suffix(')'))
        {
            Trigger::Repeat(ordinal.trim().parse().ok()?)
        } else {
            let name = unescape(name)?;
            if !is_event_name(&name) || matches!(name.as_str(), "begin" | "end") {
                return None;
            }
            Trigger::Event(name)
        };
        Some(Self {
            source_id,
            trigger,
            offset,
        })
    }
}

impl EventbaseConditions {
    pub(super) fn for_fragment(
        host: &PageScriptHost,
        root: DomHandle,
        animations: &indexmap::IndexSet<DomHandle>,
    ) -> Self {
        let dom = host.dom_host();
        let mut conditions = Self::default();
        for &animation in animations {
            let Some(element) = dom.element(animation) else {
                continue;
            };
            let Some(tree_scope) = dom.root_node_handle(animation) else {
                continue;
            };
            for (attribute, begin) in [("begin", true), ("end", false)] {
                let value = element.attribute_ns("", attribute).unwrap_or_default();
                for condition in value.split(';').filter_map(Eventbase::parse) {
                    // A later insertion or ID change can resolve a missing
                    // event base or the animation's implicit href target.
                    conditions.watches_references = true;
                    let target = match condition.source_id.as_deref() {
                        Some(id) => dom.element_handle_by_id_in_subtree(tree_scope, id),
                        None => host.svg_animation_target(animation),
                    };
                    let Some(target) = target else {
                        continue;
                    };
                    let instance = SvgEventInstance {
                        root,
                        animation,
                        begin,
                        offset_bits: condition.offset.to_bits(),
                    };
                    match condition.trigger {
                        Trigger::Event(name) => conditions.listeners.push(SvgEventbaseListener {
                            target,
                            name: EventType::from(name.as_str()),
                            instance,
                        }),
                        Trigger::Repeat(ordinal)
                            if ordinal > 0 && is_animation_element(dom, target) =>
                        {
                            conditions
                                .repeats
                                .entry(target)
                                .or_default()
                                .push((ordinal, instance));
                        }
                        Trigger::Repeat(_) => {}
                    }
                }
            }
        }
        conditions
    }
}

impl PageScriptHost {
    pub(crate) fn refresh_svg_eventbase_listeners(&mut self, document: DomHandle) {
        let mut listeners = Vec::new();
        let mut watches_references = false;
        let mut repeats: HashMap<_, Vec<_>> = HashMap::new();
        for root in self.svg_document_roots(document) {
            self.ensure_svg_fragment_effects(root);
            let state = self.svg_smil.borrow();
            let conditions = &state.effects[&root].event_bases;
            listeners.extend(conditions.listeners.iter().cloned());
            watches_references |= conditions.watches_references;
            for (&source, conditions) in &conditions.repeats {
                repeats
                    .entry(source)
                    .or_default()
                    .extend(conditions.iter().copied());
            }
        }
        let mut state = self.svg_smil.borrow_mut();
        state.events.repeat_conditions.remove(&document);
        if !repeats.is_empty() {
            state.events.repeat_conditions.insert(document, repeats);
        }
        drop(state);
        self.replace_svg_eventbase_listeners(document, listeners, watches_references);
    }

    pub(crate) fn trigger_svg_event_instance(&mut self, instance: SvgEventInstance) {
        self.trigger_svg_event_instance_at(instance, None);
    }

    pub(super) fn trigger_svg_event_instance_at(
        &mut self,
        instance: SvgEventInstance,
        time: Option<f64>,
    ) {
        if self.svg_animation_fragment(instance.animation) != Some(instance.root)
            || self.svg_animation_target(instance.animation).is_none()
        {
            return;
        }
        self.add_svg_animation_instance_at(
            instance.root,
            instance.animation,
            instance.begin,
            time,
            f64::from_bits(instance.offset_bits),
        );
    }
}
