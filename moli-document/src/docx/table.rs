use std::collections::HashMap;

use super::{Id, Reader, Xml, attr, child, enabled, tag, value};
use anyhow::Result;

impl Reader<'_> {
    pub(super) fn table(&mut self, node: Xml<'_>, parent: Id, depth: usize) -> Result<()> {
        let table = self.tree.element(parent, "table")?;
        // Word represents a vertical span as aligned cells in successive rows.
        // Keep only active starts, keyed by both column and width. Never allocate
        // a grid from a document-supplied span.
        let mut active: HashMap<(usize, u32), (Id, usize)> = HashMap::new();
        for row in node.children().filter(|n| tag(*n) == "tr") {
            let props = child(row, "trPr");
            if props.is_some_and(|p| child(p, "del").is_some()) {
                continue;
            }
            let tr = self.tree.element(table, "tr")?;
            let cell_tag = if props.is_some_and(|p| enabled(p, "tblHeader")) {
                "th"
            } else {
                "td"
            };
            let mut next = HashMap::new();
            let mut column = 0usize;
            for cell in row.children().filter(|n| tag(*n) == "tc") {
                let props = child(cell, "tcPr");
                let width = props
                    .and_then(|p| value(p, "gridSpan"))
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(1)
                    .max(1);
                let key = (column, width);
                column = column.saturating_add(width as usize);
                let merge = props.and_then(|p| child(p, "vMerge"));
                if let Some(m) = merge
                    && attr(m, "val") != Some("restart")
                    && let Some((id, rows)) = active.remove(&key)
                {
                    next.insert(key, (id, rows + 1));
                    self.blocks(cell, id, depth)?;
                    continue;
                }
                let id = self.tree.element(tr, cell_tag)?;
                if width > 1 {
                    self.tree.attr(id, "colspan", width.to_string())?;
                }
                if merge.is_some() {
                    next.insert(key, (id, 1));
                }
                self.blocks(cell, id, depth)?;
            }
            self.finish_spans(active)?;
            active = next;
        }
        self.finish_spans(active)
    }

    fn finish_spans(&mut self, active: HashMap<(usize, u32), (Id, usize)>) -> Result<()> {
        for (id, rows) in active.into_values() {
            if rows > 1 {
                self.tree.attr(id, "rowspan", rows.to_string())?;
            }
        }
        Ok(())
    }
}
