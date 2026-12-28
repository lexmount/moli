//! Conservative layout recovery for text with no structure association.
//! Measure gaps in units of local text height, never in fixed PDF points.
use anyhow::Result;

use super::Span;
use crate::{Id, Tree};

fn cjk(c: char) -> bool {
    matches!(c, '。' | '、' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}')
}

pub(super) fn adjacent(left: &Span, right: &Span) -> bool {
    let height = left.size.min(right.size);
    left.horizontal
        && right.horizontal
        && (left.y - right.y).abs() <= 0.3 * height
        && right.x > left.x
        && right.x - left.end < 1.5 * height
}

pub(super) fn space(left: &Span, right: &Span) -> bool {
    let Some(a) = left.text.chars().next_back() else {
        return false;
    };
    let Some(b) = right.text.chars().next() else {
        return false;
    };
    if a.is_whitespace() || b.is_whitespace() || a == '-' || (cjk(a) && cjk(b)) {
        return false;
    }
    let height = left.size.min(right.size);
    let new_line = (left.y - right.y).abs() > 0.4 * height;
    let punctuation = matches!(b, ',' | '.' | ':' | ';' | '!' | '?' | ')')
        && right.text.chars().nth(1).is_none_or(char::is_whitespace);
    !punctuation && (new_line || right.x - left.end > 0.18 * height)
}

struct Line<'a> {
    first: &'a Span,
    last: &'a Span,
    text: String,
}

// Group by baseline before sorting inside each row. Unpositioned text objects
// often restart at the very same origin. Keep those in their original order.
fn rows<'a>(spans: &'a mut [&'a Span]) -> Vec<&'a [&'a Span]> {
    let sortable = spans.iter().all(|r| r.horizontal);
    if sortable {
        spans.sort_by(|a, b| b.y.total_cmp(&a.y));
    }
    let mut result = Vec::new();
    let mut rest = spans;
    while let Some(&first) = rest.first() {
        let count = rest
            .iter()
            .take_while(|r| (r.y - first.y).abs() <= 0.3 * first.size)
            .count()
            .max(1);
        let (row, remaining) = rest.split_at_mut(count);
        rest = remaining;
        if sortable {
            row.sort_by(|a, b| a.x.total_cmp(&b.x));
        }
        result.push(&*row);
    }
    result
}

// Without table tags, require recurring cell boundaries and a numeric column.
// Aligned lines of prose on opposite sides of a gutter remain separate columns.
fn aligned(a: &[&Span], b: &[&Span]) -> bool {
    let height = a[0].size;
    a.len() >= 2
        && a.len() == b.len()
        && (0.5..=2.0).contains(&((a[0].y - b[0].y) / height))
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.horizontal && y.horizontal && (x.x - y.x).abs() < 0.3 * height)
        && a.windows(2)
            .all(|pair| pair[1].x - pair[0].x > 1.5 * height)
}

fn numeric(row: &[&Span]) -> bool {
    row.iter().skip(1).any(|s| {
        s.text
            .trim()
            .trim_end_matches('%')
            .parse::<f64>()
            .is_ok_and(f64::is_finite)
    })
}

fn add_line<'a>(lines: &mut Vec<Line<'a>>, row: &[&'a Span]) {
    let mut line = Line {
        first: row[0],
        last: row[0],
        text: row[0].text.clone(),
    };
    for &span in &row[1..] {
        if span.x == line.last.x || span.x - line.last.end > 2.5 * line.last.size {
            lines.push(line);
            line = Line {
                first: span,
                last: span,
                text: String::new(),
            };
        } else if space(line.last, span) {
            line.text.push(' ');
        }
        line.text.push_str(&span.text);
        line.last = span;
    }
    lines.push(line);
}

