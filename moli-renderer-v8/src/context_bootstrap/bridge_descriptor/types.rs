#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WrapperKind {
    Window,
    Node,
    ClassList,
    Dataset,
    Style,
    ComputedStyle,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InstallGroups {
    pub(crate) character_data_api: bool,
    pub(crate) markup_container_api: bool,
    pub(crate) document_methods: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SpecializedTemplateInstaller {
    #[default]
    None,
    ShadowRoot,
    HtmlAnchorElement,
    HtmlScriptElement,
    HtmlInputElement,
    HtmlButtonElement,
    HtmlMediaElement,
    HtmlAudioElement,
    HtmlVideoElement,
    HtmlStyleElement,
    HtmlTitleElement,
    HtmlTemplateElement,
    HtmlDataListElement,
    HtmlFormElement,
    HtmlFieldSetElement,
    HtmlRangeGroupElement,
    HtmlLegendElement,
    HtmlLabelElement,
    HtmlLinkElement,
    HtmlLiElement,
    HtmlOListElement,
    HtmlOptGroupElement,
    HtmlQuoteElement,
    HtmlTableElement,
    HtmlTableCellElement,
    HtmlTableRowElement,
    HtmlTableSectionElement,
    HtmlTextAreaElement,
    HtmlOptionElement,
    HtmlSelectElement,
    HtmlBodyElement,
    HtmlDetailsElement,
    HtmlDialogElement,
    HtmlCanvasElement,
    HtmlIFrameElement,
    HtmlTrackElement,
    HtmlImageElement,
    HtmlTimeElement,
    HtmlMetaElement,
    HtmlMeterElement,
    HtmlObjectElement,
    HtmlOutputElement,
    HtmlProgressElement,
}

/// Own properties that must give way to the interface prototype.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InstanceCleanup {
    #[default]
    None,
    HtmlBody,
    SvgGeometry,
    SvgRect,
    SvgTextPositioning,
    SvgPattern,
    SvgGradient,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BridgeDescriptor {
    pub(crate) interface: moli_webapi_declare::WebApiInterfaceDescriptor,
    pub(crate) install_groups: InstallGroups,
    pub(crate) specialized_template_installer: SpecializedTemplateInstaller,
    pub(crate) instance_cleanup: InstanceCleanup,
}
