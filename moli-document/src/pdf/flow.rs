//! Combine logical reading order with page-local gaps before projecting to DOM.
//! A position refers to a boundary between events, never to a mutable DOM node.
use std::ops::Range;

use anyhow::{Result, ensure};

use super::{Span, layout};
use crate::{Id, MAX_TEXT, Tree, tree::ROOT};

#[derive(Clone, Copy)]
struct Position {
    at: usize,
    group: Option<usize>,
}

pub(super) enum Element {
    Tag(&'static str),
    Link(String),
    Cell {
        tag: &'static str,
        rows: i64,
        cols: i64,
    },
}

struct Group {
    element: Element,
    start: Position,
    end: usize,
}

enum Event {
    Open(usize),
    Close(usize),
    Run(usize),
    Text(String),
}

#[derive(Default)]
pub(super) struct Plan {
    events: Vec<Event>,
    groups: Vec<Group>,
    current: Option<usize>,
    claims: Vec<Option<Position>>,
    bytes: usize,
}

struct Gap {
    at: usize,
    range: Range<usize>,
    inline: bool,
}

impl Plan {
    fn position(&self) -> Position {
        Position {
            at: self.events.len(),
            group: self.current,
        }
    }

    pub fn open(&mut self, element: Element) -> Result<()> {
        if let Element::Link(href) = &element {
            self.count(href.len())?;
        }
        let index = self.groups.len();
        self.groups.push(Group {
            element,
            start: self.position(),
            end: 0,
        });
        self.events.push(Event::Open(index));
        self.current = Some(index);
        Ok(())
    }

    pub fn close(&mut self) {
        let index = self.current.expect("balanced PDF structure traversal");
        let group = &mut self.groups[index];
        group.end = self.events.len();
        self.events.push(Event::Close(index));
        self.current = group.start.group;
    }

    pub fn in_list_item(&self) -> bool {
        self.current.is_some_and(|i| self.groups[i].tag() == "li")
    }

    fn count(&mut self, bytes: usize) -> Result<()> {
        self.bytes += bytes;
        ensure!(self.bytes <= MAX_TEXT, "PDF text exceeds the output limit");
        Ok(())
    }

    pub fn text(&mut self, text: String) -> Result<()> {
        self.count(text.len())?;
        self.events.push(Event::Text(text));
        Ok(())
    }

    pub fn claim(&mut self, index: usize, suppress: bool) {
        if self.claims.len() <= index {
            self.claims.resize(index + 1, None);
        }
        self.claims[index] = Some(self.position());
        if !suppress {
            self.events.push(Event::Run(index));
        }
    }

    fn ancestors(&self, position: Position) -> impl Iterator<Item = &Group> {
        std::iter::successors(position.group, |i| self.groups[*i].start.group)
            .map(|i| &self.groups[i])
    }

    // Walk out of wrappers belonging only to the following run. Material
    // between a paragraph's first word and its link stays outside that link.
    fn gap(
        &self,
        range: Range<usize>,
        left: Option<Position>,
        right: Position,
        page: &Range<usize>,
        spans: &[Span],
    ) -> Gap {
        let mut at = right.at;
        for group in self.ancestors(right) {
            if let Some(prev) = left
                && (group.start.at..=group.end).contains(&prev.at)
            {
                // A list/table cannot contain a bare paragraph. Finish the
                // preceding item or cell before opening its sibling.
                if matches!(
                    group.tag(),
                    "ul" | "ol" | "table" | "tr" | "thead" | "tbody" | "tfoot"
                ) && let Some(cell) = self
                    .ancestors(prev)
                    .take_while(|g| g.start.at > group.start.at)
                    .find(|g| matches!(g.tag(), "li" | "td" | "th"))
                {
                    return Gap {
                        at: cell.end,
                        range,
                        inline: false,
                    };
                }
                return Gap {
                    at,
                    range,
                    inline: true,
                };
            }
            at = group.start.at;
        }

        // A paragraph might contain just one tagged phrase. Admit its
        // unmarked prefix/suffix only on the same line of the same page.
        let block = |pos| self.ancestors(pos).find(|g| g.is_block());
        let runs = &spans[range.clone()];
        if runs
            .windows(2)
            .all(|pair| layout::adjacent(&pair[0], &pair[1]))
        {
            if range.end < page.end
                && layout::adjacent(&spans[range.end - 1], &spans[range.end])
                && let Some(group) = block(right).filter(|g| g.tag() == "p")
            {
                return Gap {
                    at: group.start.at + 1,
                    range,
                    inline: true,
                };
            }
            if range.start > page.start
                && layout::adjacent(&spans[range.start - 1], &spans[range.start])
                && let Some(group) = left.and_then(block).filter(|g| g.tag() == "p")
            {
                return Gap {
                    at: group.end,
                    range,
                    inline: true,
                };
            }
        }
        Gap {
            at,
            range,
            inline: false,
        }
    }

