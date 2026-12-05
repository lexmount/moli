mod container_feedback;
mod inline_svg;
mod inline_svg_html;
pub(crate) use inline_svg::PageSvgLayoutSource;
mod screen_styles;
#[cfg(feature = "ace-protocol")]
pub(crate) use inline_svg::prepare_svg_geometry;
pub(crate) use inline_svg::{
    SvgGeometry, pending_svg_geometry, prepare_svg_geometry_for_layout,
    project_geometry as project_svg_geometry,
};
#[cfg(test)]
pub(crate) use inline_svg::{
    dom_query_solve_count as svg_dom_query_solve_count, scene_count as svg_scene_count,
    solve_count as svg_solve_count,
};
#[cfg(feature = "devtools")]
pub(crate) use inline_svg::{project_paint as project_svg_paint, solve_svg_layout};
#[cfg(test)]
pub(crate) use inline_svg_html::reused_css_sources as reused_foreign_object_css_sources;
pub(crate) use screen_styles::screen_targets_allow_layout_reuse;
mod source_view;
#[cfg(feature = "devtools")]
pub(crate) use source_view::native_replaced_image;
mod style_resolver;
pub(crate) use style_resolver::layout_style_read_scope;

pub(crate) fn inline_svg_update_source<'a>(
    runtime: &'a PageScriptHost,
    root: DomHandle,
    viewport: LayoutViewport,
    targets: Vec<(DomHandle, LayoutTargetChange)>,
    work: &RetainedLayoutWorld<DomHandle>,
) -> Option<(
    impl LayoutSource<NodeId = DomHandle> + use<'a>,
    Vec<moli_layout::LayoutSourceChange<DomHandle>>,
)> {
    let document = runtime.document_handle();
    let mut styles = layout_style_read_scope(runtime, document, viewport, None);
    // Settle presentation attributes before collecting style damage. Otherwise
    // the deferred scene solve can dirty the same SVG again on the next read.
    for &(node, change) in &targets {
        if change == LayoutTargetChange::Node && runtime.dom_host().svg_element(node).is_some() {
            styles.read(node).computed_values()?;
        }
    }
    let changes =
        style_resolver::with_layout_style_observation(&mut styles, document, None, |resolver| {
            let (changes, _) =
                runtime.retained_box_tree_updates(document, root, targets, |samples| {
                    resolver.screen_layout_style_targets(work, samples, &mut HashMap::new())
                })?;
            Some(changes)
        })?;
    let source = source_view::NativeLayoutSourceView::with_paint_resources(
        runtime, root, styles, false, None,
    );
    (!source.has_text_selection()).then_some((source, changes))
}

pub(crate) fn with_screen_styles<T>(
    runtime: &PageScriptHost,
    document: DomHandle,
    apply: impl FnOnce(&mut dyn moli_layout::LayoutStyleResolver<DomHandle>) -> T,
) -> T {
    style_resolver::with_layout_styles(
        runtime,
        document,
        runtime.layout_viewport_for_document(document),
        None,
        None,
        |resolver| apply(resolver),
    )
}

mod working_sets;
#[cfg(test)]
pub(crate) use working_sets::NativeLayoutWorkingSetMetrics;
pub(crate) use working_sets::{
    DocumentLayout, DocumentLayoutInputs, DocumentLayoutPublication, DocumentLayoutRevisions,
    PublishedDocumentLayout, ScreenLayoutEnvironment, SvgViewportSample, SvgViewportSampleKey,
};

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use moli_dom::native::LayoutTargetChange;
use moli_layout::{
    DocumentLayoutServices, EmbeddedFrameRenderer, FrozenLayoutTree, LayoutError,
    LayoutPassRequest, LayoutPassResult, LayoutSource, LayoutViewport, MeasuredLayoutPass,
    RetainedLayoutWorld, finish_measured_screen_layout_pass, measure_prepared_layout_pass,
    prepare_layout_pass_reusing_with_updates,
};
use moli_page_types::ViewportSurface;
use moli_selector::QueryContainerSizes;

