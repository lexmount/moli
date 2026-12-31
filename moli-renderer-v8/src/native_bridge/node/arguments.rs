use moli_webapi::dom_options::GetRootNodeOptions;

use super::*;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Node.appendChild")]
pub(in crate::native_bridge) struct AppendChildArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Node)]
    pub node: v8::Local<'s, v8::Object>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Node.insertBefore")]
pub(in crate::native_bridge) struct InsertBeforeArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Node)]
    pub node: v8::Local<'s, v8::Object>,
    #[webidl(required, nullable, interface = web_api_interfaces::Node)]
    pub child: Option<v8::Local<'s, v8::Object>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Node.replaceChild")]
pub(in crate::native_bridge) struct ReplaceChildArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Node)]
    pub node: v8::Local<'s, v8::Object>,
    #[webidl(required, interface = web_api_interfaces::Node)]
    pub child: v8::Local<'s, v8::Object>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Node")]
pub(in crate::native_bridge) struct RequiredNodeArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::Node)]
    pub node: v8::Local<'s, v8::Object>,
}

// Comparisons need the concrete brand to distinguish Attr from a tree node.
// Preserve it during argument conversion, before looking up either backing.
pub(super) struct NodeArgument<'s>(pub(super) WebApiInstance<'s>);

impl<'s> webidl::WebIdlConverter<'s> for NodeArgument<'s> {
    type Options = ();

    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _options: &Self::Options,
    ) -> Result<Self, webidl::WebIdlError> {
        v8::Local::<v8::Object>::try_from(value)
            .ok()
            .and_then(|object| web_api_interfaces::Node::DESCRIPTOR.resolve_instance(scope, object))
            .map(Self)
            .ok_or_else(|| {
                webidl::WebIdlError::cannot_convert(context, web_api_interfaces::Node::NAME)
            })
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Node")]
pub(super) struct NullableNodeArgs<'s> {
    #[webidl(required, nullable, converter = "raw")]
    pub node: Option<NodeArgument<'s>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Node")]
pub(super) struct ComparePositionArgs<'s> {
    #[webidl(required, converter = "raw")]
    pub node: NodeArgument<'s>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Node")]
pub(in crate::native_bridge) struct NodeNamespaceArgs {
    #[webidl(required, nullable)]
    pub namespace: Option<String>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Node.getRootNode")]
pub(in crate::native_bridge) struct GetRootNodeArgs {
    #[webidl(dictionary)]
    pub options: GetRootNodeOptions,
}
