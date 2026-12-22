//! No adapter, device thread or surface. The shared bindings handle WebIDL
//! receivers, secure-context exposure and SameObject identity.
use super::*;

pub(super) fn request_adapter<'s>(
    scope: &mut Scope<'s, '_>,
    _: Option<&str>,
    _: bool,
) -> Option<Val<'s>> {
    unavailable(scope)
}

pub(crate) mod canvas {
    use super::*;
    pub(crate) fn build<'s>(scope: &mut Scope<'s, '_>, canvas: Obj<'s>) -> Option<Obj<'s>> {
        let ctx = new(scope, "GPUCanvasContext")?;
        attr(scope, ctx, "canvas", canvas.into());
        Some(ctx)
    }

    pub(crate) fn call<'s>(
        scope: &mut Scope<'s, '_>,
        method: &str,
        _: &Args<'s>,
    ) -> Option<Val<'s>> {
        match method {
            "getConfiguration" => Some(v8::null(scope).into()),
            "unconfigure" => return_void(scope),
            "getCurrentTexture" => {
                webidl::throw_dom_exception(scope, "InvalidStateError", "Canvas is not configured");
                None
            }
            _ => invalid(scope, "Expected a GPUDevice"),
        }
    }
}

pub(super) fn dispatch<'s>(
    scope: &mut Scope<'s, '_>,
    _: &str,
    _: &str,
    _: &Args<'s>,
) -> Option<Val<'s>> {
    invalid(scope, "Illegal invocation")
}
