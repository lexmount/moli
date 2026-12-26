use moli_layout::{
    FrozenLayoutTree, LayoutFlushReason, LayoutPassMetrics, LayoutPassRequest, LayoutPoint,
    LayoutQuery, LayoutQueryAnswer, LayoutQueryBatch, PaintCaptureRequest,
};

use super::realtime_vm;
use crate::{
    document_runtime::DomHandle, layout_renderer::LayoutInputRetention,
    native_bridge::element::observable_geometry_batch, runtime::RendererScreencastPaintSession,
};

#[tokio::test(flavor = "current_thread")]
async fn realtime_svg_query_facade_matches_a_fresh_publication() {
    tokio::task::LocalSet::new()
        .run_until(async { compare_svg_query_publications() })
        .await;
}

fn compare_svg_query_publications() {
    let mut vm = realtime_vm(
        r#"<!doctype html>
        <style>
          body {margin:0;background:white;font:12px/16px sans-serif}
          .scroller {width:80px;height:50px;overflow:hidden}
          .target {width:70px;height:30px;background:red}
          .tail {height:100px}
        </style>
        <div id="plain" class="scroller" style="position:absolute;left:10px;top:10px">
          <div class="target" id="plainTarget">plain</div><div class="tail"></div>
        </div>
        <svg width="0" height="0"><defs id="earlier"></defs></svg>
        <svg width="180" height="140" viewBox="0 0 90 70" style="position:absolute;left:110px;top:10px">
          <defs><clipPath id="cut"><rect id="strip" width="45" height="60"/></clipPath></defs>
          <g id="group" clip-path="url(#cut)"><foreignObject id="frame" width="90" height="70">
            <div id="single" class="scroller"><div class="target" id="singleTarget">single</div><div class="tail"></div></div>
          </foreignObject></g>
        </svg>
        <svg width="180" height="140" viewBox="0 0 90 70" style="position:absolute;left:320px;top:10px">
          <g clip-path="url(#cut)"><foreignObject width="90" height="70">
            <svg width="90" height="70" style="display:block"><foreignObject id="deepFrame" width="90" height="70">
              <div id="deep" class="scroller"><div class="target" id="deepTarget">nested</div><div class="tail"></div></div>
            </foreignObject></svg>
          </foreignObject></g>
        </svg>"#,
    );
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let document = host.borrow().document_handle();
    let viewport = host.borrow().layout_viewport_for_document(document);
    let targets = ["plainTarget", "singleTarget", "deepTarget"]
        .map(|id| vm.document_runtime.get_element_by_id(id).unwrap());
    let roots =
        ["plain", "single", "deep"].map(|id| vm.document_runtime.get_element_by_id(id).unwrap());
    let texts = {
        let host = host.borrow();
        targets.map(|target| host.dom_host().child_handles(target).next().unwrap())
    };
    let points = [
        LayoutPoint::new(15.0, 34.0),
        LayoutPoint::new(122.0, 50.0),
        LayoutPoint::new(332.0, 50.0),
    ];
    let batch = LayoutQueryBatch::new(
        targets
            .into_iter()
            .zip(roots)
            .zip(texts)
            .zip(points)
            .flat_map(|(((source, root), text), point)| {
                [
                    LayoutQuery::ClientRects { source },
                    LayoutQuery::BoxModel { source },
                    LayoutQuery::ContentQuads { source },
                    LayoutQuery::TextRangeRects {
                        source: text,
                        utf16_range: 0..2,
                    },
                    LayoutQuery::ElementMetrics { source },
                    LayoutQuery::ResizeObserverMetrics { source },
                    LayoutQuery::IntersectionGeometry {
                        target: source,
                        root: None,
                    },
                    LayoutQuery::IntersectionGeometry {
                        target: source,
                        root: Some(root),
                    },
                    LayoutQuery::EventRelativePosition {
                        source,
                        ancestors: Vec::new(),
                        point,
                        page_point: point,
                    },
                ]
            })
            .collect(),
    );
    let sample = |tree: &FrozenLayoutTree<DomHandle>, metrics: LayoutPassMetrics| {
        (
            tree.answer_queries(&batch, metrics).answers,
            targets.map(|target| tree.wheel_scroll_chain_for_source(target)),
            points.map(|point| tree.hit_test(point, false).map(|hit| hit.source)),
        )
    };
    let paint = RendererScreencastPaintSession::default();
    let mut observed_retained_work = false;
    for (index, edit) in [
        "",
        "singleTarget.style.width='50px'; group.setAttribute('transform','translate(4 0)'); strip.setAttribute('width','30')",
        "earlier.innerHTML='<clipPath id=cut><rect width=20 height=60 /></clipPath>'; plain.scrollTop=5; single.scrollTop=8; deep.scrollTop=10",
        "deep.prepend(singleTarget); earlier.replaceChildren()",
        "deepTarget.remove(); strip.setAttribute('width','35')",
    ].into_iter().enumerate() {
        vm.eval(edit).unwrap();
        if index == 2 {
            assert_eq!(vm.eval("deep.scrollTop").unwrap(), "10");
        }
        let observable = observable_geometry_batch(&host.borrow(), document, &batch).unwrap();
        observed_retained_work |= observable.metrics.retained_box_count > 0;
        if index == 2 {
            assert_eq!(
                vm.eval("[plain.scrollTop, single.scrollTop, deep.scrollTop].join(',')").unwrap(),
                "5,8,10",
            );
        }
        if index == 0 {
            let (records, remainder) = observable.answers.as_chunks::<9>();
            assert_eq!(records.len(), 3);
            assert!(remainder.is_empty());
            for record in records {
                assert!(matches!(&record[1], LayoutQueryAnswer::BoxModel(Some(_))));
                assert!(matches!(&record[3], LayoutQueryAnswer::TextRangeRects(rects) if !rects.is_empty()));
                assert!(matches!(&record[5], LayoutQueryAnswer::ResizeObserverMetrics(Some(metrics)) if metrics.content_rect.width == 70.0));
                assert!(matches!(&record[6], LayoutQueryAnswer::IntersectionGeometry(Some(metrics)) if metrics.target_has_layout));
            }
        }
        let painted = vm.paint_current_screen_layout(
            Some(&paint), viewport, PaintCaptureRequest::viewport(), LayoutFlushReason::Screencast,
        ).unwrap().unwrap();
        let host = host.borrow();
        let published = host.with_latest_layout_tree_for_document(document, |tree| sample(tree, observable.metrics)).unwrap();
        assert_eq!(published.0, observable.answers, "observer and paint publication after {edit}");
        if index == 0 {
            assert_eq!(published.2, targets.map(Some));
            for (chain, root) in published.1.iter().zip(roots) {
                assert_eq!(chain.first().map(|scroll| scroll.source), Some(root));
            }
        }

        let (fresh, feedback) = host.build_layout_pass_for_document_in_environment(
            document, LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Screenshot),
            None, LayoutInputRetention::Frozen,
        ).unwrap().unwrap();
        assert_eq!(fresh.metrics.retained_box_count, 0);
        assert_eq!(published, sample(&fresh.tree, fresh.metrics), "retained versus complete solve after {edit}");
        let fresh_pixels = moli_paint::raster_snapshot(fresh.paint_snapshot().unwrap()).unwrap();
        let retained_pixels = moli_paint::raster_snapshot(&painted).unwrap();
        assert!(fresh_pixels.rgba == retained_pixels.rgba, "retained versus complete paint after {edit}");
        drop(feedback);
    }
    assert!(
        observed_retained_work,
        "the comparison must exercise incremental CSS layout"
    );
}
