//! The graphics helper owns one EGL context for its lifetime. No EGL or GLES
//! library is loaded in the page process.
use super::{Config, gl};
use libloading::Library;
use std::{
    ffi::{CStr, c_void},
    path::PathBuf,
    ptr::{null, null_mut},
};

type Handle = *mut c_void;
const NONE: i32 = 0x3038;
const WIDTH: i32 = 0x3057;
const HEIGHT: i32 = 0x3056;

fn library_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MOLI_ANGLE_DIR") {
        let path = PathBuf::from(path);
        return path.is_absolute().then_some(path);
    }
    Some(std::env::current_exe().ok()?.parent()?.join("angle"))
}

macro_rules! functions {
    ($name:ident { $($symbol:ident: ($($arg:ty),*) $(-> $ret:ty)?),* $(,)? }) => {
        #[allow(non_snake_case)]
        pub(crate) struct $name {
            $(pub(crate) $symbol: unsafe extern "system" fn($($arg),*) $(-> $ret)?,)*
            _lib: Library,
        }

        impl $name {
            fn open(path: PathBuf) -> Option<Self> {
                // SAFETY: the operator supplies a matched ANGLE distribution.
                // All functions use its public EGL/GLES ABI. Keep the library
                // alive as long as any of the pointers can be used.
                unsafe {
                    let lib = Library::new(path).ok()?;
                    Some(Self {
                        $($symbol: *lib.get(stringify!($symbol).as_bytes()).ok()?,)*
                        _lib: lib,
                    })
                }
            }
        }
    };
}

functions!(Egl {
    eglGetPlatformDisplayEXT: (u32, Handle, *const i32) -> Handle,
    eglInitialize: (Handle, *mut i32, *mut i32) -> u32,
    eglChooseConfig: (Handle, *const i32, *mut Handle, i32, *mut i32) -> u32,
    eglCreatePbufferSurface: (Handle, Handle, *const i32) -> Handle,
    eglCreateContext: (Handle, Handle, Handle, *const i32) -> Handle,
    eglMakeCurrent: (Handle, Handle, Handle, Handle) -> u32,
    eglDestroySurface: (Handle, Handle) -> u32,
    eglDestroyContext: (Handle, Handle) -> u32,
    eglTerminate: (Handle) -> u32,
    eglGetConfigAttrib: (Handle, Handle, i32, *mut i32) -> u32,
});

functions!(Angle {
    glReadPixelsRobustANGLE: (i32,i32,i32,i32,u32,u32,i32,*mut i32,*mut i32,*mut i32,*mut c_void),
    glTexImage2DRobustANGLE: (u32,i32,i32,i32,i32,i32,u32,u32,i32,*const c_void),
    glTexSubImage2DRobustANGLE: (u32,i32,i32,i32,i32,i32,u32,u32,i32,*const c_void),
    glTexImage3DRobustANGLE: (u32,i32,i32,i32,i32,i32,i32,u32,u32,i32,*const c_void),
    glTexSubImage3DRobustANGLE: (u32,i32,i32,i32,i32,i32,i32,i32,u32,u32,i32,*const c_void),
    glGetUniformivRobustANGLE: (u32,i32,i32,*mut i32,*mut i32),
    glGetUniformuivRobustANGLE: (u32,i32,i32,*mut i32,*mut u32),
    glGetUniformfvRobustANGLE: (u32,i32,i32,*mut i32,*mut f32),
    glGetIntegervRobustANGLE: (u32, i32, *mut i32, *mut i32),
    glRequestExtensionANGLE: (*const std::ffi::c_char),
});

pub(crate) struct Surface {
    pub gl: gl::Gles2,
    pub angle: Angle,
    egl: Egl,
    display: Handle,
    config: Handle,
    context: Handle,
    surface: Handle,
}

impl Surface {
    pub fn new(cfg: &mut Config) -> Option<Self> {
        let dir = library_dir()?;
        let library = |name: &str| dir.join(format!("lib{name}{}", std::env::consts::DLL_SUFFIX));
        // Load both from the same package and resolve symbols on their own handles.
        let angle = Angle::open(library("GLESv2"))?;
        let egl = Egl::open(library("EGL"))?;
        let gl = gl::Gles2::load_with(|s| unsafe {
            angle
                ._lib
                .get::<*const c_void>(s.as_bytes())
                .map_or(null(), |symbol| *symbol)
        });
        let backend = std::env::var("MOLI_WEBGL_BACKEND").unwrap_or_default();
        let kind = match backend.as_str() {
            "vulkan" | "swiftshader" => 0x3450,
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
            let display = (egl.eglGetPlatformDisplayEXT)(0x3202, null_mut(), platform.as_ptr());
            if display.is_null() || (egl.eglInitialize)(display, null_mut(), null_mut()) == 0 {
                return None;
            }
            let mut s = Self {
                gl,
                angle,
                egl,
                display,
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
                if (s.egl.eglChooseConfig)(display, attrs.as_ptr(), &mut s.config, 1, &mut count)
                    != 0
                    && count == 1
                {
                    break;
                }
            }
            if s.config.is_null() {
                return None;
            }
            let mut samples = 0;
            (s.egl.eglGetConfigAttrib)(display, s.config, 0x3031, &mut samples);
            cfg.antialias = samples > 0;
            let attrs = [
                0x3098,
                i32::from(cfg.version) + 1,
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
            s.context = (s.egl.eglCreateContext)(display, s.config, null_mut(), attrs.as_ptr());
            if s.context.is_null() || !s.resize(cfg.width, cfg.height) {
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

    pub fn resize(&mut self, w: u32, h: u32) -> bool {
        if !Config::valid_size(w, h) {
            return false;
        }
        let attrs = [WIDTH, w.max(1) as i32, HEIGHT, h.max(1) as i32, NONE];
        unsafe {
            let next =
                (self.egl.eglCreatePbufferSurface)(self.display, self.config, attrs.as_ptr());
            if next.is_null() {
                return false;
            }
            if (self.egl.eglMakeCurrent)(self.display, next, next, self.context) == 0 {
                (self.egl.eglDestroySurface)(self.display, next);
                return false;
            }
            if !self.surface.is_null() {
                (self.egl.eglDestroySurface)(self.display, self.surface);
            }
            self.surface = next;
        }
        true
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            (self.egl.eglMakeCurrent)(self.display, null_mut(), null_mut(), null_mut());
            if !self.surface.is_null() {
                (self.egl.eglDestroySurface)(self.display, self.surface);
            }
            if !self.context.is_null() {
                (self.egl.eglDestroyContext)(self.display, self.context);
            }
            (self.egl.eglTerminate)(self.display);
        }
    }
}
