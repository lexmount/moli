//! Canonical IntersectionObserver state transitions and owned check batches.

use std::{
    collections::HashMap,
    mem,
    time::{Duration, Instant},
};

use moli_layout::{LayoutIntersectionGeometry, LayoutRect, LayoutTransform2D};

use crate::{
    dom::native::{DomHost, NativeNodeId},
    native_bridge::PageScriptHost,
};

use super::{
    IntersectionEntryMetrics, IntersectionObserverOptions, IntersectionRectData,
    LastReportedIntersection, ObserverStore, RootlessIntersectionGeometryCache,
    mock_intersection_entry_metrics, queue_intersection_entry, target_is_intersection_observable,
    threshold_adjusted_is_intersecting, thresholds_crossed,
};

struct IntersectionObserverCheckInput {
    observer_id: u32,
    options: IntersectionObserverOptions,
    targets: Vec<IntersectionTargetCheckInput>,
}

struct IntersectionTargetCheckInput {
    target: NativeNodeId,
    previous: Option<LastReportedIntersection>,
}

#[derive(Clone, Copy)]
pub(super) struct RealtimeIntersectionSampling<'a> {
    pub(super) observer_ids: &'a [u32],
    pub(super) now: Instant,
    pub(super) sample_all: bool,
}

impl RealtimeIntersectionSampling<'_> {
    fn should_sample(self, timing: Option<&mut IntersectionSampleTime>) -> bool {
        // A timer-driven frame only services deferred work. Registering new
        // deferrals there would make observers with different delays poll
        // each other after ordinary rendering work has ended.
        match timing {
            Some(timing) if self.now < timing.next_sample => {
                timing.deferred |= self.sample_all;
                false
            }
            Some(timing) => self.sample_all || timing.deferred,
            None => self.sample_all,
        }
    }
}

struct IntersectionSampleTime {
    next_sample: Instant,
    deferred: bool,
}

#[derive(Default)]
pub(super) struct RealtimeIntersectionTiming {
    targets: HashMap<NativeNodeId, IntersectionSampleTime>,
}

impl RealtimeIntersectionTiming {
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.targets
            .values()
            .filter_map(|timing| timing.deferred.then_some(timing.next_sample))
            .min()
    }

    pub(super) fn remove(&mut self, target: NativeNodeId) -> bool {
        self.targets
            .remove(&target)
            .is_some_and(|timing| timing.deferred)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }
}

pub(super) struct IntersectionCheckBatch {
    observers: Vec<IntersectionObserverCheckInput>,
    geometry_cache: RootlessIntersectionGeometryCache,
}

struct IntersectionCheckResult {
    observer_id: u32,
    target: NativeNodeId,
    metrics: IntersectionEntryMetrics,
    should_queue: bool,
}

pub(super) struct CompletedIntersectionCheckBatch {
    results: Vec<IntersectionCheckResult>,
    geometry_cache: RootlessIntersectionGeometryCache,
}

struct EmbeddedIntersectionGeometry {
    path: Option<EmbeddedIntersectionPath>,
    expose_root_bounds: bool,
}

struct EmbeddedIntersectionPath {
    /// Child-to-parent transform and layout geometry at each frame boundary.
    ancestors: Vec<(LayoutTransform2D, LayoutIntersectionGeometry)>,
    root_to_target: LayoutTransform2D,
}

impl EmbeddedIntersectionGeometry {
    fn for_document(runtime: &PageScriptHost, document: NativeNodeId) -> Self {
        Self {
            path: Self::ancestor_geometry(runtime, document),
            expose_root_bounds: runtime.document_shares_top_origin(document),
        }
    }

    fn ancestor_geometry(
        runtime: &PageScriptHost,
        mut document: NativeNodeId,
    ) -> Option<EmbeddedIntersectionPath> {
        let mut root_to_target = LayoutTransform2D::IDENTITY;
        let mut ancestors = Vec::new();
        for _ in 0..32 {
            if document == runtime.document_handle() {
                return root_to_target
                    .is_finite()
                    .then_some(EmbeddedIntersectionPath {
                        ancestors,
                        root_to_target,
                    });
            }
            let (frame, parent, placement) = runtime.published_frame_placement(document)?;
            root_to_target = root_to_target.concatenate(placement.parent_to_child()?);
            let geometry = runtime.with_latest_layout_tree_for_document(parent, |tree| {
                tree.intersection_geometry(frame, None)
            })??;
            ancestors.push((placement.child_to_parent(), geometry));
            document = parent;
        }
        None
    }
}

pub(super) enum IntersectionSampling<'a> {
    Document(crate::native_bridge::WindowExecutionContextOwner),
    Realtime(RealtimeIntersectionSampling<'a>),
}

