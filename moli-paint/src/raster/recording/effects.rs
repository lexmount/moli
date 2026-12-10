use std::{collections::HashMap, ops::RangeInclusive, sync::Arc};

use moli_layout::{PaintEffectId, PaintFragment, PaintSnapshot};
use vello_cpu::RetainedFilterOutputs;

use super::RasterRegion;
use super::chunks::same_paint_command;

#[derive(Default)]
pub(super) struct RetainedEffects {
    pub(super) pixels: RetainedFilterOutputs,
    source: Option<EffectSource>,
    next_id: u64,
}

struct EffectSource {
    snapshot: Arc<PaintSnapshot>,
    scopes: HashMap<PaintEffectId, EffectScope>,
    interest: Option<RasterRegion>,
}

struct EffectScope {
    commands: RangeInclusive<usize>,
    ancestors: Vec<usize>,
    identity: u64,
}

impl RetainedEffects {
    pub(super) fn bind(
        &mut self,
        snapshot: &Arc<PaintSnapshot>,
        interest: Option<RasterRegion>,
    ) -> HashMap<usize, u64> {
        let previous = self.source.as_ref().filter(|source| {
            source.snapshot.surface == snapshot.surface && source.interest == interest
        });
        let mut bindings = HashMap::new();
        let mut next = EffectSource {
            snapshot: Arc::clone(snapshot),
            scopes: HashMap::new(),
            interest,
        };
        if !snapshot.retained_effects.is_empty() {
            let mut ancestors = Vec::new();
            for (index, fragment) in snapshot.fragments.iter().enumerate() {
                match fragment {
                    PaintFragment::PushLayer { .. } | PaintFragment::PushClip { .. } => {
                        ancestors.push(index);
                    }
                    PaintFragment::PopLayer => {
                        let opening = ancestors.pop().expect("validated fragment scopes");
                        let Ok(scope) = snapshot
                            .retained_effects
                            .binary_search_by_key(&opening, |&(position, _)| position)
                        else {
                            continue;
                        };
                        let (_, effect) = snapshot.retained_effects[scope];
                        let mut scope = EffectScope {
                            commands: opening..=index,
                            ancestors: ancestors.clone(),
                            identity: 0,
                        };
                        scope.identity = previous
                            .and_then(|previous| {
                                let old = previous.scopes.get(&effect)?;
                                scope
                                    .matches(&next.snapshot, old, &previous.snapshot)
                                    .then_some(old.identity)
                            })
                            .unwrap_or_else(|| {
                                self.next_id =
                                    self.next_id.checked_add(1).expect("effect identity");
                                self.next_id
                            });
                        bindings.insert(opening, scope.identity);
                        next.scopes.insert(effect, scope);
                    }
                    _ => {}
                }
            }
        }
        self.source = Some(next);
        bindings
    }
}

impl EffectScope {
    fn matches(&self, new: &PaintSnapshot, previous: &Self, old: &PaintSnapshot) -> bool {
        if self.commands.clone().count() != previous.commands.clone().count()
            || self.ancestors.len() != previous.ancestors.len()
        {
            return false;
        }
        self.ancestors
            .iter()
            .zip(&previous.ancestors)
            .all(|(&a, &b)| new.fragments[a] == old.fragments[b])
            && self
                .commands
                .clone()
                .zip(previous.commands.clone())
                .all(|(a, b)| same_paint_command(old, &old.fragments[b], new, &new.fragments[a]))
    }
}
