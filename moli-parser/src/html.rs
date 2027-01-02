use std::{
    borrow::Cow,
    cell::{Cell, Ref, RefCell},
    collections::{HashSet, VecDeque},
    rc::Rc,
};

use html5ever::{
    Attribute, LocalName, Namespace, QualName,
    tendril::StrTendril,
    tokenizer::BufferQueue,
    tree_builder::{ElementFlags, FragmentInsertionHooks, NodeOrText, QuirksMode, TreeSink},
};
use url::Url;

use crate::script_planning::{PreparedImportMap, PreparedScript};
use moli_dom::native::Node;
use moli_dom::native::{DomHost, NativeDom, NativeDomNodes, NativeNodeId};
use moli_page_types::{ScriptMode, ScriptRun};
use moli_stylesheet_blocking::{
    DocumentBlockingStylesheetSignature, DocumentOwnedStylesheetDiscoveryInput,
};

use super::live_target::new_live_fragment_root_html_tree_sink_stream;
use super::live_target::{
    FragmentInsertion, ParserDomMutationConsumer, ParserDomReadConsumer,
    ParserElementCreationConsumer, ParserInsertionPoint, ParserMutationEffectConsumer,
    ParserMutationEffectDelivery, ParserRuntimeDomSinks, ParserStreamHtmlTreeSinkTarget,
    new_live_document_root_html_tree_sink_stream, new_parser_stream_html_tree_sink_stream,
    new_parser_stream_html_tree_sink_target,
};
use super::{
    ParserSourcePosition, html_chunks,
    session::{HtmlParserSession, html_parse_opts_with_scripting},
    stream::HtmlTreeSinkStream,
};

mod pending_text;
use pending_text::PendingText;

/// HTML parser configured with the scripting state of the target `Document`.
///
/// This state controls HTML parsing semantics such as `<noscript>` tokenization;
/// it does not execute JavaScript. Callers must choose the state explicitly so
/// detached and sandboxed documents cannot accidentally inherit the normal
/// browsing-context default.
#[derive(Debug, Clone, Copy)]
pub struct HtmlParser {
    scripting_enabled: bool,
}

/// The element name for fragment parsing and its DOM identity, when present.
pub struct HtmlFragmentContext {
    element: Option<NativeNodeId>,
    name: QualName,
    parser_flags: ParserElementFlags,
    sanitizer: Option<Box<crate::HtmlSanitizer>>,
    pub(super) runs_scripts: bool,
}

impl HtmlFragmentContext {
    pub fn new(element: Option<NativeNodeId>, namespace: &str, local_name: &str) -> Self {
        Self {
            element,
            name: QualName::new(
                None,
                Namespace::from(namespace),
                LocalName::from(local_name),
            ),
            parser_flags: ParserElementFlags::default(),
            sanitizer: None,
            runs_scripts: false,
        }
    }

    /// Snapshot the integration point just as the tree builder would for a start tag.
    pub fn from_element(id: NativeNodeId, element: &moli_dom::native::Element) -> Self {
        let mut context = Self::new(Some(id), element.namespace(), element.local_name());
        if context.name.ns == html5ever::ns!(mathml) && element.local_name() == "annotation-xml" {
            context.parser_flags.mathml_annotation_xml_integration_point =
                element.attribute("encoding").is_some_and(|encoding| {
                    encoding.eq_ignore_ascii_case("text/html")
                        || encoding.eq_ignore_ascii_case("application/xhtml+xml")
                });
        }
        context
    }

    /// Apply a validated configuration when parsing this inert fragment.
    pub fn with_sanitizer(mut self, sanitizer: crate::HtmlSanitizer) -> Self {
        self.sanitizer = Some(Box::new(sanitizer));
        self
    }

    /// Allow scripts parsed in this fragment to be prepared when connected.
    pub fn with_script_execution(mut self, run_scripts: bool) -> Self {
        self.runs_scripts = run_scripts;
        self
    }

    pub(super) fn into_parse_handle(self) -> ParseHandle {
        let name = self.name;
        match self.element {
            Some(element) => ParseHandle::new_element(element, name, self.parser_flags),
            None => ParseHandle::new_synthetic_fragment_context(name),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParserInputSession(Rc<RefCell<ParserInputState>>);

#[derive(Debug)]
pub struct ParserInputContext {
    session: ParserInputSession,
}

#[derive(Debug)]
pub struct ParserInputQueue(Rc<RefCell<ParserInputState>>);

#[derive(Debug, Default)]
struct ParserInputState {
    script_input_queue: VecDeque<String>,
    insertion_preload_queue: VecDeque<String>,
    pending_stack: Vec<PendingScriptInput>,
    processed_insertion_meta_csp_count: usize,
}

#[derive(Debug)]
struct PendingScriptInput {
    insertion_point: Rc<BufferQueue>,
    html: String,
}

pub struct DocumentStream {
    inner: HtmlTreeSinkStream,
    input: RefCell<HtmlParserInputStream>,
}

impl std::fmt::Debug for DocumentStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DocumentStream")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct HtmlParserInputStream {
    end_segments: VecDeque<String>,
}

#[derive(Debug, Clone)]
pub struct ParserStreamDocumentSnapshot(NativeDom);

#[derive(Debug)]
pub struct ParserPumpOutcome {
    pub result: ParserPumpStep,
    pub discovered_async_prefetch_scripts: Vec<PreparedScript>,
    pub discovered_preload_link_candidates: Vec<NativeNodeId>,
    /// Parser-created loads, including stylesheets whose media does not block scripts.
    pub discovered_stylesheet_inputs: Vec<DocumentOwnedStylesheetDiscoveryInput>,
}

/// Registry initialization discovered by this parser since its last handoff.
/// Keeping the exact node and policy avoids rediscovering unrelated roots from
/// a snapshot of every ShadowRoot retained by the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParserCustomElementRegistryAssociation {
    Null(NativeNodeId),
    DocumentDefault(NativeNodeId),
}

#[derive(Debug, Default)]
pub struct ParserFinishDiscoverySignals {
    pub parser_created_registry_associations: Vec<ParserCustomElementRegistryAssociation>,
    pub discovered_preload_link_candidates: Vec<NativeNodeId>,
    pub discovered_parser_meta_csp_candidates: Vec<NativeNodeId>,
    /// Parser-created loads, including stylesheets whose media does not block scripts.
    pub discovered_stylesheet_inputs: Vec<DocumentOwnedStylesheetDiscoveryInput>,
}

#[derive(Debug, Clone)]
pub struct ParserScriptPreparationRequest {
    pub(super) node_id: NativeNodeId,
    pub(super) start_line: u64,
    pub(super) start_column: u64,
    // HTML assigns positions while tokenizing. XML uses the live document
    // order when the owner resumes preparation.
    pub(super) position: Option<usize>,
    pub(super) needs_microtask_checkpoint: bool,
    pub(super) blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
}

impl ParserScriptPreparationRequest {
    pub fn node_id(&self) -> NativeNodeId {
        self.node_id
    }

    pub fn needs_microtask_checkpoint(&self) -> bool {
        self.needs_microtask_checkpoint
    }
}

#[derive(Debug, Clone)]
pub enum ParserScriptHandoff {
    BlockingClassic {
        node_id: NativeNodeId,
        start_line: u64,
        start_column: u64,
        blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
        script: PreparedScript,
    },
    AsyncPostParse {
        node_id: NativeNodeId,
        start_line: u64,
        start_column: u64,
        script: PreparedScript,
    },
    NonAsyncPostParse {
        node_id: NativeNodeId,
        start_line: u64,
        start_column: u64,
        blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
        script: PreparedScript,
    },
    ImportMap {
        node_id: NativeNodeId,
        start_line: u64,
        start_column: u64,
        import_map: PreparedImportMap,
    },
    NoExecution {
        node_id: NativeNodeId,
        start_line: u64,
        start_column: u64,
        outcome: ParserScriptNoExecutionOutcome,
    },
    PreparationFailure {
        node_id: NativeNodeId,
        start_line: u64,
        start_column: u64,
        failure: ParserScriptPreparationFailure,
    },
}

impl ParserScriptHandoff {
    pub fn node_id(&self) -> NativeNodeId {
        self.start_position().0
    }