use crate::{
    document_runtime::DomHandle,
    native_bridge::{CssImagePaintSnapshot, PageScriptHost},
    style_engine::{ScreenStyleCoverage, StyloStyleEnvironment},
};
use container_feedback::ContainerQueryFeedback;

pub(crate) fn layout_viewport_for_surface(surface: ViewportSurface) -> LayoutViewport {
    let (width, height) = surface.css_layout_size();
    let viewport = LayoutViewport::new(width, height, surface.device_pixel_ratio as f32);
    if surface.mobile_viewport().is_some() {
        viewport.with_mobile_frame_size(surface.inner_width, surface.inner_height)
    } else {
        viewport
    }
}

pub(crate) type FrozenContainerSizes = HashMap<DomHandle, Rc<QueryContainerSizes>>;

/// Measured sizes are provisional until a Realtime screen pass publishes.
/// Captures and failed passes restore the previous tables for CSSOM reads.
pub(crate) struct LayoutPassFeedback<'a> {
    host: &'a PageScriptHost,
    previous: HashMap<DomHandle, QueryContainerSizes>,
    pub(crate) embedded: HashMap<DomHandle, DocumentLayoutPublication>,
    screen: Option<ScreenLayoutFeedback>,
}

#[derive(Default)]
pub(crate) struct ScreenLayoutFeedback {
    pub(crate) documents: HashMap<DomHandle, Option<ScreenStyleCoverage>>,
    #[cfg(test)]
    pub(crate) working_set_metrics: HashMap<DomHandle, NativeLayoutWorkingSetMetrics>,
}

impl LayoutPassFeedback<'_> {
    pub(crate) fn new(host: &PageScriptHost, screen: bool) -> LayoutPassFeedback<'_> {
        LayoutPassFeedback {
            host,
            previous: HashMap::new(),
            embedded: HashMap::new(),
            screen: screen.then(ScreenLayoutFeedback::default),
        }
    }

    pub(crate) fn validate_geometry(
        &self,
        tree: &FrozenLayoutTree<DomHandle>,
    ) -> Result<(), LayoutError> {
        self.embedded
            .values()
            .fold(tree.retention_metrics(), |total, member| {
                total.combined(member.geometry.retention)
            })
            .validate()
    }

    pub(crate) fn resume(&mut self, measured: ScreenLayoutFeedback) {
        if let Some(screen) = &mut self.screen {
            screen.documents.extend(measured.documents);
            #[cfg(test)]
            screen
                .working_set_metrics
                .extend(measured.working_set_metrics);
        }
    }

    pub(crate) fn commit(mut self) -> ScreenLayoutFeedback {
        self.previous.clear();
        self.screen.take().unwrap_or_default()
    }

    /// Keep the converged sizes with the Lazy snapshot after restoring the
    /// tables used by ordinary live style queries.
    pub(crate) fn freeze_container_sizes(&mut self) -> FrozenContainerSizes {
        self.previous
            .drain()
            .filter_map(|(document, sizes)| {
                let measured = self.host.replace_layout_container_sizes(document, sizes)?;
                Some((document, Rc::new(measured)))
            })
            .collect()
    }
}

impl Drop for LayoutPassFeedback<'_> {
    fn drop(&mut self) {
        for (document, sizes) in self.previous.drain() {
            let _ = self.host.replace_layout_container_sizes(document, sizes);
        }
    }
}

/// Layout consumers choose how SVG and style inputs survive the pass.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum LayoutInputRetention {
    Transient,
    Frozen,
    Realtime,
    /// A geometry-only pass that also measures CSS viewports inside SVG.
    SvgViewports,
}

