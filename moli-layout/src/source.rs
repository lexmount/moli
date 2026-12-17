use std::{fmt::Debug, hash::Hash, ops::Range, sync::Arc};

use crate::{LayoutDisplay, LayoutError, ResolvedLayoutStyle};

/// Source-node category needed by CSS box construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutSourceKind {
    Element,
    Text,
    Comment,
    Other,
}

/// Namespace family needed by box construction and diagnostics.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LayoutNamespace {
    Html,
    Svg,
    MathMl,
    Other(Arc<str>),
}

impl LayoutNamespace {
    pub const HTML_URI: &'static str = "http://www.w3.org/1999/xhtml";
    pub const SVG_URI: &'static str = "http://www.w3.org/2000/svg";
    pub const MATHML_URI: &'static str = "http://www.w3.org/1998/Math/MathML";

    /// Classifies one canonical DOM namespace URI without retaining the DOM.
    pub fn from_uri(namespace: &str) -> Self {
        match namespace {
            Self::HTML_URI => Self::Html,
            Self::SVG_URI => Self::Svg,
            Self::MATHML_URI => Self::MathMl,
            other => Self::Other(Arc::from(other)),
        }
    }

    pub fn debug_name(&self) -> &str {
        match self {
            Self::Html => "html",
            Self::Svg => "svg",
            Self::MathMl => "mathml",
            Self::Other(namespace) => namespace,
        }
    }
}

/// HTML semantic role that affects later box construction or intrinsic sizing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LayoutElementCategory {
    #[default]
    Generic,
    LineBreak,
    Table(LayoutTableRole),
    List(LayoutListRole),
    FormControl(LayoutFormControlKind),
}

/// Retention of source and generated children, before further normalization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildBoxPolicy {
    None,
    All,
    ColumnsOnly,
}

/// The native listbox slot filters direct children of the select. Inside
/// slotted elements, ordinary ancestors can wrap an option of that select.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutListboxScope {
    Select,
    Descendant,
    Optgroup,
}

impl LayoutListboxScope {
    pub fn accepts(self, namespace: &LayoutNamespace, local_name: &str) -> bool {
        if self == Self::Select {
            return *namespace == LayoutNamespace::Html
                && matches!(local_name, "option" | "optgroup" | "div" | "span");
        }
        if *namespace != LayoutNamespace::Html {
            return true;
        }
        match local_name {
            "select" | "datalist" | "hr" => false,
            "optgroup" => self != Self::Optgroup,
            _ => true,
        }
    }

    pub fn descendants(self, category: LayoutElementCategory) -> Self {
        if self == Self::Optgroup
            || category == LayoutElementCategory::FormControl(LayoutFormControlKind::OptionGroup)
        {
            Self::Optgroup
        } else {
            Self::Descendant
        }
    }
}

impl LayoutElementCategory {
    /// DOM-specific `display: contents` suppression is applied by the adapter.
    pub const fn child_box_policy(self, replaced: bool, display: LayoutDisplay) -> ChildBoxPolicy {
        match display {
            LayoutDisplay::None | LayoutDisplay::TableColumn => ChildBoxPolicy::None,
            LayoutDisplay::Contents => ChildBoxPolicy::All,
            _ if replaced || matches!(self, Self::LineBreak) => ChildBoxPolicy::None,
            LayoutDisplay::TableColumnGroup => ChildBoxPolicy::ColumnsOnly,
            _ => ChildBoxPolicy::All,
        }
    }

    pub const fn debug_name(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::LineBreak => "line-break",
            Self::Table(role) => role.debug_name(),
            Self::List(role) => role.debug_name(),
            Self::FormControl(kind) => kind.debug_name(),
        }
    }
}

/// HTML table-tree role, independent from the eventual computed `display`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutTableRole {
    Table,
    Caption,
    ColumnGroup,
    Column,
    HeaderGroup,
    BodyGroup,
    FooterGroup,
    Row,
    Cell,
}

impl LayoutTableRole {
    const fn debug_name(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::Caption => "table-caption",
            Self::ColumnGroup => "table-column-group",
            Self::Column => "table-column",
            Self::HeaderGroup => "table-header-group",
            Self::BodyGroup => "table-row-group",
            Self::FooterGroup => "table-footer-group",
            Self::Row => "table-row",
            Self::Cell => "table-cell",
        }
    }
}

/// HTML list-tree role used by marker construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutListRole {
    Container,
    Item,
}

impl LayoutListRole {
    const fn debug_name(self) -> &'static str {
        match self {
            Self::Container => "list-container",
            Self::Item => "list-item",
        }
    }
}

