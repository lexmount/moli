//! Static EGL and GLES bindings for the ANGLE build used by Moli.
//! The caller owns context lifetime, thread affinity and memory bounds.
//!
//! The build verifies the pinned archive for the Cargo target. To link a
//! locally built ANGLE instead, set `MOLI_ANGLE_ARCHIVE` to the uncompressed
//! `libmoli_angle.a` or `moli_angle.lib` before invoking Cargo.

use std::ffi::{c_char, c_void};

#[allow(
    unused_imports,
    clippy::all,
    non_snake_case,
    non_camel_case_types,
    non_upper_case_globals
)]
pub mod gl {
    include!(concat!(env!("OUT_DIR"), "/gles.rs"));
}

pub type Handle = *mut c_void;

// EGL/egl.h, EGL/eglext.h and the ANGLE extensions in GLES2/gl2ext_angle.h
// that aren't in gl_generator's Khronos registry.
unsafe extern "system" {
    pub fn eglGetPlatformDisplayEXT(
        platform: u32,
        native_display: Handle,
        attrs: *const i32,
    ) -> Handle;
    pub fn eglInitialize(display: Handle, major: *mut i32, minor: *mut i32) -> u32;
    pub fn eglChooseConfig(
        display: Handle,
        attrs: *const i32,
        configs: *mut Handle,
        size: i32,
        count: *mut i32,
    ) -> u32;
    pub fn eglCreatePbufferSurface(display: Handle, config: Handle, attrs: *const i32) -> Handle;
    pub fn eglCreateContext(
        display: Handle,
        config: Handle,
        shared: Handle,
        attrs: *const i32,
    ) -> Handle;
    pub fn eglGetCurrentContext() -> Handle;
    pub fn eglMakeCurrent(display: Handle, draw: Handle, read: Handle, context: Handle) -> u32;
    pub fn eglDestroySurface(display: Handle, surface: Handle) -> u32;
    pub fn eglDestroyContext(display: Handle, context: Handle) -> u32;
    pub fn eglTerminate(display: Handle) -> u32;
    pub fn eglReleaseThread() -> u32;
    pub fn eglGetConfigAttrib(
        display: Handle,
        config: Handle,
        attribute: i32,
        value: *mut i32,
    ) -> u32;

    pub fn glRequestExtensionANGLE(name: *const c_char);
    pub fn glGetIntegervRobustANGLE(name: u32, size: i32, length: *mut i32, data: *mut i32);
    pub fn glGetUniformivRobustANGLE(
        program: u32,
        location: i32,
        size: i32,
        length: *mut i32,
        params: *mut i32,
    );
    pub fn glGetUniformuivRobustANGLE(
        program: u32,
        location: i32,
        size: i32,
        length: *mut i32,
        params: *mut u32,
    );
    pub fn glGetUniformfvRobustANGLE(
        program: u32,
        location: i32,
        size: i32,
        length: *mut i32,
        params: *mut f32,
    );
    pub fn glReadPixelsRobustANGLE(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
        size: i32,
        length: *mut i32,
        columns: *mut i32,
        rows: *mut i32,
        pixels: *mut c_void,
    );
    pub fn glTexImage2DRobustANGLE(
        target: u32,
        level: i32,
        internal: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        ty: u32,
        size: i32,
        pixels: *const c_void,
    );
    pub fn glTexSubImage2DRobustANGLE(
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
        size: i32,
        pixels: *const c_void,
    );
    pub fn glTexImage3DRobustANGLE(
        target: u32,
        level: i32,
        internal: i32,
        width: i32,
        height: i32,
        depth: i32,
        border: i32,
        format: u32,
        ty: u32,
        size: i32,
        pixels: *const c_void,
    );
    pub fn glTexSubImage3DRobustANGLE(
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        z: i32,
        width: i32,
        height: i32,
        depth: i32,
        format: u32,
        ty: u32,
        size: i32,
        pixels: *const c_void,
    );
}

#[test]
fn linked_angle_advertises_the_target_backends() {
    use std::{ffi::CStr, ptr};

    unsafe extern "system" {
        fn eglQueryString(display: Handle, name: i32) -> *const c_char;
    }

    // EGL_EXT_client_extensions works without a display or an installed driver.
    const EGL_EXTENSIONS: i32 = 0x3055;
    let ptr = unsafe { eglQueryString(ptr::null_mut(), EGL_EXTENSIONS) };
    assert!(!ptr.is_null());
    // SAFETY: EGL owns this null-terminated client extension string.
    let extensions = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap();
    for backend in [
        "EGL_ANGLE_platform_angle_vulkan",
        "EGL_ANGLE_platform_angle_device_type_swiftshader",
        #[cfg(target_os = "macos")]
        "EGL_ANGLE_platform_angle_metal",
        #[cfg(target_os = "windows")]
        "EGL_ANGLE_platform_angle_d3d",
    ] {
        assert!(
            extensions.split_ascii_whitespace().any(|e| e == backend),
            "missing {backend}"
        );
    }
}
