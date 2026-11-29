use std::collections::{HashMap, HashSet, VecDeque};

use moli_svg::{
    SvgAnimationInstanceTimes, SvgAnimationInterval, SvgAnimationTiming, parse_clock_value,
};

use super::{PageScriptHost, SvgSmilState};
use crate::document_runtime::DomHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Boundary {
    Begin,
    End,
}

#[derive(Debug, PartialEq)]
struct Syncbase {
    id: String,
    boundary: Boundary,
    offset: f64,
}

impl Syncbase {
    fn parse(raw: &str) -> Option<Self> {
        let mut characters = raw.trim().chars();
        let mut id = String::new();
        loop {
            match characters.next()? {
                '.' => break,
                '\\' => id.push(characters.next()?),
                character if !character.is_ascii_whitespace() => id.push(character),
                _ => return None,
            }
        }
        if id.is_empty() {
            return None;
        }
        let remaining = characters.as_str();
        let (boundary, remaining) = if let Some(offset) = remaining.strip_prefix("begin") {
            (Boundary::Begin, offset)
        } else {
            (Boundary::End, remaining.strip_prefix("end")?)
        };
        let offset = match remaining.trim().as_bytes().split_first() {
            None => 0.0,
            Some((&sign @ (b'+' | b'-'), _)) => {
                let raw = remaining.trim()[1..].trim_start();
                if raw.starts_with(['+', '-']) {
                    return None;
                }
                let time = parse_clock_value(raw)?;
                if sign == b'-' { -time } else { time }
            }
            _ => return None,
        };
        Some(Self {
            id,
            boundary,
            offset,
        })
    }
}

#[derive(PartialEq, Eq, Hash)]
struct ConditionKey {
    animation: DomHandle,
    boundary: Boundary,
    condition: String,
}

struct Link {
    key: ConditionKey,
    syncbase: Syncbase,
    source: Option<DomHandle>,
    // Previously resolved times survive a source disconnection or replacement.
    retained: Vec<f64>,
    // While connected, the interval endpoints may still be revalidated.
    live: Vec<LinkedTime>,
}

#[derive(Clone, Copy, PartialEq)]
struct Endpoint {
    animation: DomHandle,
    boundary: Boundary,
    time: f64,
}

impl Endpoint {
    fn matches(self, other: Self) -> bool {
        self.animation == other.animation && self.boundary == other.boundary
    }

    fn remember(self, origins: &mut Vec<Self>) {
        if let Some(existing) = origins.iter_mut().find(|existing| self.matches(**existing)) {
            existing.time = existing.time.max(self.time);
        } else {
            origins.push(self);
        }
    }
}

#[derive(PartialEq)]
struct LinkedTime {
    time: f64,
    origins: Vec<Endpoint>,
}

pub(super) struct SyncbaseSchedule {
    links: Vec<Link>,
    outgoing: HashMap<DomHandle, Vec<usize>>,
    incoming: HashMap<DomHandle, Vec<usize>>,
    sources: Vec<DomHandle>,
    through: f64,
    next_boundary: f64,
}