/// Form-control role needed before control-specific box construction lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutFormControlKind {
    Button,
    Input(LayoutInputControlKind),
    TextArea,
    Select,
    Option,
    OptionGroup,
    FieldSet,
    Legend,
    Output,
    Progress,
    Meter,
}

impl LayoutFormControlKind {
    /// The controls with a single-line editor and an optional placeholder.
    pub(crate) const fn is_text_field(self) -> bool {
        use LayoutInputControlKind as Input;
        matches!(
            self,
            Self::Input(
                Input::Email
                    | Input::Number
                    | Input::Password
                    | Input::Search
                    | Input::Telephone
                    | Input::Text
                    | Input::Url
            )
        )
    }

    const fn debug_name(self) -> &'static str {
        match self {
            Self::Button => "form-button",
            Self::Input(kind) => kind.debug_name(),
            Self::TextArea => "form-textarea",
            Self::Select => "form-select",
            Self::Option => "form-option",
            Self::OptionGroup => "form-optgroup",
            Self::FieldSet => "form-fieldset",
            Self::Legend => "form-legend",
            Self::Output => "form-output",
            Self::Progress => "form-progress",
            Self::Meter => "form-meter",
        }
    }
}

/// Normalized HTML input state needed by control-specific construction and sizing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutInputControlKind {
    Button,
    Checkbox,
    Color,
    Date,
    DateTimeLocal,
    Email,
    File,
    Hidden,
    Image,
    Month,
    Number,
    Password,
    Radio,
    Range,
    Reset,
    Search,
    Submit,
    Telephone,
    Text,
    Time,
    Url,
    Week,
}

impl LayoutInputControlKind {
    pub fn from_type_attribute(value: Option<&str>) -> Self {
        use LayoutInputControlKind as Input;
        match value
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "button" => Input::Button,
            "checkbox" => Input::Checkbox,
            "color" => Input::Color,
            "date" => Input::Date,
            "datetime-local" => Input::DateTimeLocal,
            "email" => Input::Email,
            "file" => Input::File,
            "hidden" => Input::Hidden,
            "image" => Input::Image,
            "month" => Input::Month,
            "number" => Input::Number,
            "password" => Input::Password,
            "radio" => Input::Radio,
            "range" => Input::Range,
            "reset" => Input::Reset,
            "search" => Input::Search,
            "submit" => Input::Submit,
            "tel" => Input::Telephone,
            "time" => Input::Time,
            "url" => Input::Url,
            "week" => Input::Week,
            _ => Input::Text,
        }
    }

    pub const fn debug_name(self) -> &'static str {
        match self {
            Self::Button => "form-input-button",
            Self::Checkbox => "form-input-checkbox",
            Self::Color => "form-input-color",
            Self::Date => "form-input-date",
            Self::DateTimeLocal => "form-input-datetime-local",
            Self::Email => "form-input-email",
            Self::File => "form-input-file",
            Self::Hidden => "form-input-hidden",
            Self::Image => "form-input-image",
            Self::Month => "form-input-month",
            Self::Number => "form-input-number",
            Self::Password => "form-input-password",
            Self::Radio => "form-input-radio",
            Self::Range => "form-input-range",
            Self::Reset => "form-input-reset",
            Self::Search => "form-input-search",
            Self::Submit => "form-input-submit",
            Self::Telephone => "form-input-tel",
            Self::Text => "form-input-text",
            Self::Time => "form-input-time",
            Self::Url => "form-input-url",
            Self::Week => "form-input-week",
        }
    }

    pub(crate) const fn has_single_line_text_editor(self) -> bool {
        matches!(
            self,
            Self::Email | Self::Password | Self::Search | Self::Telephone | Self::Text | Self::Url
        )
    }
}

/// Replaced-content family. Pixel resources are deliberately not part of this type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutReplacedKind {
    Image,
    Svg,
    Canvas,
    Embedded,
    Frame,
    Media,
    FormControl,
}

impl LayoutReplacedKind {
    /// CSS determines the outer box. The contents have a separate layout
    /// step that can run after the owner's constraints have been accepted.
    pub(crate) const fn is_viewport_owner(self) -> bool {
        matches!(self, Self::Svg | Self::Frame)
    }

    pub(crate) const fn is_live_paint_image(self) -> bool {
        matches!(self, Self::Image | Self::Canvas | Self::Media)
    }
}

/// Typed HTML inputs consumed by table construction and sizing.
///
/// Values are normalized by the renderer adapter so the layout crate never
/// reaches back into a live DOM or accepts arbitrary attribute lookups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutTableData {
    pub column_span: u16,
    pub row_span: u16,
    pub span: u16,
}

impl Default for LayoutTableData {
    fn default() -> Self {
        Self {
            column_span: 1,
            row_span: 1,
            span: 1,
        }
    }
}

