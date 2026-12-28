use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use anyhow::{Result, ensure};
use lopdf::{Dictionary, Document, Object, ObjectId, decode_text_string};

use super::{Mark, Span, layout};
use crate::{Id, MAX_DEPTH, MAX_NODES, Tree, tree::ROOT};

pub(super) fn build(
    doc: &Document,
    tree: &mut Tree,
    spans: &[Span],
    ranges: &[Range<usize>],
    pages: &[ObjectId],
) -> Result<()> {
    let root = doc
        .catalog()?
        .get_deref(b"StructTreeRoot", doc)
        .and_then(Object::as_dict)
        .ok();
    let mut before = vec![None; spans.len()];
    if let Some(root) = root
        && let Ok(kids) = root.get(b"K")
    {
        let mut index = HashMap::<Mark, Vec<usize>>::new();
        for (i, run) in spans.iter().enumerate() {
            if let Some(mark) = run.mark {
                index.entry(mark).or_default().push(i);
            }
        }
        let mut visitor = Visitor {
            doc,
            tree,
            spans,
            index,
            before: &mut before,
            roles: root
                .get_deref(b"RoleMap", doc)
                .and_then(Object::as_dict)
                .ok(),
            seen: HashSet::new(),
            remaining: MAX_NODES,
            last: None,
            prefix: None,
        };
        let page = if pages.len() == 1 {
            Some(pages[0])
        } else {
            None
        };
        visitor.walk(
            kids,
            Context {
                page,
                parent: ROOT,
                block: ROOT,
                suppress: false,
            },
            0,
        )?;
    }
    // An incomplete tree must not discard unassociated runs. Recover each
    // gap before its next tagged block, and keep wholly untagged pages intact.
    let mut start = 0;
    let mut page = 0;
    for (i, target) in before
        .into_iter()
        .enumerate()
        .chain([(spans.len(), Some(ROOT))])
    {
        let Some(parent) = target else { continue };
        while start < i {
            while ranges[page].end <= start {
                page += 1;
            }
            let end = i.min(ranges[page].end);
            layout::emit(tree, parent, &spans[start..end])?;
            start = end;
        }
        start = i + 1;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Context {
    page: Option<ObjectId>,
    parent: Id,
    block: Id,
    suppress: bool,
}

struct Visitor<'a> {
    doc: &'a Document,
    tree: &'a mut Tree,
    spans: &'a [Span],
    index: HashMap<Mark, Vec<usize>>,
    before: &'a mut [Option<Id>],
    roles: Option<&'a Dictionary>,
    seen: HashSet<ObjectId>,
    remaining: usize,
    last: Option<(Id, usize)>,
    prefix: Option<Id>,
}

impl Visitor<'_> {
    fn walk(&mut self, obj: &Object, mut ctx: Context, depth: usize) -> Result<()> {
        ensure!(
            depth < MAX_DEPTH && self.remaining > 0,
            "PDF structure exceeds traversal limit"
        );
        self.remaining -= 1;
        // Follow children only, never /P (the parent), /Pg or /ParentTree.
        if let Object::Reference(id) = obj
            && !self.seen.insert(*id)
        {
            return Ok(());
        }
        let Ok((_, obj)) = self.doc.dereference(obj) else {
            return Ok(());
        };
        let dict = match obj {
            Object::Array(kids) => {
                for kid in kids {
                    self.walk(kid, ctx, depth + 1)?;
                }
                return Ok(());
            }
            Object::Integer(id) => return self.content(ctx, None, *id),
            Object::Dictionary(dict) => dict,
            _ => return Ok(()),
        };
        if let Ok(page) = dict.get(b"Pg").and_then(Object::as_reference) {
            ctx.page = Some(page);
        }
        if let Ok(id) = dict.get(b"MCID").and_then(Object::as_i64) {
            let stream = dict.get(b"Stm").and_then(Object::as_reference).ok();
            return self.content(ctx, stream, id);
        }
        let role = dict.get(b"S").and_then(Object::as_name).unwrap_or_default();
        let role = self
            .roles
            .and_then(|map| map.get(role).ok()?.as_name().ok())
            .unwrap_or(role);
        let kids = dict.get(b"K").ok();
        let mut opened = false;
        if !ctx.suppress {
            let tag = match role {
                b"H" | b"H1" => Some("h1"),
                b"H2" => Some("h2"),
                b"H3" => Some("h3"),
                b"H4" => Some("h4"),
                b"H5" => Some("h5"),
                b"H6" => Some("h6"),
                b"P" => Some("p"),
                b"BlockQuote" => Some("blockquote"),
                b"Code" => Some("code"),
                b"Strong" => Some("strong"),
                b"Em" => Some("em"),
                b"L" => Some(if ordered(self.doc, dict) { "ol" } else { "ul" }),
                b"LI" => Some("li"),
                b"Table" => Some("table"),
                b"TR" => Some("tr"),
                b"THead" => Some("thead"),
                b"TBody" => Some("tbody"),
                b"TFoot" => Some("tfoot"),
                b"TH" => Some("th"),
                b"TD" => Some("td"),
                _ => None,
            };
            if let Some(tag) = tag {
                // Leading gaps belong before the outer block. Once its first
                // span is claimed, later gaps stay inside the current item/cell.
                let block = !matches!(tag, "strong" | "em" | "code");
                if block
                    && self.prefix.is_none()
                    && !matches!(tag, "li" | "tr" | "td" | "th" | "tbody" | "thead" | "tfoot")
                {
                    self.prefix = Some(self.tree.fragment(ctx.parent)?);
                    opened = true;
                }
                ctx.parent = self.tree.element(ctx.parent, tag)?;
                if block {
                    ctx.block = ctx.parent;
                }
                if matches!(tag, "td" | "th") {
                    for (key, attr) in [(b"RowSpan", "rowspan"), (b"ColSpan", "colspan")] {
                        if let Some(n) =
                            attribute(self.doc, dict, key).and_then(|v| v.as_i64().ok())
                            && n > 1
                        {
                            self.tree.attr(ctx.parent, attr, n.to_string())?;
                        }
                    }
                }
            }
            if role == b"Link"
                && let Some(href) = link(self.doc, dict)
            {
                ctx.parent = self.tree.link(ctx.parent, &href)?;
            }
            if matches!(role, b"Artifact" | b"Lbl") {
                ctx.suppress = true;
            } else if let Ok(text) = dict
                .get_deref(b"ActualText", self.doc)
                .and_then(decode_text_string)
            {
                self.tree.text(ctx.parent, &text)?;
                ctx.suppress = true;
            } else if role == b"Figure"
                && let Ok(alt) = dict
                    .get_deref(b"Alt", self.doc)
                    .and_then(decode_text_string)
            {
                let label = self.tree.element(ctx.parent, "p")?;
                self.tree.text(label, &alt)?;
            }
        }
        if let Some(kids) = kids {
            self.walk(kids, ctx, depth + 1)?;
        }
        if opened {
            self.prefix = None;
        }
        Ok(())
    }

    fn content(&mut self, ctx: Context, stream: Option<ObjectId>, id: i64) -> Result<()> {
        let Some(page) = ctx.page else { return Ok(()) };
        let key = Mark {
            page,
            stream: stream.unwrap_or(page),
            id,
        };
        // Removing a claim makes repeated references idempotent.
        for i in self.index.remove(&key).into_iter().flatten() {
            self.before[i] = Some(match self.prefix.take() {
                Some(slot) => slot,
                None if i > 0 && self.before[i - 1].is_none() => self.tree.fragment(ctx.parent)?,
                None => ctx.parent,
            });
            if ctx.suppress {
                continue;
            }
            let run = &self.spans[i];
            if let Some((last, j)) = self.last
                && last == ctx.block
                && layout::space(&self.spans[j], run)
            {
                self.tree.text(ctx.parent, " ")?;
            }
            self.tree.text(ctx.parent, &run.text)?;
            self.last = Some((ctx.block, i));
        }
        Ok(())
    }
}