// Split only at a persistent gutter with multiple lines and overlapping
// vertical ranges on both sides. A single indented line isn't a column.
fn gutter(lines: &[Line<'_>], body: f64) -> Option<f64> {
    if lines.len() < 4 || lines.iter().any(|l| !l.first.horizontal) {
        return None;
    }
    let mut xs: Vec<_> = lines.iter().map(|l| l.first.x).collect();
    xs.sort_by(f64::total_cmp);
    let split = xs
        .windows(2)
        .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))?;
    if split[1] - split[0] < 4. * body {
        return None;
    }
    let mut left = lines.iter().filter(|l| l.first.x < split[1]);
    let mut right = lines.iter().filter(|l| l.first.x >= split[1]);
    if left.clone().any(|l| l.last.end + body > split[1]) {
        return None;
    }
    let (a, b) = (left.next()?, right.next()?);
    if a.first.y < right.next_back()?.first.y || b.first.y < left.next_back()?.first.y {
        return None;
    }
    Some(split[1])
}

pub(super) fn emit(tree: &mut Tree, parent: Id, spans: &[Span]) -> Result<()> {
    if spans.is_empty() {
        return Ok(());
    }
    let mut spans: Vec<_> = spans.iter().collect();
    let rows = rows(&mut spans);
    let mut heights: Vec<_> = rows.iter().map(|row| row[0].size).collect();
    let middle = (heights.len() - 1) / 2;
    let body = *heights.select_nth_unstable_by(middle, f64::total_cmp).1;
    let mut lines = Vec::new();
    let mut rest = rows.as_slice();
    while let Some((&row, tail)) = rest.split_first() {
        if !tail
            .first()
            .is_some_and(|next| aligned(row, next) && numeric(next))
        {
            add_line(&mut lines, row);
            rest = tail;
            continue;
        }
        blocks(tree, parent, &lines, body)?;
        lines.clear();
        let table = tree.element(parent, "table")?;
        let mut cell = if numeric(row) { "td" } else { "th" };
        while let Some((&row, tail)) = rest.split_first() {
            let tr = tree.element(table, "tr")?;
            for span in row {
                let td = tree.element(tr, cell)?;
                tree.text(td, &span.text)?;
            }
            rest = tail;
            cell = "td";
            if !tail.first().is_some_and(|next| aligned(row, next)) {
                break;
            }
        }
    }
    blocks(tree, parent, &lines, body)
}

fn blocks(tree: &mut Tree, parent: Id, lines: &[Line<'_>], body: f64) -> Result<()> {
    // Full-width headings separate independent column regions.
    let mut region = 0;
    for (i, line) in lines.iter().enumerate() {
        let ratio = line.first.size / body;
        if ratio >= 1.3 && line.text.chars().count() <= 160 {
            paragraphs(tree, parent, &lines[region..i], body)?;
            let heading = tree.element(parent, if ratio >= 1.65 { "h1" } else { "h2" })?;
            tree.text(heading, line.text.trim())?;
            region = i + 1;
        }
    }
    paragraphs(tree, parent, &lines[region..], body)
}

fn paragraphs(tree: &mut Tree, parent: Id, lines: &[Line<'_>], body: f64) -> Result<()> {
    let split = gutter(lines, body);
    for column in 0..=usize::from(split.is_some()) {
        let mut previous: Option<&Line<'_>> = None;
        let mut paragraph = parent;
        let mut list = None;
        for line in lines
            .iter()
            .filter(|l| usize::from(split.is_some_and(|x| l.first.x >= x)) == column)
        {
            if let Some(item) = line
                .text
                .trim_start()
                .strip_prefix(['•', '◦', '▪', '●', '‣'])
                && !item.trim().is_empty()
            {
                let ul = match list {
                    Some(node) => node,
                    None => tree.element(parent, "ul")?,
                };
                list = Some(ul);
                let li = tree.element(ul, "li")?;
                tree.text(li, item.trim_start())?;
                previous = None;
                continue;
            }
            list = None;
            if let Some(prev) = previous
                && (0.5..=1.55).contains(&((prev.first.y - line.first.y) / body))
                && (prev.first.x - line.first.x).abs() < body * 1.25
            {
                if space(prev.last, line.first) {
                    tree.text(paragraph, " ")?;
                }
            } else {
                paragraph = tree.element(parent, "p")?;
            }
            tree.text(paragraph, &line.text)?;
            previous = Some(line);
        }
    }
    Ok(())
}