    pub fn start_position(&self) -> (NativeNodeId, u64, u64) {
        match self {
            Self::BlockingClassic {
                node_id,
                start_line,
                start_column,
                ..
            }
            | Self::AsyncPostParse {
                node_id,
                start_line,
                start_column,
                ..
            }
            | Self::NonAsyncPostParse {
                node_id,
                start_line,
                start_column,
                ..
            }
            | Self::ImportMap {
                node_id,
                start_line,
                start_column,
                ..
            }
            | Self::NoExecution {
                node_id,
                start_line,
                start_column,
                ..
            }
            | Self::PreparationFailure {
                node_id,
                start_line,
                start_column,
                ..
            } => (*node_id, *start_line, *start_column),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParserScriptNoExecutionOutcome {
    position: usize,
    mode: ScriptMode,
    run: Option<ScriptRun>,
    element_state_transition: ParserScriptElementStateTransition,
}

#[derive(Debug, Clone)]
pub struct ParserScriptPreparationFailure {
    position: usize,
    mode: ScriptMode,
    message: String,
    external_source: bool,
    element_state_transition: ParserScriptElementStateTransition,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ParserScriptElementStateTransition {
    #[default]
    None,
    ConsumeParserInserted {
        force_async: bool,
    },
    MarkAlreadyStarted,
}

impl ParserScriptNoExecutionOutcome {
    pub fn ignored(position: usize, mode: ScriptMode) -> Self {
        Self {
            position,
            mode,
            run: None,
            element_state_transition: ParserScriptElementStateTransition::None,
        }
    }

    pub fn skipped(position: usize, mode: ScriptMode, run: ScriptRun) -> Self {
        Self {
            position,
            mode,
            run: Some(run),
            element_state_transition: ParserScriptElementStateTransition::None,
        }
    }

    pub(crate) fn with_element_state_transition(
        mut self,
        transition: ParserScriptElementStateTransition,
    ) -> Self {
        self.element_state_transition = transition;
        self
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn mode(&self) -> ScriptMode {
        self.mode
    }

    pub fn run(&self) -> Option<&ScriptRun> {
        self.run.as_ref()
    }

    pub fn element_state_transition(&self) -> ParserScriptElementStateTransition {
        self.element_state_transition
    }

    pub fn into_parts(self) -> (usize, ScriptMode, Option<ScriptRun>) {
        (self.position, self.mode, self.run)
    }
}

impl ParserScriptPreparationFailure {
    pub fn new(position: usize, mode: ScriptMode, message: String) -> Self {
        Self {
            position,
            mode,
            message,
            external_source: false,
            element_state_transition: ParserScriptElementStateTransition::None,
        }
    }

    pub(crate) fn external_source(position: usize, mode: ScriptMode, message: String) -> Self {
        Self {
            external_source: true,
            ..Self::new(position, mode, message)
        }
    }

    /// Empty or unparseable external URLs fire an element error event. Keep
    /// these separate from failures of the parser's own preparation machinery.
    pub fn is_external_source_failure(&self) -> bool {
        self.external_source
    }

    pub(crate) fn with_element_state_transition(
        mut self,
        transition: ParserScriptElementStateTransition,
    ) -> Self {
        self.element_state_transition = transition;
        self
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn mode(&self) -> ScriptMode {
        self.mode
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn element_state_transition(&self) -> ParserScriptElementStateTransition {
        self.element_state_transition
    }

    pub fn into_parts(self) -> (usize, ScriptMode, String) {
        (self.position, self.mode, self.message)
    }
}

#[derive(Debug, Clone)]
pub struct ParserCustomElementConstructionHandoff {
    pub placeholder: NativeNodeId,
    pub local_name: String,
    pub namespace: String,
    pub prefix: Option<String>,
    pub attributes: moli_dom::native::ParserAttributes,
    pub owner_document: NativeNodeId,
    pub parent_at_creation: Option<NativeNodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParserBlockingStylesheetPause {
    pub node_id: NativeNodeId,
}

#[derive(Debug, Clone)]
pub enum ParserYield {
    /// A synchronous callback suspended or canceled this parser. The owner
    /// already holds the blocker; this yield transfers no new work.
    OwnerInterrupted,
    Script(Box<ParserScriptHandoff>),
    /// The runtime must release the parser borrow and perform the HTML parser
    /// microtask checkpoint before reading the script's preparation inputs.
    ScriptPreparation(Box<ParserScriptPreparationRequest>),
    CustomElementConstruction(Box<ParserCustomElementConstructionHandoff>),
    BlockingStylesheet(ParserBlockingStylesheetPause),
}

#[derive(Debug, Clone)]
pub enum ParserPumpStep {
    Yield(ParserYield),
    InputDrained,
}

#[derive(Debug, Clone)]
pub(super) struct ParseHandle {
    identity: ParseHandleIdentity,
    // QualName already holds atoms. Inline them so every token, even
    // a void element, can be tracked without a separate Rc allocation.
    pub(super) element_name: Option<QualName>,
    pub(super) parser_flags: ParserElementFlags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParseHandleIdentity {
    DomNode(NativeNodeId),
    // A parser-only context supplies a name. Tree mutations target the
    // fragment's own root and descendants.
    SyntheticFragmentContext,
    // html5ever needs a distinct <html> on its stack. Only child insertions
    // use the fragment's DOM ID. Attribute merges and pop callbacks do not.
    SyntheticFragmentRoot(NativeNodeId),
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ParserElementFlags {
    // html5ever passes this through ElementFlags and later asks the TreeSink for
    // it with the same parser handle while deciding whether MathML
    // annotation-xml children should switch back to HTML insertion rules.
    pub(super) mathml_annotation_xml_integration_point: bool,
}

impl ParserElementFlags {
    pub(super) fn from_html5ever(flags: &ElementFlags) -> Self {
        // Keep only parser-handle metadata here. `flags.template` creates
        // DOM-observable template contents and stays in the template handling
        // path instead of becoming parser-only state.
        Self {
            mathml_annotation_xml_integration_point: flags.mathml_annotation_xml_integration_point,
        }
    }
}

pub(super) struct DocumentSink<'host> {
    target: RefCell<ParserStreamHtmlTreeSinkTarget<'host>>,
    pending_fragment_root: Cell<Option<NativeNodeId>>,
    pending_text: RefCell<Option<PendingText>>,
    committed_dom_mutations: Cell<bool>,
    // Once inserted input is mixed into the tokenizer queue, original source
    // provenance cannot be recovered for the remainder of this session.
    source_positions_known: Cell<bool>,
    current_tag_position: Cell<Option<ParserSourcePosition>>,
    current_script_nonceable: Cell<Option<bool>>,
    html4_empty_system_id_quirks_override_pending: Cell<bool>,
}

const HTML4_QUIRKS_PUBLIC_ID_PREFIXES: [&str; 2] = [
    "-//W3C//DTD HTML 4.01 Frameset//",
    "-//W3C//DTD HTML 4.01 Transitional//",
];

fn html4_doctype_without_nonempty_system_id_requires_quirks(
    name: &str,
    public_id: &str,
    system_id: &str,
) -> bool {
    name.eq_ignore_ascii_case("html")
        && system_id.is_empty()
        && HTML4_QUIRKS_PUBLIC_ID_PREFIXES.iter().any(|prefix| {
            public_id
                .get(..prefix.len())
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(prefix))
        })
}

impl HtmlParser {
    /// Convenience policy for tests that model an executable `Document`.
    #[cfg(any(test, feature = "test-support"))]
    pub const SCRIPTING_ENABLED: Self = Self::with_scripting_enabled(true);

    /// Convenience policy for tests that model a non-executable `Document`.
    #[cfg(any(test, feature = "test-support"))]
    pub const SCRIPTING_DISABLED: Self = Self::with_scripting_enabled(false);

    pub const fn with_scripting_enabled(scripting_enabled: bool) -> Self {
        Self { scripting_enabled }
    }

    pub fn parse(&self, final_url: Url, html: String) -> NativeDom {
        self.parse_dom_host(final_url, html).into_dom()
    }

    pub fn parse_dom_host(&self, final_url: Url, html: impl AsRef<str>) -> DomHost {
        self.parse_html_document(final_url, html.as_ref(), None)
    }

    pub fn parse_sanitized_document(
        &self,
        final_url: Url,
        html: &str,
        sanitizer: crate::HtmlSanitizer,
    ) -> DomHost {
        self.parse_html_document(final_url, html, Some(sanitizer))
    }

    fn parse_html_document(
        &self,
        final_url: Url,
        html: &str,
        sanitizer: Option<crate::HtmlSanitizer>,
    ) -> DomHost {
        let mut target =
            ParserStreamHtmlTreeSinkTarget::new_with_declarative_shadow_roots_and_scripting(
                final_url,
                true,
                self.scripting_enabled,
            );
        let sanitizer = sanitizer.map(|config| (config, target.owned_template_contents_document()));
        let mut stream =
            HtmlTreeSinkStream::from_target_with_scripting(target, self.scripting_enabled);
        if let Some((config, inert_document)) = sanitizer {
            stream.install_sanitizer(Box::new(config), inert_document);
        }
        for chunk in html_chunks(html) {
            stream.feed(chunk);
        }
        stream.finish_dom_host()
    }

    pub fn parse_without_declarative_shadow_roots(
        &self,
        final_url: Url,
        html: String,
    ) -> NativeDom {
        self.parse_dom_host_without_declarative_shadow_roots(final_url, &html)
            .into_dom()
    }

    pub fn parse_dom_host_without_declarative_shadow_roots(
        &self,
        final_url: Url,
        html: &str,
    ) -> DomHost {
        let target =
            ParserStreamHtmlTreeSinkTarget::new_with_declarative_shadow_roots_and_scripting(
                final_url,
                false,
                self.scripting_enabled,
            );
        let stream = HtmlTreeSinkStream::from_target_with_scripting(target, self.scripting_enabled);
        for chunk in html_chunks(html) {
            stream.feed(chunk);
        }
        stream.finish_dom_host()
    }

    /// Parse synchronously into an empty HTML Document in the caller's arena.
    /// No script handoffs or runtime callbacks run while the host is borrowed.
    pub fn parse_inert_tree_into_document(
        &self,
        host: &mut DomHost,
        document: NativeNodeId,
        html: &str,
        allow_declarative_shadow_roots: bool,
    ) -> Option<()> {
        self.parse_inert_tree_with_sanitizer_into_document(
            host,
            document,
            html,
            allow_declarative_shadow_roots,
            None,
        )
    }

    pub fn parse_inert_tree_with_sanitizer_into_document(
        &self,
        host: &mut DomHost,
        document: NativeNodeId,
        html: &str,
        allow_declarative_shadow_roots: bool,
        sanitizer: Option<crate::HtmlSanitizer>,
    ) -> Option<()> {
        let mut target = ParserStreamHtmlTreeSinkTarget::new_inert_document(
            host,
            document,
            allow_declarative_shadow_roots,
        )?;
        let sanitizer = sanitizer.map(|config| (config, target.owned_template_contents_document()));
        let mut parser = HtmlParserSession::new(
            DocumentSink::new(target),
            html_parse_opts_with_scripting(self.scripting_enabled),
        );
        if let Some((config, inert_document)) = sanitizer {
            parser.install_sanitizer(Box::new(config), inert_document);
        }
        for chunk in html_chunks(html) {
            parser.process(StrTendril::from(chunk));
        }
        parser.finish();
        Some(())
    }

    pub fn start_document(&self, final_url: Url) -> DocumentStream {
        DocumentStream::new_parser_stream(final_url, self.scripting_enabled)
    }

    /// Start a text document using the HTML tokenizer's plaintext state.
    /// Subsequent chunks remain literal text inside the browser-owned `pre`.
    pub fn start_text_document(&self, final_url: Url, content_type: &str) -> DocumentStream {
        let stream = DocumentStream::new_text_document(new_parser_stream_html_tree_sink_target(
            final_url,
            self.scripting_enabled,
        ));
        stream.inner.initialize_text_document();
        let mut host = stream.inner.take_parser_stream_dom_host();
        let document_handle = host.document_handle();
        host.set_document_content_type_for_handle(document_handle, content_type);
        stream.inner.restore_parser_stream_dom_host(host);
        stream
    }

    /// Initialize the same literal-text shell in an existing document. The
    /// embedder owns that document's MIME metadata and live DOM callbacks.
    pub fn start_live_text_document_root<T>(
        &self,
        final_url: Url,
        document_handle: NativeNodeId,
        consumer: &mut T,
    ) -> DocumentStream
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        let stream = DocumentStream::new_text_document(
            ParserStreamHtmlTreeSinkTarget::new_live_document_root(final_url, document_handle),
        );
        // SAFETY: the consumer is exclusively borrowed until the step guard
        // removes the erased callbacks, including when initialization unwinds.
        let sinks = unsafe { ParserRuntimeDomSinks::from_consumer(consumer) };
        stream.inner.enter_runtime_dom_sinks_parse_step(sinks);
        {
            let step = RuntimeDomSinksParserStep { stream: &stream };
            step.stream.inner.initialize_text_document();
        }
        stream
    }

    pub fn start_live_document_root(
        &self,
        final_url: Url,
        document_handle: NativeNodeId,
    ) -> DocumentStream {
        self.start_live_document_root_with_declarative_shadow_roots(
            final_url,
            document_handle,
            true,
        )
    }

    pub fn start_live_document_root_with_declarative_shadow_roots(
        &self,
        final_url: Url,
        document_handle: NativeNodeId,
        allow_declarative_shadow_roots: bool,
    ) -> DocumentStream {
        DocumentStream::new_live_document_root(
            final_url,
            document_handle,
            self.scripting_enabled,
            allow_declarative_shadow_roots,
        )
    }

    pub fn parse_fragment_without_declarative_shadow_roots(
        &self,
        final_url: Url,
        context_namespace: &str,
        context_local_name: &str,
        html: impl AsRef<str>,
    ) -> NativeDom {
        self.parse_fragment_with_declarative_shadow_roots(
            final_url,
            context_namespace,
            context_local_name,
            html.as_ref(),
            false,
            self.scripting_enabled,
        )
    }

    fn parse_fragment_with_declarative_shadow_roots(
        &self,
        final_url: Url,
        context_namespace: &str,
        context_local_name: &str,
        html: &str,
        allow_declarative_shadow_roots: bool,
        scripting_enabled: bool,
    ) -> NativeDom {
        let target =
            ParserStreamHtmlTreeSinkTarget::new_with_declarative_shadow_roots_and_scripting(
                final_url,
                allow_declarative_shadow_roots,
                scripting_enabled,
            );
        let context = HtmlFragmentContext::new(None, context_namespace, context_local_name);
        let sink = DocumentSink::new(target);
        let parser = HtmlParserSession::new_fragment(
            sink,
            html_parse_opts_with_scripting(scripting_enabled),
            context.into_parse_handle(),
            scripting_enabled,
        );

        for chunk in html_chunks(html) {
            parser.process(StrTendril::from(chunk));
        }
        parser.finish().finish_dom_host().into_dom()
    }

    /// Parses an inert HTML fragment directly into a runtime-owned detached
    /// `DocumentFragment`.
    ///
    /// The HTML tree builder's synthetic root has no DOM node. Parsed children
    /// are direct children of the supplied detached fragment.
    ///
    /// The parser mutates only through the scoped consumer callbacks. Custom
    /// elements are intentionally left unconstructed so the caller can apply
    /// the fragment API's required upgrade timing after normalization or
    /// insertion.
    #[allow(clippy::too_many_arguments)]
    pub fn parse_fragment_into_live_dom<T>(
        &self,
        final_url: Url,
        fragment_handle: NativeNodeId,
        owner_document_handle: NativeNodeId,
        context: HtmlFragmentContext,
        html: &str,
        consumer: &mut T,
        allow_declarative_shadow_roots: bool,
    ) -> ParserFinishDiscoverySignals
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
    {
        let stream = self.start_fragment(
            final_url,
            fragment_handle,
            owner_document_handle,
            context,
            consumer,
            allow_declarative_shadow_roots,
        );
        for chunk in html_chunks(html) {
            stream.feed_with_runtime_dom_consumer_without_element_creation(chunk, consumer);
        }
        stream.finish_with_runtime_dom_consumer_without_element_creation(consumer)
    }

    fn start_fragment<T>(
        &self,
        final_url: Url,
        fragment_handle: NativeNodeId,
        owner_document_handle: NativeNodeId,
        mut context: HtmlFragmentContext,
        consumer: &mut T,
        allow_declarative_shadow_roots: bool,
    ) -> DocumentStream
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
    {
        let sanitizer = context.sanitizer.take().map(|config| {
            let document = consumer.parser_template_contents_owner_document(owner_document_handle);
            (config, document)
        });
        let runtime_dom_sinks =
            // SAFETY: `consumer` remains exclusively borrowed until the
            // constructor clears the sink bundle before returning.
            unsafe { ParserRuntimeDomSinks::from_consumer_without_element_creation(consumer) };
        let mut stream = DocumentStream::new_live_fragment_root(
            final_url,
            fragment_handle,
            owner_document_handle,
            context,
            runtime_dom_sinks,
            allow_declarative_shadow_roots,
            self.scripting_enabled,
        );
        if let Some((config, inert_document)) = sanitizer {
            stream.inner.install_sanitizer(config, inert_document);
        }
        stream
    }

    /// Initializes the fragment parser with a private root, then redirects
    /// insertions below that root to the caller's live insertion location.
    #[allow(clippy::too_many_arguments)]
    pub fn start_fragment_stream<T>(
        &self,
        final_url: Url,
        fragment_handle: NativeNodeId,
        owner_document_handle: NativeNodeId,
        context: HtmlFragmentContext,
        target: NativeNodeId,
        reference_child: Option<NativeNodeId>,
        run_scripts: bool,
        consumer: &mut T,
    ) -> HtmlFragmentStream
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
    {
        let runs_scripts = run_scripts && self.scripting_enabled;
        let mut stream = self.start_fragment(
            final_url,
            fragment_handle,
            owner_document_handle,
            context.with_script_execution(runs_scripts),
            consumer,
            true,
        );
        if runs_scripts {
            stream.defer_script_preparation_to_owner();
        }
        let target = ParserInsertionPoint {
            parent: target,
            reference_child,
        };
        let state = Rc::new(FragmentStreamState::default());
        stream.inner.set_fragment_insertion(FragmentInsertion {
            root: fragment_handle,
            target,
            state: Rc::clone(&state),
            runs_scripts,
        });
        HtmlFragmentStream {
            stream,
            target,
            state,
        }
    }
}

pub struct HtmlFragmentStream {
    stream: DocumentStream,
    target: ParserInsertionPoint,
    state: Rc<FragmentStreamState>,
}

#[derive(Default)]
pub(super) struct FragmentStreamState {
    pub(super) invalid_reference: Cell<bool>,
    pub(super) abort_requested: Cell<bool>,
}

/// Requests interruption without borrowing the parser during a DOM callback.
pub struct HtmlFragmentStreamAbortHandle(Rc<FragmentStreamState>);

impl HtmlFragmentStreamAbortHandle {
    pub fn request(&self) {
        self.0.abort_requested.set(true);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidFragmentStreamReference;

impl HtmlFragmentStream {
    pub fn abort_handle(&self) -> HtmlFragmentStreamAbortHandle {
        HtmlFragmentStreamAbortHandle(Rc::clone(&self.state))
    }

    pub fn abort<T>(self, consumer: &mut T) -> Vec<ParserCustomElementRegistryAssociation>
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        // SAFETY: The parser-step guard clears the callbacks before the
        // exclusively borrowed consumer leaves this call.
        let sinks = unsafe { ParserRuntimeDomSinks::from_consumer(consumer) };
        self.stream.inner.enter_runtime_dom_sinks_parse_step(sinks);
        let step = RuntimeDomSinksParserStep {
            stream: &self.stream,
        };
        self.state.abort_requested.set(true);
        step.stream.inner.abort_fragment();
        self.take_registry_associations()
    }

    pub fn take_registry_associations(&self) -> Vec<ParserCustomElementRegistryAssociation> {
        self.stream
            .take_parser_stream_custom_element_registry_associations()
    }

    pub fn write<T>(
        &self,
        chunk: &str,
        consumer: &mut T,
    ) -> Result<(), InvalidFragmentStreamReference>
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        self.check_reference(consumer)?;
        self.stream.feed_with_runtime_dom_consumer(chunk, consumer);
        self.check_insertion()
    }

    /// Queue an entire write behind input already accepted by this parser.
    pub fn enqueue(
        &self,
        chunk: String,
        consumer: &mut impl ParserDomReadConsumer,
    ) -> Result<(), InvalidFragmentStreamReference> {
        self.check_reference(consumer)?;
        self.stream.append_to_end(chunk);
        Ok(())
    }

    pub fn has_pending_input(&self) -> bool {
        self.stream.has_pending_input()
    }

    /// Consume queued input through the next parser-owned handoff.
    pub fn pump_next<T>(
        &self,
        consumer: &mut T,
    ) -> Result<ParserPumpStep, InvalidFragmentStreamReference>
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        self.check_insertion()?;
        let outcome = self
            .stream
            .pump_next_parser_step_with_runtime_dom_consumer(usize::MAX, consumer);
        self.check_insertion()?;
        Ok(outcome.result)
    }

    pub fn prepare_script<T>(
        &self,
        request: ParserScriptPreparationRequest,
        consumer: &mut T,
    ) -> ParserScriptHandoff
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        self.stream
            .prepare_script_with_runtime_dom_consumer(request, consumer)
    }

    fn check_reference(
        &self,
        consumer: &mut impl ParserDomReadConsumer,
    ) -> Result<(), InvalidFragmentStreamReference> {
        if self
            .target
            .reference_child
            .is_some_and(|child| consumer.parent_node(child) != Some(self.target.parent))
        {
            self.state.invalid_reference.set(true);
        }
        self.check_insertion()
    }

    fn check_insertion(&self) -> Result<(), InvalidFragmentStreamReference> {
        if self.state.invalid_reference.get() {
            return Err(InvalidFragmentStreamReference);
        }
        Ok(())
    }

    pub fn close<T>(
        self,
        consumer: &mut T,
    ) -> Result<ParserFinishDiscoverySignals, InvalidFragmentStreamReference>
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        let signals = self.stream.finish_with_runtime_dom_consumer(consumer);
        if self.state.invalid_reference.get() {
            return Err(InvalidFragmentStreamReference);
        }
        Ok(signals)
    }
}

impl Default for ParserInputQueue {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(ParserInputState::default())))
    }
}

impl DocumentStream {
    fn new_text_document(target: ParserStreamHtmlTreeSinkTarget<'static>) -> Self {
        Self {
            inner: HtmlTreeSinkStream::from_target_with_scripting(target, false),
            input: RefCell::default(),
        }
    }

