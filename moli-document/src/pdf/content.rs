//! A text-only visitor over decoded PDF operators. Keep positions and marked
//! content until the reader has chosen the logical or visual reading order.
use std::{collections::HashMap, rc::Rc};

use anyhow::{Result, ensure};
use kurbo::Affine;
use lopdf::{
    Dictionary, Document, Encoding, Object, ObjectId, content::Content, decode_text_string,
};

use super::{Mark, Span};
use crate::{MAX_DEPTH, MAX_FILE, MAX_NODES, MAX_STREAM, MAX_TEXT};

#[derive(Clone, Default)]
struct State<'a> {
    transform: Affine,
    font: Option<Rc<Encoding<'a>>>,
    size: f64,
    leading: f64,
}

#[derive(Default, Clone, Copy)]
struct MarkedContent {
    mark: Option<Mark>,
    suppress: bool,
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    page: ObjectId,
    stream: ObjectId,
    resources: Option<&'a Dictionary>,
}

impl<'a> Scope<'a> {
    fn resource(self, doc: &'a Document, kind: &[u8], name: &[u8]) -> Option<&'a Object> {
        self.resources?
            .get_deref(kind, doc)
            .ok()?
            .as_dict()
            .ok()?
            .get(name)
            .ok()
    }
    fn font(self, doc: &'a Document, name: &[u8]) -> Result<Option<Rc<Encoding<'a>>>> {
        let Some(obj) = self.resource(doc, b"Font", name) else {
            return Ok(None);
        };
        let font = doc.dereference(obj)?.1.as_dict()?;
        Ok(Some(Rc::new(
            font.get_font_encoding_with_limit(doc, MAX_STREAM)?,
        )))
    }
}

pub(super) struct Reader<'a> {
    doc: &'a Document,
    pub spans: Vec<Span>,
    text_bytes: usize,
    form_bytes: usize,
    forms: Vec<ObjectId>,
}

impl<'a> Reader<'a> {
    pub fn new(doc: &'a Document) -> Self {
        Self {
            doc,
            spans: Vec::new(),
            text_bytes: 0,
            form_bytes: 0,
            forms: Vec::new(),
        }
    }

    pub fn page(&mut self, page: ObjectId) -> Result<()> {
        let resources = self.page_resources(page)?;
        let scope = Scope {
            page,
            stream: page,
            resources,
        };
        let data = self.doc.get_page_content_with_limit(page, MAX_STREAM)?;
        self.visit(scope, &data, State::default(), MarkedContent::default())
    }

    // Resources are inherited as a unit. An ancestor may contain either an
    // inline dictionary or a reference to one.
    fn page_resources(&self, page: ObjectId) -> Result<Option<&'a Dictionary>> {
        let mut node = self.doc.get_dictionary(page)?;
        for _ in 0..MAX_DEPTH {
            if let Ok(resources) = node.get_deref(b"Resources", self.doc) {
                return Ok(Some(resources.as_dict()?));
            }
            let Ok(parent) = node.get_deref(b"Parent", self.doc) else {
                return Ok(None);
            };
            node = parent.as_dict()?;
        }
        anyhow::bail!("PDF page tree exceeds the depth limit")
    }