/// Typed HTML list inputs used to resolve marker counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LayoutListData {
    pub ordered: bool,
    pub start: Option<i32>,
    pub reversed: bool,
    pub value: Option<i32>,
}

/// Typed state needed for deterministic, resource-independent form-control
/// sizing and placeholder rendering.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LayoutFormControlData {
    pub value: Arc<str>,
    pub placeholder: Arc<str>,
    pub size: Option<u16>,
    pub columns: u16,
    pub rows: u16,
    pub maximum_option_characters: u16,
    pub checked: bool,
    pub disabled: bool,
    pub multiple: bool,
}

impl Default for LayoutFormControlData {
    fn default() -> Self {
        Self {
            value: Arc::from(""),
            placeholder: Arc::from(""),
            size: None,
            columns: 20,
            rows: 2,
            maximum_option_characters: 0,
            checked: false,
            disabled: false,
            multiple: false,
        }
    }
}

impl LayoutFormControlData {
    pub fn select_rows(&self) -> u16 {
        self.size
            .unwrap_or(if self.multiple { 4 } else { 1 })
            .max(1)
    }
}

/// Optional typed HTML metadata retained beside element classification.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LayoutElementMetadata {
    pub table: Option<LayoutTableData>,
    pub list: Option<LayoutListData>,
    pub form_control: Option<LayoutFormControlData>,
    /// An HTML img can have a selected resource before it has paintable pixels.
    pub image_has_request: bool,
}

impl LayoutReplacedKind {
    pub const fn debug_name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Svg => "svg",
            Self::Canvas => "canvas",
            Self::Embedded => "embedded",
            Self::Frame => "frame",
            Self::Media => "media",
            Self::FormControl => "form-control",
        }
    }
}

/// Owned, pass-local element identity and semantic classification.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LayoutElementSemantics {
    pub namespace: LayoutNamespace,
    pub local_name: Arc<str>,
    pub category: LayoutElementCategory,
    pub replaced: Option<LayoutReplacedKind>,
    pub metadata: LayoutElementMetadata,
}

impl LayoutElementSemantics {
    pub fn new(
        namespace: LayoutNamespace,
        local_name: impl Into<Arc<str>>,
        category: LayoutElementCategory,
        replaced: Option<LayoutReplacedKind>,
    ) -> Self {
        Self {
            namespace,
            local_name: local_name.into(),
            category,
            replaced,
            metadata: LayoutElementMetadata {
                table: matches!(category, LayoutElementCategory::Table(_))
                    .then(LayoutTableData::default),
                list: matches!(category, LayoutElementCategory::List(_))
                    .then(LayoutListData::default),
                form_control: matches!(category, LayoutElementCategory::FormControl(_))
                    .then(LayoutFormControlData::default),
                image_has_request: false,
            },
        }
    }

    pub fn with_metadata(mut self, metadata: LayoutElementMetadata) -> Self {
        self.metadata = metadata;
        self
    }

    pub const fn is_replaced(&self) -> bool {
        self.replaced.is_some()
    }

    pub(crate) const fn is_image_input(&self) -> bool {
        matches!(
            self.category,
            LayoutElementCategory::FormControl(LayoutFormControlKind::Input(
                LayoutInputControlKind::Image
            ))
        )
    }

    pub(crate) const fn is_text_area(&self) -> bool {
        matches!(
            self.category,
            LayoutElementCategory::FormControl(LayoutFormControlKind::TextArea)
        )
    }

    pub(crate) fn is_select_listbox(&self) -> bool {
        matches!(
            self.category,
            LayoutElementCategory::FormControl(LayoutFormControlKind::Select)
        ) && self
            .metadata
            .form_control
            .as_ref()
            .is_some_and(|data| data.select_rows() > 1)
    }

    pub(crate) fn is_html_element(&self, local_name: &str) -> bool {
        self.namespace == LayoutNamespace::Html && self.local_name.as_ref() == local_name
    }

    /// Whether HTML rendering suppresses this control independently of CSS display.
    pub(crate) const fn is_hidden_input(&self) -> bool {
        matches!(
            self.category,
            LayoutElementCategory::FormControl(LayoutFormControlKind::Input(
                LayoutInputControlKind::Hidden
            ))
        )
    }

    pub(crate) const fn has_internal_text_control_scroller(&self) -> bool {
        matches!(
            self.category,
            LayoutElementCategory::FormControl(LayoutFormControlKind::Input(kind))
                if kind.has_single_line_text_editor()
        )
    }