    fn gaps(&self, pages: &[Range<usize>], spans: &[Span]) -> Vec<Gap> {
        let mut gaps = Vec::new();
        let mut start = 0;
        let mut page = 0;
        let mut left = None;
        let len = pages.last().map_or(0, |r| r.end);
        for (i, next) in self
            .claims
            .iter()
            .enumerate()
            .filter_map(|(i, pos)| pos.map(|p| (i, p)))
            .chain([(len, self.position())])
        {
            while start < i {
                while pages[page].end <= start {
                    page += 1;
                }
                let end = i.min(pages[page].end);
                gaps.push(self.gap(start..end, left, next, &pages[page], spans));
                start = end;
            }
            start = i + 1;
            left = Some(next);
        }
        gaps.sort_by_key(|gap| gap.at);
        gaps
    }

    pub fn render(&self, tree: &mut Tree, spans: &[Span], pages: &[Range<usize>]) -> Result<()> {
        let mut gaps = self.gaps(pages, spans).into_iter().peekable();
        let mut parents = vec![ROOT];
        let mut last = None;
        for at in 0..=self.events.len() {
            let parent = *parents.last().unwrap();
            while let Some(gap) = gaps.next_if(|g| g.at == at) {
                if gap.inline {
                    for i in gap.range {
                        append(tree, parent, &mut last, &spans[i])?;
                    }
                } else {
                    layout::emit(tree, parent, &spans[gap.range])?;
                    last = None;
                }
            }
            match self.events.get(at) {
                Some(Event::Open(i)) => {
                    let group = &self.groups[*i];
                    if group.is_block() {
                        last = None;
                    }
                    parents.push(group.project(tree, parent)?);
                }
                Some(Event::Close(i)) => {
                    parents.pop();
                    if self.groups[*i].is_block() {
                        last = None;
                    }
                }
                Some(Event::Run(i)) => append(tree, parent, &mut last, &spans[*i])?,
                Some(Event::Text(value)) => {
                    tree.text(parent, value)?;
                    last = None;
                }
                None => break,
            }
        }
        Ok(())
    }
}

fn append<'a>(
    tree: &mut Tree,
    parent: Id,
    last: &mut Option<&'a Span>,
    run: &'a Span,
) -> Result<()> {
    if last.is_some_and(|prev| layout::space(prev, run)) {
        tree.text(parent, " ")?;
    }
    tree.text(parent, &run.text)?;
    *last = Some(run);
    Ok(())
}

impl Group {
    fn tag(&self) -> &'static str {
        match self.element {
            Element::Tag(tag) | Element::Cell { tag, .. } => tag,
            Element::Link(_) => "a",
        }
    }

    fn is_block(&self) -> bool {
        !matches!(self.tag(), "a" | "strong" | "em" | "code")
    }

    fn project(&self, tree: &mut Tree, parent: Id) -> Result<Id> {
        if let Element::Link(href) = &self.element {
            return tree.link(parent, href);
        }
        let node = tree.element(parent, self.tag())?;
        if let Element::Cell { rows, cols, .. } = self.element {
            for (name, value) in [("rowspan", rows), ("colspan", cols)] {
                if value > 1 {
                    tree.attr(node, name, value.to_string())?;
                }
            }
        }
        Ok(node)
    }
}
