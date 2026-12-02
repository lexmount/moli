use moli_animation::{KeyframeValue, ensure_neutral_endpoints, sample_keyframe_interval};

fn keyframes(offsets: &[f64]) -> Vec<KeyframeValue<String, String>> {
    offsets
        .iter()
        .enumerate()
        .map(|(index, offset)| KeyframeValue::new(*offset, index.to_string()))
        .collect()
}

#[test]
fn exact_offset_uses_the_following_interval_and_its_easing() {
    let mut state = keyframes(&[0.0, 0.5, 1.0]);
    state[1].easing = Some("steps(1,start)".into());
    let sample = sample_keyframe_interval(&state, 0.5).unwrap();
    assert_eq!(
        (sample.from.value.as_deref(), sample.to.value.as_deref()),
        (Some("1"), Some("2"))
    );
    assert_eq!(sample.progress, 0.0);
    assert_eq!(sample.from.easing.as_deref(), Some("steps(1,start)"));
}

#[test]
fn duplicate_endpoint_offsets_keep_the_outermost_value() {
    let state = keyframes(&[0.0, 0.0, 1.0, 1.0]);
    let before = sample_keyframe_interval(&state, -0.1).unwrap();
    assert_eq!(
        (before.from.value.as_deref(), before.to.value.as_deref()),
        (Some("0"), Some("0"))
    );
    for progress in [1.0, 1.1] {
        let after = sample_keyframe_interval(&state, progress).unwrap();
        assert_eq!(
            (after.from.value.as_deref(), after.to.value.as_deref()),
            (Some("3"), Some("3"))
        );
    }
}

#[test]
fn neutral_endpoints_survive_interval_sampling() {
    let state: [KeyframeValue<String, ()>; 2] = [
        KeyframeValue::underlying(0.0),
        KeyframeValue::new(1.0, "1".into()),
    ];
    let sample = sample_keyframe_interval(&state, 0.5).unwrap();
    assert_eq!(sample.from.value, None);
    assert_eq!(sample.to.value.as_deref(), Some("1"));
    assert_eq!(sample.progress, 0.5);
}

#[test]
fn neutral_admission_preserves_authored_values_and_is_idempotent() {
    let mut frames: Vec<KeyframeValue<String, ()>> = vec![KeyframeValue::new(1.0, "3em".into())];
    ensure_neutral_endpoints(&mut frames);
    ensure_neutral_endpoints(&mut frames);
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].value, None);
    assert_eq!(frames[1].value.as_deref(), Some("3em"));
}
