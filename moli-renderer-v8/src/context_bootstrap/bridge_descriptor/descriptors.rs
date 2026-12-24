use super::{BridgeDescriptor, InstallGroups, InstanceCleanup, SpecializedTemplateInstaller};
use crate::web_api_interfaces;

const fn descriptor(
    interface: moli_webapi_declare::WebApiInterfaceDescriptor,
    install_groups: InstallGroups,
) -> BridgeDescriptor {
    specialized_descriptor(
        interface,
        install_groups,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::None,
    )
}

const fn specialized_descriptor(
    interface: moli_webapi_declare::WebApiInterfaceDescriptor,
    install_groups: InstallGroups,
    specialized_template_installer: SpecializedTemplateInstaller,
    instance_cleanup: InstanceCleanup,
) -> BridgeDescriptor {
    BridgeDescriptor {
        interface,
        install_groups,
        specialized_template_installer,
        instance_cleanup,
    }
}

const CHARACTER_DATA_GROUPS: InstallGroups = InstallGroups {
    character_data_api: true,
    markup_container_api: false,
    document_methods: false,
};

const BASE_GROUPS: InstallGroups = InstallGroups {
    character_data_api: false,
    markup_container_api: false,
    document_methods: false,
};

const MARKUP_CONTAINER_GROUPS: InstallGroups = InstallGroups {
    markup_container_api: true,
    character_data_api: false,
    document_methods: false,
};

const DOCUMENT_GROUPS: InstallGroups = InstallGroups {
    character_data_api: false,
    markup_container_api: false,
    document_methods: true,
};

const ELEMENT_GROUPS: InstallGroups = InstallGroups {
    character_data_api: false,
    markup_container_api: true,
    document_methods: false,
};

const HTML_ELEMENT_GROUPS: InstallGroups = InstallGroups {
    character_data_api: false,
    markup_container_api: true,
    document_methods: false,
};

