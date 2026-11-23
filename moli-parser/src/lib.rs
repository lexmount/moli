//! HTML/XML parsing and parser-neutral handoff types for Moli.
//!
//! This crate owns document construction, parser streaming, and parse-time
//! discovery outputs without depending on the renderer implementation.

mod dom_host;
mod html;
mod html_input;
mod input_prefix;
mod live_target;
mod sanitizer;
mod script_planning;
mod session;
mod stream;
mod stylesheet_blocking;
mod xml;
mod xml_preprocess;
mod xml_stream;
mod xml_tree_viewer;

use std::collections::{HashMap, HashSet, VecDeque};

use html5ever::tree_builder::QuirksMode;
use moli_dom::native::NativeNodeId;
use moli_stylesheet_blocking::{
    DocumentBlockingStylesheetSignature, DocumentOwnedStylesheetDiscoveryInput,
};

pub use html::{
    DocumentStream, HtmlFragmentContext, HtmlFragmentStream, HtmlFragmentStreamAbortHandle,
    HtmlParser, InvalidFragmentStreamReference, ParserBlockingStylesheetPause,
    ParserCustomElementConstructionHandoff, ParserCustomElementRegistryAssociation,
    ParserFinishDiscoverySignals, ParserInputContext, ParserInputQueue, ParserInputSession,
    ParserPumpOutcome, ParserPumpStep, ParserScriptElementStateTransition, ParserScriptHandoff,
    ParserScriptNoExecutionOutcome, ParserScriptPreparationFailure, ParserScriptPreparationRequest,
    ParserStreamDocumentSnapshot, ParserYield,
};
pub use live_target::{
    ParserDomMutation, ParserDomMutationConsumer, ParserDomReadConsumer,
    ParserElementCreationConsumer, ParserElementCreationRequest, ParserMutationEffectConsumer,
};
pub use sanitizer::{HtmlSanitizer, SanitizerElement, SanitizerFilter, SanitizerName};
pub use script_planning::{
    ParserPlanningReadView, ParserScriptRead, PrepareScriptOutcome, PreparedImportMap,
    PreparedImportMapSource, PreparedScript, ScriptFetchMetadata, ScriptFilterSkipReason,
    ScriptSource, ScriptSourceFetchTiming, build_prepared_import_map, build_prepared_script,
    classify_parser_script,
};
pub use xml::{ParsedXmlFragment, XmlFragmentParseError, XmlParser};
pub use xml_stream::XmlDocumentStream;

const STREAM_CHUNK_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParserSourcePosition {
    line: u64,
    column: u64,
}

impl ParserSourcePosition {
    const UNKNOWN: Self = Self { line: 0, column: 0 };

    const fn line_only(line: u64) -> Self {
        Self { line, column: 0 }
    }
}

impl Default for ParserSourcePosition {
    fn default() -> Self {
        Self::line_only(1)
    }
}

#[derive(Debug)]
struct HtmlTreeSinkState {
    html_quirks_mode: QuirksMode,
    ready_parser_scripts: VecDeque<NativeNodeId>,
    discovered_async_prefetch_candidates: VecDeque<NativeNodeId>,
    discovered_preload_link_candidates: VecDeque<NativeNodeId>,
    parser_meta_csp_candidates: HashSet<NativeNodeId>,
    discovered_parser_meta_csp_candidates: VecDeque<NativeNodeId>,
    defined_autonomous_custom_elements: HashSet<String>,
    pending_custom_element_construction_handoffs:
        VecDeque<html::ParserCustomElementConstructionHandoff>,
    pending_blocking_stylesheet_pause: Option<NativeNodeId>,
    discovered_stylesheet_inputs: VecDeque<DocumentOwnedStylesheetDiscoveryInput>,
    captured_stylesheet_nodes: HashSet<NativeNodeId>,
    captured_blocking_stylesheet_signatures: HashSet<DocumentBlockingStylesheetSignature>,
    finishing_tree_builder: bool,
    non_nonceable_parser_scripts: HashSet<NativeNodeId>,
    current_position: ParserSourcePosition,
    script_start_positions: HashMap<NativeNodeId, ParserSourcePosition>,
}

impl Default for HtmlTreeSinkState {
    fn default() -> Self {
        Self {
            html_quirks_mode: QuirksMode::NoQuirks,
            ready_parser_scripts: VecDeque::new(),
            discovered_async_prefetch_candidates: VecDeque::new(),
            discovered_preload_link_candidates: VecDeque::new(),
            parser_meta_csp_candidates: HashSet::new(),
            discovered_parser_meta_csp_candidates: VecDeque::new(),
            defined_autonomous_custom_elements: HashSet::new(),
            pending_custom_element_construction_handoffs: VecDeque::new(),
            pending_blocking_stylesheet_pause: None,
            discovered_stylesheet_inputs: VecDeque::new(),
            captured_stylesheet_nodes: HashSet::new(),
            captured_blocking_stylesheet_signatures: HashSet::new(),
            finishing_tree_builder: false,
            non_nonceable_parser_scripts: HashSet::new(),
            current_position: ParserSourcePosition::default(),
            script_start_positions: HashMap::new(),
        }
    }
}

/// Streams cap input by byte length. Keep the slices borrowed and split
/// lazily, so a parser that stops early never has to visit later chunks.
pub(crate) fn html_chunks(mut html: &str) -> impl Iterator<Item = &str> {
    const { assert!(STREAM_CHUNK_BYTES >= 4) }
    std::iter::from_fn(move || {
        if html.is_empty() {
            return None;
        }
        let (chunk, rest) = html.split_at(html.floor_char_boundary(STREAM_CHUNK_BYTES));
        html = rest;
        Some(chunk)
    })
}

#[test]
fn input_chunks_preserve_unicode_at_every_byte_boundary() {
    assert_eq!(html_chunks("").next(), None);
    for (ch, width) in [('é', 2), ('界', 3), ('🦀', 4)] {
        for gap in 0..width {
            let prefix = "x".repeat(STREAM_CHUNK_BYTES - gap);
            let text = format!("{prefix}{ch}{}", "y".repeat(STREAM_CHUNK_BYTES));
            let chunks: Vec<_> = html_chunks(&text).collect();
            assert_eq!(chunks[0], prefix);
            assert!(
                chunks
                    .iter()
                    .all(|chunk| !chunk.is_empty() && chunk.len() <= STREAM_CHUNK_BYTES)
            );
            assert_eq!(chunks.concat(), text);
        }
    }
}