pub(crate) fn build_native_layout_pass<'a>(
    runtime: &'a PageScriptHost,
    root: DomHandle,
    services: &mut DocumentLayoutServices,
    embedded_document_services: &mut HashMap<DomHandle, DocumentLayout>,
    request: LayoutPassRequest,
    environment_override: Option<crate::style_engine::StyloStyleEnvironment>,
    inputs: LayoutInputRetention,
    feedback: &mut LayoutPassFeedback<'a>,
    retained: Option<Box<RetainedLayoutWorld<DomHandle>>>,
    measured: Option<MeasuredLayoutPass<DomHandle>>,
) -> Result<LayoutPassResult<DomHandle>, LayoutError> {
    let css_images = request
        .requests_paint()
        .then(|| runtime.css_image_paint_snapshot());
    build_page_document_layout(
        runtime,
        root,
        services,
        embedded_document_services,
        request,
        css_images.as_ref(),
        environment_override,
        &mut Vec::new(),
        feedback,
        inputs,
        retained,
        measured,
    )
}

/// Solve a single screen Document. The resulting iframe placements tell the
/// page coordinator which child Documents should receive their own pass.
pub(crate) fn build_screen_document_layout<'host>(
    runtime: &'host PageScriptHost,
    root: DomHandle,
    services: &mut DocumentLayoutServices,
    request: LayoutPassRequest,
    feedback: &mut LayoutPassFeedback<'host>,
    retained: Option<Box<RetainedLayoutWorld<DomHandle>>>,
    measured: Option<moli_layout::MeasuredLayoutPass<DomHandle>>,
) -> Result<moli_layout::ScreenLayoutPass<DomHandle>, LayoutError> {
    build_document_layout_pass(
        runtime,
        root,
        services,
        request,
        None,
        None,
        feedback,
        LayoutInputRetention::Realtime,
        retained,
        measured,
        true,
        |_, _, _, _| Ok(None),
    )
}

fn build_document_layout_pass<'host>(
    runtime: &'host PageScriptHost,
    root: DomHandle,
    services: &mut DocumentLayoutServices,
    request: LayoutPassRequest,
    css_images: Option<&CssImagePaintSnapshot>,
    environment_override: Option<crate::style_engine::StyloStyleEnvironment>,
    feedback: &mut LayoutPassFeedback<'host>,
    inputs: LayoutInputRetention,
    retained: Option<Box<RetainedLayoutWorld<DomHandle>>>,
    measured: Option<moli_layout::MeasuredLayoutPass<DomHandle>>,
    update_main_screen: bool,
    render_frame: impl FnMut(
        &mut LayoutPassFeedback<'host>,
        DomHandle,
        LayoutViewport,
        Option<moli_layout::EmbeddedFramePaintRequest>,
    ) -> Result<
        Option<moli_layout::EmbeddedFrameSnapshot<DomHandle>>,
        LayoutError,
    >,
) -> Result<moli_layout::ScreenLayoutPass<DomHandle>, moli_layout::LayoutError> {
    let profile_started = moli_trace::cpu_profile_enabled().then(std::time::Instant::now);
    let document = runtime
        .dom_host()
        .owner_document_handle(root)
        .unwrap_or_else(|| runtime.document_handle());
    let request = request.with_environment(moli_layout::LayoutEnvironment {
        scrollbars_hidden: runtime.scrollbars_hidden(),
    });
    let source = source_view::NativeLayoutSourceView::with_paint_resources(
        runtime,
        root,
        style_resolver::layout_style_read_scope(
            runtime,
            document,
            request.viewport,
            environment_override,
        ),
        request.requests_paint() || request.retains_screen_paint(),
        css_images,
    );
    let collect_screen_styles = feedback.screen.is_some();
    let finish = |measured: MeasuredLayoutPass<DomHandle>,
                  services: &mut DocumentLayoutServices,
                  feedback: &mut LayoutPassFeedback<'host>| {
        let required;
        let embedded = |svg_root| inline_svg::has_embedded_svg_viewports(runtime, svg_root);
        let demand = match inputs {
            LayoutInputRetention::Transient => moli_layout::InlineSvgDemand::Deferred,
            LayoutInputRetention::Frozen => moli_layout::InlineSvgDemand::Filter(&|_| true),
            LayoutInputRetention::Realtime if measured.may_have_svg_viewports() => {
                required = inline_svg::required_embedded_css_svg_roots(runtime, document, root);
                moli_layout::InlineSvgDemand::Roots(&required)
            }
            LayoutInputRetention::Realtime => moli_layout::InlineSvgDemand::Deferred,
            LayoutInputRetention::SvgViewports => moli_layout::InlineSvgDemand::Filter(&embedded),
        };
        finish_layout_with_svg_sources(
            measured,
            &source,
            services,
            &mut FrameRenderer {
                feedback,
                render_frame,
                uses_frame_tree: update_main_screen,
            },
            demand,
            inputs == LayoutInputRetention::Frozen || collect_screen_styles,
            (update_main_screen && document == runtime.document_handle()).then_some(runtime),
        )
    };
    let result = if let Some(measured) = measured {
        let measured = measured.with_publication_request(request)?;
        with_document_fonts(runtime, document, services, |services| {
            finish(measured, services, feedback)
        })
    } else {
        measure_document_layout_pass(
            runtime,
            document,
            &source,
            services,
            request,
            environment_override,
            feedback,
            retained,
            finish,
        )
    };
    #[cfg(test)]
    if let (Ok(pass), Some(screen)) = (&result, feedback.screen.as_mut())
        && pass.has_reusable_layout_work()
    {
        screen
            .working_set_metrics
            .insert(document, NativeLayoutWorkingSetMetrics::from_pass(pass));
    }
    if let Some(started) = profile_started {
        tracing::info!(
            target: "moli_cpu_profile",
            stage = "layout_native_adapter",
            document = document.index_u32(),
            root = ?root,
            reason = ?request.reason,
            total_us = started.elapsed().as_micros(),
            backend_reported_us = result.as_ref().map(|pass| pass.metrics().elapsed.as_micros()).ok(),
            success = result.is_ok(),
        );
    }
    result
}