const NODE_BRIDGE_DESCRIPTORS: &[BridgeDescriptor] = &[
    descriptor(web_api_interfaces::Node::DESCRIPTOR, BASE_GROUPS),
    descriptor(web_api_interfaces::Document::DESCRIPTOR, DOCUMENT_GROUPS),
    descriptor(
        web_api_interfaces::HTMLDocument::DESCRIPTOR,
        DOCUMENT_GROUPS,
    ),
    descriptor(web_api_interfaces::XMLDocument::DESCRIPTOR, DOCUMENT_GROUPS),
    descriptor(
        web_api_interfaces::DocumentFragment::DESCRIPTOR,
        MARKUP_CONTAINER_GROUPS,
    ),
    descriptor(web_api_interfaces::DocumentType::DESCRIPTOR, BASE_GROUPS),
    specialized_descriptor(
        web_api_interfaces::ShadowRoot::DESCRIPTOR,
        MARKUP_CONTAINER_GROUPS,
        SpecializedTemplateInstaller::ShadowRoot,
        InstanceCleanup::None,
    ),
    descriptor(web_api_interfaces::Element::DESCRIPTOR, ELEMENT_GROUPS),
    descriptor(web_api_interfaces::SVGElement::DESCRIPTOR, ELEMENT_GROUPS),
    descriptor(
        web_api_interfaces::SVGAnimationElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGAnimateElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGAnimateMotionElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGAnimateTransformElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGSetElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGGraphicsElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGGeometryElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(web_api_interfaces::SVGAElement::DESCRIPTOR, ELEMENT_GROUPS),
    descriptor(
        web_api_interfaces::SVGClipPathElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFilterElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGMaskElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGViewElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGCircleElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgGeometry,
    ),
    descriptor(
        web_api_interfaces::SVGFilterElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGDefsElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGDescElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGEllipseElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgGeometry,
    ),
    descriptor(
        web_api_interfaces::SVGComponentTransferFunctionElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEFuncAElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEFuncBElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEFuncGElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEFuncRElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEBlendElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEColorMatrixElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEComponentTransferElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEFloodElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEImageElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEMergeElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEMergeNodeElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFETileElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFECompositeElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEConvolveMatrixElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEDiffuseLightingElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEDisplacementMapElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEDistantLightElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEDropShadowElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEGaussianBlurElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEMorphologyElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEOffsetElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFEPointLightElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFESpecularLightingElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFESpotLightElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGFETurbulenceElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGForeignObjectElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(web_api_interfaces::SVGGElement::DESCRIPTOR, ELEMENT_GROUPS),
    descriptor(
        web_api_interfaces::SVGImageElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGLineElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgGeometry,
    ),
    descriptor(
        web_api_interfaces::SVGGradientElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGLinearGradientElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgGradient,
    ),
    descriptor(
        web_api_interfaces::SVGMarkerElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGMetadataElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGMPathElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGScriptElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGStopElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGStyleElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGSwitchElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGPathElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgGeometry,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGPatternElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgPattern,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGPolygonElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgGeometry,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGPolylineElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgGeometry,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGRadialGradientElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgGradient,
    ),
    descriptor(
        web_api_interfaces::SVGSVGElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGSymbolElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGTextContentElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGTextPathElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGTextPositioningElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGTextElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgTextPositioning,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGTSpanElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgTextPositioning,
    ),
    descriptor(
        web_api_interfaces::SVGTitleElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGUseElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::SVGViewElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::SVGRectElement::DESCRIPTOR,
        ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::SvgRect,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLUnknownElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLAnchorElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlAnchorElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLAreaElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLBaseElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLHtmlElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLHeadElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLBodyElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlBodyElement,
        InstanceCleanup::HtmlBody,
    ),
    descriptor(
        web_api_interfaces::HTMLBRElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLMediaElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlMediaElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLPictureElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLAudioElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlAudioElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLButtonElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlButtonElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLDetailsElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlDetailsElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLDialogElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlDialogElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLCanvasElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlCanvasElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLDataElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLDataListElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlDataListElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLDivElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLDirectoryElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLDListElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLEmbedElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLIFrameElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlIFrameElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLImageElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlImageElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLFontElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLFrameElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLFrameSetElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLHeadingElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLHRElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLLIElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlLiElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLOListElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlOListElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLOptGroupElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlOptGroupElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLQuoteElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlQuoteElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLScriptElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlScriptElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLStyleElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlStyleElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLTitleElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlTitleElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLTemplateElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlTemplateElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLTableCellElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlTableCellElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLTimeElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlTimeElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLInputElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlInputElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLSelectElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlSelectElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLSelectedContentElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLOptionElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlOptionElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLTrackElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlTrackElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLTextAreaElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlTextAreaElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLVideoElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlVideoElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLFieldSetElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlFieldSetElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLRangeGroupElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlRangeGroupElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLFormElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        // Form elements cannot safely reuse the plain HTMLElement template. The runtime exposes
        // form-specific surface such as branding, collection helpers, and readonly association
        // getters that downstream code probes via `Object.prototype.toString.call(...)`,
        // prototype checks, and specialized methods. Leaving this as a generic HTMLElement
        // descriptor causes the object to present the wrong brand (`[object HTMLElement]`) even
        // when the underlying DOM node is a real `<form>`, which is exactly the regression the
        // upstream select/form fixtures caught.
        SpecializedTemplateInstaller::HtmlFormElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLLegendElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlLegendElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLLabelElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlLabelElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLLinkElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlLinkElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLMapElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLMarqueeElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLMenuBarElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLMenuElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLMenuItemCheckboxElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLMenuItemRadioElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLMenuListElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLMetaElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlMetaElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLMeterElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlMeterElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLModElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLObjectElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlObjectElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLOutputElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlOutputElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLParagraphElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLParamElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLPreElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLProgressElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlProgressElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLSlotElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::None,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLSourceElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLSpanElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLSubMenuElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLTableCaptionElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::HTMLTableColElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLTableElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlTableElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLTableRowElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlTableRowElement,
        InstanceCleanup::None,
    ),
    specialized_descriptor(
        web_api_interfaces::HTMLTableSectionElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
        SpecializedTemplateInstaller::HtmlTableSectionElement,
        InstanceCleanup::None,
    ),
    descriptor(
        web_api_interfaces::HTMLUListElement::DESCRIPTOR,
        HTML_ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::MathMLElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(
        web_api_interfaces::MathMLAnchorElement::DESCRIPTOR,
        ELEMENT_GROUPS,
    ),
    descriptor(web_api_interfaces::Text::DESCRIPTOR, CHARACTER_DATA_GROUPS),
    descriptor(
        web_api_interfaces::Comment::DESCRIPTOR,
        CHARACTER_DATA_GROUPS,
    ),
    descriptor(
        web_api_interfaces::ProcessingInstruction::DESCRIPTOR,
        CHARACTER_DATA_GROUPS,
    ),
    descriptor(
        web_api_interfaces::CDATASection::DESCRIPTOR,
        CHARACTER_DATA_GROUPS,
    ),
];

pub(crate) const fn node_bridge_descriptors() -> &'static [BridgeDescriptor] {
    NODE_BRIDGE_DESCRIPTORS
}

#[cfg(test)]
fn node_bridge_descriptor(name: &str) -> Option<&'static BridgeDescriptor> {
    NODE_BRIDGE_DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.interface.name() == name)
}

#[cfg(test)]
mod tests {
    use super::{SpecializedTemplateInstaller, node_bridge_descriptor};

    #[test]
    fn descriptor_maps_specialized_template_installers() {
        assert_eq!(
            node_bridge_descriptor("ShadowRoot")
                .unwrap()
                .specialized_template_installer,
            SpecializedTemplateInstaller::ShadowRoot
        );
        assert_eq!(
            node_bridge_descriptor("HTMLAnchorElement")
                .unwrap()
                .specialized_template_installer,
            SpecializedTemplateInstaller::HtmlAnchorElement
        );
        assert_eq!(
            node_bridge_descriptor("HTMLDialogElement")
                .unwrap()
                .specialized_template_installer,
            SpecializedTemplateInstaller::HtmlDialogElement
        );
    }

    #[test]
    fn only_specialized_interfaces_remove_instance_properties() {
        use super::InstanceCleanup;
        for descriptor in super::node_bridge_descriptors() {
            let name = descriptor.interface.name();
            let expected = match name {
                "HTMLBodyElement" => InstanceCleanup::HtmlBody,
                "SVGRectElement" => InstanceCleanup::SvgRect,
                "SVGCircleElement" | "SVGEllipseElement" | "SVGLineElement" | "SVGPathElement"
                | "SVGPolylineElement" | "SVGPolygonElement" => InstanceCleanup::SvgGeometry,
                "SVGTextElement" | "SVGTSpanElement" => InstanceCleanup::SvgTextPositioning,
                "SVGPatternElement" => InstanceCleanup::SvgPattern,
                "SVGLinearGradientElement" | "SVGRadialGradientElement" => {
                    InstanceCleanup::SvgGradient
                }
                _ => InstanceCleanup::None,
            };
            assert_eq!(descriptor.instance_cleanup, expected, "{name}");
        }
    }
}