impl ObserverStore {
    pub(super) fn take_intersection_check_batch(
        &mut self,
        source: IntersectionSampling<'_>,
    ) -> Option<IntersectionCheckBatch> {
        let (owner, realtime) = match source {
            IntersectionSampling::Document(owner) => (Some(owner), None),
            IntersectionSampling::Realtime(sample) => (None, Some(sample)),
        };
        let mut observers = Vec::with_capacity(self.intersection_observers.len());
        for (&observer_id, state) in &mut self.intersection_observers {
            if owner.is_some_and(|owner| {
                state
                    .callback
                    .observer_identity()
                    .is_none_or(|identity| identity.owner() != owner)
            }) {
                continue;
            }
            if realtime
                .is_some_and(|sample| sample.observer_ids.binary_search(&observer_id).is_err())
            {
                continue;
            }
            let mut timing = state.realtime_timing.as_deref_mut();
            let targets = state
                .observed_targets
                .iter()
                .copied()
                .filter(|target| {
                    realtime.is_none_or(|sample| {
                        sample.should_sample(
                            timing
                                .as_deref_mut()
                                .and_then(|timing| timing.targets.get_mut(target)),
                        )
                    })
                })
                .map(|target| IntersectionTargetCheckInput {
                    target,
                    previous: state.last_reported_entries.get(&target).copied(),
                })
                .collect::<Vec<_>>();
            if targets.is_empty() {
                continue;
            }
            observers.push(IntersectionObserverCheckInput {
                observer_id,
                options: state.options.clone(),
                targets,
            });
        }
        (!observers.is_empty()).then(|| IntersectionCheckBatch {
            observers,
            geometry_cache: mem::take(&mut self.rootless_geometry_cache),
        })
    }

    pub(super) fn apply_intersection_check_batch(
        &mut self,
        completed: CompletedIntersectionCheckBatch,
        sampled_at: Option<Instant>,
    ) -> bool {
        self.rootless_geometry_cache = completed.geometry_cache;
        let mut queued_any = false;
        for result in completed.results {
            let Some(state) = self.intersection_observers.get_mut(&result.observer_id) else {
                continue;
            };
            let sample_time = sampled_at.filter(|_| state.options.delay > 0);
            if (!result.should_queue && sample_time.is_none())
                || !state.observed_targets.contains(&result.target)
            {
                continue;
            }
            if let Some(now) = sample_time {
                state
                    .realtime_timing
                    .get_or_insert_with(Box::default)
                    .targets
                    .insert(
                        result.target,
                        IntersectionSampleTime {
                            next_sample: now + Duration::from_millis(state.options.delay as u64),
                            deferred: false,
                        },
                    );
            }
            if result.should_queue {
                queue_intersection_entry(state, result.target, result.metrics);
                queued_any = true;
            }
        }
        queued_any
    }
}

