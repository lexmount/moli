use super::*;
use crate::context_bootstrap::rendered_text::{
    TextBlock, TextOffset, TextScope, rendered_text, separates_text,
};
use crate::native_bridge::{
    DocumentSelectionSnapshot, PageScriptHost, SelectionBoundarySnapshot,
    element::{ElementRenderedStyle, StyleObservation},
};
use icu_segmenter::{
    SentenceSegmenter, WordSegmenter,
    options::{SentenceBreakInvariantOptions, WordBreakInvariantOptions},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::context_bootstrap) enum ExpansionUnit {
    Word,
    Sentence,
    Block,
    Document,
}

pub(in crate::context_bootstrap) fn expanded_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
    unit: ExpansionUnit,
) -> Option<DocumentSelectionSnapshot> {
    let bounds = native_range_boundary_handles(scope, range)?;
    let common = common_ancestor_handle(scope, bounds.start.container, bounds.end.container)?;
    let runtime = unsafe { &*context_host_ptr_from_global_bridge(scope)? };
    let dom = runtime.dom_host();
    if !dom.is_connected(common) {
        return None;
    }
    // Use the non-composed root, including when expanding to "document"
    // from a range inside a shadow tree.
    let tree = dom.root_node_handle(common)?;
    let root = if unit == ExpansionUnit::Document {
        tree
    } else {
        enclosing_block(runtime, common, tree)?
    };
    let point = |b: RangeBoundaryHandle| {
        Some(SelectionBoundarySnapshot {
            container: b.container,
            offset: b.offset,
        })
    };
    let (blocks, [start, end]) = rendered_text(
        runtime,
        TextScope::Range(root),
        [point(bounds.start), point(bounds.end)],
    );
    Some(DocumentSelectionSnapshot {
        start: expand_at(&blocks, start?, unit, false)?,
        end: expand_at(&blocks, end?, unit, true)?,
    })
}

fn enclosing_block(
    runtime: &PageScriptHost,
    mut node: DomHandle,
    root: DomHandle,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let mut style = StyleObservation::new(runtime);
    while node != root {
        if dom.element(node).is_some()
            && separates_text(ElementRenderedStyle::read_in_scope(&mut style, node).display)
        {
            break;
        }
        node = dom.parent_node(node)?;
    }
    Some(node)
}

fn expand_at(
    blocks: &[TextBlock],
    point: TextOffset,
    unit: ExpansionUnit,
    end: bool,
) -> Option<SelectionBoundarySnapshot> {
    let block = match unit {
        ExpansionUnit::Document if end => blocks.last()?,
        ExpansionUnit::Document => blocks.first()?,
        _ => {
            let index = blocks.partition_point(|block| block.end_order < point.0);
            blocks.get(index).or_else(|| blocks.last())?
        }
    };
    let text = &block.text;
    let byte = match unit {
        ExpansionUnit::Word => {
            let offset = block.byte_at(point);
            let mut breaks =
                WordSegmenter::new_auto(WordBreakInvariantOptions::default()).segment_str(text);
            // At a word boundary the unit to the right is selected, including
            // punctuation and whitespace. A caret at the end stays there.
            if end {
                breaks.find(|&i| i > offset).unwrap_or(text.len())
            } else {
                breaks.take_while(|&i| i <= offset).last()?
            }
        }
        ExpansionUnit::Sentence => {
            let offset = block.byte_at(point);
            let mut breaks =
                SentenceSegmenter::new(SentenceBreakInvariantOptions::default()).segment_str(text);
            if end {
                breaks
                    .find(|&i| i > offset && text[..i].trim_end().len() > offset)
                    .unwrap_or(text.len())
            } else {
                breaks.take_while(|&i| i < offset).last().unwrap_or(0)
            }
        }
        ExpansionUnit::Block | ExpansionUnit::Document => return block.edge(end),
    };
    Some(block.position(byte, end || byte == text.len())?.boundary())
}
