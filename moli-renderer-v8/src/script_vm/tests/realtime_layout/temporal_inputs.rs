use super::*;
use crate::native_bridge::LayoutPublicationRequest;
use moli_layout::{LayoutFlushReason, PaintFragment, PaintGlyphRun, PaintViewport};
use std::sync::Arc;

fn painted_glyph_runs(vm: &mut ScriptVm) -> Vec<PaintGlyphRun> {
    let snapshot = vm
        .paint_layout_snapshot(
            PaintViewport::new(800, 600, 1.0),
            // Only a print pass keeps the text of the painted glyphs.
            LayoutFlushReason::Print,
            LayoutPublicationRequest::Transient,
        )
        .unwrap()
        .unwrap();

    snapshot
        .fragments
        .iter()
        .filter_map(|fragment| match fragment {
            PaintFragment::GlyphRun(run) => Some(run.clone()),
            _ => None,
        })
        .collect()
}

/// The text of every painted control, in document order.
fn painted_texts(vm: &mut ScriptVm) -> Vec<Arc<str>> {
    let mut texts = painted_glyph_runs(vm)
        .into_iter()
        .filter_map(|run| run.text.map(|text| text.text))
        .collect::<Vec<_>>();
    // All glyph runs of one control share its text.
    texts.dedup_by(|a, b| Arc::ptr_eq(a, b));
    texts
}

#[test]
fn time_inputs_show_the_seconds_that_value_minimum_or_step_need() {
    let cases = [
        ("type=time", "--:-- --"),
        ("type=time step=60", "--:-- --"),
        ("type=time step=any", "--:-- --"),
        ("type=time step=1", "--:--:-- --"),
        ("type=time step=90", "--:--:-- --"),
        ("type=time step=0.001", "--:--:--.--- --"),
        ("type=time step=0.0001", "--:--:--.--- --"),
        ("type=time min=09:00", "--:-- --"),
        ("type=time min=09:00:30", "--:--:-- --"),
        ("type=time min=09:00:00.5", "--:--:--.--- --"),
        ("type=time max=09:00:30", "--:-- --"),
        ("type=time value=13:30:00", "01:30 PM"),
        ("type=time value=13:30:07", "01:30:07 PM"),
        ("type=time value=13:30:00.5", "01:30:00.500 PM"),
        ("type=time value=13:30 step=1", "01:30:00 PM"),
        ("type=time value=13:30 step=0.001", "01:30:00.000 PM"),
        ("type=datetime-local step=1", "mm/dd/yyyy, --:--:-- --"),
        (
            "type=datetime-local value=1969-12-25T13:30 min=1969-01-01T00:00:30",
            "12/25/1969, 01:30:00 PM",
        ),
        (
            "type=datetime-local value=2026-12-25T13:30 step=0.5",
            "12/25/2026, 01:30:00.000 PM",
        ),
    ];
    let markup = cases
        .iter()
        .map(|(attributes, _)| format!("<input {attributes} style='display:block'>"))
        .collect::<String>();
    let mut vm = realtime_vm(&format!("<!doctype html>{markup}"));

    let texts = painted_texts(&mut vm);

    assert_eq!(texts.len(), cases.len(), "{texts:?}");
    for ((attributes, expected), text) in cases.iter().zip(&texts) {
        assert_eq!(&**text, *expected, "{attributes}");
    }
}

#[test]
fn a_type_with_spaces_around_it_is_a_text_input() {
    let mut vm = realtime_vm("<!doctype html><input id=input type=' time ' value=hello>");
    let selection = vm
        .eval("input.focus(); input.setSelectionRange(1, 3); [input.type, input.selectionStart, input.selectionEnd].join()")
        .unwrap();

    assert_eq!(selection, "text,1,3");
    assert_eq!(painted_texts(&mut vm), ["hello".into()]);
}

#[test]
fn a_narrow_date_or_time_input_keeps_its_text_on_one_line() {
    for kind in ["date", "datetime-local", "month", "time", "week"] {
        let mut vm = realtime_vm(&format!(
            "<!doctype html><input type={kind} style='width:30px'>"
        ));

        let baselines = painted_glyph_runs(&mut vm)
            .iter()
            .flat_map(|run| &run.glyphs)
            .map(|glyph| glyph.y)
            .collect::<Vec<_>>();

        assert!(!baselines.is_empty(), "{kind}");
        assert!(
            baselines.iter().all(|baseline| *baseline == baselines[0]),
            "{kind}: {baselines:?}"
        );
    }
}