pub(super) fn compute_intersection_check_batch(
    runtime: &PageScriptHost,
    dom_host: &DomHost,
    batch: IntersectionCheckBatch,
) -> Result<CompletedIntersectionCheckBatch, moli_layout::LayoutError> {
    if !runtime.layout_policy().uses_real_layout() {
        return Ok(compute_mock_intersection_check_batch(
            runtime, dom_host, batch,
        ));
    }

    struct CheckWork {
        observer_id: u32,
        target: NativeNodeId,
        previous: Option<LastReportedIntersection>,
        options: IntersectionObserverOptions,
        geometry: Option<moli_layout::LayoutIntersectionGeometry>,
    }

    let mut work = Vec::new();
    for observer in batch.observers {
        for target in observer.targets {
            work.push(CheckWork {
                observer_id: observer.observer_id,
                target: target.target,
                previous: target.previous,
                options: observer.options.clone(),
                geometry: None,
            });
        }
    }
    let mut by_document = HashMap::<NativeNodeId, Vec<usize>>::new();
    for (index, check) in work.iter().enumerate() {
        if let Some(document) = runtime.dom_host().owner_document_handle(check.target) {
            by_document.entry(document).or_default().push(index);
        }
    }
    let mut embedded = HashMap::new();
    let realtime = runtime.layout_policy().is_realtime();
    for (document, indices) in by_document {
        let queries = indices
            .iter()
            .map(|index| {
                let check = &work[*index];
                moli_layout::LayoutQuery::IntersectionGeometry {
                    target: check.target,
                    root: check.options.root.filter(|root| *root != document),
                }
            })
            .collect();
        let queries = moli_layout::LayoutQueryBatch::new(queries);
        let answers = if realtime {
            crate::native_bridge::element::observable_geometry_batch(runtime, document, &queries)
        } else {
            crate::native_bridge::element::published_geometry_batch(runtime, document, &queries)
        };
        if runtime.layout_policy().is_realtime()
            && document != runtime.document_handle()
            && indices
                .iter()
                .any(|&index| work[index].options.root.is_none())
        {
            embedded.insert(
                document,
                EmbeddedIntersectionGeometry::for_document(runtime, document),
            );
        }
        let answers = match answers {
            Ok(answers) => answers.answers,
            // Missing frame members and inert Documents have no layout.
            // Their targets retain None geometry and report nonintersection.
            Err(moli_layout::LayoutError::NoLayoutSnapshot) => continue,
            Err(error) => return Err(error),
        };
        for (index, answer) in indices.into_iter().zip(answers) {
            let moli_layout::LayoutQueryAnswer::IntersectionGeometry(geometry) = answer else {
                return Err(moli_layout::LayoutError::source_contract(
                    "IntersectionObserver geometry",
                    "provider returned a mismatched intersection answer",
                ));
            };
            work[index].geometry = geometry;
        }
    }

    let mut results = Vec::with_capacity(work.len());
    for check in work {
        let embedded = if check.options.root.is_none() {
            dom_host
                .owner_document_handle(check.target)
                .and_then(|document| embedded.get(&document))
        } else {
            None
        };
        let metrics = real_intersection_entry_metrics(
            dom_host,
            check.target,
            &check.options,
            check.geometry.as_ref(),
            embedded,
        );
        let should_queue = match check.previous {
            Some(previous) => thresholds_crossed(
                previous,
                LastReportedIntersection {
                    is_intersecting: metrics.is_intersecting,
                    ratio: metrics.ratio,
                },
                &check.options.thresholds,
            ),
            // Realtime samples all observations on an explicit rendering
            // opportunity, including targets that have no member layout.
            None => {
                realtime
                    || super::intersection_has_rendering_document(
                        runtime,
                        check.target,
                        &check.options,
                    )
            }
        };
        results.push(IntersectionCheckResult {
            observer_id: check.observer_id,
            target: check.target,
            metrics,
            should_queue,
        });
    }
    Ok(CompletedIntersectionCheckBatch {
        results,
        geometry_cache: batch.geometry_cache,
    })
}

fn compute_mock_intersection_check_batch(
    runtime: &PageScriptHost,
    dom_host: &DomHost,
    mut batch: IntersectionCheckBatch,
) -> CompletedIntersectionCheckBatch {
    let mut results = Vec::new();
    for observer in batch.observers {
        for target in observer.targets {
            let metrics = mock_intersection_entry_metrics(
                runtime,
                dom_host,
                target.target,
                &observer.options,
                &mut batch.geometry_cache,
            );
            let should_queue = match target.previous {
                Some(previous) => thresholds_crossed(
                    previous,
                    LastReportedIntersection {
                        is_intersecting: metrics.is_intersecting,
                        ratio: metrics.ratio,
                    },
                    &observer.options.thresholds,
                ),
                None => super::intersection_has_rendering_document(
                    runtime,
                    target.target,
                    &observer.options,
                ),
            };
            results.push(IntersectionCheckResult {
                observer_id: observer.observer_id,
                target: target.target,
                metrics,
                should_queue,
            });
        }
    }
    CompletedIntersectionCheckBatch {
        results,
        geometry_cache: batch.geometry_cache,
    }
}