impl SyncbaseSchedule {
    pub(super) fn rebuild(
        host: &PageScriptHost,
        root: DomHandle,
        animations: &[DomHandle],
        previous: Option<Self>,
    ) -> Option<Self> {
        if animations.is_empty() {
            return None;
        }
        let dom = host.dom_host();
        let tree = dom.root_node_handle(root)?;
        let current: HashSet<_> = animations.iter().copied().collect();
        let through = previous.as_ref().map_or(0.0, |schedule| schedule.through);
        let mut previous: HashMap<_, _> = previous
            .into_iter()
            .flat_map(|schedule| schedule.links)
            .map(|link| (link.key, (link.source, link.retained, link.live)))
            .collect();
        let mut links = Vec::new();
        let mut outgoing = HashMap::<DomHandle, Vec<usize>>::new();
        let mut incoming = HashMap::<DomHandle, Vec<usize>>::new();
        for &animation in animations {
            let Some(element) = dom.node(animation).and_then(|node| node.as_element()) else {
                continue;
            };
            for (name, boundary) in [("begin", Boundary::Begin), ("end", Boundary::End)] {
                let Some(value) = element.attribute_ns("", name) else {
                    continue;
                };
                for condition in value.split(';').map(str::trim) {
                    let Some(syncbase) = Syncbase::parse(condition) else {
                        continue;
                    };
                    let key = ConditionKey {
                        animation,
                        boundary,
                        condition: condition.to_owned(),
                    };
                    let source = dom
                        .element_handle_by_id_in_subtree(tree, &syncbase.id)
                        .filter(|source| current.contains(source));
                    let (old_source, mut retained, mut live) =
                        previous.remove(&key).unwrap_or_default();
                    if source != old_source {
                        retained.extend(live.drain(..).map(|instance| instance.time));
                        retained.sort_by(f64::total_cmp);
                        retained.dedup();
                    }
                    let index = links.len();
                    incoming.entry(animation).or_default().push(index);
                    if let Some(source) = source {
                        outgoing.entry(source).or_default().push(index);
                    }
                    links.push(Link {
                        key,
                        syncbase,
                        source,
                        live,
                        retained,
                    });
                }
            }
        }
        let sources = animations
            .iter()
            .copied()
            .filter(|source| outgoing.contains_key(source))
            .collect();
        (!links.is_empty()).then_some(Self {
            links,
            outgoing,
            incoming,
            sources,
            through,
            next_boundary: f64::NEG_INFINITY,
        })
    }

    pub(super) fn invalidate(&mut self) {
        self.next_boundary = f64::NEG_INFINITY;
    }

    fn add_instances(&self, animation: DomHandle, instances: &mut SvgAnimationInstanceTimes) {
        for &index in self.incoming.get(&animation).into_iter().flatten() {
            let link = &self.links[index];
            let times = match link.key.boundary {
                Boundary::Begin => &mut instances.begins,
                Boundary::End => &mut instances.ends,
            };
            times.extend_from_slice(&link.retained);
            times.extend(link.live.iter().map(|instance| instance.time));
        }
    }

    fn origins_for_time(&self, endpoint: Endpoint, offsets: &[f64], manual: &[f64]) -> &[Endpoint] {
        if offsets.contains(&endpoint.time) || manual.contains(&endpoint.time) {
            return &[];
        }
        let mut links = self
            .incoming
            .get(&endpoint.animation)
            .into_iter()
            .flatten()
            .map(|&index| &self.links[index])
            .filter(|link| link.key.boundary == endpoint.boundary);
        if links
            .clone()
            .any(|link| link.retained.contains(&endpoint.time))
        {
            return &[];
        }
        links
            .find_map(|link| {
                let index = link
                    .live
                    .partition_point(|instance| instance.time < endpoint.time);
                link.live
                    .get(index)
                    .filter(|instance| instance.time == endpoint.time)
            })
            .map_or(&[], |instance| instance.origins.as_slice())
    }

    fn linked_time(
        &self,
        source: DomHandle,
        timing: &SvgAnimationTiming,
        manual: &SvgAnimationInstanceTimes,
        interval: SvgAnimationInterval,
        link: &Link,
    ) -> Option<LinkedTime> {
        let begin = Endpoint {
            animation: source,
            boundary: Boundary::Begin,
            time: interval.begin,
        };
        let mut origins = self
            .origins_for_time(begin, &timing.begins, &manual.begins)
            .to_vec();
        begin.remember(&mut origins);
        let time = match link.syncbase.boundary {
            Boundary::Begin => interval.begin,
            Boundary::End => {
                let end = Endpoint {
                    animation: source,
                    boundary: Boundary::End,
                    time: interval.end,
                };
                for &origin in self.origins_for_time(end, &timing.ends, &manual.ends) {
                    origin.remember(&mut origins);
                }
                end.remember(&mut origins);
                interval.end
            }
        } + link.syncbase.offset;
        let dependent = Endpoint {
            animation: link.key.animation,
            boundary: link.key.boundary,
            time,
        };
        // An interval can trigger another pass around a cycle only if it
        // advances the affected endpoint. An equal time is already resolved.
        (time.is_finite()
            && !origins
                .iter()
                .any(|&origin| dependent.matches(origin) && time <= origin.time))
        .then_some(LinkedTime { time, origins })
    }