    fn new_parser_stream(final_url: Url, scripting_enabled: bool) -> Self {
        Self {
            inner: new_parser_stream_html_tree_sink_stream(final_url, scripting_enabled),
            input: RefCell::default(),
        }
    }

    fn new_live_document_root(
        final_url: Url,
        document_handle: NativeNodeId,
        scripting_enabled: bool,
        allow_declarative_shadow_roots: bool,
    ) -> Self {
        Self {
            inner: new_live_document_root_html_tree_sink_stream(
                final_url,
                document_handle,
                scripting_enabled,
                allow_declarative_shadow_roots,
            ),
            input: RefCell::default(),
        }
    }

    fn new_live_fragment_root(
        final_url: Url,
        fragment_handle: NativeNodeId,
        owner_document_handle: NativeNodeId,
        context: HtmlFragmentContext,
        runtime_dom_sinks: ParserRuntimeDomSinks,
        allow_declarative_shadow_roots: bool,
        scripting_enabled: bool,
    ) -> Self {
        Self {
            inner: new_live_fragment_root_html_tree_sink_stream(
                final_url,
                fragment_handle,
                owner_document_handle,
                context,
                runtime_dom_sinks,
                allow_declarative_shadow_roots,
                scripting_enabled,
            ),
            input: RefCell::default(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_parser_stream_backend_for_testing(&self) -> bool {
        true
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn new_scripting_enabled_parser_stream_for_testing(final_url: Url) -> Self {
        Self::new_parser_stream(final_url, true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn new_scripting_enabled_live_document_root_for_testing(
        final_url: Url,
        document_handle: NativeNodeId,
    ) -> Self {
        Self::new_live_document_root(final_url, document_handle, true, true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn new_live_fragment_root_for_testing<T>(
        final_url: Url,
        fragment_handle: NativeNodeId,
        owner_document_handle: NativeNodeId,
        context: HtmlFragmentContext,
        consumer: &mut T,
        allow_declarative_shadow_roots: bool,
        scripting_enabled: bool,
    ) -> Self
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
    {
        // SAFETY: this constructor consumes the erased callbacks while `consumer`
        // is borrowed and clears them before returning the DocumentStream.
        let runtime_dom_sinks =
            unsafe { ParserRuntimeDomSinks::from_consumer_without_element_creation(consumer) };
        Self::new_live_fragment_root(
            final_url,
            fragment_handle,
            owner_document_handle,
            context,
            runtime_dom_sinks,
            allow_declarative_shadow_roots,
            scripting_enabled,
        )
    }

    pub fn note_defined_autonomous_custom_element(&self, local_name: &str) {
        self.inner
            .note_defined_autonomous_custom_element(local_name);
    }

    pub fn drain_pending_custom_element_construction_handoffs(
        &self,
    ) -> Vec<ParserCustomElementConstructionHandoff> {
        self.inner
            .drain_pending_custom_element_construction_handoffs()
    }

    pub fn script_input_session(&self) -> ParserInputSession {
        self.inner.script_input_session()
    }

    /// Save the character-relative insertion point of a parser-connected script.
    /// Writes queued while a nested resource blocks parsing stay before this
    /// character, even while the tokenizer is parked in a deeper input frame.
    pub fn enter_script_input_context(&self) -> ParserInputContext {
        self.inner.enter_script_input_context()
    }

    pub fn take_next_script_input(&self) -> Option<String> {
        self.inner.take_next_script_input()
    }

    pub fn has_script_input(&self) -> bool {
        self.inner.has_script_input()
    }

    pub fn take_next_insertion_preload_input(&self) -> Option<String> {
        self.inner.take_next_insertion_preload_input()
    }

    pub fn take_processed_insertion_meta_csp_count(&self) -> usize {
        self.inner.take_processed_insertion_meta_csp_count()
    }

    pub fn feed(&self, chunk: &str) {
        self.inner.feed(chunk)
    }

    /// Feeds an inert document parser while retaining its tokenizer and tree
    /// builder state between writes. Scripts are not handed off for execution.
    pub fn feed_with_runtime_dom_consumer<T>(&self, chunk: &str, consumer: &mut T)
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        // SAFETY: the parser-step guard clears the callbacks before the
        // exclusively borrowed consumer leaves this call.
        let sinks = unsafe { ParserRuntimeDomSinks::from_consumer(consumer) };
        self.inner.enter_runtime_dom_sinks_parse_step(sinks);
        let step = RuntimeDomSinksParserStep { stream: self };
        step.feed(chunk);
    }

    fn feed_with_runtime_dom_consumer_without_element_creation<T>(
        &self,
        chunk: &str,
        consumer: &mut T,
    ) where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
    {
        // SAFETY: `consumer` stays exclusively borrowed for this call; the
        // parser-step Drop guard removes every erased callback before return.
        let sinks =
            unsafe { ParserRuntimeDomSinks::from_consumer_without_element_creation(consumer) };
        self.inner.enter_runtime_dom_sinks_parse_step(sinks);
        let step = RuntimeDomSinksParserStep { stream: self };
        step.feed(chunk);
    }

    /// Append decoded document input to the parser-owned end segment chain.
    ///
    /// The tokenizer only receives a bounded prefix when the owner pumps the
    /// parser.  Appending while a script or stylesheet blocks parsing therefore
    /// cannot advance the DOM commit frontier.
    pub fn append_to_end(&self, chunk: String) {
        if !chunk.is_empty() {
            self.input.borrow_mut().end_segments.push_back(chunk);
        }
    }

    /// Queue a buffered document in bounded UTF-8 segments. Split once here
    /// so each parser turn can take its segment without copying the suffix.
    pub fn append_buffered_html(&self, html: &str) {
        self.input
            .borrow_mut()
            .end_segments
            .extend(crate::html_chunks(html).map(str::to_owned));
    }

    /// Only yield between outer segments. A script insertion or tokenizer
    /// tail still belongs to the segment currently being processed.
    pub fn next_input_is_end_segment(&self) -> bool {
        !self.inner.has_script_input()
            && !self.inner.has_buffered_input()
            && !self.input.borrow().end_segments.is_empty()
    }

    /// Append input at the end of the currently active parser-inserted frame.
    ///
    /// This is used when a parser script has already inserted input and then
    /// continues writing while that input is blocked on a nested resource.
    /// The input must remain after the blocked frame's unconsumed tail rather
    /// than becoming a newer nested insertion.
    pub fn append_to_current_inserted_input(&self, chunk: &str) -> bool {
        self.inner.append_to_current_inserted_input(chunk)
    }

    /// Insert at the active token's insertion point without opening a script
    /// frame. A parser reaction appends after the current frame's unread tail.
    pub fn append_at_current_insertion_point(&self, chunk: &str) {
        self.inner.append_at_current_insertion_point(chunk);
    }

    pub fn has_pending_input(&self) -> bool {
        self.inner.has_script_input()
            || self.inner.has_buffered_input()
            || !self.input.borrow().end_segments.is_empty()
    }

    pub fn next_input_len(&self) -> usize {
        self.inner
            .next_script_input_len()
            .or_else(|| {
                self.inner
                    .has_buffered_input()
                    .then(|| self.inner.buffered_input_len())
            })
            .or_else(|| self.input.borrow().end_segments.front().map(String::len))
            .unwrap_or_default()
    }

    pub fn snapshot_pending_input(&self) -> String {
        let mut pending = self.inner.snapshot_script_input();
        pending.push_str(&self.inner.snapshot_buffered_input());
        for segment in &self.input.borrow().end_segments {
            pending.push_str(segment);
        }
        pending
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn queued_end_segment_count_for_testing(&self) -> usize {
        self.input.borrow().end_segments.len()
    }

    fn take_next_owned_input(&self, max_bytes: usize) -> (String, bool) {
        if let Some(input) = self.inner.take_next_script_input() {
            // One parser insertion is an atomic source segment. Splitting it
            // outside html5ever would let a remainder jump ahead of bytes the
            // tokenizer retained when it yielded on a script boundary.
            return (input, true);
        }

        if self.inner.has_buffered_input() {
            return (String::new(), false);
        }

        let Some(input) = self.input.borrow_mut().end_segments.pop_front() else {
            return (String::new(), false);
        };
        let (prefix, remainder) = split_parser_input_prefix(input, max_bytes);
        if let Some(remainder) = remainder {
            self.input.borrow_mut().end_segments.push_front(remainder);
        }
        (prefix, false)
    }

    pub fn pump_next_parser_step(&self, max_bytes: usize) -> ParserPumpOutcome {
        let (chunk, inserted_source) = self.take_next_owned_input(max_bytes);
        if inserted_source {
            self.inner.pump_parser_inserted_step(&chunk)
        } else {
            self.inner.pump_parser_step(&chunk)
        }
    }

    /// Feed parser input until either the current buffer is exhausted or the parser yields a
    /// concrete embedder control-flow boundary.
    ///
    /// This is the low-level surface the runtime needs for parser/script coordination:
    /// instead of slicing the original HTML string on `</script>` boundaries and hoping the next
    /// parser step will line up with script readiness, we drive html5ever one tokenizer run at a
    /// time and stop when the tree builder returns `TokenizerResult::Script(handle)` or when
    /// Moli-side parser state records another parser yield reason.
    ///
    /// Important constraints:
    /// - this method only exposes *when parser control should be yielded back to runtime*
    /// - it does not execute JS itself
    /// - any actual V8/isolate work still happens in the runtime coordination layer
    ///
    /// Returning `ParserPumpStep::Yield(reason)` means the parser has stopped before consuming
    /// following tokens. Script and custom-element yields transfer work to the runtime; a
    /// blocking-stylesheet yield only asks the runtime to retain and later resume this parser.
    /// No stylesheet ownership is transferred.
    ///
    /// Returning `ParserPumpStep::InputDrained` means:
    /// - the current input buffer has been consumed as far as html5ever can go for now
    /// - either there is no pending yield, or more bytes are needed before another boundary exists
    pub fn pump_parser_step(&self, chunk: &str) -> ParserPumpOutcome {
        self.inner.pump_parser_step(chunk)
    }

    #[cfg(test)]
    pub(crate) fn pump_parser_inserted_step(&self, chunk: &str) -> ParserPumpOutcome {
        self.inner.pump_parser_inserted_step(chunk)
    }

    pub fn pump_parser_step_with_runtime_dom_consumer<T>(
        &self,
        chunk: &str,
        consumer: &mut T,
    ) -> ParserPumpOutcome
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        // SAFETY: `consumer` stays exclusively borrowed for this call; the
        // parser-step Drop guard removes every erased callback before return.
        let sinks = unsafe { ParserRuntimeDomSinks::from_consumer(consumer) };
        self.pump_parser_step_with_runtime_dom_sinks(chunk, sinks)
    }

    /// Live document owners can execute JavaScript at a script boundary. Keep
    /// the offline parser's eager planning separate from that runtime boundary.
    pub fn defer_script_preparation_to_owner(&mut self) {
        self.inner.defer_script_preparation_to_owner();
    }

    pub fn prepare_script_with_runtime_dom_consumer<T>(
        &self,
        request: ParserScriptPreparationRequest,
        consumer: &mut T,
    ) -> ParserScriptHandoff
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        // SAFETY: the owner remains borrowed until the guard clears the scoped
        // callbacks. Preparation only reads the DOM; it never executes script.
        let sinks = unsafe { ParserRuntimeDomSinks::from_consumer(consumer) };
        self.inner.enter_runtime_dom_sinks_parse_step(sinks);
        let step = RuntimeDomSinksParserStep { stream: self };
        step.stream.inner.prepare_script(request)
    }

    pub fn pump_next_parser_step_with_runtime_dom_consumer<T>(
        &self,
        max_bytes: usize,
        consumer: &mut T,
    ) -> ParserPumpOutcome
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        // SAFETY: `consumer` stays exclusively borrowed for this call; the
        // parser-step Drop guard removes every erased callback before return.
        let sinks = unsafe { ParserRuntimeDomSinks::from_consumer(consumer) };
        self.inner.enter_runtime_dom_sinks_parse_step(sinks);
        let step = RuntimeDomSinksParserStep { stream: self };
        step.pump_next_parser_step(max_bytes)
    }

    pub fn pump_parser_step_with_runtime_dom_consumer_without_element_creation<T>(
        &self,
        chunk: &str,
        consumer: &mut T,
    ) -> ParserPumpOutcome
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
    {
        // SAFETY: `consumer` stays exclusively borrowed for this call; the
        // parser-step Drop guard removes every erased callback before return.
        let sinks =
            unsafe { ParserRuntimeDomSinks::from_consumer_without_element_creation(consumer) };
        self.pump_parser_step_with_runtime_dom_sinks(chunk, sinks)
    }

    pub fn pump_parser_step_with_runtime_dom_consumers<T, E>(
        &self,
        chunk: &str,
        consumer: &mut T,
        element_consumer: &mut E,
    ) -> ParserPumpOutcome
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
        E: ParserElementCreationConsumer,
    {
        // SAFETY: both consumers stay exclusively and independently borrowed
        // until the parser-step Drop guard removes every erased callback.
        let sinks = unsafe { ParserRuntimeDomSinks::from_consumers(consumer, element_consumer) };
        self.pump_parser_step_with_runtime_dom_sinks(chunk, sinks)
    }

    fn pump_parser_step_with_runtime_dom_sinks(
        &self,
        chunk: &str,
        sinks: ParserRuntimeDomSinks,
    ) -> ParserPumpOutcome {
        self.inner.enter_runtime_dom_sinks_parse_step(sinks);
        let step = RuntimeDomSinksParserStep { stream: self };
        step.pump_parser_step(chunk)
    }

    pub fn pump_parser_inserted_step_with_runtime_dom_consumer<T>(
        &self,
        chunk: &str,
        consumer: &mut T,
    ) -> ParserPumpOutcome
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        // SAFETY: `consumer` stays exclusively borrowed for this call; the
        // parser-step Drop guard removes every erased callback before return.
        let sinks = unsafe { ParserRuntimeDomSinks::from_consumer(consumer) };
        self.pump_parser_inserted_step_with_runtime_dom_sinks(chunk, sinks)
    }

    fn pump_parser_inserted_step_with_runtime_dom_sinks(
        &self,
        chunk: &str,
        sinks: ParserRuntimeDomSinks,
    ) -> ParserPumpOutcome {
        self.inner.enter_runtime_dom_sinks_parse_step(sinks);
        let step = RuntimeDomSinksParserStep { stream: self };
        step.pump_parser_inserted_step(chunk)
    }

    pub fn finish_with_runtime_dom_consumer<T>(
        self,
        consumer: &mut T,
    ) -> ParserFinishDiscoverySignals
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        // SAFETY: `consumer` stays exclusively borrowed for this call. A normal
        // finish consumes the parser and its bundle; the Drop guard clears the
        // bundle if finish unwinds before consumption.
        let sinks = unsafe { ParserRuntimeDomSinks::from_consumer(consumer) };
        self.finish_with_runtime_dom_sinks(sinks)
    }

    pub fn finish_with_runtime_dom_consumer_without_element_creation<T>(
        self,
        consumer: &mut T,
    ) -> ParserFinishDiscoverySignals
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
    {
        // SAFETY: `consumer` stays exclusively borrowed for this call. The
        // finish guard clears the callbacks if parser finalization unwinds.
        let sinks =
            unsafe { ParserRuntimeDomSinks::from_consumer_without_element_creation(consumer) };
        self.finish_with_runtime_dom_sinks(sinks)
    }

    fn finish_with_runtime_dom_sinks(
        self,
        sinks: ParserRuntimeDomSinks,
    ) -> ParserFinishDiscoverySignals {
        self.inner.enter_runtime_dom_sinks_parse_step(sinks);
        let mut finish = RuntimeDomSinksParserFinish { stream: Some(self) };
        finish.finish()
    }

    pub fn with_stylesheet_blocking_read_view<R>(
        &self,
        f: impl FnOnce(&dyn moli_stylesheet_blocking::StylesheetBlockingReadView) -> R,
    ) -> R {
        self.inner.with_stylesheet_blocking_read_view(f)
    }

    pub fn snapshot_parser_stream_document(&self) -> ParserStreamDocumentSnapshot {
        ParserStreamDocumentSnapshot(self.inner.snapshot_parser_stream_document())
    }

    pub fn snapshot_parser_stream_dom_host(&self) -> DomHost {
        self.inner.snapshot_parser_stream_dom_host()
    }

    pub fn take_parser_stream_custom_element_registry_associations(
        &self,
    ) -> Vec<ParserCustomElementRegistryAssociation> {
        self.inner
            .take_parser_stream_custom_element_registry_associations()
    }

    pub fn take_parser_stream_dom_host(&self) -> DomHost {
        self.inner.take_parser_stream_dom_host()
    }

    pub fn restore_parser_stream_dom_host(&self, dom_host: DomHost) {
        self.inner.restore_parser_stream_dom_host(dom_host);
    }

    pub fn with_parser_stream_dom_host_for_bootstrap<R>(
        &self,
        f: impl FnOnce(DomHost) -> std::result::Result<R, Box<(anyhow::Error, DomHost)>>,
    ) -> anyhow::Result<R> {
        let bootstrap_document = self.inner.take_parser_stream_dom_host();
        match f(bootstrap_document) {
            Ok(result) => Ok(result),
            Err(error) => {
                let (error, bootstrap_document) = *error;
                self.inner
                    .restore_parser_stream_dom_host(bootstrap_document);
                Err(error)
            }
        }
    }

    pub fn replace_parser_stream_document_from_snapshot(
        &self,
        document: ParserStreamDocumentSnapshot,
    ) {
        self.inner.replace_parser_stream_document(document.into())
    }

    pub fn drain_ready_parser_scripts(&self) -> Vec<NativeNodeId> {
        self.inner.drain_ready_parser_scripts()
    }

    pub fn drain_discovered_async_prefetch_candidates(&self) -> Vec<NativeNodeId> {
        self.inner.drain_discovered_async_prefetch_candidates()
    }

    pub fn drain_discovered_preload_link_candidates(&self) -> Vec<NativeNodeId> {
        self.inner.drain_discovered_preload_link_candidates()
    }

    pub fn drain_discovered_parser_meta_csp_candidates(&self) -> Vec<NativeNodeId> {
        self.inner.drain_discovered_parser_meta_csp_candidates()
    }

    pub fn mark_script_already_started(&self, node_id: NativeNodeId) {
        // The streaming parser and the live runtime intentionally share DOM snapshots during
        // parse-time execution. When runtime code claims ownership of a parser-discovered script
        // without executing it immediately (phase 2 `defer` / external `async`), we still need
        // the parser-side DOM to remember that claim. Otherwise `finish()` would hand back a
        // snapshot where the same script still looks fresh, and the later whole-document planner
        // would rediscover and execute it a second time.
        self.inner.mark_script_already_started(node_id)
    }

    pub fn finish(self) -> NativeDom {
        self.inner.finish()
    }

    pub fn finish_dom_host(self) -> DomHost {
        self.inner.finish_dom_host()
    }
}

struct RuntimeDomSinksParserStep<'a> {
    stream: &'a DocumentStream,
}

impl RuntimeDomSinksParserStep<'_> {
    fn feed(&self, chunk: &str) {
        self.stream.inner.feed(chunk);
    }

    fn pump_parser_step(&self, chunk: &str) -> ParserPumpOutcome {
        self.stream.pump_parser_step(chunk)
    }

    fn pump_parser_inserted_step(&self, chunk: &str) -> ParserPumpOutcome {
        self.stream.inner.pump_parser_inserted_step(chunk)
    }

    fn pump_next_parser_step(&self, max_bytes: usize) -> ParserPumpOutcome {
        self.stream.pump_next_parser_step(max_bytes)
    }
}

use crate::input_prefix::split_parser_input_prefix;

impl Drop for RuntimeDomSinksParserStep<'_> {
    fn drop(&mut self) {
        self.stream.inner.clear_runtime_dom_sinks_after_parse_step();
    }
}

struct RuntimeDomSinksParserFinish {
    stream: Option<DocumentStream>,
}

impl RuntimeDomSinksParserFinish {
    fn finish(&mut self) -> ParserFinishDiscoverySignals {
        if let Some(stream) = self.stream.take() {
            stream.inner.finish_live_runtime_dom_sink_parser()
        } else {
            ParserFinishDiscoverySignals::default()
        }
    }
}

impl Drop for RuntimeDomSinksParserFinish {
    fn drop(&mut self) {
        if let Some(stream) = &mut self.stream {
            stream.inner.clear_runtime_dom_sinks_after_parse_step();
        }
    }
}

impl ParserStreamDocumentSnapshot {
    pub fn into_document(self) -> NativeDom {
        self.0
    }

