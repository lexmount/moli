//! Precompute only the four Adobe CID-to-Unicode maps used by Identity fonts.
//! The original CMap data is distributed under licenses/Adobe-CMap.txt.
use std::{env, fs, path::PathBuf};

use brotlic::{CompressionMode, Quality, WindowSize};
use hayro_cmap::{BfString, CMap, CidFamily, load_embedded};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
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