    fn resolve(
        &mut self,
        host: &PageScriptHost,
        manual: &HashMap<DomHandle, SvgAnimationInstanceTimes>,
        time: f64,
    ) {
        if time < self.next_boundary {
            return;
        }
        // A backward seek can reuse times already resolved in this fragment.
        let through = self.through.max(time);
        let mut queue: VecDeque<_> = self.sources.iter().copied().collect();
        let mut queued: HashSet<_> = self.sources.iter().copied().collect();
        let timings: HashMap<_, _> = self
            .sources
            .iter()
            .map(|&source| (source, host.svg_animation_timing(source)))
            .collect();
        let mut next = HashMap::new();
        // Keep one scheduling turn bounded even when a large seek crosses
        // thousands of intervals in a forward cycle.
        let mut remaining = self.sources.len().saturating_mul(16).max(4096);
        let empty_instances = SvgAnimationInstanceTimes::default();
        while let Some(source) = queue.pop_front() {
            remaining -= 1;
            queued.remove(&source);
            let manual = manual.get(&source).unwrap_or(&empty_instances);
            let mut instances = manual.clone();
            self.add_instances(source, &mut instances);
            let timing = &timings[&source];
            let intervals = timing.intervals(&instances);
            // A time element exposes each interval as it becomes current,
            // including the first pending interval before its actual begin.
            let current = intervals.partition_point(|interval| interval.end <= through);
            let boundary = intervals
                .get(current)
                .map_or(f64::INFINITY, |interval| interval.end);
            next.insert(source, boundary);
            let exposed = &intervals[..(current + 1).min(intervals.len())];
            for &index in &self.outgoing[&source] {
                let link = &self.links[index];
                let times = exposed
                    .iter()
                    .copied()
                    .filter_map(|interval| self.linked_time(source, timing, manual, interval, link))
                    .collect::<Vec<_>>();
                if times != link.live {
                    let target = link.key.animation;
                    self.links[index].live = times;
                    if self.outgoing.contains_key(&target) && queued.insert(target) {
                        queue.push_back(target);
                    }
                }
            }
            if remaining == 0 && !queue.is_empty() {
                // Retry on a later tick, leaving the resolved instances
                // available for repeated reads at the same presentation time.
                self.next_boundary = through.next_up();
                self.through = through;
                return;
            }
        }
        self.next_boundary = next.into_values().fold(f64::INFINITY, f64::min);
        self.through = through;
    }
}

impl SvgSmilState {
    pub(super) fn has_syncbase_condition(&self, root: DomHandle, animation: DomHandle) -> bool {
        self.effects
            .get(&root)
            .and_then(|fragment| fragment.syncbase.as_ref())
            .is_some_and(|schedule| schedule.incoming.contains_key(&animation))
    }

    pub(super) fn instance_times(
        &self,
        root: DomHandle,
        animation: DomHandle,
    ) -> SvgAnimationInstanceTimes {
        let mut instances = self.instances.get(&animation).cloned().unwrap_or_default();
        if let Some(schedule) = self
            .effects
            .get(&root)
            .and_then(|fragment| fragment.syncbase.as_ref())
        {
            schedule.add_instances(animation, &mut instances);
        }
        instances
    }
}

impl PageScriptHost {
    pub(super) fn resolve_svg_syncbase(&self, root: DomHandle, time: f64) {
        self.ensure_svg_fragment_effects(root);
        let mut state = self.svg_smil.borrow_mut();
        let SvgSmilState {
            effects, instances, ..
        } = &mut *state;
        if let Some(schedule) = effects
            .get_mut(&root)
            .and_then(|fragment| fragment.syncbase.as_mut())
        {
            schedule.resolve(self, instances, time);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_syncbase_offsets_and_escaped_dots() {
        assert_eq!(
            Syncbase::parse(r" my\.animation.end - 250ms "),
            Some(Syncbase {
                id: "my.animation".to_owned(),
                boundary: Boundary::End,
                offset: -0.25,
            }),
        );
        assert_eq!(Syncbase::parse("a.begin").unwrap().offset, 0.0);
        for invalid in [
            "indefinite",
            "0.5s",
            ".begin",
            "a.beginEvent",
            "a.end 2s",
            "a.end+-2s",
        ] {
            assert_eq!(Syncbase::parse(invalid), None, "{invalid}");
        }
    }
}