    /// Whether `display: contents` has a used value of `display: none`.
    ///
    /// This is the unusual-elements list from CSS Display's HTML appendix:
    /// the standard elements are covered by WPT
    /// `display-contents-unusual-html-elements-none.html`, with legacy
    /// `frame`/`frameset` retained consistently with Stylo's Gecko adjustment.
    /// That Stylo adjustment is Gecko-only, so the DOM-neutral box builder
    /// must apply it for Moli's Servo backend.
    pub(crate) fn display_contents_is_none(&self) -> bool {
        self.namespace == LayoutNamespace::Html
            && html_display_contents_is_none(self.local_name.as_ref())
    }
}

/// HTML elements whose `display: contents` used value suppresses their subtree.
pub fn html_display_contents_is_none(local_name: &str) -> bool {
    matches!(
        local_name,
        "br" | "wbr"
            | "meter"
            | "progress"
            | "canvas"
            | "embed"
            | "object"
            | "audio"
            | "iframe"
            | "img"
            | "video"
            | "frame"
            | "frameset"
            | "input"
            | "textarea"
            | "select"
    )
}

/// Pseudo-elements that can participate in box construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutPseudo {
    Marker,
    Before,
    After,
    DetailsContent,
}

impl LayoutPseudo {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Marker => "::marker",
            Self::Before => "::before",
            Self::After => "::after",
            Self::DetailsContent => "::details-content",
        }
    }
}

/// Replaced-element inputs known without decoding or querying a paint backend.
///
/// Presentation dimensions belong to the resolved CSS style. These values
/// describe the resource itself, including the bitmap size of a canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReplacedMetrics {
    pub intrinsic_width: Option<f32>,
    pub intrinsic_height: Option<f32>,
    pub intrinsic_ratio: Option<f32>,
}

/// Pass-local view of one renderer-owned decoded image resource.
///
/// The immutable pixel buffer may be shared with the document resource owner,
/// but this value contains no DOM callback or retained layout state.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutImageResource {
    pub intrinsic_width: f32,
    pub intrinsic_height: f32,
    pub content: LayoutImageContent,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayoutImageContent {
    Raster(crate::PaintImageResource),
    SvgSource(Arc<dyn crate::svg::SvgImageSource>),
    SvgScene(Arc<crate::svg::SvgPaintScene>),
}

/// An unavailable HTML image's fallback content, sampled from its resource
/// owner and attributes before layout. This does not change natural dimensions
/// or introduce generated nodes into the live DOM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutImageFallback {
    pub alt_text: Option<Arc<str>>,
    pub has_nonempty_alt_attribute: bool,
    pub has_source: bool,
    pub quirks_mode: bool,
}

/// The state of a CSS image sampled for one paint projection.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum LayoutCssImageState {
    #[default]
    Unrequested,
    Pending,
    Ready(LayoutImageResource),
    Failed,
}

impl LayoutCssImageState {
    pub(crate) fn ready(&self) -> Option<&LayoutImageResource> {
        match self {
            Self::Ready(resource) => Some(resource),
            _ => None,
        }
    }
}

pub(crate) type CssImageLookup<'a> = dyn Fn(&str) -> LayoutCssImageState + 'a;
pub(crate) type LiveReplacedImageLookup<'a, N> =
    dyn Fn(N, LayoutReplacedKind) -> Option<LayoutImageResource> + 'a;

pub(crate) fn css_image_url(image: &style::values::computed::Image) -> Option<&str> {
    css_image_source(image).map(|(url, _)| url)
}

pub(crate) fn css_image_source(
    image: &style::values::computed::Image,
) -> Option<(&str, Option<&style::stylesheets::UrlExtraData>)> {
    let style::values::generics::image::GenericImage::Url(source) = image else {
        return None;
    };
    let url = source.url()?;
    // SVG URL fragments need a distinct view/element projection.
    (matches!(url.scheme(), "http" | "https" | "data" | "blob") && url.fragment().is_none())
        .then(|| (url.as_str(), source.base_url()))
}

/// A document or form-control selection sampled in UTF-16 units.
///
/// Equal endpoints represent a caret. The range is sampled before the
/// synchronous one-shot pass and copied into pass-local state; paint never
/// reads the live Selection owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutTextSelection {
    pub start: usize,
    pub end: usize,
}

impl LayoutTextSelection {
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub const fn is_caret(self) -> bool {
        self.start == self.end
    }
}

/// A resolved hyperlink, sampled only for document export. A same-document
/// destination retains source identity only until paint projection finishes.
#[derive(Clone, Debug)]
pub struct LayoutHyperlink<N> {
    pub url: std::sync::Arc<str>,
    pub destination: Option<N>,
}

/// A short-lived, read-only view of the renderer's canonical flat tree.
pub trait LayoutSource {
    type NodeId: Copy + Debug + Eq + Hash;
    type ChildIter<'a>: Iterator<Item = Self::NodeId>
    where
        Self: 'a;