/// Bring the top Document's working layout up to date without publishing geometry.
pub(crate) fn measure_screen_document_layout<'host>(
    runtime: &'host PageScriptHost,
    root: DomHandle,
    services: &mut DocumentLayoutServices,
    request: LayoutPassRequest,
    feedback: &mut LayoutPassFeedback<'host>,
    retained: Option<Box<RetainedLayoutWorld<DomHandle>>>,
) -> Result<moli_layout::MeasuredLayoutPass<DomHandle>, LayoutError> {
    let document = runtime.document_handle();
    let request = request.with_environment(moli_layout::LayoutEnvironment {
        scrollbars_hidden: runtime.scrollbars_hidden(),
    });
    let source = source_view::NativeLayoutSourceView::with_paint_resources(
        runtime,
        root,
        style_resolver::layout_style_read_scope(runtime, document, request.viewport, None),
        request.retains_screen_paint(),
        None,
    );
    measure_document_layout_pass(
        runtime,
        document,
        &source,
        services,
        request,
        None,
        feedback,
        retained,
        |mut measured, _, _| {
            measured.accept_layout(&source);
            Ok(measured)
        },
    )
}

fn with_document_fonts<R>(
    runtime: &PageScriptHost,
    document: DomHandle,
    services: &mut DocumentLayoutServices,
    complete: impl FnOnce(&mut DocumentLayoutServices) -> Result<R, LayoutError>,
) -> Result<R, LayoutError> {
    runtime.with_layout_font_declarations(document, services, |services| {
        complete(services.ok_or_else(|| {
            LayoutError::source_contract(
                "layout fonts",
                "missing current stylesheet resource manifest",
            )
        })?)
    })
}