    pub(crate) fn native_dom(&self) -> &NativeDom {
        &self.0
    }

    pub fn nodes(&self) -> NativeDomNodes<'_> {
        self.0.nodes()
    }

    pub fn final_url(&self) -> Option<&url::Url> {
        self.0.final_url()
    }

    pub fn document_base_url(&self) -> Option<url::Url> {
        self.0
            .document()
            .map(|document| document.base_url().clone())
    }

    pub fn parse_errors(&self) -> &[String] {
        self.0.parse_errors()
    }

    pub fn document_node_id(&self) -> NativeNodeId {
        self.0.document_node_id()
    }

    pub fn document_body_handle(&self) -> Option<NativeNodeId> {
        self.0.document_body_handle()
    }

    pub fn node(&self, node_id: NativeNodeId) -> Option<&Node> {
        self.0.node(node_id)
    }

    pub fn child_ids(&self, node_id: NativeNodeId) -> impl Iterator<Item = NativeNodeId> + '_ {
        self.0.child_ids(node_id)
    }

    pub fn stylesheet_candidate_handles_before_in_tree_scope(
        &self,
        tree_scope: NativeNodeId,
        stop_at: Option<NativeNodeId>,
    ) -> Vec<NativeNodeId> {
        self.0
            .stylesheet_candidate_handles_before_in_tree_scope(tree_scope, stop_at)
    }

    pub fn text_content(&self, node_id: NativeNodeId) -> Option<String> {
        self.0.text_content(node_id)
    }

    pub(crate) fn child_text_content(&self, node_id: NativeNodeId) -> String {
        self.0.child_text_content(node_id)
    }

    pub fn elements_by_tag_name(
        &self,
        root: NativeNodeId,
        tag_name: &str,
        include_root: bool,
    ) -> Vec<NativeNodeId> {
        self.0.elements_by_tag_name(root, tag_name, include_root)
    }

    pub fn script_handles(&self) -> Vec<NativeNodeId> {
        self.0.script_handles()
    }

    pub fn document_order_script_handles(&self) -> Vec<NativeNodeId> {
        self.0.document_order_script_handles()
    }

    pub fn script_src(&self, node_id: NativeNodeId) -> Option<&str> {
        self.0.script_src(node_id)
    }

    pub fn script_text(&self, node_id: NativeNodeId) -> Option<String> {
        self.0.script_text(node_id)
    }

    pub fn node_is_parser_created(&self, node_id: NativeNodeId) -> bool {
        self.0
            .node(node_id)
            .is_some_and(|node| node.flags().parser_created())
    }

    pub fn mark_script_already_started(&mut self, node_id: NativeNodeId) -> bool {
        self.0
            .node_mut(node_id)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.set_script_already_started(true))
    }
}

impl From<NativeDom> for ParserStreamDocumentSnapshot {
    fn from(document: NativeDom) -> Self {
        Self(document)
    }
}

impl From<ParserStreamDocumentSnapshot> for NativeDom {
    fn from(snapshot: ParserStreamDocumentSnapshot) -> Self {
        snapshot.0
    }
}

impl ParserInputQueue {
    pub fn session(&self) -> ParserInputSession {
        ParserInputSession(self.0.clone())
    }

    pub fn take_next_script_input(&self) -> Option<String> {
        self.0
            .borrow_mut()
            .script_input_queue
            .pop_front()
            .filter(|html| !html.is_empty())
    }

    pub fn next_script_input_len(&self) -> Option<usize> {
        self.0.borrow().script_input_queue.front().map(String::len)
    }

    pub fn snapshot_script_input(&self) -> String {
        self.0
            .borrow()
            .script_input_queue
            .iter()
            .fold(String::new(), |mut input, segment| {
                input.push_str(segment);
                input
            })
    }

    pub fn has_script_input(&self) -> bool {
        !self.0.borrow().script_input_queue.is_empty()
    }

