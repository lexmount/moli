use std::{cmp::Ordering, collections::BTreeMap};

use style::{
    media_queries::MediaList,
    properties_and_values::registry::PropertyRegistration,
    servo_arc::Arc as ServoArc,
    shared_lock::{SharedRwLock, SharedRwLockReadGuard, StylesheetGuards},
    stylesheets::{
        AllowImportRules, CssRule, DocumentStyleSheet, Origin, Stylesheet, StylesheetContents,
        StylesheetInDocument,
    },
    stylist::{AuthorStylesEnabled, CascadeData, Stylist},
};

use crate::{document_runtime::DomHandle, dom::native::DomHost};

use super::{
    active_stylesheets::ActiveStylesheetCollection, source_id::StyleSourceKind,
    state::RetainedStyleSystem, stylesheet::moli_ua_stylesheet_base_url,
};

/// Stylo keeps a cascade for each shadow scope, and resolves registered
/// properties through the document stylist. Project the effective shadow
/// definitions into that stylist as typed rules, with their original URL data.
pub(super) fn refresh_shadow_property_registrations(
    retained: &mut RetainedStyleSystem,
    host: &DomHost,
    shared_lock: &SharedRwLock,
) -> bool {
    let has_shadow_registrations = matches!(
        retained.stylist.author_styles_enabled(),
        AuthorStylesEnabled::Yes
    ) && retained.shadow_scopes.iter().any(|scope| {
        !scope
            .author_styles()
            .data
            .custom_property_registrations()
            .is_empty()
    });
    let previous = retained.shadow_property_stylesheet.take();
    if previous.is_none() && !has_shadow_registrations {
        return false;
    }

    let had_projection = previous.is_some();
    let rules = {
        let guard = shared_lock.read();
        if let Some(previous) = previous {
            // Read the document scope winners out of the original author rules.
            retained.stylist.remove_stylesheet(previous, &guard);
            retained.stylist.flush(&StylesheetGuards::same(&guard));
        }
        if !has_shadow_registrations {
            return had_projection;
        }

        shadow_winners(retained, host, &guard)
    };
    if rules.is_empty() {
        return had_projection;
    }
    let contents = StylesheetContents::from_str(
        "",
        moli_ua_stylesheet_base_url().clone().into(),
        Origin::Author,
        shared_lock,
        None,
        None,
        retained.key.quirks_mode,
        AllowImportRules::No,
        None,
    );
    contents.rules.write_with(&mut shared_lock.write()).0 = rules;
    let stylesheet = DocumentStyleSheet::new(ServoArc::new(Stylesheet {
        contents: shared_lock.wrap(contents),
        shared_lock: shared_lock.clone(),
        media: ServoArc::new(shared_lock.wrap(MediaList::empty())),
        disabled: Default::default(),
    }));
    let guard = shared_lock.read();
    retained
        .stylist
        .append_stylesheet(stylesheet.clone(), &guard);
    retained.stylist.flush(&StylesheetGuards::same(&guard));
    retained.shadow_property_stylesheet = Some(stylesheet);
    true
}

fn shadow_winners(
    retained: &RetainedStyleSystem,
    host: &DomHost,
    guard: &SharedRwLockReadGuard<'_>,
) -> Vec<CssRule> {
    let stylist = &retained.stylist;
    let document_data: &CascadeData = stylist.cascade_data().borrow_for_origin(Origin::Author);
    let mut choices = BTreeMap::<String, RegistrationCandidate>::new();
    let scopes = std::iter::once((None, &retained.document_stylesheets, document_data)).chain(
        retained.shadow_scopes.iter().map(|scope| {
            (
                Some(scope.root()),
                scope.active_stylesheets(),
                &*scope.author_styles().data,
            )
        }),
    );
    for (shadow_root, sheets, data) in scopes {
        for candidate in scope_registrations(stylist, sheets, data, shadow_root, guard) {
            let name = candidate.rule.name.0.to_string();
            choices
                .entry(name)
                .and_modify(|winner| {
                    if winner.position.compare(candidate.position, host) != Ordering::Greater {
                        *winner = candidate.clone();
                    }
                })
                .or_insert(candidate);
        }
    }
    choices
        .into_values()
        .filter(|candidate| candidate.in_shadow)
        .map(|candidate| CssRule::Property(candidate.rule))
        .collect()
}

#[derive(Clone)]
struct RegistrationCandidate {
    position: StylesheetPosition,
    rule: ServoArc<PropertyRegistration>,
    in_shadow: bool,
}

fn scope_registrations(
    stylist: &Stylist,
    sheets: &ActiveStylesheetCollection,
    data: &CascadeData,
    shadow_root: Option<DomHandle>,
    guard: &SharedRwLockReadGuard<'_>,
) -> Vec<RegistrationCandidate> {
    let registrations = data.custom_property_registrations();
    if registrations.is_empty() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    let custom_media = data.custom_media_map();
    for (index, entry) in sheets.entries().iter().enumerate() {
        let sheet = entry.stylesheet();
        if !sheet.enabled() || !sheet.is_effective_for_device(stylist.device(), custom_media, guard)
        {
            continue;
        }
        let (owner, at_scope_end) = match entry.source().source_id().map(|id| &id.kind) {
            Some(
                StyleSourceKind::OwnerStyleSheet { owner }
                | StyleSourceKind::LinkedStyleSheet { owner },
            ) => (Some(*owner), false),
            _ => (shadow_root, true),
        };
        let position = StylesheetPosition {
            owner,
            at_scope_end,
            index,
        };
        for rule in sheet
            .contents(guard)
            .effective_rules(stylist.device(), custom_media, guard)
        {
            let CssRule::Property(rule) = rule else {
                continue;
            };
            if registrations
                .get(&rule.name.0)
                .is_some_and(|winner| ServoArc::ptr_eq(winner, rule))
            {
                candidates.push(RegistrationCandidate {
                    position,
                    rule: rule.clone(),
                    in_shadow: shadow_root.is_some(),
                });
            }
        }
    }
    candidates
}

/// Compare stylesheet owners in shadow-including order. An adopted list
/// follows the owner sheets in the corresponding tree scope.
#[derive(Clone, Copy)]
struct StylesheetPosition {
    owner: Option<DomHandle>,
    at_scope_end: bool,
    index: usize,
}

impl StylesheetPosition {
    fn compare(self, other: Self, host: &DomHost) -> Ordering {
        let order = match (self.owner, other.owner) {
            (Some(left), Some(right)) if left != right => {
                if self.at_scope_end && host.is_host_including_inclusive_ancestor(left, right) {
                    Ordering::Greater
                } else if other.at_scope_end
                    && host.is_host_including_inclusive_ancestor(right, left)
                {
                    Ordering::Less
                } else {
                    host.compare_handles_in_shadow_including_tree_order(left, right)
                }
            }
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => self.at_scope_end.cmp(&other.at_scope_end),
        };
        order.then_with(|| self.index.cmp(&other.index))
    }
}