fn measure_document_layout_pass<'host, R>(
    runtime: &'host PageScriptHost,
    document: DomHandle,
    source: &source_view::NativeLayoutSourceView<'_>,
    services: &mut DocumentLayoutServices,
    request: LayoutPassRequest,
    environment_override: Option<StyloStyleEnvironment>,
    feedback: &mut LayoutPassFeedback<'host>,
    mut retained: Option<Box<RetainedLayoutWorld<DomHandle>>>,
    complete: impl FnOnce(
        moli_layout::MeasuredLayoutPass<DomHandle>,
        &mut DocumentLayoutServices,
        &mut LayoutPassFeedback<'host>,
    ) -> Result<R, LayoutError>,
) -> Result<R, LayoutError> {
    let root = source.root();
    let collect_screen_styles = feedback.screen.is_some();
    let mut document_coverage = collect_screen_styles.then(ScreenStyleCoverage::default);
    let mut prepare = || {
        style_resolver::with_layout_styles(
            runtime,
            document,
            request.viewport,
            environment_override,
            document_coverage.as_mut(),
            |styles| {
                let mut local_damage = std::collections::HashMap::new();
                let mut updates = if let Some(work) = &retained
                    && !source.has_text_selection()
                    && let Some(targets) = runtime.dom_host().tracked_layout_targets(document)
                {
                    runtime.retained_box_tree_updates(document, root, targets, |samples| {
                        styles.screen_layout_style_targets(work, samples, &mut local_damage)
                    })
                } else {
                    None
                };
                // Only the canonical screen owns a matching publication.
                if collect_screen_styles
                    && let (Some(work), Some((changes, _))) = (&mut retained, &mut updates)
                {
                    work.stage_independent_styles(changes, &local_damage, styles, |a, b| {
                        crate::style_engine::published_style_difference(a, b).damage
                    })?;
                }
                if collect_screen_styles {
                    runtime.begin_screen_style_layout(document);
                }
                prepare_layout_pass_reusing_with_updates(
                    source,
                    styles,
                    request,
                    retained.take(),
                    updates.as_ref().map(|(changes, _)| changes.as_slice()),
                    updates.as_ref().map(|(_, updates)| {
                        updates as &moli_layout::LayoutSourceUpdates<'_, DomHandle>
                    }),
                )
            },
        )
    };
    let prepared = prepare()?;
    let result = with_document_fonts(runtime, document, services, |services| {
        let mut measured = measure_prepared_layout_pass(prepared, services)?;
        let mut container_feedback = ContainerQueryFeedback::default();
        let mut first_swap = true;
        while !measured.preserves_query_container_sizes() {
            let sizes: QueryContainerSizes = measured
                .query_container_sizes()
                .map(|(handle, [width, height])| {
                    (
                        handle,
                        euclid::default::Size2D::new(
                            width.map(app_units::Au::from_f32_px),
                            height.map(app_units::Au::from_f32_px),
                        ),
                    )
                })
                .collect();
            let Some(previous) = runtime.replace_layout_container_sizes(document, sizes) else {
                break;
            };
            if std::mem::take(&mut first_swap) {
                feedback.previous.entry(document).or_insert(previous);
            } else {
                container_feedback.observe(previous)?;
            }
            container_feedback.reserve_rebuild(measured.box_count())?;
            measured = measured.remeasure(services, &mut prepare)?;
        }
        complete(measured, services, feedback)
    });
    if let (Ok(_), Some(screen), Some(coverage)) =
        (&result, feedback.screen.as_mut(), document_coverage)
    {
        screen.documents.insert(document, Some(coverage));
    }
    result
}