    fn visit(
        &mut self,
        scope: Scope<'a>,
        data: &[u8],
        mut state: State<'a>,
        mut marked: MarkedContent,
    ) -> Result<()> {
        let mut saved = Vec::new();
        let mut markers = Vec::new();
        let mut fonts = HashMap::<Vec<u8>, _>::new();
        let mut line = Affine::IDENTITY;
        let mut advance = 0.0;
        for op in Content::decode(data)?.operations {
            let args = op.operands.as_slice();
            let number = |i: usize| args.get(i)?.as_float().ok().map(f64::from);
            match op.operator.as_str() {
                "q" => {
                    ensure!(saved.len() < MAX_DEPTH, "PDF graphics state too deep");
                    saved.push(state.clone());
                }
                "Q" => {
                    if let Some(previous) = saved.pop() {
                        state = previous;
                    }
                }
                "cm" => state.transform *= matrix(args)?,
                "BT" => {
                    line = Affine::IDENTITY;
                    advance = 0.0;
                }
                "Tf" => {
                    let [Object::Name(name), size, ..] = args else {
                        continue;
                    };
                    state.size = f64::from(size.as_float()?);
                    if let Some(font) = fonts.get(name) {
                        state.font = Some(Rc::clone(font));
                    } else {
                        state.font = scope.font(self.doc, name)?;
                        if let Some(font) = &state.font {
                            fonts.insert(name.clone(), Rc::clone(font));
                        }
                    }
                }
                "TL" => state.leading = number(0).unwrap_or(0.0),
                "Tm" => {
                    line = matrix(args)?;
                    advance = 0.0;
                }
                "Td" | "TD" => {
                    let (Some(x), Some(y)) = (number(0), number(1)) else {
                        continue;
                    };
                    if op.operator == "TD" {
                        state.leading = -y;
                    }
                    line *= Affine::translate((x, y));
                    advance = 0.0;
                }
                "T*" | "'" | "\"" | "Tj" | "TJ" => {
                    if matches!(op.operator.as_str(), "T*" | "'" | "\"") {
                        line *= Affine::translate((0., -state.leading));
                        advance = 0.0;
                    }
                    if marked.suppress {
                        continue;
                    }
                    if let (Some(font), Some(arg)) = (&state.font, args.last()) {
                        let text = decode_text(font, arg)?;
                        advance += self.show(text, marked.mark, &state, line, advance)?;
                    }
                }
                "BDC" | "BMC" => {
                    ensure!(markers.len() < MAX_DEPTH, "PDF marked content too deep");
                    markers.push(marked);
                    marked.suppress |=
                        matches!(args.first(), Some(Object::Name(n)) if n == b"Artifact");
                    let props = match args.get(1) {
                        Some(Object::Name(name)) => scope.resource(self.doc, b"Properties", name),
                        arg => arg,
                    };
                    if let Some(dict) =
                        props.and_then(|obj| self.doc.dereference(obj).ok()?.1.as_dict().ok())
                    {
                        if let Ok(id) = dict.get(b"MCID").and_then(Object::as_i64) {
                            marked.mark = Some(Mark {
                                page: scope.page,
                                stream: scope.stream,
                                id,
                            });
                        }
                        if !marked.suppress
                            && let Ok(text) = dict
                                .get_deref(b"ActualText", self.doc)
                                .and_then(decode_text_string)
                        {
                            self.show(text, marked.mark, &state, line, advance)?;
                            marked.suppress = true;
                        }
                    }
                }
                "EMC" => {
                    if let Some(previous) = markers.pop() {
                        marked = previous;
                    }
                }
                "Do" if !marked.suppress => {
                    if let Some(Object::Name(name)) = args.first() {
                        self.form(scope, name, state.clone(), marked)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn show(
        &mut self,
        text: String,
        mark: Option<Mark>,
        state: &State<'_>,
        line: Affine,
        advance: f64,
    ) -> Result<f64> {
        if text.is_empty() {
            return Ok(0.);
        }
        self.text_bytes += text.len();
        ensure!(
            self.text_bytes <= MAX_TEXT && self.spans.len() < MAX_NODES,
            "PDF text exceeds the output limit"
        );
        let transform = state.transform * line * Affine::translate((advance, 0.));
        let [a, b, c, d, x, y] = transform.as_coeffs();
        let size = (state.size.abs() * c.hypot(d)).max(1.);
        let width = text
            .chars()
            .map(|ch| if ch.is_ascii() { 0.5 } else { 1.0 })
            .sum::<f64>()
            * state.size.abs();
        let end = x + a * width;
        let horizontal =
            a > 0. && b.abs() < 0.01 * a && [x, y, end, size].iter().all(|n| n.is_finite());
        self.spans.push(Span {
            text,
            mark,
            x,
            y,
            size,
            end,
            horizontal,
        });
        Ok(width)
    }

    fn form(
        &mut self,
        scope: Scope<'a>,
        name: &[u8],
        mut state: State<'a>,
        marked: MarkedContent,
    ) -> Result<()> {
        let Some(Object::Reference(id)) = scope.resource(self.doc, b"XObject", name) else {
            return Ok(());
        };
        let stream = self.doc.get_object(*id)?.as_stream()?;
        if !stream
            .dict
            .get(b"Subtype")
            .and_then(Object::as_name)
            .is_ok_and(|ty| ty == b"Form")
        {
            return Ok(());
        }
        ensure!(
            self.forms.len() < 24 && !self.forms.contains(id),
            "invalid PDF form nesting"
        );
        let resources = stream
            .dict
            .get_deref(b"Resources", self.doc)
            .and_then(Object::as_dict)
            .ok()
            .or(scope.resources);
        if let Ok(values) = stream
            .dict
            .get_deref(b"Matrix", self.doc)
            .and_then(Object::as_array)
        {
            state.transform *= matrix(values)?;
        }
        let bytes =
            stream.get_plain_content_with_limit(MAX_STREAM.min(MAX_FILE - self.form_bytes))?;
        self.form_bytes += bytes.len();
        self.forms.push(*id);
        self.visit(
            Scope {
                stream: *id,
                resources,
                ..scope
            },
            &bytes,
            state,
            marked,
        )?;
        self.forms.pop();
        Ok(())
    }
}

fn decode_text(font: &Encoding<'_>, arg: &Object) -> Result<String> {
    let mut text = String::new();
    match arg {
        Object::String(bytes, _) => font.write_to_string(bytes, &mut text)?,
        Object::Array(parts) => {
            for part in parts {
                if let Object::String(bytes, _) = part {
                    font.write_to_string(bytes, &mut text)?;
                } else if part.as_float().is_ok_and(|n| n < -100.) {
                    // TJ subtracts the adjustment in thousandths of an em.
                    text.push(' ');
                }
                ensure!(text.len() <= MAX_TEXT, "PDF text exceeds the output limit");
            }
        }
        _ => {}
    }
    Ok(text)
}

fn matrix(args: &[Object]) -> Result<Affine> {
    let mut values = [0.; 6];
    ensure!(args.len() == 6, "invalid PDF transform");
    for (v, arg) in values.iter_mut().zip(args) {
        *v = f64::from(arg.as_float()?);
    }
    Ok(Affine::new(values))
}
