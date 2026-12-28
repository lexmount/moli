//! A text-only visitor over decoded PDF operators. Keep positions and marked
//! content until the reader has chosen the logical or visual reading order.
use std::{collections::HashMap, rc::Rc};

use anyhow::{Result, ensure};
use kurbo::{Affine, Rect};
use lopdf::{Dictionary, Document, Object, ObjectId, content::Content, decode_text_string};

use super::{
    Mark, Span,
    encoding::Collections,
    font::{Font, Spacing},
};
use crate::{MAX_DEPTH, MAX_FILE, MAX_NODES, MAX_STREAM, MAX_TEXT};

#[derive(Clone, Default)]
struct State<'a> {
    transform: Affine,
    font: Option<Rc<Font<'a>>>,
    size: f64,
    leading: f64,
    spacing: Spacing,
}

#[derive(Default, Clone, Copy)]
struct MarkedContent {
    mark: Option<Mark>,
    suppress: bool,
}

struct Replacement {
    start: usize,
    clipped: usize,
    text: String,
    mark: Option<Mark>,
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

    fn font(
        self,
        doc: &'a Document,
        name: &[u8],
        maps: &mut Collections,
    ) -> Result<Option<Rc<Font<'a>>>> {
        let Some(obj) = self.resource(doc, b"Font", name) else {
            return Ok(None);
        };
        let font = doc.dereference(obj)?.1.as_dict()?;
        Ok(Some(Rc::new(Font::read(doc, font, maps)?)))
    }
}

struct Form {
    id: ObjectId,
    // Compare in the form's own coordinate system, including for rotated or nested forms.
    clip: Option<(Affine, Rect)>,
}

impl Form {
    fn new(id: ObjectId, transform: Affine, bbox: Option<&[Object]>) -> Result<Self> {
        let clip = match bbox {
            Some([x0, y0, x1, y1]) => {
                let bounds = Rect::new(
                    x0.as_float()?.into(),
                    y0.as_float()?.into(),
                    x1.as_float()?.into(),
                    y1.as_float()?.into(),
                )
                .abs();
                Some((transform.inverse(), bounds))
            }
            _ => None,
        };
        Ok(Self { id, clip })
    }

    fn visible(&self, transform: Affine, run: Rect) -> bool {
        self.clip.is_none_or(|(inverse, bounds)| {
            bounds.width() > 0.
                && bounds.height() > 0.
                && bounds.overlaps((inverse * transform).transform_rect_bbox(run))
        })
    }
}

pub(super) struct Reader<'a> {
    doc: &'a Document,
    pub spans: Vec<Span>,
    text_bytes: usize,
    clipped: usize,
    form_bytes: usize,
    forms: Vec<Form>,
    collections: Collections,
}

