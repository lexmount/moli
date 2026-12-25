use skrifa::Tag;

use super::super::{FontFaceData, validate_web_font_bytes};
use super::*;

const AHEM: &[u8] = include_bytes!("../../../tests/fixtures/moli-ahem.ttf");

/// The letter "A" of Ahem, a box with one contour of four points.
const GLYPH_A: usize = 34;

fn outline_of_a(font: &[u8]) -> usize {
    let font = FontRef::new(font).unwrap();
    let records = font.table_directory().table_records();
    let glyf = records
        .iter()
        .find(|record| record.tag() == Tag::new(b"glyf"))
        .unwrap()
        .offset() as usize;

    let loca = font.loca(None::<bool>).unwrap();
    glyf + loca.get_raw(GLYPH_A).unwrap() as usize
}

fn assert_refused(font: &[u8]) {
    let refused = Err(WebFontRegistrationError::UnsupportedPayload);

    assert_eq!(validate_web_font_bytes(font), refused);
    assert_eq!(FontFaceData::from_bytes(font).map(|_| ()), refused);
}

#[test]
fn every_kind_of_valid_font_is_accepted() {
    let fonts: [&[u8]; 7] = [
        AHEM,
        include_bytes!("../../../tests/fixtures/moli-ahem.woff"),
        include_bytes!("../../../tests/fixtures/moli-ahem.woff2"),
        include_bytes!("../../../tests/fixtures/moli-cjk.ttf"),
        include_bytes!("../../../tests/fixtures/moli-hebrew-emoji.ttf"),
        include_bytes!("../../../tests/fixtures/moli-opsz.ttf"),
        include_bytes!("../../../tests/fixtures/moli-svg-regular.ttf"),
    ];

    for font in fonts {
        assert_eq!(validate_web_font_bytes(font), Ok(()));
    }
}

#[test]
fn font_with_one_malformed_outline_is_refused() {
    let mut font = AHEM.to_vec();
    let outline = outline_of_a(&font);
    // Two contours: the first one ends at point 3, the second one at point 1.
    font[outline..outline + 2].copy_from_slice(&2_i16.to_be_bytes());
    font[outline + 10..outline + 16].copy_from_slice(&[0, 3, 0, 1, 0, 0]);

    assert_refused(&font);
}

#[test]
fn font_with_a_cubic_point_in_a_quadratic_outline_is_refused() {
    let mut font = AHEM.to_vec();
    let first_flag = outline_of_a(&font) + 14;
    font[first_flag] |= SimpleGlyphFlags::CUBIC.bits();

    assert_refused(&font);
}

#[test]
fn outline_check_ends_at_its_memory_bound() {
    let font = FontRef::new(AHEM).unwrap();
    let mut memory_left = MAX_OUTLINE_MEMORY;
    assert!(can_draw_every_glyph(&font, &mut memory_left));

    let mut too_little = MAX_OUTLINE_MEMORY - memory_left - 1;
    assert!(!can_draw_every_glyph(&font, &mut too_little));
}
