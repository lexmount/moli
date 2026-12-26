//! EGL objects never leave the WebGL rendering thread.
use super::{Config, gl};
use moli_angle::{self as egl, Handle};
use std::{
    ffi::CStr,
    ptr::null_mut,
    rc::{Rc, Weak},
};

const NONE: i32 = 0x3038;
const WIDTH: i32 = 0x3057;
const HEIGHT: i32 = 0x3056;

// eglTerminate invalidates every context on this display. Keep it alive
// through the last surface, including when creating a new context fails.
pub(crate) struct Display(Handle);

impl Drop for Display {
    fn drop(&mut self) {
        unsafe {
            egl::eglTerminate(self.0);
            egl::eglReleaseThread();
        }
    }
}

pub(crate) struct Surface {
    pub gl: gl::Gles2,
    display: Rc<Display>,
    config: Handle,
    context: Handle,
    surface: Handle,
}

impl Surface {
    pub fn new(cfg: &mut Config, shared: &mut Weak<Display>) -> Option<Self> {
        let backend = std::env::var("MOLI_WEBGL_BACKEND").unwrap_or_default();
        let kind = match backend.as_str() {
            "vulkan" | "swiftshader" => 0x3450,
            // Select the Vulkan driver before starting the process. Mutating
            // the loader environment here would affect unrelated GPU users.
            "vrooom"
                if cfg!(target_os = "linux")
                    && !cfg.fail_if_major_performance_caveat
                    && std::env::var_os("VK_DRIVER_FILES")
                        .is_some_and(|icd| std::path::Path::new(&icd).is_file()) =>
            {
                0x3450
            }
            "d3d11" => 0x3208,
            "metal" => 0x3489,
            "" if cfg!(target_os = "linux") => 0x3450,
            "" => 0x3206, // ANGLE platform default
            _ => return None,
        };
        let mut platform = vec![0x3203, kind]; // EGL_PLATFORM_ANGLE_TYPE_ANGLE
        if backend == "swiftshader" {
            if cfg.fail_if_major_performance_caveat {
                return None;
            }
            platform.extend([0x3209, 0x3487]);
        }
        platform.push(NONE);
        // SAFETY: all attribute arrays are EGL_NONE terminated and output
        // pointers refer to the number of values specified in each call.
        unsafe {
            let owner = if let Some(owner) = shared.upgrade() {
                owner
            } else {
                let display = egl::eglGetPlatformDisplayEXT(0x3202, null_mut(), platform.as_ptr());
                if display.is_null() || egl::eglInitialize(display, null_mut(), null_mut()) == 0 {
                    return None;
                }
                let owner = Rc::new(Display(display));
                *shared = Rc::downgrade(&owner);
                owner
            };
            let display = owner.0;
            let mut s = Self {
                gl: gl::Gles2,
                display: owner,
                config: null_mut(),
                context: null_mut(),
                surface: null_mut(),
            };
            for samples in [if cfg.antialias { 4 } else { 0 }, 0] {
                let attrs = [
                    0x3033,
                    1, // EGL_SURFACE_TYPE, EGL_PBUFFER_BIT
                    0x3040,
                    if cfg.version == 2 { 0x40 } else { 4 },
                    0x3024,
                    8,
                    0x3023,
                    8,
                    0x3022,
                    8,
                    0x3021,
                    if cfg.alpha { 8 } else { 0 },
                    0x3025,
                    if cfg.depth { 24 } else { 0 },
                    0x3026,
                    if cfg.stencil { 8 } else { 0 },
                    0x3031,
                    samples,
                    NONE,
                ];
                let mut count = 0;
                if egl::eglChooseConfig(display, attrs.as_ptr(), &mut s.config, 1, &mut count) != 0
                    && count == 1
                {
                    break;
                }
            }
            if s.config.is_null() {
                return None;
            }
            let mut samples = 0;
            egl::eglGetConfigAttrib(display, s.config, 0x3031, &mut samples);
            cfg.antialias = samples > 0;
            if !s.create_context(cfg.version, null_mut()) || !s.resize(cfg.width, cfg.height) {
                return None;
            }
            // A wrong manifest or a loader fallback must not silently turn
            // an explicit VROOOM request into another Vulkan backend.
            if backend == "vrooom" && !s.string(gl::RENDERER).contains("VROOOM") {
                return None;
            }
            let extensions = s.string(gl::EXTENSIONS);
            for required in [
                "GL_ANGLE_robust_client_memory",
                "GL_ANGLE_webgl_compatibility",
                "GL_ANGLE_robust_resource_initialization",
            ] {
                if !extensions.split_ascii_whitespace().any(|e| e == required) {
                    return None;
                }
            }
            Some(s)
        }
    }

    fn create_context(&mut self, version: u8, share: Handle) -> bool {
        let attrs = [
            0x3098,
            i32::from(version) + 1,
            0x33ac,
            1, // EGL_CONTEXT_WEBGL_COMPATIBILITY_ANGLE
            0x3453,
            1, // EGL_ROBUST_RESOURCE_INITIALIZATION_ANGLE
            0x3452,
            0, // EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE
            0x3483,
            0, // EGL_CONTEXT_OPENGL_BACKWARDS_COMPATIBLE_ANGLE
            NONE,
        ];
        // SAFETY: share is null or a live context on the same EGL display.
        self.context =
            unsafe { egl::eglCreateContext(self.display.0, self.config, share, attrs.as_ptr()) };
        !self.context.is_null()
    }

    // Private companion of one WebGL2 device. No other client's context
    // joins its object namespace. The caller restores the primary context.
    pub(super) fn companion(&self) -> Option<Self> {
        let mut s = Self {
            gl: gl::Gles2,
            display: self.display.clone(),
            config: self.config,
            context: null_mut(),
            surface: null_mut(),
        };
        (s.create_context(2, self.context) && s.resize(1, 1)).then_some(s)
    }

    pub fn string(&self, key: u32) -> String {
        unsafe {
            let s = self.gl.GetString(key);
            if s.is_null() {
                String::new()
            } else {
                CStr::from_ptr(s.cast()).to_string_lossy().into_owned()
            }
        }
    }

    pub fn make_current(&self) -> bool {
        unsafe {
            egl::eglGetCurrentContext() == self.context
                || egl::eglMakeCurrent(self.display.0, self.surface, self.surface, self.context)
                    != 0
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) -> bool {
        if !Config::valid_size(w, h) {
            return false;
        }
        let attrs = [WIDTH, w.max(1) as i32, HEIGHT, h.max(1) as i32, NONE];
        unsafe {
            let next = egl::eglCreatePbufferSurface(self.display.0, self.config, attrs.as_ptr());
            if next.is_null() {
                return false;
            }
            if egl::eglMakeCurrent(self.display.0, next, next, self.context) == 0 {
                egl::eglDestroySurface(self.display.0, next);
                return false;
            }
            if !self.surface.is_null() {
                egl::eglDestroySurface(self.display.0, self.surface);
            }
            self.surface = next;
        }
        true
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            if !self.context.is_null() && egl::eglGetCurrentContext() == self.context {
                egl::eglMakeCurrent(self.display.0, null_mut(), null_mut(), null_mut());
            }
            if !self.surface.is_null() {
                egl::eglDestroySurface(self.display.0, self.surface);
            }
            if !self.context.is_null() {
                egl::eglDestroyContext(self.display.0, self.context);
            }
        }
    }
}
