//! Select text mappings independently of the metrics used to move the cursor.
use std::{collections::HashMap, rc::Rc};

use anyhow::{Result, ensure};
use hayro_cmap::{BfString, CMap, CidFamily, load_embedded};
use hayro_postscript::{Number, Scanner, Token};
use lopdf::{Dictionary, Document, Encoding, Object};

use crate::{MAX_STREAM, MAX_TEXT};

// Identity fonts in different page resources can share a large character
// collection. Parse at most one predefined table per collection per document.
pub(super) type Collections = HashMap<CidFamily, Rc<CMap>>;

pub(super) enum Decoder<'a> {
    Pdf(Encoding<'a>),
    Identity(Rc<CMap>),
    Simple(Encoding<'a>, Box<CMap>),
    Type1(Encoding<'a>, Box<[Option<&'static str>]>),
}

impl<'a> Decoder<'a> {
    pub fn read(
        doc: &'a Document,
        font: &'a Dictionary,
        cid: Option<&Dictionary>,
        maps: &mut Collections,
    ) -> Result<Self> {
        let base = font.get_font_encoding_with_limit(doc, MAX_STREAM)?;
        if matches!(base, Encoding::UnicodeMapEncoding(_)) {
            return Ok(Self::Pdf(base));
        }
        if let Some(map) = cid.and_then(|cid| collection(doc, cid, maps)) {
            return Ok(Self::Identity(map));
        }
        let kind = font.get(b"Subtype").and_then(Object::as_name).ok();
        // For simple fonts lopdf prefers Encoding. ToUnicode describes text,
        // so use it first and fall back per unmapped character.
        if kind != Some(b"Type0")
            && let Ok(stream) = font
                .get_deref(b"ToUnicode", doc)
                .and_then(Object::as_stream)
        {
            let bytes = stream.get_plain_content_with_limit(MAX_STREAM)?;
            if let Some(map) = CMap::parse(&bytes, |_| None) {
                return Ok(Self::Simple(base, Box::new(map)));
            }
        }
        if kind == Some(b"Type1")
            && !font.has(b"Encoding")
            && let Ok(stream) = font
                .get_deref(b"FontDescriptor", doc)
                .and_then(Object::as_dict)
                .and_then(|d| d.get_deref(b"FontFile", doc))
                .and_then(Object::as_stream)
        {
            let bytes = stream.get_plain_content_with_limit(MAX_STREAM)?;
            let len = stream
                .dict
                .get(b"Length1")
                .and_then(Object::as_i64)
                .ok()
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(bytes.len());
            if let Some(slots) = type1_encoding(&bytes[..len.min(bytes.len())]) {
                return Ok(Self::Type1(base, slots));
            }
        }
        Ok(Self::Pdf(base))
    }

    pub fn write_to_string(&self, bytes: &[u8], text: &mut String) -> Result<()> {
        match self {
            Self::Pdf(base) => base.write_to_string(bytes, text)?,
            Self::Identity(map) => {
                let (codes, tail) = bytes.as_chunks::<2>();
                for code in codes {
                    if !append(map, u16::from_be_bytes(*code).into(), text) {
                        text.push(char::REPLACEMENT_CHARACTER);
                    }
                }
                if !tail.is_empty() {
                    text.push(char::REPLACEMENT_CHARACTER);
                }
            }
            Self::Simple(base, map) => {
                for &code in bytes {
                    if !append(map, code.into(), text) {
                        base.write_to_string(&[code], text)?;
                    }
                    ensure!(text.len() <= MAX_TEXT, "PDF text exceeds the output limit");
                }
            }
            Self::Type1(base, slots) => {
                for &code in bytes {
                    if let Some(s) = slots[usize::from(code)] {
                        text.push_str(s);
                    } else {
                        base.write_to_string(&[code], text)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn append(map: &CMap, code: u32, text: &mut String) -> bool {
    match map.lookup_bf_string(code) {
        Some(BfString::Char(c)) => text.push(c),
        Some(BfString::String(s)) => text.push_str(&s),
        None => return false,
    }
    true
}

fn collection(doc: &Document, cid: &Dictionary, maps: &mut Collections) -> Option<Rc<CMap>> {
    let info = cid.get_deref(b"CIDSystemInfo", doc).ok()?.as_dict().ok()?;
    let get = |key| info.get_deref(key, doc).ok()?.as_str().ok();
    let family = CidFamily::from_registry_ordering(get(b"Registry")?, get(b"Ordering")?);
    let name = family.ucs2_cmap()?;
    if let Some(map) = maps.get(&family) {
        return Some(Rc::clone(map));
    }
    let map = Rc::new(CMap::parse(load_embedded(name)?, load_embedded)?);
    maps.insert(family, Rc::clone(&map));
    Some(map)
}

// The cleartext portion of a Type 1 program often builds its Encoding with
// "dup code /glyph put". Only read literal assignments, never execute the program.
fn type1_encoding(bytes: &[u8]) -> Option<Box<[Option<&'static str>]>> {
    let mut scanner = Scanner::new(bytes);
    let mut slots = vec![None; 256];
    let mut encoding = false;
    while let Ok(token) = scanner.parse_token() {
        let Token::Name(name) = token else { continue };
        match name.as_bytes() {
            b"Encoding" if name.is_literal() => encoding = true,
            b"eexec" => break,
            b"def" if encoding => break,
            b"dup" if encoding && !name.is_literal() => {
                if let Some((code, text)) = assignment(&mut scanner) {
                    slots[usize::from(code)] = Some(text);
                }
            }
            _ => {}
        }
    }
    slots
        .iter()
        .any(Option::is_some)
        .then(|| slots.into_boxed_slice())
}

fn assignment(scanner: &mut Scanner<'_>) -> Option<(u8, &'static str)> {
    let Number::Integer(code) = scanner.parse_number().ok()? else {
        return None;
    };
    let name = scanner.parse_name().ok()?;
    let op = scanner.parse_name().ok()?;
    if !name.is_literal() || op.is_literal() || op.as_bytes() != b"put" {
        return None;
    }
    // Return searchable letters while the original byte still advances once.
    let text = match livre_font_data::glyph_list::text(name.as_str()?)? {
        "ﬀ" => "ff",
        "ﬁ" => "fi",
        "ﬂ" => "fl",
        "ﬃ" => "ffi",
        "ﬄ" => "ffl",
        other => other,
    };
    Some((u8::try_from(code).ok()?, text))
}