fn finish_layout_with_svg_sources(
    measured: moli_layout::MeasuredLayoutPass<DomHandle>,
    source: &source_view::NativeLayoutSourceView<'_>,
    services: &mut DocumentLayoutServices,
    frames: &mut impl EmbeddedFrameRenderer<DomHandle>,
    retain_svg_layouts: moli_layout::InlineSvgDemand<'_, DomHandle>,
    publishes_geometry: bool,
    previous: Option<&PageScriptHost>,
) -> Result<moli_layout::ScreenLayoutPass<DomHandle>, LayoutError> {
    let svg_text_services = RefCell::new(services);
    let solve = |_,
                 _,
                 node,
                 style: &moli_layout::ResolvedLayoutStyle,
                 size,
                 options: moli_layout::InlineSvgSolveOptions<'_, DomHandle>| {
        source
            .svg_input(node, style, size, &svg_text_services, options)
            .map(std::sync::Arc::new)
    };
    let paint_geometry = RefCell::new(Vec::new());
    let svg_image =
        |node, input: &std::sync::Arc<moli_layout::SvgLayoutResult<DomHandle>>, size| {
            let decoded = inline_svg::project_paint(input, size, publishes_geometry);
            let (image, objects) = decoded.map_or_else(
                || (None, Vec::new()),
                |(image, objects)| (Some(image), objects),
            );
            // A screen geometry query can reuse the scene projected for paint.
            if publishes_geometry {
                paint_geometry
                    .borrow_mut()
                    .push(moli_layout::SvgLayoutUpdate {
                        root: node,
                        objects,
                        result: Some(input.clone()),
                    });
            }
            image
        };
    let mut pass = finish_measured_screen_layout_pass(
        measured,
        source,
        frames,
        moli_layout::InlineSvgConsumers {
            solve: Some(&solve),
            freeze: retain_svg_layouts,
            paint: Some(&svg_image),
        },
        |visit| {
            if let Some(host) = previous {
                host.with_latest_layout_tree_for_document(host.document_handle(), visit);
            }
        },
    )?;
    pass.record_svg_geometry(paint_geometry.into_inner())?;
    Ok(pass)
}

struct FrameRenderer<'a, 'host, F> {
    uses_frame_tree: bool,
    feedback: &'a mut LayoutPassFeedback<'host>,
    render_frame: F,
}

impl<'host, F> EmbeddedFrameRenderer<DomHandle> for FrameRenderer<'_, 'host, F>
where
    F: FnMut(
        &mut LayoutPassFeedback<'host>,
        DomHandle,
        LayoutViewport,
        Option<moli_layout::EmbeddedFramePaintRequest>,
    ) -> Result<Option<moli_layout::EmbeddedFrameSnapshot<DomHandle>>, LayoutError>,
{
    fn uses_frame_tree(&self) -> bool {
        self.uses_frame_tree
    }

    fn render_embedded_frame(
        &mut self,
        frame: DomHandle,
        viewport: LayoutViewport,
        paint: Option<moli_layout::EmbeddedFramePaintRequest>,
    ) -> Result<Option<moli_layout::EmbeddedFrameSnapshot<DomHandle>>, LayoutError> {
        (self.render_frame)(self.feedback, frame, viewport, paint)
    }
}