    fn root(&self) -> Self::NodeId;
    /// Elements in the document's top layer, in opening order.
    fn top_layer(&self) -> &[Self::NodeId] {
        &[]
    }

    /// Whether the view root is the document element associated with its
    /// layout viewport.
    ///
    /// Subtree and synthetic sources also receive an internal viewport-sized
    /// containing block. They must return `false`: document-element CSS
    /// exceptions depend on node identity, not on occupying index zero in a
    /// one-shot layout tree.
    fn root_is_document_element(&self) -> bool {
        false
    }

    /// Used page scheme when the document element generates no box.
    fn page_uses_dark_scheme(&self) -> bool {
        false
    }

    /// The source Document's rendering mode, sampled for this layout pass.
    /// Synthetic sources use standards mode unless they explicitly opt in.
    fn quirks_mode(&self) -> style::context::QuirksMode {
        style::context::QuirksMode::NoQuirks
    }
    /// Whether the embedding context disables user scrolling of this viewport,
    /// including its overlay scrollbar controls, independently of CSS overflow.
    /// Sampled for this layout pass; descendant scroll containers and
    /// programmatic viewport scrolling keep their ordinary behavior.
    fn disables_viewport_user_scrolling(&self) -> bool {
        false
    }
    /// Returns the parent in the same flattened tree exposed by [`Self::flat_children`].
    /// The view root must return `None`, even when it has a DOM parent outside the view.
    fn flat_parent(&self, node: Self::NodeId) -> Option<Self::NodeId>;
    fn flat_children(&self, node: Self::NodeId) -> Self::ChildIter<'_>;
    fn node_kind(&self, node: Self::NodeId) -> LayoutSourceKind;
    /// Returns element identity for every `Element` source and only for elements.
    fn element_semantics(&self, node: Self::NodeId) -> Option<LayoutElementSemantics>;
    fn text(&self, node: Self::NodeId) -> Option<&str>;
    fn label(&self, node: Self::NodeId) -> String;

    /// Visible label for a native listbox option or group heading.
    fn listbox_item_label(&self, _node: Self::NodeId) -> Arc<str> {
        Arc::from("")
    }

    /// Returns a link owned by this element, with its URL resolved against the
    /// document base. Ancestor links are handled by the export projection.
    fn hyperlink(&self, _node: Self::NodeId) -> Option<LayoutHyperlink<Self::NodeId>> {
        None
    }

    /// Returns the active selection for a source text node or text control.
    fn text_selection(&self, _node: Self::NodeId) -> Option<LayoutTextSelection> {
        None
    }

    /// Returns the current CSS-pixel scroll offset owned by an element.
    ///
    /// Geometry projection samples this value when it builds scroll extents
    /// and applies the box's effective zoom.
    fn scroll_offset(&self, _node: Self::NodeId) -> crate::LayoutPoint {
        crate::LayoutPoint::ZERO
    }

    fn replaced_metrics(&self, _node: Self::NodeId) -> Option<ReplacedMetrics> {
        None
    }

    /// Returns fallback content only when an HTML image is unavailable. A
    /// pending fetch/decode or ready image must retain its primary content.
    fn image_fallback(&self, _node: Self::NodeId) -> Option<LayoutImageFallback> {
        None
    }

    /// Samples immutable replaced content already available to the source.
    ///
    /// Paint projection samples live images, canvas pixels, and media frames.
    /// Inline SVG scenes come from the paint consumer. The returned resource
    /// must be usable without further access to live DOM or style state.
    fn replaced_image(&self, _node: Self::NodeId) -> Option<LayoutImageResource> {
        None
    }

    /// Samples one renderer-owned CSS `url()` image into the current pass.
    ///
    /// The URL is already absolute according to Stylo's stylesheet base URL.
    /// Implementations must only return immutable ready resources; layout does
    /// not initiate fetches or wait for asynchronous decode.
    fn css_image_resource(&self, _resolved_url: &str) -> Option<LayoutImageResource> {
        None
    }

    /// Samples the current paint input, including a request still in flight.
    fn css_image_state(&self, resolved_url: &str) -> LayoutCssImageState {
        self.css_image_resource(resolved_url)
            .map_or(LayoutCssImageState::Unrequested, LayoutCssImageState::Ready)
    }

    /// The fragment bindings that could have changed since publication.
    /// Sources without a complete mutation record request a lookup recheck.
    fn changed_svg_id_bindings(&self) -> Option<Vec<(Self::NodeId, Arc<str>)>> {
        None
    }

    /// Resolves an SVG fragment ID in the scope sampled by an earlier solve.
    fn svg_id_target(&self, _scope: Self::NodeId, _id: &str) -> Option<Self::NodeId> {
        None
    }
}