    pub fn take_next_insertion_preload_input(&self) -> Option<String> {
        self.0
            .borrow_mut()
            .insertion_preload_queue
            .pop_front()
            .filter(|html| !html.is_empty())
    }

    pub fn take_processed_insertion_meta_csp_count(&self) -> usize {
        std::mem::take(&mut self.0.borrow_mut().processed_insertion_meta_csp_count)
    }
}

impl ParserInputSession {
    pub fn enqueue_script_input_html(&self, html: String) {
        if html.is_empty() {
            return;
        }
        let mut state = self.0.borrow_mut();
        if let Some(tail) = state.script_input_queue.back_mut() {
            tail.push_str(&html);
        } else {
            state.script_input_queue.push_back(html);
        }
    }

    pub fn take_next_script_input_html(&self) -> Option<String> {
        self.0
            .borrow_mut()
            .script_input_queue
            .pop_front()
            .filter(|html| !html.is_empty())
    }

    pub(super) fn enter_pending_context(
        &self,
        insertion_point: Rc<BufferQueue>,
    ) -> ParserInputContext {
        self.0.borrow_mut().pending_stack.push(PendingScriptInput {
            insertion_point,
            html: String::new(),
        });
        ParserInputContext {
            session: self.clone(),
        }
    }

    /// Queue a write made by the current script while tokenization is blocked.
    /// The script's saved insertion point, rather than the blocked script's
    /// current tokenizer frame, determines where these characters belong.
    pub fn append_to_current_script_input(&self, html: &str) -> bool {
        let mut state = self.0.borrow_mut();
        let Some(current) = state.pending_stack.last_mut() else {
            return false;
        };
        current.html.push_str(html);
        true
    }

    pub fn enqueue_script_input_preload_html(&self, html: String) {
        if html.is_empty() {
            return;
        }
        let mut state = self.0.borrow_mut();
        if let Some(tail) = state.insertion_preload_queue.back_mut() {
            tail.push_str(&html);
        } else {
            state.insertion_preload_queue.push_back(html);
        }
    }

    pub fn note_processed_insertion_meta_csp(&self, count: usize) {
        let mut state = self.0.borrow_mut();
        state.processed_insertion_meta_csp_count = state
            .processed_insertion_meta_csp_count
            .saturating_add(count);
    }

    pub fn take_current_script_input_html(&self) -> String {
        self.0
            .borrow_mut()
            .pending_stack
            .last_mut()
            .map(|current| std::mem::take(&mut current.html))
            .unwrap_or_default()
    }

    fn flush_and_pop_pending_context(&self) {
        let pending = self
            .0
            .borrow_mut()
            .pending_stack
            .pop()
            .expect("parser script input context must exit in stack order");
        pending
            .insertion_point
            .push_front(StrTendril::from(pending.html));
    }
}

impl ParserInputContext {
    pub fn session(&self) -> ParserInputSession {
        self.session.clone()
    }
}

impl Drop for ParserInputContext {
    fn drop(&mut self) {
        self.session.flush_and_pop_pending_context();
    }
}

impl ParseHandle {
    pub(super) fn new(node_id: NativeNodeId, element_name: Option<QualName>) -> Self {
        Self {
            identity: ParseHandleIdentity::DomNode(node_id),
            element_name,
            parser_flags: ParserElementFlags::default(),
        }
    }

    pub(super) fn new_synthetic_fragment_context(element_name: QualName) -> Self {
        Self {
            identity: ParseHandleIdentity::SyntheticFragmentContext,
            element_name: Some(element_name),
            parser_flags: ParserElementFlags::default(),
        }
    }

    pub(super) fn new_element(
        node_id: NativeNodeId,
        element_name: QualName,
        parser_flags: ParserElementFlags,
    ) -> Self {
        Self {
            identity: ParseHandleIdentity::DomNode(node_id),
            element_name: Some(element_name),
            parser_flags,
        }
    }

    pub(super) fn dom_node_id(&self) -> Option<NativeNodeId> {
        match self.identity {
            ParseHandleIdentity::DomNode(node_id) => Some(node_id),
            ParseHandleIdentity::SyntheticFragmentContext
            | ParseHandleIdentity::SyntheticFragmentRoot(_) => None,
        }
    }

    pub(super) fn insertion_parent_id(&self) -> NativeNodeId {
        match self.identity {
            ParseHandleIdentity::SyntheticFragmentRoot(fragment) => fragment,
            _ => self.node_id(),
        }
    }

    fn is_script_element(&self) -> bool {
        self.element_name.as_ref().is_some_and(|name| {
            AsRef::<str>::as_ref(&name.local) == "script"
                && matches!(
                    AsRef::<str>::as_ref(&name.ns),
                    "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
                )
        })
    }

    pub(super) fn node_id(&self) -> NativeNodeId {
        self.dom_node_id()
            .expect("parser operation requires a real DOM node handle")
    }
}

impl PartialEq for ParseHandle {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}

impl Eq for ParseHandle {}

impl<'host> DocumentSink<'host> {
    pub(super) fn mark_source_positions_unknown(&self) {
        self.source_positions_known.set(false);
        self.current_tag_position.set(None);
        self.set_source_position(ParserSourcePosition::UNKNOWN);
    }

    pub(super) fn replace_current_tag_position(
        &self,
        position: Option<ParserSourcePosition>,
    ) -> Option<ParserSourcePosition> {
        let previous = self.current_tag_position.replace(position);
        if let Some(position) = position {
            // TreeBuilder only forwards a line when it changes. Update the
            // target here as well so two tags on one line retain their columns.
            self.set_source_position(position);
        }
        previous
    }

    fn set_source_position(&self, position: ParserSourcePosition) {
        let position = if self.source_positions_known.get() {
            position
        } else {
            ParserSourcePosition::UNKNOWN
        };
        self.target
            .borrow_mut()
            .set_current_position(position.line, position.column);
    }

    fn mutate_target(
        &self,
        mutation: impl FnOnce(&mut ParserStreamHtmlTreeSinkTarget) -> ParserMutationEffectDelivery,
    ) {
        self.flush_pending_text();
        let (delivery, streaming_fragment) = {
            let mut target = self.target.borrow_mut();
            if target.fragment_insertion_stopped() {
                return;
            }
            self.committed_dom_mutations.set(true);
            (mutation(&mut target), target.is_streaming_fragment())
        };
        delivery.consume();
        if streaming_fragment {
            // An insertion reaction can abort or append to the stream while
            // the tree builder is still processing this token.
            let _ = self.finish_parser_dom_mutations();
        }
        // Reentrant parsing may consume the inner token's commit flag. This
        // operation still belongs to the outer token's callback boundary.
        self.committed_dom_mutations.set(true);
    }

    pub(super) fn update_html_parser_open_elements(&self, elements: &[ParseHandle]) {
        self.target.borrow().update_html_parser_open_elements(
            &mut elements.iter().filter_map(ParseHandle::dom_node_id),
        );
    }

    pub(super) fn finish_parser_dom_mutations(&self) -> std::ops::ControlFlow<()> {
        // Do not retain the target borrow while invoking JavaScript. The tree
        // builder calls this after updating its open-element stack, so nested
        // document.write() sees the completed token's insertion state.
        let finish = self.target.borrow().mutation_finisher();
        finish.map_or(std::ops::ControlFlow::Continue(()), |finish| finish())?;
        let target = self.target.borrow();
        if target.fragment_insertion_stopped() {
            return std::ops::ControlFlow::Break(());
        }
        std::ops::ControlFlow::Continue(())
    }

    pub(super) fn fragment_abort_requested(&self) -> bool {
        self.target.borrow().fragment_abort_requested()
    }

    pub(super) fn take_committed_dom_mutations(&self) -> bool {
        self.committed_dom_mutations.replace(false)
    }

    pub(super) fn for_live_fragment(target: ParserStreamHtmlTreeSinkTarget<'host>) -> Self {
        Self {
            pending_fragment_root: Cell::new(Some(target.parser_root_node_id())),
            ..Self::new(target)
        }
    }

    pub(super) fn new(target: ParserStreamHtmlTreeSinkTarget<'host>) -> Self {
        Self {
            target: RefCell::new(target),
            pending_fragment_root: Cell::new(None),
            pending_text: RefCell::new(None),
            committed_dom_mutations: Cell::new(false),
            source_positions_known: Cell::new(true),
            current_tag_position: Cell::new(None),
            current_script_nonceable: Cell::new(None),
            html4_empty_system_id_quirks_override_pending: Cell::new(false),
        }
    }

    pub(super) fn replace_current_script_nonceable(&self, nonceable: Option<bool>) -> Option<bool> {
        self.current_script_nonceable.replace(nonceable)
    }

    pub(super) fn snapshot_parser_stream_document(&self) -> NativeDom {
        self.flush_pending_text();
        self.target.borrow().snapshot_parser_stream_document()
    }

    pub(super) fn snapshot_parser_stream_dom_host(&self) -> DomHost {
        self.flush_pending_text();
        self.target.borrow().snapshot_parser_stream_dom_host()
    }

    pub(super) fn take_parser_stream_custom_element_registry_associations(
        &self,
    ) -> Vec<ParserCustomElementRegistryAssociation> {
        self.target
            .borrow_mut()
            .take_parser_stream_custom_element_registry_associations()
    }

    pub(super) fn take_parser_stream_dom_host(&self) -> DomHost {
        self.flush_pending_text();
        self.target.borrow_mut().take_parser_stream_document()
    }

    pub(super) fn restore_parser_stream_dom_host(&self, dom_host: DomHost) {
        self.target
            .borrow_mut()
            .restore_parser_stream_dom_host(dom_host);
    }

    pub(super) fn enter_runtime_dom_sinks_parse_step(&self, sinks: ParserRuntimeDomSinks) {
        self.target
            .borrow_mut()
            .enter_runtime_dom_sinks_parse_step(sinks);
    }

    pub(super) fn install_sanitizer(
        &self,
        config: Box<crate::HtmlSanitizer>,
        inert_document: NativeNodeId,
    ) {
        self.target
            .borrow_mut()
            .install_sanitizer(config, inert_document);
    }

    pub(super) fn set_fragment_insertion(&self, insertion: FragmentInsertion) {
        self.target.borrow_mut().set_fragment_insertion(insertion);
    }

    pub(super) fn fragment_insertion_hooks() -> FragmentInsertionHooks<ParseHandle, Self> {
        FragmentInsertionHooks {
            prepare_element: |sink, location| {
                sink.flush_pending_text();
                sink.target.borrow_mut().prepare_fragment_element(location);
            },
            move_node: |sink, location, child| {
                let mut moved = false;
                sink.mutate_target(|target| {
                    let (did_move, delivery) = target.move_fragment_node(location, child);
                    moved = did_move;
                    delivery
                });
                moved && !sink.target.borrow().fragment_insertion_stopped()
            },
        }
    }

    pub(super) fn clear_runtime_dom_sinks_after_parse_step(&self) {
        // A failed pump must not replay uncommitted writes using a later
        // owner's scoped callbacks. Successful pumps flush before returning.
        self.pending_text.borrow_mut().take();
        self.committed_dom_mutations.set(false);
        self.target
            .borrow_mut()
            .clear_runtime_dom_sinks_after_parse_step()
    }

    pub(super) fn borrow_target(&self) -> Ref<'_, ParserStreamHtmlTreeSinkTarget<'host>> {
        self.target.borrow()
    }

    pub(super) fn replace_parser_stream_document(&self, document: NativeDom) {
        self.pending_text.borrow_mut().take();
        self.committed_dom_mutations.set(false);
        self.target
            .borrow_mut()
            .replace_parser_stream_document(document);
    }

    pub(super) fn drain_ready_parser_scripts(&self) -> Vec<NativeNodeId> {
        self.target.borrow_mut().drain_ready_parser_scripts()
    }

    pub(super) fn drain_discovered_async_prefetch_candidates(&self) -> Vec<NativeNodeId> {
        self.target
            .borrow_mut()
            .drain_discovered_async_prefetch_candidates()
    }

    pub(super) fn drain_discovered_preload_link_candidates(&self) -> Vec<NativeNodeId> {
        self.target
            .borrow_mut()
            .drain_discovered_preload_link_candidates()
    }

    pub(super) fn drain_discovered_parser_meta_csp_candidates(&self) -> Vec<NativeNodeId> {
        self.target
            .borrow_mut()
            .drain_discovered_parser_meta_csp_candidates()
    }

    pub(super) fn note_defined_autonomous_custom_element(&self, local_name: &str) {
        self.target
            .borrow_mut()
            .note_defined_autonomous_custom_element(local_name);
    }

    pub(super) fn drain_pending_custom_element_construction_handoffs(
        &self,
    ) -> Vec<ParserCustomElementConstructionHandoff> {
        self.target
            .borrow_mut()
            .drain_pending_custom_element_construction_handoffs()
    }

    pub(super) fn pending_custom_element_construction_handoff_placeholder(
        &self,
    ) -> Option<NativeNodeId> {
        self.target
            .borrow()
            .front_pending_custom_element_construction_handoff()
            .map(|handoff| handoff.placeholder)
    }

    pub(super) fn pop_pending_custom_element_construction_handoff(
        &self,
    ) -> Option<ParserCustomElementConstructionHandoff> {
        self.target
            .borrow_mut()
            .pop_pending_custom_element_construction_handoff()
    }

    pub(super) fn pending_blocking_stylesheet_pause(&self) -> Option<NativeNodeId> {
        self.target
            .borrow()
            .front_pending_blocking_stylesheet_pause()
    }

    pub(super) fn pop_pending_blocking_stylesheet_pause(&self) -> Option<NativeNodeId> {
        self.target
            .borrow_mut()
            .pop_pending_blocking_stylesheet_pause()
    }

    pub(super) fn finish_construction(&self) {
        self.flush_pending_text();
        self.target.borrow().finish_construction();
    }

