use super::storage::font_face_set_faces_array;
use crate::util::serialize_v8_iter_array;

use moli_css_parse::{FontLoadQuery, FontSelectionCapabilities};

struct Candidate<'s> {
    face: v8::Local<'s, v8::Value>,
    load: crate::font_loading::FontFaceLoad,
    descriptor: std::sync::Arc<moli_layout::WebFontFace>,
    selection: FontSelectionCapabilities,
}

pub(super) fn font_face_set_matching_faces_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    query: &str,
    text: &str,
) -> Option<v8::Local<'s, v8::Array>> {
    let FontLoadQuery::Authored {
        families,
        selection: requested,
    } = moli_css_parse::parse_font_load_query(query)?
    else {
        return serialize_v8_iter_array(scope, std::iter::empty::<v8::Local<'s, v8::Value>>());
    };
    let matching = matching_faces(
        scope,
        object,
        &families,
        requested,
        text,
        MatchOrder::Set,
        |candidate| candidate.face,
    )?;
    serialize_v8_iter_array(scope, matching)
}

enum MatchOrder {
    Set,
    // Font matching tries the last declared face of a segmented family first.
    Canvas,
}

pub(in crate::context_bootstrap) fn canvas_font_candidates<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fonts: v8::Local<'s, v8::Object>,
    families: &[moli_css_parse::CssFontFamily],
    selection: FontSelectionCapabilities,
    text: &str,
) -> Vec<crate::font_loading::FontFaceLoad> {
    matching_faces(
        scope,
        fonts,
        families,
        selection,
        text,
        MatchOrder::Canvas,
        |candidate| candidate.load.clone(),
    )
    .unwrap_or_default()
}

fn matching_faces<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    families: &[moli_css_parse::CssFontFamily],
    requested: FontSelectionCapabilities,
    text: &str,
    order: MatchOrder,
    select: impl Fn(&Candidate<'s>) -> T,
) -> Option<Vec<T>> {
    let faces = font_face_set_faces_array(scope, object)?;
    let mut candidates = Vec::new();
    for index in 0..faces.length() {
        let Some(face) = faces.get_index(scope, index) else {
            continue;
        };
        let Ok(face_object) = v8::Local::<v8::Object>::try_from(face) else {
            continue;
        };
        // CSS parsing replaces unpaired surrogates; such a literal FontFace
        // name must not alias the replacement character in a parsed query.
        if super::font_face::font_face_raw_family(scope, face_object)?
            .as_str()
            .is_none()
        {
            continue;
        }
        let load = super::state::get(scope, face_object).expect("FontFace has native state");
        let descriptor = load.borrow().descriptor().clone();
        // Constructors and successful setters update this same typed descriptor
        // for query matching and layout. Querying never reparses JS slots.
        let selection = descriptor
            .css_capabilities()
            .expect("FontFace has computed CSS descriptors");
        candidates.push(Candidate {
            face,
            load,
            descriptor,
            selection,
        });
    }
    // CSS Fonts uses the first face whose unicode-range admits U+0020
    // for line metrics, even if the measured string is empty.
    let text = text
        .chars()
        .chain(matches!(order, MatchOrder::Canvas).then_some(' '))
        .collect::<Vec<_>>();
    let mut matching = Vec::new();
    for family in families {
        let moli_css_parse::CssFontFamily::Named(family) = family else {
            continue;
        };
        let family = moli_css_parse::font_family_name_key(family);
        let family_faces = candidates
            .iter()
            .filter(|face| family == face.descriptor.family_name_key())
            .collect::<Vec<_>>();
        let Some(best) = family_faces
            .iter()
            .min_by(|a, b| a.selection.compare(b.selection, requested))
        else {
            continue;
        };
        let start = matching.len();
        for face in &family_faces {
            // Select capabilities from the entire family first. Filtering by
            // text or load state earlier could choose an unrelated fallback
            // weight/style instead of the CSS-matched segmented face.
            if face.selection.compare(best.selection, requested).is_eq()
                && text.iter().any(|&character| {
                    face.descriptor.unicode_ranges().is_empty()
                        || face
                            .descriptor
                            .unicode_ranges()
                            .iter()
                            .any(|range| range.contains(character))
                })
            {
                matching.push(select(face));
            }
        }
        if matches!(order, MatchOrder::Canvas) {
            matching[start..].reverse();
        }
    }
    Some(matching)
}

pub(super) fn make_rejected_dom_exception_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    message: &str,
) -> v8::Local<'s, v8::Promise> {
    let resolver = v8::PromiseResolver::new(scope).expect("resolver");
    let exception = crate::context_bootstrap::new_dom_exception_value(scope, message, name);
    let _ = moli_v8_util::js::pending::reject(scope, resolver, exception);
    resolver.get_promise(scope)
}
