//! Direct screen input at application startup. Scroll and pinch phases are
//! also produced by trackpads and say nothing about touchscreen support.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::max_touch_points;

#[cfg(target_os = "windows")]
pub(crate) fn max_touch_points() -> u32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, NID_EXTERNAL_TOUCH, NID_INTEGRATED_TOUCH, NID_READY, SM_DIGITIZER,
        SM_MAXIMUMTOUCHES,
    };

    // SAFETY: Both metrics are read-only queries with no pointer arguments.
    let digitizer = unsafe { GetSystemMetrics(SM_DIGITIZER) } as u32;
    if digitizer & NID_READY == 0 || digitizer & (NID_INTEGRATED_TOUCH | NID_EXTERNAL_TOUCH) == 0 {
        return 0;
    }
    unsafe { GetSystemMetrics(SM_MAXIMUMTOUCHES) }.max(1) as u32
}

#[cfg(target_os = "macos")]
pub(crate) fn max_touch_points() -> u32 {
    use objc2::{MainThreadMarker, msg_send, rc::autoreleasepool, runtime::NSObjectProtocol, sel};
    use objc2_app_kit::NSScreen;

    let Some(main) = MainThreadMarker::new() else {
        return 0;
    };
    autoreleasepool(|_| {
        let screens = NSScreen::screens(main);
        for index in 0..screens.count() {
            let screen = screens.objectAtIndex(index);
            if screen.respondsToSelector(sel!(touchCapabilities)) {
                // SAFETY: macOS 27 added this NSUInteger property. The selector
                // check keeps older systems usable until objc2 binds the API.
                let capabilities: usize = unsafe { msg_send![&*screen, touchCapabilities] };
                const MULTI_TOUCH: usize = 1; // NSScreenTouchCapabilitiesMultiTouch
                if capabilities & MULTI_TOUCH != 0 {
                    // AppKit only reports a flag. Use the iOS web default.
                    return 5;
                }
            }
        }
        0
    })
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub(crate) fn max_touch_points() -> u32 {
    0
}