/// Captures and legacy publications can assemble child paint during the
/// parent's projection. The Document solver does not manage that traversal.
fn build_page_document_layout<'host>(
    runtime: &'host PageScriptHost,
    root: DomHandle,
    services: &mut DocumentLayoutServices,
    embedded_document_services: &mut HashMap<DomHandle, DocumentLayout>,
    request: LayoutPassRequest,
    css_images: Option<&CssImagePaintSnapshot>,
    environment_override: Option<crate::style_engine::StyloStyleEnvironment>,
    document_stack: &mut Vec<DomHandle>,
    feedback: &mut LayoutPassFeedback<'host>,
    inputs: LayoutInputRetention,
    retained: Option<Box<RetainedLayoutWorld<DomHandle>>>,
    measured: Option<MeasuredLayoutPass<DomHandle>>,
) -> Result<LayoutPassResult<DomHandle>, LayoutError> {
    const MAX_EMBEDDED_DOCUMENT_DEPTH: usize = 32;

    let document = runtime
        .dom_host()
        .owner_document_handle(root)
        .unwrap_or_else(|| runtime.document_handle());
    document_stack.push(document);
    let pass = build_document_layout_pass(
        runtime,
        root,
        services,
        request,
        css_images,
        environment_override,
        feedback,
        inputs,
        retained,
        measured,
        false,
        |feedback, frame, viewport, paint| {
            let Some(document) = runtime.child_browsing_context_document_handle(frame) else {
                return Ok(None);
            };
            if document_stack.len() >= MAX_EMBEDDED_DOCUMENT_DEPTH
                || document_stack.contains(&document)
            {
                if request.frame_coverage() == moli_layout::LayoutFrameCoverage::AllLayoutBoxes {
                    return Err(LayoutError::source_contract(
                        "embedded frame coverage",
                        "required Document exceeds the recursive frame depth or repeats an ancestor",
                    ));
                }
                return Ok(None);
            }
            let owner = runtime.current_child_document_task_owner(frame);
            let visible = viewport.css_width > 0 && viewport.css_height > 0;
            let Some(root) = runtime
                .dom_host()
                .dom()
                .document_element_handle_for_document(document)
            else {
                let tree = FrozenLayoutTree::empty_viewport(document, viewport);
                feedback.embedded.insert(
                    document,
                    DocumentLayoutPublication::new(Some(frame), owner, tree, None, None),
                );
                return Ok(Some(moli_layout::EmbeddedFrameSnapshot::new(
                    (paint.is_some() && visible).then(|| {
                        moli_layout::PaintSnapshot::new(
                            viewport,
                            moli_layout::PaintColor::TRANSPARENT,
                        )
                    }),
                    Vec::new(),
                )));
            };
            let retain_paint = feedback.screen.is_some() && owner.is_some() && visible;
            // A zero viewport still has observable geometry.
            let child_request = if let Some(paint) = paint
                && visible
            {
                let paint = runtime.frame_paint_request(frame, paint);
                LayoutPassRequest::with_frame_paint(viewport, request.reason, paint)
            } else {
                LayoutPassRequest::new(viewport, request.reason)
            }
            .with_frame_coverage(request.frame_coverage())
            .with_scroll_projection(request.retains_scroll_projection())
            .with_published_paint(request.retains_published_paint() && retain_paint)
            .with_screen_paint(request.retains_screen_paint() && retain_paint);
            let (child_request, retained) = if request.retains_layout_world()
                && let Some(owner) = owner
            {
                let work = embedded_document_services
                    .get_mut(&document)
                    .and_then(|slot| slot.take_work(Some(frame), owner, root));
                (child_request.with_retained_layout_world(), work)
            } else {
                (child_request, None)
            };
            let services = Rc::clone(
                embedded_document_services
                    .entry(document)
                    .or_default()
                    .layout_services(),
            );
            let (tree, snapshot, work) = build_page_document_layout(
                runtime,
                root,
                &mut services.borrow_mut(),
                embedded_document_services,
                child_request,
                css_images,
                environment_override
                    .map(crate::style_engine::StyloStyleEnvironment::without_print_media_size),
                document_stack,
                feedback,
                if inputs == LayoutInputRetention::SvgViewports {
                    LayoutInputRetention::Transient
                } else {
                    inputs
                },
                retained,
                None,
            )?
            .into_embedded_snapshot();
            feedback.embedded.insert(
                document,
                DocumentLayoutPublication::new(Some(frame), owner, tree, work, None),
            );
            Ok(Some(snapshot))
        },
    );
    document_stack.pop();
    pass?.into_complete()
}

#[cfg(test)]
pub(crate) fn build_normalized_native_box_tree_for_test(
    runtime: &PageScriptHost,
    root: DomHandle,
) -> Result<moli_layout::NormalizedBoxTree, moli_layout::LayoutError> {
    let document = runtime
        .dom_host()
        .owner_document_handle(root)
        .unwrap_or_else(|| runtime.document_handle());
    let viewport = runtime.layout_viewport_for_document(document);
    let source = source_view::NativeLayoutSourceView::new(runtime, root);
    style_resolver::with_layout_styles(runtime, document, viewport, None, None, |styles| {
        moli_layout::build_layout_world(&source, styles).map(|world| world.normalized_tree())
    })
}