/// Solved inline SVG geometry, paint, hit targets, and embedded CSS layouts.
pub struct SvgLayoutResult<N> {
    pub elements: Vec<N>,
    pub scene: crate::svg::SvgSceneInput,
    pub embedded: Vec<InlineSvgEmbeddedLayout<N>>,
    pub hit_targets: Box<[Option<crate::svg::SvgHitTarget<N>>]>,
    pub(crate) dom_metrics: Box<[(usize, SvgDomMetrics)]>,
    /// Reference observations grouped by the element slot that consumed them.
    pub(crate) reference_dependencies: Vec<(usize, Arc<SvgReferenceDependencies<N>>)>,
    /// Source records retained from this root's immediately preceding solve.
    pub reused_node_count: usize,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SvgIdLookup<N> {
    pub scope: N,
    pub id: Arc<str>,
    pub target: Option<N>,
}

pub struct SvgReferenceDependencies<N> {
    /// Definition nodes sampled while solving the consumer.
    pub targets: Box<[N]>,
    /// Former ancestor paths allow a removal or move to invalidate the consumer.
    pub ancestors: Box<[N]>,
    /// Local fragment lookups include misses and changes to the first duplicate ID.
    pub id_lookups: Box<[SvgIdLookup<N>]>,
    /// The reference's document or style context needs a conservative recheck.
    pub recheck_on_document_change: bool,
}

/// SVG DOM metrics in the node's user space, before clipping and paint effects.
#[derive(Clone, Copy, Debug, Default)]
pub struct SvgDomMetrics {
    pub object_bounds: Option<moli_svg::SvgGeometryBox>,
    /// The contribution to getCTM in the parent's user space.
    pub local_transform: Option<crate::LayoutTransform2D>,
    pub text_advance: Option<f32>,
}

/// A CSS subtree placed by an SVG foreignObject in the same Document.
#[derive(Clone)]
pub struct InlineSvgEmbeddedLayout<N> {
    pub(crate) element_index: usize,
    pub(crate) descendants: Range<usize>,
    pub(crate) tree: Arc<crate::FrozenLayoutTree<N>>,
    pub(crate) to_svg_viewport: crate::LayoutTransform2D,
    pub(crate) svg_ancestor_clips: Box<[crate::svg::SvgAncestorClip]>,
    retention: crate::LayoutTreeRetentionMetrics,
}

impl<N: Copy + Debug + Eq + Hash> InlineSvgEmbeddedLayout<N> {
    pub fn new(
        element_index: usize,
        descendants: Range<usize>,
        tree: Box<crate::FrozenLayoutTree<N>>,
    ) -> Self {
        let retention = tree.retention_metrics();
        Self {
            element_index,
            descendants,
            tree: Arc::from(tree),
            to_svg_viewport: crate::LayoutTransform2D::IDENTITY,
            svg_ancestor_clips: Box::default(),
            retention,
        }
    }

    pub const fn retention_metrics(&self) -> crate::LayoutTreeRetentionMetrics {
        self.retention
    }

    pub const fn element_index(&self) -> usize {
        self.element_index
    }
}

/// One measured SVG's viewport-relative quad projection.
pub struct SvgLayoutUpdate<N> {
    pub root: N,
    pub objects: Vec<(N, crate::LayoutQuad)>,
    /// Required for a new nonempty layout. A projection can reuse its published result.
    pub result: Option<Arc<SvgLayoutResult<N>>>,
}

impl<N> Debug for SvgLayoutResult<N> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SvgLayoutResult")
            .field("element_count", &self.elements.len())
            .finish_non_exhaustive()
    }
}

impl<N: Copy + Debug + Eq + Hash> SvgLayoutResult<N> {
    pub(crate) fn embedded_layout_for_slot(
        &self,
        slot: usize,
    ) -> Option<&InlineSvgEmbeddedLayout<N>> {
        self.embedded
            .iter()
            .find(|layout| layout.descendants.contains(&slot))
    }

    pub(crate) fn dom_metrics(&self, slot: usize) -> Option<SvgDomMetrics> {
        let index = self
            .dom_metrics
            .binary_search_by_key(&slot, |&(slot, _)| slot)
            .ok()?;
        Some(self.dom_metrics[index].1)
    }

