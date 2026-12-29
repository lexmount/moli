//! Precompute the lookup tables used to read text from PDF fonts.
//! The original CMap data is distributed under licenses/Adobe-CMap.txt.
use std::{env, fmt::Write, fs, path::PathBuf};

use brotlic::{CompressionMode, Quality, WindowSize};
use hayro_cmap::{BfString, CMap, CidFamily, load_embedded};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("standard_widths.rs"), standard_widths()).unwrap();
    for ordering in ["CNS1", "GB1", "Japan1", "Korea1"] {
        let family = CidFamily::from_registry_ordering(b"Adobe", ordering.as_bytes());
        let name = family.ucs2_cmap().unwrap();
        let map = CMap::parse(load_embedded(name).unwrap(), load_embedded).unwrap();
        let bytes = encode(&map);
        let quality = Quality::best();
        let mut data = vec![0; brotlic::compress_bound(bytes.len(), quality).unwrap()];
        let len = brotlic::compress(
            &bytes,
            &mut data,
            quality,
            WindowSize::default(),
            CompressionMode::Generic,
        )
        .unwrap();
        fs::write(out.join(format!("{ordering}.br")), &data[..len]).unwrap();
    }
}

// Store the CID offsets followed by UTF-16 code units. Equal adjacent offsets
// represent a hole. The first offset is also the length of the offset table.
fn encode(map: &CMap) -> Vec<u8> {
    let mut offsets = Vec::new();
    let mut units = Vec::new();
    for cid in 0..=u16::MAX {
        let Some(value) = map.lookup_bf_string(cid.into()) else {
            continue;
        };
        offsets.resize(usize::from(cid) + 1, units.len());
        match value {
            BfString::Char(c) => units.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            BfString::String(s) => units.extend(s.encode_utf16()),
        }
    }
    offsets.push(units.len());
    let start = offsets.len();
    // Adjacent CIDs frequently map to consecutive characters.
    let mut previous = 0;
    offsets
        .into_iter()
        .map(|offset| u16::try_from(start + offset).expect("Adobe CMap exceeds 16-bit offsets"))
        .chain(units)
        .flat_map(|word| {
            let delta = word.wrapping_sub(previous);
            previous = word;
            delta.to_le_bytes()
        })
        .collect()
}

// Join the Adobe glyph names with the Core 14 metrics once. The AFMs use
// named glyphs only, so a synthesized uniXXXX/uXXXXX name never has a width.
fn standard_widths() -> String {
    use livre_font_data::StandardFont;

    // At runtime the font discriminant indexes a row of metrics.
    for (index, font) in StandardFont::ALL.into_iter().enumerate() {
        assert_eq!(font as usize, index);
    }
    let mut table = String::from("&[");
    let mut glyphs = glyph_names::GLYPH_NAME_PAIRS.to_vec();
    glyphs.sort_unstable_by_key(|&(c, _)| c);
    for (c, name) in glyphs {
        let widths = StandardFont::ALL.map(|font| font.width(name));
        if widths.iter().any(Option::is_some) {
            // Zero denotes an absent metric in this table.
            let widths = widths.map(|w| {
                assert_ne!(w, Some(0));
                w.unwrap_or(0)
            });
            writeln!(table, "({c:?}, {widths:?}),").unwrap();
        }
    }
    table.push(']');
    table
}
