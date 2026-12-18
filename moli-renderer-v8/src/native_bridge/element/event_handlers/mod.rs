mod generic;
mod shared;

pub(crate) use generic::{
    GlobalEventHandlerOwner, compile_inline_handler, event_handler_value,
    inline_handler_event_type, install_global_event_handler_template_bindings,
    legacy_lenient_this_event_handler, node_event_handler_getter_function,
    node_event_handler_setter_function,
};

pub(super) use generic::{
    HtmlBodyWindowEventHandlersDeclaration, HtmlFrameSetWindowEventHandlersDeclaration,
};