    pub(crate) fn retention_metrics(&self) -> crate::LayoutTreeRetentionMetrics {
        let elements = self.elements.capacity().saturating_mul(size_of::<N>());
        let bytes = size_of::<Self>()
            .saturating_add(elements)
            .saturating_add(self.scene.estimated_bytes())
            .saturating_add(size_of_val(self.hit_targets.as_ref()))
            .saturating_add(size_of_val(self.dom_metrics.as_ref()))
            .saturating_add(self.embedded.capacity() * size_of::<InlineSvgEmbeddedLayout<N>>())
            .saturating_add(self.embedded.iter().fold(0usize, |bytes, subtree| {
                bytes.saturating_add(size_of_val(subtree.svg_ancestor_clips.as_ref()))
            }));
        let bytes = self
            .reference_dependencies
            .iter()
            .fold(bytes, |bytes, (_, deps)| {
                bytes
                    .saturating_add(size_of::<(usize, Arc<SvgReferenceDependencies<N>>)>())
                    .saturating_add(size_of_val(deps.as_ref()))
                    .saturating_add(size_of_val(deps.targets.as_ref()))
                    .saturating_add(size_of_val(deps.ancestors.as_ref()))
                    .saturating_add(size_of_val(deps.id_lookups.as_ref()))
                    .saturating_add(
                        deps.id_lookups
                            .iter()
                            .map(|lookup| lookup.id.len())
                            .sum::<usize>(),
                    )
            });
        self.embedded.iter().fold(
            crate::LayoutTreeRetentionMetrics {
                estimated_geometry_bytes: bytes,
                ..Default::default()
            },
            |metrics, subtree| metrics.combined(subtree.retention),
        )
    }

    pub fn project(
        &self,
        viewport: Option<crate::LayoutSize>,
        geometry: bool,
    ) -> (
        Option<crate::svg::SvgPaintScene>,
        Vec<(N, crate::LayoutQuad)>,
    ) {
        let (paint, projection) = self.scene.project(viewport, geometry);
        let objects = projection
            .objects
            .into_iter()
            .filter(|&(index, _)| index != 0)
            .map(|(index, bounds)| (self.elements[index], bounds))
            .collect();
        (paint, objects)
    }
}

/// Solve an SVG using the used content size of its CSS box.
pub type SvgLayoutLookup<'a, N> = dyn Fn(
        N,
        crate::LayoutViewport,
        N,
        &ResolvedLayoutStyle,
        crate::LayoutSize,
        InlineSvgSolveOptions<'_, N>,
    ) -> Option<Arc<SvgLayoutResult<N>>>
    + 'a;

/// Exact changes between the last SVG result and its next solve.
#[derive(Clone, Copy)]
pub struct InlineSvgReuse<'a, N> {
    pub previous: &'a SvgLayoutResult<N>,
    pub changes: &'a [crate::LayoutSourceChange<N>],
    /// Consumers whose references changed without changing their own local inputs.
    pub reference_changes: &'a [N],
}

pub struct InlineSvgSolveOptions<'a, N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub reuse: Option<InlineSvgReuse<'a, N>>,
    pub embedded: Option<crate::SvgEmbeddedLayoutPass<'a, N>>,
}

impl<N: Copy + Debug + Eq + Hash> Default for InlineSvgSolveOptions<'_, N> {
    fn default() -> Self {
        Self {
            reuse: None,
            embedded: None,
        }
    }
}

/// A screen pass can name all eager consumers, including ones that started
/// observing a previously deferred root since the last publication.
#[derive(Clone, Copy)]
pub enum InlineSvgDemand<'a, N> {
    Deferred,
    Roots(&'a std::collections::HashSet<N>),
    Filter(&'a dyn Fn(N) -> bool),
}

pub struct InlineSvgConsumers<'a, N: Copy + Debug + Eq + Hash> {
    pub solve: Option<&'a SvgLayoutLookup<'a, N>>,
    /// Roots whose inputs must be available as soon as the CSS layout publishes.
    pub freeze: InlineSvgDemand<'a, N>,
    pub paint: Option<&'a InlineSvgImageLookup<'a, N>>,
}

impl<N: Copy + Debug + Eq + Hash> Default for InlineSvgConsumers<'_, N> {
    fn default() -> Self {
        Self {
            solve: None,
            freeze: InlineSvgDemand::Deferred,
            paint: None,
        }
    }
}

/// Project paint from the resolved SVG owned by a CSS box.
pub type InlineSvgImageLookup<'a, N> =
    dyn Fn(N, &Arc<SvgLayoutResult<N>>, crate::LayoutSize) -> Option<LayoutImageResource> + 'a;

/// One element's primary style and the pseudo styles eagerly cascaded with it.
///
/// The bundle is owned by one box-construction stack frame. It lets layout
/// retain `::after` until after descendant construction without holding a
/// renderer style-store borrow or introducing a side cache.
pub struct ResolvedLayoutElementStyles {
    primary: ResolvedLayoutStyle,
    before: Option<ResolvedLayoutPseudoStyle>,
    after: Option<ResolvedLayoutPseudoStyle>,
}