fn objects(value: &Object) -> &[Object] {
    match value {
        Object::Array(array) => array,
        obj => std::slice::from_ref(obj),
    }
}

// /A can be a dictionary or an array of dictionaries interleaved with
// revision numbers. A cell often has both /Layout and /Table attributes.
fn attribute<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    let attrs = dict.get_deref(b"A", doc).ok()?;
    objects(attrs).iter().find_map(|value| {
        doc.dereference(value)
            .ok()?
            .1
            .as_dict()
            .ok()?
            .get_deref(key, doc)
            .ok()
    })
}

fn ordered(doc: &Document, dict: &Dictionary) -> bool {
    attribute(doc, dict, b"ListNumbering")
        .and_then(|v| v.as_name().ok())
        .is_some_and(|s| {
            matches!(
                s,
                b"Decimal" | b"LowerRoman" | b"UpperRoman" | b"UpperAlpha" | b"LowerAlpha"
            )
        })
}

fn link(doc: &Document, dict: &Dictionary) -> Option<String> {
    let target = |d: &Dictionary| {
        d.get_deref(b"A", doc)
            .ok()?
            .as_dict()
            .ok()?
            .get_deref(b"URI", doc)
            .ok()
            .and_then(|url| decode_text_string(url).ok())
    };
    if let Some(url) = target(dict) {
        return Some(url);
    }
    let kids = dict.get_deref(b"K", doc).ok()?;
    objects(kids).iter().find_map(|child| {
        let obj = doc
            .dereference(child)
            .ok()?
            .1
            .as_dict()
            .ok()?
            .get_deref(b"Obj", doc)
            .ok()?;
        target(obj.as_dict().ok()?)
    })
}