    pub(super) fn begin_tree_builder_finish(&self, unclosed_form_controls: &[NativeNodeId]) {
        self.target
            .borrow_mut()
            .begin_tree_builder_finish(unclosed_form_controls);
    }

    pub(super) fn mark_open_fragment_scripts_already_started(&self) {
        self.target
            .borrow_mut()
            .mark_open_fragment_scripts_already_started();
    }

    pub(super) fn drain_discovered_stylesheet_inputs(
        &self,
    ) -> Vec<DocumentOwnedStylesheetDiscoveryInput> {
        self.target
            .borrow_mut()
            .drain_discovered_stylesheet_inputs()
    }

    pub(super) fn captured_blocking_stylesheet_signatures(
        &self,
    ) -> HashSet<DocumentBlockingStylesheetSignature> {
        self.target
            .borrow()
            .captured_blocking_stylesheet_signatures()
    }

    pub(super) fn note_foreign_end_tag_processed(&self, local_name: &str) -> Option<NativeNodeId> {
        self.target
            .borrow_mut()
            .note_foreign_end_tag_processed(local_name)
    }

    pub(super) fn note_self_closing_foreign_element_processed(
        &self,
        local_name: &str,
    ) -> Option<NativeNodeId> {
        self.target
            .borrow_mut()
            .note_self_closing_foreign_element_processed(local_name)
    }

    pub(super) fn mark_script_already_started(&self, node_id: NativeNodeId) {
        self.target
            .borrow_mut()
            .mark_script_already_started(node_id);
    }
}

impl DocumentSink<'_> {
    fn parser_node_parent(&self, node: &ParseHandle) -> Option<ParseHandle> {
        self.target.borrow().current_parent(node.dom_node_id()?)
    }

    /// A fragment parser starts with the nearest HTML form in the context's
    /// inclusive ancestors. Use DOM parents so fragment and shadow roots stop
    /// the walk, even when their hosts are inside a form.
    pub(super) fn fragment_form(&self, context: &ParseHandle) -> Option<ParseHandle> {
        let name = QualName::new(None, html5ever::ns!(html), html5ever::local_name!("form"));
        if context.element_name.as_ref() == Some(&name) {
            return Some(context.clone());
        }
        let mut node = context.dom_node_id()?;
        let target = self.target.borrow();
        loop {
            node = target.read_parent_node(node)?;
            if target.read_is_html_element_named(node, "form") {
                return Some(ParseHandle::new(node, Some(name)));
            }
        }
    }

    pub(super) fn sanitization() -> html5ever::tree_builder::Sanitization<ParseHandle, Self> {
        html5ever::tree_builder::Sanitization {
            element_action: |sink, element| {
                sink.target
                    .borrow()
                    .sanitizer_action(element.insertion_parent_id())
            },
            allows_attribute: |sink, element, attr| {
                sink.target
                    .borrow()
                    .sanitizer_allows_attribute(element, attr)
            },
            parent_node: Self::parser_node_parent,
            has_redirect: |sink, element| {
                sink.target
                    .borrow()
                    .has_sanitizer_redirect(element.insertion_parent_id())
            },
            redirect: |sink, element, parent, reference| {
                sink.flush_pending_text();
                sink.target.borrow_mut().redirect_sanitized_insertions(
                    element.node_id(),
                    parent.insertion_parent_id(),
                    reference.map(ParseHandle::node_id),
                );
            },
        }
    }

    pub(super) fn content_patching() -> html5ever::tree_builder::ContentPatching<ParseHandle, Self>
    {
        html5ever::tree_builder::ContentPatching {
            parent_node: Self::parser_node_parent,
            is_html_template: |sink, node| {
                node.dom_node_id().is_some_and(|id| {
                    sink.target
                        .borrow()
                        .read_is_html_element_named(id, "template")
                })
            },
            prepare: Self::prepare_content_patch,
            insertion_location: |sink, template| {
                sink.target
                    .borrow_mut()
                    .content_patch_insertion_location(template.dom_node_id()?)
            },
            finish: Self::finish_content_patch,
        }
    }

    fn prepare_content_patch(
        &self,
        template: &ParseHandle,
        scope: &ParseHandle,
        scope_is_open: bool,
        name: &str,
        fragment_context: Option<&ParseHandle>,
    ) -> Option<Namespace> {
        let template = template.dom_node_id()?;
        self.flush_pending_text();
        let (nodes, _guard, namespace) = self.target.borrow_mut().prepare_content_patch(
            template,
            scope.insertion_parent_id(),
            scope_is_open,
            name,
            fragment_context.and_then(|context| context.element_name.as_ref()),
        )?;
        for node in nodes {
            self.mutate_target(|target| target.remove_from_parent(node));
            // A removed iframe can dispatch pagehide and move later siblings.
            // Deliver each removal before continuing through the captured range.
            if self.finish_parser_dom_mutations().is_break() {
                break;
            }
        }
        Some(namespace)
    }

    fn finish_content_patch(&self, template: &ParseHandle) {
        let Some(template) = template.dom_node_id() else {
            return;
        };
        let markers = self.target.borrow().content_patch_markers(template);
        if let Some((start, end)) = markers {
            for marker in std::iter::once(start).chain(end) {
                self.mutate_target(|target| target.remove_from_parent(marker));
            }
        }
    }
}