impl ResolvedLayoutElementStyles {
    pub fn new(
        primary: ResolvedLayoutStyle,
        before: Option<ResolvedLayoutStyle>,
        after: Option<ResolvedLayoutStyle>,
    ) -> Self {
        Self {
            primary,
            before: before.map(ResolvedLayoutPseudoStyle::new),
            after: after.map(ResolvedLayoutPseudoStyle::new),
        }
    }

    pub fn from_primary(primary: ResolvedLayoutStyle) -> Self {
        Self::new(primary, None, None)
    }

    pub fn primary(&self) -> &ResolvedLayoutStyle {
        &self.primary
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        ResolvedLayoutStyle,
        Option<ResolvedLayoutPseudoStyle>,
        Option<ResolvedLayoutPseudoStyle>,
    ) {
        (self.primary, self.before, self.after)
    }
}

/// Current eager styles for an element with an eligible previous principal box.
#[allow(clippy::large_enum_variant)]
pub enum LayoutElementStyleUpdate {
    /// The primary style still matches and the element has no eager pseudos.
    Unchanged,
    Resolved(Option<ResolvedLayoutElementStyles>),
}

/// Heap-owned pseudo style carried through recursive box construction.
///
/// `ResolvedLayoutStyle` is intentionally rich and therefore large. Keeping
/// absent `::before` and `::after` values inline would reserve room for two
/// complete styles in every recursive builder frame. This wrapper keeps the
/// frame representation pointer-sized without introducing shared state.
pub struct ResolvedLayoutPseudoStyle(Box<ResolvedLayoutStyle>);

impl ResolvedLayoutPseudoStyle {
    pub fn new(style: ResolvedLayoutStyle) -> Self {
        Self(Box::new(style))
    }

    pub(crate) fn into_style(self) -> ResolvedLayoutStyle {
        *self.0
    }
}

/// Pending work on the source tree since the working world was published.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LayoutSourceUpdate {
    /// Walk through this node to reach pending descendant work.
    Descendants,
    /// Review this node's inputs. The caller has already included any
    /// dependent descendants, including those affected by inheritance.
    Node,
    /// Review this node and all descendants, even if its style matches.
    Subtree,
}

/// A complete update view for the current flat tree. A missing entry denotes
/// a clean node. Callers must include ancestors and both sides of tree splices.
pub type LayoutSourceUpdates<'a, N> = dyn Fn(N) -> Option<LayoutSourceUpdate> + 'a;

/// The two UA slots of an HTML details element. The summary is outside
/// the ::details-content subtree, regardless of its position in the DOM.
pub struct LayoutDetailsSlots<N> {
    pub summary: Option<N>,
    pub content: ResolvedLayoutPseudoStyle,
}

/// Renderer-owned access to element, lazy marker, and anonymous styles.
pub trait LayoutStyleResolver<N>
where
    N: Copy + Debug + Eq + Hash,
{
    fn element_styles(
        &mut self,
        node: N,
    ) -> Result<Option<ResolvedLayoutElementStyles>, LayoutError>;

    /// Check a principal's style before selecting a retained relayout boundary.
    fn can_reuse_element_style(&mut self, _node: N, _previous: &ResolvedLayoutStyle) -> bool {
        false
    }

    /// Resolve the current styles once, with the option of reusing the previous
    /// primary style if it still matches and there are no eager pseudos.
    fn refresh_element_styles(
        &mut self,
        node: N,
        previous: &ResolvedLayoutStyle,
    ) -> Result<LayoutElementStyleUpdate, LayoutError> {
        if self.can_reuse_element_style(node, previous) {
            return Ok(LayoutElementStyleUpdate::Unchanged);
        }
        self.element_styles(node)
            .map(LayoutElementStyleUpdate::Resolved)
    }

    /// Returns the style for a marker that generates a box on this list item.
    fn marker_style(&mut self, _node: N) -> Result<Option<ResolvedLayoutPseudoStyle>, LayoutError> {
        Ok(None)
    }

    /// Whether a retained marker still has the resolved style for this pass.
    fn can_reuse_marker_style(
        &self,
        _previous: &ResolvedLayoutStyle,
        _current: &ResolvedLayoutStyle,
    ) -> bool {
        false
    }

    fn placeholder_style(
        &mut self,
        _node: N,
    ) -> Result<Option<ResolvedLayoutPseudoStyle>, LayoutError> {
        Ok(None)
    }

    fn details_slots(&mut self, _node: N) -> Option<LayoutDetailsSlots<N>> {
        None
    }

    fn anonymous_style(
        &mut self,
        context: crate::LayoutAnonymousStyleContext<'_, N>,
        display: crate::LayoutDisplay,
    ) -> Result<ResolvedLayoutStyle, LayoutError> {
        Ok(ResolvedLayoutStyle::anonymous_from(
            context.parent_style(),
            display,
        ))
    }
}