fn real_intersection_entry_metrics(
    dom_host: &DomHost,
    target: NativeNodeId,
    options: &IntersectionObserverOptions,
    geometry: Option<&moli_layout::LayoutIntersectionGeometry>,
    embedded: Option<&EmbeddedIntersectionGeometry>,
) -> IntersectionEntryMetrics {
    let target_to_viewport = geometry.map_or(LayoutTransform2D::IDENTITY, |g| g.to_viewport);
    let target_rect = geometry
        .and_then(|geometry| rect_from_quads(&geometry.target_rects, target_to_viewport))
        .unwrap_or_default();
    let expose_root_bounds = embedded.is_none_or(|frame| frame.expose_root_bounds);
    let path = embedded.and_then(|frame| frame.path.as_ref());
    let root_geometry = path
        .and_then(|path| path.ancestors.last())
        .map(|(_, geometry)| geometry)
        .or(geometry);
    let mut root_rect = root_geometry
        .map(|root| rect_from_quad(root.root_rect))
        .unwrap_or_default();
    if expose_root_bounds {
        root_rect = root_rect.expand_by_margin(super::root_margin_components(
            &options.root_margin,
            root_rect.width,
        ));
    }
    let with_scroll_margin = |rect: IntersectionRectData, is_scrollport: bool| {
        if expose_root_bounds && is_scrollport {
            rect.expand_by_margin(super::root_margin_components(
                &options.scroll_margin,
                rect.width,
            ))
        } else {
            rect
        }
    };
    // Layout rectangles come from the latest completed snapshot, while tree
    // connectedness is cheap owner state and must be observed live. A removed
    // target may therefore still have sampled geometry, but it no longer has
    // an intersection with the current document.
    let intersection = geometry
        .filter(|geometry| {
            geometry.target_has_layout
                && geometry.root_is_layout_ancestor
                && (embedded.is_none() || path.is_some())
                && target_is_intersection_observable(dom_host, target, options)
        })
        .and_then(|geometry| {
            let target_in_root_viewport = if target_to_viewport == LayoutTransform2D::IDENTITY {
                target_rect
            } else {
                rect_from_quads(&geometry.target_rects, LayoutTransform2D::IDENTITY)
                    .unwrap_or_default()
            };
            clip_intersection(
                target_in_root_viewport,
                geometry,
                root_rect,
                path,
                with_scroll_margin,
            )
            .map(|rect| transform_rect(rect, target_to_viewport))
        });
    let raw_is_intersecting = intersection.is_some();
    let intersection_rect = intersection.unwrap_or_default();
    let ratio = if target_rect.area() > 0.0 {
        (intersection_rect.area() / target_rect.area()).clamp(0.0, 1.0)
    } else if raw_is_intersecting {
        1.0
    } else {
        0.0
    };
    IntersectionEntryMetrics {
        is_intersecting: threshold_adjusted_is_intersecting(
            raw_is_intersecting,
            ratio,
            &options.thresholds,
        ),
        ratio,
        target_rect,
        root_rect: expose_root_bounds.then(|| {
            let root_to_viewport =
                root_geometry.map_or(LayoutTransform2D::IDENTITY, |g| g.to_viewport);
            transform_rect(root_rect, root_to_viewport)
        }),
        intersection_rect,
    }
}

fn clip_intersection(
    mut intersection: IntersectionRectData,
    geometry: &LayoutIntersectionGeometry,
    root_rect: IntersectionRectData,
    path: Option<&EmbeddedIntersectionPath>,
    with_scroll_margin: impl Fn(IntersectionRectData, bool) -> IntersectionRectData,
) -> Option<IntersectionRectData> {
    let ancestors = path.map_or(&[][..], |path| path.ancestors.as_slice());
    let segments = std::iter::once((LayoutTransform2D::IDENTITY, geometry)).chain(
        ancestors
            .iter()
            .map(|(transform, geometry)| (*transform, geometry)),
    );
    for (index, (from_child, segment)) in segments.enumerate() {
        // Clip the surviving rect in the current Document before crossing
        // another frame boundary. Projecting the clip back to the target
        // instead would enlarge rotated or skewed clips.
        intersection = transform_rect(intersection, from_child);
        let viewport = if index == ancestors.len() {
            root_rect
        } else {
            rect_from_quad(segment.root_rect)
        };
        let clips = segment.ancestor_clips.iter().map(|clip| {
            // Resolve scroll margins in the scrollport's CSS pixels before
            // applying an embedding transform such as an SVG viewBox scale.
            let local = rect_from_quad(clip.rect);
            let expanded = with_scroll_margin(local, clip.is_scrollport);
            if expanded == local {
                rect_from_quad(clip.to_root_viewport.map_quad(clip.rect))
            } else {
                transform_rect(expanded, clip.to_root_viewport)
            }
        });
        let mut clips = clips.chain(std::iter::once(with_scroll_margin(
            viewport,
            segment.root_is_scroll_container,
        )));
        intersection = clips.try_fold(intersection, |rect, clip| {
            rect.intersects_or_touches(clip)
                .then(|| rect.intersection(clip))
        })?;
    }
    Some(path.map_or(intersection, |path| {
        transform_rect(intersection, path.root_to_target)
    }))
}

fn transform_rect(
    rect: IntersectionRectData,
    transform: LayoutTransform2D,
) -> IntersectionRectData {
    if transform == LayoutTransform2D::IDENTITY {
        return rect;
    }
    rect_from_quad(transform.map_rect(LayoutRect::new(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
    )))
}

fn rect_from_quads(
    quads: &[moli_layout::LayoutQuad],
    to_viewport: LayoutTransform2D,
) -> Option<IntersectionRectData> {
    quads
        .iter()
        .map(|&quad| rect_from_quad(to_viewport.map_quad(quad)))
        .reduce(|left, right| {
            let x = left.x.min(right.x);
            let y = left.y.min(right.y);
            let right_edge = (left.x + left.width).max(right.x + right.width);
            let bottom = (left.y + left.height).max(right.y + right.height);
            IntersectionRectData::new(x, y, right_edge - x, bottom - y)
        })
}

fn rect_from_quad(quad: moli_layout::LayoutQuad) -> IntersectionRectData {
    let rect = quad.bounding_rect();
    IntersectionRectData::new(
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.width),
        f64::from(rect.height),
    )
}