impl<'host> TreeSink for DocumentSink<'host> {
    type Handle = ParseHandle;
    type Output = ParserStreamHtmlTreeSinkTarget<'host>;
    type ElemName<'a>
        = &'a QualName
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        self.flush_pending_text();
        let target = self.target.into_inner();
        target.finish_construction();
        target
    }

    fn parse_error(&self, err: Cow<'static, str>) {
        self.target.borrow_mut().push_parse_error(err.into_owned());
    }

    fn get_document(&self) -> Self::Handle {
        self.target.borrow().document_handle()
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        // html5ever 0.39 distinguishes `Some("")` from a missing system ID
        // when selecting HTML 4.01 limited-quirks mode. The HTML Standard now
        // puts both in quirks mode. Keep the token and its parse-error state
        // intact, and only correct the mode reported immediately after the
        // initial doctype callback.
        let mode = if self
            .html4_empty_system_id_quirks_override_pending
            .replace(false)
            && mode == QuirksMode::LimitedQuirks
        {
            QuirksMode::Quirks
        } else {
            mode
        };
        self.target.borrow_mut().set_html_quirks_mode(mode);
    }

    fn same_node(&self, left: &Self::Handle, right: &Self::Handle) -> bool {
        left == right
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        target
            .element_name
            .as_ref()
            .expect("html5ever requested the name of a non-element node")
    }

    fn is_mathml_annotation_xml_integration_point(&self, target: &Self::Handle) -> bool {
        target.parser_flags.mathml_annotation_xml_integration_point
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        flags: ElementFlags,
    ) -> Self::Handle {
        // TreeBuilder::new_for_fragment creates exactly one attribute-free
        // HTML root synchronously, before it processes any user input.
        if let Some(fragment) = self.pending_fragment_root.take() {
            assert_eq!(name.ns, html5ever::ns!(html));
            assert_eq!(name.local, html5ever::local_name!("html"));
            assert!(attrs.is_empty());
            return ParseHandle {
                identity: ParseHandleIdentity::SyntheticFragmentRoot(fragment),
                element_name: Some(name),
                parser_flags: ParserElementFlags::default(),
            };
        }
        // Custom-element construction can observe or reenter the parser.
        self.flush_pending_text();
        self.committed_dom_mutations.set(true);
        let element = self.target.borrow_mut().create_element(
            name,
            attrs,
            flags,
            self.current_script_nonceable.get(),
        );
        self.committed_dom_mutations.set(true);
        element
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        self.target.borrow_mut().create_comment(text.to_string())
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Self::Handle {
        self.target
            .borrow_mut()
            .create_processing_instruction(target.to_string(), data.to_string())
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        let parent_id = parent.insertion_parent_id();
        match child {
            NodeOrText::AppendNode(ParseHandle {
                identity: ParseHandleIdentity::SyntheticFragmentRoot(fragment),
                ..
            }) => debug_assert_eq!(parent_id, fragment),
            NodeOrText::AppendText(text) => {
                let point = self.target.borrow_mut().text_insertion_point(parent_id);
                self.buffer_text(point, &text);
            }
            child => self.mutate_target(|target| target.append(parent_id, child)),
        }
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, child: NodeOrText<Self::Handle>) {
        match child {
            NodeOrText::AppendText(text) => {
                let point = self
                    .target
                    .borrow_mut()
                    .text_insertion_point_before_sibling(sibling.node_id());
                if let Some(point) = point {
                    self.buffer_text(point, &text);
                }
            }
            child => {
                self.mutate_target(|target| target.append_before_sibling(sibling.node_id(), child))
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        match child {
            NodeOrText::AppendText(text) => {
                let point = self
                    .target
                    .borrow_mut()
                    .text_insertion_point_based_on_parent_node(
                        element.node_id(),
                        prev_element.insertion_parent_id(),
                    );
                self.buffer_text(point, &text);
            }
            child => self.mutate_target(|target| {
                target.append_based_on_parent_node(
                    element.node_id(),
                    prev_element.insertion_parent_id(),
                    child,
                )
            }),
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        // TreeSink receives an empty tendril for both a missing and an explicit
        // empty system identifier. Those cases intentionally share the same
        // quirks-mode outcome for these two HTML 4.01 public identifiers.
        self.html4_empty_system_id_quirks_override_pending.set(
            html4_doctype_without_nonempty_system_id_requires_quirks(
                name.as_ref(),
                public_id.as_ref(),
                system_id.as_ref(),
            ),
        );
        self.mutate_target(|target| {
            target.append_doctype(
                name.to_string(),
                public_id.to_string(),
                system_id.to_string(),
            )
        });
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        target
            .dom_node_id()
            .and_then(|node_id| self.target.borrow_mut().template_contents_handle(node_id))
            .unwrap_or_else(|| target.clone())
    }

    fn attach_declarative_shadow(
        &self,
        location: &Self::Handle,
        template: &Self::Handle,
        attrs: &[Attribute],
    ) -> bool {
        self.flush_pending_text();
        if self.target.borrow().fragment_insertion_stopped() {
            return false;
        }
        self.committed_dom_mutations.set(true);
        let Some(location_id) = location.dom_node_id() else {
            return false;
        };
        let Some(template_id) = template.dom_node_id() else {
            return false;
        };
        let attached =
            self.target
                .borrow_mut()
                .attach_declarative_shadow(location_id, template_id, attrs);
        self.committed_dom_mutations.set(true);
        attached
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, mut attrs: Vec<Attribute>) {
        if let Some(target_id) = target.dom_node_id()
            && !self.target.borrow().fragment_insertion_stopped()
        {
            let mut sink = self.target.borrow_mut();
            if let Some(name) = target.element_name.as_ref() {
                sink.filter_sanitized_attributes(name, &mut attrs);
            }
            sink.add_attrs_if_missing(target_id, attrs);
        }
    }

    fn associate_with_form(
        &self,
        target: &Self::Handle,
        form: &Self::Handle,
        _nodes: (&Self::Handle, Option<&Self::Handle>),
    ) {
        let Some(target_id) = target.dom_node_id() else {
            return;
        };
        let Some(form_id) = form.dom_node_id() else {
            return;
        };
        let mut sink = self.target.borrow_mut();
        if !sink.fragment_insertion_stopped() {
            sink.associate_with_form(target_id, form_id);
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        if let Some(target_id) = target.dom_node_id() {
            self.mutate_target(|sink| sink.remove_from_parent(target_id));
        }
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let Some(node_id) = node.dom_node_id() else {
            return;
        };
        let Some(new_parent_id) = new_parent.dom_node_id() else {
            return;
        };
        self.mutate_target(|target| target.reparent_children(node_id, new_parent_id));
    }

    fn mark_script_already_started(&self, node: &Self::Handle) {
        // html5ever may mark a script "already started" as part of its tree-builder state
        // machine. Keep that flag in the backing DOM as well so any snapshot handed to later
        // runtime/planning code preserves the same script bookkeeping contract.
        if let Some(node_id) = node.dom_node_id() {
            self.target
                .borrow_mut()
                .mark_script_already_started(node_id);
        }
    }

    fn maybe_clone_an_option_into_selectedcontent(&self, option: &Self::Handle) {
        if let Some(option_id) = option.dom_node_id() {
            self.target
                .borrow_mut()
                .maybe_clone_an_option_into_selectedcontent(option_id);
        }
    }

    fn pop(&self, node: &Self::Handle) {
        self.flush_pending_text();
        self.committed_dom_mutations.set(true);
        // html5ever calls `pop()` when the element has been fully closed by the parser. For
        // classic parser-inserted scripts that is the earliest safe moment to hand execution back
        // to the runtime without risking partial inline source or a half-built element subtree.
        if let Some(node_id) = node.dom_node_id() {
            self.target
                .borrow_mut()
                .note_node_closed(node_id, node.is_script_element());
        }
        self.committed_dom_mutations.set(true);
    }

    fn set_current_line(&self, line_number: u64) {
        let position = self
            .current_tag_position
            .get()
            .filter(|position| position.line == line_number)
            .unwrap_or_else(|| ParserSourcePosition::line_only(line_number));
        self.set_source_position(position);
    }
}

#[cfg(test)]
mod tests {

    use super::{
        DocumentStream, HtmlParser, ParseHandle, ParserInputQueue, ParserPumpStep, ParserYield,
    };
    use html5ever::{LocalName, Namespace, QualName};
    use moli_dom::native::{NativeDom, NativeNodeId};
    use url::Url;

    const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
    const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";
    const SVG_NS: &str = "http://www.w3.org/2000/svg";

    #[test]
    fn html_documents_preserve_decoded_feff_across_feeds_and_script_resumption() {
        let url = Url::parse("https://example.test/decoded").unwrap();
        let parser = HtmlParser::SCRIPTING_DISABLED;
        let stream = parser.start_document(url.clone());
        for piece in [
            "\u{feff}first",
            "\u{feff}second",
            "<script></script>\u{feff}third",
        ] {
            stream.feed(piece);
        }
        let document = stream.finish_dom_host();
        let body = document.document_body_handle().unwrap();
        assert_eq!(
            document.text_content(body).as_deref(),
            Some("\u{feff}first\u{feff}second\u{feff}third")
        );

        let prefix = "<i title=\"";
        let value = "x".repeat(crate::STREAM_CHUNK_BYTES - prefix.len());
        let source = format!("{prefix}{value}\u{feff}y\">ok</i>");
        let host = parser.parse_dom_host_without_declarative_shadow_roots(url, &source);
        let body = host.document_body_handle().unwrap();
        let i = host.first_child(body).unwrap();
        assert_eq!(
            host.get_attribute(i, "title"),
            Some(format!("{value}\u{feff}y"))
        );
    }

    #[test]
    fn registry_associations_follow_new_parser_nodes_without_replaying_prior_roots() {
        use super::ParserCustomElementRegistryAssociation::{DocumentDefault, Null};

        let stream = HtmlParser::with_scripting_enabled(true)
            .start_document(Url::parse("https://example.test/parser-registries").unwrap());
        stream.feed("<!doctype html><body><section><template shadowrootmode=open>default</template></section>");
        let host = stream.snapshot_parser_stream_dom_host();
        let section = host.elements_by_tag_name(host.document_handle(), "section", false)[0];
        let default_root = host.shadow_root_handle(section).unwrap();
        assert_eq!(
            stream.take_parser_stream_custom_element_registry_associations(),
            vec![DocumentDefault(default_root)],
        );
        assert!(
            stream
                .take_parser_stream_custom_element_registry_associations()
                .is_empty()
        );

        stream.feed("<article><template shadowrootmode=closed shadowrootcustomelementregistry>null</template></article><span customelementregistry></span>");
        let host = stream.snapshot_parser_stream_dom_host();
        let article = host.elements_by_tag_name(host.document_handle(), "article", false)[0];
        let null_root = host.shadow_root_handle(article).unwrap();
        let null_element = host.elements_by_tag_name(host.document_handle(), "span", false)[0];
        assert_eq!(
            stream.take_parser_stream_custom_element_registry_associations(),
            vec![Null(null_root), Null(null_element)],
        );

        stream.feed("<div><template>inert contents</template></div>");
        assert!(
            stream
                .take_parser_stream_custom_element_registry_associations()
                .is_empty()
        );
        let host = stream.finish_dom_host();
        assert_eq!(host.shadow_root_handle(section), Some(default_root));
        assert_eq!(host.shadow_root_handle(article), Some(null_root));
    }

    #[test]
    fn text_document_stream_preserves_literal_markup_and_leading_newline() {
        let payload =
            "\u{feff}\n<b>Gülçek</b>&amp;<script>window.executed=1</script></pre>\u{feff}";
        for (content_type, scripting_enabled) in
            ["text/plain", "application/json", "application/problem+json"]
                .into_iter()
                .flat_map(|mime| [false, true].map(|scripting| (mime, scripting)))
        {
            let stream = HtmlParser::with_scripting_enabled(scripting_enabled).start_text_document(
                Url::parse("https://example.test/data").unwrap(),
                content_type,
            );
            for character in payload.chars() {
                stream.feed(&character.to_string());
            }
            let document = stream.finish();
            let pre = first_element_by_ns(&document, HTML_NS, "pre");
            assert_eq!(document.text_content(pre).as_deref(), Some(payload));
            assert_eq!(document.document().unwrap().content_type(), content_type);
            assert_eq!(
                document.document().unwrap().scripting_enabled(),
                scripting_enabled
            );
            for tag in ["b", "script"] {
                assert!(
                    document
                        .elements_by_tag_name_ns(
                            document.document_node_id(),
                            Some(HTML_NS),
                            tag,
                            true
                        )
                        .is_empty()
                );
            }
        }
    }

    #[test]
    fn text_document_shell_has_no_doctype_and_preserves_normalized_literal_text() {
        for mime in [
            "text/plain",
            "application/json",
            "application/problem+json",
            "text/javascript",
        ] {
            let stream = HtmlParser::SCRIPTING_ENABLED
                .start_text_document(Url::parse("https://example.test/data").unwrap(), mime);
            for chunk in [
                "\n<&amp;",
                "\r",
                "\nbeta\rgamma\0",
                "</pre><script>bad()</script>",
            ] {
                stream.feed(chunk);
            }
            let document = stream.finish_dom_host();
            let root = document.document_handle();
            let children = document.child_handles(root).collect::<Vec<_>>();
            assert_eq!(children.len(), 1, "no synthetic doctype: {mime}");
            assert!(document.is_html_element_named(children[0], "html"));
            let expected_mode = HtmlParser::SCRIPTING_ENABLED.parse_dom_host(
                Url::parse("https://example.test/control").unwrap(),
                "<!doctype html><p>control",
            );
            assert_eq!(
                document.document_quirks_mode_for_handle(root),
                expected_mode.document_quirks_mode_for_handle(expected_mode.document_handle())
            );
            assert_eq!(
                document.text_content(root).as_deref(),
                Some("\n<&amp;\nbeta\ngamma\u{fffd}</pre><script>bad()</script>")
            );
        }
    }

    #[test]
    fn cdata_in_fragments_uses_the_adjusted_context_element() {
        for (namespace, local_name, source, expected) in [
            (SVG_NS, "foreignObject", "<![CDATA[y]]>", "y"),
            (SVG_NS, "title", "x<![CDATA[y]]>", "xy"),
            (MATHML_NS, "mi", "x<![CDATA[y]]>", "xy"),
            (SVG_NS, "path", "<![CDATA[y]]>", "y"),
            (MATHML_NS, "mglyph", "x<![CDATA[y]]>", "xy"),
            (HTML_NS, "div", "<![CDATA[y]]>", "<!--[CDATA[y]]-->"),
            (HTML_NS, "div", "x<![CDATA[y]]>", "x<!--[CDATA[y]]-->"),
        ] {
            let document = HtmlParser::SCRIPTING_ENABLED
                .parse_fragment_without_declarative_shadow_roots(
                    Url::parse("https://example.test/").unwrap(),
                    namespace,
                    local_name,
                    source,
                );
            let root = first_element_by_ns(&document, HTML_NS, "html");
            assert_eq!(
                document.inner_html(root).as_deref(),
                Some(expected),
                "{local_name}"
            );
        }
    }

    #[test]
    fn cdata_in_document_parsing_uses_the_current_node_namespace() {
        let document = parse_test_document(concat!(
            "<!doctype html><math>",
            "<annotation-xml encoding='TEXT/HTML'><![CDATA[y]]>",
            "<div><![CDATA[z]]></div></annotation-xml>",
            "<annotation-xml encoding='application/xml'><![CDATA[y]]></annotation-xml>",
            "</math>",
        ));
        let annotations = document.elements_by_tag_name_ns(
            document.document_node_id(),
            Some(MATHML_NS),
            "annotation-xml",
            true,
        );
        assert_eq!(annotations.len(), 2);
        assert_eq!(
            document.inner_html(annotations[0]).as_deref(),
            Some("y<div><!--[CDATA[z]]--></div>")
        );
        assert_eq!(document.inner_html(annotations[1]).as_deref(), Some("y"));
    }

    #[test]
    fn html_document_still_parses_markup_and_entities() {
        let document = parse_test_document("<b>Gülçek&amp;</b>");
        let bold = first_element_by_ns(&document, HTML_NS, "b");
        assert_eq!(document.text_content(bold).as_deref(), Some("Gülçek&"));
        assert_eq!(document.document().unwrap().content_type(), "text/html");
    }

    fn parse_test_document(html: &str) -> NativeDom {
        HtmlParser::SCRIPTING_ENABLED.parse(
            Url::parse("https://example.test/").expect("test url"),
            html.to_owned(),
        )
    }

    fn parse_test_document_with_scripting(html: &str, scripting_enabled: bool) -> NativeDom {
        let stream = HtmlParser::with_scripting_enabled(scripting_enabled)
            .start_document(Url::parse("https://example.test/").expect("test url"));
        stream.feed(html);
        stream.finish()
    }

    fn first_element_by_ns(
        document: &NativeDom,
        namespace: &str,
        local_name: &str,
    ) -> NativeNodeId {
        document
            .elements_by_tag_name_ns(
                document.document_node_id(),
                Some(namespace),
                local_name,
                true,
            )
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("expected {namespace} {local_name} element"))
    }

    #[test]
    fn fragment_form_context_blocks_nested_forms_until_the_end_tag() {
        let document = HtmlParser::SCRIPTING_ENABLED
            .parse_fragment_without_declarative_shadow_roots(
                Url::parse("https://example.test/").unwrap(),
                HTML_NS,
                "form",
                "<form>first</form><form>second</form>",
            );
        let root = first_element_by_ns(&document, HTML_NS, "html");
        assert_eq!(
            document.inner_html(root).as_deref(),
            Some("first<form>second</form>")
        );
    }

    #[test]
    fn standalone_fragment_context_handle_is_not_the_document_handle() {
        let document = ParseHandle::new(NativeNodeId::new(0), None);
        let context = QualName::new(None, Namespace::from(HTML_NS), LocalName::from("body"));
        let fragment_context = ParseHandle::new_synthetic_fragment_context(context);

        assert_ne!(fragment_context, document);
        assert_eq!(fragment_context.dom_node_id(), None);
        assert_eq!(document.dom_node_id(), Some(NativeNodeId::new(0)));
        assert_eq!(
            fragment_context
                .element_name
                .as_ref()
                .map(|name| AsRef::<str>::as_ref(&name.local)),
            Some("body")
        );
    }

    #[test]
    fn document_scripting_flag_controls_noscript_tokenization() {
        let html = concat!(
            "<!doctype html><html><head>",
            "<noscript><link id='fallback-style' rel='stylesheet' href='/fallback.css'></noscript>",
            "</head><body>",
            "<noscript><main id='fallback'>fallback</main></noscript>",
            "</body></html>",
        );

        let disabled = parse_test_document_with_scripting(html, false);
        assert_eq!(
            disabled
                .elements_by_tag_name_ns(disabled.document_node_id(), Some(HTML_NS), "link", true,)
                .len(),
            1,
            "head noscript content must be parsed as markup when scripting is disabled"
        );
        assert_eq!(
            disabled
                .elements_by_tag_name_ns(disabled.document_node_id(), Some(HTML_NS), "main", true,)
                .len(),
            1,
            "body noscript content must be parsed as markup when scripting is disabled"
        );

        let enabled = parse_test_document_with_scripting(html, true);
        assert!(
            enabled
                .elements_by_tag_name_ns(enabled.document_node_id(), Some(HTML_NS), "link", true,)
                .is_empty(),
            "head noscript markup must remain inert when scripting is enabled"
        );
        assert!(
            enabled
                .elements_by_tag_name_ns(enabled.document_node_id(), Some(HTML_NS), "main", true,)
                .is_empty(),
            "body noscript markup must remain raw text when scripting is enabled"
        );
    }

    #[test]
    fn html4_empty_system_identifiers_trigger_quirks_mode() {
        let mode = |html: &str| {
            parse_test_document(html)
                .document()
                .expect("parsed document")
                .quirks_mode()
        };
        let quirks = mode("<html></html>");
        let no_quirks = mode("<!doctype html><html></html>");
        let limited_quirks = mode(concat!(
            "<!doctype html PUBLIC \"-//W3C//DTD HTML 4.01 Frameset//\" ",
            "\"https://www.w3.org/TR/html4/frameset.dtd\"><html></html>",
        ));

        assert_ne!(quirks, no_quirks, "test must distinguish quirks mode");
        assert_ne!(
            quirks, limited_quirks,
            "test must distinguish quirks from limited-quirks mode"
        );
        assert_ne!(
            no_quirks, limited_quirks,
            "test must distinguish no-quirks from limited-quirks mode"
        );

        for public_id in [
            "-//W3C//DTD HTML 4.01 Frameset//",
            "-//w3c//dtd html 4.01 transitional//",
        ] {
            let missing = format!("<!doctype html PUBLIC \"{public_id}\"><html></html>");
            let empty = format!("<!doctype html PUBLIC \"{public_id}\" \"\"><html></html>");
            let nonempty =
                format!("<!doctype html PUBLIC \"{public_id}\" \"legacy.dtd\"><html></html>");

            assert_eq!(mode(&missing), quirks, "missing system ID for {public_id}");
            assert_eq!(mode(&empty), quirks, "empty system ID for {public_id}");
            assert_eq!(
                mode(&nonempty),
                limited_quirks,
                "nonempty system ID for {public_id}"
            );
        }

        assert_eq!(
            mode(concat!(
                "<!doctype html PUBLIC \"-//W3C//DTD XHTML 1.0 Frameset//\" ",
                "\"\"><html></html>",
            )),
            limited_quirks,
            "an empty XHTML system ID must remain limited-quirks"
        );
    }

    #[test]
    fn fragment_scripting_flag_controls_noscript_tokenization() {
        let parse = |scripting_enabled| {
            HtmlParser::with_scripting_enabled(scripting_enabled)
                .parse_fragment_without_declarative_shadow_roots(
                    Url::parse("https://example.test/").expect("test url"),
                    HTML_NS,
                    "body",
                    "<noscript><span id='fallback'></span></noscript>",
                )
        };

        let disabled = parse(false);
        assert_eq!(
            disabled
                .elements_by_tag_name_ns(disabled.document_node_id(), Some(HTML_NS), "span", true,)
                .len(),
            1,
            "a scripting-disabled fragment must parse noscript children as markup"
        );

        let enabled = parse(true);
        assert!(
            enabled
                .elements_by_tag_name_ns(enabled.document_node_id(), Some(HTML_NS), "span", true,)
                .is_empty(),
            "a scripting-enabled fragment must keep noscript children as text"
        );
    }

    #[test]
    fn template_contents_do_not_publish_document_stylesheet_candidates() {
        let document = HtmlParser::SCRIPTING_ENABLED.parse_dom_host(
            Url::parse("https://template-styles.test/page.html").expect("test URL"),
            concat!(
                "<!doctype html>",
                "<template>",
                "<link rel='stylesheet' href='/inside.css'>",
                "<style>@import url('/inside-import.css');</style>",
                "</template>",
            ),
        );
        assert!(
            document
                .stylesheet_candidate_handles_for_tree_scope(document.document_node_id())
                .is_empty(),
            "inert template contents must not become Document stylesheet candidates"
        );
    }

    #[test]
    fn standalone_html_parser_preserves_the_requested_scripting_mode() {
        let document = HtmlParser::SCRIPTING_DISABLED.parse_without_declarative_shadow_roots(
            Url::parse("https://example.test/").expect("test url"),
            "<body><noscript>&amp;&nbsp;&lt;&gt;</noscript></body>".to_owned(),
        );
        assert_eq!(
            document
                .document()
                .map(|document| document.scripting_enabled()),
            Some(false)
        );
        let noscript = first_element_by_ns(&document, HTML_NS, "noscript");
        assert_eq!(
            document.inner_html(noscript).as_deref(),
            Some("&amp;&nbsp;&lt;&gt;")
        );
    }

    #[test]
    fn html_processing_instructions_keep_their_target_data_and_parent() {
        let document = parse_test_document(concat!(
            "<!doctype html><?BeforeRoot?><html><head><?Head \0=\"here\0\"?>",
            "<script type='text/plain'><?Raw?></script></head><body>",
            "<?_Marker  name=\"here\" ???><?xml-stylesheet href=\"style.css\"?>",
            "<?1invalid><?Unterminated",
        ));
        let processing_instruction = |parent, index| {
            let handle = document.child_ids(parent).nth(index).expect("child node");
            document
                .node(handle)
                .and_then(|node| node.as_processing_instruction())
                .expect("processing instruction")
        };
        let root = document.document_node_id();
        assert_eq!(processing_instruction(root, 1).target(), "BeforeRoot");

        let head = first_element_by_ns(&document, HTML_NS, "head");
        let instruction = processing_instruction(head, 0);
        assert_eq!(instruction.target(), "Head");
        assert_eq!(
            instruction.value().as_str(),
            Some("\u{fffd}=\"here\u{fffd}\"")
        );
        let script = first_element_by_ns(&document, HTML_NS, "script");
        assert_eq!(document.inner_html(script).as_deref(), Some("<?Raw?>"));

        let body = first_element_by_ns(&document, HTML_NS, "body");
        let instruction = processing_instruction(body, 0);
        assert_eq!(instruction.target(), "_Marker");
        assert_eq!(instruction.value().as_str(), Some("name=\"here\" ??"));
        assert_eq!(document.child_ids(body).count(), 3);
        let markup = document.inner_html(body).expect("body markup");
        assert!(
            markup.ends_with("<!--?xml-stylesheet href=\"style.css\"?--><!--?1invalid-->"),
            "{markup}"
        );
    }

    #[test]
    fn content_patches_run_only_when_a_declarative_shadow_root_is_not_attached() {
        let host = HtmlParser::SCRIPTING_ENABLED.parse_dom_host(
            Url::parse("https://example.test/").unwrap(),
            concat!(
                "<!doctype html><a id=link><?marker name=\"x\">",
                "<template shadowrootmode=open for=x>fallback</template></a>",
                "<span id=host><?marker name=\"y\">",
                "<template shadowrootmode=open for=y>shadow</template>",
                "<template shadowrootmode=open for=y>light</template></span>",
                "<a id=missing><template shadowrootmode=open for=z>kept</template></a>"
            ),
        );
        let link = host.element_handle_by_id("link").unwrap();
        assert_eq!(host.inner_html(link).as_deref(), Some("fallback"));
        let span = host.element_handle_by_id("host").unwrap();
        let shadow = host.shadow_root_handle(span).unwrap();
        assert_eq!(host.text_content(shadow).as_deref(), Some("shadow"));
        assert_eq!(host.inner_html(span).as_deref(), Some("light"));
        let missing = host.element_handle_by_id("missing").unwrap();
        let templates = host.elements_by_tag_name(missing, "template", false);
        assert_eq!(templates.len(), 1);
        assert_eq!(host.inner_html(templates[0]).as_deref(), Some("kept"));
    }

    #[test]
    fn disabled_declarative_shadow_roots_preserve_the_patch_target_namespace() {
        let document = HtmlParser::SCRIPTING_ENABLED.parse_without_declarative_shadow_roots(
            Url::parse("https://example.test/").unwrap(),
            concat!(
                "<!doctype html><div><svg><g><?marker name=\"x\"></g></svg>",
                "<template shadowrootmode=closed for=x><rect/></template></div>"
            )
            .to_owned(),
        );
        let group = first_element_by_ns(&document, SVG_NS, "g");
        let rect = first_element_by_ns(&document, SVG_NS, "rect");
        assert_eq!(document.node(rect).unwrap().parent_node_id(), Some(group));
    }

    #[test]
    fn content_patches_use_the_target_namespace_until_the_template_closes() {
        let document = parse_test_document(concat!(
            "<!doctype html><div><svg><g><?start name=\"s\">old<?end></g></svg>",
            "<template for=s><![CDATA[a<b]]><clippath><div>text</div><rect/></template>",
            "<math><?marker name=\"m\"></math>",
            "<template for=m><mrow><mi>x</mi></mrow></template><i>tail</i></div>"
        ));
        let group = first_element_by_ns(&document, SVG_NS, "g");
        let clip = first_element_by_ns(&document, SVG_NS, "clipPath");
        let rect = first_element_by_ns(&document, SVG_NS, "rect");
        assert_eq!(document.text_content(group).as_deref(), Some("a<btext"));
        assert_eq!(document.node(rect).unwrap().parent_node_id(), Some(clip));
        let math = first_element_by_ns(&document, MATHML_NS, "math");
        let row = first_element_by_ns(&document, MATHML_NS, "mrow");
        assert_eq!(document.node(row).unwrap().parent_node_id(), Some(math));
        let outer = first_element_by_ns(&document, HTML_NS, "div");
        let tail = first_element_by_ns(&document, HTML_NS, "i");
        assert_eq!(document.node(tail).unwrap().parent_node_id(), Some(outer));
    }

    #[test]
    fn content_patches_respect_foreign_integration_points_before_removing_nodes() {
        let document = parse_test_document(concat!(
            "<!doctype html><svg><foreignObject><?marker name=\"s\"></foreignObject></svg>",
            "<template for=s><strong>html</strong></template>",
            "<math><mi><?start name=\"m\">keep<?end></mi></math>",
            "<template for=m><b>fallback</b></template>"
        ));
        let svg_host = first_element_by_ns(&document, SVG_NS, "foreignObject");
        let strong = first_element_by_ns(&document, HTML_NS, "strong");
        assert_eq!(
            document.node(strong).unwrap().parent_node_id(),
            Some(svg_host)
        );
        let mi = first_element_by_ns(&document, MATHML_NS, "mi");
        assert_eq!(document.text_content(mi).as_deref(), Some("keep"));
        let template = first_element_by_ns(&document, HTML_NS, "template");
        assert_eq!(
            document.inner_html(template).as_deref(),
            Some("<b>fallback</b>")
        );
    }

    #[test]
    fn eof_finalizes_nested_content_patches() {
        let document = parse_test_document(concat!(
            "<!doctype html>",
            "<div><?start name=\"outer\">old<?end>tail</div>",
            "<template for=outer>before<?marker name=\"inner\">after",
            "<template for=inner><span>inside"
        ));
        let target = first_element_by_ns(&document, HTML_NS, "div");

        assert_eq!(
            document.inner_html(target).as_deref(),
            Some("before<span>inside</span>aftertail")
        );
    }

    #[test]
    fn mathml_annotation_xml_text_html_is_html_integration_point() {
        let document = parse_test_document(concat!(
            "<!doctype html>",
            "<math><annotation-xml encoding='text/html'><div></div></annotation-xml></math>"
        ));
        let annotation = first_element_by_ns(&document, MATHML_NS, "annotation-xml");
        let div = first_element_by_ns(&document, HTML_NS, "div");

        assert_eq!(
            document.node(div).and_then(|node| node.parent_node_id()),
            Some(annotation),
            "HTML integration point children should remain under annotation-xml"
        );
    }

    #[test]
    fn mathml_annotation_xml_without_html_encoding_is_not_integration_point() {
        let document = parse_test_document(concat!(
            "<!doctype html>",
            "<div><math><annotation-xml><p></p></annotation-xml></math></div>"
        ));
        let annotation = first_element_by_ns(&document, MATHML_NS, "annotation-xml");
        let paragraph = first_element_by_ns(&document, HTML_NS, "p");

        assert_ne!(
            document
                .node(paragraph)
                .and_then(|node| node.parent_node_id()),
            Some(annotation),
            "plain annotation-xml must not opt into HTML integration point parsing"
        );
    }

    #[test]
    fn customizable_select_preserves_option_wrapper_elements() {
        let document = parse_test_document(concat!(
            "<!doctype html>",
            "<select>",
            "<option>one</option>",
            "<div id='wrapper'><option>two</option>",
            "<div id='nested'><option>three</option></div></div>",
            "</select>"
        ));
        let select = first_element_by_ns(&document, HTML_NS, "select");
        let divs = document.elements_by_tag_name_ns(
            document.document_node_id(),
            Some(HTML_NS),
            "div",
            true,
        );
        let wrapper = divs
            .iter()
            .copied()
            .find(|handle| document.get_attribute(*handle, "id").as_deref() == Some("wrapper"))
            .expect("select wrapper div");
        let nested = divs
            .iter()
            .copied()
            .find(|handle| document.get_attribute(*handle, "id").as_deref() == Some("nested"))
            .expect("nested select wrapper div");

        assert_eq!(
            document
                .node(wrapper)
                .and_then(|node| node.parent_node_id()),
            Some(select)
        );
        assert_eq!(
            document.node(nested).and_then(|node| node.parent_node_id()),
            Some(wrapper)
        );
        assert_eq!(document.select_option_elements(select).len(), 3);

        let fragment = HtmlParser::SCRIPTING_ENABLED
            .parse_fragment_without_declarative_shadow_roots(
                Url::parse("https://example.test/").expect("test url"),
                HTML_NS,
                "select",
                "<div id='fragment-wrapper'><option>value</option></div>",
            );
        let fragment_wrapper = first_element_by_ns(&fragment, HTML_NS, "div");
        let fragment_option = first_element_by_ns(&fragment, HTML_NS, "option");
        assert_eq!(
            fragment
                .node(fragment_option)
                .and_then(|node| node.parent_node_id()),
            Some(fragment_wrapper),
            "select innerHTML parsing should preserve option wrapper elements"
        );
    }

    #[test]
    fn decoded_parser_continues_after_meta_encoding_indicator() {
        let document = parse_test_document(concat!(
            "<!doctype html><meta charset='windows-1252'>",
            "<div id='after-meta'></div>"
        ));
        let div = first_element_by_ns(&document, HTML_NS, "div");

        assert_eq!(
            document.get_attribute(div, "id").as_deref(),
            Some("after-meta")
        );
    }

    #[test]
    fn parser_input_contexts_preserve_each_script_insertion_point() {
        let stream = DocumentStream::new_scripting_enabled_parser_stream_for_testing(
            Url::parse("https://example.test/page.html").unwrap(),
        );
        let session = stream.script_input_session();
        assert!(matches!(
            stream.pump_parser_step("<script>outer()</script>f").result,
            ParserPumpStep::Yield(ParserYield::Script(_))
        ));
        let outer = stream.enter_script_input_context();
        assert!(matches!(
            stream
                .pump_parser_inserted_step("<script>inner()</script>d")
                .result,
            ParserPumpStep::Yield(ParserYield::Script(_))
        ));
        let inner = stream.enter_script_input_context();
        assert!(matches!(
            stream
                .pump_parser_inserted_step("<script src='leaf.js'></script>b")
                .result,
            ParserPumpStep::Yield(ParserYield::Script(_))
        ));

        // Each caller continues writing while the leaf script blocks parsing.
        // Consecutive writes retain FIFO order at that caller's own position.
        assert!(inner.session().append_to_current_script_input("c1"));
        assert!(inner.session().append_to_current_script_input("c2"));
        drop(inner);
        assert!(outer.session().append_to_current_script_input("e1"));
        assert!(outer.session().append_to_current_script_input("e2"));
        drop(outer);
        assert!(!session.append_to_current_script_input("no active script"));

        session.enqueue_script_input_html("a".to_owned());
        assert_eq!(stream.snapshot_pending_input(), "abc1c2de1e2f");
    }

    #[test]
    fn parser_input_session_keeps_insertion_preload_html_separate_from_script_input() {
        let queue = ParserInputQueue::default();
        let session = queue.session();

        session.enqueue_script_input_html("<script>script-input</script>".to_owned());
        session.enqueue_script_input_preload_html("<scr".to_owned());
        session.enqueue_script_input_preload_html("ipt src=\"/write.js\"></script>".to_owned());

        assert_eq!(
            queue.take_next_insertion_preload_input().as_deref(),
            Some("<script src=\"/write.js\"></script>")
        );
        assert_eq!(
            queue.take_next_script_input().as_deref(),
            Some("<script>script-input</script>")
        );
    }

    #[test]
    fn parser_input_session_transfers_insertion_meta_csp_acknowledgements_once() {
        let queue = ParserInputQueue::default();
        let session = queue.session();

        session.note_processed_insertion_meta_csp(1);
        session.note_processed_insertion_meta_csp(2);

        assert_eq!(queue.take_processed_insertion_meta_csp_count(), 3);
        assert_eq!(queue.take_processed_insertion_meta_csp_count(), 0);
    }
}
