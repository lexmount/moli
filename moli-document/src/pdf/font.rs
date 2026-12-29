//! Text mapping and glyph metrics share the same source codes. Unicode text
//! alone cannot tell us how far a ligature or a CID advanced the PDF cursor.
use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use livre_font_data::StandardFont;
use lopdf::{Dictionary, Document, Object};

use super::encoding::Decoder;
use crate::MAX_TEXT;

pub(super) struct Font<'a> {
    encoding: Decoder<'a>,
    widths: Widths<'a>,
}

enum Widths<'a> {
    Simple {
        first: usize,
        values: &'a [Object],
        missing: f64,
    },
    Identity {
        ranges: BTreeMap<u16, Range<'a>>,
        default: f64,
    },
    Estimated(Option<StandardFont>),
}

enum Range<'a> {
    Sequence(&'a [Object]),
    Constant(u16, f64),
}

#[derive(Clone, Copy)]
pub(super) struct Spacing {
    pub character: f64,
    pub word: f64,
    pub scale: f64,
}

impl Default for Spacing {
    fn default() -> Self {
        Self {
            character: 0.,
            word: 0.,
            scale: 1.,
        }
    }
}

impl<'a> Font<'a> {
    pub fn read(doc: &'a Document, font: &'a Dictionary) -> Result<Self> {
        let identity = font
            .get_deref(b"Encoding", doc)
            .and_then(Object::as_name)
            .is_ok_and(|s| matches!(s, b"Identity-H" | b"Identity-V"));
        let cid = if identity {
            font.get_deref(b"DescendantFonts", doc)
                .and_then(Object::as_array)
                .ok()
                .and_then(|a| a.first())
                .and_then(|f| doc.dereference(f).ok()?.1.as_dict().ok())
        } else {
            None
        };
        Ok(Self {
            encoding: Decoder::read(doc, font, cid)?,
            widths: Widths::read(doc, font, cid),
        })
    }

    // Return the actual displacement separately from synthesized whitespace.
    pub fn decode(&self, arg: &Object, size: f64, spacing: Spacing) -> Result<(String, f64)> {
        let parts = match arg {
            Object::Array(parts) => parts.as_slice(),
            _ => std::slice::from_ref(arg),
        };
        let mut text = String::new();
        let mut advance = 0.;
        for part in parts {
            if let Object::String(bytes, _) = part {
                let start = text.len();
                self.encoding.write_to_string(bytes, &mut text)?;
                advance += self.widths.advance(bytes, &text[start..], size, spacing);
            } else if let Ok(adjustment) = part.as_float() {
                advance -= f64::from(adjustment) * size / 1000.;
                if adjustment < -100. {
                    text.push(' ');
                }
            }
            ensure!(text.len() <= MAX_TEXT, "PDF text exceeds the output limit");
        }
        Ok((text, advance * spacing.scale))
    }
}

fn number(obj: &Object) -> Option<f64> {
    obj.as_float().ok().map(f64::from)
}