impl<'a> Reader<'a> {
    pub fn new(doc: &'a Document) -> Self {
        Self {
            doc,
            spans: Vec::new(),
            text_bytes: 0,
            clipped: 0,
            form_bytes: 0,
            forms: Vec::new(),
            collections: Collections::new(),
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
                        state.font = scope.font(self.doc, name, &mut self.collections)?;
                        if let Some(font) = &state.font {
                            fonts.insert(name.clone(), Rc::clone(font));
                        }
                    }
                }
                "Tc" => state.spacing.character = number(0).unwrap_or(0.),
                "Tw" => state.spacing.word = number(0).unwrap_or(0.),
                "Tz" => state.spacing.scale = number(0).unwrap_or(100.) / 100.,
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
                    if op.operator == "\"" {
                        state.spacing.word = number(0).unwrap_or(0.);
                        state.spacing.character = number(1).unwrap_or(0.);
                    }
                    if let (Some(font), Some(arg)) = (&state.font, args.last()) {
                        let (text, width) = font.decode(arg, state.size, state.spacing)?;
                        if !marked.suppress && !text.is_empty() {
                            let transform =
                                state.transform * line * Affine::translate((advance, 0.));
                            self.count(text.len())?;
                            self.show(text, marked.mark, transform, state.size, width)?;
                        }
                        advance += width;
                    }
                }
                "BDC" | "BMC" => {
                    ensure!(markers.len() < MAX_DEPTH, "PDF marked content too deep");
                    let previous = marked;
                    let replacement = self.begin_marked(scope, args, &mut marked)?;
                    markers.push((previous, replacement));
                }
                "EMC" => {
                    if let Some((previous, replacement)) = markers.pop() {
                        marked = previous;
                        if let Some(replacement) = replacement {
                            let transform =
                                state.transform * line * Affine::translate((advance, 0.));
                            self.replace(replacement, transform, state.size)?;
                        }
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

    fn begin_marked(
        &mut self,
        scope: Scope<'a>,
        args: &[Object],
        marked: &mut MarkedContent,
    ) -> Result<Option<Replacement>> {
        marked.suppress |= matches!(args.first(),Some(Object::Name(n)) if n==b"Artifact");
        if marked.suppress {
            return Ok(None);
        }
        let props = match args.get(1) {
            Some(Object::Name(name)) => scope.resource(self.doc, b"Properties", name),
            arg => arg,
        };
        let Some(dict) = props.and_then(|obj| self.doc.dereference(obj).ok()?.1.as_dict().ok())
        else {
            return Ok(None);
        };
        if let Ok(id) = dict.get(b"MCID").and_then(Object::as_i64) {
            marked.mark = Some(Mark {
                page: scope.page,
                stream: scope.stream,
                id,
            });
        }
        let Ok(text) = dict
            .get_deref(b"ActualText", self.doc)
            .and_then(decode_text_string)
        else {
            return Ok(None);
        };
        self.count(text.len())?;
        Ok(Some(Replacement {
            start: self.spans.len(),
            clipped: self.clipped,
            text,
            mark: marked.mark,
        }))
    }

    // BDC can precede BT, Tf and all positioning. At EMC the first glyph
    // supplies the start and the last supplies the final text cursor.
    fn replace(
        &mut self,
        Replacement {
            start,
            clipped,
            text,
            mark,
        }: Replacement,
        transform: Affine,
        size: f64,
    ) -> Result<()> {
        let runs = &mut self.spans[start..];
        if let Some(last) = runs.last() {
            runs[0].end = last.end;
            runs[0].text = text;
            runs[0].mark = mark;
            let keep = usize::from(!runs[0].text.is_empty());
            self.spans.truncate(start + keep);
        } else if !text.is_empty() && self.clipped == clipped {
            // ActualText may describe geometry alone, but must not reintroduce
            // a run that was entirely clipped by a nested form.
            self.show(text, mark, transform, size, 0.)?;
        }
        Ok(())
    }

    fn count(&mut self, bytes: usize) -> Result<()> {
        self.text_bytes += bytes;
        ensure!(
            self.text_bytes <= MAX_TEXT,
            "PDF text exceeds the output limit"
        );
        Ok(())
    }

    fn show(
        &mut self,
        text: String,
        mark: Option<Mark>,
        transform: Affine,
        font_size: f64,
        width: f64,
    ) -> Result<()> {
        // Reject only runs wholly outside a form. A partially clipped word
        // can start before the left edge and still be readable.
        let em = font_size.abs();
        let run = Rect::new(0., -0.25 * em, width, em).abs();
        if self.forms.iter().any(|form| !form.visible(transform, run)) {
            self.clipped += 1;
            return Ok(());
        }
        ensure!(self.spans.len() < MAX_NODES, "PDF exceeds the span limit");
        let [a, b, c, d, x, y] = transform.as_coeffs();
        let size = (font_size.abs() * c.hypot(d)).max(1.);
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
        Ok(())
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
            self.forms.len() < 24 && !self.forms.iter().any(|form| form.id == *id),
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
        let bbox = stream
            .dict
            .get_deref(b"BBox", self.doc)
            .and_then(Object::as_array)
            .ok()
            .map(Vec::as_slice);
        self.forms.push(Form::new(*id, state.transform, bbox)?);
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

fn matrix(args: &[Object]) -> Result<Affine> {
    let mut values = [0.; 6];
    ensure!(args.len() == 6, "invalid PDF transform");
    for (v, arg) in values.iter_mut().zip(args) {
        *v = f64::from(arg.as_float()?);
    }
    Ok(Affine::new(values))
}
