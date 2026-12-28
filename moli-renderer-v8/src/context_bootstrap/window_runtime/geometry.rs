use super::super::window_accessors::window_host_ptr;
use crate::{native_bridge::WindowOperationReceiver, webidl};
use moli_page_types::ViewportSurface;
use moli_window_features::{WindowOpenFeatures, WindowOpenGeometry};

/// Presentation requested for a newly created window. Reusing a named
/// browsing context preserves both its viewport and its bar visibility.
#[derive(Clone, Copy)]
pub(crate) struct WindowOpenPresentation {
    pub(crate) viewport: ViewportSurface,
    pub(crate) is_popup: bool,
}

impl WindowOpenPresentation {
    pub(crate) fn new(
        host: &crate::native_bridge::PageScriptHost,
        source: crate::native_bridge::OwnerDispatchScope,
        features: &WindowOpenFeatures,
    ) -> Self {
        let surface = match host.auxiliary_page_navigation_owner() {
            Some(crate::runtime::AuxiliaryNavigationOwner::Browser) => {
                host.browser_context_runtime().default_viewport_surface()
            }
            _ => host.window_viewport_surface(source),
        };
        let mut geometry = features.geometry();
        // Zero in a window feature string means an omitted dimension.
        geometry.width = geometry.width.filter(|&width| width != 0);
        geometry.height = geometry.height.filter(|&height| height != 0);
        Self {
            viewport: adjusted_viewport(surface.unwrap_or_default(), geometry),
            is_popup: features.is_popup(),
        }
    }
}

fn adjusted_viewport(
    mut surface: ViewportSurface,
    geometry: WindowOpenGeometry,
) -> ViewportSurface {
    let dimension = |requested: Option<i32>, available: u32| {
        requested.map(|value| (value.max(1) as u32).min(available.max(1)))
    };
    let width = dimension(geometry.width, surface.screen_avail_width);
    let height = dimension(geometry.height, surface.screen_avail_height);
    if let Some(width) = width {
        surface.inner_width = width;
        surface.outer_width = width;
    }
    if let Some(height) = height {
        surface.inner_height = height;
        surface.outer_height = height;
    }
    if width.is_some() || height.is_some() {
        // A window with explicit dimensions owns its visible extent.
        surface.emulated_view = None;
    }
    let position = |requested: i32, available: u32, extent: u32| {
        let limit = available.saturating_sub(extent).min(i32::MAX as u32) as i32;
        requested.clamp(0, limit)
    };
    if geometry.x.is_some() || width.is_some() {
        surface.window_x = position(
            geometry.x.unwrap_or(surface.window_x),
            surface.screen_avail_width,
            surface.outer_width,
        );
    }
    if geometry.y.is_some() || height.is_some() {
        surface.window_y = position(
            geometry.y.unwrap_or(surface.window_y),
            surface.screen_avail_height,
            surface.outer_height,
        );
    }
    surface
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Window")]
struct GeometryArgs {
    #[webidl(required)]
    x: i32,
    #[webidl(required)]
    y: i32,
}

fn change_geometry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    requested: impl FnOnce(&ViewportSurface, i32, i32) -> WindowOpenGeometry,
) {
    let receiver = window_host_ptr(scope, args.this()).map(|ptr| {
        WindowOperationReceiver::capture_after_access_check(scope, args.this(), unsafe { &*ptr })
    });
    // Conversion can close the popup or change its geometry. Keep the original
    // receiver, but read the dimensions for relative changes only afterwards.
    let Some(GeometryArgs { x, y }) = webidl::parse_args(scope, &args) else {
        return;
    };
    let Some(ptr) = window_host_ptr(scope, args.this()) else {
        return;
    };
    let host = unsafe { &mut *ptr };
    let Some(binding) = receiver.and_then(|r| r.resolve_live_binding(host)) else {
        return;
    };
    host.update_popup_viewport(binding.dispatch_scope(), |current| {
        adjusted_viewport(current, requested(&current, x, y))
    });
}

pub(in crate::context_bootstrap) fn move_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    change_geometry(scope, args, |_, x, y| WindowOpenGeometry {
        x: Some(x),
        y: Some(y),
        ..Default::default()
    });
}

pub(in crate::context_bootstrap) fn move_by<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    change_geometry(scope, args, |current, dx, dy| WindowOpenGeometry {
        x: Some(current.window_x.saturating_add(dx)),
        y: Some(current.window_y.saturating_add(dy)),
        ..Default::default()
    });
}

pub(in crate::context_bootstrap) fn resize_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    change_geometry(scope, args, |_, width, height| WindowOpenGeometry {
        width: Some(width),
        height: Some(height),
        ..Default::default()
    });
}

pub(in crate::context_bootstrap) fn resize_by<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let add = |size: u32, delta| size.saturating_add_signed(delta).min(i32::MAX as u32) as i32;
    change_geometry(scope, args, |current, dw, dh| WindowOpenGeometry {
        width: Some(add(current.inner_width, dw)),
        height: Some(add(current.inner_height, dh)),
        ..Default::default()
    });
}