impl<'a> Widths<'a> {
    fn read(doc: &'a Document, font: &'a Dictionary, cid: Option<&'a Dictionary>) -> Self {
        let dict = |key| font.get_deref(key, doc).ok();
        if let Some(cid) = cid {
            let default = cid
                .get_deref(b"DW", doc)
                .ok()
                .and_then(number)
                .unwrap_or(1000.);
            let mut ranges = BTreeMap::new();
            if let Ok(values) = cid.get_deref(b"W", doc).and_then(Object::as_array) {
                // /W allows both first [w ...] and first last w. Keep ranges
                // compact even if a single width covers the entire codespace.
                let mut it = values.iter();
                let code = |v: &Object| u16::try_from(v.as_i64().ok()?).ok();
                while let (Some(first), Some(value)) = (it.next().and_then(code), it.next()) {
                    let Ok((_, value)) = doc.dereference(value) else {
                        break;
                    };
                    let range = if let Object::Array(seq) = value {
                        Range::Sequence(seq)
                    } else if let (Some(last), Some(width)) =
                        (code(value), it.next().and_then(number))
                    {
                        Range::Constant(last, width)
                    } else {
                        break;
                    };
                    ranges.insert(first, range);
                }
            }
            return Self::Identity { ranges, default };
        }
        let missing = dict(b"FontDescriptor")
            .and_then(|v| v.as_dict().ok())
            .and_then(|d| d.get_deref(b"MissingWidth", doc).ok())
            .and_then(number);
        if let Some(values) = dict(b"Widths").and_then(|v| v.as_array().ok()) {
            let first = dict(b"FirstChar")
                .and_then(|v| v.as_i64().ok())
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0);
            return Self::Simple {
                first,
                values,
                missing: missing.unwrap_or(500.),
            };
        }
        // The standard PDF fonts can omit /Widths. A fixed half-em estimate
        // can put the next glyph past a later, explicitly positioned one.
        let standard = dict(b"BaseFont")
            .and_then(|obj| obj.as_name().ok())
            .and_then(|name| std::str::from_utf8(name).ok())
            .and_then(StandardFont::from_base_font);
        Self::Estimated(standard)
    }

    fn advance(&self, bytes: &[u8], text: &str, size: f64, spacing: Spacing) -> f64 {
        let width = |units: f64| units * size / 1000. + spacing.character;
        match self {
            Self::Simple {
                first,
                values,
                missing,
            } => bytes
                .iter()
                .map(|&code| {
                    let metric = usize::from(code)
                        .checked_sub(*first)
                        .and_then(|i| values.get(i))
                        .and_then(number);
                    width(metric.unwrap_or(*missing)) + if code == b' ' { spacing.word } else { 0. }
                })
                .sum(),
            Self::Identity { ranges, default } => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    let code = u16::from_be_bytes(*pair);
                    let metric = ranges
                        .range(..=code)
                        .next_back()
                        .and_then(|(&first, range)| match range {
                            Range::Sequence(values) => {
                                values.get(usize::from(code - first)).and_then(number)
                            }
                            Range::Constant(last, value) => (code <= *last).then_some(*value),
                        });
                    width(metric.unwrap_or(*default))
                })
                .sum(),
            Self::Estimated(standard) => text
                .chars()
                .map(|c| {
                    let metric = standard
                        .and_then(|font| standard_width(font, c))
                        .map(f64::from)
                        .unwrap_or(if c.is_ascii() { 500. } else { 1000. });
                    width(metric) + if c == ' ' { spacing.word } else { 0. }
                })
                .sum(),
        }
    }
}

fn standard_width(font: StandardFont, c: char) -> Option<u16> {
    static WIDTHS: &[(char, [u16; StandardFont::ALL.len()])] =
        include!(concat!(env!("OUT_DIR"), "/standard_widths.rs"));
    let i = WIDTHS
        .binary_search_by_key(&c, |&(character, _)| character)
        .ok()?;
    let width = WIDTHS[i].1[font as usize];
    (width != 0).then_some(width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    #[test]
    fn standard_widths_match_glyph_name_lookup() {
        for font in StandardFont::ALL {
            let chars = glyph_names::GLYPH_NAME_PAIRS.iter().map(|&(c, _)| c);
            for c in chars.chain(['\0', '中', '🦀']) {
                let name = glyph_names::glyph_name(c.into()).unwrap();
                assert_eq!(standard_width(font, c), font.width(&name), "{font:?} {c:?}");
            }
        }
    }

    #[test]
    fn identity_width_arrays_ranges_and_defaults_are_in_cid_space() {
        let mut doc = Document::new();
        let cid = doc.add_object(dictionary! {
            "DW"=>450,
            "W"=>vec![2.into(), vec![510.into(),630.into()].into(),10.into(),20.into(),800.into()]
        });
        let font = dictionary! {"Type"=>"Font","Encoding"=>"Identity-H", "DescendantFonts"=>vec![cid.into()]};
        let widths = Font::read(&doc, &font).unwrap().widths;
        let bytes = [0, 2, 0, 3, 0, 10, 0, 20, 0, 21];
        let distance = widths.advance(&bytes, "five glyphs", 10., Spacing::default());
        assert!((distance - 31.9).abs() < 0.001);
    }

    #[test]
    fn text_state_and_tj_adjust_the_cursor_independently_of_synthetic_spaces() {
        let font = dictionary! {"Type"=>"Font","Subtype"=>"Type1","Encoding"=>"WinAnsiEncoding",
        "FirstChar"=>32,"Widths"=>vec![250.into()],"FontDescriptor"=>dictionary!{"MissingWidth"=>600}};
        let doc = Document::new();
        let reader = Font::read(&doc, &font).unwrap();
        let op = Object::Array(vec![
            Object::string_literal("A B"),
            (-200).into(),
            Object::string_literal("C"),
        ]);
        let (text, advance) = reader
            .decode(
                &op,
                10.,
                Spacing {
                    character: 1.,
                    word: 2.,
                    scale: 0.5,
                },
            )
            .unwrap();
        assert_eq!(text, "A B C");
        assert_eq!(advance, (6. * 3. + 2.5 + 4. + 2. + 2.) * 0.5);
    }
}
